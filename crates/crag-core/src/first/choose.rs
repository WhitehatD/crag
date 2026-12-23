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
//! else's file, the reply of a service. Results of tools are never shown. From the
//! first moment something from outside may have come in, no answer and no command
//! of that session is shown any more ([`super::outside`]).
//!
//! How old something is counts from when it was said. A session that was opened
//! again yesterday makes nothing newer that was said in it in autumn.

use super::outside::{is_shell, own, own_words, use_of, Files, Use};
use super::{is_typed, DAYS, SESSIONS};
use crate::observe::rows::Row;
use crate::observe::Seen;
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
    /// When the oldest thing that can be read in them was said, in microseconds.
    pub since: u64,
    /// By project, and in each what was said last first.
    pub pieces: Vec<Piece>,
}

/// The project a row counts to: its project, or its folder when it has none.
fn group(row: &Row) -> &str {
    row.project.as_deref().unwrap_or(&row.folder)
}

/// What is asked of a session before anything of it is chosen.
#[derive(Clone, Copy)]
pub struct Rules<'a> {
    /// The sessions another reading has.
    pub taken: &'a HashSet<String>,
    /// What the sessions' own files show. A session without one shows no answer.
    pub files: &'a Files,
    /// Whether a row may be read at all ([`super::may_read`]).
    pub may: &'a dyn Fn(&Row) -> bool,
}

/// One session that is read.
struct Session<'r> {
    /// All of it, in its order: what may not be read as well, since what comes
    /// after it can tell of it.
    rows: Vec<&'r Row>,
    /// Which of the rows nothing from outside can have come before.
    own: Vec<bool>,
    /// Which were typed by the person, may be read and are not too old.
    typed: Vec<bool>,
    may: Vec<bool>,
}

impl Session<'_> {
    fn id(&self) -> &str {
        &self.rows[0].session
    }

    /// What the person typed, with where it stands.
    fn said(&self) -> impl DoubleEndedIterator<Item = (usize, &Row)> {
        let rows = self.rows.iter().enumerate();
        rows.filter(|(i, _)| self.typed[*i]).map(|(i, r)| (i, *r))
    }

    /// When the person last typed something in it.
    fn last_said(&self) -> u64 {
        self.said().map(|(_, r)| r.at).max().unwrap_or(0)
    }
}

