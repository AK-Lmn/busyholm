//! Round-5 fuzz for the Codex history line reader (`collector_codex::history`).
//! Invented data only, seeded (BH_FUZZ_SEED, BH_FUZZ_ITERS).
//!
//! - Never panics on garbage or structured random lines.
//! - A `Record` always carries a source time inside the legal ms range.
//! - Deterministic: the same line gives the same answer twice.
//! - The structured shapes keep their documented meaning (header names main/subagent,
//!   a turn end keys on the turn id, a missing id falls back to the time).

use collector::history::{number, Kind};
use collector_codex::{history, HistoryLine};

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
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i64
    }
}

fn iters() -> u64 {
    std::env::var("BH_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
}
fn seed() -> u64 {
    std::env::var("BH_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0xc0de)
}

/// The legal source-time range (decode.rs MIN_MS..=MAX_MS, crate-private).
const MIN_MS: u64 = 946_684_800_000;
const MAX_MS: u64 = 4_102_444_800_000;

fn valid_ts(rng: &mut Rng) -> String {
    let y = rng.range(2000, 2100);
    let mo = rng.range(1, 12);
    let d = rng.range(1, 28);
    let h = rng.range(0, 23);
    let mi = rng.range(0, 59);
    let s = rng.range(0, 59);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

#[test]
fn history_never_panics_and_records_stay_in_range() {
    let mut rng = Rng(seed());
    let kinds = ["session_meta", "event_msg", "response_item", "turn_context", "token_count", "compacted", "world_state", "something_new"];
    let msgs = ["task_started", "task_complete", "turn_aborted", "token_count", "item_completed", "error", "user_message"];
    for _ in 0..iters() {
        let line = match rng.below(3) {
            0 => (0..rng.below(64)).map(|_| rng.below(256) as u8).collect::<Vec<u8>>(),
            _ => {
                let ty = kinds[rng.below(kinds.len() as u64) as usize];
                let mut payload = serde_json::json!({});
                if ty == "session_meta" {
                    payload = serde_json::json!({
                        "id": format!("{:032x}", rng.next()),
                        "parent_thread_id": if rng.below(2) == 0 { serde_json::json!(format!("{:032x}", rng.next())) } else { serde_json::Value::Null },
                        "source": if rng.below(2) == 0 { serde_json::json!({"subagent": {"thread_spawn": {"parent_thread_id": format!("{:032x}", rng.next())}}}) } else { serde_json::Value::Null },
                    });
                } else if ty == "event_msg" {
                    payload = serde_json::json!({
                        "type": msgs[rng.below(msgs.len() as u64) as usize],
                        "turn_id": if rng.below(2) == 0 { serde_json::json!(format!("turn-{:x}", rng.next())) } else { serde_json::Value::Null },
                    });
                }
                let ts = if rng.below(4) == 0 {
                    serde_json::json!(rng.range(0, 5_000_000_000_000i64))
                } else {
                    serde_json::json!(valid_ts(&mut rng))
                };
                let mut v = serde_json::json!({"type": ty, "timestamp": ts, "payload": payload});
                if rng.below(6) == 0 {
                    v.as_object_mut().unwrap().remove("timestamp");
                }
                if rng.below(6) == 0 {
                    v["payload"] = serde_json::json!("not an object");
                }
                serde_json::to_vec(&v).unwrap()
            }
        };
        let first = std::panic::catch_unwind(|| history(&line)).expect("history panicked");
        let second = std::panic::catch_unwind(|| history(&line)).expect("history panicked");
        let same = match (&first, &second) {
            (Some(HistoryLine::Record(a)), Some(HistoryLine::Record(b))) => a.at == b.at && a.kind == b.kind,
            (Some(HistoryLine::Header { main: a }), Some(HistoryLine::Header { main: b })) => a == b,
            (None, None) => true,
            _ => false,
        };
        assert!(same, "seed {:#x}: not deterministic", seed());
        if let Some(HistoryLine::Record(r)) = &first {
            assert!((MIN_MS..=MAX_MS).contains(&r.at), "seed {:#x}: record time {} outside the legal range", seed(), r.at);
        }
    }
}

#[test]
fn the_structured_shapes_keep_their_meaning() {
    let meta = |parent: Option<&str>| {
        format!(
            r#"{{"timestamp":"2026-10-11T09:00:00Z","type":"session_meta","payload":{{"id":"{:032x}"{}}}}}"#,
            1,
            parent.map_or(String::new(), |p| format!(r#","parent_thread_id":"{p}""#))
        )
    };
    match history(meta(None).as_bytes()) {
        Some(HistoryLine::Header { main }) => assert!(main, "no parent means a main thread"),
        _ => panic!("header expected"),
    }
    match history(meta(Some("p")).as_bytes()) {
        Some(HistoryLine::Header { main }) => assert!(!main, "a parent means a subagent thread"),
        _ => panic!("header expected"),
    }
    // A nested subagent source also names a subagent thread.
    let nested = r#"{"timestamp":"2026-10-11T09:00:00Z","type":"session_meta","payload":{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","source":{"subagent":{"thread_spawn":{"parent_thread_id":"p"}}}}}"#;
    match history(nested.as_bytes()) {
        Some(HistoryLine::Header { main }) => assert!(!main),
        _ => panic!("header expected"),
    }
    // A turn end keys on the turn id; without one, on the time.
    let end = |turn: Option<&str>, at: &str| {
        format!(
            r#"{{"timestamp":"{at}","type":"event_msg","payload":{{"type":"task_complete"{}}}}}"#,
            turn.map_or(String::new(), |t| format!(r#","turn_id":"{t}""#))
        )
    };
    match history(end(Some("t1"), "2026-10-11T09:00:00Z").as_bytes()) {
        Some(HistoryLine::Record(r)) => assert_eq!(r.kind, Kind::End(number("t1"))),
        _ => panic!("record expected"),
    }
    match history(end(None, "2026-10-11T09:00:00Z").as_bytes()) {
        Some(HistoryLine::Record(r)) => {
            let at = 1_791_709_200_000u64; // 2026-10-11T09:00:00Z
            assert_eq!(r.at, at);
            assert_eq!(r.kind, Kind::End(at), "without a turn id the time keys the end");
        }
        _ => panic!("record expected"),
    }
    // A response item is work; an unknown envelope is nothing.
    match history(br#"{"timestamp":"2026-10-11T09:00:00Z","type":"response_item","payload":{}}"#) {
        Some(HistoryLine::Record(r)) => assert_eq!(r.kind, Kind::Work),
        _ => panic!("record expected"),
    }
    assert!(history(br#"{"timestamp":"2026-10-11T09:00:00Z","type":"never_heard_of","payload":{}}"#).is_none());
}
