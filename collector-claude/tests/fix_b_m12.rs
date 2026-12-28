mod common;
use common::*;

use std::fs::{File, FileTimes, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use busyholm_contracts::agent_event::EventKind;
use collector_claude::adapter::{ClaudeConfig, ClaudeCore, ACTIVE_MS, DISCOVERY_MS, LIST_MS, MAX_RESUME_TAILS, OLD_PER_PASS};
use collector_claude::fsx::Fsx;
use serde_json::json;

fn modified(path: &Path, t: u64) {
    File::options().write(true).open(path).unwrap()
        .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_millis(t))).unwrap();
}

fn append(path: &Path, bytes: &[u8], t: u64) {
    OpenOptions::new().append(true).open(path).unwrap().write_all(bytes).unwrap();
    modified(path, t);
}

#[test]
fn m12_inactive_transcripts_stop_being_polled_between_discovery_passes() {
    let scratch = Scratch::new("fix-b-m12-idle");
    let path = scratch.join("projects/synthetic/session.jsonl");
    std::fs::write(&path, b"not-json\n").unwrap();
    modified(&path, NOW);
    let (fsx, spy) = Fsx::with_spy();
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, fsx);
    core.poll(NOW + 1_000, &test_id);
    let stale = NOW + ACTIVE_MS + 2_000;
    core.poll(stale, &test_id);
    let before = spy.paths().len();
    core.poll(stale + 1, &test_id);
    assert!(!spy.paths()[before..].contains(&path), "an inactive tail must no longer incur a stat/read on every poll");
}

#[test]
fn m12_a_retained_resume_offset_preserves_a_partial_line_without_replaying_history() {
    let scratch = Scratch::new("fix-b-m12-resume");
    let path = scratch.join("projects/synthetic/session.jsonl");
    let record = json!({"type":"assistant","sessionId":"session","message":{"stop_reason":"end_turn"}}).to_string();
    let split = record.len() / 2;
    std::fs::write(&path, format!("not-json\n{}", &record[..split])).unwrap();
    modified(&path, NOW);
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
    assert!(core.poll(NOW + 1_000, &test_id).is_empty());
    assert_eq!(core.stats.bad_lines, 1);
    let stale = NOW + ACTIVE_MS + 2_000;
    core.poll(stale, &test_id);
    let resumed = stale + DISCOVERY_MS;
    append(&path, format!("{}\n", &record[split..]).as_bytes(), resumed);
    let events = core.poll(resumed, &test_id);
    assert_valid(&events);
    assert_eq!(events.iter().filter(|e| e.kind == EventKind::TurnEnd).count(), 1);
    assert_eq!(core.stats.bad_lines, 1, "parking a tail must preserve its complete-line offset");
}

#[test]
fn m12_resume_metadata_is_bounded_and_evicts_the_oldest_inactive_tail() {
    let scratch = Scratch::new("fix-b-m12-cap");
    let paths: Vec<_> = (0..300).map(|n| {
        let path = scratch.join(&format!("projects/synthetic/session-{n:03}.jsonl"));
        std::fs::write(&path, b"not-json\n").unwrap();
        modified(&path, NOW);
        path
    }).collect();
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
    core.poll(NOW + 1_000, &test_id);
    assert_eq!(core.stats.bad_lines, 300);
    let stale = NOW + ACTIVE_MS + 2_000;
    core.poll(stale, &test_id);
    let resumed = stale + DISCOVERY_MS;
    append(&paths[299], b"{}\n", resumed);
    core.poll(resumed, &test_id);
    assert_eq!(core.stats.bad_lines, 300, "a recent retained offset avoids a replay");
    append(&paths[0], b"{}\n", resumed + DISCOVERY_MS);
    core.poll(resumed + DISCOVERY_MS, &test_id);
    assert_eq!(core.stats.bad_lines, 301, "old inactive resume metadata must be evicted; reattach uses bounded backfill");
}

#[test]
fn m12_a_replacement_while_inactive_resets_the_retained_offset() {
    let scratch = Scratch::new("fix-b-m12-replace");
    let path = scratch.join("projects/synthetic/session.jsonl");
    std::fs::write(&path, b"not-json\n").unwrap();
    modified(&path, NOW);
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
    core.poll(NOW + 1_000, &test_id);
    let stale = NOW + ACTIVE_MS + 2_000;
    core.poll(stale, &test_id);
    let replacement = scratch.join("replacement.jsonl");
    std::fs::write(&replacement, b"replacement-is-also-not-json\n").unwrap();
    modified(&replacement, stale + DISCOVERY_MS);
    std::fs::rename(&replacement, &path).unwrap();
    core.poll(stale + DISCOVERY_MS, &test_id);
    assert_eq!(core.stats.tail_resets, 1);
    assert_eq!(core.stats.bad_lines, 2);
}

