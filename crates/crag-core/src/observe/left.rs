//! Where a session left its work: what it was last asked, what it last
//! answered, what it did, and where. Sessions are closed, not ended, so this is
//! read from what was seen, never from a note someone had to remember to write.

use super::{folder_key, one_line, some, Seen, OPERATOR};
use crate::files::disk::Disk;
use crate::files::named;
use crate::index::seen::{Row, Which};
use crate::read::checkout::Checkout;
use anyhow::Result;
use rusqlite::Connection;

/// A session as its own record shows it.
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
    /// The last of all these messages, whoever it is by.
    pub asked: Option<String>,
    /// What the agent last answered, whole, the last first. More than one where
    /// the last is only a few words: a usage limit, an error, "Done.".
    pub replied: Vec<String>,
    /// Its last message came after all of them: nothing it answered was seen.
    pub unanswered: bool,
    /// Its last distinct actions (tool and subject), oldest first.
    pub did: Vec<String>,
    /// The files it changed and the folders it ran commands in, whole, the last
    /// first.
    pub places: Vec<Place>,
    /// What it had put in the background and nobody saw end, the last first.
    /// Known to whoever knows how the harness says so, and filled in there.
    pub running: Vec<String>,
    /// What git says now of the checkouts among `places`, filled in by whoever
    /// may ask it.
    pub open: Vec<Open>,
}

/// A place a session worked in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    pub path: String,
    /// It is a file that was changed; else a folder a command ran in.
    pub changed: bool,
}

/// One place where work is, as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Open {
    /// The folder of a checkout, or a file in none.
    pub at: String,
    /// What git says of it. `None` for a file in no repository, and where nothing
    /// could be read.
    pub git: Option<Checkout>,
    /// Nothing could be read there: the folder is not there now, or is another
    /// machine's.
    pub unread: bool,
    /// Git was asked, and did not answer in time.
    pub late: bool,
    /// The files the session last changed in it, by name.
    pub changed: Vec<String>,
}

/// How many of a session's last messages [`session`] keeps, of each kind.
pub const SAID_KEPT: usize = 10;
/// How many distinct last actions [`session`] keeps.
pub const DID_KEPT: usize = 15;
/// How many places.
const PLACES_KEPT: usize = 24;
/// How many answers.
const REPLIES_KEPT: usize = 2;

/// An answer of fewer characters than this says too little to be the only one.
/// Of 2,789 answers of real sessions a tenth have fewer than 490, and what a
/// harness says in the agent's place (a limit, an error) has nearly always fewer
/// than this.
const FEW_WORDS: usize = 200;

/// How far back a session is read.
#[derive(Debug, Clone, Copy)]
pub struct Depth {
    /// The most rows that are read for what it did.
    rows: usize,
    /// The most messages looked at for the last of each kind, and the most answers
    /// for one that says enough. Each may stand in a packed block of its own.
    messages: usize,
    replies: usize,
}

impl Depth {
    /// All an agent is told that asks for a session.
    pub const WHOLE: Depth = Depth {
        rows: 400,
        messages: 40,
        replies: 8,
    };
    /// Where it stood last, for a prompt somebody waits for.
    pub const LAST: Depth = Depth {
        rows: 120,
        messages: 12,
        replies: 4,
    };
}

/// [`LeftOff`] for `folder`, as the session `asking` would be told it: the last
/// session that worked there, other than the one asking.
///
/// `None` when `asking` has already seen something besides its first prompt
/// (it is not starting, so it already knows), or when no other session ever
/// worked in this folder or below it.
pub fn left_off(conn: &Connection, folder: &str, asking: Option<&str>) -> Result<Option<LeftOff>> {
    if let Some(s) = asking {
        let of = Which {
            session: Some(s),
            ..Default::default()
        };
        if some(conn, &of, 2)?.len() > 1 {
            return Ok(None);
        }
    }
    let folder = folder_key(folder);
    // A session the harness gave no id cannot be told apart from another,
    // and from the one asking: it never counts as "the last one".
    let another = Which {
        under: Some(&folder),
        not_session: Some(asking.unwrap_or_default()),
        ..Default::default()
    };
    match some(conn, &another, 1)?.pop().and_then(|r| r.session_id) {
        Some(last) => session(conn, &last, None, Depth::WHOLE),
        None => Ok(None),
    }
}

