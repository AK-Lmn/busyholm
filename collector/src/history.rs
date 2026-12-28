//! The opt-in history import (SPEC 4.5, 5.7): counts per day from what the agents wrote down before the island was
//! there. An adapter turns one log line into a `Record`, a time and a kind; nothing else of the line gets here, and only
//! the finished counts leave (`Tally::finish`).
use std::{collections::{BTreeMap,HashSet},hash::{DefaultHasher,Hash,Hasher},sync::Arc};
use busyholm_contracts::{common::{Day,Tool},ledger::LedgerDays};
use jiff::{civil::Date,tz::TimeZone,ToSpan};
use crate::ledger::{Calendar,Counter,LedgerStore};

/// So many days before the first day the island counted itself.
pub const DAYS:i64=30;
/// A longer silence inside a turn is not counted as work (SPEC 5.5: an open turn may be silent this long).
const SILENT_MS:u64=20*60*1000;
const DAY_MS:u64=86_400_000;

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Kind {
    /// A turn begins.
    Prompt,
    /// The agent or one of its tools did something.
    Work,
    /// A turn is over. The number is the same in every copy of the line (a resumed or forked session has copies).
    End(u64),
    Interrupted(u64),
    /// Close the work span without crediting a finish or an interruption.
    Failed,
}
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct Record {pub at:u64,pub kind:Kind}

/// What tells a line from its copies: a number made from the agent's own id. Only kept while the import runs.
pub fn number(id:&str)->u64 {let mut h=DefaultHasher::new();id.hash(&mut h);h.finish()}

/// One log file while it is read.
pub struct Thread {tool:Tool,main:bool,began:bool,/** the last sign of work in the open turn */ last:Option<u64>}
impl Thread {pub fn new(tool:Tool,main:bool)->Self {Self{tool,main,began:false,last:None}}}

#[derive(Default)]
struct Ending {
    main_end:Option<u64>,sub_end:Option<u64>,main_interrupted:Option<u64>,
}

pub struct Tally {
    calendar:Arc<dyn Calendar>,from:Day,until:Day,from_ms:u64,until_ms:u64,counts:LedgerStore,
    /// Spans with a main session at work, by tool. They overlap until `finish` joins them.
    work:BTreeMap<Tool,Vec<(u64,u64)>>,endings:BTreeMap<(Tool,u64),Ending>,began:HashSet<(Tool,u64)>,
}
impl Tally {
    /// For the `DAYS` days before `until`. None when that is not a day.
    pub fn new(calendar:Arc<dyn Calendar>,until:&str)->Option<Self> {
        let end:Date=until.parse().ok()?;let start=end.checked_sub(DAYS.days()).ok()?;
        let ms=|d:Date|d.to_zoned_datetime(TimeZone::UTC).ok().and_then(|z|u64::try_from(z.timestamp().as_millisecond()).ok());
        Some(Self{counts:LedgerStore::new(0,0,calendar.clone()),calendar,from:start.to_string(),until:end.to_string(),
            // Wide enough for every time zone; the day itself decides below.
            from_ms:ms(start)?.saturating_sub(DAY_MS),until_ms:ms(end)?+DAY_MS,work:BTreeMap::new(),endings:BTreeMap::new(),began:HashSet::new()})
    }
    /// A file last written before this has nothing for the import.
    pub fn from_ms(&self)->u64 {self.from_ms}
    fn counted(&self,at:u64)->bool {(self.from_ms..self.until_ms).contains(&at)&&{let day=self.calendar.day(at);self.from<=day&&day<self.until}}

    pub fn add(&mut self,thread:&mut Thread,record:Record) {
        let (tool,at)=(thread.tool,record.at);
        if !std::mem::replace(&mut thread.began,true)&&thread.main&&self.began.insert((tool,at))&&self.counted(at) {self.counts.count(tool,at,Counter::Sessions);}
        if let (Some(last),true)=(thread.last,record.kind!=Kind::Prompt&&thread.main) {
            if at>last&&at-last<=SILENT_MS&&at>self.from_ms&&last<self.until_ms {
                let spans=self.work.entry(tool).or_default();
                match spans.last_mut() {Some(s) if s.1==last=>s.1=at,_=>spans.push((last,at))}
            }
        }
        match record.kind {
            Kind::Prompt=>thread.last=Some(at),
            Kind::Work=>thread.last=thread.last.map(|last|last.max(at)),
            Kind::Failed=>thread.last=None,
            Kind::End(id)|Kind::Interrupted(id)=>{
                thread.last=None;
                let ending=self.endings.entry((tool,id)).or_default();
                let slot=match (record.kind,thread.main) {
                    (Kind::End(_),true)=>Some(&mut ending.main_end),
                    (Kind::End(_),false)=>Some(&mut ending.sub_end),
                    (_,true)=>Some(&mut ending.main_interrupted),
                    _=>None,
                };
                if let Some(slot)=slot {
                    *slot=Some(match *slot {Some(first)=>first.min(at),None=>at});
                }
            },
        }
    }
    /// The counts of the days on which a turn was finished or an agent worked.
    pub fn finish(mut self)->LedgerDays {
        // A copy can be read before the file it came from. Decide once every copy is in: a turn of the
        // session wins over the same copy in a subagent's file, and a finish over a conflicting interrupt.
        // The earliest copy of each kind gives the day, so the answer does not depend on the order of files.
        for ((tool,_),ending) in std::mem::take(&mut self.endings) {
            let (at,counter)=if let Some(at)=ending.main_end {(at,Counter::Turns)}
                else if let Some(at)=ending.sub_end {(at,Counter::SubagentTurns)}
                else if let Some(at)=ending.main_interrupted {(at,Counter::Interrupted)}
                else {continue};
            if self.counted(at) {self.counts.count(tool,at,counter);}
        }
        for (tool,mut spans) in std::mem::take(&mut self.work) {
            spans.sort_unstable();
            let mut open=spans[0];
            for s in spans.into_iter().skip(1) {
                if s.0<=open.1 {open.1=open.1.max(s.1);} else {self.counts.work(tool,open.0,open.1-open.0);open=s;}
            }
            self.counts.work(tool,open.0,open.1-open.0);
        }
        let (from,until)=(self.from,self.until);
        self.counts.value.days.retain(|day,tools|{
            tools.retain(|_,c|c.turns>0||c.working_seconds>0);
            from<=*day&&*day<until&&!tools.is_empty()
        });
        self.counts.value.days
    }
}

/// The calling thread gives way to other work. Not macOS's lowest class: there a read waits for every other use of the
/// disk, and beside Spotlight only a few logs a second were read.
pub fn step_back() {
    // SAFETY: both calls only change the calling thread.
    #[cfg(target_os="macos")] unsafe {libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY,0);}
    #[cfg(target_os="linux")] unsafe {libc::setpriority(libc::PRIO_PROCESS,0,19);}
}
