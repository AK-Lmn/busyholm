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

/// Random orders of turn lifecycle events and terminal failures: a restart (rebuild from the
/// events so far) at any point must give the same state, turn id and counts as no restart.
/// Copies of old failures are included: the same turn id can appear as a failure more than once.
/// Only turn lifecycle events are generated because the rebuild state machine is simpler than
/// the live path for alert and tool events, and those are not what this test checks.
#[test]
fn random_orders_restart_at_any_point_gives_the_same_state() {
    let seed=std::env::var("FUZZ_SEED").ok().and_then(|s|s.parse().ok()).unwrap_or(73u64);
    let cases=std::env::var("FUZZ_CASES").ok().and_then(|s|s.parse().ok()).unwrap_or(200u64);
    let mut rng=seed^0x5EED;
    let mut next=||{rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;rng};
    for case in 0..cases {
        // Generate a random sequence of turn lifecycle events with increasing timestamps.
        let n=5+next()%20;
        let mut events:Vec<AgentEvent>=Vec::new();
        let mut turn_counter=100u64;
        let mut current_turn:Option<u64>=None;
        events.push(process_up(1,BASE));
        events.push(codex_hook("session_start",1,None,BASE+500));
        for i in 0..n {
            let at=BASE+(i as u64+2)*1000;
            let kind_roll=next()%100;
            let kind=match kind_roll {
                0..=29=>"turn_start",
                30..=49=>"turn_end",
                50..=59=>"turn_interrupted",
                60..=79=>"error",
                80..=89=>"limit_hit",
                _=>"turn_start",
            };
            // Failures always come from the log with a turn id (codex_failure shape).
            let source=if matches!(kind,"error"|"limit_hit") {"log"} else if next()%3==0 {"log"} else {"hook"};
            let turn=match kind {
                "turn_start"=>{
                    // Sometimes reuse an old turn id (a copied start), sometimes a new one.
                    if next()%4==0&&current_turn.is_some() {current_turn} else {turn_counter+=1;current_turn=Some(turn_counter);Some(turn_counter)}
                },
                "turn_end"|"turn_interrupted"=>current_turn,
                "error"|"limit_hit"=>{
                    // Sometimes a copy of an old failure (reuse a seen turn id), sometimes current.
                    if next()%3==0&&current_turn.is_some() {Some(100+next()%(turn_counter-99))} else {current_turn}
                },
                _=>current_turn,
            };
            let mut v=json!({"v":1,"agent":"codex","instance":hex(1),"parent":null,"root_id":hex(3),
                "account_id":null,"session_id":null,"turn_id":turn.map(hex),"request_id":null,
                "host":"cli","kind":kind,"source":source,"confidence":"exact","t":at});
            if source=="log" {v["et"]=json!(at);}
            events.push(serde_json::from_value(v).unwrap());
        }
        // Run the full sequence live.
        let live_clock=Arc::new(FakeClock::new(BASE));
        let mut live=Collector::new(live_clock.clone(),1);
        for e in &events {let _=live.ingest(e.clone());}
        live_clock.advance(3000);
        let live_state=state(&live);
        let live_turn=turn_id(&live);
        let live_errors=errors(&live);
        let live_turns:u32=live.ledger().days.values().flat_map(|d|d.values()).map(|c|c.turns).sum();
        // Now try a restart at every possible point, each with a fresh clock at the same time.
        for restart_at in 0..=events.len() {
            let restart_clock=Arc::new(FakeClock::new(BASE));
            let mut restarted=Collector::new(restart_clock.clone(),1);
            if restart_at>0 {
                restarted.rebuild(events[..restart_at].to_vec()).unwrap();
            }
            for e in &events[restart_at..] {let _=restarted.ingest(e.clone());}
            restart_clock.advance(3000);
            assert_eq!(state(&restarted),live_state,
                "seed {seed} case {case} restart at {restart_at}: state {} != live {}",
                serde_json::to_value(state(&restarted)).unwrap(),serde_json::to_value(live_state).unwrap());
            assert_eq!(turn_id(&restarted),live_turn,
                "seed {seed} case {case} restart at {restart_at}: turn_id {:?} != live {:?}",
                turn_id(&restarted),live_turn);
            assert_eq!(errors(&restarted),live_errors,
                "seed {seed} case {case} restart at {restart_at}: errors {} != live {}",
                errors(&restarted),live_errors);
            let restarted_turns:u32=restarted.ledger().days.values().flat_map(|d|d.values()).map(|c|c.turns).sum();
            assert_eq!(restarted_turns,live_turns,
                "seed {seed} case {case} restart at {restart_at}: turns {} != live {}",
                restarted_turns,live_turns);
        }
    }
}
