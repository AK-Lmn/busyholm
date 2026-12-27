//! Round-5 property and fuzz tests for the collector, invented data only.
//!
//! - The history tally must count the LOCAL day of a record in every real time zone
//!   (offsets -12 h to +14 h, including the odd ones), and split work spans at the local
//!   midnight of that zone.
//! - The tally must be invariant under the order the files are read in and under copies
//!   of a file (a resumed or forked session writes its lines again).
//! - Random event soup through `ingest` must keep every contract valid and never panic.
//!
//! Seeded: BH_FUZZ_SEED chooses the seed, BH_FUZZ_ITERS the iterations (defaults are small
//! so the suite stays quick in CI; the long run sets them high). A failure prints its seed.

use std::sync::Arc;

use collector::contracts::{common::Tool, AgentEvent, Validate};
use collector::history::{Kind, Record, Tally, Thread};
use collector::ledger::{Calendar, FixedCalendar};
use collector::{Clock, Collector, FakeClock};
use serde_json::json;

const BASE: u64 = 1_791_806_400_000; // 2026-10-12T12:00:00Z
const UNTIL: &str = "2026-10-12";
const FROM: &str = "2026-09-12";
const DAY_MS: u64 = 86_400_000;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.below(hi - lo + 1)
    }
}

fn iters() -> u64 {
    std::env::var("BH_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(300)
}
fn seed() -> u64 {
    std::env::var("BH_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x5eed_0001)
}

/// Every offset a real time zone has, including the odd ones (seconds east of UTC).
const OFFSETS: &[i32] = &[
    -12 * 3600,
    -9 * 3600 - 1800,
    -8 * 3600,
    -6 * 3600,
    -3 * 3600 - 1800,
    0,
    3600,
    5 * 3600 + 1800,
    5 * 3600 + 2700,
    9 * 3600,
    9 * 3600 + 1800,
    12 * 3600 + 2700,
    13 * 3600,
    14 * 3600,
];

/// UTC midnight of a day string, in ms (jiff is a dependency of this crate).
fn utc_midnight(day: &str) -> u64 {
    let d: jiff::civil::Date = day.parse().unwrap();
    u64::try_from(d.to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap().timestamp().as_millisecond()).unwrap()
}

#[test]
fn the_tally_counts_the_local_day_in_every_time_zone() {
    let mut rng = Rng(seed());
    for &off in OFFSETS {
        let cal = Arc::new(FixedCalendar(off));
        for _ in 0..iters() {
            let at = rng.range(BASE - 120 * DAY_MS, BASE + 40 * DAY_MS);
            let mut tally = Tally::new(cal.clone(), UNTIL).unwrap();
            let mut th = Thread::new(Tool::Claude, true);
            tally.add(&mut th, Record { at, kind: Kind::End(rng.next()) });
            let days = tally.finish();
            let day = cal.day(at);
            let in_window = FROM <= day.as_str() && day.as_str() < UNTIL;
            let turns = days.get(&day).and_then(|t| t.get(&Tool::Claude)).map_or(0, |c| c.turns);
            assert_eq!(
                turns,
                u32::from(in_window),
                "seed {:#x} offset {off} at {at} local day {day}: counted {turns}, window {in_window}",
                seed()
            );
            for d in days.keys() {
                assert!(FROM <= d.as_str() && d.as_str() < UNTIL, "seed {:#x} offset {off}: day {d} outside the window", seed());
            }
        }
    }
}

#[test]
fn work_spans_split_at_the_local_midnight_in_every_time_zone() {
    let mut rng = Rng(seed() ^ 0x1234_5678);
    // Days whose previous day is also inside the window.
    let days = ["2026-09-13", "2026-09-30", "2026-10-01", "2026-10-11"];
    for &off in OFFSETS {
        let cal = Arc::new(FixedCalendar(off));
        for _ in 0..iters() {
            let day = days[rng.below(days.len() as u64) as usize];
            let midnight = utc_midnight(day) as i64 - i64::from(off) * 1000;
            let left = rng.range(1, 60_000) as i64;
            let right = rng.range(1, 60_000) as i64;
            let (t0, t1) = ((midnight - left) as u64, (midnight + right) as u64);
            let mut tally = Tally::new(cal.clone(), UNTIL).unwrap();
            let mut th = Thread::new(Tool::Codex, true);
            tally.add(&mut th, Record { at: t0, kind: Kind::Prompt });
            tally.add(&mut th, Record { at: t1, kind: Kind::End(rng.next()) });
            let out = tally.finish();
            let prev = cal.day(t0);
            let next = cal.day(t1);
            assert_ne!(prev, next, "seed {:#x} offset {off}: the span must cross the midnight", seed());
            let secs = |d: &str| out.get(d).and_then(|t| t.get(&Tool::Codex)).map_or(0, |c| c.working_seconds);
            assert_eq!(secs(&prev), (left / 1000) as u32, "seed {:#x} offset {off} day {prev}: left piece", seed());
            assert_eq!(secs(&next), (right / 1000) as u32, "seed {:#x} offset {off} day {next}: right piece", seed());
        }
    }
}

/// One random record, in the window or near its edges.
fn random_record(rng: &mut Rng) -> Record {
    let at = rng.range(BASE - 40 * DAY_MS, BASE + 5 * DAY_MS);
    let kind = match rng.below(4) {
        0 => Kind::Prompt,
        1 => Kind::Work,
        2 => Kind::End(rng.below(8)),
        _ => Kind::Interrupted(rng.below(8)),
    };
    Record { at, kind }
}

/// Runs the records of `files` (each a thread) through a fresh tally, in the given order.
fn run_files(cal: Arc<FixedCalendar>, files: &[Vec<Record>], mains: &[bool], tools: &[Tool], order: &[usize]) -> collector::contracts::ledger::LedgerDays {
    let mut tally = Tally::new(cal, UNTIL).unwrap();
    for &i in order {
        let mut th = Thread::new(tools[i], mains[i]);
        for r in &files[i] {
            tally.add(&mut th, *r);
        }
    }
    tally.finish()
}

#[test]
fn the_tally_is_invariant_under_file_order_and_copies() {
    let mut rng = Rng(seed() ^ 0xbeef_cafe);
    for _ in 0..iters() {
        let off = OFFSETS[rng.below(OFFSETS.len() as u64) as usize];
        let cal = Arc::new(FixedCalendar(off));
        let n = 1 + rng.below(4) as usize;
        let mut files: Vec<Vec<Record>> = Vec::new();
        let mut mains = Vec::new();
        let mut tools = Vec::new();
        for f in 0..n {
            // Records of one file, sorted by time as an append-only log is.
            let mut recs: Vec<Record> = (0..1 + rng.below(6)).map(|_| random_record(&mut rng)).collect();
            recs.sort_by_key(|r| r.at);
            files.push(recs);
            mains.push(rng.below(4) != 0);
            tools.push(if rng.below(2) == 0 { Tool::Claude } else { Tool::Codex });
            let _ = f;
        }
        let forward: Vec<usize> = (0..n).collect();
        let mut backward = forward.clone();
        backward.reverse();
        let a = run_files(cal.clone(), &files, &mains, &tools, &forward);
        let b = run_files(cal.clone(), &files, &mains, &tools, &backward);
        assert_eq!(a, b, "seed {:#x} offset {off}: file order changed the counts", seed());
        // Every file twice (a resumed or forked session writes its lines again): same counts.
        let mut doubled = files.clone();
        doubled.extend(files.iter().cloned());
        let mut dmains = mains.clone();
        dmains.extend(mains.iter().cloned());
        let mut dtools = tools.clone();
        dtools.extend(tools.iter().cloned());
        let order: Vec<usize> = (0..2 * n).collect();
        let c = run_files(cal.clone(), &doubled, &dmains, &dtools, &order);
        assert_eq!(a, c, "seed {:#x} offset {off}: copies changed the counts", seed());
    }
}

fn random_event(rng: &mut Rng, now: u64) -> AgentEvent {
    let kinds = [
        "session_start", "session_end", "process_up", "process_down", "turn_start", "turn_end",
        "turn_interrupted", "heartbeat", "tool_end", "needs_permission", "needs_answer", "answered", "error", "limit_hit",
    ];
    let kind = kinds[rng.below(kinds.len() as u64) as usize];
    let id = |rng: &mut Rng| format!("{:032x}", rng.next());
    let instance = id(rng);
    let parent = if rng.below(3) == 0 { Some(id(rng)) } else { None };
    let agent = if rng.below(2) == 0 { "claude" } else { "codex" };
    let with_request = matches!(kind, "needs_permission" | "needs_answer" | "answered" | "tool_end") && rng.below(2) == 0;
    let sources = ["hook", "log", "registry", "process", "poll"];
    let source = sources[rng.below(sources.len() as u64) as usize];
    let turn_id = if rng.below(2) == 0 { Some(id(rng)) } else { None };
    let request_id = if with_request { Some(id(rng)) } else { None };
    let confidence = if rng.below(3) == 0 { "inferred" } else { "exact" };
    let root_id = format!("{:032x}", rng.below(4) + 1);
    let mut v = json!({
        "v": 1,
        "agent": agent,
        "instance": instance,
        "parent": parent,
        "root_id": root_id,
        "account_id": null,
        "session_id": null,
        "turn_id": turn_id,
        "request_id": request_id,
        "host": "cli",
        "kind": kind,
        "source": source,
        "confidence": confidence,
        "t": now,
    });
    if rng.below(3) == 0 {
        // A source time inside the legal range, sometimes far from now.
        let et = rng.range(946_684_800_000, 4_102_444_800_000);
        v["et"] = json!(et);
    }
    if kind == "limit_hit" && rng.below(2) == 0 {
        v["limit"] = json!({"provider": agent, "window": "5h", "resets_at": now + 60000});
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn random_event_soup_keeps_every_contract_valid() {
    let mut rng = Rng(seed() ^ 0x5009);
    let rounds = iters().max(1);
    for round in 0..rounds {
        let off = OFFSETS[rng.below(OFFSETS.len() as u64) as usize];
        let clock = Arc::new(FakeClock::new(BASE));
        let mut c = Collector::with_calendar(clock.clone(), 7, Arc::new(FixedCalendar(off)));
        let steps = 40 + rng.below(60);
        for _ in 0..steps {
            match rng.below(12) {
                0..=7 => {
                    let e = random_event(&mut rng, clock.now_ms());
                    let _ = c.ingest(e);
                }
                8..=9 => {
                    clock.advance(rng.below(3_600_000));
                    let _ = c.tick();
                }
                10 => {
                    // A wall-clock jump, both directions (NTP, a hand-set clock, DST).
                    let back = rng.below(2) == 0;
                    let delta = rng.below(7_200_000);
                    let now = clock.now_ms();
                    clock.set_wall(if back { now.saturating_sub(delta) } else { now.saturating_add(delta) });
                    let _ = c.tick();
                }
                _ => {
                    // Save and restore the pending alerts into a fresh collector (a restart).
                    let p = c.pending_alerts();
                    p.validate().unwrap();
                    let mut c2 = Collector::with_calendar(clock.clone(), 7, Arc::new(FixedCalendar(off)));
                    let _ = c2.restore_pending(p);
                    let _ = c2.tick();
                    c2.snapshot().validate().unwrap();
                    c2.ledger().validate().unwrap();
                }
            }
            c.snapshot().validate().unwrap_or_else(|e| panic!("seed {:#x} round {round} offset {off}: snapshot invalid: {e}", seed()));
            c.ledger().validate().unwrap_or_else(|e| panic!("seed {:#x} round {round} offset {off}: ledger invalid: {e}", seed()));
            c.pending_alerts().validate().unwrap_or_else(|e| panic!("seed {:#x} round {round} offset {off}: pending invalid: {e}", seed()));
            assert!(c.snapshot().agents.len() <= 64, "seed {:#x}: too many instances", seed());
        }
    }
}
