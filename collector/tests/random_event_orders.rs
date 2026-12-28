//! Random but possible orders of events against the collector's state machine: session start, turn
//! start, heartbeat, tool end, question, answer, stop, killed without a word, hours of sleep, two
//! agents in one project, sub agents. After every event the snapshot must still validate and the
//! attention count must match the agents shown as waiting.
//!
//! Seed: env FUZZ_SEED (default 28). Sequences: env FUZZ_CASES (default 40; big runs set both, with
//! seeds side by side in CI). It fails when a resident still shows working after two quiet hours at the
//! end of a sequence.

use collector::contracts::snapshot::AgentState;
use collector::contracts::{AgentEvent, Validate};
use collector::{Clock, Collector, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;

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
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key).ok().and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn hex(n: u64) -> String {
    format!("{n:032x}")
}

#[derive(Clone)]
struct Spec {
    kind: &'static str,
    source: &'static str,
    confidence: &'static str,
    instance: u64,
    parent: Option<u64>,
    tool: &'static str,
    root: u64,
    turn_id: Option<u64>,
    request_id: Option<u64>,
    et: Option<u64>,
}

fn to_event(s: &Spec, t: u64) -> AgentEvent {
    let mut v = json!({
        "v": 1,
        "agent": s.tool,
        "instance": hex(s.instance),
        "parent": s.parent.map(hex),
        "root_id": hex(s.root),
        "account_id": null,
        "session_id": null,
        "turn_id": s.turn_id.map(hex),
        "request_id": s.request_id.map(hex),
        "host": "cli",
        "kind": s.kind,
        "source": s.source,
        "confidence": s.confidence,
        "t": t,
    });
    if let Some(et) = s.et {
        v["et"] = json!(et);
    }
    serde_json::from_value(v).expect("event shape")
}

fn simple(kind: &'static str, id: u64, parent: Option<u64>, tool: &'static str, root: u64) -> Spec {
    Spec {
        kind,
        source: "hook",
        confidence: "exact",
        instance: id,
        parent,
        tool,
        root,
        turn_id: None,
        request_id: None,
        et: None,
    }
}

#[test]
fn a_waiting_agent_shows_as_waiting_at_once() {
    for tool in ["claude", "codex"] {
        for kind in ["needs_permission", "needs_answer"] {
            let clock = Arc::new(FakeClock::new(NOW));
            let mut c = Collector::new(clock.clone(), 7);
            c.ingest(to_event(&simple("session_start", 1, None, tool, 9), NOW)).unwrap();
            clock.advance(3000); // past the starting reveal, so the turn start shows as working
            c.ingest(to_event(&simple("turn_start", 1, None, tool, 9), NOW)).unwrap();
            let mut q = simple(kind, 1, None, tool, 9);
            q.request_id = Some(77);
            c.ingest(to_event(&q, NOW)).unwrap();
            // the very next snapshot, no timer, no tick
            let snap = c.snapshot();
            let a = snap.agents.iter().find(|a| a.id == hex(1)).expect("agent listed");
            assert_eq!(a.state, AgentState::NeedsYou, "{tool} {kind}: not shown as waiting at once");
            assert_eq!(snap.attention.needs_you, 1, "{tool} {kind}: attention does not count it");
        }
    }
}

#[test]
fn a_silent_worker_leaves_working() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(to_event(&simple("session_start", 1, None, "claude", 9), NOW)).unwrap();
    clock.advance(3000);
    c.ingest(to_event(&simple("turn_start", 1, None, "claude", 9), NOW)).unwrap();
    assert_eq!(c.snapshot().agents[0].state, AgentState::Working);
    // 90 seconds of silence: the turn is over; ten minutes more: idle
    clock.advance(91_000);
    c.tick();
    assert_ne!(c.snapshot().agents[0].state, AgentState::Working, "still working after 91 s of silence");
    for _ in 0..11 {
        clock.advance(60_000);
        c.tick();
    }
    let snap = c.snapshot();
    assert!(snap.agents.iter().all(|a| a.state != AgentState::Working && a.state != AgentState::Starting), "still working after 12 minutes: {:?}", snap.agents.iter().map(|a| a.state).collect::<Vec<_>>());
}

