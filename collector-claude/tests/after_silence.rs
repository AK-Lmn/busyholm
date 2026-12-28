//! Claude Code sends nothing during a long command or a long thought. The collector calls such a turn over after
//! 90 s, but the agent goes on, and its next request must be seen.
mod common;
use common::*;

use std::sync::Arc;

use busyholm_contracts::snapshot::AgentState;
use collector::{Adapter, AdapterContext, Clock, Collector, CollectorOutput, FakeClock, IdentityHasher};
use collector_claude::{ClaudeAdapter, ClaudeConfig};
use collector_claude::fsx::Fsx;
use serde_json::{json, Value};

struct Run {
    scratch: Scratch,
    clock: Arc<FakeClock>,
    ctx: AdapterContext,
    adapter: ClaudeAdapter,
    collector: Collector,
    moments: Vec<String>,
}

impl Run {
    fn new() -> Run {
        let scratch = Scratch::new("after-silence");
        std::fs::create_dir_all(scratch.path().join("sessions")).unwrap();
        let clock = Arc::new(FakeClock::new(NOW));
        let ctx = AdapterContext { clock: clock.clone(), identities: IdentityHasher::new(collector::private_io::random().unwrap()) };
        let adapter = ClaudeAdapter::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
        let collector = Collector::new(clock.clone(), 17);
        let mut run = Run { scratch, clock, ctx, adapter, collector, moments: Vec::new() };
        run.registry(json!({"status":"busy"}));
        run.hook("UserPromptSubmit", json!({"prompt_id":"turn-a"}));
        run.clock.advance(3_000); // a new session shows as starting for two seconds
        run
    }
    fn take(&mut self, events: Vec<busyholm_contracts::AgentEvent>) {
        for event in events {
            for out in self.collector.ingest(event).unwrap() {
                if let CollectorOutput::Moment(m) = out {
                    self.moments.push(serde_json::to_value(&m).unwrap()["kind"].as_str().unwrap().to_string());
                }
            }
        }
    }
    fn hook(&mut self, name: &str, mut body: Value) -> AgentState {
        body["hook_event_name"] = name.into();
        body["session_id"] = "synthetic-session".into();
        let events = self.adapter.map_hook(body.to_string().as_bytes(), &self.ctx).unwrap();
        self.take(events);
        self.clock.advance(100);
        self.state()
    }
    fn tool(&mut self, name: &str, tool: &str, id: &str) -> AgentState {
        self.hook(name, json!({"tool_name":tool,"tool_use_id":id}))
    }
    fn asks(&mut self, tool: &str) -> AgentState {
        self.hook("PermissionRequest", json!({"tool_name":tool}))
    }
    fn registry(&mut self, status: Value) -> AgentState {
        let mut entry = json!({"pid":41001,"sessionId":"synthetic-session","startedAt":NOW,"procStart":"a","kind":"interactive","entrypoint":"cli","statusUpdatedAt":self.clock.now_ms()});
        entry.as_object_mut().unwrap().extend(status.as_object().unwrap().clone());
        std::fs::write(self.scratch.path().join("sessions/41001.json"), entry.to_string()).unwrap();
        self.poll()
    }
    fn poll(&mut self) -> AgentState {
        let events = self.adapter.poll(&self.ctx).unwrap();
        self.take(events);
        self.collector.tick();
        self.clock.advance(1_000);
        self.state()
    }
    fn state(&self) -> AgentState {
        self.collector.snapshot().agents[0].state
    }
}

#[test]
fn a_request_after_a_long_command_is_seen() {
    let mut run = Run::new();
    // The next prompt is sent at once (it was queued), so the registry never shows the pause between the turns.
    run.poll();
    run.hook("Stop", json!({"prompt_id":"turn-a"}));
    run.hook("UserPromptSubmit", json!({"prompt_id":"turn-b"}));
    run.tool("PreToolUse", "Bash", "tool-a");
    for _ in 0..120 { run.poll(); }
    assert_eq!(run.state(), AgentState::YourTurn);
    assert_eq!(run.tool("PostToolUse", "Bash", "tool-a"), AgentState::Working);
    run.tool("PreToolUse", "Bash", "tool-b");
    assert_eq!(run.asks("Bash"), AgentState::NeedsYou);
    run.tool("PostToolUse", "Bash", "tool-b");
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-b"})), AgentState::YourTurn);
    assert_eq!(run.moments, ["turn_end", "needs_you", "answered", "turn_end"]);
}

