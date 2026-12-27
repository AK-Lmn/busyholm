//! End to end on Windows: the entries the installer writes are run the way Claude Code and Codex run them there, against
//! the real `busyholm-hook.exe` and a test receiver, with a space, brackets and an accent in the folder name.
#![cfg(windows)]

use busyholm_installer::{Component, Installer, Layout, Shell, Sources};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_busyholm-hook");

struct Rig {
    _tmp: tempfile::TempDir,
    layout: Layout,
    seen: Receiver<String>,
}

fn rig(folder: &str) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join(folder);
    let layout = Layout { data_dir: root.join("Busyholm"), claude_dir: root.join("claude"), codex_dir: root.join("codex"), opencode_dir: root.join("opencode") };
    for d in [&layout.data_dir, &layout.claude_dir, &layout.codex_dir, &layout.opencode_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, seen) = channel();
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let (mut all, mut chunk) = (Vec::new(), [0u8; 4096]);
            // The body is one JSON object without a line end: it is whole when it can be read.
            while let Ok(n) = s.read(&mut chunk) {
                all.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&all).to_string();
                let whole = text.split_once("\r\n\r\n").is_some_and(|(_, b)| serde_json::from_str::<Value>(b).is_ok());
                if n == 0 || whole {
                    let _ = tx.send(text);
                    break;
                }
            }
            let _ = s.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        }
    });
    std::fs::write(layout.runtime_path(), format!(r#"{{"v":1,"port":{port},"secret":"secret-path-0123456789","token":"token-header-0123456789"}}"#)).unwrap();
    Rig { _tmp: tmp, layout, seen }
}

fn install(rig: &Rig, shell: Shell, c: Component) {
    let inst = Installer::new(rig.layout.clone()).with_shell(shell);
    let plan = inst.plan_install(&[c], &Sources { shim_binary: BIN.into(), opencode_plugin: String::new() }).unwrap();
    inst.apply(&plan).unwrap();
}

/// `cmd /C "<line>"`, as Codex builds it, or `<program> <args> <line>`.
fn run(shell: &str, line: &str, stdin: &str) -> std::process::Output {
    let mut c = match shell {
        "cmd" => Command::new("cmd"),
        "bash" => Command::new(git_bash()),
        other => Command::new(other),
    };
    match shell {
        "cmd" => c.arg("/C").raw_arg(format!("\"{line}\"")),
        "bash" => c.args(["-c", line]),
        _ => c.args(["-NoProfile", "-Command", line]),
    };
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    child.wait_with_output().unwrap()
}

fn git_bash() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("Git").join("bin").join("bash.exe")
}

fn command(rig: &Rig, codex: bool) -> String {
    let (file, at) = if codex { (rig.layout.codex_hooks(), "/hooks/Stop/0/hooks/0/command") } else { (rig.layout.claude_settings(), "/statusLine/command") };
    let v: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    v.pointer(at).unwrap().as_str().unwrap().to_string()
}

const FOLDERS: [&str; 3] = ["plain", "Sam O'Neil (Work)", "José"];

#[test]
fn a_codex_hook_arrives_from_cmd_and_from_powershell() {
    for folder in FOLDERS {
        let rig = rig(folder);
        install(&rig, Shell::GitBash, Component::CodexHooks);
        let line = command(&rig, true);
        for shell in ["cmd", "powershell"] {
            let out = run(shell, &line, &json!({ "hook_event_name": "Stop", "session_id": "thr_1", "cwd": "C:\\BHCANARY" }).to_string());
            let said = format!("{folder}, {shell}: {line}\n{}", String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{said}");
            let got = rig.seen.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| panic!("nothing arrived: {said}"));
            assert!(got.contains("X-Busyholm-Agent: codex") && got.contains("thr_1") && !got.contains("BHCANARY"), "{got}");
        }
    }
}

/// Claude Code runs a status line in Git Bash, or in PowerShell without it. The user's own line has to come out as before.
#[test]
fn the_users_status_line_comes_out_as_before_and_the_limits_arrive() {
    let limits = json!({ "session_id": "s-1", "rate_limits": { "five_hour": { "used_percentage": 12.0, "resets_at": 1791810000 } } }).to_string();
    for (shell, name, own) in [
        (Shell::GitBash, "bash", r#"input=$(cat); echo "caf\303\251 ${#input}"; exit 3"#),
        (Shell::GitBash, "bash", r#"powershell -NoProfile -Command "Write-Output 'two words'""#),
        (Shell::PowerShell, "powershell", r#"$t = $input | Out-String; Write-Output "It's $($t.Trim().Length)"; exit 3"#),
        (Shell::PowerShell, "powershell", r#"$t = [Console]::In.ReadToEnd(); Write-Output "It's $($t.Length)"; exit 3"#),
    ] {
        for folder in FOLDERS {
            let rig = rig(folder);
            std::fs::write(rig.layout.claude_settings(), json!({ "statusLine": { "type": "command", "command": own } }).to_string()).unwrap();
            let before = run(name, own, &limits);
            assert!(!before.stdout.is_empty(), "{own}: {}", String::from_utf8_lossy(&before.stderr));
            install(&rig, shell, Component::ClaudeStatusline);
            let line = command(&rig, false);
            let out = run(name, &line, &limits);
            assert_eq!(String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&before.stdout), "{folder}: {line}\n{}", String::from_utf8_lossy(&out.stderr));
            let got = rig.seen.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| panic!("no limits: {folder}: {line}"));
            assert!(got.contains("\"used_percentage\":12"), "{got}");

            // Without the helper (the data folder was deleted by hand) the user's own line still runs, or nothing does.
            std::fs::remove_file(rig.layout.shim_path()).unwrap();
            let alone = if own.contains("$input") { Vec::new() } else { before.stdout };
            assert_eq!(run(name, &line, &limits).stdout, alone, "{folder}: {line}");
        }
    }
}

/// Windows cannot remove or replace a program that runs, and a hook may run at any moment.
#[test]
fn a_running_hook_does_not_stop_an_update_or_a_disconnect() {
    let rig = rig("busy");
    install(&rig, Shell::GitBash, Component::CodexHooks);
    let hook = || {
        // Its input stays open, so it runs until its own limit of a second.
        let child = Command::new(rig.layout.shim_path()).args(["hook", "--agent", "codex"]).stdin(Stdio::piped()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        child
    };
    let inst = Installer::new(rig.layout.clone());
    let newer = rig.layout.data_dir.with_file_name("newer.exe");
    let mut bytes = std::fs::read(BIN).unwrap();
    bytes.push(0);
    std::fs::write(&newer, &bytes).unwrap();
    let mut running = hook();
    assert!(inst.refresh_shim(&Sources { shim_binary: newer, opencode_plugin: String::new() }).unwrap());
    assert_eq!(std::fs::read(rig.layout.shim_path()).unwrap(), bytes);
    running.wait().unwrap();

    let mut running = hook();
    inst.apply(&inst.plan_disconnect(&[]).unwrap()).unwrap();
    assert!(!rig.layout.shim_path().exists());
    running.wait().unwrap();
}
