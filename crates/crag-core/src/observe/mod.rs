//! The observation stream: everything a session saw, appended the moment it
//! happens and never edited.
//!
//! An observation is the operator's prompt or a tool's result, kept as it
//! was seen, in the folder it was seen from. It is not a memory an agent
//! chose to keep: it is the record memories are made from and checked
//! against, so a session that is closed mid-task, crashes or is compacted
//! loses nothing it saw up to its last tool call.
//!
//! The folder is the key. A project is only a label on it, so a folder no
//! project claims is still recorded. A session id is a label too, never a
//! boundary: nothing here waits for a session to end, because sessions are
//! closed, not ended.
//!
//! Unlike the tool log, nothing here is ever pruned.

pub mod author;
pub mod backfill;
pub mod call;
pub mod passages;
pub mod records;

use crate::read::redact::scan_content_secrets;
use crate::store::stamp::utcnow_iso;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

/// The most characters of one observation's text that are kept. A tool
/// result past it, a whole file read or a long build log, keeps its head and
/// says how much was cut.
pub const TEXT_CAP: usize = 12_000;

/// The most characters [`scrub_lines`] adds to a text it cut.
const CUT_MARK: usize = 40;

/// The most characters of an observation's subject that are kept.
pub const SUBJECT_CAP: usize = 600;

/// Where an observation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seen {
    /// The operator said it: a prompt.
    Message,
    /// A tool returned it.
    Tool,
    /// The agent answered it, at the end of its turn.
    Reply,
}

impl Seen {
    pub fn as_str(self) -> &'static str {
        match self {
            Seen::Message => "message",
            Seen::Tool => "tool",
            Seen::Reply => "reply",
        }
    }
}

/// One observation as a hook hands it over. The time is the writer's, set
/// when it is recorded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Observation {
    /// The folder it was seen from, forward-slash.
    pub folder: String,
    /// The project that folder belongs to, when one does.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub seen: Seen,
    /// The tool, for a tool result.
    #[serde(default)]
    pub tool: Option<String>,
    /// What the call was about: its command, its file, or its arguments.
    #[serde(default)]
    pub subject: Option<String>,
    /// What was seen, unscrubbed: [`record`] scrubs and caps it.
    #[serde(default)]
    pub text: String,
    /// Who said a message, as the harness's own record of the turn says:
    /// [`OPERATOR`] for what a person typed, else the harness's name for its
    /// own turn (`task-notification`, `peer`, `compact-summary`). `None`
    /// where the harness records no author: crag never works one out from
    /// the text.
    #[serde(default)]
    pub said_by: Option<String>,
}

/// [`Observation::said_by`] for a message a person typed.
pub const OPERATOR: &str = "operator";

impl Observation {
    /// Whether there is nothing to keep: no text and no subject.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.subject.as_deref().is_none_or(|s| s.trim().is_empty())
    }
}

/// One recorded observation, as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub id: i64,
    pub seen_at: String,
    pub folder: String,
    pub project: Option<String>,
    pub session_id: Option<String>,
    pub seen: String,
    pub tool: Option<String>,
    pub subject: Option<String>,
    pub text: String,
    pub said_by: Option<String>,
}

/// Every line that carries a credential replaced by `[redacted: <kind>]`, the
/// rest kept verbatim, then cut to `cap` characters.
///
/// Line by line, not whole: a file read with one key in it is still a record
/// of everything else the agent saw in that file.
pub fn scrub_lines(text: &str, cap: usize) -> String {
    let scrubbed: Vec<String> = text
        .lines()
        .map(|line| match scan_content_secrets(line) {
            Some(kind) => format!("[redacted: {kind}]"),
            None => line.to_string(),
        })
        .collect();
    let joined = scrubbed.join("\n");
    let t = joined.trim();
    let count = t.chars().count();
    if count > cap {
        let head: String = t.chars().take(cap).collect();
        format!("{head}… (+{} chars)", count - cap)
    } else {
        t.to_string()
    }
}

/// Append one observation and index it for search, in one transaction.
/// Returns its id, or `None` for an observation with nothing to keep.
pub fn record(conn: &Connection, o: &Observation) -> Result<Option<i64>> {
    record_at(conn, o, &utcnow_iso())
}

/// [`record`], stamped `seen_at` instead of now: how a transcript written
/// before crag was attached is brought into the stream at the time it was
/// seen.
pub fn record_at(conn: &Connection, o: &Observation, seen_at: &str) -> Result<Option<i64>> {
    crate::store::atomically(conn, |tx| insert(tx, o, seen_at, None))
}

/// What an imported observation belongs to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Batch<'a> {
    /// The import that brings it in ([`crate::import::ledger`]).
    pub import: i64,
    /// The passages it joins: one source's turns are grouped among
    /// themselves, never with what was recorded live.
    pub passages: &'a str,
}

