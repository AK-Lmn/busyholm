// Invented rollout records following Codex 0.180.0 TurnCompleteEvent and ErrorEvent.
use std::sync::Arc;
use collector::{Adapter, AdapterContext, Collector, FakeClock, IdentityHasher};
use collector::contracts::snapshot::AgentState;
use collector_codex::{CodexAdapter, RolloutStream};
use serde_json::{json, Value};

fn complete(turn: &str, info: Value) -> Value {
    json!({"type":"task_complete","root_turn_id":turn,"turn_id":turn,"last_agent_message":null,
        "error":{"message":"invented private error","codex_error_info":info},
        "started_at":1791806400,"completed_at":1791806401,"duration_ms":1000})
}

struct Run { clock: Arc<FakeClock>, ctx: AdapterContext, core: Collector, adapter: CodexAdapter, stream: RolloutStream }

impl Run {
    fn new() -> Self {
        let clock = Arc::new(FakeClock::new(1_791_806_401_000));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new(collector::private_io::random().unwrap()) };
        let mut run = Self { clock: clock.clone(), ctx, core: Collector::new(clock, 1), adapter: CodexAdapter::new(), stream: RolloutStream::default() };
        run.line("session_meta", json!({"id":"main","source":"cli"}));
        run
    }
    fn line(&mut self, kind: &str, payload: Value) {
        let line = json!({"timestamp":"2026-10-12T12:00:01.000Z","type":kind,"payload":payload});
        for e in self.adapter.decode_record(&mut self.stream, &serde_json::to_vec(&line).unwrap(), &self.ctx).unwrap() {
            assert!(!serde_json::to_string(&e).unwrap().contains("invented private error"));
            self.core.ingest(e).unwrap();
        }
    }
    fn hook(&mut self, name: &str, mut body: Value) {
        body["hook_event_name"] = json!(name);
        body["session_id"] = json!("main");
        for e in self.adapter.map_hook(&serde_json::to_vec(&body).unwrap(), &self.ctx).unwrap() { self.core.ingest(e).unwrap(); }
    }
    fn prompt(&mut self, turn: &str) {
        self.hook("UserPromptSubmit", json!({"turn_id":turn,
            "transcript_path":null,"cwd":"/invented","model":"example","permission_mode":"default","prompt":"hello"}));
    }
    fn state(&self) -> AgentState {
        self.core.snapshot().agents[0].state
    }
}

#[test]
fn failed_completion_is_an_error_even_just_after_the_prompt_hook() {
    let mut run = Run::new();
    run.prompt("t1");
    run.line("event_msg", complete("t1", json!("unauthorized")));
    assert_eq!(run.core.snapshot().agents[0].state, AgentState::Error);
}

#[test]
fn failed_completion_does_not_earn_a_finished_turn() {
    let mut run = Run::new();
    run.line("event_msg", json!({"type":"task_started","turn_id":"t1"}));
    run.line("event_msg", complete("t1", json!({"response_stream_disconnected":{"http_status_code":502}})));
    assert_eq!(run.core.snapshot().agents[0].state, AgentState::Error);
    assert!(run.core.ledger().days.values().flat_map(|day| day.values()).all(|counts| counts.turns == 0));
}

#[test]
fn a_copied_failure_cannot_end_a_new_permission_or_a_retry() {
    let mut run = Run::new();
    run.prompt("t1");
    run.line("event_msg", complete("t1", Value::Null));
    run.prompt("t2");
    let hook = json!({"hook_event_name":"PermissionRequest","session_id":"main","turn_id":"t2",
        "cwd":"/invented","model":"example","permission_mode":"default","transcript_path":null,
        "tool_name":"Bash","tool_input":{"command":"echo hello"}});
    for e in run.adapter.map_hook(&serde_json::to_vec(&hook).unwrap(), &run.ctx).unwrap() { run.core.ingest(e).unwrap(); }
    for id in ["t1", "other"] {
        run.line("event_msg", complete(id, json!("server_overloaded")));
        assert!(run.adapter.waiting());
        assert_eq!(run.core.snapshot().agents[0].state, AgentState::NeedsYou);
    }
    run.line("event_msg", complete("t2", json!("future_error")));
    assert!(!run.adapter.waiting());
    assert_eq!(run.core.snapshot().agents[0].state, AgentState::Error);
}