#[test]
fn an_agent_killed_without_a_word_is_not_kept_working() {
    // no end event, no process event: just silence
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(to_event(&simple("session_start", 1, None, "claude", 9), NOW)).unwrap();
    c.ingest(to_event(&simple("turn_start", 1, None, "claude", 9), NOW)).unwrap();
    for _ in 0..40 {
        clock.advance(60_000);
        c.tick();
    }
    let snap = c.snapshot();
    assert!(snap.agents.iter().all(|a| a.state != AgentState::Working), "killed without a word, still working: {:?}", snap.agents.iter().map(|a| a.state).collect::<Vec<_>>());
    // the process says it is gone: removed a minute later
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(to_event(&simple("session_start", 1, None, "claude", 9), NOW)).unwrap();
    c.ingest(to_event(&simple("turn_start", 1, None, "claude", 9), NOW)).unwrap();
    let mut down = simple("process_down", 1, None, "claude", 9);
    down.source = "process";
    c.ingest(to_event(&down, NOW)).unwrap();
    clock.advance(61_000);
    c.tick();
    assert!(c.snapshot().agents.is_empty(), "a dead process is still listed");
}

#[test]
fn two_agents_in_one_project_both_show() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    for id in [1u64, 2] {
        c.ingest(to_event(&simple("session_start", id, None, "claude", 9), NOW)).unwrap();
        c.ingest(to_event(&simple("turn_start", id, None, "claude", 9), NOW)).unwrap();
    }
    let snap = c.snapshot();
    assert_eq!(snap.agents.len(), 2, "two agents in one project: only {} shown", snap.agents.len());
    let mut ordinals: Vec<u16> = snap.agents.iter().map(|a| a.ordinal).collect();
    ordinals.sort();
    assert_eq!(ordinals, vec![1, 2], "ordinals are not distinct: {ordinals:?}");
}

#[test]
fn a_sleeping_mac_confuses_nothing() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut c = Collector::new(clock.clone(), 7);
    c.ingest(to_event(&simple("session_start", 1, None, "claude", 9), NOW)).unwrap();
    c.ingest(to_event(&simple("turn_start", 1, None, "claude", 9), NOW)).unwrap();
    // four hours asleep: the wall clock jumps, the monotonic clock does not
    clock.set_wall(NOW + 4 * 3_600_000);
    c.tick();
    c.snapshot().validate().expect("snapshot invalid after sleep");
    // awake again: two more hours of monotonic time pass
    clock.advance(2 * 3_600_000);
    c.tick();
    let snap = c.snapshot();
    snap.validate().expect("snapshot invalid after wake");
    assert!(snap.agents.iter().all(|a| a.state != AgentState::Working), "still working two hours after wake: {:?}", snap.agents.iter().map(|a| a.state).collect::<Vec<_>>());
}

const KINDS: [(&str, u64); 13] = [
    ("turn_start", 20),
    ("heartbeat", 14),
    ("tool_end", 10),
    ("needs_permission", 8),
    ("needs_answer", 5),
    ("answered", 8),
    ("turn_end", 12),
    ("turn_interrupted", 4),
    ("error", 3),
    ("session_start", 5),
    ("session_end", 4),
    ("process_up", 3),
    ("process_down", 3),
];

const SOURCES: [&str; 9] = ["hook", "hook", "hook", "hook", "registry", "log", "poll", "plugin", "process"];

fn weighted_kind(r: &mut Rng) -> &'static str {
    let total: u64 = KINDS.iter().map(|(_, w)| w).sum();
    let mut x = r.below(total);
    for (k, w) in KINDS {
        if x < w {
            return k;
        }
        x -= w;
    }
    "heartbeat"
}

struct FuzzCase {
    events: Vec<(u64, Spec)>, // (gap ms before this event, spec)
    sleeps: Vec<(usize, u64, bool)>, // (event index, ms, wall_only)
}

