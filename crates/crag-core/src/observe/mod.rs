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
pub mod import;
pub mod passages;

use crate::read::redact::scan_content_secrets;
use crate::store::stamp::utcnow_iso;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

/// The most characters of one observation's text that are kept. A tool
/// result past it, a whole file read or a long build log, keeps its head and
/// says how much was cut.
pub const TEXT_CAP: usize = 12_000;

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

/// Whether the person wrote that they want to be asked first about a note, or no longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskedMeFirst {
    /// In this message.
    Yes(i64),
    /// Somebody did, and the harness has not said yet who.
    Unclear,
    /// They wrote it, and it was for this other note.
    Used(i64),
    No,
}

/// How many of the last messages of a person are looked at.
const LAST_TYPED: usize = 2;

/// Looks for the words of [`crate::words::ask_words`] in the last two messages a person
/// typed: in `session` of `harness`, or in any of its sessions of the last day. Only what
/// the harness says a person typed counts, whatever a message says of itself: a file the
/// agent read, a notice and a message from another agent can all hold the words.
///
/// An agent says which note it is for, so a sentence is good for the notes it names, or
/// for one when it names none. Otherwise what a person said about one thing would do for
/// everything there is. What they said last about note `note` is what counts for it.
pub fn asked_me_first(
    conn: &Connection,
    harness: &str,
    session: Option<&str>,
    note: i64,
    first: bool,
) -> Result<AskedMeFirst> {
    let by = match session {
        Some(_) => "session_id = ?2",
        None => "session_id IS NOT NULL AND seen_at >= ?2",
    };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT session_id, said_by, text, id FROM observations
          WHERE seen = 'message' AND harness = ?1 AND {by}
            AND (said_by IS NULL OR said_by = ?3) ORDER BY id DESC"
    ))?;
    let since = crate::store::stamp::utc_iso_days_ago(1);
    let mut rows = stmt.query(params![harness, session.unwrap_or(&since), OPERATOR])?;
    let mut typed: std::collections::HashMap<String, usize> = Default::default();
    let mut found = AskedMeFirst::No;
    while let Some(row) = rows.next()? {
        let count = typed.entry(row.get(0)?).or_default();
        if *count == LAST_TYPED {
            if session.is_some() {
                break;
            }
            continue;
        }
        let is_typed = row.get::<_, Option<String>>(1)?.is_some();
        *count += usize::from(is_typed);
        let message = row.get(3)?;
        let said = crate::words::asks_in(&row.get::<_, String>(2)?);
        if said.is_empty() {
            continue;
        }
        let served = served_by(conn, message)?;
        if served.contains(&(note, !first)) {
            // What was said before that about this note is over.
            break;
        }
        let said: Vec<_> = said
            .into_iter()
            .filter(|said| said.first == first)
            .collect();
        let is_named = |note: &i64| said.iter().any(|said| said.about.contains(note));
        let open = said.iter().filter(|said| said.about.is_empty()).count();
        let others = served
            .iter()
            .filter(|(other, of)| *of == first && *other != note && !is_named(other));
        let others: Vec<i64> = others.map(|(other, _)| *other).collect();
        let named = || said.iter().find_map(|said| said.about.first());
        if is_named(&note) || others.len() < open {
            if is_typed {
                return Ok(AskedMeFirst::Yes(message));
            }
            found = AskedMeFirst::Unclear;
        } else if let (Some(other), AskedMeFirst::No) = (others.first().or_else(named), found) {
            found = AskedMeFirst::Used(*other);
        }
    }
    Ok(found)
}

/// The notes a message was taken to be about, each with whether it set the mark.
fn served_by(conn: &Connection, message: i64) -> Result<Vec<(i64, bool)>> {
    let mut stmt =
        conn.prepare_cached("SELECT note_id, first FROM asks_said WHERE message = ?1")?;
    let served = stmt.query_map([message], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(served.collect::<rusqlite::Result<_>>()?)
}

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
    let tx = conn.unchecked_transaction()?;
    let id = insert(&tx, o, seen_at)?;
    tx.commit()?;
    Ok(id)
}

/// The two inserts of one observation, inside the caller's transaction.
pub(crate) fn insert(conn: &Connection, o: &Observation, seen_at: &str) -> Result<Option<i64>> {
    if o.is_empty() || o.folder.trim().is_empty() {
        return Ok(None);
    }
    let text = scrub_lines(&o.text, TEXT_CAP);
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
    conn.execute(
        "INSERT INTO observations_fts (rowid, subject, text) VALUES (?1, ?2, ?3)",
        params![id, subject.unwrap_or_default(), text],
    )?;
    passages::extend(conn, id, o, &text, seen_at)?;
    Ok(Some(id))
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
          ORDER BY id DESC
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
    // and from the one asking: it never counts as "the last one".
    let last = conn
        .query_row(
            "SELECT session_id, harness, seen_at FROM observations
              WHERE (folder = ?1 OR folder LIKE ?2 ESCAPE '\\')
                AND session_id IS NOT NULL AND session_id IS NOT ?3
              ORDER BY id DESC LIMIT 1",
            params![folder, below, asking],
            |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((session, harness, last_seen_at)) = last else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM observations o
          WHERE o.session_id = ?1 AND (o.folder = ?2 OR o.folder LIKE ?3 ESCAPE '\\')
          ORDER BY o.id DESC LIMIT 400"
    ))?;
    let rows: Vec<Recorded> = stmt
        .query_map(params![session, folder, below], row)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(told(session, harness, last_seen_at, &rows)))
}

