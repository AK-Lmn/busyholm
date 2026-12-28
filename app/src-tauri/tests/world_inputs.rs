//! World inputs for pages: { seed, ledger, choices } from the data folder, validated, never written.
mod common;

use busyholm_app::world_inputs::*;
use busyholm_contracts::{Choices, Ledger, Validate};

fn fixture(contract: &str, name: &str) -> String {
    std::fs::read_to_string(common::fixtures_dir().join(contract).join("valid").join(name)).unwrap()
}

#[test]
fn empty_choices_are_valid_and_empty() {
    let c = empty_choices();
    assert!(c.validate().is_ok());
    assert!(c.log.is_empty());
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(v["privacy"]["containsText"], false);
}

#[test]
fn loads_valid_files_and_derives_the_seed_from_the_ledger() {
    let dir = common::temp_dir("world-ok");
    std::fs::write(dir.join("ledger.json"), fixture("ledger.v1", "002-one-claude-day.json")).unwrap();
    std::fs::write(dir.join("choices.json"), fixture("choices.v1", "002-order-only-noticeboard.json")).unwrap();
    let ledger = load_ledger(&dir).expect("valid ledger loads");
    let choices = load_choices(&dir);
    assert!(!choices.log.is_empty(), "the choices file is used");
    let w = inputs(Some(ledger.clone()), choices.clone()).expect("inputs once a ledger exists");
    assert_eq!(w.seed, ledger.seed);
    let v = serde_json::to_value(&w).unwrap();
    let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, vec!["choices", "ledger", "seed"]);
    assert!(serde_json::from_value::<Ledger>(v["ledger"].clone()).is_ok());
    assert!(serde_json::from_value::<Choices>(v["choices"].clone()).is_ok());
}

#[test]
fn missing_or_invalid_files_never_reach_pages() {
    let dir = common::temp_dir("world-bad");
    assert!(load_ledger(&dir).is_none(), "no ledger yet");
    assert!(load_choices(&dir).log.is_empty(), "no choices file means no choices");
    std::fs::write(dir.join("ledger.json"), b"{ \"schema_version\": 1 }").unwrap();
    std::fs::write(dir.join("choices.json"), b"not json").unwrap();
    assert!(load_ledger(&dir).is_none(), "invalid ledger is ignored");
    assert!(load_choices(&dir).log.is_empty(), "invalid choices fall back to empty");
    assert!(inputs(None, empty_choices()).is_none(), "no world inputs before the first ledger");
}

#[test]
fn tracker_sends_only_changes_and_notices_rewritten_files() {
    let dir = common::temp_dir("world-tracker");
    let now = std::time::Instant::now();
    let mut t = Tracker::new(dir.clone());
    assert!(t.current().is_none());
    assert!(t.take_if_changed(now).is_none(), "nothing to send before a ledger");
    let l1: Ledger = busyholm_contracts::from_json(&fixture("ledger.v1", "002-one-claude-day.json")).unwrap();
    t.set_ledger(l1.clone());
    let first = t.take_if_changed(now).expect("first ledger is sent");
    assert_eq!(first.seed, l1.seed);
    assert!(t.take_if_changed(now).is_none(), "unchanged inputs are not sent again");
    t.set_ledger(l1.clone());
    assert!(t.take_if_changed(now).is_none(), "the same ledger again is not a change");
    // The collector rewrites ledger.json; a user choice lands in choices.json.
    std::fs::write(dir.join("choices.json"), fixture("choices.v1", "002-order-only-noticeboard.json")).unwrap();
    assert!(t.refresh_files(), "a new choices file is noticed");
    let next = t.take_if_changed(now).expect("changed choices are sent");
    assert!(!next.choices.log.is_empty());
    assert!(!t.refresh_files(), "no change, no reload");
}

#[test]
fn working_time_alone_is_sent_now_and_then_and_everything_else_at_once() {
    let dir = common::temp_dir("world-time");
    let (mut t, now) = (Tracker::new(dir), std::time::Instant::now());
    let mut l: Ledger = busyholm_contracts::from_json(&fixture("ledger.v1", "002-one-claude-day.json")).unwrap();
    let day = l.days.keys().next().unwrap().clone();
    let mut step = |t: &mut Tracker, seconds: u32, turns: u32| {
        let c = l.days.get_mut(&day).unwrap().values_mut().next().unwrap();
        (c.working_seconds, c.turns) = (c.working_seconds + seconds, c.turns + turns);
        t.set_ledger(l.clone());
        c_seconds(&l)
    };
    step(&mut t, 0, 0);
    assert!(t.take_if_changed(now).is_some());
    let at = |s: u64| now + std::time::Duration::from_secs(s);
    step(&mut t, 5, 0);
    assert!(t.take_if_changed(at(5)).is_none(), "five more seconds of work can wait");
    assert!(t.refresh_files(), "but they are not forgotten");
    let seconds = step(&mut t, 5, 1);
    let sent = t.take_if_changed(at(10)).expect("a finished turn is sent at once");
    assert_eq!(c_seconds(&sent.ledger), seconds, "with the working time so far");
    assert!(!t.refresh_files(), "nothing waits any more");
    step(&mut t, 5, 0);
    assert!(t.take_if_changed(at(29)).is_none());
    assert!(t.take_if_changed(at(30)).is_some(), "working time alone goes out after 20 seconds");
}

fn c_seconds(l: &Ledger) -> u32 {
    l.days.values().flat_map(|tools| tools.values()).map(|c| c.working_seconds).sum()
}