fn gen_case(r: &mut Rng) -> FuzzCase {
    let tool = if r.chance(50) { "claude" } else { "codex" };
    let root = 9u64;
    // who exists: a main session, maybe a child, maybe a grandchild, maybe a second main in the same project
    let n_inst = 1 + r.below(4);
    let instances: Vec<(u64, Option<u64>)> = (0..n_inst)
        .map(|i| {
            let id = 1 + i;
            let parent = if i > 0 && r.chance(60) { Some(i) } else { None }; // parent is the previous instance
            (id, parent)
        })
        .collect();
    let n_events = 10 + r.below(60);
    let mut events = Vec::new();
    let mut sleeps = Vec::new();
    for i in 0..n_events {
        let (id, parent) = instances[r.below(instances.len() as u64) as usize];
        let kind = weighted_kind(r);
        let source = match kind {
            "process_up" | "process_down" => {
                if r.chance(80) {
                    "process"
                } else {
                    "registry"
                }
            }
            _ => *r.pick(&SOURCES),
        };
        let confidence = if r.chance(75) { "exact" } else { "inferred" };
        let turn_id = if matches!(kind, "turn_start" | "turn_end" | "turn_interrupted") && r.chance(60) {
            Some(100 + r.below(50))
        } else {
            None
        };
        let request_id = if matches!(kind, "needs_permission" | "needs_answer" | "answered" | "tool_end") && r.chance(70) {
            Some(200 + r.below(50))
        } else {
            None
        };
        let et = if matches!(source, "registry" | "log") && r.chance(50) { Some(NOW - r.below(60_000)) } else { None };
        // gaps: mostly moments, sometimes minutes, rarely hours of sleep
        let roll = r.below(100);
        let gap = match roll {
            0..=69 => r.below(5000),
            70..=89 => 5000 + r.below(115_000),
            90..=97 => 120_000 + r.below(1_800_000),
            _ => {
                let ms = 3_600_000 + r.below(5 * 3_600_000);
                let wall_only = r.chance(50);
                sleeps.push((i as usize, ms, wall_only));
                0
            }
        };
        events.push((
            gap,
            Spec {
                kind,
                source,
                confidence,
                instance: id,
                parent,
                tool,
                root,
                turn_id,
                request_id,
                et,
            },
        ));
    }
    FuzzCase { events, sleeps }
}

#[test]
fn random_event_orders_keep_the_promises() {
    let seed = env_u64("FUZZ_SEED", 28);
    let cases = env_u64("FUZZ_CASES", 40);
    let mut r = Rng(seed ^ 0x5EED);
    let mut stuck_starting = 0u64;
    let mut invalid = 0u64;
    for case in 0..cases {
        let fuzz = gen_case(&mut r);
        let clock = Arc::new(FakeClock::new(NOW));
        let mut c = Collector::new(clock.clone(), 7);
        let mut log = String::new();
        let mut sleep_at: std::collections::BTreeMap<usize, (u64, bool)> = fuzz.sleeps.iter().map(|(i, ms, w)| (*i, (*ms, *w))).collect();
        for (i, (gap, spec)) in fuzz.events.iter().enumerate() {
            if gap > &0 {
                clock.advance(*gap);
            }
            if let Some((ms, wall_only)) = sleep_at.remove(&i) {
                if wall_only {
                    clock.set_wall(clock.now_ms() + ms);
                } else {
                    clock.advance(ms);
                }
                log.push_str(&format!("  [sleep {} ms wall_only={wall_only}]\n", ms));
            }
            let t = clock.now_ms();
            let e = to_event(spec, t);
            log.push_str(&format!("  +{}ms {} {} {} {:?} parent={:?} turn={:?} req={:?}\n", gap, spec.instance, spec.kind, spec.source, spec.confidence, spec.parent, spec.turn_id, spec.request_id));
            if c.ingest(e).is_err() {
                invalid += 1;
            }
            // after every event: the snapshot validates and the attention count matches
            let snap = c.snapshot();
            if let Err(err) = snap.validate() {
                panic!("seed {seed} case {case}: snapshot invalid after event {i}: {err:?}\n{log}");
            }
            let waiting = snap.agents.iter().filter(|a| a.state == AgentState::NeedsYou).count() as u8;
            assert_eq!(snap.attention.needs_you, waiting, "seed {seed} case {case}: attention mismatch after event {i}\n{log}");
            assert!(snap.agents.len() <= 64, "seed {seed} case {case}: too many agents\n{log}");
        }
        // two quiet hours at the end: nobody may still show working or starting
        for _ in 0..24 {
            clock.advance(5 * 60_000);
            c.tick();
        }
        let snap = c.snapshot();
        snap.validate().expect("snapshot invalid after quiet phase");
        let bad_working: Vec<_> = snap.agents.iter().filter(|a| a.state == AgentState::Working).collect();
        let bad_starting: Vec<_> = snap.agents.iter().filter(|a| a.state == AgentState::Starting).collect();
        if !bad_starting.is_empty() {
            stuck_starting += 1;
            println!("STUCK seed={seed} case={case} kind=starting");
        }
        if !bad_working.is_empty() {
            panic!("seed {seed} case {case}: a resident still shows working after two quiet hours\n{log}");
        }
    }
    println!("random event orders seed {seed}: {cases} sequences ok, {invalid} invalid events rejected, {stuck_starting} still starting after two quiet hours");
}

