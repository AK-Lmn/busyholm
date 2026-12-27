//! Tells the app which terminal or editor the agent runs in, so a click on the bell can bring it forward.
//! Two values, both about processes and never about their content: the id of the process that ran this hook, and
//! the bundle identifier (`com.apple.Terminal`) macOS gives every program started from an app.

pub const PARENT_HEADER: &str = "X-Busyholm-Parent";
pub const APP_HEADER: &str = "X-Busyholm-App";

/// Letters, digits, dots and hyphens: what a bundle identifier consists of, and nothing a header could be broken with.
fn bundle_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 155 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// Header lines, each ending in CR LF. Empty where the app cannot use them.
pub fn headers() -> String {
    #[cfg(target_os = "macos")]
    {
        lines(std::os::unix::process::parent_id(), std::env::var("__CFBundleIdentifier").ok().as_deref())
    }
    #[cfg(not(target_os = "macos"))]
    String::new()
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn lines(parent: u32, app: Option<&str>) -> String {
    let mut out = format!("{PARENT_HEADER}: {parent}\r\n");
    if let Some(app) = app.filter(|a| bundle_ok(a)) {
        out.push_str(&format!("{APP_HEADER}: {app}\r\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_bundle_identifier_is_sent() {
        assert_eq!(lines(42, Some("com.apple.Terminal")), "X-Busyholm-Parent: 42\r\nX-Busyholm-App: com.apple.Terminal\r\n");
        for bad in ["", "a b", "/Users/someone/project", "x\r\nX-Busyholm-Token: 1", &"a".repeat(156)] {
            assert_eq!(lines(42, Some(bad)), "X-Busyholm-Parent: 42\r\n");
        }
        assert_eq!(lines(42, None), "X-Busyholm-Parent: 42\r\n");
    }
}
