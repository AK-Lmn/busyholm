//! The opt-in history import (SPEC 4.5) between the settings, the collector and the pages.
//!
//! It reads only while `privacy.history_backfill` is on, once: a ledger that has an import is done for good. The result
//! is saved in one piece by the collector, so an import that was stopped, by the switch or by quitting, leaves nothing
//! behind; while the switch is on it starts again with the app. The reader runs on a thread of its own, whose panic ends
//! the import and nothing else.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busyholm_contracts::ledger::LedgerDays;
use busyholm_contracts::Ledger;
use serde::Serialize;

/// Counts the days before the first one in the ledger (`None`: before today). It reports files done and files in all,
/// and gives the counts with the number of files it could not read whole, or `None` when it was told to stop.
pub type Reader = Arc<dyn Fn(Option<&str>, &AtomicBool, &mut dyn FnMut(u32, u32)) -> Option<(LedgerDays, u32)> + Send + Sync>;
/// Hands the counts to the running collector. False when it is gone.
pub type Sink = Arc<dyn Fn(LedgerDays) -> bool + Send + Sync>;

/// What the pages show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    Off,
    Reading { done: u32, total: u32 },
    /// `unread` files could not be read whole. Known until the app quits; the ledger has no place for it.
    Done { unread: u32 },
    /// The logs held no finished turn, or `unread` of them could not be read whole.
    Nothing { unread: u32 },
    Failed,
}

struct Inner {
    wanted: bool,
    state: State,
    collector: Option<(Reader, Sink)>,
    /// Whether the ledger has an import, and its first day. `None` until a ledger is known.
    ledger: Option<(bool, Option<String>)>,
    /// Stops the reader that `state` speaks of. Every reader has its own.
    stop: Arc<AtomicBool>,
    unread: u32,
}

#[derive(Clone)]
pub struct HistoryLink {
    inner: Arc<Mutex<Inner>>,
    tell: Arc<dyn Fn(State) + Send + Sync>,
}

impl HistoryLink {
    /// `tell` hears every new state, at most twice a second while reading.
    pub fn new(tell: impl Fn(State) + Send + Sync + 'static) -> Self {
        let inner = Inner { wanted: false, state: State::Off, collector: None, ledger: None, stop: Arc::default(), unread: 0 };
        HistoryLink { inner: Arc::new(Mutex::new(inner)), tell: Arc::new(tell) }
    }

    pub fn state(&self) -> State {
        self.inner.lock().unwrap().state
    }
    /// The switch in the settings.
    pub fn want(&self, on: bool) {
        self.change(|i| i.wanted = on);
    }
    pub fn attach(&self, reader: Reader, sink: Sink) {
        self.change(|i| i.collector = Some((reader, sink)));
    }
    /// The collector is gone; the next one starts the import again.
    pub fn detach(&self) {
        self.change(|i| i.collector = None);
    }
    pub fn ledger(&self, l: &Ledger) {
        self.change(|i| i.ledger = Some((l.backfill.is_some(), l.days.keys().next().cloned())));
    }

    fn change(&self, change: impl FnOnce(&mut Inner)) {
        let (before, after) = {
            let mut i = self.inner.lock().unwrap();
            let before = i.state;
            change(&mut i);
            let reading = matches!(i.state, State::Reading { .. });
            match (&i.ledger, &i.collector) {
                (Some((true, _)), _) => {
                    i.stop.store(true, Ordering::Relaxed);
                    i.state = State::Done { unread: i.unread };
                }
                (Some((_, first)), Some((reader, sink))) if i.wanted => {
                    if !reading {
                        let stop = Arc::new(AtomicBool::new(false));
                        let started = self.start(reader.clone(), sink.clone(), first.clone(), stop.clone());
                        i.wanted = started;
                        i.state = if started { State::Reading { done: 0, total: 0 } } else { State::Failed };
                        i.stop = stop;
                    }
                }
                _ if reading => {
                    i.stop.store(true, Ordering::Relaxed);
                    i.state = State::Off;
                }
                _ => {}
            }
            (before, i.state)
        };
        if before != after {
            (self.tell)(after);
        }
    }

    fn start(&self, reader: Reader, sink: Sink, first: Option<String>, stop: Arc<AtomicBool>) -> bool {
        let me = self.clone();
        let read = move || {
            // Only the reader that is still wanted may speak.
            let say = |state: State| {
                me.change(|i| {
                    if Arc::ptr_eq(&i.stop, &stop) && matches!(i.state, State::Reading { .. }) {
                        i.wanted &= matches!(state, State::Reading { .. });
                        i.state = state;
                    }
                })
            };
            let mut told = Instant::now();
            let counted = catch_unwind(AssertUnwindSafe(|| {
                reader(first.as_deref(), &stop, &mut |done, total| {
                    if told.elapsed() >= Duration::from_millis(500) {
                        told = Instant::now();
                        say(State::Reading { done, total });
                    }
                })
            }));
            match counted {
                _ if stop.load(Ordering::Relaxed) => {}
                Ok(Some((days, unread))) if days.is_empty() && unread == 0 => say(State::Nothing { unread }),
                // Done is what the saved ledger says, not this thread.
                Ok(Some((days, unread))) => {
                    me.change(|i| if Arc::ptr_eq(&i.stop, &stop) { i.unread = unread; });
                    if !sink(days) {
                        say(State::Failed);
                    }
                }
                _ => say(State::Failed),
            }
        };
        std::thread::Builder::new().name("bh-history".into()).spawn(read).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn ledger(import: bool, first: Option<&str>) -> Ledger {
        let day = serde_json::json!({ "claude": { "turns": 1, "interrupted_turns": 0, "sessions": 1, "working_seconds": 0, "needs_you": 0, "errors": 0, "recovered": 0, "limit_hits": 0, "subagent_turns": 0 } });
        let days: serde_json::Map<_, _> = first.map(|f| (f.to_string(), day.clone())).into_iter().collect();
        serde_json::from_value(serde_json::json!({
            "schema_version": 1, "privacy": { "containsText": false }, "seed": 1, "founded_day": "2026-10-12", "hooks_first_connected_day": null,
            "days": days, "backfill": import.then(|| serde_json::json!({ "imported_at": 1791806400000u64, "days": { "2026-10-01": day } })),
        }))
        .unwrap()
    }
    fn some_days() -> LedgerDays {
        ledger(true, None).backfill.unwrap().days
    }
    /// A link that writes down its states, and the wait for one of them.
    fn link() -> (HistoryLink, impl Fn(State)) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let l = HistoryLink::new(move |s| {
            let _ = tx.lock().unwrap().send(s);
        });
        (l, move |want| while rx.recv_timeout(Duration::from_secs(5)).expect("the state comes") != want {})
    }
    fn until_stopped(stop: &AtomicBool) -> Option<(LedgerDays, u32)> {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
        None
    }