/// One session's record, wherever it worked. `None` for a session the stream
/// holds nothing of. `home` is what `~` stands for in its commands.
pub fn session(
    conn: &Connection,
    id: &str,
    home: Option<&str>,
    depth: Depth,
) -> Result<Option<LeftOff>> {
    let of = |seen| Which {
        session: Some(id),
        seen,
        ..Default::default()
    };
    let rows = some(conn, &of(None), depth.rows)?;
    let Some(newest) = rows.first() else {
        return Ok(None);
    };
    let mut out = LeftOff {
        session_id: Some(id.to_string()),
        harness: newest.harness.clone(),
        last_seen_at: newest.seen_at.clone(),
        ..Default::default()
    };
    out.did_and_where(&rows, home);
    // A turn can be longer than the rows read, so what was said is asked for by
    // itself.
    let asked = out.said_by_whom(&some(conn, &of(Some(Seen::Message)), depth.messages)?);
    let replies = some(conn, &of(Some(Seen::Reply)), depth.replies)?;
    let answered = replies.first().map(|r| r.id);
    out.unanswered = asked > answered;
    out.replied = telling(replies);
    Ok(Some(out))
}

/// The ids of the sessions whose id begins with `start`, at most `most`: an agent
/// that was shown one often gives back its first few characters.
pub fn sessions_beginning(conn: &Connection, start: &str, most: usize) -> Result<Vec<String>> {
    // Every character an id has sorts before the last there is.
    let mut stmt = conn.prepare_cached(
        "SELECT session FROM session_now WHERE session >= ?1 AND session < ?1 || ?2
         UNION SELECT session_uuid FROM session_meta
                WHERE session_uuid >= ?1 AND session_uuid < ?1 || ?2
         LIMIT ?3",
    )?;
    let ids = stmt.query_map(rusqlite::params![start, "\u{10FFFF}", most as i64], |r| {
        r.get(0)
    })?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// The last answers, from the last back to the first that says enough: one, or
/// two where the last is only a few words.
fn telling(replies: Vec<Row>) -> Vec<String> {
    let full = |r: &Row| r.text.chars().count() >= FEW_WORDS;
    let enough = replies.iter().position(full).unwrap_or(0);
    let mut out: Vec<String> = Vec::new();
    for (i, r) in replies.into_iter().enumerate() {
        // Between the last and the one that says enough, others may say as little.
        if i == 0 || i == enough {
            out.push(r.text);
        }
    }
    out.truncate(REPLIES_KEPT);
    out
}

impl LeftOff {
    /// Its messages, from `rows`, newest first. A message goes by who the harness
    /// recorded as saying it: the operator's own words, a message of no recorded
    /// author, or a harness's own turn, which is left out. So is a notice of its own that
    /// it has not said the author of yet: the session ended before that turn did. The number
    /// of the last.
    fn said_by_whom(&mut self, rows: &[Row]) -> Option<i64> {
        let mut last = None;
        for r in rows {
            let kept = match r.said_by.as_deref() {
                Some(OPERATOR) => &mut self.said,
                None if crate::keep::is_notice(&r.text) => continue,
                None => &mut self.unattributed,
                Some(_) => continue,
            };
            let text = one_line(&r.text, 200);
            if last.is_none() {
                (last, self.asked) = (Some(r.id), Some(text.clone()));
            }
            if kept.len() < SAID_KEPT {
                kept.push(text);
            }
        }
        self.said.reverse();
        self.unattributed.reverse();
        last
    }

    /// What it did, and where, from `rows`, newest first.
    fn did_and_where(&mut self, rows: &[Row], home: Option<&str>) {
        for r in rows.iter().filter(|r| r.seen == Seen::Tool.as_str()) {
            let Some(act) = Act::of(r.tool.as_deref(), r.subject.as_deref()) else {
                continue;
            };
            let said = act.said();
            if self.did.len() < DID_KEPT && !self.did.contains(&said) {
                self.did.push(said);
            }
            let place = act.place(&r.folder, home);
            let new = place.filter(|p| self.places.len() < PLACES_KEPT && !self.places.contains(p));
            self.places.extend(new);
        }
        self.did.reverse();
    }
}

/// What one tool call did, for a call that did something. A read or a search
/// changed nothing and says nothing about where work stood.
enum Act<'a> {
    /// The file it was given, or, for a patch, all of its files with a space
    /// between them.
    Changed(&'a str, bool),
    Ran(&'a str),
    /// Another agent, or a script of them, was given work: what it was called.
    Handed(String),
}

/// The tools that change the file they are given, by the names harnesses have for
/// them, in lower case.
const CHANGE: [&str; 17] = [
    "edit",
    "write",
    "apply_patch",
    "multiedit",
    "multi_edit",
    "notebookedit",
    "notebook_edit",
    "editnotebook",
    "replace",
    "write_file",
    "search_replace",
    "strreplace",
    "str_replace",
    "fs_write",
    "fs_append",
    "create",
    "afterfileedit",
];

/// The tools that run a command.
const RUN: [&str; 7] = [
    "bash",
    "shell",
    "powershell",
    "run_shell_command",
    "exec_command",
    "execute",
    "terminal",
];

/// The tools that give work to another agent, and what they call the few words
/// that say what it is.
const HAND: [&str; 4] = ["agent", "task", "workflow", "spawn_agent"];
const WHAT: [&str; 3] = ["description", "name", "title"];

impl Act<'_> {
    fn of<'a>(tool: Option<&str>, subject: Option<&'a str>) -> Option<Act<'a>> {
        let subject = subject.map(str::trim).filter(|s| !s.is_empty())?;
        let tool = tool?.to_lowercase();
        // A call nobody could say the file of is kept as its arguments.
        if CHANGE.contains(&&*tool) && !subject.starts_with('{') {
            return Some(Act::Changed(subject, tool == "apply_patch"));
        }
        if RUN.contains(&&*tool) {
            return Some(Act::Ran(subject));
        }
        if HAND.contains(&&*tool) {
            return WHAT
                .iter()
                .find_map(|name| named::argument(subject, name))
                .map(Act::Handed);
        }
        None
    }

    /// Said the way a person would list it.
    ///
    /// A command is its first real step: a leading `cd <dir>` is where it ran,
    /// not what it did, and a heredoc or a second line is cut.
    fn said(&self) -> String {
        match self {
            Act::Changed(subject, _) => {
                let file = subject.rsplit(['/', '\\']).next().unwrap_or(subject);
                format!("edited {}", one_line(file, 60))
            }
            Act::Ran(subject) => {
                let first = subject.lines().next().unwrap_or(subject);
                // `&&`, `;` and a pipe end a step; a lone `&` is part of `2>&1`.
                let step = first
                    .split("&&")
                    .flat_map(|s| s.split([';', '|']))
                    .map(str::trim)
                    .find(|s| !s.is_empty() && !s.starts_with("cd ") && *s != "cd")
                    .unwrap_or(first);
                let step = step.split("<<").next().unwrap_or(step).trim();
                format!("ran {}", one_line(step, 60))
            }
            Act::Handed(what) => format!("handed over: {}", one_line(what, 60)),
        }
    }

    /// Where it was done, for a call made in `folder`: nothing for a command that
    /// ran right there.
    fn place(&self, folder: &str, home: Option<&str>) -> Option<Place> {
        let (path, changed) = match self {
            Act::Changed(files, patch) => {
                let first = files.split(' ').next().unwrap_or(files);
                let one = *patch && !Disk::default().is_file(&named::full(files, folder));
                let file = if one { first } else { files };
                (named::full(file, folder), true)
            }
            Act::Ran(subject) => (named::run_in(subject, folder, home)?, false),
            Act::Handed(_) => return None,
        };
        let is_new = changed || path != folder_key(folder);
        is_new.then_some(Place { path, changed })
    }
}

