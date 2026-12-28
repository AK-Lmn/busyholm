//! Restart probes for the rebuild path (review Musts 1 and 2): after a restart the collector
//! must remember which turns failed and which turn is current, so a copied old failure can
//! neither repaint the session nor count twice. Synthetic ids only; no content anywhere.
use std::sync::Arc;
use collector::{Clock,Collector,FakeClock,contracts::{AgentEvent,common::Tool,agent_event::EventSource,snapshot::AgentState}};
use serde_json::json;

const BASE:u64=1791806400000;
fn hex(n:u64)->String {format!("{n:032x}")}

/// A Codex event from the rollout log, with a turn id and a source time.
fn codex_log(kind:&str,id:u64,turn:Option<u64>,at:u64)->AgentEvent {
    serde_json::from_value(json!({"v":1,"agent":"codex","instance":hex(id),"parent":null,"root_id":hex(3),
        "account_id":null,"session_id":null,"turn_id":turn.map(hex),"request_id":null,"host":"cli",
        "kind":kind,"source":"log","confidence":"exact","t":at,"et":at})).unwrap()
}

/// A Codex hook event (prompt submit, stop), at a wall time.
fn codex_hook(kind:&str,id:u64,turn:Option<u64>,at:u64)->AgentEvent {
    serde_json::from_value(json!({"v":1,"agent":"codex","instance":hex(id),"parent":null,"root_id":hex(3),
        "account_id":null,"session_id":null,"turn_id":turn.map(hex),"request_id":null,"host":"cli",
        "kind":kind,"source":"hook","confidence":"exact","t":at})).unwrap()
}

/// A process-up event so the rebuild knows the session is alive.
fn process_up(id:u64,at:u64)->AgentEvent {
    serde_json::from_value(json!({"v":1,"agent":"codex","instance":hex(id),"parent":null,"root_id":hex(3),
        "account_id":null,"session_id":null,"turn_id":null,"request_id":null,"host":"cli",
        "kind":"process_up","source":"process","confidence":"inferred","t":at})).unwrap()
}

fn state(c:&Collector)->AgentState {c.snapshot().agents[0].state}
fn turn_id(c:&Collector)->Option<String> {c.snapshot().agents[0].turn_id.clone()}
fn errors(c:&Collector)->u32 {c.ledger().days.values().flat_map(|d|d.values()).map(|c|c.errors).sum()}

/// Must 1: the startup rebuild forgets which turns failed. After the rebuilt Error fades to
/// Idle, a copied failure read as live is accepted again, repaints the session as Error and
/// counts twice. The rebuild must remember the failure so the copy is rejected.
#[test]
fn restart_rebuild_remembers_a_failure_so_a_live_copy_cannot_count_it_again() {
    let clock=Arc::new(FakeClock::new(BASE));
    // Live runtime: a Codex turn starts and fails terminally.
    let mut live=Collector::new(clock.clone(),1);
    let events:Vec<AgentEvent>=vec![
        process_up(1,BASE),
        codex_hook("session_start",1,None,BASE),
        codex_hook("turn_start",1,Some(101),BASE+1000),
        codex_log("error",1,Some(101),BASE+2000),
    ];
    for e in &events {live.ingest(e.clone()).unwrap();}
    clock.advance(3000); // past the Starting reveal
    assert_eq!(state(&live),AgentState::Error);
    assert_eq!(errors(&live),1);
    // Ten quiet minutes: the Error fades to Idle.
    clock.advance(601_000);live.tick();
    assert_eq!(state(&live),AgentState::Idle);
    // Restart: a fresh collector at the SAME clock time rebuilds from the same events.
    // (A real restart reads the rollout soon after the events, not hours later.)
    let restart_clock=Arc::new(FakeClock::new(BASE+3000));
    let mut restarted=Collector::new(restart_clock.clone(),1);
    restarted.rebuild(events).unwrap();
    restart_clock.advance(601_000);restarted.tick();
    assert_eq!(state(&restarted),AgentState::Idle,"after rebuild and fade");
    // A copied failure of the same turn arrives read as live. It must not repaint or count again.
    let copy=codex_log("error",1,Some(101),restart_clock.now_ms());
    restarted.ingest(copy).unwrap();
    assert_eq!(state(&restarted),AgentState::Idle,"a copied failure repainted the rebuilt session");
    assert_eq!(errors(&restarted),0,"a copied failure counted again after the restart");
}

