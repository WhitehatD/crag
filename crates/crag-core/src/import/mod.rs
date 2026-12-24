//! History brought in: what each agent kept of its sessions before crag was
//! attached, so a new memory starts with the months already on disk.
//!
//! One reader per agent, all behind [`Reader`]: each finds the agent's own
//! store on Windows, macOS and Linux and yields the same [`Entry`]s, an
//! observation with the time it was seen and a key that is the same every
//! time it is read. What a reader cannot read it says ([`Unread`]), never
//! silently. [`ledger`] is the other half: it records entries once each,
//! under one import that can be taken back whole.
//!
//! A reader only ever reads. A database another program may be writing is
//! copied, with its write-ahead log, into crag's own folder, read there and
//! deleted ([`store::Stores`]).
//!
//! What is kept is what live recording keeps: the prompts and who wrote
//! them, each tool call with what it returned, and the agent's last words of
//! each turn. A subagent that shares its parent's session gives its calls
//! and its task, not its words: those come back as the parent's own call's
//! result. Reasoning, system prompts and context the agent's program
//! inserted are left out, and so are crag's own answers.

pub mod claude_code;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod devin;
pub mod factory_droid;
pub mod gemini_cli;
pub mod grok_build;
pub mod kiro;
pub mod kiro_editor;
pub mod ledger;
pub mod lines;
pub mod opencode;
pub mod places;
pub mod qwen_code;
pub mod store;
pub mod talk;
#[cfg(test)]
mod tests;

pub use places::{Os, Places};
pub use store::Stores;
pub use talk::Talk;

use crate::first::outside::Judged;
use crate::keep::{self, Moment, Past, Said};
use crate::observe::rows::Row;
use crate::observe::{scrub_lines, Observation, Seen, OPERATOR, SUBJECT_CAP, TEXT_CAP};
use anyhow::Result;
use serde_json::Value;
use std::path::PathBuf;

/// The folder of a session whose agent recorded none.
pub const NO_FOLDER: &str = "(no folder)";

/// [`Observation::said_by`] for a prompt another agent wrote.
pub const SUBAGENT: &str = "subagent";

/// What an entry was read from. More than one thing can hold the same
/// session, each with keys of its own, so what is in two of them is told by
/// the session and the time ([`ledger::add`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Record {
    /// The agent's own record of the session. Never doubted.
    #[default]
    Own,
    /// The agent's own, of a stretch of the session and with the same keys:
    /// what a compaction left.
    Stretch,
    /// The words and calls, copied by another program or written beside the
    /// agent's own record.
    Copy,
    /// The prompts alone, in one log for all sessions.
    Log,
}

impl Record {
    pub fn is_own(&self) -> bool {
        *self == Record::Own
    }

    /// Counts only where no other record has the same stretch.
    pub fn is_second(self) -> bool {
        matches!(self, Record::Copy | Record::Log)
    }
}

/// One thing a session saw or said, as an agent's own history holds it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    /// What names this event in the agent's history, the same at every read.
    pub key: String,
    /// When it was seen, as [`crate::store::stamp::iso_of_micros`] spells it.
    pub at: String,
    /// Which record of its session it is from.
    #[serde(default, skip_serializing_if = "Record::is_own")]
    pub record: Record,
    /// The agent wrote down no time for it. Then `at` is made up from when its file was last
    /// written, which is later each time the session goes on: it says nothing of when this
    /// was, and tells it from no other entry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub undated: bool,
    #[serde(flatten)]
    pub seen: Observation,
    /// Every string in the arguments of a call. One can name a folder that crag was
    /// told to leave alone, where the record of the call does not. Not kept.
    #[serde(skip)]
    pub arguments: Vec<String>,
}

impl Entry {
    /// The entry with its text and subject scrubbed of credentials and cut
    /// as live recording does ([`scrub_lines`]): what leaves the reader is
    /// already what the ledger keeps.
    pub fn trimmed(mut self) -> Self {
        self.seen.text = scrub_lines(&self.seen.text, TEXT_CAP);
        self.seen.subject = self.seen.subject.map(|s| scrub_lines(&s, SUBJECT_CAP));
        self
    }