#[cfg(test)]
pub(super) fn action(tool: Option<&str>, subject: Option<&str>) -> Option<String> {
    Act::of(tool, subject).map(|a| a.said())
}

#[cfg(test)]
mod tests {
    use super::super::{record_at, Observation};
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    /// A session, a moment a line: who or which tool, and what.
    fn lived(conn: &Connection, id: &str, moments: &[(&str, &str)]) {
        for (n, (who, what)) in moments.iter().enumerate() {
            let seen = match *who {
                "asked" | "typed" | "notice" => Seen::Message,
                "answered" => Seen::Reply,
                _ => Seen::Tool,
            };
            let a_tool = seen == Seen::Tool;
            let by = match *who {
                "asked" => Some(OPERATOR.to_string()),
                "notice" => Some("task-notification".to_string()),
                _ => None,
            };
            let o = Observation {
                folder: "/w/shop".into(),
                project: None,
                harness: Some("claude-code".into()),
                session_id: Some(id.into()),
                seen,
                tool: a_tool.then(|| who.to_string()),
                subject: a_tool.then(|| what.to_string()),
                text: what.to_string(),
                said_by: by,
            };
            record_at(conn, &o, &format!("2026-01-01T00:{:02}:00Z", n % 60)).unwrap();
        }
    }