#[test]
fn a_long_history_is_looked_at_in_turns_and_a_session_that_goes_on_is_still_found() {
    let scratch = Scratch::new("old-in-turns");
    let paths: Vec<_> = (0..3 * OLD_PER_PASS).map(|n| {
        let path = scratch.join(&format!("projects/synthetic/old-{n:04}.jsonl"));
        std::fs::write(&path, b"not-json\n").unwrap();
        modified(&path, NOW - 2 * ACTIVE_MS);
        path
    }).collect();
    std::fs::create_dir_all(scratch.join("sessions")).unwrap();
    let (fsx, spy) = Fsx::with_spy();
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, fsx);
    let mut at = NOW;
    core.poll(at, &test_id);
    let mut pass = |core: &mut ClaudeCore| {
        at += DISCOVERY_MS;
        let before = spy.paths().len();
        core.poll(at, &test_id);
        spy.paths()[before..].iter().filter(|p| paths.contains(p)).count()
    };
    assert_eq!([pass(&mut core), pass(&mut core), pass(&mut core)], [OLD_PER_PASS; 3], "one pass looks at a bounded number of old files");
    assert_eq!(core.stats.bad_lines, 0);

    // Nothing names this session: it is found when its turn comes.
    append(&paths[2 * OLD_PER_PASS + 7], b"not-json\n", NOW + DISCOVERY_MS);
    pass(&mut core);
    pass(&mut core);
    assert_eq!(core.stats.bad_lines, 0);
    pass(&mut core);
    assert_eq!(core.stats.bad_lines, 2, "found within one round");

    // A registered session and a new file do not wait for a turn.
    append(&paths[3 * OLD_PER_PASS - 1], b"not-json\n", NOW + DISCOVERY_MS);
    std::fs::write(scratch.join("sessions/4242.json"), json!({"pid": 4242, "sessionId": format!("old-{:04}", 3 * OLD_PER_PASS - 1), "status": "idle"}).to_string()).unwrap();
    pass(&mut core);
    assert_eq!(core.stats.bad_lines, 4, "a registered session is looked at in every pass");
    let new = scratch.join("projects/synthetic/new.jsonl");
    std::fs::write(&new, b"not-json\n").unwrap();
    modified(&new, NOW);
    pass(&mut core);
    assert_eq!(core.stats.bad_lines, 5, "a new file is looked at in the next pass");
}

#[test]
fn an_old_session_that_goes_on_loses_nothing_while_it_waits_for_its_turn() {
    let scratch = Scratch::new("old-waits");
    let paths: Vec<_> = (0..3 * OLD_PER_PASS).map(|n| {
        let path = scratch.join(&format!("projects/synthetic/old-{n:04}.jsonl"));
        std::fs::write(&path, if n == 2 * OLD_PER_PASS + 8 { "bad-old\n".repeat(20_000) } else { "half a li".into() }).unwrap();
        modified(&path, NOW - 2 * ACTIVE_MS);
        path
    }).collect();
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
    core.poll(NOW, &test_id);
    // 300 KB in the first seconds, much more than the usual 64 KiB at the end.
    let line = format!("{}\n", "x".repeat(9_999));
    append(&paths[2 * OLD_PER_PASS + 7], format!("ne\n{}", line.repeat(30)).as_bytes(), NOW + 1_000);
    // Another file comes to the same place. It is longer than the one before.
    let other = scratch.join("other");
    std::fs::write(&other, line.repeat(40)).unwrap();
    modified(&other, NOW + 1_000);
    std::fs::rename(&other, &paths[2 * OLD_PER_PASS + 8]).unwrap();
    for pass in 1..=3 {
        core.poll(NOW + pass * DISCOVERY_MS, &test_id);
    }
    assert_eq!(core.stats.bad_lines, 31 + 40, "every new line once, also the one that was half there");
}

#[test]
fn a_session_that_goes_on_after_its_place_was_forgotten_is_not_read_twice() {
    let scratch = Scratch::new("old-forgotten");
    let paths: Vec<_> = (0..=MAX_RESUME_TAILS).map(|n| {
        let path = scratch.join(&format!("projects/synthetic/was-{n:04}.jsonl"));
        std::fs::write(&path, b"not-json\n").unwrap();
        modified(&path, NOW);
        path
    }).collect();
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
    core.poll(NOW + 1_000, &test_id);
    assert_eq!(core.stats.bad_lines, paths.len() as u64);
    // All go quiet. One place too many is remembered, so one is forgotten.
    let stale = NOW + ACTIVE_MS + 2_000;
    core.poll(stale, &test_id);
    for path in &paths { append(path, format!("{}\n", "x".repeat(70_000)).as_bytes(), stale); }
    for pass in 1..=3 { core.poll(stale + pass * DISCOVERY_MS, &test_id); }
    assert_eq!(core.stats.bad_lines, 2 * paths.len() as u64, "the line each one gained, and no old line again");
}

