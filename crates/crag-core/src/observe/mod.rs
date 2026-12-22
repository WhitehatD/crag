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
//! Unlike the tool log, nothing here is ever pruned. A row is written to
//! `observations`; once there are many it is packed, and then read and searched
//! where it is ([`crate::index::seen`]).

pub mod author;
pub mod backfill;
pub mod import;
mod left;

pub use left::{left_off, session, sessions_beginning, Depth, LeftOff, Open, Place};

use crate::index::seen::{self, newest, Row, Which};
use crate::read::redact::scan_content_secrets;
use crate::store::stamp::utcnow_iso;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::HashMap;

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

impl Observation {
    /// Whether there is nothing to keep: no text and no subject.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.subject.as_deref().is_none_or(|s| s.trim().is_empty())
    }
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

/// Append one observation, in one transaction; from then on it is found.
/// Returns its id, or `None` for an observation with nothing to keep.
pub fn record(conn: &Connection, o: &Observation) -> Result<Option<i64>> {
    record_at(conn, o, &utcnow_iso())
}

/// [`record`], stamped `seen_at` instead of now: how a transcript written
/// before crag was attached is brought into the stream at the time it was
/// seen.
pub fn record_at(conn: &Connection, o: &Observation, seen_at: &str) -> Result<Option<i64>> {
    crate::store::together(conn, |conn| insert(conn, o, seen_at))
}

/// One observation, inside the caller's transaction.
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
    if o.seen != Seen::Tool {
        seen::heard(conn)?;
    }
    Ok(Some(id))
}

/// The newest `limit` rows that are wanted, newest first.
fn some(conn: &Connection, which: &Which, limit: usize) -> Result<Vec<Row>> {
    let mut out = Vec::new();
    if limit > 0 {
        newest(conn, which, |r| {
            out.push(r);
            Ok(out.len() < limit)
        })?;
    }
    Ok(out)
}

/// The newest `limit` observations seen from `folder` or below it, newest
/// first: where work in that folder stands, whichever session or harness
/// saw it.
pub fn recent(conn: &Connection, folder: &str, limit: usize) -> Result<Vec<Row>> {
    let folder = folder_key(folder);
    let which = Which {
        under: Some(&folder),
        ..Default::default()
    };
    some(conn, &which, limit)
}

/// The last thing of its kind that was seen in `session`.
fn last(conn: &Connection, session: &str, seen: Seen) -> Result<Option<Row>> {
    let which = Which {
        session: Some(session),
        seen: Some(seen),
        ..Default::default()
    };
    Ok(some(conn, &which, 1)?.pop())
}

/// What the agent of `session` last replied, when it has.
pub fn last_reply(conn: &Connection, session: &str) -> Result<Option<String>> {
    Ok(last(conn, session, Seen::Reply)?.map(|r| r.text))
}

/// When `session` was last given a prompt, when it has been.
pub fn last_prompt_at(conn: &Connection, session: &str) -> Result<Option<String>> {
    Ok(last(conn, session, Seen::Message)?.map(|r| r.seen_at))
}

/// The folders `harness` was seen in since `since`, the last first, at most
/// `most`.
pub fn folders_of(
    conn: &Connection,
    harness: &str,
    since: &str,
    most: usize,
) -> Result<Vec<String>> {
    let seconds = |at: &str| crate::clock::unix_seconds(at).unwrap_or(0);
    let from = u32::try_from(seconds(since)).unwrap_or(0);
    let mut last: HashMap<String, i64> = seen::last_in_folders(conn, harness, from)?
        .into_iter()
        .map(|(folder, at)| (folder, i64::from(at)))
        .collect();
    let mut stmt = conn.prepare_cached(
        "SELECT folder, MAX(seen_at) FROM observations
          WHERE harness = ?1 AND seen_at > ?2 GROUP BY folder",
    )?;
    let mut waiting = stmt.query([harness, since])?;
    while let Some(r) = waiting.next()? {
        let at = seconds(&r.get::<_, String>(1)?);
        let known = last.entry(r.get(0)?).or_insert(at);
        *known = at.max(*known);
    }
    let mut out: Vec<(String, i64)> = last.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out.truncate(most);
    Ok(out.into_iter().map(|f| f.0).collect())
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
    use super::left::action;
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
    fn an_observation_is_kept_as_it_was_seen() {
        let conn = ledger();
        let id = record(&conn, &tool("D:/w/crag", "the deadline is 7 Dec"))
            .unwrap()
            .unwrap();
        let got = recent(&conn, "D:/w/crag", 10).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, id);
        assert_eq!(got[0].text, "the deadline is 7 Dec");
        assert_eq!(got[0].seen, "tool");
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
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        assert_eq!(got.said, vec!["add observations", "and the brief"]);
        assert_eq!(got.did, vec!["ran cargo test"]);
        assert_eq!(got.harness.as_deref(), Some("claude-code"));
        assert_eq!(session(&conn, "nobody", None, Depth::WHOLE).unwrap(), None);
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
