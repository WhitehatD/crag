//! Notes — the stories, and asking what is known about something.
//!
//! A story is prose and is never treated as fact. What makes a note more than
//! prose is the checks attached to it, and those are authored beside it rather
//! than extracted from it: crag owns no model and never decides what a
//! paragraph meant.

pub mod markup;
pub mod sentences;

use crate::index::notes::{search, Ask, Found};
use crate::record::NewNote;
use crate::store::stamp::utcnow_iso;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

pub use crag_find::unasked::choose;

/// Inserts the row of a note, with every text it has, and the row that says where
/// it came from. Returns its number. [`crate::record::save`] is how a note is
/// saved: it also gives it its core and its place on its subject.
///
/// Only the columns the recall query reads. The table carries thirty more from three
/// earlier design generations; writing to one of those would be reviving it.
pub fn save_note(conn: &Connection, new: &NewNote) -> Result<i64> {
    if new.story.trim().is_empty() {
        bail!("a note with no story is not a note");
    }
    if let Some((_, leaked)) = markup::split(new.story) {
        let named: Vec<&str> = [
            leaked.project.as_ref().map(|_| "project"),
            leaked.note_type.as_ref().map(|_| "type"),
            leaked.tags.as_ref().map(|_| "tags"),
            leaked.supersedes.as_ref().map(|_| "supersedes"),
            leaked.checks.as_ref().map(|_| "checks"),
        ]
        .into_iter()
        .flatten()
        .collect();
        bail!(
            "the story ends in tool-call markup ({}): those are arguments of their own; \
             pass them as arguments and end the story at its last sentence",
            if named.is_empty() {
                "a closing tag".to_string()
            } else {
                named.join(", ")
            }
        );
    }
    conn.prepare_cached(
        "INSERT INTO insights (project, type, content, tags, headline, subject, status,
                               created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?7)",
    )?
    .execute(params![
        new.project,
        new.note_type,
        new.story,
        new.tags,
        new.headline,
        new.subject,
        utcnow_iso()
    ])?;
    let id = conn.last_insert_rowid();
    conn.prepare_cached(
        "INSERT INTO note_origin (note_id, harness, session_id) VALUES (?1, ?2, ?3)",
    )?
    .execute(params![id, new.harness, new.session])?;
    Ok(id)
}

/// One note as recall renders it.
#[derive(Debug, Clone, Default)]
pub struct Hit {
    pub id: i64,
    pub project: Option<String>,
    pub note_type: String,
    pub content: String,
    /// What the ranking gave it; 0 for a note that was not searched for.
    /// Comparable within one question only.
    pub score: f32,
    /// The older note of its subject that was found, in whose place it stands.
    pub stood_in_for: Option<i64>,
    /// For a session record ([`is_session_record`]): the newest session
    /// record of the same project, when that is another, newer note.
    pub superseded_by_newer: Option<i64>,
    /// When the note was written (`insights.created_at`), as stored.
    pub created_at: Option<String>,
}

/// Tools a note may name that no longer exist: calls and commands of engines
/// crag replaced, and crag's own calls and CLI commands that were removed or
/// folded into the five calls (`attach`/`explain`/`scan` into `save`,
/// `recall` and `propose`; `inbox`/`accept`/`refresh` deleted). A note whose
/// story tells the agent to use one is historical whatever its checks say —
/// [`retired_tool_named`] finds them. The one list; add a name here when a
/// tool is removed.
///
/// The first group is distinctive enough to match as a word anywhere. The
/// second are ordinary English words too, so they match only where they read
/// as a tool ([`retired_tool_named`]).
pub const RETIRED_TOOLS: &[&str] = &[
    "recall_principle",
    "save_insight",
    "promote_insight",
    "verify-insight-v2",
    "verify_insight",
    "brain-cli",
    "engine-cli",
    "session_diary",
    "project_context",
    "cost_report",
];

/// Retired tools whose names are also everyday words: matched only as
/// `crag <word>`, `mcp__crag__<word>`, `` `<word>` `` or `<word>(`.
pub const RETIRED_TOOL_WORDS: &[&str] =
    &["attach", "explain", "scan", "inbox", "accept", "refresh"];

