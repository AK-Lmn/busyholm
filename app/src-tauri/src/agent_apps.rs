//! Which app each agent runs in, so a click on the bell, a notice or a row can bring that app forward.
//!
//! The hook helper reports the process that ran the hook and the bundle identifier it inherited
//! (`collector::origin`); `platform::agent_app` turns that into a running app. Kept in memory only: it is never
//! written, logged or put into a snapshot. Pages get the app's name and nothing else.
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// The app that holds an agent's terminal or editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostApp {
    pub pid: u32,
    pub bundle: Option<String>,
    /// As the Dock shows it ("Terminal").
    pub name: String,
}

/// More agents than this at once are not remembered; the one heard from longest ago is dropped.
const MAX_AGENTS: usize = 256;
/// Notices whose click can still be placed.
const MAX_NOTICES: usize = 32;
/// A notice is delivered this many seconds after it was shown at the latest; the library itself waits two.
const DELIVERY: f64 = 10.0;
/// In case the system rounds the time of delivery down.
const ROUNDING: f64 = 1.0;

struct Seat {
    app: HostApp,
    used: u64,
}

struct Shown {
    title: String,
    agent: String,
    /// Seconds since 1970, just before it was handed to the system.
    at: f64,
}

#[derive(Default)]
struct Inner {
    seats: HashMap<String, Seat>,
    clock: u64,
    /// Newest first.
    notices: VecDeque<Shown>,
}

#[derive(Clone, Default)]
pub struct AgentApps(Arc<Mutex<Inner>>);

impl AgentApps {
    pub fn new() -> Self {
        Self::default()
    }

    /// The agents of one hook and the app it came from. `None`: they now run where no app can be found, such as a
    /// session resumed over ssh, and must not lead to where they were before.
    pub fn record(&self, agents: &[&str], app: Option<HostApp>) {
        let mut g = self.0.lock().unwrap();
        let Some(app) = app else {
            g.seats.retain(|id, _| !agents.contains(&id.as_str()));
            return;
        };
        for agent in agents {
            g.clock += 1;
            let used = g.clock;
            if g.seats.len() >= MAX_AGENTS && !g.seats.contains_key(*agent) {
                if let Some(old) = g.seats.iter().min_by_key(|(_, s)| s.used).map(|(id, _)| id.clone()) {
                    g.seats.remove(&old);
                }
            }
            g.seats.insert(agent.to_string(), Seat { app: app.clone(), used });
        }
    }

    pub fn get(&self, agent: &str) -> Option<HostApp> {
        self.0.lock().unwrap().seats.get(agent).map(|s| s.app.clone())
    }

    /// The app is gone: its agents are no longer offered a way there.
    pub fn forget(&self, app: &HostApp) {
        self.0.lock().unwrap().seats.retain(|_, s| s.app != *app);
    }

    /// Agent id to app name, for the pages.
    pub fn names(&self) -> HashMap<String, String> {
        self.0.lock().unwrap().seats.iter().map(|(id, s)| (id.clone(), s.app.name.clone())).collect()
    }

    /// A notice about `agent` is about to be shown, at `at` seconds since 1970.
    pub fn noticed(&self, title: &str, agent: &str, at: f64) {
        let mut g = self.0.lock().unwrap();
        g.notices.push_front(Shown { title: title.to_owned(), agent: agent.to_owned(), at });
        g.notices.truncate(MAX_NOTICES);
    }

    /// The agent of the clicked notice. Titles repeat ("Claude Code needs you"), and a notice stays in Notification
    /// Center for days, so the time at which macOS delivered it decides. `None` if that fits no notice, or two agents.
    pub fn agent_of_notice(&self, title: &str, delivered: Option<f64>) -> Option<String> {
        let g = self.0.lock().unwrap();
        let mut fits = g.notices.iter().filter(|n| n.title == title && delivered.is_none_or(|d| (n.at - ROUNDING..=n.at + DELIVERY).contains(&d)));
        let agent = &fits.next()?.agent;
        fits.all(|n| n.agent == *agent).then(|| agent.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(pid: u32, name: &str) -> HostApp {
        HostApp { pid, bundle: Some(format!("test.{name}")), name: name.into() }
    }

    #[test]
    fn an_agent_leads_to_the_app_it_was_last_heard_from() {
        let apps = AgentApps::new();
        apps.record(&["a", "a-helper"], Some(app(10, "Terminal")));
        apps.record(&["b"], Some(app(20, "Editor")));
        assert_eq!(apps.get("a-helper"), Some(app(10, "Terminal")));
        // a session resumed in another app moves there
        apps.record(&["a"], Some(app(20, "Editor")));
        assert_eq!(apps.get("a"), Some(app(20, "Editor")));
        apps.forget(&app(20, "Editor"));
        assert_eq!(apps.names(), HashMap::from([("a-helper".to_string(), "Terminal".to_string())]));
        // and one that now runs outside every app leads nowhere
        apps.record(&["a-helper"], None);
        assert_eq!(apps.get("a-helper"), None);
    }

    #[test]
    fn the_agents_heard_from_longest_ago_are_dropped_first() {
        let apps = AgentApps::new();
        for i in 0..MAX_AGENTS {
            apps.record(&[&format!("agent {i}")], Some(app(10, "Terminal")));
        }
        apps.record(&["agent 0"], Some(app(10, "Terminal")));
        apps.record(&["one more"], Some(app(10, "Terminal")));
        assert_eq!(apps.names().len(), MAX_AGENTS);
        assert!(apps.get("agent 0").is_some() && apps.get("one more").is_some() && apps.get("agent 1").is_none());
    }

    #[test]
    fn an_old_notice_still_leads_to_its_own_agent() {
        let apps = AgentApps::new();
        let title = "Claude Code needs you";
        apps.noticed(title, "first", 1000.0);
        apps.noticed("Codex needs you", "codex", 1500.0);
        apps.noticed(title, "second", 2000.0);
        assert_eq!(apps.agent_of_notice(title, Some(1000.2)).as_deref(), Some("first"));
        assert_eq!(apps.agent_of_notice(title, Some(2003.0)).as_deref(), Some("second"));
        assert_eq!(apps.agent_of_notice(title, Some(1999.0)).as_deref(), Some("second"), "a rounded time");
        assert_eq!(apps.agent_of_notice(title, Some(500.0)), None, "left over from an earlier run");
        assert_eq!(apps.agent_of_notice(title, Some(1500.0)), None);
        // no time, or two of them at once: only sure when both are about the same agent
        assert_eq!(apps.agent_of_notice(title, None), None);
        assert_eq!(apps.agent_of_notice("Codex needs you", None).as_deref(), Some("codex"));
        apps.noticed(title, "third", 2001.0);
        assert_eq!(apps.agent_of_notice(title, Some(2002.0)), None);
        for i in 0..MAX_NOTICES {
            apps.noticed(&format!("{i}"), "x", 3000.0);
        }
        assert_eq!(apps.agent_of_notice("Codex needs you", Some(1500.0)), None);
    }
}