#[test]
fn with_a_very_long_history_one_round_still_takes_a_minute_at_most() {
    let scratch = Scratch::new("old-many");
    let rounds = (LIST_MS / DISCOVERY_MS) as usize;
    let count = rounds * OLD_PER_PASS + 500;
    for n in 0..count {
        let path = scratch.join(&format!("projects/synthetic/old-{n:05}.jsonl"));
        std::fs::write(&path, b"").unwrap();
        modified(&path, NOW - 2 * ACTIVE_MS);
    }
    let (fsx, spy) = Fsx::with_spy();
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, fsx);
    core.poll(NOW, &test_id);
    let before = spy.paths().len();
    for pass in 1..=rounds as u64 {
        core.poll(NOW + pass * DISCOVERY_MS, &test_id);
    }
    let seen: std::collections::HashSet<_> = spy.paths()[before..].iter().filter(|p| p.extension().is_some_and(|e| e == "jsonl")).cloned().collect();
    assert_eq!(seen.len(), count, "every old file had its turn");
}

#[cfg(unix)]
#[test]
fn a_folder_that_could_not_be_read_is_tried_again_in_the_next_pass() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("unreadable-once");
    let folder = scratch.join("projects/synthetic");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("one.jsonl"), b"not-json\n").unwrap();
    // An hour from now, so that the folder has long been as it is.
    let start = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64 + 3_600_000;
    modified(&folder.join("one.jsonl"), start);
    let mode = |bits| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(bits)).unwrap();
    mode(0o000);
    if std::fs::read_dir(&folder).is_ok() {
        return mode(0o755); // root may read everything
    }
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, Fsx::real());
    core.poll(start, &test_id);
    assert_eq!(core.stats.bad_lines, 0);
    mode(0o755);
    core.poll(start + DISCOVERY_MS, &test_id);
    assert_eq!(core.stats.bad_lines, 1);
}

#[test]
fn a_folder_is_listed_again_only_after_a_file_came_or_went_or_after_a_minute() {
    let scratch = Scratch::new("listed-once");
    let folder = scratch.join("projects/synthetic");
    // An hour from now, so that the folders have long been as they are.
    let start = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64 + 3_600_000;
    let line = |path: &Path| {
        std::thread::sleep(Duration::from_millis(50)); // the clock of the disk ticks every few milliseconds
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"not-json\n").unwrap();
        modified(path, start);
    };
    line(&folder.join("one.jsonl"));
    let (fsx, spy) = Fsx::with_spy();
    let mut core = ClaudeCore::new(ClaudeConfig { root: scratch.path().into() }, fsx);
    let mut at = start;
    // Asking for the time of the folder is one look at it, listing it a second one.
    let mut listed = |core: &mut ClaudeCore, later: u64| {
        at += later;
        let before = spy.paths().len();
        core.poll(at, &test_id);
        spy.paths()[before..].iter().filter(|p| **p == folder).count() > 1
    };
    assert!(listed(&mut core, 0));
    assert!(!listed(&mut core, DISCOVERY_MS));
    append(&folder.join("one.jsonl"), b"not-json\n", start + 1);
    assert!(!listed(&mut core, DISCOVERY_MS), "a session that goes on changes its file, not the folder");
    assert_eq!(core.stats.bad_lines, 2);

    line(&folder.join("two.jsonl"));
    assert!(listed(&mut core, DISCOVERY_MS));
    assert_eq!(core.stats.bad_lines, 3, "a new session is found in the next pass");
    line(&folder.join("two/subagents/agent-a.jsonl"));
    assert!(listed(&mut core, DISCOVERY_MS));
    assert_eq!(core.stats.bad_lines, 4, "so is its first subagent");
    line(&folder.join("two/subagents/workflows/run/agent-b.jsonl"));
    assert!(listed(&mut core, DISCOVERY_MS));
    assert_eq!(core.stats.bad_lines, 5, "and one of a workflow");
    std::thread::sleep(Duration::from_millis(50));
    std::fs::remove_file(folder.join("one.jsonl")).unwrap();
    assert!(listed(&mut core, DISCOVERY_MS));

    assert!(!listed(&mut core, DISCOVERY_MS));
    assert!(listed(&mut core, LIST_MS), "some disks do not tell");
}
