use collector::contracts::snapshot::AgentState;
use collector::contracts::AgentEvent;
use collector::{Collector, FakeClock};
use serde_json::json;
use std::sync::Arc;

const NOW: u64 = 1_791_806_400_000;

fn hex(n: u64) -> String {
    format!("{n:032x}")
}

fn event(kind: &str, id: u64, parent: Option<u64>, request: Option<u64>) -> AgentEvent {
    serde_json::from_value(json!({
        "v": 1,
        "agent": "codex",
        "instance": hex(id),
        "parent": parent.map(hex),
        "root_id": hex(9),
        "account_id": null,
        "session_id": null,
        "turn_id": null,
        "request_id": request.map(hex),
        "host": "cli",
        "kind": kind,
        "source": "hook",
        "confidence": "exact",
        "t": NOW,
    }))
    .unwrap()
}

/// The top of the log of a session that was opened again as its own root.
fn reopened(id: u64) -> AgentEvent {
    let mut start = serde_json::to_value(event("session_start", id, None, None)).unwrap();
    start["source"] = json!("log");
    serde_json::from_value(start).unwrap()
}

#[test]
fn a_reopened_codex_helper_does_not_keep_its_old_parent() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    for event in [
        event("session_start", 1, None, None),
        event("session_start", 2, Some(1), None),
        event("needs_permission", 2, Some(1), Some(77)),
        reopened(2),
        event("session_end", 1, None, None),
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
fn the_rebuild_applies_the_parentless_start_of_a_reopened_session() {
    let clock = Arc::new(FakeClock::new(NOW));
    let mut collector = Collector::new(clock.clone(), 17);
    collector
        .rebuild(vec![
            event("session_start", 1, None, None),
            event("session_start", 2, Some(1), None),
            event("needs_permission", 2, Some(1), Some(77)),
            reopened(2),
            event("session_end", 1, None, None),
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

/// Right after a restart a hook of a running helper can arrive before its parent is known again. It repeats
/// the start without a parent, but nothing was reopened.
#[test]
fn a_repeated_start_hook_without_a_parent_does_not_end_the_link() {
    let mut collector = Collector::new(Arc::new(FakeClock::new(NOW)), 17);
    collector
        .rebuild(vec![
            event("session_start", 1, None, None),
            event("session_start", 2, Some(1), None),
            event("needs_permission", 2, Some(1), Some(77)),
        ])
        .unwrap();
    collector.ingest(event("session_start", 2, None, None)).unwrap();
    let parent = collector.snapshot().agents.iter().find(|a| a.id == hex(2)).unwrap().parent.clone();
    assert_eq!(parent, Some(hex(1)), "the helper lost its parent to a repeated start");
    collector.ingest(event("session_end", 1, None, None)).unwrap();
    assert_eq!(collector.snapshot().attention.needs_you, 0);
}