/// Must 2: the startup rebuild never moves view.turn_id forward. After a restart the
/// mismatched-turn guard compares a failure against the wrong turn, so a copied older failure
/// repaints the current turn. The rebuild must advance the turn id in event order.
#[test]
fn copied_failure_after_a_restart_rebuild_cannot_repaint_the_current_turn() {
    let clock=Arc::new(FakeClock::new(BASE));
    // Live runtime: turn t1 ends, then turn t2 starts and is current.
    let mut live=Collector::new(clock.clone(),1);
    let events:Vec<AgentEvent>=vec![
        process_up(1,BASE),
        codex_hook("session_start",1,None,BASE),
        codex_hook("turn_start",1,Some(101),BASE+1000),
        codex_log("turn_end",1,Some(101),BASE+2000),
        codex_hook("turn_start",1,Some(102),BASE+3000),
    ];
    for e in &events {live.ingest(e.clone()).unwrap();}
    clock.advance(3000); // past the Starting reveal
    assert_eq!(state(&live),AgentState::Working);
    assert_eq!(turn_id(&live),Some(hex(102)));
    // Restart: a fresh collector at the SAME clock time rebuilds from the same events.
    let restart_clock=Arc::new(FakeClock::new(BASE+3000));
    let mut restarted=Collector::new(restart_clock.clone(),1);
    restarted.rebuild(events).unwrap();
    restart_clock.advance(3000); // past the Starting reveal
    // The rebuilt view must know the current turn is t2, not t1 or None.
    assert_eq!(turn_id(&restarted),Some(hex(102)),"rebuild did not advance the current turn id");
    // A copied failure from the older turn t1 arrives. The mismatched-turn guard must reject it.
    let copy=codex_log("error",1,Some(101),restart_clock.now_ms());
    restarted.ingest(copy).unwrap();
    assert_eq!(state(&restarted),AgentState::Working,"a copied older failure repainted the current turn");
}

/// A real new failure of the current turn is still shown after a restart (the guard must not
/// become a blanket rejection).
#[test]
fn a_real_failure_of_the_current_turn_is_shown_after_a_restart() {
    let clock=Arc::new(FakeClock::new(BASE));
    let events:Vec<AgentEvent>=vec![
        process_up(1,BASE),
        codex_hook("session_start",1,None,BASE),
        codex_hook("turn_start",1,Some(101),BASE+1000),
        codex_log("turn_end",1,Some(101),BASE+2000),
        codex_hook("turn_start",1,Some(102),BASE+3000),
    ];
    let restart_clock=Arc::new(FakeClock::new(BASE+3000));
    let mut restarted=Collector::new(restart_clock.clone(),1);
    restarted.rebuild(events).unwrap();
    restart_clock.advance(3000); // past the Starting reveal
    assert_eq!(state(&restarted),AgentState::Working);
    // A real failure of the CURRENT turn t2 arrives. It must show as Error.
    let failure=codex_log("error",1,Some(102),restart_clock.now_ms());
    restarted.ingest(failure).unwrap();
    assert_eq!(state(&restarted),AgentState::Error,"a real failure of the current turn was hidden");
    assert_eq!(errors(&restarted),1);
}

/// The same terminal failure counts once across a restart, also when the first Error faded.
#[test]
fn a_replayed_failure_after_restart_and_fade_is_still_one_error() {
    let clock=Arc::new(FakeClock::new(BASE));
    let events:Vec<AgentEvent>=vec![
        process_up(1,BASE),
        codex_hook("session_start",1,None,BASE),
        codex_hook("turn_start",1,Some(101),BASE+1000),
        codex_log("error",1,Some(101),BASE+2000),
    ];
    // First runtime: the failure shows and counts once.
    let mut first=Collector::new(clock.clone(),1);
    for e in &events {first.ingest(e.clone()).unwrap();}
    clock.advance(3000); // past the Starting reveal
    assert_eq!(errors(&first),1);
    clock.advance(601_000);first.tick();
    assert_eq!(state(&first),AgentState::Idle);
    // Restart: rebuild from the same events at the same clock time, let the rebuilt Error fade,
    // then replay the failure.
    let restart_clock=Arc::new(FakeClock::new(BASE+3000));
    let mut second=Collector::new(restart_clock.clone(),1);
    second.rebuild(events).unwrap();
    restart_clock.advance(601_000);second.tick();
    assert_eq!(state(&second),AgentState::Idle);
    let replay=codex_log("error",1,Some(101),restart_clock.now_ms());
    second.ingest(replay).unwrap();
    assert_eq!(state(&second),AgentState::Idle,"a replayed failure repainted after restart and fade");
    assert_eq!(errors(&second),0,"a replayed failure counted again after restart");
}

/// A Stop-hook end does not block the first real failure of that turn, also after a restart.
#[test]
fn a_stop_hook_end_does_not_block_the_first_real_failure_after_a_restart() {
    let clock=Arc::new(FakeClock::new(BASE));
    let events:Vec<AgentEvent>=vec![
        process_up(1,BASE),
        codex_hook("session_start",1,None,BASE),
        codex_hook("turn_start",1,Some(101),BASE+1000),
        codex_hook("turn_end",1,Some(101),BASE+2000),
    ];
    let restart_clock=Arc::new(FakeClock::new(BASE+3000));
    let mut restarted=Collector::new(restart_clock.clone(),1);
    restarted.rebuild(events).unwrap();
    restart_clock.advance(3000); // past the Starting reveal
    assert_eq!(state(&restarted),AgentState::YourTurn);
    // The rollout records a terminal failure for the same turn. It must supersede the Stop end.
    let failure=codex_log("error",1,Some(101),restart_clock.now_ms());
    restarted.ingest(failure).unwrap();
    assert_eq!(state(&restarted),AgentState::Error,"a Stop-hook end blocked the first real failure");
}

