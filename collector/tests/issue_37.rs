use collector::contracts::snapshot::AgentState;
use collector::contracts::AgentEvent;
use collector::{Collector, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;

fn hex(n: u64) -> String {
    format!("{n:032x}")
}

fn event(kind: &str, id: u64, parent: Option<u64>, turn: Option<u64>, request: Option<u64>) -> AgentEvent {
    serde_json::from_value(json!({
        "v": 1,
        "agent": "codex",
        "instance": hex(id),
        "parent": parent.map(hex),
        "root_id": hex(9),
        "account_id": null,
        "session_id": null,
        "turn_id": turn.map(hex),
        "request_id": request.map(hex),
        "host": "cli",
        "kind": kind,
        "source": "hook",
        "confidence": "exact",
        "t": NOW,
    }))
    .unwrap()
}

#[test]
fn n28_issue_37_case_3_a_reopened_codex_helper_does_not_keep_its_old_parent() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for event in [
        event("session_start", 1, None, None, None),
        event("session_start", 2, Some(1), None, None),
        event("needs_permission", 2, Some(1), None, Some(77)),
        event("session_start", 2, None, None, None),
        event("session_end", 1, None, None, None),
    ] {
        collector.ingest(event).unwrap();
    }
    let snapshot = collector.snapshot();
    let child = snapshot
        .agents
        .iter()
        .find(|a| a.id == hex(2))
        .expect("the reopened helper lost its waiting alert when the old parent ended");
    assert_eq!(child.state, AgentState::NeedsYou);
    assert_eq!(child.parent, None, "the reopened helper still has its old parent");
    assert_eq!(snapshot.attention.needs_you, 1);
}

/// The same order through the restart rebuild (collector/src/service.rs replays the durable events after a
/// restart): the rebuild must apply the parentless exact SessionStart exactly like live ingest does, or the
/// old parent's end removes the reopened session and hides its waiting alert again.
#[test]
fn n28_bus37_review_probe_rebuild_applies_a_reopened_sessions_parentless_start() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    collector
        .rebuild(vec![
            event("session_start", 1, None, None, None),
            event("session_start", 2, Some(1), None, None),
            event("needs_permission", 2, Some(1), None, Some(77)),
            event("session_start", 2, None, None, None),
            event("session_end", 1, None, None, None),
        ])
        .unwrap();
    let snapshot = collector.snapshot();
    let child = snapshot
        .agents
        .iter()
        .find(|a| a.id == hex(2))
        .expect("after a restart rebuild the old parent ending still removed the reopened session");
    assert_eq!(child.state, AgentState::NeedsYou);
    assert_eq!(child.parent, None, "the rebuild kept the old parent");
    assert_eq!(snapshot.attention.needs_you, 1);
}
