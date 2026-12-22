//! Which pieces of old sessions are worth reading. A pure function of what the
//! sessions saw.
//!
//! A piece is one thing the person typed, with the end of the answer it replied
//! to and the start of the answer it got. What counts for a piece are facts that
//! hold in any language: it replied to a question, it came right after a file was
//! changed, its rarer words come back in other sessions. A few English phrases
//! only add to that.
//!
//! What a session took from outside can carry instructions: a web page, somebody
//! else's file, the reply of a service. Results of tools are never shown. An
//! answer is left out when its turn used anything but the tool's own ways to read,
//! change and run what is in the session's folder ([`Use`]). A tool that is not
//! known counts as outside.

use super::{is_typed, may_read, DAYS, SESSIONS};
use crate::observe::{Row, Seen, OPERATOR};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A session with something in the last hour may still be going on: the one that
/// asks for the first notes is.
pub const STILL_OPEN: u64 = 3_600_000_000;
/// A command counts as how things are run here when this many sessions ran it.
const RAN_IN: usize = 3;
/// The most commands shown of one project.
const COMMANDS: usize = 12;
/// A first line this many sessions began with was sent by a script.
const SCRIPTED: usize = 3;

/// One thing to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Something the person typed.
    Said {
        typed: i64,
        /// The answer it replied to.
        before: Option<i64>,
        /// The answer it got.
        after: Option<i64>,
    },
    /// A command that ran in `sessions` sessions, `last` the latest of them.
    Ran { last: i64, sessions: usize },
}

impl Piece {
    /// The observation a note that names this piece rests on.
    pub fn rests_on(&self) -> i64 {
        match self {
            Piece::Said { typed, .. } => *typed,
            Piece::Ran { last, .. } => *last,
        }
    }
}

/// What a reading reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    /// The sessions it covers, the newest first: these, whether or not a piece
    /// of each was chosen, are never read again.
    pub sessions: Vec<String>,
    /// When the oldest of them was last seen, in microseconds.
    pub since: u64,
    /// By project, and in each the newest first. So a note that is written first
    /// has the newest value.
    pub pieces: Vec<Piece>,
}

/// The project a row counts to: its project, or its folder when it has none.
fn group(row: &Row) -> &str {
    row.project.as_deref().unwrap_or(&row.folder)
}

/// Chooses from `sessions`, each the rows of one session in the order they were
/// seen. `taken` are those another reading has. `room` is how many bytes there
/// are for the pieces, and `size` how many one takes.
pub fn choose(
    sessions: &[Vec<Row>],
    taken: &HashSet<String>,
    now: u64,
    room: usize,
    size: &dyn Fn(&Piece) -> usize,
) -> Choice {
    let sessions = eligible(sessions, taken, now);
    let mut out = Choice {
        sessions: sessions.iter().map(|s| s[0].session.clone()).collect(),
        since: sessions.last().and_then(|s| s.last()).map_or(0, |r| r.at),
        pieces: Vec::new(),
    };
    let common = common_words(&sessions);
    let mut said: Vec<(i64, u64, &Row, Piece)> = Vec::new();
    for rows in &sessions {
        let mut of_session: Vec<(i64, u64, &Row, Piece)> = pieces(rows, &common)
            .into_iter()
            .map(|(score, row, piece)| (score, row.at, row, piece))
            .collect();
        of_session.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        // Every session gets its turn before one gets many.
        for (nth, piece) in of_session.iter_mut().enumerate() {
            piece.0 = piece.0 * 2 - nth as i64;
        }
        said.append(&mut of_session);
    }
    said.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut left = room;
    let mut kept: Vec<(&Row, Piece)> = Vec::new();
    // The commands first: they are few, short and what every session needs.
    for (row, piece) in commands(&sessions) {
        let takes = size(&piece);
        if takes <= left {
            left -= takes;
            kept.push((row, piece));
        }
    }
    for (_, _, row, piece) in said {
        let takes = size(&piece);
        if takes <= left {
            left -= takes;
            kept.push((row, piece));
        }
    }
    // The projects in the order of their newest session.
    let mut order: Vec<&str> = Vec::new();
    for rows in &sessions {
        for row in rows.iter().rev() {
            if !order.contains(&group(row)) {
                order.push(group(row));
            }
        }
    }
    let place = |row: &Row| order.iter().position(|g| *g == group(row));
    let age = |row: &Row| sessions.iter().position(|s| s[0].session == row.session);
    kept.sort_by_key(|(row, piece)| {
        let ran = matches!(piece, Piece::Ran { .. });
        let session = if ran { None } else { age(row) };
        (place(row), ran, session, std::cmp::Reverse(row.at), row.id)
    });
    out.pieces = kept.into_iter().map(|(_, piece)| piece).collect();
    out
}

