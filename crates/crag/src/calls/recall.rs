//! `recall`: what is known about a question, one note whole, or one session's
//! record.

use super::{Caller, Ledger};
use anyhow::Result;
use crag_core::Deadline;
use serde::Deserialize;
use serde_json::Value;

/// What `recall` is given: one of `query`, `source_id` and `session`.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Recall {
    /// What to search for.
    #[serde(default)]
    pub(crate) query: Option<String>,
    /// The query with the agent's last reply after it, when it answers one
    /// ("yes, do it"): what the prompt hook sends beside the prompt.
    #[serde(default)]
    pub(crate) with_reply: Option<String>,
    /// What the session has been doing: the files its agent touched last and
    /// the searches it ran.
    #[serde(default)]
    pub(crate) record: Option<String>,
    /// Return the ranked notes as they are, without answering an older note
    /// of a subject by its newest: what plain search would return, for a
    /// comparison.
    #[serde(default)]
    pub(crate) as_ranked: bool,
    /// How many of the hits are shown whole, with their fragment and what is
    /// said under them; the rest carry their headline and subject only.
    /// Absent, every hit.
    #[serde(default)]
    pub(crate) full: Option<usize>,
    /// Notes only, without what was seen: the prompt hook delivers notes.
    #[serde(default)]
    pub(crate) notes_only: bool,
    /// How many passages of what was said come back beside the notes, at most
    /// [`super::past::PASSAGES_MAX`]. Absent, [`super::past::PASSAGES`], or none
    /// for a caller asking for notes only.
    #[serde(default)]
    pub(crate) said: Option<usize>,
    /// One note whole, instead of searching.
    #[serde(default)]
    pub(crate) source_id: Option<i64>,
    /// One session's record whole, instead of searching: what was said in it,
    /// by whom its harness recorded, and what it last did.
    #[serde(default)]
    pub(crate) session: Option<String>,
    /// One project to search in. Absent, the project of the repository the
    /// caller stands in; blank or unknown, every project.
    #[serde(default)]
    pub(crate) project: Option<String>,
    /// Several projects to search in at once, one ranking across them: what
    /// the prompt hook sends for the chain the agent stands in and the
    /// projects its conversation touched. Takes precedence over `project`.
    #[serde(default)]
    pub(crate) projects: Vec<String>,
    /// How many notes; when nothing is said, 5 and [`MORE`] in a line each.
    #[serde(default)]
    pub(crate) limit: Option<usize>,
    /// How many milliseconds the caller waits for the reply. The reply is
    /// sent within it: a check not read again in time is delivered with its
    /// last reading, dated. Absent, or more than [`RECALL_WAIT`], that.
    #[serde(default)]
    pub(crate) wait_ms: Option<u64>,
    /// The caller shows only some hits and says which through `/delivered`
    /// (the prompt hook), so this recall records none as shown.
    #[serde(default)]
    pub(crate) reports_shown: bool,
}

impl Recall {
    pub(crate) fn limit(&self) -> usize {
        self.limit.unwrap_or(5)
    }

    /// How many notes after those are given a line each: none to a caller that
    /// says how many it wants.
    pub(crate) fn more(&self) -> usize {
        self.limit.map_or(MORE, |_| 0)
    }
}

/// How many notes a search gives in a line each after the ones it gives in full.
/// On 109 real searches the note the agent then used is among the first five for
/// 59% and among the first eight for 66%, for some 30 tokens a line.
pub(crate) const MORE: usize = 3;

/// What a recall found.
#[allow(dead_code, reason = "step 5 reads it")]
pub(crate) struct Answer {
    /// What the route `/recall` answers: [`crag_core::text`] puts it in words
    /// for an agent, and [`crate::say::Hit`] and [`crate::say::Said`] read it.
    pub(crate) reply: Value,
    /// The notes it puts in front of the agent, for [`super::moments::shown`].
    /// Empty when the caller shows only some of them (`reports_shown`).
    pub(crate) shown: Vec<i64>,
}

/// Answer `ask`. Reads. What git did to the files a note declares is asked until
/// `until`; a note whose turn did not come is given without it.
#[allow(dead_code, reason = "step 5 calls it")]
pub(crate) fn recall(_on: Ledger, _by: &Caller, _ask: &Recall, _until: Deadline) -> Result<Answer> {
    Err(crag_core::not_built(4, "recall without a daemon"))
}

/// The longest a recall takes to reply, embedding, ranking and re-reading
/// together; a caller may ask for less.
pub(crate) const RECALL_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Why a note is historical, whatever its checks say: it names a tool that
/// no longer exists, or a newer handoff of its project replaced it.
pub(crate) fn historical_of(h: &crag_core::Hit) -> Option<&'static str> {
    if h.superseded_by_newer.is_some() {
        return Some("a newer handoff is current");
    }
    crag_core::recall::retired_tool_named(&h.content).map(|_| "names tools that no longer exist")
}

