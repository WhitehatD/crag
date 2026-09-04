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
    let now = utcnow_iso();
    conn.execute(
        "INSERT INTO insights (project, type, content, tags, status, created_at, updated_at,
                               supersedes)
         VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?5, ?6)",
        params![project, note_type, story, tags, now, supersedes],
    )?;
    let id = conn.last_insert_rowid();

    if let Some(old) = supersedes {
        // The old note stays readable and linked, and STOPS being delivered on
        // its own — the agent declared it replaced, so handing it over beside
        // its replacement would be delivering a story already withdrawn.
        conn.execute(
            "UPDATE insights SET superseded_by = ?1, superseded_at = ?2, status = 'superseded'
              WHERE id = ?3",
            params![id, now, old],
        )?;
        // Its live checks MOVE to the new note, identity and lane history
        // intact: they are the same questions about the same world, and a
        // corrected story is no reason to lose what they have answered.
        // Supersession never retires a check.
        conn.execute(
            "UPDATE checks SET insight_id = ?1, updated_at = ?2
              WHERE insight_id = ?3 AND retired_at IS NULL",
            params![id, now, old],
        )?;
    }
    Ok(id)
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
    }

    let reads = match derive_reads(draft.kind, &draft.spec) {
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
        Kind::FileContains | Kind::ConfigKey => {
            let path = draft.spec.str("path").unwrap_or_default();
            (
                file_substrate_fp(path, &draft.spec, resolve_root),
                crate::author::is_device_path(path),
            )
        }
        Kind::Port => {
            let host = draft.spec.str("host").unwrap_or_default();
            (
                format!("port:{host}:{}", draft.spec.0.get("port").and_then(|p| p.as_u64()).unwrap_or(0)),
                crate::author::is_device_host(host),
            )
        }
        Kind::Http => (
            format!("http:{}", draft.spec.str("url").unwrap_or_default()),
            false,
        ),
        Kind::GitHistory => (format!("git:{}", reads[0]), false),
        Kind::CommandOutput | Kind::Judged => {
            (format!("declared:{}", reads.join("|")), false)
        }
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
            serde_json::to_string(&draft.spec.0)?,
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
    pub score: f64,
}

/// Ask what is known about something.
///
/// Full-text only. The cosine half needs an embedding model, and the whole
/// point of the free tier is that it works with no model linked — so lexical
/// ranking is the floor, not a degraded mode.
pub fn recall(
    conn: &Connection,
    query: &str,
    project: Option<&str>,
    limit: usize,
) -> Result<Vec<Hit>> {
    let matchable = fts_query(query);
    if matchable.is_empty() {
        return Ok(Vec::new());
    }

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
    let rows = stmt.query_map(params![matchable, project, limit as i64], |r| {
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
    // bm25 returns a NEGATIVE score where more-negative is better. Normalised
    // to 0..1 so the number a caller sees rises with relevance.
    let ranks: Vec<f64> = raw.iter().map(|r| r.5).collect();
    let (lo, hi) = (
        ranks.iter().cloned().fold(f64::INFINITY, f64::min),
        ranks.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
    );
    let span = if (hi - lo).abs() < f64::EPSILON { 1.0 } else { hi - lo };

    Ok(raw
        .into_iter()
        .map(|(id, project, note_type, content, tags, rank)| Hit {
            id,
            project,
            note_type,
            content,
            tags,
            score: 1.0 - (rank - lo) / span,
        })
        .collect())
}

/// Turn a natural-language query into something FTS5 will accept.
///
/// A raw query goes straight into MATCH, where a stray quote, colon or `NEAR`
/// is a syntax error that takes the whole recall down rather than returning
/// fewer results. Each word is quoted as a literal and joined with OR, so the
/// worst case is a broad match instead of an exception.
fn fts_query(query: &str) -> String {
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|t| t.len() > 1)
        .map(|t| format!("\"{}\"", t.replace('"', "")))
        .collect();
    terms.join(" OR ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_becomes_quoted_literals_never_fts_syntax() {
        assert_eq!(fts_query("daemon port"), "\"daemon\" OR \"port\"");
        // Operators, quotes and colons are the things that turn a recall into
        // a syntax error. They must arrive as text.
        // The operator arrives as a literal; its single-character arguments
        // drop out under the same rule as any other one-letter token.
        assert_eq!(fts_query("NEAR(a b)"), "\"NEAR\"");
        assert_eq!(fts_query("foo AND bar"), "\"foo\" OR \"AND\" OR \"bar\"");
        assert_eq!(fts_query(r#"say "hi" to me"#), "\"say\" OR \"hi\" OR \"to\" OR \"me\"");
        assert_eq!(fts_query("project:crag"), "\"project\" OR \"crag\"");
        assert_eq!(fts_query("a - b"), "", "single characters carry no signal");
        assert_eq!(fts_query("a - bb"), "\"bb\"");
        assert_eq!(fts_query(""), "");
        assert_eq!(fts_query("!!! ???"), "");
    }

    #[test]
    fn hyphens_and_underscores_survive_as_one_term() {
        assert_eq!(fts_query("read-surface gate_v2"), "\"read-surface\" OR \"gate_v2\"");
    }
}
