//! Notes — the stories, and asking what is known about something.
//!
//! A story is prose and is never treated as fact. What makes a note more than
//! prose is the checks attached to it, and those are authored beside it rather
//! than extracted from it: crag owns no model and never decides what a
//! paragraph meant.

use crate::author::{derive_reads, file_substrate_fp, proposition_fp, HostScope};
use crate::record::utcnow_iso;
use crate::spec::{Kind, Spec};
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
    let applies = kind.reads_a_path()
        && spec.project().is_none()
        && spec
            .str("path")
            .is_some_and(|p| !crate::author::is_device_path(p));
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
    /// Required for the two kinds crag cannot ask, ignored for the five it can.
    pub reads: Vec<String>,
}

pub struct Saved {
    pub insight_id: i64,
    pub accepted: Vec<i64>,
    /// A rejected check is a rejected check, nothing more — it never costs the
    /// note. A memory that refuses to save because one of its questions was
    /// malformed is a memory that teaches you not to save.
    pub rejected: Vec<(String, String)>,
}

/// Only the columns §8 defines. The table carries thirty more from three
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
    if let Some((_, leaked)) = crate::markup::split(story) {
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
            "the story ends in tool-call markup ({}) — those are arguments of their own; \
             pass them as arguments and end the story at its last sentence",
            if named.is_empty() {
                "a closing tag".to_string()
            } else {
                named.join(", ")
            }
        );
    }
    if let Some(old) = supersedes {
        refuse_instruction_file_note(conn, old, "superseded", Some((note_type, project, story)))?;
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
        supersede(conn, id, old)?;
    }
    Ok(id)
}