#[test]
fn a_subagent_that_asks_after_a_long_command_is_seen() {
    let mut run = Run::new();
    let child = |body: Value| { let mut body = body; body["agent_id"] = json!("child"); body };
    run.hook("SubagentStart", child(json!({})));
    run.hook("PreToolUse", child(json!({"tool_name":"Bash","tool_use_id":"tool-a"})));
    for _ in 0..100 { run.poll(); }
    run.hook("PreToolUse", child(json!({"tool_name":"Bash","tool_use_id":"tool-b"})));
    run.hook("PermissionRequest", child(json!({"tool_name":"Bash"})));
    let waiting: Vec<bool> = run.collector.snapshot().agents.iter().filter(|a| a.state == AgentState::NeedsYou).map(|a| a.parent.is_some()).collect();
    assert_eq!(waiting, [true]);
}

/// Another program's Stop hook can block the stop. Claude Code then goes on without a new prompt.
#[test]
fn a_request_after_a_blocked_stop_is_seen() {
    let mut run = Run::new();
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-a"})), AgentState::YourTurn);
    run.tool("PreToolUse", "Bash", "tool-a");
    assert_eq!(run.asks("Bash"), AgentState::NeedsYou);
    assert_eq!(run.tool("PostToolUse", "Bash", "tool-a"), AgentState::Working);

    let mut run = Run::new();
    run.hook("Stop", json!({"prompt_id":"turn-a"}));
    assert_eq!(run.hook("Notification", json!({"notification_type":"permission_prompt"})), AgentState::YourTurn, "a late copy");
}

/// A request for network access has no hook of its own, only the notification. After a blocked stop a tool that
/// started shows that the agent went on, so the notification is no late copy.
#[test]
fn a_network_request_after_a_blocked_stop_is_seen() {
    let mut run = Run::new();
    run.hook("Stop", json!({"prompt_id":"turn-a"}));
    assert_eq!(run.tool("PreToolUse", "Bash", "tool-a"), AgentState::YourTurn);
    run.clock.advance(6_500);
    assert_eq!(run.hook("Notification", json!({"notification_type":"permission_prompt"})), AgentState::NeedsYou);
}

/// Any other notification must not reopen a turn that 90 s of silence ended (review finding 7: an
/// `auth_success` notification turned a silent turn back to working; main stays at your turn).
#[test]
fn a_notification_does_not_reopen_a_silent_turn() {
    let mut run = Run::new();
    run.poll();
    run.hook("Stop", json!({"prompt_id":"turn-a"}));
    run.hook("UserPromptSubmit", json!({"prompt_id":"turn-b"}));
    run.tool("PreToolUse", "Bash", "tool-a");
    for _ in 0..120 { run.poll(); }
    assert_eq!(run.state(), AgentState::YourTurn, "90 s without a hook ends the turn");
    assert_eq!(run.hook("Notification", json!({"notification_type":"auth_success"})), AgentState::YourTurn, "a notification is not activity");
    assert_eq!(run.tool("PreToolUse", "Bash", "tool-b"), AgentState::Working, "a tool hook still reopens the turn");
}

/// A network request can have no hook of its own. After a blocked stop its notification is the alert even
/// when the tool-start hook is missing.
#[test]
fn a_network_request_after_a_blocked_stop_is_seen_without_a_tool_start() {
    let mut run = Run::new();
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-a"})), AgentState::YourTurn);
    run.clock.advance(6_500);
    assert_eq!(run.hook("Notification", json!({"notification_type":"permission_prompt"})), AgentState::NeedsYou);
}

/// The same when the tool-start hook arrives after the notification.
#[test]
fn a_network_request_is_seen_when_the_tool_start_is_late() {
    let mut run = Run::new();
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-a"})), AgentState::YourTurn);
    run.clock.advance(6_500);
    assert_eq!(run.hook("Notification", json!({"notification_type":"permission_prompt"})), AgentState::NeedsYou);
    assert_eq!(run.tool("PreToolUse", "Bash", "tool-a"), AgentState::NeedsYou, "the tool start must not answer it");
}

/// A Stop that was blocked, a request, a refusal, and then the real Stop of the same turn. Without a registry file
/// only that Stop says that nobody waits any more.
#[test]
fn the_real_stop_after_a_blocked_one_ends_the_alert_without_a_registry() {
    let mut run = Run::new();
    std::fs::remove_file(run.scratch.path().join("sessions/41001.json")).unwrap();
    run.hook("Stop", json!({"prompt_id":"turn-a"}));
    run.tool("PreToolUse", "Bash", "tool-a");
    assert_eq!(run.asks("Bash"), AgentState::NeedsYou);
    assert_eq!(run.hook("Stop", json!({"prompt_id":"turn-a"})), AgentState::YourTurn);
}

