//! Round-5 fuzz for the shim's privacy edge (`allowlist::filter_hook`,
//! `allowlist::filter_statusline`). Invented data only, seeded (BH_FUZZ_SEED, BH_FUZZ_ITERS).
//!
//! - Never panics on any input.
//! - The output names only allowlisted keys, and a canary planted in a field that is not
//!   read never reaches the output.
//! - A canary in a closed-vocabulary field comes out as the mapped word, never as itself.
//! - Filtering is idempotent: filtering the output changes nothing.

use busyholm_shim::allowlist::{filter_hook, filter_statusline};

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
}

fn iters() -> u64 {
    std::env::var("BH_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
}
fn seed() -> u64 {
    std::env::var("BH_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0xa110c)
}

const CANARY: &str = "BHCANARY_r5_fuzz_9f3a7c";

const HOOK_KEYS: &[&str] = &[
    "hook_event_name", "session_id", "agent_id", "prompt_id", "turn_id", "tool_use_id", "request_id",
    "tool_name", "host", "timestamp", "source", "reason", "notification_type", "error", "is_interrupt",
];

/// A random JSON value, with the canary planted in strings half the time.
fn random_value(rng: &mut Rng, depth: usize) -> serde_json::Value {
    match rng.below(if depth == 0 { 5 } else { 8 }) {
        0 => serde_json::Value::Null,
        1 => serde_json::json!(rng.below(2) == 0),
        2 => serde_json::json!(rng.next() as i64),
        3 => serde_json::json!(if rng.below(2) == 0 { CANARY.to_string() } else { format!("v{:x}", rng.next()) }),
        4 => serde_json::json!(rng.next() as f64 / 8.0),
        5 => {
            let n = rng.below(4);
            serde_json::Value::Array((0..n).map(|_| random_value(rng, depth - 1)).collect())
        }
        _ => {
            let n = rng.below(4);
            let mut m = serde_json::Map::new();
            for i in 0..n {
                m.insert(format!("k{i}_{:x}", rng.below(0xffff)), random_value(rng, depth - 1));
            }
            serde_json::Value::Object(m)
        }
    }
}

/// A random hook body: allowlisted names with random values, plus fields that must never be read.
fn random_hook(rng: &mut Rng) -> Vec<u8> {
    let events = [
        "SessionStart", "SessionEnd", "Notification", "StopFailure", "PostToolUse", "PostToolUseFailure",
        "PreToolUse", "UserPromptSubmit", "SubagentStop", "PreCompact", "Stop", "",
    ];
    let mut m = serde_json::Map::new();
    m.insert("hook_event_name".into(), serde_json::json!(events[rng.below(events.len() as u64) as usize]));
    for key in ["session_id", "agent_id", "prompt_id", "turn_id", "tool_use_id", "request_id", "tool_name", "host", "source", "reason", "notification_type", "error"] {
        if rng.below(2) == 0 {
            m.insert(key.into(), random_value(rng, 2));
        }
    }
    if rng.below(2) == 0 {
        m.insert("timestamp".into(), random_value(rng, 1));
    }
    if rng.below(2) == 0 {
        m.insert("is_interrupt".into(), random_value(rng, 1));
    }
    // Fields the shim must never read, with the canary inside.
    m.insert("message".into(), serde_json::json!({"content": CANARY, "role": "user"}));
    m.insert("tool_input".into(), serde_json::json!({"command": CANARY}));
    m.insert("cwd".into(), serde_json::json!(format!("/Users/x/{CANARY}")));
    m.insert("transcript_path".into(), serde_json::json!(CANARY));
    m.insert("permission_mode".into(), serde_json::json!(CANARY));
    if rng.below(3) == 0 {
        // Not an object at all, or broken JSON.
        return match rng.below(3) {
            0 => serde_json::to_vec(&serde_json::json!([1, 2, CANARY])).unwrap(),
            1 => format!("{{\"hook_event_name\":\"SessionStart\",\"message\":\"{CANARY}\"}}").into_bytes(),
            _ => (0..rng.below(32)).map(|_| rng.below(256) as u8).collect(),
        };
    }
    serde_json::to_vec(&serde_json::Value::Object(m)).unwrap()
}

#[test]
fn filter_hook_never_panics_and_never_leaks_the_canary() {
    let mut rng = Rng(seed());
    for _ in 0..iters() {
        let input = random_hook(&mut rng);
        let out = std::panic::catch_unwind(|| filter_hook(&input)).expect("filter_hook panicked");
        let Some(bytes) = out else { continue };
        let text = String::from_utf8_lossy(&bytes);
        // The canary may only appear inside a value that passed an id/name validator.
        // It holds underscores, which only the tool-name validator allows.
        if text.contains(CANARY) {
            let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let obj = v.as_object().unwrap();
            for (k, val) in obj {
                if let Some(s) = val.as_str() {
                    if s.contains(CANARY) {
                        assert_eq!(k, "tool_name", "seed {:#x}: canary leaked through {k}", seed());
                        assert!(s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b) || b == b'_'), "seed {:#x}: canary through tool_name unvalidated", seed());
                    }
                }
            }
        }
        // Only allowlisted keys.
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        for k in v.as_object().unwrap().keys() {
            assert!(HOOK_KEYS.contains(&k.as_str()), "seed {:#x}: unexpected key {k}", seed());
        }
        // Idempotent.
        let again = filter_hook(&bytes);
        match again {
            Some(b2) => {
                let v2: serde_json::Value = serde_json::from_slice(&b2).unwrap();
                assert_eq!(v, v2, "seed {:#x}: not idempotent", seed());
            }
            None => panic!("seed {:#x}: output refused on the second pass", seed()),
        }
    }
}

