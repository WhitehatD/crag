//! Notes — the stories, and asking what is known about something.
//!
//! A story is prose and is never treated as fact. What makes a note more than
//! prose is the checks attached to it, and those are authored beside it rather
//! than extracted from it: crag owns no model and never decides what a
//! paragraph meant.

pub mod embed;
pub mod engine;
pub mod markup;
pub mod sentences;

use crate::record::NewNote;
use crate::store::stamp::utcnow_iso;
use anyhow::{bail, Result};
use rusqlite::{params, Connection};
use std::collections::HashMap;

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
    conn.execute(
        "INSERT INTO insights (project, type, content, tags, headline, subject, status,
                               created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?7)",
        params![
            new.project,
            new.note_type,
            new.story,
            new.tags,
            new.headline,
            new.subject,
            utcnow_iso()
        ],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO note_origin (note_id, harness, session_id) VALUES (?1, ?2, ?3)",
        params![id, new.harness, new.session],
    )?;
    Ok(id)
}

/// Whether note `?1` still has its words, for a statement that stores what was
/// made of them. They can be erased by anybody between the two. The words of a
/// note that has some are the ones it was saved with: no signed note is edited,
/// and one that gets them back gets the same.
pub(crate) const HAS_WORDS: &str = "id = ?1 AND status IS NOT 'deleted' AND content <> ''";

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
    /// Whether a query term is in the note's label: the subject and headline
    /// the saving agent gave it ([`label_of`]). The agent said in so many
    /// words that the note is about this, so no model judges it off topic.
    pub labelled: bool,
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
    use rusqlite::types::Value;

    // The session records of every project a hit is one of, newest first. A
    // hit that is no session record is marked by none, so its project's notes
    // are not read for it.
    let projects: Vec<Value> = {
        let mut p: Vec<&str> = hits
            .iter()
            .filter(|h| {
                let head: String = h.content.chars().take(HEADLINE_SCAN).collect();
                is_session_record(&h.note_type, &head)
            })
            .filter_map(|h| h.project.as_deref())
            .collect();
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

/// bm25 over `insights_fts` with a weight per column, in the index's column
/// order: story, tags, context, type, subject, headline. A term in the
/// subject or headline the agent wrote says more about what a note is for
/// than the same term somewhere in its story; the note's type (`decision`,
/// `pattern`) says nothing about its topic.
///
/// Given to the index as how its `rank` column is worked out, so the best are
/// chosen inside it. Called in ORDER BY instead, it answers the same and reads
/// every note sharing a word with the query first.
const BM25: &str = "bm25(1.0, 1.0, 1.0, 0.0, 4.0, 2.0)";

/// A note's label: its subject and headline, as one text. Empty for a note
/// saved without them.
pub(crate) fn label_of(subject: Option<String>, headline: Option<String>) -> String {
    [subject, headline]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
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
        "SELECT i.id, i.project, i.type, i.content, i.tags, fts.rank, i.created_at,
                i.subject, i.headline
           FROM insights_fts fts
           JOIN insights i ON i.id = fts.rowid
          WHERE insights_fts MATCH ?1
            AND fts.rank MATCH '{BM25}'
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
            label_of(r.get(7)?, r.get(8)?),
        ))
    })?;

    let raw: Vec<_> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let total = terms.len();
    let mut scored: Vec<(Hit, f64)> = raw
        .into_iter()
        .map(
            |(id, project, note_type, content, tags, rank, created_at, label)| {
                let (matched, labelled) = coverage(&needles, &content, tags.as_deref(), &label);
                let hit = Hit {
                    id,
                    project,
                    note_type,
                    content,
                    tags,
                    score: matched as f64 / total as f64,
                    matched,
                    terms: total,
                    labelled,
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
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for t in query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|t| t.len() > 1 && t.chars().any(char::is_alphanumeric))
    {
        if seen.insert(t.to_lowercase()) {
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
#[allow(clippy::too_many_arguments)]
pub(crate) fn hit_of(
    query: &str,
    id: i64,
    project: Option<String>,
    note_type: String,
    content: String,
    tags: Option<String>,
    created_at: Option<String>,
    label: &str,
) -> Hit {
    let terms = query_terms(query);
    let needles: Vec<Vec<String>> = terms.iter().map(|t| tokens(t)).collect();
    let (matched, labelled) = coverage(&needles, &content, tags.as_deref(), label);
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
        labelled,
        similarity: None,
        fused: None,
        dated: false,
        superseded_by_newer: None,
        created_at,
    }
}

/// Note `id` as a [`Hit`] for `query`, when it is a live ledger note.
pub fn by_id(conn: &Connection, query: &str, id: i64) -> Result<Option<Hit>> {
    let row = conn.query_row(
        "SELECT project, type, content, tags, created_at, subject, headline FROM insights
          WHERE id = ?1 AND origin = 'ledger' AND status = 'active' AND superseded_by IS NULL",
        [id],
        |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                label_of(r.get(5)?, r.get(6)?),
            ))
        },
    );
    match row {
        Ok((project, note_type, content, tags, created_at, label)) => Ok(Some(hit_of(
            query,
            id,
            project,
            note_type.unwrap_or_default(),
            content,
            tags,
            created_at,
            &label,
        ))),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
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
fn coverage(
    needles: &[Vec<String>],
    content: &str,
    tags: Option<&str>,
    label: &str,
) -> (usize, bool) {
    let label = tokens(label);
    let fields = [tokens(content), tokens(tags.unwrap_or("")), label.clone()];
    // A one-word needle, nearly every one, is looked up; a longer one is
    // found as a run.
    let found = |hay: &[&[String]], needle: &[String]| match needle {
        [] => false,
        [one] => hay.iter().any(|f| f.iter().any(|w| w == one)),
        _ => hay
            .iter()
            .any(|f| f.windows(needle.len()).any(|w| w == needle)),
    };
    let all: Vec<&[String]> = fields.iter().map(Vec::as_slice).collect();
    let matched = needles.iter().filter(|n| found(&all, n)).count();
    let labelled = needles.iter().any(|n| found(&[&label], n));
    (matched, labelled)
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
        save_note(
            conn,
            &NewNote {
                story,
                project: Some("crag"),
                note_type: "decision",
                tags,
                ..NewNote::default()
            },
        )
        .unwrap()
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
    fn notes_of_equal_coverage_stand_in_the_order_of_the_weighted_bm25() {
        let conn = ledger("recall-weights");
        // One word in each place a note is searched in, among more or less
        // text: what each place weighs decides the order.
        for i in 0..24 {
            let filler = "unrelated matters at length ".repeat(1 + i % 5);
            let (story, tags, subject, headline) = match i % 4 {
                0 => (format!("the daemon and {filler}"), "", "", ""),
                1 => (filler, "daemon", "", ""),
                2 => (filler, "", "daemon.port", ""),
                _ => (filler, "", "", "which port the daemon binds"),
            };
            let id = note(&conn, &story, Some(tags));
            conn.execute(
                "UPDATE insights SET subject = ?1, headline = ?2 WHERE id = ?3",
                rusqlite::params![subject, headline, id],
            )
            .unwrap();
        }
        let weighted: Vec<i64> = conn
            .prepare(
                "SELECT rowid FROM insights_fts WHERE insights_fts MATCH 'daemon'
                  ORDER BY bm25(insights_fts, 1.0, 1.0, 1.0, 0.0, 4.0, 2.0)",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let unweighted: Vec<i64> = conn
            .prepare(
                "SELECT rowid FROM insights_fts WHERE insights_fts MATCH 'daemon'
                  ORDER BY bm25(insights_fts)",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_ne!(weighted, unweighted, "the fixture tells the weights apart");
        let hits = ranked(&conn, "daemon", &Scope::All, 100, 100).unwrap();
        let got: Vec<i64> = hits.iter().map(|h| h.id).collect();
        assert_eq!(got, weighted);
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
    fn a_story_ending_in_tool_call_markup_is_refused_and_names_what_leaked() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let err = save_note(
            &conn,
            &NewNote {
                story: "the daemon binds loopback.</story>\n<parameter name=\"project\">crag",
                note_type: "decision",
                ..NewNote::default()
            },
        )
        .unwrap_err()
        .to_string();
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
        let id = save_note(
            conn,
            &NewNote {
                story,
                project: Some(project),
                note_type,
                ..NewNote::default()
            },
        )
        .unwrap();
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
