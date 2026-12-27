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

struct Seat {
    app: HostApp,
    used: u64,
}

#[derive(Default)]
struct Inner {
    seats: HashMap<String, Seat>,
    clock: u64,
    /// (title, agent), newest first.
    notices: VecDeque<(String, String)>,
}

#[derive(Clone, Default)]
pub struct AgentApps(Arc<Mutex<Inner>>);

impl AgentApps {
    pub fn new() -> Self {
        Self::default()
    }

    /// The agents of one hook and the app it came from. `None` (not found this time) keeps what is known.
    pub fn record(&self, agents: &[&str], app: Option<HostApp>) {
        let Some(app) = app else { return };
        let mut g = self.0.lock().unwrap();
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

    /// A notice about `agent` went out. macOS hands back only its title when it is clicked.
    pub fn noticed(&self, title: &str, agent: &str) {
        let mut g = self.0.lock().unwrap();
        g.notices.push_front((title.to_owned(), agent.to_owned()));
        g.notices.truncate(MAX_NOTICES);
    }

    /// The agent of the newest notice with this title.
    pub fn agent_of_notice(&self, title: &str) -> Option<String> {
        self.0.lock().unwrap().notices.iter().find(|(t, _)| t == title).map(|(_, a)| a.clone())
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
        // a session resumed in another app moves there; a hook that names no app changes nothing
        apps.record(&["a"], Some(app(20, "Editor")));
        apps.record(&["a"], None);
        assert_eq!(apps.get("a"), Some(app(20, "Editor")));
        apps.forget(&app(20, "Editor"));
        assert_eq!(apps.names(), HashMap::from([("a-helper".to_string(), "Terminal".to_string())]));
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
    fn a_notice_title_finds_the_newest_agent_it_was_about() {
        let apps = AgentApps::new();
        apps.noticed("Claude Code needs you", "old");
        apps.noticed("Codex needs you", "codex");
        apps.noticed("Claude Code needs you", "new");
        assert_eq!(apps.agent_of_notice("Claude Code needs you").as_deref(), Some("new"));
        assert_eq!(apps.agent_of_notice("Someone else's notice"), None);
        for i in 0..MAX_NOTICES {
            apps.noticed(&format!("{i}"), "x");
        }
        assert_eq!(apps.agent_of_notice("Codex needs you"), None);
    }
}