    /// The command of a call as it was given. Of a long one only the head is kept, and
    /// the end can say how the rest is meant: where a here-document ends.
    fn whole_command(&self) -> &str {
        let kept = self.seen.subject.as_deref().unwrap_or_default();
        let is_it = |a: &&String| a.len() > SUBJECT_CAP && scrub_lines(a, SUBJECT_CAP) == kept;
        let whole = self.arguments.iter().find(is_it);
        whole.map_or(kept, String::as_str)
    }

    /// Whether crag may have this one, by the rules that hold now
    /// ([`crate::keep`]): not when it happened in a folder crag is kept out of, in a
    /// pause, or in what was forgotten, nor what a session did after something of that.
    /// The entries of a session are to come in the order they happened, those of its
    /// subagents among them.
    pub fn may(&self, past: &mut Past) -> bool {
        self.kept_out(past).is_none()
    }

    /// The same, with the reason when crag may not have it.
    pub fn kept_out(&self, past: &mut Past) -> Option<keep::Why> {
        let o = &self.seen;
        let places = [PathBuf::from(&o.folder)];
        let tool = o.tool.as_deref().unwrap_or_default();
        let is_command = !tool.is_empty() && !self.arguments.is_empty();
        let said = Said {
            command: match is_command {
                true => self.whole_command(),
                false => "",
            },
            values: &self.arguments,
            text: &o.text,
        };
        let is_prompt = o.seen == Seen::Message;
        // Without a word on who wrote it, it was a person.
        let by_a_person = match o.said_by.as_deref() {
            None | Some(OPERATOR | claude_code::COMMAND) => !keep::is_notice(&o.text),
            Some(_) => false,
        };
        let at = crate::store::stamp::parse_iso_micros(&self.at);
        past.may(&Moment {
            agent: o.harness.as_deref(),
            session: o.session_id.as_deref(),
            places: &places,
            typed: is_prompt && by_a_person,
            relayed: match is_prompt {
                true => !by_a_person,
                false => o.seen == Seen::Tool && keep::is_fetched(tool, &said),
            },
            said,
            at: Some(at.unwrap_or(0)),
            ..Moment::default()
        })
        .err()
    }
}

/// One file, or one session of a database: read whole, and not again until
/// it looks different.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Where it is: a path, or `<path>#<session>` in a database.
    pub id: String,
    /// What it looks like now: its size and time, or its last update.
    pub stamp: String,
    /// The session it is the record of. `None` for a log of many sessions'
    /// prompts.
    pub session: Option<String>,
    /// Counted as a session: not a subagent's file, not a second copy.
    pub counted: bool,
    /// When its session began, in microseconds since the epoch.
    pub from: Option<u64>,
    /// The folder it was in, where that is kept apart from it.
    pub folder: Option<String>,
}

impl Source {
    /// A log of many sessions. Read after every agent's sessions: another
    /// agent's copy of one of them holds the answers and calls too, and with
    /// it there the log adds only what the copy lacks.
    pub fn of_many(&self) -> bool {
        self.session.is_none()
    }
}

/// History found and not brought in, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// What it is, counted: `3 old Cascade chats`.
    pub what: String,
    pub why: String,
}

/// What a reader found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Found {
    /// In the order they are to be read: where two hold the same event, the
    /// one it belongs to is first.
    pub sources: Vec<Source>,
    pub unread: Vec<Unread>,
    /// Beside the sessions: `the prompts of 40 sessions whose transcript is
    /// gone`.
    pub also: Vec<String>,
    /// Databases whose program has them open, looked at without what it wrote
    /// last: `OpenCode's opencode.db`. They may hold more than was counted.
    pub in_use: Vec<String>,
}

impl Found {
    /// How many sessions, each counted once.
    pub fn sessions(&self) -> usize {
        self.sources
            .iter()
            .filter(|s| s.counted)
            .filter_map(|s| s.session.as_deref())
            .collect::<std::collections::HashSet<_>>()
            .len()
    }

    /// When the oldest of it began.
    pub fn since(&self) -> Option<u64> {
        self.sources.iter().filter_map(|s| s.from).min()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty() && self.unread.is_empty() && self.in_use.is_empty()
    }

