//! Notes — the stories, and asking what is known about something.
//!
//! A story is prose and is never treated as fact. What makes a note more than
//! prose is the checks attached to it, and those are authored beside it rather
//! than extracted from it: crag owns no model and never decides what a
//! paragraph meant.

pub mod embed;
pub mod markup;

use crate::identity::author::{derive_reads, file_substrate_fp, proposition_fp};
use crate::spec::{Kind, Spec};
use crate::store::record::utcnow_iso;
use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use std::path::PathBuf;

/// A relative path is relative to a project, and a check has to say which —
/// nothing downstream can guess it later. When the author did not say, the
/// note's own project fills it in, so the fingerprint decomposes to an
/// anchor instead of falling back to a fused path, and every later read
/// resolves a root instead of answering "relative path and no project root
/// on this device" forever.
///
/// A device-absolute path is left alone: it is exactly right on the machine
/// that has it and meaningless elsewhere, so stamping a project onto it would
/// assert a scope the path never claimed.
///
/// Called from exactly two places that must never compute identity from
/// different specs for the same check: [`attach`] before storing, and the
/// daemon's `/propose` handler before reconciling a fresh proposal against
/// what is already stored. Anything computing a check's content id has to
/// see the SAME spec attach() would persist, or a check proposed twice with
/// an unqualified path silently fails to match itself the second time.
pub fn stamp_project(kind: Kind, mut spec: Spec, note_project: Option<&str>) -> Spec {
    // A history check with no repo, or a relative one, reads the note's
    // project's repository, so it needs the project as much as a file does.
    let relative = |key: &str| {
        spec.str(key)
            .is_none_or(|p| !crate::identity::author::is_device_path(p))
    };
    let applies = spec.project().is_none()
        && match kind {
            Kind::GitHistory => relative("repo"),
            _ => kind.reads_a_path() && spec.str("path").is_some() && relative("path"),
        };
    if !applies {
        return spec;
    }
    if let (Some(project), Some(obj)) = (note_project, spec.0.as_object_mut()) {
        if !project.trim().is_empty() {
            obj.insert(
                "project".into(),
                serde_json::Value::String(project.to_string()),
            );
        }
    }
    spec
}

/// A check as the agent authored it.
pub struct CheckDraft {
    pub claim: String,
    pub kind: Kind,
    pub spec: Spec,
    pub label: Option<String>,
    /// What a `judged` check's answer depends on: required for it, ignored
    /// for every kind crag reads, whose surface its spec names.
    pub reads: Vec<String>,
}

pub struct Saved {
    pub source_id: i64,
    pub accepted: Vec<i64>,
    /// A rejected check is a rejected check, nothing more — it never costs the
    /// note. A memory that refuses to save because one of its questions was
    /// malformed is a memory that teaches you not to save.
    pub rejected: Vec<(String, String)>,
}

/// Only the columns the recall query reads. The table carries thirty more from three
/// earlier design generations; writing to one of those would be reviving it.
pub fn save_note(
    conn: &Connection,
    story: &str,
    project: Option<&str>,
    note_type: &str,
    tags: Option<&str>,
    supersedes: Option<i64>,
) -> Result<i64> {
    if story.trim().is_empty() {
        bail!("a note with no story is not a note");
    }
    if let Some((_, leaked)) = markup::split(story) {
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
    if let Some(old) = supersedes {
        crate::source::supersedable(conn, old)?;
    }
    let now = utcnow_iso();
    conn.execute(
        "INSERT INTO insights (project, type, content, tags, status, created_at, updated_at,
                               supersedes)
         VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?5, ?6)",
        params![project, note_type, story, tags, now, supersedes],
    )?;
    let id = conn.last_insert_rowid();

    if let Some(old) = supersedes {
        crate::source::supersede(conn, id, old)?;
    }
    Ok(id)
}

