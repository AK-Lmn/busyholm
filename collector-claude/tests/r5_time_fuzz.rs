//! Round-5 fuzz for the timestamp parsers and the history line reader of the Claude
//! collector. Invented data only, seeded (BH_FUZZ_SEED, BH_FUZZ_ITERS).
//!
//! - `parse_iso_ms` must agree with an independent strict reference on every input the
//!   reference accepts, and must never panic on garbage.
//! - `epoch_to_ms` must follow its documented unit rule exactly.
//! - `history::record` must never panic and must stay consistent with `parse_iso_ms`.

use collector_claude::history::record;
use collector_claude::time::{epoch_to_ms, parse_iso_ms};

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
    std::env::var("BH_FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(0x7e57)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}
fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01, counted by walking years and months (independent of the
/// implementation under test, which uses Howard Hinnant's era algorithm).
fn ref_days(y: i64, m: i64, d: i64) -> i64 {
    let mut days = 0i64;
    if y >= 1970 {
        for yy in 1970..y {
            days += if is_leap(yy) { 366 } else { 365 };
        }
    } else {
        for yy in y..1970 {
            days -= if is_leap(yy) { 366 } else { 365 };
        }
    }
    for mm in 1..m {
        days += days_in_month(y, mm);
    }
    days + d - 1
}

/// The strict reference: a real civil date, valid time, optional fraction, `Z` only.
fn reference(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[b.len() - 1] != b'Z' {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> {
        let part = s.get(from..to)?;
        if part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut ms = 0i64;
    if b[19] == b'.' {
        let frac = s.get(20..b.len() - 1)?;
        if frac.is_empty() || !frac.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let padded: String = frac.chars().chain("000".chars()).take(3).collect();
        ms = padded.parse().ok()?;
    } else if b.len() != 20 {
        return None;
    }
    let total = ((ref_days(y, mo, d) * 24 + h) * 60 + mi) * 60 + sec;
    u64::try_from(total.checked_mul(1000)?.checked_add(ms)?).ok()
}

/// A random valid timestamp string.
fn valid_timestamp(rng: &mut Rng) -> String {
    let y = rng.range(1969, 2101);
    let mo = rng.range(1, 12);
    let d = rng.range(1, days_in_month(y, mo));
    let h = rng.range(0, 23);
    let mi = rng.range(0, 59);
    let sec = rng.range(0, 60);
    let frac = match rng.below(4) {
        0 => String::new(),
        n => {
            let digits = rng.range(1, 9);
            let mut f = String::new();
            for _ in 0..digits {
                f.push((b'0' + (rng.below(10) as u8)) as char);
            }
            let _ = n;
            format!(".{f}")
        }
    };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{sec:02}{frac}Z")
}

/// A mutated timestamp: one random edit of a valid one.
fn mutated(rng: &mut Rng, base: &str) -> String {
    let mut b = base.as_bytes().to_vec();
    match rng.below(6) {
        0 => {
            let i = rng.below(b.len() as u64) as usize;
            b[i] = b"0123456789-:T.Z+"[rng.below(16) as usize];
        }
        1 => {
            let i = rng.below(b.len() as u64) as usize;
            b.remove(i);
        }
        2 => {
            let i = rng.below(b.len() as u64) as usize;
            b.insert(i, b"0123456789-:T.Z+"[rng.below(16) as usize]);
        }
        3 => b.truncate(rng.below(b.len() as u64) as usize),
        4 => b.push(b"Z0.+"[rng.below(4) as usize]),
        _ => {
            let i = rng.below(b.len().saturating_sub(1) as u64) as usize;
            b.swap(i, i + 1);
        }
    }
    String::from_utf8_lossy(&b).into_owned()
}

#[test]
fn parse_iso_ms_agrees_with_the_strict_reference() {
    let mut rng = Rng(seed());
    let mut normalized = 0u64;
    for _ in 0..iters() {
        let base = valid_timestamp(&mut rng);
        let s = if rng.below(2) == 0 { base.clone() } else { mutated(&mut rng, &base) };
        let got = std::panic::catch_unwind(|| parse_iso_ms(&s)).expect("parse_iso_ms panicked");
        let want = reference(&s);
        match (got, want) {
            (Some(g), Some(w)) => assert_eq!(g, w, "seed {:#x} input {s:?}", seed()),
            (None, Some(w)) => panic!("seed {:#x} input {s:?}: refused a valid timestamp (want {w})", seed()),
            (Some(g), None) => {
                // The one known deliberate difference: a civil-impossible day within 1..=31
                // normalises forward instead of being refused. Count it; anything else is a bug.
                let b = s.as_bytes();
                let day_ok = s.get(8..10).and_then(|p| p.parse::<i64>().ok()).map_or(false, |d| (1..=31).contains(&d));
                let month_ok = s.get(5..7).and_then(|p| p.parse::<i64>().ok()).map_or(false, |m| (1..=12).contains(&m));
                assert!(b.len() >= 20 && day_ok && month_ok, "seed {:#x} input {s:?}: accepted what the reference refuses (got {g})", seed());
                normalized += 1;
            }
            (None, None) => {}
        }
    }
    eprintln!("parse_iso_ms: {normalized} civil-impossible dates normalised (documented gap)");
}

#[test]
fn parse_iso_ms_never_panics_on_garbage() {
    let mut rng = Rng(seed() ^ 0x9999);
    for _ in 0..iters() {
        let n = rng.below(48) as usize;
        let mut bytes = Vec::new();
        for _ in 0..n {
            bytes.push(rng.below(256) as u8);
        }
        let s = String::from_utf8_lossy(&bytes).into_owned();
        let _ = std::panic::catch_unwind(|| parse_iso_ms(&s)).expect("parse_iso_ms panicked on garbage");
    }
}

#[test]
fn epoch_to_ms_follows_its_documented_unit_rule() {
    let mut rng = Rng(seed() ^ 0xe0c4);
    for _ in 0..iters() {
        // Random f64 from random bits, plus values around the 1e11 unit threshold.
        let v = match rng.below(3) {
            0 => f64::from_bits(rng.next()),
            1 => rng.range(0, 200_000_000_000) as f64 / 1000.0,
            _ => 1e11 + (rng.range(-1000, 1000) as f64),
        };
        let got = std::panic::catch_unwind(|| epoch_to_ms(v)).expect("epoch_to_ms panicked");
        let want = if !v.is_finite() || v < 0.0 {
            None
        } else {
            let ms = if v >= 1e11 { v } else { v * 1000.0 };
            if ms > 9.0e15 {
                None
            } else {
                Some(ms.round() as u64)
            }
        };
        assert_eq!(got, want, "seed {:#x} input {v:e}", seed());
    }
}

#[test]
fn history_record_never_panics_and_stays_consistent() {
    let mut rng = Rng(seed() ^ 0x1ec0);
    let types = ["user", "assistant", "system", "summary", "queue-operation"];
    let stops = ["end_turn", "max_tokens", "refusal", "tool_use", "stop_sequence", "null"];
    for _ in 0..iters() {
        let line = match rng.below(4) {
            0 => {
                // Garbage bytes.
                let n = rng.below(64) as usize;
                let bytes: Vec<u8> = (0..n).map(|_| rng.below(256) as u8).collect();
                bytes
            }
            _ => {
                // A structured but random JSON line.
                let base = valid_timestamp(&mut rng);
                let ts = if rng.below(3) == 0 { base.clone() } else { mutated(&mut rng, &base) };
                let ty = types[rng.below(types.len() as u64) as usize];
                let stop = stops[rng.below(stops.len() as u64) as usize];
                let id = format!("msg_{:x}", rng.next());
                let v = serde_json::json!({
                    "type": ty,
                    "timestamp": ts,
                    "isMeta": rng.below(4) == 0,
                    "isSidechain": rng.below(4) == 0,
                    "isApiErrorMessage": rng.below(8) == 0,
                    "toolUseResult": if rng.below(2) == 0 { serde_json::json!({"stdout": "x"}) } else { serde_json::Value::Null },
                    "message": {"id": id, "stop_reason": if stop == "null" { serde_json::Value::Null } else { serde_json::json!(stop) }},
                });
                // Sometimes drop or corrupt a field.
                let mut v = v;
                if rng.below(5) == 0 {
                    v.as_object_mut().unwrap().remove("timestamp");
                }
                if rng.below(7) == 0 {
                    v["message"] = serde_json::json!("not an object");
                }
                serde_json::to_vec(&v).unwrap()
            }
        };
        let main = rng.below(2) == 0;
        let got = std::panic::catch_unwind(|| record(&line, main)).expect("history::record panicked");
        if let Some(r) = got {
            // The time must be exactly what parse_iso_ms says of the line's timestamp.
            let v: serde_json::Value = serde_json::from_slice(&line).unwrap();
            let ts = v.get("timestamp").and_then(|t| t.as_str()).unwrap_or("");
            assert_eq!(Some(r.at), parse_iso_ms(ts), "seed {:#x} line {line:?}", seed());
        }
    }
}