#[test]
fn closed_vocabularies_map_the_canary_to_a_fixed_word() {
    for (event, field) in [
        ("SessionStart", "source"),
        ("SessionEnd", "reason"),
        ("SubagentStop", "reason"),
        ("Notification", "notification_type"),
        ("StopFailure", "error"),
    ] {
        let body = format!(r#"{{"hook_event_name":"{event}","{field}":"{CANARY}"}}"#);
        let out = filter_hook(body.as_bytes()).expect("a body with an event name is sent");
        let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
        let got = v.get(field).and_then(|x| x.as_str()).unwrap_or("");
        assert_ne!(got, CANARY, "{event}.{field}: the canary passed through");
        assert!(!got.is_empty(), "{event}.{field}: the mapped word is missing");
    }
    // An unknown host is dropped, a known one kept.
    let body = format!(r#"{{"hook_event_name":"SessionStart","host":"{CANARY}"}}"#);
    let v: serde_json::Value = serde_json::from_slice(&filter_hook(body.as_bytes()).unwrap()).unwrap();
    assert!(v.get("host").is_none(), "an unknown host must be dropped");
    let body = r#"{"hook_event_name":"SessionStart","host":"cli"}"#;
    let v: serde_json::Value = serde_json::from_slice(&filter_hook(body.as_bytes()).unwrap()).unwrap();
    assert_eq!(v.get("host").and_then(|x| x.as_str()), Some("cli"));
}

#[test]
fn filter_statusline_never_panics_and_keeps_only_the_windows() {
    let mut rng = Rng(seed() ^ 0x57a715);
    for _ in 0..iters() {
        let input = {
            let mut m = serde_json::Map::new();
            if rng.below(2) == 0 {
                m.insert("session_id".into(), serde_json::json!(format!("{:032x}", rng.next())));
            } else {
                m.insert("session_id".into(), random_value(&mut rng, 1));
            }
            let mut limits = serde_json::Map::new();
            for w in ["five_hour", "seven_day", "other_window"] {
                if rng.below(2) == 0 {
                    let mut one = serde_json::Map::new();
                    // Half the time a valid window, half the time random values.
                    if rng.below(2) == 0 {
                        one.insert("used_percentage".into(), serde_json::json!(rng.below(101) as f64));
                        one.insert("resets_at".into(), serde_json::json!(1_700_000_000_000u64 + rng.below(1_000_000)));
                    } else {
                        one.insert("used_percentage".into(), random_value(&mut rng, 1));
                        one.insert("resets_at".into(), random_value(&mut rng, 1));
                    }
                    one.insert("extra".into(), serde_json::json!(CANARY));
                    limits.insert(w.into(), serde_json::Value::Object(one));
                }
            }
            m.insert("rate_limits".into(), serde_json::Value::Object(limits));
            m.insert("message".into(), serde_json::json!(CANARY));
            m.insert("cwd".into(), serde_json::json!(CANARY));
            let mut bytes = serde_json::to_vec(&serde_json::Value::Object(m)).unwrap();
            if rng.below(4) == 0 {
                bytes = (0..rng.below(32)).map(|_| rng.below(256) as u8).collect();
            }
            bytes
        };
        let out = std::panic::catch_unwind(|| filter_statusline(&input)).expect("filter_statusline panicked");
        let Some(bytes) = out else { continue };
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(CANARY), "seed {:#x}: canary leaked: {text}", seed());
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let obj = v.as_object().unwrap();
        for k in obj.keys() {
            assert!(matches!(k.as_str(), "session_id" | "rate_limits"), "seed {:#x}: unexpected key {k}", seed());
        }
        if let Some(limits) = obj.get("rate_limits").and_then(|l| l.as_object()) {
            assert!(!limits.is_empty());
            for (w, one) in limits {
                assert!(matches!(w.as_str(), "five_hour" | "seven_day"), "seed {:#x}: unexpected window {w}", seed());
                let one = one.as_object().unwrap();
                for k in one.keys() {
                    assert!(matches!(k.as_str(), "used_percentage" | "resets_at"), "seed {:#x}: unexpected window key {k}", seed());
                }
            }
        }
    }
}