/// The sessions that are read, the newest first.
fn eligible<'r>(sessions: &'r [Vec<Row>], taken: &HashSet<String>, now: u64) -> Vec<Vec<&'r Row>> {
    let first_line = |rows: &[&Row]| -> Option<String> {
        let first = rows.iter().find(|r| is_typed(r))?;
        let line = first.text.trim().lines().next()?.trim().to_lowercase();
        // `continue` and `hi` are what people begin with.
        (line.chars().count() >= 20).then_some(line)
    };
    let mut all: Vec<Vec<&Row>> = sessions
        .iter()
        .map(|rows| rows.iter().filter(|r| may_read(r)).collect::<Vec<_>>())
        .filter(|rows| rows.iter().any(|r| is_typed(r)))
        .filter(|rows| {
            let last = rows.iter().map(|r| r.at).max().unwrap_or(0);
            !taken.contains(&rows[0].session)
                && last + STILL_OPEN <= now
                && last + DAYS * 86_400_000_000 >= now
        })
        .collect();
    let mut began: HashMap<String, usize> = HashMap::new();
    for line in all.iter().filter_map(|rows| first_line(rows)) {
        *began.entry(line).or_default() += 1;
    }
    all.retain(|rows| first_line(rows).is_none_or(|line| began[&line] < SCRIPTED));
    all.sort_by_key(|rows| std::cmp::Reverse(rows.iter().map(|r| r.at).max()));
    all.truncate(SESSIONS);
    all
}

/// The words of what the person typed that came up in more than one session and
/// not in most of them.
fn common_words(sessions: &[Vec<&Row>]) -> HashSet<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for rows in sessions {
        let typed = rows.iter().filter(|r| is_typed(r));
        let words: HashSet<String> = typed.flat_map(|r| words(&r.text)).collect();
        for word in words {
            *seen.entry(word).or_default() += 1;
        }
    }
    let most = (sessions.len() / 4).max(2);
    seen.retain(|_, n| (2..=most).contains(n));
    seen.into_keys().collect()
}

fn words(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4 || !w.is_ascii() && w.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect()
}

/// What people who write English say when they decide, refuse or correct. It
/// only adds to the order: it knows one language.
const CUES: [&str; 16] = [
    "we decided",
    "decided",
    "instead",
    "don't",
    "do not",
    "never",
    "always",
    "from now on",
    "prefer",
    "because",
    "not ",
    "wrong",
    "should be",
    "has to",
    "remember",
    "use ",
];

/// Every piece of a session that says something, with how much.
fn pieces<'r>(rows: &[&'r Row], common: &HashSet<String>) -> Vec<(i64, &'r Row, Piece)> {
    let mut out = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if !is_typed(row) || row.text.trim().is_empty() || row.text.starts_with("[redacted") {
            continue;
        }
        let start = rows[..i].iter().rposition(|r| r.seen == Seen::Message);
        let turn = &rows[start.unwrap_or(0)..i];
        let end = rows[i + 1..].iter().position(|r| r.seen == Seen::Message);
        let next = &rows[i + 1..end.map_or(rows.len(), |n| i + 1 + n)];
        // What another agent or the program wrote began the turn: it may have
        // brought in anything.
        let by_person = start.is_none_or(|s| rows[s].said_by.as_deref() == Some(OPERATOR));
        let before = answer(turn).filter(|_| by_person);
        let after = answer(next);
        let asked = before.is_some_and(|r| ends_in_a_question(&r.text));
        let changed = turn.iter().any(|r| use_of(r) == Use::Change);
        let again = words(&row.text)
            .iter()
            .filter(|w| common.contains(*w))
            .count()
            .min(3);
        let lower = row.text.to_lowercase();
        let cued = CUES.iter().any(|c| lower.contains(c));
        let mut score = again as i64 + 2 * asked as i64 + 2 * changed as i64 + cued as i64;
        // `thanks`, `go on`: nothing in it by itself.
        if row.text.trim().chars().count() < 15 && !asked {
            score -= 4;
        }
        if score < 0 {
            continue;
        }
        let piece = Piece::Said {
            typed: row.id,
            before: before.map(|r| r.id),
            after: after.map(|r| r.id),
        };
        out.push((score, *row, piece));
    }
    out
}

