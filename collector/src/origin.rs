//! Which app an agent runs in, as the hook helper reports it: the process that started the hook and the bundle
//! identifier it inherited. It lets the shell bring that terminal or editor forward when the agent waits.
//!
//! It never becomes part of an event: nothing here is stored, logged or put into a snapshot.
use std::sync::Arc;

pub const PARENT_HEADER:&str="X-Busyholm-Parent";
pub const APP_HEADER:&str="X-Busyholm-App";

#[derive(Debug,Clone,PartialEq,Eq,Default)]
pub struct Origin {pub parent:Option<u32>,pub app:Option<String>}
impl Origin {
    /// Reads the two header values. A value that is not a process id or a bundle identifier counts as absent.
    pub fn parse(parent:Option<&str>,app:Option<&str>)->Option<Self> {
        let parent=parent.and_then(|p|p.parse::<u32>().ok()).filter(|p|*p>1&&*p<=i32::MAX as u32);
        let app=app.filter(|a|!a.is_empty()&&a.len()<=155&&a.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'.'||b==b'-')).map(str::to_owned);
        (parent.is_some()||app.is_some()).then_some(Self{parent,app})
    }
}

/// Gets the agents (instance ids) one accepted hook was about and where it came from. Called on a receiver thread
/// before the events are queued and before the helper gets its answer, so the reported process still runs.
pub type OriginSink=Arc<dyn Fn(&[&str],&Origin)+Send+Sync>;