#[test]
fn import_closes_failed_work_but_keeps_old_and_successful_completions() {
    use collector::history::{number, Kind};
    use collector_codex::{history, HistoryLine};
    let record = |payload: Value| {
        let line = json!({"timestamp":"2026-10-12T12:00:01.000Z","type":"event_msg","payload":payload});
        let Some(HistoryLine::Record(record)) = history(&serde_json::to_vec(&line).unwrap()) else { panic!("missing record") };
        record.kind
    };
    assert_eq!(record(complete("t1", json!("unauthorized"))), Kind::Failed);
    for payload in [json!({"type":"task_complete","turn_id":"t2","last_agent_message":null}),
                    json!({"type":"task_complete","turn_id":"t2","last_agent_message":null,"error":null})] {
        assert_eq!(record(payload), Kind::End(number("t2")));
    }
}

#[test]
fn explicit_usage_limits_stay_limited_and_stream_retries_are_not_terminal() {
    let mut run = Run::new();
    run.prompt("t1");
    run.line("event_msg", json!({"type":"stream_error","message":"retrying","codex_error_info":null}));
    assert_eq!(run.core.snapshot().attention.needs_you, 0);
    assert!(run.core.ledger().days.values().flat_map(|day| day.values()).all(|counts| counts.errors == 0));
    run.line("event_msg", complete("t1", json!("usage_limit_exceeded")));
    assert_eq!(run.core.snapshot().agents[0].state, AgentState::Limited);
    assert_eq!(run.core.snapshot().agents[0].limited_until, None);
}

/// A Stop hook is not authoritative: another hook can block it and Codex continues the same turn
/// (codex-rs/core/src/session/turn.rs). When the rollout then records a terminal failure for that
/// turn, the failure shows at once as Error. The finished-turn credit the Stop hook gave earlier
/// simply stays; the state, not the ledger, carries the correction (review: the uncount targeted
/// the wrong day across midnight and did not survive a restart).
#[test]
fn a_same_turn_failure_supersedes_a_stop_hook_end() {
    let mut run = Run::new();
    run.prompt("t1");
    run.clock.advance(3_000); // past the Starting grace
    run.hook("Stop", json!({"turn_id":"t1"}));
    assert_eq!(run.state(), AgentState::YourTurn);
    // Another hook blocked the stop; the turn continues with tool work.
    run.hook("PreToolUse", json!({"turn_id":"t1","tool_name":"Bash","tool_use_id":"call_continued"}));
    assert_eq!(run.state(), AgentState::YourTurn);
    // The rollout records the terminal failure for the same turn.
    run.line("event_msg", complete("t1", json!("unauthorized")));
    assert_eq!(run.state(), AgentState::Error);
    // The finished-turn credit the Stop hook gave earlier stays; the state shows the failure.
    assert!(run.core.ledger().days.values().flat_map(|day| day.values()).any(|counts| counts.turns == 1));
    // The same failure twice still counts one error.
    run.line("event_msg", complete("t1", json!("unauthorized")));
    assert_eq!(run.state(), AgentState::Error);
    assert!(run.core.ledger().days.values().flat_map(|day| day.values()).all(|counts| counts.errors <= 1));
}