/// The first retired tool ([`RETIRED_TOOLS`], [`RETIRED_TOOL_WORDS`]) `text`
/// names, or `None`. A name matches only as a whole word — `scanner` does
/// not name `scan` — where a word is a run of letters, digits, `_` and `-`.
pub fn retired_tool_named(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    // Every whole-word occurrence of `name`, as (start, end) byte offsets.
    let occurrences = |name: &str| -> Vec<(usize, usize)> {
        lower
            .match_indices(name)
            .map(|(at, _)| (at, at + name.len()))
            .filter(|&(at, end)| {
                !lower[..at].chars().next_back().is_some_and(word)
                    && !lower[end..].chars().next().is_some_and(word)
            })
            .collect()
    };
    if let Some(name) = RETIRED_TOOLS.iter().find(|n| !occurrences(n).is_empty()) {
        return Some(name);
    }
    RETIRED_TOOL_WORDS.iter().copied().find(|name| {
        let as_mcp_tool = format!("mcp__crag__{name}");
        !occurrences(&as_mcp_tool).is_empty()
            || occurrences(name).into_iter().any(|(at, end)| {
                let (before, after) = (&lower[..at], &lower[end..]);
                before.ends_with("crag ")
                    || (before.ends_with('`') && (after.starts_with('`') || after.starts_with('(')))
                    || after.starts_with('(')
            })
    })
}

/// Ask what is known about something: the best `limit` notes that stand, best
/// first ([`crate::index::notes`]). An older note of a subject is answered by
/// the newest, in its place.
pub fn recall(conn: &Connection, ask: &Ask, limit: usize) -> Result<Vec<Hit>> {
    let mut hits = Vec::new();
    for found in search(conn, ask, limit)? {
        if let Some(note) = by_id(conn, found.id)? {
            hits.push(Hit {
                score: found.score,
                stood_in_for: found.stood_in_for,
                ..note
            });
        }
    }
    older_handoffs(conn, &mut hits)?;
    Ok(hits)
}

/// A note that was found, as [`recall`] gives it.
pub fn hit_of(conn: &Connection, found: &Found) -> Result<Option<Hit>> {
    let Some(note) = by_id(conn, found.id)? else {
        return Ok(None);
    };
    let mut hit = [Hit {
        score: found.score,
        stood_in_for: found.stood_in_for,
        ..note
    }];
    older_handoffs(conn, &mut hit)?;
    let [hit] = hit;
    Ok(Some(hit))
}

/// Note `id` as a [`Hit`], when it is a live note.
pub fn by_id(conn: &Connection, id: i64) -> Result<Option<Hit>> {
    let mut stmt = conn.prepare_cached(
        "SELECT project, COALESCE(type, ''), content, created_at FROM insights
          WHERE id = ?1 AND origin = 'ledger' AND status = 'active' AND superseded_by IS NULL",
    )?;
    let hit = stmt.query_row([id], |r| {
        Ok(Hit {
            id,
            project: r.get(0)?,
            note_type: r.get(1)?,
            content: r.get(2)?,
            created_at: r.get(3)?,
            ..Default::default()
        })
    });
    Ok(hit.optional()?)
}

/// Mark each session record among `hits` that has a newer one of its project
/// ([`Hit::superseded_by_newer`]). Most hits are none, and cost nothing.
fn older_handoffs(conn: &Connection, hits: &mut [Hit]) -> Result<()> {
    let mut newest: HashMap<String, Option<(i64, String)>> = HashMap::new();
    for h in hits.iter_mut() {
        let (Some(project), Some(at)) = (&h.project, &h.created_at) else {
            continue;
        };
        if !is_session_record(&h.note_type, &h.content) {
            continue;
        }
        if !newest.contains_key(project) {
            let latest = latest_handoff(conn, std::slice::from_ref(project))?;
            newest.insert(project.clone(), latest.map(|(id, _, at, _)| (id, at)));
        }
        if let Some((current, saved)) = &newest[project] {
            if *current != h.id && saved > at {
                h.superseded_by_newer = Some(*current);
            }
        }
    }
    Ok(())
}

/// How many leading characters of a note [`is_session_record`] reads.
const HEADLINE_SCAN: usize = 120;

/// The note types a session leaves as a record of itself.
const SESSION_RECORD_TYPES: [&str; 3] = ["reference", "decision", "project-context"];

/// [`SESSION_RECORD_TYPES`] as an SQL list.
const SESSION_RECORD_TYPES_SQL: &str = "'reference', 'decision', 'project-context'";