    #[test]
    fn nothing_is_read_before_the_user_says_yes_and_a_second_yes_reads_nothing() {
        let reads = Arc::new(Mutex::new(Vec::new()));
        let (sent, got) = mpsc::channel();
        let (r, sent) = (reads.clone(), Mutex::new(sent));
        let (l, wait) = link();
        l.attach(Arc::new(move |first, _, _| { r.lock().unwrap().push(first.map(str::to_owned)); Some((some_days(), 2)) }), Arc::new(move |d| sent.lock().unwrap().send(d).is_ok()));
        l.ledger(&ledger(false, Some("2026-10-14")));
        std::thread::sleep(Duration::from_millis(50));
        assert!(reads.lock().unwrap().is_empty());
        assert_eq!(l.state(), State::Off);

        l.want(true);
        assert_eq!(got.recv_timeout(Duration::from_secs(5)).unwrap(), some_days());
        assert!(matches!(l.state(), State::Reading { .. }), "done is what the saved ledger says");
        l.ledger(&ledger(false, Some("2026-10-14")));
        l.ledger(&ledger(true, Some("2026-10-14")));
        wait(State::Done { unread: 2 });
        l.want(false);
        l.want(true);
        l.ledger(&ledger(true, None));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*reads.lock().unwrap(), [Some("2026-10-14".to_string())]);
        assert_eq!(l.state(), State::Done { unread: 2 });
    }

    #[test]
    fn the_switch_and_a_lost_collector_stop_it_and_the_next_collector_starts_it_again() {
        let (l, wait) = link();
        let reader: Reader = Arc::new(|_, stop, _| until_stopped(stop));
        l.attach(reader.clone(), Arc::new(|_| panic!("a stopped import hands nothing over")));
        l.ledger(&ledger(false, None));
        l.want(true);
        wait(State::Reading { done: 0, total: 0 });
        l.want(false);
        wait(State::Off);
        l.want(true);
        wait(State::Reading { done: 0, total: 0 });
        l.detach();
        wait(State::Off);
        l.attach(reader, Arc::new(|_| true));
        wait(State::Reading { done: 0, total: 0 });
    }

    #[test]
    fn an_unreadable_only_import_is_written_empty_so_it_is_not_retried() {
        let (l, wait) = link();
        let (sent, got) = mpsc::channel();
        let sent = Mutex::new(sent);
        l.attach(
            Arc::new(|_: Option<&str>, _: &AtomicBool, _: &mut dyn FnMut(u32, u32)| Some((LedgerDays::new(), 1u32))),
            Arc::new(move |d| sent.lock().unwrap().send(d).is_ok()),
        );
        l.ledger(&ledger(false, None));
        l.want(true);
        assert!(got.recv_timeout(Duration::from_secs(5)).unwrap().is_empty());
        let mut done = ledger(false, None);
        done.backfill = Some(busyholm_contracts::ledger::Backfill { imported_at: 1791806400000, days: LedgerDays::new() });
        l.ledger(&done);
        wait(State::Done { unread: 1 });
        l.want(false);
        l.want(true);
        assert!(got.recv_timeout(Duration::from_millis(100)).is_err(), "the empty import is not read again");
        assert_eq!(l.state(), State::Done { unread: 1 });
    }

    #[test]
    fn no_turns_and_a_crash_end_it_until_the_user_asks_again() {
        for (reader, end) in [
            (Arc::new(|_: Option<&str>, _: &AtomicBool, _: &mut dyn FnMut(u32, u32)| Some((LedgerDays::new(), 0u32))) as Reader, State::Nothing { unread: 0 }),
            (Arc::new(|_: Option<&str>, _: &AtomicBool, _: &mut dyn FnMut(u32, u32)| -> Option<(LedgerDays, u32)> { panic!("invented") }) as Reader, State::Failed),
        ] {
            let (l, wait) = link();
            l.attach(reader, Arc::new(|_| true));
            l.ledger(&ledger(false, None));
            l.want(true);
            wait(end);
            l.ledger(&ledger(false, None));
            l.want(false);
            assert_eq!(l.state(), end, "the answer stays until the next try");
            l.want(true);
            wait(end);
        }
    }
}