/// One session's record, wherever it worked: what was said there and its
/// last actions. `None` for a session the stream holds nothing of. This is
/// what [`left_off`] points a new session to, opened whole.
pub fn session(conn: &Connection, session_id: &str) -> Result<Option<LeftOff>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS}, o.harness FROM observations o
          WHERE o.session_id = ?1 ORDER BY o.id DESC LIMIT 400"
    ))?;
    let rows: Vec<(Recorded, Option<String>)> = stmt
        .query_map([session_id], |r| Ok((row(r)?, r.get(10)?)))?
        .collect::<rusqlite::Result<_>>()?;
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
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS}, bm25(observations_fts),
                snippet(observations_fts, 1, '[', ']', '…', 16)
           FROM observations_fts JOIN observations o ON o.id = observations_fts.rowid
          WHERE observations_fts MATCH ?1
          ORDER BY bm25(observations_fts) LIMIT ?2"
    ))?;
    let pool = (limit * 8).max(40) as i64;
    let rows = stmt.query_map(params![terms.join(" OR "), pool], |r| {
        Ok((row(r)?, r.get::<_, f64>(10)?, r.get::<_, String>(11)?))
    })?;
    let near = near.map(folder_key);
    let parent = near
        .as_deref()
        .and_then(|n| n.rsplit_once('/').map(|(p, _)| p.to_string()));
    let newest = conn
        .query_row("SELECT COALESCE(MAX(id), 1) FROM observations", [], |r| {
            r.get::<_, i64>(0)
        })?
        .max(1) as f64;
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
        score *= 1.0 + 0.3 * (o.id as f64 / newest);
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

    /// Only what a person typed, only lately, and only where they are asked about.
    #[test]
    fn ask_me_first_counts_in_the_last_two_messages_a_person_typed() {
        use AskedMeFirst::*;
        const ASK: &str = "Prices include tax. Ask me first before anyone changes this.";
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let says = |session: &str, text: &str, by: Option<&str>| {
            let said = Observation {
                folder: "D:/w".into(),
                project: None,
                harness: Some("codex".into()),
                session_id: Some(session.into()),
                seen: Seen::Message,
                tool: None,
                subject: None,
                text: text.into(),
                said_by: by.map(str::to_string),
            };
            record(&conn, &said).unwrap();
        };
        let found = |session| asked_me_first(&conn, "codex", session, 1, true).unwrap();
        let is_yes = |session| matches!(found(session), Yes(_));
        assert_eq!(found(None), No);
        // A notice, a file, and another agent can all hold the words.
        says("s1", ASK, Some("task-notification"));
        says("s1", ASK, Some("peer"));
        assert_eq!((found(None), found(Some("s1"))), (No, No));
        says("s2", ASK, None);
        assert_eq!(found(None), Unclear);
        says("s1", ASK, Some(OPERATOR));
        assert!(is_yes(None) && is_yes(Some("s1")));
        assert_eq!(found(Some("s2")), Unclear);
        assert_eq!(found(Some("s3")), No);
        let elsewhere = asked_me_first(&conn, "claude-code", None, 1, true).unwrap();
        assert_eq!(elsewhere, No);
        // One more message of theirs does not take it away, and two do.
        says("s1", "and use whole cents", Some(OPERATOR));
        says("s1", ASK, Some("task-notification"));
        assert!(is_yes(Some("s1")));
        says("s1", "thanks", Some(OPERATOR));
        assert_eq!(found(Some("s1")), No);
        // Somewhere it was said more than a day ago.
        says("s4", ASK, Some(OPERATOR));
        let old = "UPDATE observations SET seen_at = '2026-01-01T00:00:00.000000+00:00'
                    WHERE session_id = 's4'";
        conn.execute(old, []).unwrap();
        assert!(found(None) == Unclear && is_yes(Some("s4")));
    }

    /// An agent says which note a sentence was for. So it is good for one, or for those it
    /// names, and what was said last about a note is what counts for it.
    #[test]
    fn a_sentence_is_good_for_one_note_and_for_what_it_says() {
        use AskedMeFirst::*;
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let says = |text: &str| {
            let said = Observation {
                folder: "D:/w".into(),
                project: None,
                harness: Some("codex".into()),
                session_id: Some("s1".into()),
                seen: Seen::Message,
                tool: None,
                subject: None,
                text: text.into(),
                said_by: Some(OPERATOR.into()),
            };
            record(&conn, &said).unwrap();
        };
        let found = |note, first| asked_me_first(&conn, "codex", Some("s1"), note, first).unwrap();
        // What the daemon does once it takes a sentence for a note.
        let takes = |note: i64, first: bool| match found(note, first) {
            Yes(message) => {
                let sql = "INSERT OR REPLACE INTO asks_said VALUES (?1, ?2, ?3)";
                conn.execute(sql, params![message, note, first]).unwrap();
                true
            }
            _ => false,
        };
        says("Prices include tax. Ask me first before anyone changes this.");
        assert_eq!(found(1, false), No, "it ends nothing");
        assert!(takes(1, true) && takes(1, true), "one note, however often");
        assert_eq!(found(2, true), Used(1));
        // Another sentence is another note, and one that names some is good for those.
        says("Ask me first about #2 and #3. Also ask me first about the cart.");
        assert!(takes(2, true) && takes(3, true) && takes(4, true));
        assert_eq!(found(5, true), Used(4));
        // She takes one back. The sentence from before does not set it again.
        says("OK, stop asking me first about #2");
        assert!(takes(2, false));
        assert_eq!((found(2, true), found(3, false)), (No, Used(2)));
        says("No, do ask me first about #2");
        assert!(takes(2, true));
        assert_eq!(found(2, false), No);
    }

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