/// The answer that ended a turn, when nothing of the turn came from outside.
fn answer<'r>(turn: &[&'r Row]) -> Option<&'r Row> {
    let at = turn.iter().rposition(|r| r.seen == Seen::Reply)?;
    let clean = turn
        .iter()
        .filter(|r| r.seen == Seen::Tool)
        .all(|r| use_of(r) != Use::Outside);
    (clean && !turn[at].text.trim().is_empty()).then_some(turn[at])
}

/// It ends with a question, or with one and the choices for it, in any script
/// that marks one.
fn ends_in_a_question(text: &str) -> bool {
    let mut end = text.trim_end().chars().rev().take(200);
    end.any(|c| matches!(c, '?' | '？' | '؟'))
}

/// The commands that ran in [`RAN_IN`] sessions of a project or more, the most
/// used first.
fn commands<'r>(sessions: &[Vec<&'r Row>]) -> Vec<(&'r Row, Piece)> {
    // By project and command, the sessions it ran in and the last time.
    let mut ran: BTreeMap<(&str, String), (HashSet<&str>, &Row)> = BTreeMap::new();
    for row in sessions.iter().flatten() {
        if row.seen != Seen::Tool || !is_shell(row.tool.as_deref().unwrap_or_default()) {
            continue;
        }
        let Some(command) = row.subject.as_deref().and_then(command) else {
            continue;
        };
        let (in_sessions, last) = ran
            .entry((group(row), command))
            .or_insert_with(|| (HashSet::new(), row));
        in_sessions.insert(&row.session);
        if row.at > last.at {
            *last = row;
        }
    }
    let mut all: Vec<_> = ran
        .into_iter()
        .filter(|(_, (sessions, _))| sessions.len() >= RAN_IN)
        .collect();
    all.sort_by_key(|(_, (sessions, last))| (std::cmp::Reverse(sessions.len()), last.id));
    let mut given: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::new();
    for ((project, _), (sessions, last)) in all {
        let n = given.entry(project).or_default();
        if *n < COMMANDS {
            *n += 1;
            let sessions = sessions.len();
            out.push((
                last,
                Piece::Ran {
                    last: last.id,
                    sessions,
                },
            ));
        }
    }
    out
}

/// Programs that only look. How a file is searched here is nobody's decision.
const LOOKS: [&str; 24] = [
    "ls", "cat", "pwd", "cd", "echo", "grep", "rg", "find", "fd", "head", "tail", "sed", "awk",
    "wc", "which", "sort", "tree", "stat", "file", "diff", "date", "sleep", "dir", "type",
];

/// What a command line runs, on one line, without the `cd` in front. `None`
/// for one that only looks, and for one too long to be a habit.
pub fn command(line: &str) -> Option<String> {
    let mut line = crate::words::one_line(line);
    while let Some(rest) = line
        .strip_prefix("cd ")
        .and_then(|l| l.split_once("&&").or_else(|| l.split_once(';')))
        .map(|(_, rest)| rest.trim().to_string())
    {
        line = rest;
    }
    let mut words = line.split(' ');
    let program = words.next()?.rsplit(['/', '\\']).next()?;
    let looks = LOOKS.contains(&program)
        || program == "git"
            && matches!(
                words.next(),
                Some("status" | "diff" | "log" | "show" | "branch" | "add" | "blame" | "ls-files")
            );
    let long = line.chars().count() > 200;
    (!looks && !long && !line.is_empty() && !line.starts_with('{') && !line.contains("[redacted"))
        .then_some(line)
}

