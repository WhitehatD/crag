//! The first notes. A new person has sessions and no note. After a yes, each
//! tool reads short pieces of its own old sessions once and writes the few notes
//! a later session needs.
//!
//! crag calls no model. It chooses what is read ([`choose`]), lays it out in
//! parts the tool can take ([`part`]), and keeps where a reading stands and what
//! came of it ([`ledger`]). The agent in front of the person does the reading,
//! with the person's own plan or key.
//!
//! What is read can carry what others wrote, and what comes of it is handed to
//! every later session. So [`outside`] says from where on a session's answers are
//! not shown, [`order`] which notes are not taken, and [`reads`] keeps the text out
//! of the record of the chat that reads it.
//!
//! [`choose`] is used twice: on the tools' own files before the yes, to say what
//! the reading takes, and on the ledger after it. So what the person was told is
//! measured from what is read.
//!
//! Choosing looks at sessions, never at notes: crag still infers nothing from a
//! note's words.

pub mod choose;
pub mod ledger;
pub mod order;
pub mod outside;
pub mod part;
pub mod reads;

pub use choose::{choose, Choice, Piece, Rules};
pub use part::{measure, Measured};

use crate::import::Entry;
use crate::keep;
use crate::observe::rows::Row;
use crate::observe::OPERATOR;

/// The most sessions a reading takes, the newest first.
pub const SESSIONS: usize = 40;
/// Fewer than this repeat nothing and are not worth a reading.
pub const LEAST_SESSIONS: usize = 5;
/// The oldest session a reading takes. Most values of an older one have changed.
pub const DAYS: u64 = 90;
/// How many of the newest sessions are looked at to find [`SESSIONS`].
pub const LOOKED_AT: usize = 120;
/// The most text of a whole reading, in bytes.
pub const TEXT: usize = 72_000;
/// The largest part, in bytes. A tool can declare less.
pub const PART: usize = 24_000;

/// How many notes are asked for: one for every three sessions, and as many as a
/// person reads the headlines of in a few minutes.
pub fn wanted(sessions: usize) -> usize {
    (sessions / 3).clamp(5, 20)
}

/// The most notes that are taken: a person has to be able to read them.
pub fn most(wanted: usize) -> usize {
    wanted + wanted / 2
}

/// The type of a note written this way. It is signed with the note, like every
/// type.
pub const NOTE_TYPE: &str = "first-note";

/// Whether what a row holds may be read, by the rules a person set about folders,
/// sessions and pauses ([`crate::keep`]).
///
/// A row that may not be read is not shown, and it is not passed over either:
/// what the agent said after it can tell of it ([`outside::own`]).
pub fn may_read(rules: &keep::Rules) -> impl Fn(&Row) -> bool + '_ {
    let past = keep::Past::new(rules);
    move |row| {
        let places = [std::path::PathBuf::from(&row.folder)];
        let subject = row.subject.clone().unwrap_or_default();
        let is_tool = row.seen == crate::observe::Seen::Tool;
        let values = [subject];
        let said = keep::Said {
            command: if is_tool { &values[0] } else { "" },
            values: if is_tool { &values } else { &[] },
            text: &row.text,
        };
        past.may_alone(&keep::Moment {
            agent: Some(&row.harness),
            session: Some(&row.session),
            places: &places,
            said,
            at: Some(row.at),
            ..Default::default()
        })
        .is_ok()
    }
}

/// `row` was typed by a person.
fn is_typed(row: &Row) -> bool {
    let by_person = row.said_by.as_deref() == Some(OPERATOR);
    row.seen == crate::observe::Seen::Message && by_person && !is_in_a_tag(&row.text)
}

/// The whole of it stands in one tag, as programs put what they add to a
/// prompt: `<agent_skills>...</agent_skills>`. A person does not write so, and a
/// new tag is there before a reader knows it.
fn is_in_a_tag(text: &str) -> bool {
    let inside = || {
        let (tag, _) = text
            .trim()
            .strip_prefix('<')?
            .split_once(['>', ' ', '\n'])?;
        let is_name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
        let named = tag.len() > 3 && tag.chars().all(is_name);
        Some(named && text.trim_end().ends_with(&format!("</{tag}>")))
    };
    inside() == Some(true)
}

/// The rows of a session a tool kept itself, before any of it is in the ledger.
/// They are numbered from `from`, and `project` says which project a folder is.
pub fn rows(entries: Vec<Entry>, from: i64, project: &dyn Fn(&str) -> Option<String>) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    for e in entries {
        let Some(at) = crate::store::stamp::parse_iso_micros(&e.at) else {
            continue;
        };
        let folder = crate::observe::folder_key(&e.seen.folder);
        // Asked once for a folder: it reads the disk.
        let known = out.iter().rfind(|r| r.folder == folder);
        let project = match known {
            Some(r) => r.project.clone(),
            None => project(&folder),
        };
        let is_tool = e.seen.seen == crate::observe::Seen::Tool;
        out.push(Row {
            id: from + out.len() as i64,
            at,
            harness: e.seen.harness.unwrap_or_default(),
            session: e.seen.session_id.unwrap_or_default(),
            folder,
            project,
            seen: e.seen.seen,
            tool: e.seen.tool,
            subject: e.seen.subject,
            text: if is_tool { String::new() } else { e.seen.text },
            said_by: e.seen.said_by,
        });
    }
    // A reader can give a call after what was said later.
    out.sort_by_key(|r| r.at);
    out
}

#[cfg(test)]
mod tests;