/// Chooses from `sessions`, each the rows of one session in the order they were
/// seen. `room` is how many bytes there are for the pieces, and `size` how many
/// one takes.
pub fn choose(
    sessions: &[Vec<Row>],
    rules: &Rules<'_>,
    now: u64,
    room: usize,
    size: &dyn Fn(&Piece) -> usize,
) -> Choice {
    let sessions = eligible(sessions, rules, now);
    let said = sessions.iter().flat_map(|s| s.said());
    let mut out = Choice {
        sessions: sessions.iter().map(|s| s.id().to_string()).collect(),
        since: said.map(|(_, r)| r.at).min().unwrap_or(0),
        pieces: Vec::new(),
    };
    let common = common_words(&sessions);
    let mut said: Vec<(i64, u64, &Row, Piece)> = Vec::new();
    for session in &sessions {
        let mut of_session: Vec<(i64, u64, &Row, Piece)> = pieces(session, &common)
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
    // The projects in the order in which somebody last said something there, and in
    // each what was said last first.
    let mut newest: Vec<&Row> = sessions
        .iter()
        .flat_map(|s| s.said())
        .map(|(_, r)| r)
        .collect();
    newest.sort_by_key(|r| std::cmp::Reverse(r.at));
    let mut order: Vec<&str> = Vec::new();
    for row in newest {
        if !order.contains(&group(row)) {
            order.push(group(row));
        }
    }
    let place = |row: &Row| {
        let at = order.iter().position(|g| *g == group(row));
        at.unwrap_or(usize::MAX)
    };
    kept.sort_by_key(|(row, piece)| {
        let ran = matches!(piece, Piece::Ran { .. });
        (place(row), ran, std::cmp::Reverse(row.at), row.id)
    });
    out.pieces = kept.into_iter().map(|(_, piece)| piece).collect();
    out
}

/// The sessions that are read, the one the person last typed in first.
fn eligible<'r>(sessions: &'r [Vec<Row>], rules: &Rules<'_>, now: u64) -> Vec<Session<'r>> {
    let first_line = |s: &Session| -> Option<String> {
        let (_, first) = s.said().next()?;
        let line = first.text.trim().lines().next()?.trim().to_lowercase();
        // `continue` and `hi` are what people begin with.
        (line.chars().count() >= 20).then_some(line)
    };
    let mut all: Vec<Session> = sessions
        .iter()
        .filter(|rows| {
            rows.first()
                .is_some_and(|r| !rules.taken.contains(&r.session))
        })
        .filter(|rows| {
            let last = rows.iter().map(|r| r.at).max().unwrap_or(0);
            last + STILL_OPEN <= now
        })
        .map(|rows| {
            let mut rows: Vec<&Row> = rows.iter().collect();
            rows.sort_by_key(|r| r.at);
            let may: Vec<bool> = rows.iter().map(|r| (rules.may)(r)).collect();
            let recent = |r: &Row| r.at + DAYS * 86_400_000_000 >= now;
            let typed = rows.iter().zip(&may);
            let typed = typed.map(|(r, may)| *may && is_typed(r) && recent(r));
            Session {
                typed: typed.collect(),
                own: own(&rows, rules.files.get(&rows[0].session), rules.may),
                may,
                rows,
            }
        })
        .filter(|s| s.typed.contains(&true))
        .collect();
    let mut began: HashMap<String, usize> = HashMap::new();
    for line in all.iter().filter_map(first_line) {
        *began.entry(line).or_default() += 1;
    }
    all.retain(|s| first_line(s).is_none_or(|line| began[&line] < SCRIPTED));
    all.sort_by_key(|s| std::cmp::Reverse(s.last_said()));
    all.truncate(SESSIONS);
    all
}

/// The words of what the person typed that came up in more than one session and
/// not in most of them.
fn common_words(sessions: &[Session<'_>]) -> HashSet<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for session in sessions {
        let typed = session.said().map(|(_, r)| own_words(&r.text).text);
        let words: HashSet<String> = typed.flat_map(|t| words(&t)).collect();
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
fn pieces<'r>(session: &Session<'r>, common: &HashSet<String>) -> Vec<(i64, &'r Row, Piece)> {
    let rows = &session.rows;
    let mut out = Vec::new();
    for (i, row) in rows.iter().enumerate().filter(|(i, _)| session.typed[*i]) {
        // What was pasted is nobody's words here, and is only said to have been
        // there.
        let said = own_words(&row.text).text;
        if said.is_empty() {
            continue;
        }
        let start = rows[..i].iter().rposition(|r| r.seen == Seen::Message);
        let turn = start.unwrap_or(0)..i;
        let end = rows[i + 1..].iter().position(|r| r.seen == Seen::Message);
        let next = i + 1..end.map_or(rows.len(), |n| i + 1 + n);
        let before = answer(session, turn.clone());
        let after = answer(session, next);
        let asked = before.is_some_and(|r| ends_in_a_question(&r.text));
        let folder = &rows[0].folder;
        let changed = rows[turn].iter().any(|r| use_of(r, folder) == Use::Change);
        let again = words(&said).iter().filter(|w| common.contains(*w)).count();
        let lower = said.to_lowercase();
        let cued = CUES.iter().any(|c| lower.contains(c));
        let mut score = again.min(3) as i64 + 2 * asked as i64 + 2 * changed as i64 + cued as i64;
        // `thanks`, `go on`: nothing in it by itself.
        if said.chars().count() < 15 && !asked {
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

/// The answer that ended a turn, when nothing from outside can have come into the
/// session until then.
fn answer<'r>(session: &Session<'r>, turn: std::ops::Range<usize>) -> Option<&'r Row> {
    let from = turn.start;
    let of = &session.rows[turn];
    let at = from + of.iter().rposition(|r| r.seen == Seen::Reply)?;
    let row = session.rows[at];
    (session.own[at] && session.may[at] && !row.text.trim().is_empty()).then_some(row)
}

/// It ends with a question, or with one and the choices for it, in any script
/// that marks one.
fn ends_in_a_question(text: &str) -> bool {
    let mut end = text.trim_end().chars().rev().take(200);
    end.any(|c| matches!(c, '?' | '？' | '؟'))
}

/// The commands that ran in [`RAN_IN`] sessions of a project or more, the most
/// used first.
///
/// Only those that ran before anything from outside can have come in: an agent
/// that has read a page may run what stood on it.
fn commands<'r>(sessions: &[Session<'r>]) -> Vec<(&'r Row, Piece)> {
    // By project and command, the sessions it ran in and the last time.
    let mut ran: BTreeMap<(&str, String), (HashSet<&str>, &Row)> = BTreeMap::new();
    let own = sessions.iter().flat_map(|s| {
        let rows = s.rows.iter().enumerate();
        rows.filter(|(i, _)| s.own[*i] && s.may[*i])
            .map(|(_, r)| *r)
    });
    for row in own {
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
    (!looks && !long && !line.is_empty() && !line.starts_with('{')).then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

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