/// An older or copied rollout with another turn id must not turn a quiet newer YourTurn into Error
/// (review: the mismatched-failure guard only protected active or waiting work, not a quiet turn).
#[test]
fn a_mismatched_failure_does_not_turn_a_quiet_your_turn_into_error() {
    let mut run = Run::new();
    run.prompt("t1");
    run.clock.advance(3_000);
    run.hook("Stop", json!({"turn_id":"t1"}));
    assert_eq!(run.state(), AgentState::YourTurn);
    // A new turn starts and ends quietly.
    run.prompt("t2");
    run.clock.advance(3_000);
    run.hook("Stop", json!({"turn_id":"t2"}));
    assert_eq!(run.state(), AgentState::YourTurn);
    // A copied failure from the older turn t1 arrives. It must not turn the quiet t2 into Error.
    run.line("event_msg", complete("t1", json!("server_overloaded")));
    assert_eq!(run.state(), AgentState::YourTurn,
        "a mismatched older failure turned a quiet newer YourTurn into Error");
}

#[test]
fn failed_work_stops_at_the_failure_and_earns_no_turn_on_import() {
    use collector::{contracts::common::Tool, history::{Kind, Record, Tally, Thread}, ledger::FixedCalendar};
    let mut tally = Tally::new(Arc::new(FixedCalendar(0)), "2026-10-13").unwrap();
    let mut thread = Thread::new(Tool::Codex, true);
    for (seconds, kind) in [(0, Kind::Prompt), (10, Kind::Failed), (60, Kind::Work)] {
        tally.add(&mut thread, Record { at: 1_791_806_400_000 + seconds * 1000, kind });
    }
    let days = tally.finish();
    let counts = &days.values().next().unwrap()[&Tool::Codex];
    assert_eq!((counts.working_seconds, counts.turns, counts.interrupted_turns), (10, 0, 0));
}

/// YourTurn and Error fade to Idle after ten quiet minutes while the current turn id stays in the
/// view. A copied failure of an OLDER turn must not repaint that quiet newer session either
/// (review Must 2: the mismatched-turn guard did not cover Idle).
#[test]
fn mismatched_failure_does_not_turn_quiet_idle_into_error() {
    let mut run = Run::new();
    run.prompt("t1");
    run.clock.advance(3_000);
    run.hook("Stop", json!({"turn_id":"t1"}));
    assert_eq!(run.state(), AgentState::YourTurn);
    // A newer turn starts and ends quietly.
    run.prompt("t2");
    run.clock.advance(3_000);
    run.hook("Stop", json!({"turn_id":"t2"}));
    assert_eq!(run.state(), AgentState::YourTurn);
    // Ten quiet minutes: the YourTurn state fades to Idle, t2 still current.
    run.clock.advance(601_000);
    run.core.tick();
    assert_eq!(run.state(), AgentState::Idle);
    // A copied failure from the older turn t1 arrives. It must not turn the quiet newer session into Error.
    run.line("event_msg", complete("t1", json!("server_overloaded")));
    assert_eq!(run.state(), AgentState::Idle,
        "a mismatched older failure turned a quiet Idle session into Error");
}

/// The same terminal failure (same session, same turn) counts and shows once, also when the first
/// Error state has faded to Idle since (review Must 3: the dedup only held while Error was present).
#[test]
fn replayed_failure_after_error_fades_is_still_one_error() {
    let mut run = Run::new();
    let errors = |run: &Run| -> u32 {
        run.core.ledger().days.values().flat_map(|day| day.values()).map(|counts| counts.errors).sum()
    };
    run.prompt("t1");
    run.clock.advance(3_000);
    run.line("event_msg", complete("t1", json!("unauthorized")));
    assert_eq!(run.state(), AgentState::Error);
    assert_eq!(errors(&run), 1);
    // Ten quiet minutes: the Error state fades to Idle.
    run.clock.advance(601_000);
    run.core.tick();
    assert_eq!(run.state(), AgentState::Idle);
    // The same failure is replayed, as a copied or replaced rollout read as live would do.
    run.line("event_msg", complete("t1", json!("unauthorized")));
    assert_eq!(run.state(), AgentState::Idle, "a replayed failure repainted the faded session");
    assert_eq!(errors(&run), 1, "a replayed failure counted twice");
}