    #[test]
    fn a_session_is_known_by_its_last_answer_that_says_something() {
        let conn = ledger();
        let long = format!(
            "The booking page is live. {}",
            "It was checked. ".repeat(20)
        );
        lived(
            &conn,
            "s",
            &[
                ("asked", "make the booking page"),
                ("answered", &long),
                ("asked", "now the links"),
                ("answered", "On it."),
                ("asked", "and?"),
                ("answered", "You've hit your limit"),
            ],
        );
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        assert_eq!(got.replied, ["You've hit your limit", long.trim()]);
        assert!(!got.unanswered);

        lived(
            &conn,
            "s",
            &[("asked", "go on"), ("Bash", "npm test"), ("notice", "done")],
        );
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        assert!(got.unanswered, "what was asked last has no answer");
        assert_eq!(got.asked.as_deref(), Some("go on"));
        // One nobody signed yet, because the turn never ended, is the last too.
        lived(&conn, "s", &[("typed", "and the links")]);
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        assert_eq!(got.asked.as_deref(), Some("and the links"));
        assert_eq!(got.said.last().unwrap(), "go on");
        // But a notice says itself that nobody typed it.
        let notice = "<task-notification>
<summary>Build done</summary>
</task-notification>";
        lived(&conn, "s", &[("typed", notice)]);
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        assert_eq!(got.asked.as_deref(), Some("and the links"));
        assert_eq!(got.unattributed, ["and the links"]);

        lived(&conn, "short", &[("asked", "hi"), ("answered", "Hello.")]);
        let got = session(&conn, "short", None, Depth::WHOLE)
            .unwrap()
            .unwrap();
        assert_eq!(got.replied, ["Hello."], "all it ever said");
    }

    #[test]
    fn the_last_answer_is_found_behind_a_turn_of_any_length() {
        let conn = ledger();
        let mut moments = vec![("asked", "count"), ("answered", "One. Two.")];
        moments.push(("asked", "again"));
        moments.extend(std::iter::repeat_n(
            ("Bash", "npm test"),
            Depth::WHOLE.rows + 20,
        ));
        lived(&conn, "s", &moments);
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        assert_eq!(got.replied, ["One. Two."]);
        assert_eq!(got.said, ["count", "again"]);
        assert!(got.unanswered);
    }

    #[test]
    fn where_it_worked_is_the_files_it_changed_and_the_folders_it_went_to() {
        let conn = ledger();
        lived(
            &conn,
            "s",
            &[
                ("Read", "/w/shop/a.rs"),
                ("Bash", "npm test"),
                ("Bash", "cd /w/shop-links && git status"),
                ("Bash", "git -C ../notes log"),
                ("Edit", "/w/shop-links/src/link.rs"),
                ("Edit", "/w/shop-links/src/link.rs"),
                ("search_replace", "src/cart.rs"),
                (
                    "Agent",
                    r#"{"description":"Check the links","prompt":"a \"long\" one"}"#,
                ),
            ],
        );
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        let places: Vec<(&str, bool)> = got.places.iter().map(|p| (&*p.path, p.changed)).collect();
        assert_eq!(
            places,
            [
                ("/w/shop/src/cart.rs", true),
                ("/w/shop-links/src/link.rs", true),
                ("/w/notes", false),
                ("/w/shop-links", false),
            ]
        );
        assert_eq!(got.did.last().unwrap(), "handed over: Check the links");
    }

    #[test]
    fn a_session_is_found_by_the_start_of_its_id() {
        let conn = ledger();
        for id in ["aa70-1", "aa70-2", "ab"] {
            let now = crate::session::Now {
                session: id.into(),
                folder: "/w".into(),
                ..Default::default()
            };
            crate::session::write(&conn, &now).unwrap();
        }
        let begin = |s: &str| sessions_beginning(&conn, s, 3).unwrap();
        assert_eq!(begin("aa70-1"), ["aa70-1"]);
        assert_eq!(begin("ab"), ["ab"]);
        assert_eq!(begin("aa").len(), 2);
        assert!(begin("%").is_empty() && begin("zz").is_empty());
    }
}
