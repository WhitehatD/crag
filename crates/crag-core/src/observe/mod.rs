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

pub mod import;

use crate::read::redact::scan_content_secrets;
use crate::store::record::utcnow_iso;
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
}

impl Seen {
    pub fn as_str(self) -> &'static str {
        match self {
            Seen::Message => "message",
            Seen::Tool => "tool",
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
             (seen_at, folder, project, harness, session_id, seen, tool, subject, text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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
        ],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO observations_fts (rowid, subject, text) VALUES (?1, ?2, ?3)",
        params![id, subject.unwrap_or_default(), text],
    )?;
    Ok(Some(id))
}

/// The newest `limit` observations seen from `folder` or below it, newest
/// first: where work in that folder stands, whichever session or harness
/// saw it.
pub fn recent(conn: &Connection, folder: &str, limit: usize) -> Result<Vec<Recorded>> {
    let folder = folder_key(folder);
    let folder = folder.as_str();
    let mut stmt = conn.prepare(
        "SELECT id, seen_at, folder, project, session_id, seen, tool, subject, text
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
    "o.id, o.seen_at, o.folder, o.project, o.session_id, o.seen, o.tool, o.subject, o.text";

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
    })
}

/// Where work in a folder stopped: the last session that worked there, other
/// than the one asking, as its own record shows it. Sessions are closed, not
/// ended, so this is read from what was seen, never from a note someone had
/// to remember to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOff {
    pub session_id: Option<String>,
    pub harness: Option<String>,
    /// When that session last saw anything here.
    pub last_seen_at: String,
    /// The operator's last messages there, oldest first.
    pub said: Vec<String>,
    /// Its last distinct actions (tool and subject), oldest first.
    pub did: Vec<String>,
}