/// Attach one check to a source that already exists.
///
/// `attach` exists because decomposition is not an event. A note is written
/// once with whatever checks were obvious then; the rest of what it asserts
/// becomes checkable later, when someone is standing in front of the thing it
/// talks about. Notes accumulate checks where reality keeps touching them,
/// which is why there is no backfill project in this design. An instruction
/// file's checks arrive here too, one per admitted proposal.
pub fn attach(
    conn: &Connection,
    source_id: i64,
    draft: &CheckDraft,
    resolve_root: &dyn Fn(&str) -> Option<PathBuf>,
    replaces: Option<i64>,
) -> Result<i64> {
    if draft.claim.trim().is_empty() {
        bail!("a check with no question asks nothing");
    }
    // The one door every authoring path (save, propose) goes through, so a
    // malformed check is refused here with the field it lacks instead of
    // answering `not_here` forever.
    crate::spec::validate(draft.kind, &draft.spec).map_err(anyhow::Error::msg)?;
    crate::spec::validate_reads(draft.kind, &draft.reads).map_err(anyhow::Error::msg)?;

    // `save` with `source_id` adds checks to a note that
    // ALREADY EXISTS. The schema
    // carries no foreign keys, so nothing downstream would ever notice an
    // orphan — it would sit in the ledger answering a question attached to
    // nothing, delivered by no note, forever.
    let Some(source) = crate::source::head(conn, source_id)? else {
        bail!("source {source_id} does not exist: nothing to attach a check to");
    };

    if let Some(old) = replaces {
        let replaceable: i64 = conn.query_row(
            "SELECT COUNT(*) FROM checks WHERE id = ?1 AND retired_at IS NULL",
            params![old],
            |r| r.get(0),
        )?;
        if replaceable == 0 {
            bail!("check {old} not found (or already retired): nothing to replace");
        }
    }

    let spec = stamp_project(draft.kind, draft.spec.clone(), source.project.as_deref());

    // The same question attached twice to one note is one check. Identity is
    // content, so a second attach of an identical claim, kind,
    // spec and polarity returns the live check that already asks it — and
    // keeps its history — instead of starting a parallel one. A replacement
    // is always a new check: it retires the one it names.
    if replaces.is_none() {
        let id =
            crate::instruction::propose::check_id(&draft.claim, draft.kind, &spec, spec.expect());
        let mut stmt = conn.prepare(
            "SELECT id, asks, kind, spec_json FROM checks
              WHERE insight_id = ?1 AND retired_at IS NULL AND kind = ?2",
        )?;
        let existing = stmt
            .query_map(params![source_id, draft.kind.as_str()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .filter_map(std::result::Result::ok)
            .find(|(_, asks, spec_json)| {
                crate::spec::Spec::parse(spec_json).is_ok_and(|s| {
                    crate::instruction::propose::check_id(asks, draft.kind, &s, s.expect()) == id
                })
            });
        if let Some((existing_id, _, _)) = existing {
            return Ok(existing_id);
        }
    }

    // What the check depends on. For a kind crag reads it is derived from the
    // spec — here for the fingerprint, and by `Check::reads` whenever it is
    // needed — so nothing is stored for it. A `judged` check has nothing to
    // derive it FROM: the gate that decides when it is asked again has
    // nothing else to compare, so the agent declares it, and that list is the
    // only one stored. A missing one costs the check, never the note.
    let (reads, stored_reads) = if draft.kind.is_readable() {
        let Some(derived) = derive_reads(draft.kind, &spec) else {
            bail!(
                "'{}' spec names nothing to read: crag derives what this kind reads \
                 from its spec",
                draft.kind.as_str()
            );
        };
        (derived, Vec::new())
    } else {
        let declared: Vec<String> = draft
            .reads
            .iter()
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
            .collect();
        if declared.is_empty() {
            bail!(
                "'{}' checks must declare 'reads' explicitly: crag cannot read this kind \
                 itself, so there is nothing to derive a read surface from",
                draft.kind.as_str()
            );
        }
        (declared.clone(), declared)
    };

    let substrate_fp = match draft.kind {
        Kind::Path | Kind::FileContains | Kind::ConfigKey => {
            let fp = file_substrate_fp(spec.str("path").unwrap_or_default(), &spec, resolve_root);
            // A glob search reads every file under its directory, so the
            // surface is the directory, written with a trailing `/`: a
            // change anywhere beneath it wakes the check.
            if draft.kind == Kind::FileContains && spec.glob().is_some() {
                format!("{}/", fp.trim_end_matches('/'))
            } else {
                fp
            }
        }
        Kind::Port => format!(
            "port:{}:{}",
            spec.str("host").unwrap_or_default(),
            spec.0.get("port").and_then(|p| p.as_u64()).unwrap_or(0)
        ),
        Kind::Http => format!("http:{}", spec.str("url").unwrap_or_default()),
        Kind::GitHistory => format!("git:{}", reads[0]),
        Kind::Session => crate::read::tool_log::SURFACE.to_string(),
        Kind::Judged => format!("declared:{}", reads.join("|")),
    };

    let label = draft
        .label
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| draft.claim.chars().take(120).collect());

    let now = utcnow_iso();
    conn.execute(
        "INSERT INTO checks (insight_id, label, asks, proposition_fp, kind, spec_json,
                             reads_json, substrate_fp, authored_by, trust,
                             replaces_check_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'agent', ?9, ?10, ?11, ?11)",
        params![
            source_id,
            label,
            draft.claim,
            proposition_fp(&draft.claim),
            draft.kind.as_str(),
            serde_json::to_string(&spec.0)?,
            serde_json::to_string(&stored_reads)?,
            substrate_fp,
            crate::store::record::trust_at_birth(draft.kind, &spec),
            replaces,
            now,
        ],
    )?;
    let new_id = conn.last_insert_rowid();

    // `replaces` is retire plus attach plus a lineage link, done as one call
    // because the common case is a question changing shape, not disappearing.
    // Every lane of the replacement starts with no reading, because a new question
    // has no history behind it — and crag never asserts two questions are one.
    if let Some(old) = replaces {
        crate::store::record::retire_check(conn, old)?;
    }

    // A note's check is placed on the sentence of its story that names what
    // it reads, here, so no path into the ledger can leave one unplaced. One
    // no sentence names stays unplaced and is never anchored. An instruction
    // file's checks are placed by `propose`, on the line they were proposed
    // for.
    if source.origin == crate::source::Origin::Ledger
        && !matches!(draft.kind, Kind::Session | Kind::Judged)
    {
        if let Some(site) =
            crate::instruction::site::naming_statement(&source.text, draft.kind, &spec)
        {
            crate::instruction::site::place(conn, new_id, &site)?;
            crate::instruction::site::cover(conn, &site.0, site.1)?;
        }
    }
    Ok(new_id)
}

/// One note as recall renders it.
pub struct Hit {
    pub id: i64,
    pub project: Option<String>,
    pub note_type: String,
    pub content: String,
    pub tags: Option<String>,
    /// Coverage: `matched / terms`, in `0..=1`. An absolute measure of how
    /// much of the query this note answers, comparable across calls — never
    /// relative to the other hits in the same result set.
    pub score: f64,
    /// Distinct query terms present in the note's content or tags.
    pub matched: usize,
    /// Distinct query terms searched for, after stopword filtering.
    pub terms: usize,
    /// Cosine similarity between the query and the note's stored embedding,
    /// when recall ranked by meaning and the note has one; `None` otherwise.
    pub similarity: Option<f32>,
    /// The reciprocal-rank-fusion score when recall fused full-text and
    /// meaning rankings; `None` for a full-text-only recall. Never demoted:
    /// [`Hit::demotion`] applies to the sort, not to this number.
    pub fused: Option<f64>,
    /// Whether at least half of the note's counted checks no longer hold, by
    /// their stored readings ([`crate::verdict::dated`]). A dated note is
    /// ranked at half its score.
    pub dated: bool,
    /// For a session record ([`is_session_record`]): the newest session
    /// record of the same project, when that is another, newer note. Such a
    /// note is ranked at half its score again.
    pub superseded_by_newer: Option<i64>,
    /// When the note was written (`insights.created_at`), as stored.
    pub created_at: Option<String>,
}