/// A Stop hook that another hook blocked looks like an end. The turn goes on, and its real end after a restart counts.
#[test]
fn the_real_end_of_a_turn_with_a_blocked_stop_gets_through_after_a_restart() {
    let clock=Arc::new(FakeClock::new(BASE+4000));
    let mut restarted=Collector::new(clock.clone(),1);
    restarted.rebuild(vec![
        process_up(1,BASE),
        codex_hook("session_start",1,None,BASE),
        codex_hook("turn_start",1,Some(101),BASE+1000),
        codex_hook("turn_end",1,Some(101),BASE+2000),
        codex_hook("tool_end",1,Some(101),BASE+3000),
    ]).unwrap();
    clock.advance(3000); // past the Starting reveal
    assert_eq!(state(&restarted),AgentState::Working);
    restarted.ingest(codex_hook("turn_end",1,Some(101),clock.now_ms())).unwrap();
    assert_eq!(state(&restarted),AgentState::YourTurn,"the real end was taken for a copy");
}

/// Only the end of a long rollout is read again. A tool result in it names the current turn when its start is missing.
#[test]
fn a_copied_failure_is_told_apart_when_the_start_of_the_turn_was_not_read() {
    for tail in [
        vec![codex_log("tool_end",1,Some(102),BASE+2000)],
        // A late result of the turn before does not count once a start was seen.
        vec![codex_log("turn_start",1,Some(102),BASE+1000),codex_log("tool_end",1,Some(101),BASE+2000)],
    ] {
        let clock=Arc::new(FakeClock::new(BASE+3000));
        let mut restarted=Collector::new(clock.clone(),1);
        let mut events=vec![process_up(1,BASE),codex_log("session_start",1,None,BASE)];
        events.extend(tail);
        restarted.rebuild(events).unwrap();
        clock.advance(3000); // past the Starting reveal
        assert_eq!(turn_id(&restarted),Some(hex(102)));
        restarted.ingest(codex_log("error",1,Some(101),clock.now_ms())).unwrap();
        assert_eq!(state(&restarted),AgentState::Working,"an old failure repainted the turn that is running");
        restarted.ingest(codex_log("error",1,Some(102),clock.now_ms())).unwrap();
        assert_eq!(state(&restarted),AgentState::Error,"the failure of the running turn is shown");
    }
}

/// Two turns are named and no start was read: a late result of the turn before looks like the current turn. Whichever
/// comes last, the real end and the real failure of the running turn get through.
#[test]
fn a_late_result_of_the_turn_before_does_not_hide_the_real_end_after_a_restart() {
    for (first,last) in [(101,102),(102,101)] {
        for (kind,shown) in [("turn_end",AgentState::YourTurn),("error",AgentState::Error)] {
            let clock=Arc::new(FakeClock::new(BASE+4000));
            let mut restarted=Collector::new(clock.clone(),1);
            restarted.rebuild(vec![
                process_up(1,BASE),
                codex_log("session_start",1,None,BASE),
                codex_log("tool_end",1,Some(first),BASE+1000),
                codex_log("tool_end",1,Some(last),BASE+2000),
                codex_log("tool_end",1,Some(first),BASE+3000),
            ]).unwrap();
            clock.advance(3000); // past the Starting reveal
            assert_eq!(state(&restarted),AgentState::Working);
            restarted.ingest(codex_log(kind,1,Some(102),clock.now_ms())).unwrap();
            assert_eq!(state(&restarted),shown,"{kind} of the running turn was taken for another turn ({first}, {last})");
        }
    }
}

/// A helper's record names the helper's turn. The main session that is listed because of it has no known turn yet, so
/// its own failure shows, live and after a restart.
#[test]
fn a_main_session_does_not_take_over_the_turn_of_its_helper() {
    for restart in [false,true] {
        let clock=Arc::new(FakeClock::new(BASE+1000));
        let mut c=Collector::new(clock.clone(),1);
        let mut helper=codex_log("tool_end",2,Some(201),BASE+1000);
        helper.parent=Some(hex(1));
        if restart {c.rebuild(vec![helper]).unwrap();} else {c.ingest(helper).unwrap();}
        clock.advance(3000); // past the Starting reveal
        c.ingest(codex_log("error",1,Some(101),clock.now_ms())).unwrap();
        let main=c.snapshot().agents.into_iter().find(|a|a.id==hex(1)).unwrap();
        assert_eq!(main.state,AgentState::Error,"the failure was compared with the turn of the helper (restart: {restart})");
    }
}