/// How many of the operator's last messages [`left_off`] keeps.
pub const SAID_KEPT: usize = 3;
/// How many distinct last actions [`left_off`] keeps.
pub const DID_KEPT: usize = 6;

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
          ORDER BY o.id DESC LIMIT 200"
    ))?;
    let rows: Vec<Recorded> = stmt
        .query_map(params![session, folder, below], row)?
        .collect::<rusqlite::Result<_>>()?;
    let mut said = Vec::new();
    let mut did: Vec<String> = Vec::new();
    for r in &rows {
        if r.seen == Seen::Message.as_str() {
            if said.len() < SAID_KEPT {
                said.push(one_line(&r.text, 200));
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
    did.reverse();
    Ok(Some(LeftOff {
        session_id: Some(session),
        harness,
        last_seen_at,
        said,
        did,
    }))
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
    let terms: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '.')
        .map(|w| w.trim_matches(|c| c == '.' || c == '-'))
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
        Ok((row(r)?, r.get::<_, f64>(9)?, r.get::<_, String>(10)?))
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

/// What a saved note was linked to: each name or number it states that an
/// observation showed, and the ones nothing seen shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evidence {
    /// `(name, observation id)`, one per name found, the newest showing it.
    pub linked: Vec<(String, i64)>,
    /// Names the note states that no observation looked at shows: the
    /// agent's own words, or something seen where crag was not attached.
    pub unseen: Vec<String>,
    /// How many observations were looked through. None means crag saw
    /// nothing there in the time, so `unseen` says nothing about the note.
    pub looked: i64,
}

/// How far back a note's evidence is looked for: what one stretch of work
/// saw. A name older than this is still found by [`search`]; it is just not
/// claimed as what this note was written from.
pub const EVIDENCE_DAYS: u64 = 3;

/// Link the names and numbers `note`'s story states to the observations that
/// show them ([`Evidence`]), and store the links. The agent cites nothing:
/// crag finds where each name was seen.
///
/// Looked for in what was seen from `folder` or below it in the last
/// [`EVIDENCE_DAYS`], else (no folder) anywhere in that time. A name is
/// matched as written, case-insensitively, in an observation's subject or
/// text.
pub fn link_evidence(
    conn: &Connection,
    note: i64,
    story: &str,
    folder: Option<&str>,
) -> Result<Evidence> {
    link_evidence_at(conn, note, story, folder, None)
}

/// [`link_evidence`] as of `as_of` (a note saved then), looking at what was
/// seen in the [`EVIDENCE_DAYS`] before it; now when `None`.
pub fn link_evidence_at(
    conn: &Connection,
    note: i64,
    story: &str,
    folder: Option<&str>,
    as_of: Option<&str>,
) -> Result<Evidence> {
    let (since, until) = window(as_of);
    // A date is not something a file can be re-read for, but a date the
    // agent wrote and never saw is exactly the slip worth saying back.
    let mut names = specific_names(story);
    for a in crate::ground::anchors(story) {
        if a.kind == crate::ground::AnchorKind::Date && !names.contains(&a.value) {
            names.push(a.value);
        }
    }
    let folder = folder.map(folder_key);
    let below = folder.as_deref().map(|f| format!("{}/%", escape_like(f)));
    let mut stmt = conn.prepare(
        "SELECT id FROM observations
          WHERE seen_at >= ?1 AND seen_at <= ?5
            AND (?2 IS NULL OR folder = ?2 OR folder LIKE ?3 ESCAPE '\\')
            AND (instr(lower(text), lower(?4)) > 0
                 OR instr(lower(COALESCE(subject, '')), lower(?4)) > 0)
          ORDER BY id DESC LIMIT 1",
    )?;
    let mut out = Evidence {
        looked: conn.query_row(
            "SELECT COUNT(*) FROM observations
              WHERE seen_at >= ?1 AND seen_at <= ?4
                AND (?2 IS NULL OR folder = ?2 OR folder LIKE ?3 ESCAPE '\\')",
            params![since, folder, below, until],
            |r| r.get(0),
        )?,
        ..Evidence::default()
    };
    if out.looked == 0 {
        return Ok(out);
    }
    for name in names {
        let hit: Option<i64> = stmt
            .query_row(params![since, folder, below, name, until], |r| r.get(0))
            .optional()?;
        match hit {
            Some(id) => out.linked.push((name, id)),
            None => out.unseen.push(name),
        }
    }
    let tx = conn.unchecked_transaction()?;
    for (name, obs) in &out.linked {
        tx.execute(
            "INSERT OR IGNORE INTO evidence (note_id, name, observation_id) VALUES (?1, ?2, ?3)",
            params![note, name, obs],
        )?;
    }
    tx.commit()?;
    Ok(out)
}

/// `[since, until]` for evidence: the [`EVIDENCE_DAYS`] up to `as_of`, or
/// up to now. Spelled as `seen_at` is, so they compare as text.
fn window(as_of: Option<&str>) -> (String, String) {
    match as_of {
        Some(t) => {
            let at = crate::clock::unix_seconds(t).unwrap_or(0);
            (iso_of(at - EVIDENCE_DAYS as i64 * 86_400), t.to_string())
        }
        None => (
            crate::store::record::utc_iso_days_ago(EVIDENCE_DAYS),
            "9999".to_string(),
        ),
    }
}

/// A unix time as `YYYY-MM-DDTHH:MM:SS`, UTC.
fn iso_of(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// The names in `story` specific enough to be evidence of something: a
/// path, a URL or host, a port, a key or env name, an identifier written
/// like code, a version, a commit, a number of three digits or more, or a
/// quoted literal carrying a digit or a symbol. Plain words, capitalised
/// words and dates are not: they are in everything.
pub fn specific_names(story: &str) -> Vec<String> {
    use crate::ground::AnchorKind as K;
    let mut out: Vec<String> = Vec::new();
    for a in crate::ground::anchors(story) {
        let v = a.value.trim().to_string();
        let n = v.chars().count();
        if !(4..=120).contains(&n) {
            continue;
        }
        let code_like = v.contains('_')
            || v.contains("::")
            || v.contains('/')
            || v.contains('.')
            || v.chars()
                .zip(v.chars().skip(1))
                .any(|(a, b)| a.is_lowercase() && b.is_uppercase());
        let digit = v.chars().any(|c| c.is_ascii_digit());
        let keep = match a.kind {
            K::Path | K::Url | K::Host | K::Port | K::Key | K::Env | K::Version | K::Commit => true,
            K::Identifier | K::Command => code_like,
            K::Number => v.chars().filter(char::is_ascii_digit).count() >= 3,
            K::Literal => digit || code_like,
            K::Date => false,
        };
        // A year is a date, whatever shape it was read as: two notes that
        // both say 2022 are not about the same thing.
        let year = v.len() == 4
            && (v.starts_with("19") || v.starts_with("20"))
            && v.chars().all(|c| c.is_ascii_digit());
        if keep && !year && !out.iter().any(|x| x.eq_ignore_ascii_case(&v)) {
            out.push(v);
        }
    }
    out
}

/// The tools whose subject is a file and whose result holds what that file
/// says: a read shows it, an edit or a write put it there.
pub const FILE_READS: [&str; 10] = [
    "Read",
    "read_file",
    "read",
    "view",
    "ReadFile",
    "Edit",
    "MultiEdit",
    "Write",
    "write_file",
    "replace",
];

/// Whether a file can be evidence: one meant to last. A scratch file, a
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
    !PASSING.iter().any(|s| p.contains(s))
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

/// A check crag derives for a note: `path` held `name` when the agent read
/// it before the note was saved, so `path` still containing `name` is what
/// the note was based on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derived {
    pub name: String,
    pub path: String,
    pub observation_id: i64,
}

/// The checks `story` can be given from what was read before it was saved:
/// for each specific name, the newest file read in `folder` within the
/// evidence window whose content held it. The agent writes nothing; a name
/// no file read showed gets no check.
pub fn derive(
    conn: &Connection,
    story: &str,
    folder: Option<&str>,
    as_of: Option<&str>,
) -> Result<Vec<Derived>> {
    let (since, until) = window(as_of);
    let folder = folder.map(folder_key);
    let below = folder.as_deref().map(|f| format!("{}/%", escape_like(f)));
    let tools = FILE_READS
        .iter()
        .map(|t| format!("'{t}'"))
        .collect::<Vec<_>>()
        .join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT id, subject FROM observations
          WHERE seen_at >= ?1 AND seen_at <= ?5
            AND (?2 IS NULL OR folder = ?2 OR folder LIKE ?3 ESCAPE '\\')
            AND tool IN ({tools}) AND subject IS NOT NULL
            AND instr(text, ?4) > 0
          ORDER BY id DESC LIMIT 1"
    ))?;
    let mut out: Vec<Derived> = Vec::new();
    for name in specific_names(story) {
        let hit: Option<(i64, String)> = stmt
            .query_row(params![since, folder, below, name, until], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((id, path)) = hit else { continue };
        if !durable(&path) {
            continue;
        }
        // A name that is part of the file's own path is not something the
        // file says: a read's result carries its path beside its text.
        if folder_key(&path).contains(&folder_key(&name)) {
            continue;
        }
        out.push(Derived {
            name,
            path,
            observation_id: id,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_specific_name_is_one_code_could_find_again() {
        let got = specific_names(
            "The daemon listens on port 8786 in crates/crag/src/daemon.rs via DAEMON_URL; \
             Marion said Tuesday. MCP is used. Released 2026-11-25. `observe::left_off` is new.",
        );
        for want in [
            "8786",
            "crates/crag/src/daemon.rs",
            "DAEMON_URL",
            "observe::left_off",
        ] {
            assert!(got.iter().any(|g| g == want), "{want}: {got:?}");
        }
        for not in ["Marion", "Tuesday", "MCP", "2026-11-25"] {
            assert!(!got.iter().any(|g| g == not), "{not}: {got:?}");
        }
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

    #[test]
    fn a_check_is_derived_from_the_file_read_that_showed_the_name() {
        let conn = ledger();
        let mut read = tool("D:/w/crag", "pub const PORT: u16 = 8786;");
        read.subject = Some("D:/w/crag/src/daemon.rs".into());
        let id = record(&conn, &read).unwrap().unwrap();
        // A command's output is not a file: no check from it.
        let mut ran = tool("D:/w/crag", "listening on 9999");
        ran.tool = Some("Bash".into());
        record(&conn, &ran).unwrap();
        let got = derive(
            &conn,
            "The daemon binds 8786, the logs say 9999.",
            Some("D:/w/crag"),
            None,
        )
        .unwrap();
        assert_eq!(
            got,
            vec![Derived {
                name: "8786".into(),
                path: "D:/w/crag/src/daemon.rs".into(),
                observation_id: id
            }]
        );
    }

    #[test]
    fn evidence_as_of_a_save_sees_only_what_was_read_shortly_before_it() {
        let conn = ledger();
        let mut read = tool("D:/w/crag", "PORT = 8786");
        read.subject = Some("D:/w/crag/a.rs".into());
        record_at(&conn, &read, "2026-10-01T10:00:00+00:00").unwrap();
        let at = |t: &str| {
            derive(&conn, "port 8786", Some("D:/w/crag"), Some(t))
                .unwrap()
                .len()
        };
        assert_eq!(at("2026-09-30T10:00:00+00:00"), 0, "before it was read");
        assert_eq!(at("2026-10-02T10:00:00+00:00"), 1);
        assert_eq!(at("2026-10-20T10:00:00+00:00"), 0, "past the window");
        assert_eq!(iso_of(0), "1970-01-01T00:00:00");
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
        }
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
    fn a_saved_note_is_linked_to_where_its_names_were_seen() {
        let conn = ledger();
        let seen = record(&conn, &did("D:/w/leyoda", "s", "Bash", "cat terms.txt"))
            .unwrap()
            .unwrap();
        conn.execute(
            "UPDATE observations SET text = 'the loan is due 2026-12-07, see 13-founder-loan/LEDGER.md' WHERE id = ?1",
            [seen],
        )
        .unwrap();
        let got = link_evidence(
            &conn,
            77,
            "The loan is due 2026-12-03 per `13-founder-loan/LEDGER.md`.",
            Some("D:/w/leyoda"),
        )
        .unwrap();
        assert_eq!(
            got.linked,
            vec![("13-founder-loan/LEDGER.md".to_string(), seen)]
        );
        assert_eq!(
            got.unseen,
            vec!["2026-12-03".to_string()],
            "the wrong date was never seen"
        );
        let stored: i64 = conn
            .query_row(
                "SELECT observation_id FROM evidence WHERE note_id = 77",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, seen);
        // Another folder's observations are not this note's evidence.
        let elsewhere = link_evidence(
            &conn,
            78,
            "See `13-founder-loan/LEDGER.md`.",
            Some("D:/w/crag"),
        )
        .unwrap();
        assert!(elsewhere.linked.is_empty(), "{elsewhere:?}");
        // Nothing was seen there at all: nothing is claimed unseen either.
        assert_eq!((elsewhere.looked, elsewhere.unseen.len()), (0, 0));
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