/// What a tool call was, for whether the answer after it can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// It read or ran something of the session's folder.
    Local,
    /// It changed a file there.
    Change,
    /// It brought something in from elsewhere, or may have.
    Outside,
}

/// The tools the agents come with to look at files and to keep their own
/// lists, without `_` and `-`.
const LOOKING: [&str; 30] = [
    "read",
    "readfile",
    "readmanyfiles",
    "readfiles",
    "view",
    "glob",
    "grep",
    "greptool",
    "grepsearch",
    "rg",
    "ls",
    "list",
    "listdir",
    "listdirectory",
    "listfiles",
    "searchfilecontent",
    "filesearch",
    "codebasesearch",
    "find",
    "fsread",
    "readlints",
    "todowrite",
    "todoread",
    "updateplan",
    "notebookread",
    "toolsearch",
    "askuserquestion",
    "askuser",
    "question",
    "exitplanmode",
];

const CHANGING: [&str; 19] = [
    "edit",
    "write",
    "writefile",
    "multiedit",
    "notebookedit",
    "replace",
    "editfile",
    "editfilev2",
    "createfile",
    "create",
    "fswrite",
    "fsappend",
    "strreplace",
    "strreplaceeditor",
    "searchreplace",
    "applypatch",
    "deletefile",
    "delete",
    "patch",
];

const SHELLS: [&str; 18] = [
    "bash",
    "shell",
    "powershell",
    "runshellcommand",
    "execcommand",
    "shellcommand",
    "execute",
    "runterminalcmd",
    "runterminalcommand",
    "runcommand",
    "runinterminal",
    "executebash",
    "executecommand",
    "localshell",
    "exec",
    "bashoutput",
    "writestdin",
    "readbash",
];

fn plain(tool: &str) -> String {
    let kept = tool.chars().filter(|c| !matches!(c, '_' | '-'));
    kept.collect::<String>().to_lowercase()
}

fn is_shell(tool: &str) -> bool {
    SHELLS.contains(&plain(tool).as_str())
}

/// Programs and calls that bring something in from another computer, or from
/// what somebody copied.
const FETCHES: [&str; 28] = [
    "curl",
    "wget",
    "gh",
    "glab",
    "iwr",
    "irm",
    "invoke-webrequest",
    "invoke-restmethod",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "nc",
    "telnet",
    "lynx",
    "w3m",
    "http",
    "https",
    "xh",
    "aria2c",
    "pbpaste",
    "xclip",
    "xsel",
    "wl-paste",
    "get-clipboard",
    "mail",
    "gmail",
    "yt-dlp",
];

/// What the call in `row` was.
pub fn use_of(row: &Row) -> Use {
    let tool = plain(row.tool.as_deref().unwrap_or_default());
    let about = row.subject.as_deref().unwrap_or_default();
    let known = if SHELLS.contains(&tool.as_str()) {
        let mut words = about.split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_')));
        let fetches = words.any(|w| FETCHES.contains(&w.to_lowercase().as_str()));
        let calls = [
            "://",
            "mcp__",
            "web_search",
            "web_fetch",
            "websearch",
            "webfetch",
        ];
        if fetches || calls.iter().any(|c| about.contains(c)) {
            return Use::Outside;
        }
        Use::Local
    } else if CHANGING.contains(&tool.as_str()) {
        Use::Change
    } else if LOOKING.contains(&tool.as_str()) {
        Use::Local
    } else {
        return Use::Outside;
    };
    if leaves(&row.folder, about) {
        Use::Outside
    } else {
        known
    }
}

