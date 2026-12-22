//! What was seen and said that bears on a question, as a recall answers it.

use anyhow::Result;
use crag_core::index::seen::{self, Found};
use rusqlite::Connection;
use serde_json::{json, Value};

/// How many passages of what was said one recall returns beside the notes.
pub(crate) const PASSAGES: usize = 10;

/// The most passages one recall may ask for.
pub(crate) const PASSAGES_MAX: usize = 50;

/// What is asked of the past.
pub(crate) struct Ask<'a> {
    /// The question, with the reply it answers.
    pub(crate) asked: &'a str,
    /// The folder and the projects asked from: what was seen there ranks higher.
    pub(crate) folder: Option<&'a str>,
    pub(crate) here: &'a [String],
    /// The session that what is found is put in front of unasked: what was said in
    /// it is passed over, since its agent has that already.
    pub(crate) but: Option<&'a str>,
    /// How many things seen, and how many things said, are wanted.
    pub(crate) seen: usize,
    pub(crate) said: usize,
}

/// What of the past a recall answers with, each best first.
pub(crate) struct Past {
    /// `id`, `seen_at`, `folder`, `seen`, `tool`, `subject` and `snippet`; `also`,
    /// when else the very same was seen; `since`, when the file it was read from
    /// has changed. Passages of what was said are among them, as the message or
    /// the reply each begins with.
    pub(crate) seen: Vec<Value>,
    /// `id`, `session_id`, `folder`, `project`, `first_at`, `last_at`, `text` and
    /// `part`, the up to 200 characters of it that answer; `also`, when else the
    /// very same was said.
    pub(crate) said: Vec<Value>,
}

/// Find it. Reads. What cannot be searched is said in the log and left out: the
/// notes are still an answer.
pub(crate) fn find(conn: &Connection, ask: &Ask) -> Past {
    let past = seen::Ask {
        query: ask.asked,
        folder: ask.folder,
        here: ask.here,
        but: ask.but,
    };
    let or_none = |what: &str, found: Result<Vec<Found>>| {
        found.unwrap_or_else(|e| {
            eprintln!("crag: searching what was {what}: {e:#}");
            Vec::new()
        })
    };
    let seen = or_none("seen", seen::search(conn, &past, ask.seen));
    let said = or_none("said", seen::said(conn, &past, ask.said));
    Past {
        seen: seen.into_iter().map(row).collect(),
        said: said.into_iter().map(passage).collect(),
    }
}

/// One thing seen: the record the notes were made from, and everything no note
/// was made of.
fn row(f: Found) -> Value {
    let r = f.row;
    let mut out = json!({
        "id": r.id,
        "seen_at": r.seen_at,
        "folder": r.folder,
        "seen": r.seen,
        "tool": r.tool,
        "subject": r.subject,
        "snippet": f.part,
    });
    if !f.also.is_empty() {
        out["also"] = json!(f.also);
    }
    // A file read then may hold something else now: said from the disk and
    // git, so an old value is not taken as current.
    let path = r.tool.as_ref().and(r.subject.as_deref());
    if let Some(since) = path.and_then(|p| crag_core::files::seen_since(p, &r.seen_at)) {
        out["since"] = json!(since);
    }
    out
}

/// One passage of what was said: what no note kept is still found.
fn passage(f: Found) -> Value {
    let r = f.row;
    let mut out = json!({
        "id": r.id,
        "session_id": r.session_id,
        "folder": r.folder,
        "project": r.project,
        "first_at": r.seen_at,
        "last_at": f.until,
        "text": r.text,
        "part": f.part,
    });
    if !f.also.is_empty() {
        out["also"] = json!(f.also);
    }
    out
}