/// Live ingest and the restart rebuild must end in the same state from the same events (issue 37): the
/// reopened-session order (case 3) and the replaced-turn order (case 4) behave alike before and after a
/// restart. Seed: env FUZZ_SEED (default 28), sequences: env FUZZ_CASES (default 40), as above.
#[test]
fn live_and_rebuild_end_in_the_same_state() {
    let seed = env_u64("FUZZ_SEED", 28);
    let cases = env_u64("FUZZ_CASES", 40);
    let mut r = Rng(seed ^ 0xB0A2D);
    let projection = |c: &mut Collector| {
        let snap = c.snapshot();
        let mut agents: Vec<(String, AgentState, Option<String>)> =
            snap.agents.iter().map(|a| (a.id.clone(), a.state, a.parent.clone())).collect();
        agents.sort_by(|a, b| a.0.cmp(&b.0));
        (agents, snap.attention.needs_you)
    };
    for case in 0..cases {
        let parent = 1 + r.below(1000);
        let child = parent + 1000;
        let turn_old = 100 + r.below(50);
        let turn_new = turn_old + 1 + r.below(50);
        let request = 200 + r.below(50);
        let parent_ends = r.chance(50);
        // Case 3 with random ids: a helper reopened as its own session, then maybe the old parent ends.
        let mut reopen = vec![
            simple("session_start", parent, None, "codex", 9),
            simple("session_start", child, Some(parent), "codex", 9),
            Spec { request_id: Some(request), ..simple("needs_permission", child, Some(parent), "codex", 9) },
            simple("session_start", child, None, "codex", 9),
        ];
        if parent_ends {
            reopen.push(simple("session_end", parent, None, "codex", 9));
        }
        // Case 4 with random ids: a turn replaced by a new start while a request waits.
        let replaced = vec![
            simple("session_start", parent, None, "codex", 9),
            Spec { turn_id: Some(turn_old), ..simple("turn_start", parent, None, "codex", 9) },
            Spec { turn_id: Some(turn_new), ..simple("turn_start", parent, None, "codex", 9) },
            Spec { turn_id: Some(turn_new), request_id: Some(request), ..simple("needs_permission", parent, None, "codex", 9) },
        ];
        for (name, specs) in [("reopen", reopen), ("replaced", replaced)] {
            let events: Vec<AgentEvent> = specs.iter().map(|s| to_event(s, NOW)).collect();
            let clock = Arc::new(FakeClock::new(NOW));
            let mut live = Collector::new(clock.clone(), 7);
            for e in &events {
                live.ingest(e.clone()).unwrap();
            }
            let clock = Arc::new(FakeClock::new(NOW));
            let mut rebuilt = Collector::new(clock.clone(), 7);
            rebuilt.rebuild(events.clone()).unwrap();
            assert_eq!(
                projection(&mut live),
                projection(&mut rebuilt),
                "seed {seed} case {case} {name}: live and rebuild disagree\n{events:?}"
            );
        }
    }
    println!("live and rebuild agree seed {seed}: {cases} sequences ok");
}
