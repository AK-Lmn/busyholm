//! Reads the agents' older logs for the opt-in history import (SPEC 4.5, 5.7). Only the files that the live adapters
//! follow as well, through the same guard (`Fsx`: never-open list, no symlinks, nothing is written), one after the other
//! and never more than one block in memory. Counts per day come out, nothing else.
use collector::contracts::{common::Tool, ledger::LedgerDays};
use collector::history::{Tally, Thread};
use collector::{ledger::{Calendar, LocalCalendar}, Clock};
use collector_claude::{adapter::transcripts, fsx::Fsx, tailer::{tail_step, Start, TailState}, transcript::FileRole};
use collector_codex::HistoryLine;
use std::{path::{Path, PathBuf}, sync::{atomic::{AtomicBool, Ordering}, Arc}, time::{Duration, Instant}};

use crate::Roots;

/// The rollouts below a Codex sessions folder: `YYYY/MM/DD/rollout-*.jsonl`.
fn rollouts(fsx: &Fsx, root: &Path) -> Vec<PathBuf> {
    let mut folders = vec![root.to_path_buf()];
    for digits in [4, 2, 2] {
        folders = folders.iter().flat_map(|dir| {
            let items = fsx.read_dir(dir).unwrap_or_default();
            items.into_iter().filter(|i| i.is_dir && i.name.len() == digits && i.name.bytes().all(|b| b.is_ascii_digit())).map(|i| dir.join(i.name))
        }).collect();
    }
    folders.iter().flat_map(|dir| {
        let items = fsx.read_dir(dir).unwrap_or_default();
        items.into_iter().filter(|i| i.is_file).map(|i| dir.join(i.name)).filter(|p| collector_codex::rollout_name(p))
    }).collect()
}

/// After so much reading the reader rests, so that it uses about a quarter of one core.
const READ: Duration = Duration::from_millis(50);
const REST: Duration = Duration::from_millis(150);

struct Pace {
    rest: Duration,
    read: Duration,
}

impl Pace {
    fn after(&mut self, began: Instant) {
        self.read += began.elapsed();
        if self.read >= READ {
            self.read = Duration::ZERO;
            std::thread::sleep(self.rest);
        }
    }
}

/// Every complete line of a file, as long as it was when it was opened. A file that cannot be read gives none.
fn lines(fsx: &Fsx, path: &Path, stop: &AtomicBool, pace: &mut Pace, on_line: &mut dyn FnMut(&[u8])) {
    let Ok(meta) = fsx.metadata(path) else { return };
    let mut state = TailState::default();
    while !stop.load(Ordering::Relaxed) {
        let (from, began) = (state.offset, Instant::now());
        let step = tail_step(fsx, path, &mut state, Start::FromBeginning, on_line);
        pace.after(began);
        if !step.is_ok_and(|s| !s.reset) || state.offset <= from || state.offset >= meta.len {
            return;
        }
    }
}

/// The import as the app runs it: in the background, for the days before `first`, the first day the island counted
/// itself, or before today.
pub fn import(roots: &Roots, clock: &dyn Clock, first: Option<&str>, stop: &AtomicBool, progress: &mut dyn FnMut(u32, u32)) -> Option<LedgerDays> {
    collector::history::step_back();
    let today = LocalCalendar.day(clock.now_ms());
    let until = first.filter(|day| *day < today.as_str()).unwrap_or(&today);
    read(&Fsx::real(), roots, Arc::new(LocalCalendar), until, stop, REST, progress)
}

/// Counts the days before `until` (a local day). `progress` hears how many files are done, of how many. None when `stop`
/// was set, or when `until` is not a day.
pub fn read(fsx: &Fsx, roots: &Roots, calendar: Arc<dyn Calendar>, until: &str, stop: &AtomicBool, rest: Duration, progress: &mut dyn FnMut(u32, u32)) -> Option<LedgerDays> {
    let mut tally = Tally::new(calendar, until)?;
    let mut files: Vec<(Tool, bool, PathBuf)> = Vec::new();
    if let Some(root) = &roots.claude {
        files.extend(transcripts(fsx, root).into_iter().map(|(path, role)| (Tool::Claude, role == FileRole::Main, path)));
    }
    if let Some(root) = &roots.codex_sessions {
        files.extend(rollouts(fsx, root).into_iter().map(|path| (Tool::Codex, true, path)));
    }
    files.retain(|(_, _, path)| !stop.load(Ordering::Relaxed) && fsx.metadata(path).is_ok_and(|m| m.mtime_ms >= tally.from_ms()));
    let mut pace = Pace { rest, read: Duration::ZERO };
    let total = files.len() as u32;
    for (done, (tool, main, path)) in files.into_iter().enumerate() {
        progress(done as u32, total);
        let mut thread = Thread::new(tool, main);
        let mut named = false;
        lines(fsx, &path, stop, &mut pace, &mut |line| {
            let record = match tool {
                Tool::Claude => collector_claude::history::record(line, main),
                _ => match collector_codex::history(line) {
                    Some(HistoryLine::Header { main }) => {
                        if !std::mem::replace(&mut named, true) { thread = Thread::new(tool, main); }
                        None
                    }
                    // Without a header nobody knows whose file it is.
                    Some(HistoryLine::Record(r)) if named => Some(r),
                    _ => None,
                },
            };
            if let Some(record) = record { tally.add(&mut thread, record); }
        });
        if stop.load(Ordering::Relaxed) { return None; }
    }
    progress(total, total);
    (!stop.load(Ordering::Relaxed)).then(|| tally.finish())
}