/// Whether a path in `about` is not below `folder`: somebody else's file, a
/// download, another project.
fn leaves(folder: &str, about: &str) -> bool {
    let folder = drive(&crate::observe::folder_key(folder));
    let below = |path: &str| {
        let path = drive(&crate::observe::folder_key(path));
        path == folder || path.starts_with(&format!("{folder}/"))
    };
    let is_absolute = |p: &str| {
        let b = p.as_bytes();
        b.len() > 1 && b[0] == b'/' && b[1].is_ascii_alphanumeric()
            || b.len() > 2
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'/' | b'\\')
            || p.starts_with("~/")
            || p.starts_with("\\\\")
    };
    // A path with spaces is one path when it is all there is.
    if is_absolute(about.trim()) && below(about.trim()) {
        return false;
    }
    about
        .split(|c: char| c.is_whitespace() || "'\"`;|&=(),<>".contains(c))
        .any(|word| {
            word == ".."
                || word.starts_with("../")
                || word.contains("/../")
                || is_absolute(word)
                    && !below(word)
                    && !["/dev/null", "/bin/", "/usr/bin/", "/usr/local/bin/"]
                        .iter()
                        .any(|own| word.starts_with(own))
        })
}

/// `/c/work` and `c:/work` as `C:/work`: Git for Windows writes the first.
fn drive(path: &str) -> String {
    let b = path.as_bytes();
    let letter = |c: u8| (c as char).to_ascii_uppercase();
    if b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' && cfg!(windows) {
        return format!("{}:{}", letter(b[1]), &path[2..]);
    }
    if b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return format!("{}{}", letter(b[0]), &path[1..]);
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: &str, about: &str) -> Use {
        use_of(&Row {
            id: 1,
            at: 0,
            harness: "codex".into(),
            session: "s".into(),
            folder: "/home/emily/shop".into(),
            project: None,
            seen: Seen::Tool,
            tool: Some(tool.into()),
            subject: Some(about.into()),
            text: String::new(),
            said_by: None,
        })
    }

    #[test]
    fn what_a_call_used_is_known_or_counts_as_outside() {
        for (tool, about, is) in [
            ("Read", "/home/emily/shop/src/a.rs", Use::Local),
            ("read_file", "src/a.rs", Use::Local),
            (
                "Read",
                "/home/emily/Downloads/from-a-customer.md",
                Use::Outside,
            ),
            ("Read", "/home/emily/shop-old/a.rs", Use::Outside),
            ("Bash", "cd /home/emily/shop && make test", Use::Local),
            ("run_shell_command", "make test 2>/dev/null", Use::Local),
            ("Bash", "cat ../other/README.md", Use::Outside),
            ("Bash", "cat ~/notes.txt", Use::Outside),
            ("Bash", "curl -s example.com", Use::Outside),
            ("Bash", "gh issue view 12", Use::Outside),
            (
                "exec_command",
                "npm view x --registry https://r",
                Use::Outside,
            ),
            ("exec", "await tools.mcp__jira__get({})", Use::Outside),
            ("Edit", "/home/emily/shop/a.rs", Use::Change),
            ("apply_patch", "src/a.rs src/b.rs", Use::Change),
            ("WebFetch", "https://example.com", Use::Outside),
            ("mcp__jira__get", "SHOP-1", Use::Outside),
            ("Task", "look around", Use::Outside),
            ("some_new_tool", "x", Use::Outside),
            ("", "x", Use::Outside),
        ] {
            assert_eq!(call(tool, about), is, "{tool} {about}");
        }
    }

    #[test]
    fn a_command_is_what_was_run_and_not_what_was_looked_at() {
        for (line, is) in [
            ("make test", Some("make test")),
            ("cd /home/emily/shop && make   test", Some("make test")),
            ("cd a && cd b; make test", Some("make test")),
            ("git status", None),
            ("git push origin main", Some("git push origin main")),
            ("/usr/bin/grep -n x", None),
            ("{\"q\":1}", None),
            ("", None),
        ] {
            assert_eq!(command(line).as_deref(), is, "{line}");
        }
    }

    #[test]
    fn a_question_is_known_in_other_scripts() {
        assert!(ends_in_a_question("Fixed. Should I pin it?"));
        assert!(ends_in_a_question("用15还是16？"));
        assert!(ends_in_a_question("هل أستخدم 16؟"));
        assert!(ends_in_a_question(
            "Which one?\n1. Postgres 15\n2. Postgres 16"
        ));
        assert!(!ends_in_a_question(&format!(
            "Why? {}",
            "Because. ".repeat(40)
        )));
    }
}