/// The newest session record ([`is_session_record`]) of the first of
/// `projects` that has one, innermost first: `(id, project, created_at,
/// content)`. What a session's first prompt is handed as where the last
/// session left off.
pub fn latest_handoff(
    conn: &Connection,
    projects: &[String],
) -> Result<Option<(i64, String, String, String)>> {
    for project in projects {
        // Newest first off an index, so what is read ends at the first one.
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT id, type, created_at, content FROM insights
              WHERE project = ?1 AND status = 'active' AND superseded_by IS NULL
                AND origin = 'ledger' AND type IN ({SESSION_RECORD_TYPES_SQL})
                AND (substr(content, 1, {HEADLINE_SCAN}) LIKE '%session%'
                     OR substr(content, 1, {HEADLINE_SCAN}) LIKE '%handoff%')
              ORDER BY created_at DESC, id DESC"
        ))?;
        let rows = stmt.query_map([project], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, note_type, created_at, content) = row?;
            if is_session_record(&note_type, &content) {
                let content = crate::record::as_signed(conn, id, content)?;
                return Ok(Some((id, project.clone(), created_at, content)));
            }
        }
    }
    Ok(None)
}

/// Whether a note is a session's record of itself — a handoff: a
/// `reference`, `decision` or `project-context` note whose headline has the
/// word `session` or `handoff` in it, any case.
///
/// The headline is the first line up to the first ` — `, ` (`, `: ` or
/// `. `, and at most 80 characters: most notes are one long line, and a
/// lesson that mentions a session somewhere in it is not a record of one.
pub fn is_session_record(note_type: &str, content: &str) -> bool {
    SESSION_RECORD_TYPES.contains(&note_type)
        && headline(content)
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.eq_ignore_ascii_case("session") || w.eq_ignore_ascii_case("handoff"))
}

/// The first line of `content` up to its first ` — `, ` (`, `: ` or `. `,
/// at most 80 characters.
fn headline(content: &str) -> &str {
    let first = content.trim_start().lines().next().unwrap_or("");
    let cap = first.char_indices().nth(80).map_or(first.len(), |(i, _)| i);
    let end = [" \u{2014} ", " (", ": ", ". "]
        .iter()
        .filter_map(|sep| first.find(sep))
        .fold(cap, usize::min);
    &first[..end]
}

/// The distinct terms a query searches for ([`crag_find::words::terms`]): no
/// common words, unless there is nothing else.
pub fn query_terms(query: &str) -> Vec<String> {
    let terms = crag_find::words::terms(query);
    terms.into_iter().map(str::to_string).collect()
}

/// The projects a recall is asked from. Every project is searched whatever it
/// says; a note of one of these, or of none, ranks higher.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Scope {
    /// From no project in particular.
    #[default]
    All,
    /// From these projects. Never empty: see [`Scope::within`].
    Within(Vec<String>),
}

impl Scope {
    /// The scope one project name gives: that project, or everything when
    /// the name is absent or blank. An empty string is never a project a
    /// caller meant to scope to; it is what "no project" looks like once it
    /// has passed through a JSON body or a CLI flag.
    pub fn project(project: Option<&str>) -> Self {
        Self::within(project)
    }