    /// The sessions looking into the database `db` came to, which a person
    /// knows as `what`. An error is a reason it cannot be read, unless it was
    /// looked at without its log: what is missing may be in there.
    pub(crate) fn looked_into(
        &mut self,
        stores: &Stores,
        db: &std::path::Path,
        what: impl Into<String>,
        got: Result<Vec<Source>>,
    ) -> Vec<Source> {
        if stores.without_log(db) {
            self.in_use.push(what.into());
            return got.unwrap_or_default();
        }
        got.unwrap_or_else(|e| {
            self.cannot(what, format!("{e:#}"));
            Vec::new()
        })
    }

    pub(crate) fn cannot(&mut self, what: impl Into<String>, why: impl std::fmt::Display) {
        self.unread.push(Unread {
            what: what.into(),
            why: why.to_string(),
        });
    }
}

/// What reading one source came to.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Readout {
    /// Records that could not be read: a torn line, a broken value.
    pub broken: usize,
    /// Records of a kind this reader knows. None at all in a source that
    /// holds something is a format this crag does not know.
    pub known: usize,
    /// Records of any kind.
    pub records: usize,
}

impl Readout {
    /// The source holds records and none of them is one this reader knows.
    pub fn unknown_format(&self) -> bool {
        self.known == 0 && self.records + self.broken > 0
    }
}

/// Where a reader's entries go.
pub type Sink<'a> = dyn FnMut(Entry) -> Result<()> + 'a;

/// One agent's history.
pub trait Reader: Sync {
    /// The agent, by crag's name for it.
    fn agent(&self) -> &'static str;

    /// Everything of it on this machine, without reading it all: enough to
    /// count sessions and say how far back they go.
    fn find(&self, at: &Places, stores: &Stores) -> Found;

    /// Every entry of one source [`Reader::find`] returned. An error is the
    /// whole source failing to open; a record that cannot be read is counted
    /// and passed.
    fn read(
        &self,
        at: &Places,
        stores: &Stores,
        source: &Source,
        out: &mut Sink<'_>,
    ) -> Result<Readout>;

    /// Until when the agent's own record of this session shows that nothing from
    /// outside can have come into it ([`crate::first::outside`]). `may` says
    /// whether what a call touched may be read.
    ///
    /// `None` where the record cannot show it: its answers are then never shown to
    /// another session. A reader says so for every kind of line it does not know
    /// to be harmless, and for a file with a line it cannot read. Only those of
    /// Claude Code and Codex answer this so far.
    fn judged(
        &self,
        _at: &Places,
        _stores: &Stores,
        _source: &Source,
        _may: &dyn Fn(&Row) -> bool,
    ) -> Option<Judged> {
        None
    }
}

/// A reader for every agent crag attaches to, in the order they are read:
/// Codex comes after Claude Code and Cursor, since it keeps copies of their
/// sessions, which count only where the original is gone.
pub const READERS: [&dyn Reader; 11] = [
    &claude_code::ClaudeCode,
    &cursor::Cursor,
    &codex::Codex,
    &grok_build::GrokBuild,
    &copilot::Copilot,
    &gemini_cli::GeminiCli,
    &kiro::Kiro,
    &devin::Devin,
    &qwen_code::QwenCode,
    &factory_droid::FactoryDroid,
    &opencode::OpenCode,
];

/// The value at dotted path `at` in `v`, `Null` where there is none.
pub(crate) fn get<'a>(v: &'a Value, at: &str) -> &'a Value {
    at.split('.').fold(v, |v, key| &v[key])
}

/// The string at dotted path `at`, when there is one that is not empty.
pub(crate) fn text<'a>(v: &'a Value, at: &str) -> Option<&'a str> {
    get(v, at).as_str().filter(|s| !s.is_empty())
}

/// An instant as agents write them, in microseconds since the epoch: an
/// ISO-8601 string, or a number of seconds, milliseconds or microseconds,
/// told apart by size.
pub(crate) fn when(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => match crate::store::stamp::parse_iso_micros(s) {
            Some(at) => Some(at),
            None => s.parse::<f64>().ok().and_then(number_when),
        },
        Value::Number(n) => n.as_f64().and_then(number_when),
        _ => None,
    }
}

