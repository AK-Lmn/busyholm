//! A main session the registry still calls busy, whose process was never seen and whose sub agent
//! waits for the user, must not stay shown as working for ever. The waiting question stays visible.
use collector::contracts::snapshot::AgentState;
use collector::contracts::AgentEvent;
use collector::{Collector, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;
fn hex(n: u32) -> String { format!("{n:032x}") }
fn event(kind: &str, source: &str, id: u32, parent: Option<u32>, request_id: Option<u32>) -> AgentEvent {
    serde_json::from_value(json!({"v":1,"agent":"claude","instance":hex(id),"parent":parent.map(hex),"root_id":hex(9),
        "account_id":null,"session_id":null,"turn_id":null,"request_id":request_id.map(hex),"host":"cli","kind":kind,
        "source":source,"confidence":"exact","t":NOW})).unwrap()
}
fn state_of(collector: &Collector, id: u32) -> AgentState {
    collector.snapshot().agents.iter().find(|a| a.id == hex(id)).map(|a| a.state).expect("agent listed")
}

#[test]
fn registry_busy_without_a_process_is_not_working_for_ever() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    // the registry saw the turn start; no hook event and no process event ever arrives for the main session
    collector.ingest(event("turn_start", "registry", 1, None, None)).unwrap();
    // its sub agent asks the user a question and waits
    collector.ingest(event("needs_permission", "hook", 2, Some(1), Some(77))).unwrap();
    assert_eq!(state_of(&collector, 1), AgentState::Working);
    assert_eq!(state_of(&collector, 2), AgentState::NeedsYou);
    assert_eq!(collector.snapshot().attention.needs_you, 1);
    // nineteen minutes of silence: the registry may still be right, the main session stays working
    clock.advance(19 * 60_000);
    collector.tick();
    assert_eq!(state_of(&collector, 1), AgentState::Working, "the exit comes too early");
    // twenty minutes without any sign of life: the main session becomes unknown
    clock.advance(60_000);
    collector.tick();
    assert_eq!(state_of(&collector, 1), AgentState::Unknown, "still shown as working twenty minutes after the last sign of life");
    // the waiting question is untouched
    assert_eq!(state_of(&collector, 2), AgentState::NeedsYou, "the waiting question changed state");
    assert_eq!(collector.snapshot().attention.needs_you, 1, "the waiting question lost its attention");
    // and it stays that way, however long the silence goes on
    for _ in 0..40 {
        clock.advance(60_000);
        collector.tick();
    }
    assert_eq!(state_of(&collector, 1), AgentState::Unknown, "the main session moved again after the exit");
    assert_eq!(state_of(&collector, 2), AgentState::NeedsYou, "the waiting question did not stay visible");
    assert_eq!(collector.snapshot().attention.needs_you, 1);
}

#[test]
fn registry_busy_without_a_process_and_nobody_waiting_ends_as_before() {
    // the same start without a waiting sub agent: the quiet removal after thirty minutes is unchanged
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    collector.ingest(event("turn_start", "registry", 1, None, None)).unwrap();
    for _ in 0..29 {
        clock.advance(60_000);
        collector.tick();
    }
    assert_eq!(state_of(&collector, 1), AgentState::Working, "removed too early");
    clock.advance(60_000);
    collector.tick();
    assert!(collector.snapshot().agents.is_empty(), "not removed after thirty quiet minutes, as before");
}