/// The notification about the request of a helper can come without its `agent_id`. The main agent is done and does
/// not wait itself.
#[test]
fn the_notification_of_a_waiting_helper_is_no_alert_of_a_finished_main_agent() {
    let mut run = Run::new();
    run.hook("SubagentStart", json!({"agent_id":"child"}));
    run.hook("Stop", json!({"prompt_id":"turn-a"}));
    run.hook("PreToolUse", json!({"agent_id":"child","tool_name":"Bash","tool_use_id":"tool-a"}));
    run.hook("PermissionRequest", json!({"agent_id":"child","tool_name":"Bash"}));
    run.clock.advance(6_000);
    run.hook("Notification", json!({"notification_type":"permission_prompt"}));
    assert_eq!(run.collector.snapshot().attention.needs_you, 1, "only the helper waits");
    run.hook("PostToolUse", json!({"agent_id":"child","tool_name":"Bash","tool_use_id":"tool-a"}));
    assert_eq!(run.collector.snapshot().attention.needs_you, 0);
}

#[test]
fn registry_interruption_grace_uses_elapsed_time() {
    for shift in [60_000_i64, -60_000] {
        let mut run = Run::new();
        let idle_at = run.clock.now_ms();
        run.registry(json!({"status":"idle"}));
        run.clock.set_wall(idle_at.checked_add_signed(shift).unwrap());
        let poll = |run: &mut Run| run.adapter.poll(&run.ctx).unwrap().into_iter()
            .filter(|e| e.kind == busyholm_contracts::agent_event::EventKind::TurnInterrupted)
            .map(|e| e.et).collect::<Vec<_>>();
        assert!(poll(&mut run).is_empty(), "only one second elapsed");
        run.clock.advance(2_000);
        assert_eq!(poll(&mut run), [Some(idle_at)], "three seconds elapsed");
    }
}

/// Case 1 stays open. The common order this pins: a Stop a hook blocked, a permission request, the person
/// refuses by hand within ten seconds (no PermissionDenied, no PostToolUse, no hook at all), and Claude goes
/// on and finishes. That final Stop is the true end and the pane must show finished at once. This passes on
/// main; a repair that drops a Stop while its request is still open (the way the rejected branch did) fails
/// here, because no field tells a quick manual refusal from a rare late copy of the blocked Stop.
#[test]
fn n28_bus37_case_1_stays_open_a_final_stop_after_a_manual_refusal_ends_the_turn_at_once() {
    let mut run = Run::new();
    run.hook("Stop", json!({"prompt_id":"turn-a","stop_hook_active":false}));
    run.tool("PreToolUse", "Bash", "tool-a");
    assert_eq!(run.asks("Bash"), AgentState::NeedsYou);
    // The refusal sends no event; the final Stop comes within ten seconds of the blocked one.
    assert_eq!(
        run.hook("Stop", json!({"prompt_id":"turn-a","stop_hook_active":false})),
        AgentState::YourTurn,
        "the real final Stop after a manual refusal was dropped"
    );
}

/// A running helper must keep its parent through a compaction and a repeated SubagentStart: neither sends a
/// parent-less exact SessionStart, and the main-session count must not grow.
#[test]
fn n28_bus37_followup_a_running_helper_keeps_its_parent_through_compaction() {
    let mut run = Run::new();
    let sessions = |run: &Run| -> u64 {
        run.collector.ledger().days.values()
            .map(|day| day.get(&busyholm_contracts::common::Tool::Claude).map_or(0u64, |c| u64::from(c.sessions)))
            .sum()
    };
    let before = sessions(&run);
    run.hook("SubagentStart", json!({"agent_id":"child"}));
    // Compaction restarts the SessionStart hook inside the same running session: no event, neither in the
    // main agent nor inside the helper.
    for body in [json!({"source":"compact"}), json!({"source":"compact","agent_id":"child"})] {
        let mut body = body;
        body["hook_event_name"] = "SessionStart".into();
        body["session_id"] = "synthetic-session".into();
        let events = run.adapter.map_hook(body.to_string().as_bytes(), &run.ctx).unwrap();
        assert!(events.is_empty(), "a compaction SessionStart produced an event");
    }
    // A repeated SubagentStart names the parent again and must not detach the helper.
    run.hook("SubagentStart", json!({"agent_id":"child"}));
    let snapshot = run.collector.snapshot();
    let child = snapshot.agents.iter().find(|a| a.parent.is_some()).expect("the helper keeps its parent");
    assert_eq!(child.id, run.ctx.instance(busyholm_contracts::common::Tool::Claude, "child"));
    assert_eq!(sessions(&run), before, "the main-session count grew");
}