impl Hit {
    /// What this hit's score is multiplied by when hits are ordered
    /// ([`demotion`]).
    pub fn demotion(&self) -> f64 {
        demotion(self.dated, self.superseded_by_newer)
    }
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

/// The factor a note's score is ranked at: × 0.5 when it is dated, × 0.5
/// again when a newer session record of its project exists. Recall orders by
/// it, and so does the prompt hook when it merges hits from several projects.
pub fn demotion(dated: bool, superseded_by_newer: Option<i64>) -> f64 {
    let mut factor = 1.0;
    if dated {
        factor *= 0.5;
    }
    if superseded_by_newer.is_some() {
        factor *= 0.5;
    }
    factor
}

/// The widest candidate pool drawn from the index before re-ranking by
/// coverage. Bounds the cost of a large `limit` on a large ledger.
const RECALL_POOL_CAP: usize = 200;

/// The most candidates [`standing`] weighs. Demotion only lowers a score, so
/// a note below this many by its undemoted score is never the one it lifts.
pub(crate) const STANDING_CAP: usize = 100;

/// Ask what is known about something, by words alone.
///
/// Full-text only: this is the ranking a process with no embedding model
/// loaded uses (the prompt hook's fallback when the daemon is down), and the
/// full-text half of [`crate::recall::embed::recall`].
///
/// Results are ordered by coverage (see [`Hit::score`]) times
/// [`Hit::demotion`], then by bm25 rank. A pool several times `limit` is
/// drawn from the index first, so the hits returned are the best by coverage
/// rather than the first page by bm25; at most [`STANDING_CAP`] of it are
/// weighed for demotion. Every hit is returned, however low its coverage:
/// deciding what is too weak to show belongs to the caller.
pub fn recall(conn: &Connection, query: &str, scope: &Scope, limit: usize) -> Result<Vec<Hit>> {
    let pool = limit.saturating_mul(4).min(RECALL_POOL_CAP).max(limit);
    let mut hits = ranked(conn, query, scope, pool, pool.min(STANDING_CAP).max(limit))?;
    standing(conn, &mut hits)?;
    // Stable: equal demoted scores keep their bm25 order.
    hits.sort_by(|a, b| (b.score * b.demotion()).total_cmp(&(a.score * a.demotion())));
    hits.truncate(limit);
    Ok(hits)
}

/// Mark each hit [`Hit::dated`] and [`Hit::superseded_by_newer`], in two
/// statements whatever the number of hits (at most [`STANDING_CAP`] are
/// weighed; the rest are left unmarked).
///
/// Dated is [`crate::fact::Summary::mostly_changed`] over the [`crate::fact::Fact`]
/// of each of a note's live checks, each from the latest reading of its
/// first lane — the lane a delivery shows on a device that has none of its
/// own. Recall takes no device, and a check has one lane per device that
/// read it.
pub(crate) fn standing(conn: &Connection, hits: &mut [Hit]) -> Result<()> {
    let weighed_len = hits.len().min(STANDING_CAP);
    let hits = &mut hits[..weighed_len];
    if hits.is_empty() {
        return Ok(());
    }
    use crate::fact::{Fact, Summary};
    use crate::verdict::verdict;
    use rusqlite::types::Value;
    use std::collections::HashMap;

    let ids: Vec<Value> = hits.iter().map(|h| Value::Integer(h.id)).collect();
    let marks = vec!["?"; ids.len()].join(",");
    let sql = format!(
        "SELECT c.insight_id, c.kind, c.spec_json, r.outcome, r.reply, r.holds, r.state,
                c.trust, COALESCE((SELECT s.statement_text FROM check_sites s
                                    WHERE s.check_id = c.id ORDER BY s.rowid LIMIT 1), c.asks)
           FROM checks c
           LEFT JOIN check_lanes l
             ON l.id = (SELECT MIN(id) FROM check_lanes WHERE check_id = c.id)
           LEFT JOIN check_results r
             ON r.check_lane_id = l.id
            AND r.seq = (SELECT MAX(seq) FROM check_results WHERE check_lane_id = l.id)
          WHERE c.insight_id IN ({marks})
            AND c.retired_at IS NULL"
    );
    let mut facts: HashMap<i64, Vec<Fact>> = HashMap::new();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.clone()), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<bool>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, String>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    for row in rows {
        let (source, kind, spec, outcome, reply, holds, state, trust, asks) = row?;
        let (Some(kind), Ok(spec)) = (Kind::parse(&kind), Spec::parse(&spec)) else {
            continue;
        };
        let reading = outcome
            .as_deref()
            .and_then(crate::reply::Outcome::parse)
            .map(|outcome| crate::reply::PreviousResult {
                outcome,
                reply,
                holds,
            });
        let drift = state.as_deref().and_then(crate::reply::State::parse);
        facts.entry(source).or_default().push(Fact::of(
            !kind.is_readable(),
            crate::anchor::is_named(kind, &spec, &[&asks]),
            trust == crate::store::record::TRUSTED,
            verdict(kind, &spec, reading.as_ref(), drift),
            false,
        ));
    }
    for h in hits.iter_mut() {
        h.dated = facts
            .remove(&h.id)
            .is_some_and(|f| Summary::of(f).mostly_changed());
    }

