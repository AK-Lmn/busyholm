use std::{collections::{BTreeMap, BTreeSet, VecDeque}, fs::{self, ReadDir}, path::{Path, PathBuf},
    sync::{mpsc::{self, Receiver}, Arc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};
use collector::{AdapterContext, AdapterError};
use collector::contracts::AgentEvent;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use crate::{CodexAdapter, RolloutTailer, tail::{absolute, reject_symlinks, rollout_name, RECENT_MS}};

const MAX_NOTICES: usize = 64;
const MAX_ENTRIES: usize = 128;
const MAX_FILES: usize = 16;
const BACKSTOP: Duration = Duration::from_secs(2);
/// The backstop looks through the folders of the days around today; through all of them this often, and at once after
/// a lost notice. New sessions always go to the folder of the day they begin.
const WALK: Duration = Duration::from_secs(60);
/// Hard cap on the polls one rebuild may run while draining startup history.
const REBUILD_PASSES: usize = 256;

/// `YYYY/MM/DD` of yesterday, today and tomorrow in UTC: one of them is today wherever the computer is.
fn days_around(now_ms: u64) -> Vec<String> {
    [-1, 0, 1].into_iter().filter_map(|n| time::OffsetDateTime::from_unix_timestamp((now_ms / 1000) as i64 + n * 86_400).ok())
        .map(|at| format!("{:04}/{:02}/{:02}", at.year(), u8::from(at.month()), at.day())).collect()
}

/// The directory is opened only when the scan reaches the front of the queue, so pending scans hold no descriptor.
struct DirectoryScan { path: PathBuf, depth: usize, entries: Option<ReadDir>, recent: bool }

pub(crate) struct RolloutWatch {
    root: PathBuf,
    _watcher: RecommendedWatcher,
    notices: Receiver<notify::Result<Event>>,
    dropped: Arc<AtomicBool>,
    tails: BTreeMap<PathBuf, RolloutTailer>,
    ready: VecDeque<PathBuf>,
    queued: BTreeSet<PathBuf>,
    scans: VecDeque<DirectoryScan>,
    last_scan: Instant,
    last_walk: Instant,
    /// Startup history is drained: files attached from now on are live work only.
    started: bool,
}

impl RolloutWatch {
    /// `waker` is filled by the service (`Adapter::set_waker`); a notice wakes it so the new lines are polled at once
    /// instead of at the next period (review r1 M5).
    pub fn new(root: &Path, waker: Arc<std::sync::Mutex<Option<collector::Waker>>>) -> Result<Self, AdapterError> {
        let root = absolute(root)?; reject_symlinks(&root)?;
        if !fs::symlink_metadata(&root).map_err(|_| AdapterError::Io)?.is_dir() { return Err(AdapterError::InvalidPayload); }
        let (sender, notices) = mpsc::sync_channel(128);
        let dropped = Arc::new(AtomicBool::new(false)); let overflow = Arc::clone(&dropped);
        let mut watcher = RecommendedWatcher::new(move |event: notify::Result<Event>| {
            if sender.try_send(event).is_err() { overflow.store(true, Ordering::Relaxed); }
            if let Some(waker) = waker.lock().ok().and_then(|w| w.clone()) { waker.wake(); }
        }, Config::default().with_follow_symlinks(false)).map_err(|_| AdapterError::Unavailable)?;
        watcher.watch(&root, RecursiveMode::Recursive).map_err(|_| AdapterError::Unavailable)?;
        let entries = fs::read_dir(&root).map_err(|_| AdapterError::Io)?;
        let scans = VecDeque::from([DirectoryScan { path: root.clone(), depth: 0, entries: Some(entries), recent: true }]);
        Ok(Self { root, _watcher: watcher, notices, dropped, tails: BTreeMap::new(), ready: VecDeque::new(),
            queued: BTreeSet::new(), scans, last_scan: Instant::now(), last_walk: Instant::now(), started: false })
    }

    fn queue(&mut self, path: PathBuf) {
        if self.queued.insert(path.clone()) { self.ready.push_back(path); }
    }

    fn add_file(&mut self, path: PathBuf, recent: bool) {
        if !self.tails.contains_key(&path) {
            // After startup even a file met through a notice may be an old session resumed: only a new one is read from byte 0.
            let tailer = if self.started { RolloutTailer::live(&path) } else if recent { RolloutTailer::recent(&path) } else { RolloutTailer::new(&path) };
            let Ok(tailer) = tailer else { return; };
            self.tails.insert(path.clone(), tailer);
        }
        self.queue(path);
    }

    fn directory(&mut self, path: PathBuf, recent: bool) {
        let Ok(relative) = path.strip_prefix(&self.root) else { return; };
        let depth = relative.components().count();
        if depth > 3 || self.scans.iter().any(|scan| scan.path == path) || reject_symlinks(&path).is_err() { return; }
        self.scans.push_back(DirectoryScan { path, depth, entries: None, recent });
    }

    /// Queues the folders of the backstop. Recent files only: one too old for the startup scan must not be tailed from byte 0.
    fn look_again(&mut self, now_ms: u64, all: bool) {
        if all || self.last_walk.elapsed() >= WALK {
            self.directory(self.root.clone(), true);
            self.last_walk = Instant::now();
        } else {
            for day in days_around(now_ms) { self.directory(self.root.join(day), true); }
        }
    }

    fn discover(&mut self, adapter: &mut CodexAdapter, ctx: &AdapterContext) {
        for _ in 0..MAX_ENTRIES {
            let Some(mut scan) = self.scans.pop_front() else { break; };
            if scan.entries.is_none() {
                match fs::read_dir(&scan.path) { Ok(entries) => scan.entries = Some(entries), Err(_) => continue }
            }
            let entry = scan.entries.as_mut().and_then(|entries| entries.next());
            let depth = scan.depth; let recent = scan.recent;
            if entry.is_some() { self.scans.push_front(scan); }
            let Some(Ok(entry)) = entry else { continue; };
            let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
                adapter.diagnostics.io_errors = adapter.diagnostics.io_errors.saturating_add(1); continue;
            };
            if metadata.file_type().is_symlink() { continue; }
            if metadata.is_dir() && depth < 3 {
                // Only descend through the YYYY/MM/DD layout, never arbitrary agent folders.
                let name = entry.file_name(); let name = name.to_string_lossy();
                let expected = if depth == 0 { 4 } else { 2 };
                if name.len() == expected && name.bytes().all(|byte| byte.is_ascii_digit()) {
                    self.directory(entry.path(), recent);
                }
            } else if metadata.is_file() && rollout_name(&entry.path()) {
                if recent {
                    let age = metadata.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|at| ctx.now_ms().saturating_sub(at.as_millis() as u64)).unwrap_or(0);
                    if age > RECENT_MS { continue; }
                }
                self.add_file(entry.path(), recent);
            }
        }
    }

    pub fn rebuild(&mut self, adapter: &mut CodexAdapter, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        self.directory(self.root.clone(), true);
        let mut events = self.poll_batch(adapter, ctx)?;
        // Each poll is bounded, so startup history may need several. Drain it here so it is
        // never replayed as live work by later polls.
        for _ in 1..REBUILD_PASSES {
            if self.ready.is_empty() && self.scans.is_empty() { break; }
            events.extend(self.poll_batch(adapter, ctx)?);
        }
        Ok(events)
    }

    pub fn poll(&mut self, adapter: &mut CodexAdapter, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        // A watcher attached after startup never ran rebuild. Its first poll is already live.
        self.started = true;
        self.poll_batch(adapter, ctx)
    }

    fn poll_batch(&mut self, adapter: &mut CodexAdapter, ctx: &AdapterContext) -> Result<Vec<AgentEvent>, AdapterError> {
        let lost = self.dropped.swap(false, Ordering::Relaxed);
        if lost || self.last_scan.elapsed() >= BACKSTOP {
            self.look_again(ctx.now_ms(), lost);
            let paths: Vec<_> = self.tails.keys().cloned().collect();
            for path in paths { self.queue(path); }
            self.last_scan = Instant::now();
        }
        for _ in 0..MAX_NOTICES {
            let Ok(notice) = self.notices.try_recv() else { break; };
            let event = match notice {
                Ok(event) => event,
                Err(_) => {
                    adapter.diagnostics.io_errors = adapter.diagnostics.io_errors.saturating_add(1);
                    self.directory(self.root.clone(), true); continue;
                }
            };
            if matches!(event.kind, EventKind::Access(_)) { continue; }
            for path in event.paths {
                if !path.starts_with(&self.root) { continue; }
                if rollout_name(&path) {
                    // A file notice can beat all its date-directory notices.
                    self.add_file(path, false);
                } else if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
                    // Windows reports the folder of every changed file too: that says nothing about its old files.
                    self.directory(path, cfg!(windows));
                }
            }
        }
        self.discover(adapter, ctx);
        let mut events = Vec::new();
        for _ in 0..MAX_FILES {
            let Some(path) = self.ready.pop_front() else { break; };
            self.queued.remove(&path);
            let Some(tailer) = self.tails.get_mut(&path) else { continue; };
            let result = tailer.poll_with_context(adapter, ctx, self.started);
            let more = tailer.needs_more;
            match result {
                Ok(mapped) => events.extend(mapped),
                // A deleted rollout is forgotten, not retried on every rescan.
                Err(_) if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {
                    self.tails.remove(&path); continue;
                },
                Err(_) => adapter.diagnostics.io_errors = adapter.diagnostics.io_errors.saturating_add(1),
            }
            if more { self.queue(path); }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_days_around_now_cross_months_and_years() {
        // 2027-01-01 00:30 UTC
        assert_eq!(days_around(1_798_763_400_000), ["2026/12/31", "2027/01/01", "2027/01/02"]);
        assert_eq!(days_around(1_798_763_400_000 - 45 * 86_400_000), ["2026/11/16", "2026/11/17", "2026/11/18"]);
    }

    #[test]
    fn the_backstop_looks_through_all_days_only_once_a_minute_or_after_a_lost_notice() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join(format!("target/backstop-tests/{}", std::process::id()));
        fs::create_dir_all(root.join("2020/01/01")).unwrap();
        let mut watch = RolloutWatch::new(&root, Arc::default()).unwrap();
        let mut queued = |all: bool, last_walk: Instant| {
            watch.scans.clear();
            watch.last_walk = last_walk;
            watch.look_again(1_798_763_400_000, all);
            watch.scans.iter().map(|scan| scan.path.strip_prefix(&root).unwrap().to_owned()).collect::<Vec<_>>()
        };
        let now = Instant::now();
        assert_eq!(queued(false, now), [Path::new("2026/12/31"), Path::new("2027/01/01"), Path::new("2027/01/02")]);
        assert_eq!(queued(true, now), [Path::new("")], "a lost notice could be about any day");
        if let Some(a_minute_ago) = now.checked_sub(WALK) { assert_eq!(queued(false, a_minute_ago), [Path::new("")]); }
        let _ = fs::remove_dir_all(&root);
    }
}
