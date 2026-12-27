//! End to end on Windows: the entries the installer writes are run the way Claude Code and Codex run them there, against
//! the real `busyholm-hook.exe` and a test receiver, with a space, brackets and an accent in the folder name.
#![cfg(windows)]

use busyholm_installer::{Component, InstallError, Installer, Layout, Shell, Sources};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_busyholm-hook");

struct Rig {
    tmp: tempfile::TempDir,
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
    Rig { tmp, layout, seen }
}

impl Rig {
    fn root(&self) -> &Path {
        self.tmp.path()
    }
}

fn sources() -> Sources {
    Sources { shim_binary: BIN.into(), opencode_plugin: String::new() }
}

fn install(rig: &Rig, shell: Shell, c: Component) {
    let inst = Installer::new(rig.layout.clone()).with_shell(shell);
    inst.apply(&inst.plan_install(&[c], &sources()).unwrap()).unwrap();
}

/// `cmd /C "<line>"`, as Codex builds it, or `<program> <args> <line>`.
fn run(rig: &Rig, shell: &str, line: &str, stdin: &str) -> std::process::Output {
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
    let mut child = c.current_dir(rig.root()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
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

/// The last one runs its text where PowerShell takes the curly quote for the end of a word.
const FOLDERS: [&str; 5] = ["plain", "Sam O'Neil (Work)", "José", "Sam O’Neil", "x’+(ni pwned)+’"];

fn nothing_ran(rig: &Rig) {
    assert!(!rig.root().join("pwned").exists(), "a folder name ran as a command");
}

#[test]
fn a_codex_hook_arrives_from_cmd_and_from_powershell() {
    let more = ["100%", "sam@host", "a, b; c=d", "#[a]{b}~!+-_)", "日本 ह्"];
    for folder in FOLDERS.into_iter().chain(more) {
        let rig = rig(folder);
        install(&rig, Shell::GitBash, Component::CodexHooks);
        let line = command(&rig, true);
        for shell in ["cmd", "powershell", "pwsh"] {
            let out = run(&rig, shell, &line, &json!({ "hook_event_name": "Stop", "session_id": "thr_1", "cwd": "C:\\BHCANARY" }).to_string());
            let said = format!("{folder}, {shell}: {line}\n{}", String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{said}");
            let got = rig.seen.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| panic!("nothing arrived: {said}"));
            assert!(got.contains("X-Busyholm-Agent: codex") && got.contains("thr_1") && !got.contains("BHCANARY"), "{got}");
            nothing_ran(&rig);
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
        // PowerShell 7 has a grammar of its own, and Claude Code prefers it.
        (Shell::PowerShell, "pwsh", r#"$t = $null ?? [Console]::In.ReadToEnd(); Write-Output "It’s $($t.Length) in $($PSVersionTable.PSVersion)"; exit 3"#),
        // These stand only at the start of a text, never inside a block.
        (Shell::PowerShell, "pwsh", "using namespace System.Text; [StringBuilder]::new('two words').ToString(); exit 3 # mine"),
        (Shell::PowerShell, "pwsh", "param($a = 'two words'); $a; exit 3"),
    ] {
        for folder in FOLDERS {
            let rig = rig(folder);
            std::fs::write(rig.layout.claude_settings(), json!({ "statusLine": { "type": "command", "command": own } }).to_string()).unwrap();
            let before = run(&rig, name, own, &limits);
            assert!(!before.stdout.is_empty(), "{own}: {}", String::from_utf8_lossy(&before.stderr));
            install(&rig, shell, Component::ClaudeStatusline);
            let line = command(&rig, false);
            let out = run(&rig, name, &line, &limits);
            assert_eq!(String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&before.stdout), "{folder}: {line}\n{}", String::from_utf8_lossy(&out.stderr));
            assert_eq!(out.status.success(), before.status.success(), "{folder}: {line}");
            let got = rig.seen.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| panic!("no limits: {folder}: {line}"));
            assert!(got.contains("\"used_percentage\":12"), "{got}");

            // Without the helper (the data folder was deleted by hand) the user's own line still runs, or nothing does.
            std::fs::remove_file(rig.layout.shim_path()).unwrap();
            let alone = if own.contains("$input") { Vec::new() } else { before.stdout };
            assert_eq!(run(&rig, name, &line, &limits).stdout, alone, "{folder}: {line}");
            nothing_ran(&rig);
        }
    }
}

/// Without PowerShell 7 the user's own line runs in the PowerShell of Windows.
#[test]
fn the_users_line_runs_in_the_powershell_that_is_there() {
    let tmp = tempfile::tempdir().unwrap();
    let saved = tmp.path().join("saved.bak");
    let own = r#"Write-Output "PowerShell $($PSVersionTable.PSVersion.Major)""#;
    std::fs::write(&saved, json!({ "type": "command", "command": own }).to_string()).unwrap();
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let old = std::env::join_paths([system.clone(), system.join("WindowsPowerShell").join("v1.0")]).unwrap();
    for (path, says) in [(std::env::var_os("PATH").unwrap(), "PowerShell 7"), (old, "PowerShell 5")] {
        let mut c = Command::new(BIN);
        c.args(["statusline", "--shell", "powershell", "--prev-file"]).arg(&saved).env("PATH", path).stdin(Stdio::null());
        let out = c.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), says, "{}", String::from_utf8_lossy(&out.stderr));
    }
}

/// A program that has the file open can save in the time we wait for it. What it saved has to stay.
#[test]
fn a_save_while_the_file_is_locked_is_never_overwritten() {
    // (what is there at the start, what the other program saves)
    let edit = r#"{"model":"theirs"}"#;
    for (connected, before) in [(false, Some("{}")), (true, Some("{}")), (true, None)] {
        let rig = rig("locked");
        let file = rig.layout.claude_settings();
        if let Some(text) = before {
            std::fs::write(&file, text).unwrap();
        }
        if connected {
            install(&rig, Shell::GitBash, Component::ClaudeHooks);
        }
        let inst = Installer::new(rig.layout.clone());
        let plan = if connected { inst.plan_disconnect(&[]) } else { inst.plan_install(&[Component::ClaudeHooks], &sources()) }.unwrap();
        // Others may read and write it, not replace or remove it (FILE_SHARE_READ and FILE_SHARE_WRITE).
        let mut theirs = std::fs::OpenOptions::new().read(true).write(true).share_mode(3).open(&file).unwrap();
        let saver = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            theirs.set_len(0).unwrap();
            theirs.write_all(edit.as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(100));
        });
        let result = inst.apply(&plan);
        saver.join().unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), edit, "connected {connected}, {before:?}");
        assert!(matches!(result, Err(InstallError::ChangedDuringApply { .. })), "{result:?}");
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