/// How much of an earlier note a later one carries: the window of it the
/// query is most in, never the whole note, which `recall(source_id=N)`
/// returns.
pub(crate) const EARLIER_CHARS: usize = 240;

/// The most notes a recall hit names under it in each direction. A relation
/// that says something about a fact (`replaces`, `builds on`) is named before
/// one that only says the subject is shared (`see`), so a hit's own words are
/// not buried under its neighbours.
pub(crate) const RELATIONS_PER_HIT: usize = 2;

/// One recall hit without its words: what it is called, when it was saved, and
/// its place on its subject. [`detail_hit`] adds what it says.
pub(crate) fn hit_json(h: &crag_core::Hit, conn: &rusqlite::Connection) -> serde_json::Value {
    let slot = crag_core::subject::slot(conn, h.id, 3).ok().flatten();
    let mut hit = serde_json::json!({
        "subject": slot.as_ref().map(|s| s.subject.clone()),
        "current_on_subject": slot.as_ref().and_then(|s| s.current.clone()),
        "earlier_on_subject": slot.as_ref().map(|s| s.earlier.clone()).unwrap_or_default(),
        "unresolved_on_subject": slot.as_ref().map(|s| s.unresolved.clone()).unwrap_or_default(),
        "headline": headline(conn, h.id),
        "id": h.id,
        "project": h.project,
        "type": h.note_type,
        "saved": h.created_at.as_deref().map(crag_core::clock::date),
        "story": "",
        "chars": h.content.chars().count(),
        "whole": format!("recall(source_id={})", h.id),
        "relevance": { "score": h.score },
    });
    if let Some(old) = h.stood_in_for {
        hit["stood_in_for"] = serde_json::json!(old);
    }
    if let Some(why) = historical_of(h) {
        hit["historical"] = serde_json::json!(why);
    }
    if let Some(current) = h.superseded_by_newer {
        hit["superseded_by_newer"] = serde_json::json!(current);
    }
    hit
}

/// A note given one line: its number, its day and its headline, or, when it has
/// none, the part of it the query is about.
pub(crate) fn line_json(
    h: &crag_core::Hit,
    conn: &rusqlite::Connection,
    query: &str,
) -> serde_json::Value {
    let mut hit = serde_json::json!({
        "id": h.id,
        "project": h.project,
        "saved": h.created_at.as_deref().map(crag_core::clock::date),
        "headline": headline(conn, h.id),
        "superseded_by_newer": h.superseded_by_newer,
    });
    if hit["headline"].is_null() {
        let line = crag_core::text::LINE_CHARS;
        let story = crag_core::recall::sentences::answering(&h.content, query, line);
        hit["story"] = serde_json::json!(story);
    }
    hit
}

/// The line the saving agent wrote for note `id`, when it wrote one.
fn headline(conn: &rusqlite::Connection, id: i64) -> Option<String> {
    let read = conn.query_row("SELECT headline FROM insights WHERE id = ?1", [id], |r| {
        r.get(0)
    });
    read.ok().flatten()
}

/// Fill in what a hit shows in full: its fragment, what was declared about
/// it since, what it named, and what git did to its declared files. Only for
/// the hits a reply shows whole; the rest go by headline and subject.
pub(crate) fn detail_hit(hit: &mut serde_json::Value, conn: &rusqlite::Connection, query: &str) {
    let Some(id) = hit["id"].as_i64() else {
        return;
    };
    if let Ok(content) = conn.query_row("SELECT content FROM insights WHERE id = ?1", [id], |r| {
        r.get::<_, String>(0)
    }) {
        let story = crag_core::recall::sentences::answering(&content, query, STORY_CHARS);
        hit["story"] = serde_json::json!(story);
    }
    // What was saved after this note about the same things: said with the
    // note, never as a verdict on it.
    if let Ok(later) = crag_core::later::later(conn, id, RELATIONS_PER_HIT) {
        if !later.is_empty() {
            hit["later"] = serde_json::json!(later);
        }
    }
    // What this note named in its refs line, in those notes' own words: a
    // replaced note is not searched, so its old value travels here.
    if let Ok(earlier) =
        crag_core::later::earlier(conn, id, RELATIONS_PER_HIT, EARLIER_CHARS, Some(query))
    {
        if !earlier.is_empty() {
            hit["earlier"] = serde_json::json!(earlier);
        }
    }
    let since: Vec<String> = crag_core::files::of_note(conn, id)
        .unwrap_or_default()
        .iter()
        .filter_map(crag_core::files::since)
        .collect();
    if !since.is_empty() {
        hit["files_since"] = serde_json::json!(since);
    }
}

/// How much of a note's story a recall hit carries: the fragment around
/// the query's words.
pub(crate) const STORY_CHARS: usize = 320;