fn number_when(n: f64) -> Option<u64> {
    // Anything before 1990 is a counter or a missing value, not a date.
    const FLOOR: f64 = 631_152_000.0;
    let secs = if n >= 1e14 {
        n / 1e6
    } else if n >= 1e11 {
        n / 1e3
    } else {
        n
    };
    (FLOOR..4e9)
        .contains(&secs)
        .then(|| (secs * 1e6).round() as u64)
}

/// Text as agents keep it: a string, or an array of strings and of parts
/// with their text at `text`, joined by newlines. With `kind`, only parts of
/// that `type`.
pub(crate) fn parts_text(v: &Value, kind: Option<&str>) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter(|p| {
                p.is_string()
                    || kind.is_none_or(|k| {
                        p["type"]
                            .as_str()
                            .is_some_and(|t| t.eq_ignore_ascii_case(k))
                    })
            })
            .filter_map(|p| p.as_str().or_else(|| p["text"].as_str()))
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(_) => v["text"].as_str().unwrap_or_default().to_string(),
        _ => String::new(),
    }
}

/// A value an agent keeps either as JSON or as a string holding JSON.
pub(crate) fn decoded(v: &Value) -> Value {
    match v.as_str() {
        Some(s) => serde_json::from_str(s).unwrap_or_else(|_| v.clone()),
        None => v.clone(),
    }
}

/// `file:///d%3A/work/a%20b` as `D:/work/a b`, the drive in capitals as
/// hooks and Windows itself write it; a remote folder
/// (`vscode-remote://<host>/path`) keeps its scheme, so it is never taken
/// for a folder on this computer; a plain path is itself.
pub(crate) fn uri_path(uri: &str) -> String {
    let Some(rest) = uri.strip_prefix("file://") else {
        return if uri.contains("://") {
            percent_decoded(uri)
        } else {
            uri.to_string()
        };
    };
    let path = percent_decoded(rest);
    match path.split_once('/') {
        // file://server/share
        Some((server, share)) if !server.is_empty() => file_path(server, &format!("/{share}")),
        _ => file_path("", &path),
    }
}

/// The same of an address kept in its parts, as VS Code and the editors made
/// from it write one into JSON: nothing in it is escaped, and `fsPath` is
/// there only when the program had used it.
pub(crate) fn uri_parts(uri: &Value) -> Option<String> {
    let scheme = text(uri, "scheme").unwrap_or("file");
    let authority = text(uri, "authority").unwrap_or_default();
    let path = match text(uri, "path") {
        Some(p) => p.to_string(),
        None => {
            let p = crate::paths::slash(text(uri, "fsPath")?);
            if p.starts_with('/') {
                p
            } else {
                format!("/{p}")
            }
        }
    };
    Some(if scheme == "file" {
        file_path(authority, &path)
    } else {
        format!("{scheme}://{authority}{path}")
    })
}

/// The path of a `file` address on `server`, or on this computer.
fn file_path(server: &str, path: &str) -> String {
    if !server.is_empty() {
        return format!("//{server}{path}");
    }
    let b = path.as_bytes();
    if b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        local_path(&path[1..])
    } else {
        path.to_string()
    }
}

/// A path of this computer as the ledger spells it: `d:\work\shop`, as
/// editors made from VS Code keep one, is `D:/work/shop`.
pub(crate) fn local_path(path: &str) -> String {
    let path = crate::paths::slash(path);
    let b = path.as_bytes();
    if b.len() > 1 && b[0].is_ascii_lowercase() && b[1] == b':' {
        path[..1].to_ascii_uppercase() + &path[1..]
    } else {
        path
    }
}

/// `%XX` read as the byte it names; anything malformed kept as it is.
pub(crate) fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| s.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `text` without the `<tag ...>...</tag>` blocks an agent's program added.
pub(crate) fn without_blocks(text: &str, tags: &[&str]) -> String {
    let mut out = text.to_string();
    for tag in tags {
        let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
        while let Some(start) = out.find(&open) {
            // `<rule` does not open `<rules>`: the name has to end here.
            if !out[start + open.len()..].starts_with(['>', ' ', '\n', '\r', '\t']) {
                break;
            }
            let Some(end) = out[start..].find(&close) else {
                break;
            };
            out.replace_range(start..start + end + close.len(), "");
        }
    }
    out.trim().to_string()
}
