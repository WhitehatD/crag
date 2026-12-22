//! What was seen and said that bears on a question, as a recall answers it.

use anyhow::Result;
use crag_core::recall::embed::Semantic;
use crag_core::Hit;
use rusqlite::Connection;
use serde_json::{json, Value};

/// How many passages of what was said one recall returns beside the notes.
pub(crate) const PASSAGES: usize = 10;

/// The most passages one recall may ask for.
pub(crate) const PASSAGES_MAX: usize = 50;

/// The model that finds what was said near a question, while there is one, with
/// the question as it read it.
pub(crate) type Meaning<'a> = Option<(&'a Semantic, &'a [f32])>;

/// What is asked of the past.
pub(crate) struct Ask<'a> {
    /// The question, with the reply it answers.
    pub(crate) asked: &'a str,
    /// The folder and the projects asked from: what was seen there ranks higher.
    pub(crate) folder: Option<&'a str>,
    pub(crate) here: &'a [String],
    /// The notes the question found, best first.
    pub(crate) hits: &'a [Hit],
    /// How many things seen, and how many things said, are wanted.
    pub(crate) seen: usize,
    pub(crate) said: usize,
}

/// What of the past a recall answers with, each best first.
pub(crate) struct Past {
    /// `id`, `seen_at`, `folder`, `seen`, `tool`, `subject`, `snippet`, and
    /// `since` when the file it was read from has changed.
    pub(crate) seen: Vec<Value>,
    /// `id`, `session_id`, `folder`, `project`, `first_at`, `last_at`, `text`
    /// and `similarity`, which is null without a model.
    pub(crate) said: Vec<Value>,
}

/// Find it. Reads. What cannot be searched is said in the log and left out: the
/// notes are still an answer.
pub(crate) fn find(conn: &Connection, ask: &Ask, meaning: Meaning) -> Past {
    let or_none = |what: &str, found: Result<Vec<Value>>| {
        found.unwrap_or_else(|e| {
            eprintln!("crag: searching what was {what}: {e:#}");
            Vec::new()
        })
    };
    Past {
        seen: or_none("seen", seen(conn, ask)),
        said: or_none("said", said(conn, ask, meaning)),
    }
}

/// What was seen, from any folder, ranked nearest the caller first: the record
/// the notes were made from, and everything no note was made of.
fn seen(conn: &Connection, ask: &Ask) -> Result<Vec<Value>> {
    if ask.seen == 0 {
        return Ok(Vec::new());
    }
    let found = crag_core::observe::search(conn, ask.asked, ask.folder, ask.seen)?;
    let as_json = |f: crag_core::observe::Found| {
        let o = f.observation;
        let mut seen = json!({
            "id": o.id,
            "seen_at": o.seen_at,
            "folder": o.folder,
            "seen": o.seen,
            "tool": o.tool,
            "subject": o.subject,
            "snippet": f.snippet,
        });
        // A file read then may hold something else now: said from the disk and
        // git, so an old value is not taken as current.
        let path = o.tool.as_ref().and(o.subject.as_deref());
        if let Some(since) = path.and_then(|p| crag_core::files::seen_since(p, &o.seen_at)) {
            seen["since"] = json!(since);
        }
        seen
    };
    Ok(found.into_iter().map(as_json).collect())
}

/// What was said, by meaning and words, ranked like the notes: what no note kept
/// is still found.
fn said(conn: &Connection, ask: &Ask, meaning: Meaning) -> Result<Vec<Value>> {
    use crag_core::observe::passages;
    if ask.said == 0 {
        return Ok(Vec::new());
    }
    // The notes ranked first lead to the passages near them.
    let leading: Vec<Vec<f32>> = meaning
        .map(|(sem, _)| {
            let near = ask.hits.iter().filter_map(|h| sem.note_vector(h.id));
            near.take(passages::LEADING_NOTES).collect()
        })
        .unwrap_or_default();
    let found = passages::recall(conn, meaning, &leading, ask.asked, ask.here, ask.said)?;
    let as_json = |p: passages::Passage| {
        json!({
            "id": p.id,
            "session_id": p.session_id,
            "folder": p.folder,
            "project": p.project,
            "first_at": p.first_at,
            "last_at": p.last_at,
            "text": p.text,
            "similarity": p.similarity,
        })
    };
    Ok(found.into_iter().map(as_json).collect())
}
