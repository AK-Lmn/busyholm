//! Review r1 M5, end to end: a Codex rollout that appears in the middle of the service's one-second polling period
//! reaches a snapshot before the next poll, because the watch's file notice wakes the service.
//! Real sidecar, real notify watcher, synthetic rollout lines only. Fake monotonic time keeps the period from elapsing
//! while the real notification and disk writes finish.
use std::{io::Write, sync::{Arc, mpsc}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use collector::{Clock, CollectorOutput, EventBus, FakeClock};
use serde_json::{json, Value};
use sidecar::Roots;

const POLL_MS: u64 = 1_000;

fn line(at: u64, kind: &str, payload: Value) -> String {
    format!("{}\n", json!({"timestamp": at, "type": kind, "payload": payload}))
}
fn codex_agents(v: &Value) -> usize {
    v["data"]["agents"].as_array().map_or(0, |a| a.iter().filter(|x| x["tool"] == "codex").count())
}

#[test]
fn m5_a_new_codex_rollout_wakes_before_the_next_poll() {
    let base = std::env::temp_dir().canonicalize().unwrap().join(format!("bh-fixa-m5-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let day = base.join("codex/sessions/2026/10/12");
    std::fs::create_dir_all(&day).unwrap();
    let roots = Roots { claude: None, codex_sessions: Some(base.join("codex/sessions")) };
    let clock = Arc::new(FakeClock::new(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64));
    let service_clock: Arc<dyn Clock> = clock.clone();
    let data = base.join("data");
    let bus = EventBus::bounded(256);
    let sender = bus.sender();
    let (tx, rx) = mpsc::channel::<(Instant, Value)>();
    let handle = std::thread::spawn(move || sidecar::run(data, 1, &roots, service_clock, bus, move |o: CollectorOutput| {
        let _ = tx.send((Instant::now(), serde_json::to_value(&o).unwrap()));
        Ok(())
    }));
    // Let the service start and go quiet.
    while rx.recv_timeout(Duration::from_millis(600)).is_ok() {}
    let mut latencies = Vec::new();
    for n in 0..3u32 {
        // Stay in the first one-second period. The 300 ms spacing also passes the snapshot throttle.
        let target = 300 + 300 * u64::from(n);
        let now = clock.monotonic_ms();
        assert!(now <= target, "fake clock passed the round offset");
        clock.advance(target - now);
        let before = Instant::now();
        let mut f = std::fs::File::create(day.join(format!("rollout-m5-{n}.jsonl"))).unwrap();
        let at = clock.now_ms();
        f.write_all(line(at, "session_meta", json!({"id": format!("m5-session-{n}"), "source": "cli"})).as_bytes()).unwrap();
        f.write_all(line(at, "event_msg", json!({"type": "task_started", "turn_id": "t1"})).as_bytes()).unwrap();
        f.sync_all().unwrap();
        drop(f);
        // Release a notice that arrived before the write finished through the 25 ms wake gap, without reaching the poll.
        clock.advance(30);
        let seen = loop {
            let (at, v) = rx.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|error| panic!("the file notice wakes the service before the one-second poll in round {n}: {error}"));
            assert!(clock.monotonic_ms() < POLL_MS, "the periodic poll became due before the snapshot");
            if v["type"] == "snapshot" && codex_agents(&v) as u32 > n { break at; }
        };
        latencies.push(seen.duration_since(before));
        while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
    }
    sender.shutdown().unwrap();
    handle.join().unwrap().unwrap();
    eprintln!("m5: rollout-to-snapshot real latencies {latencies:?} (fake monotonic {} ms)", clock.monotonic_ms());
    assert!(clock.monotonic_ms() < POLL_MS, "the test crossed the periodic poll");
}