    // The session records of every project the hits belong to, newest first.
    let projects: Vec<Value> = {
        let mut p: Vec<&str> = hits.iter().filter_map(|h| h.project.as_deref()).collect();
        p.sort_unstable();
        p.dedup();
        p.into_iter().map(|p| Value::Text(p.to_string())).collect()
    };
    if projects.is_empty() {
        return Ok(());
    }
    let marks = vec!["?"; projects.len()].join(",");
    let sql = format!(
        "SELECT id, project, type, created_at, substr(content, 1, {HEADLINE_SCAN})
           FROM insights
          WHERE project IN ({marks})
            AND status = 'active'
            AND superseded_by IS NULL
            AND origin = 'ledger'
            AND type IN ({SESSION_RECORD_TYPES_SQL})
            AND (substr(content, 1, {HEADLINE_SCAN}) LIKE '%session%'
                 OR substr(content, 1, {HEADLINE_SCAN}) LIKE '%handoff%')
          ORDER BY created_at DESC, id DESC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(projects), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut newest: HashMap<String, (i64, String)> = HashMap::new();
    let mut born: HashMap<i64, String> = HashMap::new();
    for row in rows {
        let (id, project, note_type, created_at, head) = row?;
        if !is_session_record(&note_type, &head) {
            continue;
        }
        newest
            .entry(project)
            .or_insert_with(|| (id, created_at.clone()));
        born.insert(id, created_at);
    }
    for h in hits.iter_mut() {
        let (Some(project), Some(created_at)) = (h.project.as_deref(), born.get(&h.id)) else {
            continue;
        };
        if let Some((current, at)) = newest.get(project) {
            if *current != h.id && at > created_at {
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
        let mut stmt = conn.prepare(&format!(
            "SELECT id, type, created_at, content FROM insights
              WHERE project = ?1 AND status = 'active' AND superseded_by IS NULL
                AND origin = 'ledger' AND type IN ({SESSION_RECORD_TYPES_SQL})
                AND (substr(content, 1, {HEADLINE_SCAN}) LIKE '%session%'
                     OR substr(content, 1, {HEADLINE_SCAN}) LIKE '%handoff%')
              ORDER BY created_at DESC, id DESC LIMIT 20"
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

/// The full-text ranking: `pool` candidates drawn from the index by bm25,
/// ordered by coverage then bm25, cut to `limit`.
pub(crate) fn ranked(
    conn: &Connection,
    query: &str,
    scope: &Scope,
    pool: usize,
    limit: usize,
) -> Result<Vec<Hit>> {
    let terms = query_terms(query);
    if terms.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let matchable = fts_query(query);
    let needles: Vec<Vec<String>> = terms.iter().map(|t| tokens(t)).collect();
    let (in_scope, scope_args) = scope.clause("i.project", 2);
    let sql = format!(
        "SELECT i.id, i.project, i.type, i.content, i.tags, fts.rank, i.created_at
           FROM insights_fts fts
           JOIN insights i ON i.id = fts.rowid
          WHERE insights_fts MATCH ?1
            AND i.status = 'active'
            AND i.superseded_by IS NULL
            AND {in_scope}
          ORDER BY fts.rank
          LIMIT ?{}",
        2 + scope_args.len()
    );
    let mut args: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Text(matchable)];
    args.extend(scope_args);
    args.push(rusqlite::types::Value::Integer(pool as i64));

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, f64>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })?;

    let raw: Vec<_> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let total = terms.len();
    let mut scored: Vec<(Hit, f64)> = raw
        .into_iter()
        .map(
            |(id, project, note_type, content, tags, rank, created_at)| {
                let matched = coverage(&needles, &content, tags.as_deref());
                let hit = Hit {
                    id,
                    project,
                    note_type,
                    content,
                    tags,
                    score: matched as f64 / total as f64,
                    matched,
                    terms: total,
                    similarity: None,
                    fused: None,
                    dated: false,
                    superseded_by_newer: None,
                    created_at,
                };
                (hit, rank)
            },
        )
        .collect();
    // bm25 is NEGATIVE, more-negative is better: ascending breaks ties.
    scored.sort_by(|(a, ra), (b, rb)| b.score.total_cmp(&a.score).then(ra.total_cmp(rb)));
    scored.truncate(limit);
    Ok(scored.into_iter().map(|(hit, _)| hit).collect())
}

/// Words that carry no signal about what a query is looking for. Compared
/// lowercase against whole query terms.
///
/// Articles, conjunctions and prepositions; pronouns and determiners;
/// auxiliaries, including the stems an apostrophe splits a contraction into
/// (`don't` is typed as `don` and `t`); question words; conversational filler.
/// A word that also names a tool or language (`go`, `make`) is not here.
#[rustfmt::skip]
const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "if", "then", "than", "so", "of", "to", "in", "on",
    "at", "by", "for", "with", "from", "as", "into", "onto", "about", "up", "out", "off", "over",
    "not", "no",
    "i", "me", "my", "mine", "we", "us", "our", "ours", "you", "your", "yours", "he", "him",
    "his", "she", "her", "hers", "it", "its", "they", "them", "their", "theirs", "this", "that",
    "these", "those", "there", "here", "some", "any", "all", "each", "every",
    "is", "am", "are", "was", "were", "be", "been", "being", "do", "does", "did", "done", "have",
    "has", "had", "will", "would", "shall", "should", "can", "could", "may", "might", "must",
    "don", "doesn", "didn", "isn", "aren", "wasn", "weren", "won", "wouldn", "couldn", "shouldn",
    "ll", "ve", "re",
    "what", "which", "who", "whom", "whose", "when", "where", "why", "how",
    "lets", "let", "want", "wanna", "just", "like", "please", "ok", "okay", "yes", "yeah", "also",
    "now", "get", "got", "see", "look", "need", "think", "know", "really", "very", "too", "sure",
    "thanks", "thank", "hey", "hi", "hello",
];

/// The distinct terms a query searches for.
///
/// Words are split the way the query is typed — a hyphen or underscore keeps
/// `read-surface` or `gate_v2` one term — and a term with no letter or digit
/// in it is dropped, as is any single-byte term. Stopwords are dropped unless
/// that would leave nothing, in which case the unfiltered terms stand so a
/// query made only of stopwords still searches. Distinct by lowercase form,
/// first spelling kept.
pub fn query_terms(query: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for t in query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|t| t.len() > 1 && t.chars().any(char::is_alphanumeric))
    {
        if !all
            .iter()
            .any(|seen| seen.to_lowercase() == t.to_lowercase())
        {
            all.push(t.to_string());
        }
    }
    let kept: Vec<String> = all
        .iter()
        .filter(|t| !STOPWORDS.contains(&t.to_lowercase().as_str()))
        .cloned()
        .collect();
    if kept.is_empty() {
        all
    } else {
        kept
    }
}

/// Turn a natural-language query into something FTS5 will accept.
///
/// A raw query goes straight into MATCH, where a stray quote, colon or `NEAR`
/// is a syntax error that takes the whole recall down rather than returning
/// fewer results. Each term is quoted as a literal and joined with OR, so the
/// worst case is a broad match instead of an exception.
fn fts_query(query: &str) -> String {
    query_terms(query)
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Text as FTS5's default `unicode61` tokenizer sees it: maximal runs of
/// letters and digits, case-folded. Everything else — including `-` and `_` —
/// separates tokens.
fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// One note as a [`Hit`] for `query`, scored by how many of the query's
/// terms it carries — whether or not the full-text index found it.
pub(crate) fn hit_of(
    query: &str,
    id: i64,
    project: Option<String>,
    note_type: String,
    content: String,
    tags: Option<String>,
    created_at: Option<String>,
) -> Hit {
    let terms = query_terms(query);
    let needles: Vec<Vec<String>> = terms.iter().map(|t| tokens(t)).collect();
    let matched = coverage(&needles, &content, tags.as_deref());
    Hit {
        id,
        project,
        note_type,
        content,
        tags,
        score: if terms.is_empty() {
            0.0
        } else {
            matched as f64 / terms.len() as f64
        },
        matched,
        terms: terms.len(),
        similarity: None,
        fused: None,
        dated: false,
        superseded_by_newer: None,
        created_at,
    }
}

/// Which notes a recall may return.
///
/// A recall is scoped to the projects the caller stands in, all of them at
/// once: one call, one ranking across them, rather than one call per
/// project. A note of no project is always in scope.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Scope {
    /// Every active note.
    #[default]
    All,
    /// Notes of these projects, and notes of no project. Never empty: see
    /// [`Scope::within`].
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

    /// An SQL condition on the project column `col`, its parameters numbered
    /// from `first`, and those parameters in order.
    pub(crate) fn clause(&self, col: &str, first: usize) -> (String, Vec<rusqlite::types::Value>) {
        match self {
            Scope::All => ("1 = 1".to_string(), Vec::new()),
            Scope::Within(projects) => {
                let marks = (first..first + projects.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let args = projects
                    .iter()
                    .map(|p| rusqlite::types::Value::Text(p.clone()))
                    .collect();
                (format!("({col} IS NULL OR {col} IN ({marks}))"), args)
            }
        }
    }
}

/// How many of the query's terms appear in a note's content or tags. A term
/// of several tokens (`read-surface`) is present only where its tokens occur
/// consecutively within one field, as an FTS5 phrase is.
fn coverage(needles: &[Vec<String>], content: &str, tags: Option<&str>) -> usize {
    let fields = [tokens(content), tokens(tags.unwrap_or(""))];
    needles
        .iter()
        .filter(|needle| {
            !needle.is_empty()
                && fields
                    .iter()
                    .any(|hay| hay.windows(needle.len()).any(|w| w == needle.as_slice()))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_query_becomes_quoted_literals_never_fts_syntax() {
        assert_eq!(fts_query("daemon port"), "\"daemon\" OR \"port\"");
        // Operators, quotes and colons are the things that turn a recall into
        // a syntax error. They must arrive as text.
        // The operator arrives as a literal; its single-character arguments
        // drop out under the same rule as any other one-letter token.
        assert_eq!(fts_query("NEAR(a b)"), "\"NEAR\"");
        // Boolean operators are also stopwords; alone, they fall back to
        // being searched — and still as literals.
        assert_eq!(fts_query("AND OR NOT"), "\"AND\" OR \"OR\" OR \"NOT\"");
        assert_eq!(
            fts_query(r#"quote "daemon" port"#),
            "\"quote\" OR \"daemon\" OR \"port\""
        );
        assert_eq!(fts_query("project:crag"), "\"project\" OR \"crag\"");
        assert_eq!(fts_query("a - b"), "", "single characters carry no signal");
        assert_eq!(fts_query("a - bb"), "\"bb\"");
        assert_eq!(fts_query(""), "");
        assert_eq!(fts_query("!!! ???"), "");
    }

    #[test]
    fn hyphens_and_underscores_survive_as_one_term() {
        assert_eq!(
            fts_query("read-surface gate_v2"),
            "\"read-surface\" OR \"gate_v2\""
        );
    }

    #[test]
    fn stopwords_are_dropped_from_the_query() {
        assert_eq!(
            fts_query("lets see what we can do about the daemon port please"),
            "\"daemon\" OR \"port\""
        );
        assert_eq!(fts_query("The DAEMON"), "\"DAEMON\"", "compared lowercase");
        assert_eq!(fts_query("don't restart it"), "\"restart\"");
    }

    #[test]
    fn a_query_of_only_stopwords_still_searches_its_own_words() {
        assert_eq!(fts_query("what is this"), "\"what\" OR \"is\" OR \"this\"");
    }

    #[test]
    fn a_repeated_word_is_one_term() {
        assert_eq!(fts_query("port Port PORT daemon"), "\"port\" OR \"daemon\"");
    }

    fn ledger(tag: &str) -> Connection {
        let dir = std::env::temp_dir().join(format!("crag-notes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join("engine.db")).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn note(conn: &Connection, story: &str, tags: Option<&str>) -> i64 {
        save_note(conn, story, Some("crag"), "decision", tags, None).unwrap()
    }

    #[test]
    fn a_query_sharing_one_word_with_a_note_scores_low() {
        let conn = ledger("recall-one-word");
        let id = note(
            &conn,
            "The daemon binds loopback port 8786 at startup.",
            None,
        );
        let hits = recall(
            &conn,
            "purple elephant daemon orchestra banana",
            &Scope::project(Some("crag")),
            8,
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id);
        assert_eq!((hits[0].matched, hits[0].terms), (1, 5));
        assert!((hits[0].score - 0.2).abs() < 1e-9, "{}", hits[0].score);
    }

    #[test]
    fn a_query_whose_every_term_is_in_the_note_scores_one() {
        let conn = ledger("recall-full");
        let id = note(
            &conn,
            "The daemon binds loopback port 8786 at startup.",
            Some("network"),
        );
        let hits = recall(
            &conn,
            "which PORT does the daemon use network",
            &Scope::All,
            8,
        )
        .unwrap();
        assert_eq!(hits[0].id, id);
        // "use" is not in the note; every other surviving term is.
        assert_eq!((hits[0].matched, hits[0].terms), (3, 4));

        let hits = recall(&conn, "daemon port network", &Scope::All, 8).unwrap();
        assert_eq!(hits[0].score, 1.0);
    }

    #[test]
    fn a_hyphenated_term_is_present_only_where_its_tokens_are_consecutive() {
        let conn = ledger("recall-phrase");
        let together = note(&conn, "The read-surface of a check.", None);
        let apart = note(&conn, "Read the surface of a check.", None);
        let hits = recall(&conn, "read-surface check", &Scope::All, 8).unwrap();
        let score_of = |id| hits.iter().find(|h| h.id == id).map(|h| h.score);
        assert_eq!(score_of(together), Some(1.0));
        assert_eq!(score_of(apart), Some(0.5));
    }

    #[test]
    fn overlap_on_stopwords_alone_is_no_hit() {
        let conn = ledger("recall-stopwords");
        note(
            &conn,
            "We want to see what you can do with the thing and how it is.",
            None,
        );
        let hits = recall(
            &conn,
            "lets see what we can do about gardening",
            &Scope::All,
            8,
        )
        .unwrap();
        assert!(
            hits.is_empty(),
            "{:?}",
            hits.iter().map(|h| h.id).collect::<Vec<_>>()
        );
    }

    /// A ledger where bm25 and coverage disagree. "ledger" is in nearly every
    /// note, so its weight is negligible; "daemon" is rare, so the two short
    /// notes saturated with it outrank the one long note that carries both
    /// terms. Returns `(dense, broad)`.
    fn bm25_prefers_the_narrower_note(conn: &Connection) -> (Vec<i64>, i64) {
        for _ in 0..10 {
            note(
                conn,
                "A long note about the ledger, and about other unrelated matters at length.",
                None,
            );
        }
        let dense = vec![
            note(conn, "daemon daemon daemon", None),
            note(conn, "daemon daemon daemon", None),
        ];
        let broad = note(
            conn,
            "A long note that mentions the daemon once, then goes on at length about \
             unrelated matters, and only near the end mentions the ledger.",
            None,
        );
        let by_bm25: Vec<i64> = conn
            .prepare(
                "SELECT rowid FROM insights_fts WHERE insights_fts MATCH '\"daemon\" OR \"ledger\"'
                  ORDER BY rank LIMIT 3",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            by_bm25[..2].iter().all(|id| dense.contains(id)) && by_bm25[2] == broad,
            "fixture no longer makes bm25 prefer the narrower notes: {by_bm25:?}"
        );
        (dense, broad)
    }

    #[test]
    fn higher_coverage_outranks_a_better_bm25_rank() {
        let conn = ledger("recall-order");
        let (dense, broad) = bm25_prefers_the_narrower_note(&conn);
        let hits = recall(&conn, "daemon ledger", &Scope::All, 3).unwrap();
        assert_eq!(hits[0].id, broad);
        assert_eq!(hits[0].score, 1.0);
        assert!(hits[1..]
            .iter()
            .all(|h| dense.contains(&h.id) && h.score == 0.5));
    }

    #[test]
    fn the_best_by_coverage_is_found_beyond_the_first_bm25_page() {
        let conn = ledger("recall-pool");
        let (_, broad) = bm25_prefers_the_narrower_note(&conn);
        let hits = recall(&conn, "daemon ledger", &Scope::All, 1).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, broad);
    }

    #[test]
    fn stamp_project_fills_in_an_unqualified_relative_path() {
        let spec = Spec(serde_json::json!({ "path": "src/main.rs" }));
        let stamped = stamp_project(Kind::FileContains, spec, Some("crag"));
        assert_eq!(stamped.project(), Some("crag"));
    }

    #[test]
    fn stamp_project_never_overwrites_an_explicit_project() {
        let spec = Spec(serde_json::json!({ "path": "src/main.rs", "project": "other" }));
        let stamped = stamp_project(Kind::FileContains, spec, Some("crag"));
        assert_eq!(stamped.project(), Some("other"));
    }

    #[test]
    fn stamp_project_leaves_a_device_absolute_path_alone() {
        let spec = Spec(serde_json::json!({ "path": "D:/some/repo/x.rs" }));
        let stamped = stamp_project(Kind::FileContains, spec, Some("crag"));
        assert_eq!(
            stamped.project(),
            None,
            "a device path is scoped to the machine, not a project"
        );
    }

    #[test]
    fn stamp_project_only_applies_to_the_kinds_a_path_can_be_relative_in() {
        let spec = Spec(serde_json::json!({ "url": "http://example.com" }));
        let stamped = stamp_project(Kind::Http, spec.clone(), Some("crag"));
        assert_eq!(stamped.0, spec.0, "http has no path to qualify");
    }

    #[test]
    fn stamp_project_is_the_same_function_attach_and_propose_both_see() {
        // The bug this guards against: attach() enriches a spec before
        // storing it, and reconciliation must compute identity against that
        // SAME enriched form or a check proposed a second time never
        // matches the one already stored.
        let raw = Spec(serde_json::json!({ "path": "AGENTS.md", "pattern": "# One" }));
        let as_attach_would_store = stamp_project(Kind::FileContains, raw.clone(), Some("widget"));
        let as_propose_would_compute = stamp_project(Kind::FileContains, raw, Some("widget"));
        assert_eq!(as_attach_would_store.0, as_propose_would_compute.0);
    }

    fn file_check(path: &str, project: Option<&str>) -> CheckDraft {
        let mut spec = serde_json::json!({ "path": path, "pattern": "x" });
        if let Some(p) = project {
            spec["project"] = serde_json::Value::String(p.into());
        }
        CheckDraft {
            claim: "does it still say x".into(),
            kind: Kind::FileContains,
            spec: Spec(spec),
            label: None,
            reads: Vec::new(),
        }
    }

    fn stored_spec(conn: &Connection, check_id: i64) -> serde_json::Value {
        let raw: String = conn
            .query_row(
                "SELECT spec_json FROM checks WHERE id = ?1",
                params![check_id],
                |r| r.get(0),
            )
            .unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    /// A relative path with no project can never be resolved on ANY machine —
    /// including the one that authored it. This is the whole point of the
    /// stamp.
    #[test]
    fn a_relative_path_inherits_the_notes_project() {
        let conn = ledger("inherit");
        let id = save_note(&conn, "a story", Some("crag"), "decision", None, None).unwrap();
        let check = attach(
            &conn,
            id,
            &file_check("crates/crag/src/main.rs", None),
            &|_| None,
            None,
        )
        .unwrap();
        assert_eq!(stored_spec(&conn, check)["project"], "crag");
    }

    #[test]
    fn a_history_check_on_a_relative_repo_inherits_the_notes_project() {
        let log =
            |v: serde_json::Value| stamp_project(Kind::GitHistory, Spec(v), Some("metrichost"));
        assert_eq!(
            log(serde_json::json!({ "repo": "backend", "rev": "2f02e98" })).0["project"],
            "metrichost"
        );
        assert_eq!(
            log(serde_json::json!({ "rev": "2f02e98" })).0["project"],
            "metrichost"
        );
        assert!(log(serde_json::json!({ "repo": "D:/x", "rev": "2f02e98" }))
            .0
            .get("project")
            .is_none());
    }

    #[test]
    fn an_explicit_project_is_never_overwritten() {
        // The author said which project. A note saved under a different one
        // does not get to correct them — the check is about what it says it is
        // about.
        let conn = ledger("explicit");
        let id = save_note(&conn, "a story", Some("crag"), "decision", None, None).unwrap();
        let check = attach(
            &conn,
            id,
            &file_check("src/lib.rs", Some("infra")),
            &|_| None,
            None,
        )
        .unwrap();
        assert_eq!(stored_spec(&conn, check)["project"], "infra");
    }

    #[test]
    fn an_absolute_path_is_left_alone() {
        // A device path names one machine and needs no project to resolve.
        // Stamping one in would imply a portability it does not have.
        let conn = ledger("absolute");
        let id = save_note(&conn, "a story", Some("crag"), "decision", None, None).unwrap();
        let check = attach(
            &conn,
            id,
            &file_check(r"D:\playground\crag\x.txt", None),
            &|_| None,
            None,
        )
        .unwrap();
        assert!(stored_spec(&conn, check).get("project").is_none());
    }

    #[test]
    fn a_note_with_no_project_stamps_nothing() {
        let conn = ledger("noproject");
        let id = save_note(&conn, "a story", None, "decision", None, None).unwrap();
        let check = attach(&conn, id, &file_check("src/lib.rs", None), &|_| None, None).unwrap();
        assert!(stored_spec(&conn, check).get("project").is_none());
    }

    #[test]
    fn the_stamp_reaches_the_fingerprint_not_just_the_spec() {
        // The substrate fingerprint is what the git trigger matches against.
        // A stamp that arrived after fingerprinting would fix the reader and
        // leave the trigger blind — the half-fix worth guarding against.
        //
        // Uses THIS repository, because an anchor is derived from real root
        // commits: a bare temp directory has none, and the fingerprint would
        // fall back to the fused form for that reason rather than for the one
        // under test.
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")) // crates/crag-core
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .to_path_buf();
        let conn = ledger("fingerprint");
        let id = save_note(&conn, "a story", Some("crag"), "decision", None, None).unwrap();
        let resolve = |p: &str| (p == "crag").then(|| repo.clone());

        let stamped = attach(
            &conn,
            id,
            &file_check("crates/crag-core/src/recall/mod.rs", None),
            &resolve,
            None,
        )
        .unwrap();
        let fp: String = conn
            .query_row(
                "SELECT substrate_fp FROM checks WHERE id = ?1",
                params![stamped],
                |r| r.get(0),
            )
            .unwrap();

        // `file:{anchor}:{relative}` — decomposed — rather than the fused
        // `file:{path}` a project-less spec is stuck with. The anchor is this
        // repository's own, asked of the same function the trigger uses, so
        // the assertion cannot drift from the thing it describes.
        let anchor = crate::anchor_for(&repo).expect("this repository has root commits");
        assert_eq!(
            fp,
            format!("file:{anchor}:crates/crag-core/src/recall/mod.rs")
        );

        // And the control: the same path with no project resolvable falls
        // back to the fused form. That is the state every one of those
        // `no_vantage` checks was stuck in.
        let fused = attach(
            &conn,
            id,
            &file_check("crates/crag-core/src/read/mod.rs", None),
            &|_| None,
            None,
        )
        .unwrap();
        let fp: String = conn
            .query_row(
                "SELECT substrate_fp FROM checks WHERE id = ?1",
                params![fused],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fp, "file:crates/crag-core/src/read/mod.rs");
    }

    #[test]
    fn a_story_cannot_supersede_an_instruction_file_but_retire_is_uniform() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let file = crate::source::find_or_create_repo(&conn, "p", "AGENTS.md").unwrap();
        let draft = CheckDraft {
            claim: "src exists".into(),
            kind: Kind::Path,
            spec: Spec(serde_json::json!({"path": "/tmp/src"})),
            label: None,
            reads: Vec::new(),
        };
        let check = attach(&conn, file, &draft, &|_| None, None).unwrap();

        let superseding = save_note(&conn, "replace it", Some("p"), "decision", None, Some(file));
        assert!(superseding.is_err(), "the file's source is not superseded");
        let status: String = conn
            .query_row("SELECT status FROM insights WHERE id = ?1", [file], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "active");
        let orphans: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM insights WHERE content = 'replace it'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0, "a refused save writes nothing");

        // Retire means "stop asking", whichever origin the check belongs to.
        assert!(crate::store::record::retire_check(&conn, check).unwrap());
        let live: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM checks WHERE id = ?1 AND retired_at IS NULL",
                params![check],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(live, 0);
    }

    #[test]
    fn a_story_ending_in_tool_call_markup_is_refused_and_names_what_leaked() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let err = save_note(
            &conn,
            "the daemon binds loopback.</story>\n<parameter name=\"project\">crag",
            None,
            "decision",
            None,
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("project"), "{err}");
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM insights", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "nothing was saved");
    }

    /// Attach a trusted `path` check to `source` whose one reading holds
    /// (`found`) or no longer does (`missing`).
    fn trusted_reading(conn: &Connection, source: i64, holds: bool) -> i64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let draft = CheckDraft {
            claim: format!("/nowhere/{n}.rs exists"),
            kind: Kind::Path,
            spec: Spec(serde_json::json!({ "path": format!("/nowhere/{n}.rs") })),
            label: None,
            reads: Vec::new(),
        };
        let check = attach(conn, source, &draft, &|_| None, None).unwrap();
        conn.execute("UPDATE checks SET trust = 'trusted' WHERE id = ?1", [check])
            .unwrap();
        let lane = crate::store::record::lane_for(conn, check, "dev").unwrap();
        conn.execute(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (?1, 1, ?2, 'file', 'first', 'measured', '2026-09-01T00:00:00.000000+00:00')",
            params![lane, if holds { "found" } else { "missing" }],
        )
        .unwrap();
        check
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

    #[test]
    fn a_dated_note_ranks_at_half_its_score_below_one_whose_claims_hold() {
        let conn = ledger("recall-dated");
        let dated = note(&conn, "The daemon binds loopback port 8786.", None);
        trusted_reading(&conn, dated, false);
        trusted_reading(&conn, dated, false);
        trusted_reading(&conn, dated, true);
        let fresh = note(&conn, "The daemon binds loopback port 8786 too.", None);
        trusted_reading(&conn, fresh, true);
        // A check crag never saw hold is `unknown`: crag draws nothing from
        // it, so it counts neither for the note nor against it.
        let unproven = note(&conn, "The daemon binds loopback port 8786 also.", None);
        let never = trusted_reading(&conn, unproven, false);
        conn.execute(
            "UPDATE checks SET trust = 'unproven' WHERE id = ?1",
            [never],
        )
        .unwrap();
        trusted_reading(&conn, unproven, true);

        let hits = recall(
            &conn,
            "daemon loopback port",
            &Scope::project(Some("crag")),
            8,
        )
        .unwrap();
        let order: Vec<(i64, bool)> = hits.iter().map(|h| (h.id, h.dated)).collect();
        assert_eq!(order[2], (dated, true), "{order:?}");
        assert!(
            order[..2].contains(&(fresh, false)) && order[..2].contains(&(unproven, false)),
            "{order:?}"
        );
        assert_eq!(hits[2].score, 1.0, "the score itself is not demoted");
        assert_eq!(hits[2].demotion(), 0.5);
    }

    fn handoff(conn: &Connection, project: &str, note_type: &str, story: &str, at: &str) -> i64 {
        let id = save_note(conn, story, Some(project), note_type, None, None).unwrap();
        conn.execute(
            "UPDATE insights SET created_at = ?1 WHERE id = ?2",
            params![at, id],
        )
        .unwrap();
        id
    }

    #[test]
    fn an_older_session_record_ranks_below_the_newest_of_its_project() {
        let conn = ledger("recall-handoff");
        let newest = handoff(
            &conn,
            "crag",
            "reference",
            "SESSION HANDOFF 2026-10-01 \u{2014} where we left off: ranking.",
            "2026-10-01T03:00:00.000000+00:00",
        );
        let older = handoff(
            &conn,
            "crag",
            "reference",
            "Session handoff 2026-09-05 \u{2014} where we left off: the cutover, where we left off.",
            "2026-09-06T00:00:00.000000+00:00",
        );
        // Dated as well: the two halvings stack.
        let oldest = handoff(
            &conn,
            "crag",
            "decision",
            "HANDOFF 2026-08-01 \u{2014} where we left off: the loop.",
            "2026-08-01T00:00:00.000000+00:00",
        );
        trusted_reading(&conn, oldest, false);
        // Another project's newer record does not supersede crag's.
        let elsewhere = handoff(
            &conn,
            "leyoda",
            "reference",
            "SESSION HANDOFF 2026-10-02 \u{2014} where we left off.",
            "2026-10-02T00:00:00.000000+00:00",
        );
        // A lesson that mentions a session after its headline is no record.
        let lesson = handoff(
            &conn,
            "crag",
            "decision",
            "THE LOOP DECISIONS (2026-07-01 session) \u{2014} where we left off.",
            "2026-07-01T00:00:00.000000+00:00",
        );

        let hits = recall(&conn, "where we left off", &Scope::All, 8).unwrap();
        let by = |id| hits.iter().find(|h| h.id == id).unwrap();
        assert_eq!(by(newest).superseded_by_newer, None);
        assert_eq!(by(older).superseded_by_newer, Some(newest));
        assert_eq!(
            (by(oldest).superseded_by_newer, by(oldest).dated),
            (Some(newest), true)
        );
        assert_eq!(by(oldest).demotion(), 0.25);
        assert_eq!(by(elsewhere).superseded_by_newer, None);
        assert_eq!(by(lesson).superseded_by_newer, None);
        let pos = |id| hits.iter().position(|h| h.id == id).unwrap();
        assert!(pos(newest) < pos(older) && pos(older) < pos(oldest));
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

    /// Every statement a connection runs, by its SQL text.
    fn traced(conn: &Connection) -> &'static std::sync::Mutex<Vec<String>> {
        use rusqlite::ffi;
        use std::os::raw::{c_int, c_uint, c_void};
        unsafe extern "C" fn seen(
            _: c_uint,
            ctx: *mut c_void,
            _: *mut c_void,
            sql: *mut c_void,
        ) -> c_int {
            // SAFETY: `ctx` is the leaked mutex installed below; `sql` is
            // SQLite's NUL-terminated statement text.
            let log = &*(ctx as *const std::sync::Mutex<Vec<String>>);
            let text = std::ffi::CStr::from_ptr(sql as *const std::os::raw::c_char);
            log.lock()
                .unwrap()
                .push(text.to_string_lossy().into_owned());
            0
        }
        let log: &'static std::sync::Mutex<Vec<String>> =
            Box::leak(Box::new(std::sync::Mutex::new(Vec::new())));
        // SAFETY: the handle is this live connection's; the context is 'static.
        unsafe {
            ffi::sqlite3_trace_v2(
                conn.handle(),
                ffi::SQLITE_TRACE_STMT as c_uint,
                Some(seen),
                log as *const _ as *mut c_void,
            );
        }
        log
    }

    #[test]
    fn ranking_weighs_every_candidate_in_a_bounded_number_of_statements() {
        let conn = ledger("recall-statements");
        for i in 0..40 {
            let id = handoff(
                &conn,
                if i % 2 == 0 { "crag" } else { "leyoda" },
                "reference",
                &format!("SESSION HANDOFF {i} \u{2014} the daemon port."),
                &format!("2026-09-{:02}T00:00:00.000000+00:00", i % 28 + 1),
            );
            trusted_reading(&conn, id, i % 3 == 0);
            trusted_reading(&conn, id, true);
        }
        let log = traced(&conn);
        let hits = recall(&conn, "daemon port", &Scope::All, 30).unwrap();
        // SQLite traces what FTS5 runs inside the MATCH too, each prefixed
        // `-- `; those are the index's own reads, not statements recall runs.
        let ran: Vec<String> = std::mem::take(&mut *log.lock().unwrap())
            .into_iter()
            .filter(|s| !s.starts_with("--"))
            .collect();
        assert_eq!(hits.len(), 30);
        assert!(hits.iter().any(|h| h.dated));
        assert!(hits.iter().any(|h| h.superseded_by_newer.is_some()));
        eprintln!("one recall of 40 candidates: {} statements", ran.len());
        assert!(ran.len() <= 3, "{} statements: {ran:#?}", ran.len());
    }

    /// Measures the handoff query on a COPY of a real ledger: `CRAG_RANK_DB`
    /// names the copy (never the live file), `CRAG_MODELS` where the model
    /// is cached; without a model, or in a build without one, full-text only.
    /// Prints the top five before demotion and after.
    #[test]
    #[ignore]
    fn rank_the_handoff_query_on_a_copy_of_a_real_ledger() {
        let Ok(path) = std::env::var("CRAG_RANK_DB") else {
            eprintln!("CRAG_RANK_DB not set; nothing to measure");
            return;
        };
        let conn = Connection::open(&path).unwrap();
        // The copy may predate the migrations; this brings the copy, and only
        // the copy, to the current shape.
        crate::store::schema::ensure(&conn).unwrap();
        let query = "session handoff where did we leave off";
        let semantic = std::env::var_os("CRAG_MODELS")
            .and_then(|m| embed::Semantic::open(std::path::Path::new(&m)).ok())
            .filter(|s| s.load(&conn).is_ok() && !s.is_empty());
        let qv = semantic.as_ref().map(|s| s.embed_query(query).unwrap());
        let meaning = semantic.as_ref().zip(qv.as_deref());
        let all = embed::recall(&conn, meaning, query, &Scope::project(Some("crag")), 100).unwrap();
        eprintln!("ranking: {}", all.ranking.as_str());
        let key = |h: &Hit| h.fused.unwrap_or(h.score);
        let show = |label: &str, hits: &[&Hit]| {
            eprintln!("{label}:");
            for h in hits.iter().take(5) {
                eprintln!(
                    "  #{:<5} fused {:.4} coverage {:.2} dated {:<5} older-than {:<6} × {:.2}  {}",
                    h.id,
                    h.fused.unwrap_or(0.0),
                    h.score,
                    h.dated,
                    h.superseded_by_newer
                        .map_or("-".to_string(), |n| format!("#{n}")),
                    h.demotion(),
                    h.content.chars().take(50).collect::<String>()
                );
            }
        };
        let mut before: Vec<&Hit> = all.hits.iter().collect();
        before.sort_by(|a, b| key(b).total_cmp(&key(a)));
        show("before (undemoted)", &before);
        let after = embed::recall(&conn, meaning, query, &Scope::project(Some("crag")), 5).unwrap();
        show("after", &after.hits.iter().collect::<Vec<_>>());
        let pos = |id| after.hits.iter().position(|h| h.id == id);
        let current = pos(5293)
            .or(pos(5298))
            .expect("a current handoff is in the top 5");
        assert!(pos(4900).is_none_or(|old| current < old));
    }
}
