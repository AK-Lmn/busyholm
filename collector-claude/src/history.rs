//! One transcript line for the opt-in history import: a time and a kind (`collector::history`). The struct names the only
//! keys that are read; everything else in a line is skipped while parsing.
use collector::history::{number, Kind, Record};
use serde::{de::IgnoredAny, Deserialize};

use crate::time::parse_iso_ms;

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    ty: String,
    timestamp: String,
    #[serde(rename = "isMeta")]
    meta: Option<bool>,
    #[serde(rename = "isSidechain")]
    sidechain: Option<bool>,
    #[serde(rename = "isApiErrorMessage")]
    api_error: Option<bool>,
    /// Only whether it is there: the line is the answer of a tool.
    #[serde(rename = "toolUseResult")]
    tool: Option<IgnoredAny>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    stop_reason: Option<String>,
}

/// None for a line that says nothing about turns or work, and for a broken one. `main` is false for a subagent's file.
pub fn record(line: &[u8], main: bool) -> Option<Record> {
    let l: Line = serde_json::from_slice(line).ok()?;
    let at = parse_iso_ms(&l.timestamp)?;
    // Older versions wrote the lines of subagents into the main file as well.
    if l.meta == Some(true) || (main && l.sidechain == Some(true)) {
        return None;
    }
    let kind = match l.ty.as_str() {
        "user" if l.tool.is_some() => Kind::Work,
        "user" => Kind::Prompt,
        "assistant" if l.api_error != Some(true) => {
            let m = l.message?;
            match m.stop_reason.as_deref() {
                // The same reasons as in the live reader (`transcript`).
                Some("end_turn" | "max_tokens" | "refusal") => Kind::End(number(m.id.as_deref().unwrap_or(&l.timestamp))),
                _ => Kind::Work,
            }
        }
        _ => return None,
    };
    Some(Record { at, kind })
}