/// The inserts of one observation, inside the caller's transaction.
pub(crate) fn insert(
    conn: &Connection,
    o: &Observation,
    seen_at: &str,
    batch: Option<Batch<'_>>,
) -> Result<Option<i64>> {
    if o.is_empty() || o.folder.trim().is_empty() {
        return Ok(None);
    }
    // An imported text was cut to the cap where it was read
    // ([`crate::import::Entry::trimmed`]) and says how much is missing: it is
    // scrubbed again here, and cut only when it was not cut there.
    let cap = match batch {
        Some(_) if o.text.chars().count() <= TEXT_CAP + CUT_MARK => usize::MAX,
        _ => TEXT_CAP,
    };
    let text = scrub_lines(&o.text, cap);
    let subject = o
        .subject
        .as_deref()
        .map(|s| scrub_lines(s, SUBJECT_CAP))
        .filter(|s| !s.is_empty());
    conn.execute(
        "INSERT INTO observations
             (seen_at, folder, project, harness, session_id, seen, tool, subject, text, said_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            seen_at,
            folder_key(&o.folder),
            o.project,
            o.harness,
            o.session_id,
            o.seen.as_str(),
            o.tool,
            subject,
            text,
            o.said_by,
        ],
    )?;
    let id = conn.last_insert_rowid();
    if let Some(b) = batch {
        conn.prepare_cached("UPDATE observations SET import_id = ?1 WHERE id = ?2")?
            .execute(params![b.import, id])?;
    }
    conn.execute(
        "INSERT INTO observations_fts (rowid, subject, text) VALUES (?1, ?2, ?3)",
        params![id, subject.unwrap_or_default(), text],
    )?;
    passages::extend(conn, id, o, &text, seen_at, batch)?;
    Ok(Some(id))
}

/// One row of a session as [`crate::first`] reads it. The text of a tool's
/// result is left out: it is never needed there, and it can be long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: i64,
    /// Microseconds since the epoch.
    pub at: u64,
    pub harness: String,
    pub session: String,
    pub folder: String,
    pub project: Option<String>,
    pub seen: Seen,
    pub tool: Option<String>,
    pub subject: Option<String>,
    pub text: String,
    pub said_by: Option<String>,
}

/// The sessions of `harness` in which a person typed something since `since`,
/// the one last seen first, at most `n`.
pub fn sessions_since(
    conn: &Connection,
    harness: &str,
    since: &str,
    n: usize,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT session_id FROM observations
          WHERE seen_at >= ?1 AND harness = ?2 AND session_id IS NOT NULL
            AND seen = 'message' AND said_by = ?3
          GROUP BY session_id ORDER BY MAX(seen_at) DESC LIMIT ?4",
    )?;
    let rows = stmt.query_map(params![since, harness, OPERATOR, n as i64], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

const ROW: &str = "SELECT id, seen_at, harness, session_id, folder, project, seen, tool, subject,
                          CASE seen WHEN 'tool' THEN '' ELSE text END, said_by
                     FROM observations";

fn as_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let at: String = r.get(1)?;
    Ok(Row {
        id: r.get(0)?,
        at: crate::store::stamp::parse_iso_micros(&at).unwrap_or(0),
        harness: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        session: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        folder: r.get(4)?,
        project: r.get(5)?,
        seen: match r.get::<_, String>(6)?.as_str() {
            "message" => Seen::Message,
            "reply" => Seen::Reply,
            _ => Seen::Tool,
        },
        tool: r.get(7)?,
        subject: r.get(8)?,
        text: r.get(9)?,
        said_by: r.get(10)?,
    })
}