/// Mark `old` replaced by `new`.
///
/// The old note stays readable and linked, and stops being delivered on its
/// own: handing it over beside its replacement would deliver a story already
/// withdrawn. Its live checks move to the new note with identity and lane
/// history intact — they are the same questions about the same world, and a
/// corrected story is no reason to lose what they have answered. Supersession
/// never retires a check.
pub fn supersede(conn: &Connection, new: i64, old: i64) -> Result<()> {
    let (new_type, new_project, new_content): (String, Option<String>, String) = conn.query_row(
        "SELECT type, project, content FROM insights WHERE id = ?1",
        params![new],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    refuse_instruction_file_note(
        conn,
        old,
        "superseded",
        Some((
            new_type.as_str(),
            new_project.as_deref(),
            new_content.as_str(),
        )),
    )?;
    let now = utcnow_iso();
    conn.execute(
        "UPDATE insights SET superseded_by = ?1, superseded_at = ?2, status = 'superseded'
          WHERE id = ?3",
        params![new, now, old],
    )?;
    conn.execute(
        "UPDATE checks SET insight_id = ?1, updated_at = ?2
          WHERE insight_id = ?3 AND retired_at IS NULL",
        params![new, now, old],
    )?;
    Ok(())
}

/// The note type standing for one instruction file.
pub const INSTRUCTION_FILE: &str = "instruction_file";

/// An instruction file's note and its checks belong to the file: they change
/// only when `propose` reads its lines. Superseding the note with anything
/// but a note for the same file would move its checks onto a story no
/// extraction ever reconciles, and replacing one of its checks from outside
/// would retire a claim the file still states.
///
/// `replacement` is the `(type, project, content)` of the note taking this
/// one's place, when there is one. A file is its project and its path: the
/// same path in another project is another file.
fn refuse_instruction_file_note(
    conn: &Connection,
    note_id: i64,
    verb: &str,
    replacement: Option<(&str, Option<&str>, &str)>,
) -> Result<()> {
    let note: Option<(String, Option<String>, String)> = conn
        .query_row(
            "SELECT type, project, content FROM insights WHERE id = ?1",
            params![note_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((note_type, project, content)) = note else {
        return Ok(());
    };
    let same_file = replacement == Some((INSTRUCTION_FILE, project.as_deref(), content.as_str()));
    if note_type == INSTRUCTION_FILE && !same_file {
        bail!(
            "note {note_id} stands for an instruction file and cannot be {verb}; \
             its checks change only when its sections are proposed"
        );
    }
    Ok(())
}

/// The note that stands for one instruction file, created once and found
/// forever after.
///
/// An instruction file is a SOURCE of checks, not a second kind of thing:
/// every check in this ledger hangs off a note, so the file gets one and its
/// claims attach to it exactly as an agent's own would. Nothing about
/// verification, lanes, states or occasions has to learn that a file exists.
///
/// The story is the file's repo-relative path and nothing else. Copying the
/// file's text in would create a second thing to keep true — a copy that
/// rots the moment someone edits the file — when the file itself is on disk,
/// already being read by every agent that opens the repository. The path is
/// also the identity: scanning the same file twice finds the note it made
/// the first time rather than growing one note per scan.
pub fn note_for_instruction_file(conn: &Connection, project: &str, path: &str) -> Result<i64> {
    let path = path.replace('\\', "/");
    if path.trim().is_empty() {
        bail!("an instruction file with no path is not a file");
    }
    match find_instruction_file(conn, project, &path) {
        Some(id) => Ok(id),
        None => save_note(conn, &path, Some(project), INSTRUCTION_FILE, None, None),
    }
}

/// The note standing for one instruction file, if one exists. Never creates.
pub fn find_instruction_file(conn: &Connection, project: &str, path: &str) -> Option<i64> {
    conn.query_row(
        "SELECT id FROM insights
          WHERE type = ?1 AND project = ?2 AND content = ?3 AND status = 'active'
          ORDER BY id LIMIT 1",
        params![INSTRUCTION_FILE, project, path.replace('\\', "/")],
        |r| r.get(0),
    )
    .ok()
}

/// Attach one check to a note that already exists.
///
/// `attach` exists because decomposition is not an event. A note is written
/// once with whatever checks were obvious then; the rest of what it asserts
/// becomes checkable later, when someone is standing in front of the thing it
/// talks about. Notes accumulate checks where reality keeps touching them,
/// which is why there is no backfill project in this design.
pub fn attach(
    conn: &Connection,
    insight_id: i64,
    draft: &CheckDraft,
    device_id: Option<&str>,
    resolve_root: &dyn Fn(&str) -> Option<PathBuf>,
    replaces: Option<i64>,
) -> Result<i64> {
    if draft.claim.trim().is_empty() {
        bail!("a check with no question asks nothing");
    }

    // §8: attach "adds one check to a note that ALREADY EXISTS". The schema
    // carries no foreign keys, so nothing downstream would ever notice an
    // orphan — it would sit in the ledger answering a question attached to
    // nothing, delivered by no note, forever.
    let note_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM insights WHERE id = ?1",
        params![insight_id],
        |r| r.get(0),
    )?;
    if note_exists == 0 {
        bail!("note {insight_id} does not exist — nothing to attach a check to");
    }

    if let Some(old) = replaces {
        let replaceable: i64 = conn.query_row(
            "SELECT COUNT(*) FROM checks WHERE id = ?1 AND retired_at IS NULL",
            params![old],
            |r| r.get(0),
        )?;
        if replaceable == 0 {
            bail!("check {old} not found (or already retired) — nothing to replace");
        }
        let owner: i64 = conn.query_row(
            "SELECT insight_id FROM checks WHERE id = ?1",
            params![old],
            |r| r.get(0),
        )?;
        refuse_instruction_file_note(
            conn,
            owner,
            "changed from outside, so its check is not replaced",
            None,
        )?;
    }

    let note_project: Option<String> = conn
        .query_row(
            "SELECT project FROM insights WHERE id = ?1",
            params![insight_id],
            |r| r.get(0),
        )
        .ok()
        .flatten();
    let spec = stamp_project(draft.kind, draft.spec.clone(), note_project.as_deref());

    // The same question attached twice to one note is one check. Identity is
    // content (THE-LOOP §2), so a second attach of an identical claim, kind,
    // spec and polarity returns the live check that already asks it — and
    // keeps its history — instead of starting a parallel one. A replacement
    // is always a new check: it retires the one it names.
    if replaces.is_none() {
        let id = crate::propose::check_id(&draft.claim, draft.kind, &spec, spec.expect());
        let mut stmt = conn.prepare(
            "SELECT id, asks, kind, spec_json FROM checks
              WHERE insight_id = ?1 AND retired_at IS NULL AND kind = ?2",
        )?;
        let existing = stmt
            .query_map(params![insight_id, draft.kind.as_str()], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .filter_map(std::result::Result::ok)
            .find(|(_, asks, spec_json)| {
                crate::spec::Spec::parse(spec_json)
                    .is_ok_and(|s| crate::propose::check_id(asks, draft.kind, &s, s.expect()) == id)
            });
        if let Some((existing_id, _, _)) = existing {
            return Ok(existing_id);
        }
    }

    // A session rule is checked for shape here, at the one door every
    // authoring path (save, attach, propose) goes through, so a malformed
    // one is refused with its reason instead of answering `not here` forever.
    if draft.kind == Kind::Session {
        crate::session::Rule::parse(&spec).map_err(|e| anyhow::anyhow!("session spec: {e}"))?;
    }

    let reads = match derive_reads(draft.kind, &spec) {
        Some(reads) => reads,
        None => {
            // The gate that decides when these are asked again has nothing else
            // to compare, so the surface must be declared. This costs the
            // check, never the note.
            let declared: Vec<String> = draft
                .reads
                .iter()
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .collect();
            if declared.is_empty() {
                bail!(
                    "'{}' checks must declare 'reads' explicitly — crag cannot read this kind \
                     itself, so there is nothing to derive a read surface from",
                    draft.kind.as_str()
                );
            }
            declared
        }
    };

    let (substrate_fp, device_specific) = match draft.kind {
        Kind::Path | Kind::FileContains | Kind::ConfigKey => {
            let path = spec.str("path").unwrap_or_default();
            (
                file_substrate_fp(path, &spec, resolve_root),
                crate::author::is_device_path(path),
            )
        }
        Kind::Port => {
            let host = spec.str("host").unwrap_or_default();
            (
                format!(
                    "port:{host}:{}",
                    spec.0.get("port").and_then(|p| p.as_u64()).unwrap_or(0)
                ),
                crate::author::is_device_host(host),
            )
        }
        Kind::Http => (
            format!("http:{}", spec.str("url").unwrap_or_default()),
            false,
        ),
        Kind::GitHistory => (format!("git:{}", reads[0]), false),
        Kind::Session => (crate::session::SURFACE.to_string(), false),
        Kind::CommandOutput | Kind::Judged => (format!("declared:{}", reads.join("|")), false),
    };

    // Not a rejection: a check naming a device-absolute path is exactly right
    // HERE and meaningless elsewhere. Scoping makes it answer `not on this
    // machine` on other hosts instead of making a false claim there.
    let host_scope = if device_specific {
        HostScope::Device(device_id.unwrap_or("unknown").to_string())
    } else {
        HostScope::Portable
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
                             reads_json, substrate_fp, host_scope, authored_by, trust,
                             replaces_check_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'agent', 'local', ?10, ?11, ?11)",
        params![
            insight_id,
            label,
            draft.claim,
            proposition_fp(&draft.claim),
            draft.kind.as_str(),
            serde_json::to_string(&spec.0)?,
            serde_json::to_string(&reads)?,
            substrate_fp,
            host_scope.as_str(),
            replaces,
            now,
        ],
    )?;
    let new_id = conn.last_insert_rowid();

    // `replaces` is retire plus attach plus a lineage link, done as one call
    // because the common case is a question changing shape, not disappearing.
    // Every lane of the replacement starts at baseline, because a new question
    // has no history behind it — and crag never asserts two questions are one.
    if let Some(old) = replaces {
        crate::record::retire_check(conn, old)?;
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
}

/// The widest candidate pool drawn from the index before re-ranking by
/// coverage. Bounds the cost of a large `limit` on a large ledger.
const RECALL_POOL_CAP: usize = 200;

/// Ask what is known about something.
///
/// Full-text only. The cosine half needs an embedding model, and the whole
/// point of the free tier is that it works with no model linked — so lexical
/// ranking is the floor, not a degraded mode.
///
/// Results are ordered by coverage (see [`Hit::score`]), then by bm25 rank.
/// A pool several times `limit` is drawn from the index first, so the hits
/// returned are the best by coverage rather than the first page by bm25.
/// Every hit is returned, however low its coverage: deciding what is too weak
/// to show belongs to the caller.
pub fn recall(
    conn: &Connection,
    query: &str,
    project: Option<&str>,
    limit: usize,
) -> Result<Vec<Hit>> {
    let terms = query_terms(query);
    if terms.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let matchable = fts_query(query);
    let needles: Vec<Vec<String>> = terms.iter().map(|t| tokens(t)).collect();
    let pool = limit.saturating_mul(4).min(RECALL_POOL_CAP).max(limit);
    // An empty string is never a project name a caller meant to scope to —
    // it is what "no project" looks like once it has passed through a JSON
    // body or a CLI flag with `#[serde(default)]`. The SQL below tests
    // `?2 IS NULL` for "scoping is off"; a bare empty string is NOT NULL, so
    // it silently scoped to notes whose own `project` column is empty/NULL
    // instead of disabling the filter — the caller's "search everything"
    // request became "search almost nothing" with no error anywhere.
    let project = project.filter(|p| !p.is_empty());

    let sql = "SELECT i.id, i.project, i.type, i.content, i.tags, fts.rank
                 FROM insights_fts fts
                 JOIN insights i ON i.id = fts.rowid
                WHERE insights_fts MATCH ?1
                  AND i.status = 'active'
                  AND i.superseded_by IS NULL
                  AND (?2 IS NULL OR i.project = ?2 OR i.project IS NULL)
                ORDER BY fts.rank
                LIMIT ?3";

    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![matchable, project, pool as i64], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, f64>(5)?,
        ))
    })?;

    let raw: Vec<_> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let total = terms.len();
    let mut scored: Vec<(Hit, f64)> = raw
        .into_iter()
        .map(|(id, project, note_type, content, tags, rank)| {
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
            };
            (hit, rank)
        })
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
fn query_terms(query: &str) -> Vec<String> {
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
        crate::schema::ensure(&conn).unwrap();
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
            Some("crag"),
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
        let hits = recall(&conn, "which PORT does the daemon use network", None, 8).unwrap();
        assert_eq!(hits[0].id, id);
        // "use" is not in the note; every other surviving term is.
        assert_eq!((hits[0].matched, hits[0].terms), (3, 4));

        let hits = recall(&conn, "daemon port network", None, 8).unwrap();
        assert_eq!(hits[0].score, 1.0);
    }

    #[test]
    fn a_hyphenated_term_is_present_only_where_its_tokens_are_consecutive() {
        let conn = ledger("recall-phrase");
        let together = note(&conn, "The read-surface of a check.", None);
        let apart = note(&conn, "Read the surface of a check.", None);
        let hits = recall(&conn, "read-surface check", None, 8).unwrap();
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
        let hits = recall(&conn, "lets see what we can do about gardening", None, 8).unwrap();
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
        let hits = recall(&conn, "daemon ledger", None, 3).unwrap();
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
        let hits = recall(&conn, "daemon ledger", None, 1).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, broad);
    }

    #[test]
    fn scanning_the_same_file_twice_finds_one_note_not_two() {
        let conn = ledger("instr-dedup");
        let first = note_for_instruction_file(&conn, "crag", "AGENTS.md").unwrap();
        let second = note_for_instruction_file(&conn, "crag", "AGENTS.md").unwrap();
        assert_eq!(first, second);
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM insights WHERE type = 'instruction_file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn a_different_path_or_a_different_project_is_a_different_note() {
        let conn = ledger("instr-distinct");
        let a = note_for_instruction_file(&conn, "crag", "AGENTS.md").unwrap();
        let b = note_for_instruction_file(&conn, "crag", "CLAUDE.md").unwrap();
        let c = note_for_instruction_file(&conn, "leyoda", "AGENTS.md").unwrap();
        assert_ne!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn backslashes_do_not_split_one_file_into_two_identities() {
        let conn = ledger("instr-backslash");
        let a = note_for_instruction_file(&conn, "crag", "docs/AGENTS.md").unwrap();
        let b = note_for_instruction_file(&conn, "crag", r"docs\AGENTS.md").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn an_empty_path_is_not_a_file() {
        let conn = ledger("instr-empty");
        assert!(note_for_instruction_file(&conn, "crag", "").is_err());
    }

    #[test]
    fn a_superseded_instruction_note_is_never_reused() {
        // A file's note being superseded (e.g. the file was renamed and
        // re-scanned under the OLD path once more) must start a fresh note,
        // not resurrect one already marked replaced.
        let conn = ledger("instr-superseded");
        let old = note_for_instruction_file(&conn, "crag", "AGENTS.md").unwrap();
        let replacement = save_note(
            &conn,
            "AGENTS.md",
            Some("crag"),
            INSTRUCTION_FILE,
            None,
            Some(old),
        )
        .unwrap();
        let found = note_for_instruction_file(&conn, "crag", "AGENTS.md").unwrap();
        assert_eq!(found, replacement);
        assert_ne!(found, old);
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
            None,
            &|_| None,
            None,
        )
        .unwrap();
        assert_eq!(stored_spec(&conn, check)["project"], "crag");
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
            None,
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
            None,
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
        let check = attach(
            &conn,
            id,
            &file_check("src/lib.rs", None),
            None,
            &|_| None,
            None,
        )
        .unwrap();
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
            &file_check("crates/crag-core/src/notes.rs", None),
            None,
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
        assert_eq!(fp, format!("file:{anchor}:crates/crag-core/src/notes.rs"));

        // And the control: the same path with no project resolvable falls
        // back to the fused form. That is the state every one of those
        // `no_vantage` checks was stuck in.
        let fused = attach(
            &conn,
            id,
            &file_check("crates/crag-core/src/reader.rs", None),
            None,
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
        assert_eq!(fp, "file:crates/crag-core/src/reader.rs");
    }

    #[test]
    fn an_instruction_files_note_and_checks_change_only_through_propose() {
        let conn = Connection::open_in_memory().unwrap();
        crate::schema::ensure(&conn).unwrap();
        let file = note_for_instruction_file(&conn, "p", "AGENTS.md").unwrap();
        let draft = CheckDraft {
            claim: "src exists".into(),
            kind: Kind::Path,
            spec: Spec(serde_json::json!({"path": "/tmp/src"})),
            label: None,
            reads: Vec::new(),
        };
        let check = attach(&conn, file, &draft, None, &|_| None, None).unwrap();

        let superseding = save_note(&conn, "replace it", Some("p"), "decision", None, Some(file));
        assert!(superseding.is_err(), "the file's note is not superseded");

        let other = save_note(&conn, "a story", Some("p"), "decision", None, None).unwrap();
        let replacing = attach(&conn, other, &draft, None, &|_| None, Some(check));
        assert!(
            replacing.is_err(),
            "the file's check is not replaced from outside"
        );

        let live: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM checks WHERE id = ?1 AND retired_at IS NULL AND insight_id = ?2",
                params![check, file],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(live, 1);
        let status: String = conn
            .query_row("SELECT status FROM insights WHERE id = ?1", [file], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "active");
    }

    #[test]
    fn the_same_path_in_another_project_does_not_supersede_an_instruction_file() {
        let conn = Connection::open_in_memory().unwrap();
        crate::schema::ensure(&conn).unwrap();
        let mine = note_for_instruction_file(&conn, "mine", "AGENTS.md").unwrap();
        let theirs = save_note(
            &conn,
            "AGENTS.md",
            Some("theirs"),
            INSTRUCTION_FILE,
            None,
            Some(mine),
        );
        assert!(
            theirs.is_err(),
            "another project's AGENTS.md is another file"
        );
        let same = save_note(
            &conn,
            "AGENTS.md",
            Some("mine"),
            INSTRUCTION_FILE,
            None,
            Some(mine),
        );
        assert!(same.is_ok(), "the same file may replace its own note");
    }

    #[test]
    fn a_story_ending_in_tool_call_markup_is_refused_and_names_what_leaked() {
        let conn = Connection::open_in_memory().unwrap();
        crate::schema::ensure(&conn).unwrap();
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
}