    /// The scope a list of project names gives, blank names dropped,
    /// duplicates folded; everything when none is left.
    pub fn within<I, S>(projects: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut names: Vec<String> = projects
            .into_iter()
            .map(|p| p.as_ref().trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        names.sort();
        names.dedup();
        if names.is_empty() {
            Scope::All
        } else {
            Scope::Within(names)
        }
    }

    /// The projects named, none for [`Scope::All`].
    pub fn projects(&self) -> &[String] {
        match self {
            Scope::All => &[],
            Scope::Within(p) => p,
        }
    }

    /// The scope as a log writes it: `-` for everything, else the names
    /// comma-joined.
    pub fn label(&self) -> String {
        match self {
            Scope::All => "-".to_string(),
            Scope::Within(p) => p.join(","),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger(tag: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("crag-notes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join("engine.db")).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn an_older_handoff_is_marked_with_the_newer_one() {
        let conn = ledger("older-handoff");
        let put = |story: &str, at: &str| handoff(&conn, "crag", "reference", story, at);
        let old = put("SESSION HANDOFF one: the kettle", "2026-09-01T00:00:00Z");
        let new = put("SESSION HANDOFF two: the teapot", "2026-10-01T00:00:00Z");
        let ask = Ask {
            prompt: "kettle teapot handoff",
            ..Default::default()
        };
        let hits = recall(&conn, &ask, 5).unwrap();
        let by = |id| {
            hits.iter()
                .find(|h| h.id == id)
                .unwrap()
                .superseded_by_newer
        };
        assert_eq!((by(old), by(new)), (Some(new), None));
        // The newest is found off the index: nothing is sorted, so no other
        // note of the project is read.
        let plan: Vec<String> = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT content FROM insights
                  WHERE project = ?1 ORDER BY created_at DESC, id DESC",
            )
            .unwrap()
            .query_map(["crag"], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert!(plan[0].contains("idx_insights_project_saved"), "{plan:?}");
    }

    #[test]
    fn a_story_ending_in_tool_call_markup_is_refused_and_names_what_leaked() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let leaks = NewNote {
            story: "the daemon binds loopback.</story>\n<parameter name=\"project\">crag",
            note_type: "decision",
            ..Default::default()
        };
        let err = save_note(&conn, &leaks).unwrap_err().to_string();
        assert!(err.contains("project"), "{err}");
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM insights", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "nothing was saved");
    }

    #[test]
    fn a_retired_tool_is_named_as_a_word_and_an_everyday_word_only_as_a_tool() {
        let named = retired_tool_named;
        assert_eq!(
            named("then run verify-insight-v2 on it"),
            Some("verify-insight-v2")
        );
        assert_eq!(named("Call save_insight."), Some("save_insight"));
        assert_eq!(named("the brain-cli wrapper"), Some("brain-cli"));
        assert_eq!(named("`crag inbox` lists them"), Some("inbox"));
        assert_eq!(named("use mcp__crag__attach for that"), Some("attach"));
        assert_eq!(named("call `explain` with the id"), Some("explain"));
        assert_eq!(named("scan(project) lists sections"), Some("scan"));
        assert_eq!(named("crag Refresh asks remote checks"), Some("refresh"));
        // Everyday words, and longer words that contain a name, are not tools.
        assert_eq!(
            named("explain why the scan failed; we accept the risk"),
            None
        );
        assert_eq!(named("attach the logs and refresh the page"), None);
        assert_eq!(
            named("the scanner, a refreshed inbox_v2 and verify_insights"),
            None
        );
        assert_eq!(named("recall and save are the calls"), None);
    }

    #[test]
    fn the_latest_handoff_is_the_newest_session_record_of_the_innermost_project() {
        let conn = ledger("latest-handoff");
        let old = handoff(
            &conn,
            "crag",
            "reference",
            "SESSION HANDOFF one",
            "2026-09-01T00:00:00Z",
        );
        let new = handoff(
            &conn,
            "crag",
            "decision",
            "Session handoff two",
            "2026-10-01T00:00:00Z",
        );
        handoff(
            &conn,
            "crag",
            "pattern",
            "a lesson about a session later on",
            "2026-10-02T00:00:00Z",
        );
        handoff(
            &conn,
            "outer",
            "reference",
            "SESSION HANDOFF outer",
            "2026-10-03T00:00:00Z",
        );
        let got = latest_handoff(&conn, &["crag".into(), "outer".into()])
            .unwrap()
            .unwrap();
        assert_eq!(got.0, new, "not {old}");
        let outer = latest_handoff(&conn, &["none".into(), "outer".into()])
            .unwrap()
            .unwrap();
        assert_eq!(outer.1, "outer");
        assert!(latest_handoff(&conn, &["none".into()]).unwrap().is_none());
    }

    fn handoff(conn: &Connection, project: &str, note_type: &str, story: &str, at: &str) -> i64 {
        let note = NewNote {
            story,
            project: Some(project),
            note_type,
            ..Default::default()
        };
        let id = save_note(conn, &note).unwrap();
        conn.execute(
            "UPDATE insights SET created_at = ?1 WHERE id = ?2",
            params![at, id],
        )
        .unwrap();
        id
    }

    #[test]
    fn a_session_record_is_named_by_its_headline_and_its_type() {
        assert!(is_session_record(
            "reference",
            "SESSION HANDOFF 2026-10-01 \u{2014} START HERE."
        ));
        assert!(is_session_record(
            "decision",
            "SESSION-RESUME handoff, then a long tail"
        ));
        assert!(is_session_record("project-context", "Session 8: notes"));
        assert!(!is_session_record("gotcha", "SESSION HANDOFF 2026-10-01"));
        assert!(!is_session_record(
            "decision",
            "NORTH-STAR VERDICTS ADOPTED (2026-07-18 night session, research agent)"
        ));
        assert!(!is_session_record(
            "reference",
            "SESSIONS PAGE tokens are sessionized"
        ));
    }
}