/// Every row of one session of `harness`, in the order it was seen.
pub fn rows_of(conn: &Connection, harness: &str, session: &str) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare_cached(&format!(
        "{ROW} WHERE session_id = ?1 AND harness = ?2 ORDER BY seen_at, id"
    ))?;
    let rows = stmt.query_map([session, harness], as_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The row with this id. `None` when it is gone: its session was forgotten, or
/// the import it came with was taken back.
pub fn row_by_id(conn: &Connection, id: i64) -> Result<Option<Row>> {
    let mut stmt = conn.prepare_cached(&format!("{ROW} WHERE id = ?1"))?;
    Ok(stmt.query_row([id], as_row).optional()?)
}

/// The newest `limit` observations seen from `folder` or below it, newest
/// first: where work in that folder stands, whichever session or harness
/// saw it.
pub fn recent(conn: &Connection, folder: &str, limit: usize) -> Result<Vec<Recorded>> {
    let folder = folder_key(folder);
    let folder = folder.as_str();
    let mut stmt = conn.prepare(
        "SELECT id, seen_at, folder, project, session_id, seen, tool, subject, text, said_by
           FROM observations
          WHERE folder = ?1 OR folder LIKE ?2 ESCAPE '\\'
          ORDER BY seen_at DESC, id DESC
          LIMIT ?3",
    )?;
    let below = format!("{}/%", escape_like(folder));
    let rows = stmt.query_map(params![folder, below, limit as i64], row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The columns [`row`] reads, in its order.
const COLUMNS: &str =
    "o.id, o.seen_at, o.folder, o.project, o.session_id, o.seen, o.tool, o.subject, o.text, o.said_by";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Recorded> {
    Ok(Recorded {
        id: r.get(0)?,
        seen_at: r.get(1)?,
        folder: r.get(2)?,
        project: r.get(3)?,
        session_id: r.get(4)?,
        seen: r.get(5)?,
        tool: r.get(6)?,
        subject: r.get(7)?,
        text: r.get(8)?,
        said_by: r.get(9)?,
    })
}

/// Where work in a folder stopped: the last session that worked there, other
/// than the one asking, as its own record shows it. Sessions are closed, not
/// ended, so this is read from what was seen, never from a note someone had
/// to remember to write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeftOff {
    pub session_id: Option<String>,
    pub harness: Option<String>,
    /// When that session last saw anything here.
    pub last_seen_at: String,
    /// The operator's last messages there, oldest first: those the harness
    /// recorded as typed by a person.
    pub said: Vec<String>,
    /// Its last messages whose harness records no author, oldest first.
    /// Never called the operator's: crag does not know who wrote them.
    pub unattributed: Vec<String>,
    /// Its last distinct actions (tool and subject), oldest first.
    pub did: Vec<String>,
}

/// How many of a session's last messages [`session`] keeps, of each kind.
pub const SAID_KEPT: usize = 10;
/// How many distinct last actions [`session`] keeps.
pub const DID_KEPT: usize = 15;

/// [`LeftOff`] for `folder`, as the session `asking` would be told it.
///
/// `None` when `asking` has already seen something besides its first prompt
/// (it is not starting, so it already knows), or when no other session ever
/// worked in this folder or below it.
pub fn left_off(conn: &Connection, folder: &str, asking: Option<&str>) -> Result<Option<LeftOff>> {
    if let Some(s) = asking {
        let seen: i64 = conn.query_row(
            "SELECT COUNT(*) FROM observations WHERE session_id = ?1",
            [s],
            |r| r.get(0),
        )?;
        if seen > 1 {
            return Ok(None);
        }
    }
    let folder = folder_key(folder);
    let folder = folder.as_str();
    let below = format!("{}/%", escape_like(folder));
    // A session the harness gave no id cannot be told apart from another,
    // and from the one asking: it never counts as "the last one". The rows
    // are found in the index of folders first: walking back from the newest
    // reads the whole stream for a folder nothing was ever seen in.
    // By time it is walked back from the newest of all, in the index of when
    // things were seen: only a folder with something of its own comes to that.
    let last = newest(|order| {
        let stream = match order {
            Order::Recorded => "observations",
            Order::Seen => "observations INDEXED BY idx_observations_seen_at",
        };
        let found = conn
            .query_row(
                &format!(
                    "SELECT session_id, harness, seen_at, import_id IS NOT NULL FROM {stream}
                      WHERE id IN (SELECT id FROM observations
                                    WHERE folder = ?1 OR folder LIKE ?2 ESCAPE '\\')
                        AND session_id IS NOT NULL AND session_id IS NOT ?3
                      ORDER BY {} LIMIT 1",
                    order.sql("")
                ),
                params![folder, below, asking],
                |r| Ok(((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?), r.get(3)?)),
            )
            .optional()?;
        Ok(found.into_iter().collect())
    })?;
    let Some((session, harness, last_seen_at)) = last.into_iter().next() else {
        return Ok(None);
    };
    let rows = newest(|order| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS}, o.import_id IS NOT NULL FROM observations o
              WHERE o.session_id = ?1 AND (o.folder = ?2 OR o.folder LIKE ?3 ESCAPE '\\')
              ORDER BY {} LIMIT {ROWS_READ}",
            order.sql("o.")
        ))?;
        let rows = stmt.query_map(params![session, folder, below], |r| {
            Ok((row(r)?, r.get(10)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    Ok(Some(told(session, harness, last_seen_at, &rows)))
}

/// The last reply the agent gave in a session, when one was recorded.
pub fn last_reply(conn: &Connection, session_id: &str) -> Result<Option<String>> {
    let last = newest(|order| {
        let last = conn
            .query_row(
                &format!(
                    "SELECT text, import_id IS NOT NULL FROM observations
                      WHERE session_id = ?1 AND seen = 'reply' ORDER BY {} LIMIT 1",
                    order.sql("")
                ),
                [session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(last.into_iter().collect())
    })?;
    Ok(last.into_iter().next())
}

/// How many of a session's rows are read for its record.
const ROWS_READ: usize = 400;

/// The order rows are asked for in, the newest first.
#[derive(Debug, Clone, Copy)]
enum Order {
    /// As they were recorded, which an index gives.
    Recorded,
    /// As they were seen, for which every row that is asked about is read.
    Seen,
}

impl Order {
    fn sql(self, of: &str) -> String {
        match self {
            Order::Recorded => format!("{of}id DESC"),
            Order::Seen => format!("{of}seen_at DESC, {of}id DESC"),
        }
    }
}

/// The newest rows by when they were seen. `read` gives them in an order, each
/// with whether it was imported.
///
/// What crag records live is recorded as it is seen, and what an import brought in
/// happened before it was brought in. So the last ones recorded are the last ones
/// seen, unless an imported one is among them: only then is every row read. A
/// session at work has no such row, and this is asked at each of its prompts.
fn newest<T>(read: impl Fn(Order) -> Result<Vec<(T, bool)>>) -> Result<Vec<T>> {
    let mut rows = read(Order::Recorded)?;
    if rows.iter().any(|(_, imported)| *imported) {
        rows = read(Order::Seen)?;
    }
    Ok(rows.into_iter().map(|(row, _)| row).collect())
}

/// One session's record, wherever it worked: what was said there and its
/// last actions. `None` for a session the stream holds nothing of. This is
/// what [`left_off`] points a new session to, opened whole.
pub fn session(conn: &Connection, session_id: &str) -> Result<Option<LeftOff>> {
    let rows: Vec<(Recorded, Option<String>)> = newest(|order| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS}, o.harness, o.import_id IS NOT NULL FROM observations o
              WHERE o.session_id = ?1 ORDER BY {} LIMIT {ROWS_READ}",
            order.sql("o.")
        ))?;
        let rows = stmt.query_map([session_id], |r| Ok(((row(r)?, r.get(10)?), r.get(11)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    let Some((newest, harness)) = rows.first() else {
        return Ok(None);
    };
    let (last_seen_at, harness) = (newest.seen_at.clone(), harness.clone());
    let rows: Vec<Recorded> = rows.into_iter().map(|(r, _)| r).collect();
    Ok(Some(told(
        session_id.to_string(),
        harness,
        last_seen_at,
        &rows,
    )))
}

/// [`LeftOff`] from a session's rows, newest first. A message goes by who
/// the harness recorded as saying it: the operator's own words, a message of
/// no recorded author, or a harness's own turn, which is left out.
fn told(
    session: String,
    harness: Option<String>,
    last_seen_at: String,
    rows: &[Recorded],
) -> LeftOff {
    let mut said = Vec::new();
    let mut unattributed = Vec::new();
    let mut did: Vec<String> = Vec::new();
    for r in rows {
        if r.seen == Seen::Message.as_str() {
            let kept = match r.said_by.as_deref() {
                Some(OPERATOR) => &mut said,
                None => &mut unattributed,
                Some(_) => continue,
            };
            if kept.len() < SAID_KEPT {
                kept.push(one_line(&r.text, 200));
            }
        } else if did.len() < DID_KEPT {
            let Some(action) = action(r.tool.as_deref(), r.subject.as_deref()) else {
                continue;
            };
            if !did.contains(&action) {
                did.push(action);
            }
        }
    }
    said.reverse();
    unattributed.reverse();
    did.reverse();
    LeftOff {
        session_id: Some(session),
        harness,
        last_seen_at,
        said,
        unattributed,
        did,
    }
}

/// What one tool call did, said the way a person would list it, or `None`
/// for a call that only looked: a file `edited`, a command `ran`. A read or a
/// search changed nothing and says nothing about where work stood.
///
/// A command is its first real step: a leading `cd <dir>` is where it ran,
/// not what it did, and a heredoc or a second line is cut.
fn action(tool: Option<&str>, subject: Option<&str>) -> Option<String> {
    let tool = tool?;
    let subject = subject.map(str::trim).filter(|s| !s.is_empty())?;
    let lower = tool.to_lowercase();
    if [
        "edit",
        "write",
        "apply_patch",
        "multiedit",
        "notebookedit",
        "replace",
        "write_file",
    ]
    .iter()
    .any(|t| lower == *t)
    {
        let file = subject.rsplit(['/', '\\']).next().unwrap_or(subject);
        return Some(format!("edited {}", one_line(file, 60)));
    }
    if [
        "bash",
        "shell",
        "powershell",
        "run_shell_command",
        "exec_command",
    ]
    .contains(&lower.as_str())
    {
        let first = subject.lines().next().unwrap_or(subject);
        // `&&`, `;` and a pipe end a step; a lone `&` is part of `2>&1`.
        let step = first
            .split("&&")
            .flat_map(|s| s.split([';', '|']))
            .map(str::trim)
            .find(|s| !s.is_empty() && !s.starts_with("cd ") && *s != "cd")
            .unwrap_or(first);
        let step = step.split("<<").next().unwrap_or(step).trim();
        return Some(format!("ran {}", one_line(step, 60)));
    }
    None
}

/// One observation found by [`search`].
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub observation: Recorded,
    /// The matching part of its text, the match marked with `[` `]`.
    pub snippet: String,
    pub score: f64,
}

/// Observations matching `query` in any folder, best first.
///
/// Every folder is searched: what one project needs was often seen in
/// another. Where it was seen only ranks it: `near` and below it first,
/// then folders sharing its parent, then the rest, and newer above older at
/// equal match.
pub fn search(
    conn: &Connection,
    query: &str,
    near: Option<&str>,
    limit: usize,
) -> Result<Vec<Found>> {
    // Each word once, as recall's own terms: a query carrying a whole reply
    // repeats its words, and every repeat is another pass over the index.
    let terms: Vec<String> = crate::recall::query_terms(query)
        .into_iter()
        .filter(|w| w.chars().count() >= 3)
        .map(|w| format!("\"{}\"", w.replace('"', "")))
        .collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    // Ordered by `rank`, which is bm25 worked out inside the index: ordered by
    // bm25() itself, every observation sharing a word with the query is read
    // from the table before the first is chosen.
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS}, observations_fts.rank,
                snippet(observations_fts, 1, '[', ']', '…', 16)
           FROM observations_fts JOIN observations o ON o.id = observations_fts.rowid
          WHERE observations_fts MATCH ?1
          ORDER BY observations_fts.rank LIMIT ?2"
    ))?;
    let pool = (limit * 8).max(40) as i64;
    let rows = stmt.query_map(params![terms.join(" OR "), pool], |r| {
        Ok((row(r)?, r.get::<_, f64>(10)?, r.get::<_, String>(11)?))
    })?;
    let near = near.map(folder_key);
    let parent = near
        .as_deref()
        .and_then(|n| n.rsplit_once('/').map(|(p, _)| p.to_string()));
    // How new an observation is, 0 to 1 over the time the stream covers: by
    // when it was seen, since history brought in later has the highest ids.
    let seconds = |sql: &str| -> Result<Option<i64>> {
        let at: Option<String> = conn.query_row(sql, [], |r| r.get(0))?;
        Ok(at.as_deref().and_then(crate::clock::unix_seconds))
    };
    let oldest = seconds("SELECT MIN(seen_at) FROM observations")?.unwrap_or(0);
    let span = (seconds("SELECT MAX(seen_at) FROM observations")?.unwrap_or(0) - oldest).max(1);
    let mut found: Vec<Found> = Vec::new();
    for got in rows {
        let (o, bm25, snippet) = got?;
        // bm25 is lower-is-better and negative; flip it.
        let mut score = -bm25;
        let at = |base: &str| o.folder == base || o.folder.starts_with(&format!("{base}/"));
        if near.as_deref().is_some_and(at) {
            score *= 2.0;
        } else if parent.as_deref().is_some_and(at) {
            score *= 1.4;
        }
        let at = crate::clock::unix_seconds(&o.seen_at).unwrap_or(oldest);
        score *= 1.0 + 0.3 * ((at - oldest) as f64 / span as f64);
        found.push(Found {
            observation: o,
            snippet: one_line(&snippet, 240),
            score,
        });
    }
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    found.truncate(limit);
    Ok(found)
}

/// `text` on one line, cut to `max` characters.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        let head: String = flat.chars().take(max).collect();
        format!("{head}…")
    } else {
        flat
    }
}

/// The one spelling of a folder: forward slashes, no trailing slash. A hook
/// sends `D:/w/crag`, the MCP bridge `D:\w\crag`; both are the same folder.
pub fn folder_key(folder: &str) -> String {
    folder.replace('\\', "/").trim_end_matches('/').to_string()
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Whether a file is one meant to last. A scratch file, a
/// temporary directory, a worktree, a harness's own transcripts and caches
/// are gone in days by design, and a note resting on one would read as
/// changed for no reason but cleanup.
pub fn durable(path: &str) -> bool {
    const PASSING: [&str; 11] = [
        "/temp/",
        "/tmp/",
        "/scratchpad/",
        "/appdata/local/temp/",
        "/.claude/projects/",
        "/.claude/worktrees/",
        "/worktrees/",
        "/node_modules/",
        "/target/",
        "/.git/",
        "/__pycache__/",
    ];
    let p = format!("/{}", folder_key(path).to_lowercase());
    if PASSING.iter().any(|s| p.contains(s)) {
        return false;
    }
    // Wherever this system keeps temporary files (macOS: /var/folders/../T).
    let temp = format!(
        "/{}/",
        folder_key(&std::env::temp_dir().to_string_lossy()).to_lowercase()
    );
    !p.starts_with(&temp) && !p.starts_with(&format!("/private{temp}"))
}

/// Where a file read through any checkout of a repository lasts: the
/// repository's main checkout and the path inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchored {
    /// The main checkout, also when the file was read in a worktree, so
    /// deleting a worktree after its branch is merged moves nothing.
    pub root: std::path::PathBuf,
    /// Repository-relative, forward slashes.
    pub rel: String,
}

impl Anchored {
    pub fn path(&self) -> std::path::PathBuf {
        self.root.join(&self.rel)
    }
}

/// The lasting identity of `path`, or `None` when it has none: not inside a
/// git repository, or a file the repository never committed and ignores
/// (scratch output, build artefacts). A note resting on such a file would
/// read as changed for no reason but cleanup, so it is given no check.
pub fn anchored(path: &str) -> Option<Anchored> {
    use crate::read::git::stdout;
    let file = std::path::Path::new(path);
    let dir = file.parent().filter(|d| d.is_dir())?;
    let top = std::path::PathBuf::from(stdout(&["rev-parse", "--show-toplevel"], dir)?.trim());
    let rel = crate::identity::relative_in_repo(file, Some(&top))?;
    let committed = stdout(&["log", "-1", "--format=%H", "--", &rel], &top)
        .is_some_and(|h| !h.trim().is_empty());
    let ignored = stdout(&["check-ignore", "-q", "--", &rel], &top).is_some();
    if !committed && (ignored || !file.is_file()) {
        return None;
    }
    // A worktree's common git dir is the main checkout's `.git`.
    let common = stdout(
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        &top,
    )
    .map(|c| std::path::PathBuf::from(c.trim()));
    let root = match common {
        Some(c) if c.file_name().is_some_and(|n| n == ".git") => {
            c.parent().map(std::path::Path::to_path_buf).unwrap_or(top)
        }
        _ => top,
    };
    Some(Anchored { root, rel })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_read_through_a_worktree_lasts_in_the_main_checkout() {
        let git = |args: &[&str], dir: &std::path::Path| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{args:?}"
            );
        };
        let base = std::env::temp_dir().join(format!("crag-anchor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let main = base.join("main");
        std::fs::create_dir_all(main.join("src")).unwrap();
        git(&["init", "-q"], &main);
        git(&["config", "user.email", "t@t"], &main);
        git(&["config", "user.name", "t"], &main);
        std::fs::write(main.join("src/a.rs"), "PORT = 8786").unwrap();
        std::fs::write(
            main.join(".gitignore"),
            "scratch/
",
        )
        .unwrap();
        git(&["add", "."], &main);
        git(&["commit", "-qm", "a"], &main);
        let wt = base.join("wt");
        git(&["worktree", "add", "-q", wt.to_str().unwrap()], &main);
        let got = anchored(wt.join("src/a.rs").to_str().unwrap()).unwrap();
        assert_eq!(got.rel, "src/a.rs");
        assert!(crate::paths::slash(&got.root).ends_with("/main"), "{got:?}");
        // An ignored scratch file has no lasting home.
        std::fs::create_dir_all(main.join("scratch")).unwrap();
        std::fs::write(main.join("scratch/x.py"), "PORT = 8786").unwrap();
        assert!(anchored(main.join("scratch/x.py").to_str().unwrap()).is_none());
        // Nor does a file outside any repository.
        std::fs::write(base.join("loose.txt"), "x").unwrap();
        assert!(anchored(base.join("loose.txt").to_str().unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    use crate::store::schema;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        schema::ensure(&conn).unwrap();
        conn
    }

    fn tool(folder: &str, text: &str) -> Observation {
        Observation {
            folder: folder.into(),
            project: Some("crag".into()),
            harness: Some("claude-code".into()),
            session_id: Some("s1".into()),
            seen: Seen::Tool,
            tool: Some("Read".into()),
            subject: Some("src/a.rs".into()),
            text: text.into(),
            said_by: None,
        }
    }

    #[test]
    fn an_observation_is_kept_as_seen_and_found_by_its_words() {
        let conn = ledger();
        let id = record(&conn, &tool("D:/w/crag", "the deadline is 7 Dec"))
            .unwrap()
            .unwrap();
        let got = recent(&conn, "D:/w/crag", 10).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, id);
        assert_eq!(got[0].text, "the deadline is 7 Dec");
        assert_eq!(got[0].seen, "tool");
        let hit: i64 = conn
            .query_row(
                "SELECT rowid FROM observations_fts WHERE observations_fts MATCH 'deadline'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hit, id);
    }

    #[test]
    fn a_line_with_a_credential_is_cut_and_the_rest_kept() {
        let conn = ledger();
        record(
            &conn,
            &tool("D:/w/crag", "host=db\nAKIAIOSFODNN7EXAMPLE\nport=5432"),
        )
        .unwrap();
        let text = &recent(&conn, "D:/w/crag", 1).unwrap()[0].text;
        assert!(
            text.contains("host=db") && text.contains("port=5432"),
            "{text}"
        );
        assert!(!text.contains("AKIA"), "{text}");
        assert!(text.contains("[redacted:"), "{text}");
    }

    #[test]
    fn a_long_result_keeps_its_head_and_says_how_much_was_cut() {
        let long = "x".repeat(TEXT_CAP + 50);
        let out = scrub_lines(&long, TEXT_CAP);
        assert!(out.ends_with("(+50 chars)"), "{}", &out[out.len() - 20..]);
    }

    #[test]
    fn nothing_to_keep_is_not_recorded() {
        let conn = ledger();
        let mut o = tool("D:/w/crag", "  ");
        o.subject = None;
        assert_eq!(record(&conn, &o).unwrap(), None);
        assert!(recent(&conn, "D:/w/crag", 10).unwrap().is_empty());
    }

    #[test]
    fn the_stream_of_a_folder_includes_what_was_seen_below_it_and_nothing_beside_it() {
        let conn = ledger();
        record(&conn, &tool("D:/w/crag", "top")).unwrap();
        record(&conn, &tool("D:/w/crag/crates/core", "below")).unwrap();
        record(&conn, &tool("D:/w/crag-ops", "beside")).unwrap();
        let got: Vec<String> = recent(&conn, "D:/w/crag/", 10)
            .unwrap()
            .into_iter()
            .map(|r| r.text)
            .collect();
        assert_eq!(got, vec!["below".to_string(), "top".to_string()]);
    }

    fn said(folder: &str, session: &str, text: &str) -> Observation {
        Observation {
            folder: folder.into(),
            project: None,
            harness: Some("claude-code".into()),
            session_id: Some(session.into()),
            seen: Seen::Message,
            tool: None,
            subject: None,
            text: text.into(),
            said_by: Some(OPERATOR.into()),
        }
    }

    /// A message its harness recorded as written by `by`, or by no one.
    fn written(folder: &str, session: &str, text: &str, by: Option<&str>) -> Observation {
        Observation {
            said_by: by.map(str::to_string),
            ..said(folder, session, text)
        }
    }

    #[test]
    fn only_what_the_harness_recorded_as_typed_is_the_operators_words() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "old", "fix the recap")).unwrap();
        record(
            &conn,
            &written(
                "D:/w/crag",
                "old",
                "<agent-message>done</agent-message>",
                Some("task-notification"),
            ),
        )
        .unwrap();
        record(
            &conn,
            &written(
                "D:/w/crag",
                "old",
                "This session is being continued",
                Some("compact-summary"),
            ),
        )
        .unwrap();
        record(
            &conn,
            &written(
                "D:/w/crag",
                "old",
                "from an agent that records no author",
                None,
            ),
        )
        .unwrap();
        record(&conn, &said("D:/w/crag", "new", "hi")).unwrap();
        let got = left_off(&conn, "D:/w/crag", Some("new")).unwrap().unwrap();
        assert_eq!(got.said, vec!["fix the recap"]);
        assert_eq!(
            got.unattributed,
            vec!["from an agent that records no author"]
        );
    }

    #[test]
    fn a_sessions_record_is_opened_whole_by_its_id_wherever_it_worked() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "s", "add observations")).unwrap();
        record(&conn, &did("D:/w/crag/crates", "s", "Bash", "cargo test")).unwrap();
        record(&conn, &said("D:/w/leyoda", "s", "and the brief")).unwrap();
        let got = session(&conn, "s").unwrap().unwrap();
        assert_eq!(got.said, vec!["add observations", "and the brief"]);
        assert_eq!(got.did, vec!["ran cargo test"]);
        assert_eq!(got.harness.as_deref(), Some("claude-code"));
        assert_eq!(session(&conn, "nobody").unwrap(), None);
    }

    fn did(folder: &str, session: &str, tool_: &str, subject: &str) -> Observation {
        Observation {
            session_id: Some(session.into()),
            tool: Some(tool_.into()),
            subject: Some(subject.into()),
            ..tool(folder, "output")
        }
    }

    #[test]
    fn a_new_session_is_told_where_the_last_one_stopped_though_it_never_ended() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "old", "add observations")).unwrap();
        record(&conn, &did("D:/w/crag", "old", "Edit", "src/observe.rs")).unwrap();
        record(
            &conn,
            &said("D:/w/crag", "old", "restart and then continue"),
        )
        .unwrap();
        record(&conn, &did("D:/w/crag/crates", "old", "Bash", "cargo test")).unwrap();
        // The window was closed here: nothing marks an end.
        record(&conn, &said("D:/w/crag", "new", "where were we")).unwrap();

        let got = left_off(&conn, "D:/w/crag", Some("new")).unwrap().unwrap();
        assert_eq!(got.session_id.as_deref(), Some("old"));
        assert_eq!(
            got.said,
            vec!["add observations", "restart and then continue"]
        );
        assert_eq!(got.did, vec!["edited observe.rs", "ran cargo test"]);
    }

    #[test]
    fn an_action_is_what_changed_and_a_command_is_its_first_real_step() {
        assert_eq!(
            action(Some("Edit"), Some("D:/w/crag/src/observe.rs")),
            Some("edited observe.rs".into())
        );
        assert_eq!(
            action(
                Some("Bash"),
                Some("cd D:/w/crag; cargo test -p crag 2>&1 | tail")
            ),
            Some("ran cargo test -p crag 2>&1".into())
        );
        assert_eq!(
            action(
                Some("Bash"),
                Some(
                    "python -I - <<'EOF'
print(1)
EOF"
                )
            ),
            Some("ran python -I -".into())
        );
        assert_eq!(
            action(Some("Read"), Some("src/a.rs")),
            None,
            "a read changed nothing"
        );
        assert_eq!(action(Some("Grep"), Some("fn main")), None);
    }

    #[test]
    fn a_session_already_under_way_is_not_told_again() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "old", "first")).unwrap();
        record(&conn, &said("D:/w/crag", "new", "one")).unwrap();
        record(&conn, &said("D:/w/crag", "new", "two")).unwrap();
        assert_eq!(left_off(&conn, "D:/w/crag", Some("new")).unwrap(), None);
    }

    #[test]
    fn work_in_another_folder_is_not_where_this_one_left_off() {
        let conn = ledger();
        record(&conn, &said("D:/w/leyoda", "old", "the brief")).unwrap();
        record(&conn, &said("D:/w/crag", "new", "hi")).unwrap();
        assert_eq!(left_off(&conn, "D:/w/crag", Some("new")).unwrap(), None);
    }

    #[test]
    fn search_reaches_every_folder_and_ranks_the_near_one_first() {
        let conn = ledger();
        record(&conn, &tool("D:/w/leyoda", "the loan deadline is 7 Dec")).unwrap();
        record(
            &conn,
            &tool("D:/w/crag", "the deadline for the release is 7 Dec"),
        )
        .unwrap();
        let got = search(&conn, "deadline 7 Dec", Some("D:/w/crag"), 5).unwrap();
        assert_eq!(got.len(), 2, "another folder's observation is still found");
        assert_eq!(got[0].observation.folder, "D:/w/crag");
        assert!(got[0].snippet.contains("[deadline]"), "{}", got[0].snippet);
        let elsewhere = search(&conn, "loan", Some("D:/w/crag"), 5).unwrap();
        assert_eq!(elsewhere[0].observation.folder, "D:/w/leyoda");
    }

    #[test]
    fn a_query_of_only_short_words_finds_nothing_rather_than_everything() {
        let conn = ledger();
        record(&conn, &tool("D:/w/crag", "a b c")).unwrap();
        assert!(search(&conn, "a b ?", None, 5).unwrap().is_empty());
    }

    #[test]
    fn a_folder_is_the_same_folder_however_its_slashes_lean() {
        let conn = ledger();
        record(&conn, &tool(r"D:\w\crag\", "seen through the bridge")).unwrap();
        assert_eq!(recent(&conn, "D:/w/crag", 5).unwrap().len(), 1);
        assert_eq!(
            recent(&conn, r"D:\w\crag", 5).unwrap()[0].folder,
            "D:/w/crag"
        );
    }

    #[test]
    fn a_folder_no_project_claims_is_still_recorded() {
        let conn = ledger();
        let mut o = tool("C:/Users/me/Downloads", "invoice total 120");
        o.project = None;
        assert!(record(&conn, &o).unwrap().is_some());
        assert_eq!(recent(&conn, "C:/Users/me/Downloads", 1).unwrap().len(), 1);
    }
}
