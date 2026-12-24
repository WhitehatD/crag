//! Single things that were seen: one message, one answer, one call with what it
//! printed.
//!
//! The session they are of goes on, and nothing else of it changes. The entry itself is
//! taken out by its number, with everything it is found by
//! ([`crate::index::seen::take_out`]). Beside it only that goes which has words of it:
//! [`copies`] asks at every place that keeps some of a session, and leaves there what
//! another entry of the session says as well.
//!
//! That there was something stays: the agent's own file still has it, so an import is
//! told of which session it was and from when
//! ([`crate::import::ledger::never_again`]).

use crate::index::seen::{self, Row, Which};
use crate::moving::purge;
use crate::observe::{Seen as Kind, OPERATOR};
use crate::session::{self, Now, Started, State};
use crate::store::stamp::parse_iso_micros;
use crate::words::{clip, one_line};
use anyhow::{bail, Result};
use crag_find::words;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// One thing that was seen, as a person is shown it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thing {
    pub id: i64,
    pub at: String,
    pub agent: Option<String>,
    pub folder: String,
    pub seen: Kind,
    /// Who wrote a message ([`crate::observe::Observation::said_by`]).
    pub said_by: Option<String>,
    pub tool: Option<String>,
    /// How it begins. Of a call that is its command or its file.
    pub says: String,
}

impl Thing {
    fn of(row: Row) -> Thing {
        let about = row.subject.filter(|about| !about.trim().is_empty());
        Thing {
            id: row.id,
            at: row.seen_at,
            agent: row.harness,
            folder: row.folder,
            seen: match row.seen.as_str() {
                "message" => Kind::Message,
                "reply" => Kind::Reply,
                _ => Kind::Tool,
            },
            said_by: row.said_by,
            tool: row.tool,
            says: clip(&about.unwrap_or(row.text), 100),
        }
    }
}

/// What there is of the numbers a person gave.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Things {
    pub found: Vec<Thing>,
    /// The numbers of what was there once.
    pub gone: Vec<i64>,
    /// What recall shows together with one of them, under one number: a few short turns
    /// in a row are one passage. It stays.
    pub with: Vec<Thing>,
    /// What says the very same. It stays too.
    pub same: Vec<Thing>,
}

/// Looks up what was seen by its numbers. An error for a number nothing ever had.
pub fn things(conn: &Connection, ids: &[i64]) -> Result<Things> {
    let asked: BTreeSet<i64> = ids.iter().copied().collect();
    let rows = seen::by_ids(conn, &asked)?;
    let there: BTreeSet<i64> = rows.iter().map(|row| row.id).collect();
    // No number is given twice, so what is not above the last one was there.
    let last = "SELECT COALESCE(MAX(seq), 0) FROM sqlite_sequence WHERE name = 'observations'";
    let last: i64 = conn.query_row(last, [], |r| r.get(0))?;
    if let Some(id) = asked.iter().find(|id| !(1..=last).contains(*id)) {
        bail!("nothing that was seen ever had the number -{id}, so nothing was erased");
    }
    let mut with = seen::told_with(conn, &asked)?;
    with.retain(|id| !asked.contains(id));
    let mut same = Vec::new();
    let says: HashSet<(Option<&str>, &str)> = rows
        .iter()
        .map(|row| (row.subject.as_deref(), row.text.as_str()))
        .collect();
    if !says.is_empty() {
        seen::each(conn, 0, |row| {
            let is_same = says.contains(&(row.subject.as_deref(), row.text.as_str()));
            if is_same && !asked.contains(&row.id) && !with.contains(&row.id) {
                same.push(Thing::of(row));
            }
            Ok(())
        })?;
    }
    let with = seen::by_ids(conn, &with)?;
    Ok(Things {
        gone: asked.difference(&there).copied().collect(),
        with: with.into_iter().map(Thing::of).collect(),
        same,
        found: rows.into_iter().map(Thing::of).collect(),
    })
}

/// Two writes of one moment are no further apart than this, in microseconds.
const AT_ONCE: u64 = 1_000_000;

fn at_once(a: &str, b: &str) -> bool {
    let times = parse_iso_micros(a).zip(parse_iso_micros(b));
    times.is_some_and(|(a, b)| a.abs_diff(b) <= AT_ONCE)
}

/// Whether a copy goes. It `says` what an erased entry does, or was written in the same
/// `moment`. What another entry says as well `stays`, but for the one of that moment.
fn goes(says: bool, moment: bool, stays: impl FnOnce() -> bool) -> bool {
    (says || moment) && (says && moment || !stays())
}

/// `text` without the words that say how much of it was cut, and whether it was.
fn uncut(text: &str) -> (&str, bool) {
    match text.rfind("\u{2026} (+") {
        Some(at) if text.ends_with(" chars)") => (&text[..at], true),
        _ => (text, false),
    }
}

/// Whether two logs say the same call. They do not keep the same length of it.
fn is_same_call(a: &str, b: &str) -> bool {
    let ((a, a_is_cut), (b, b_is_cut)) = (uncut(a), uncut(b));
    a == b || a_is_cut && b.starts_with(a) || b_is_cut && a.starts_with(b)
}

/// Whether a call that is kept as `subject` names the file at `path` of its repository:
/// with all of that path in it, or from a folder below the top.
fn names(subject: &str, path: &str) -> bool {
    let plain = |text: &str| {
        let text = text.replace("\\\\", "/").replace('\\', "/");
        text.to_lowercase()
    };
    let (subject, path) = (plain(subject), plain(path));
    let is_apart = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    let below = subject.trim().trim_start_matches("./");
    let mut found = subject.match_indices(&path);
    found.any(|(at, _)| {
        is_apart(subject[..at].chars().next_back())
            && is_apart(subject[at + path.len()..].chars().next())
    }) || !below.is_empty() && path.ends_with(&format!("/{below}"))
}

/// The first, or the last, characters of a text that are looked for in another one.
const PIECE: usize = 60;

/// A call that stays: the tool, what it was about, and when it was.
struct Call {
    tool: String,
    subject: String,
    at: Option<u64>,
}

/// What a session lost, and what it still says.
#[derive(Default)]
struct Lost<'r> {
    gone: Vec<&'r Row>,
    /// What the session is doing, as it was before.
    now: Option<Now>,
    /// Of the words it searched for and those its runs are called by, the ones that it
    /// has nowhere but in what is erased.
    words: HashSet<u32>,
    calls: Vec<Call>,
    /// When it was last asked and last answered, of what is left.
    asked: Option<(String, i64)>,
    answered: Option<(String, i64)>,
    /// When and where it was last, of what is left.
    last: Option<(String, i64, String)>,
}

/// Whether a message can be what the session was last asked: not a notice of the agent
/// program.
fn asks(row: &Row) -> bool {
    row.seen == Kind::Message.as_str() && matches!(row.said_by.as_deref(), None | Some(OPERATOR))
}

fn answers(row: &Row) -> bool {
    row.seen == Kind::Reply.as_str()
}

fn words_of(row: &Row, mut f: impl FnMut(u32)) {
    for text in [row.subject.as_deref().unwrap_or_default(), &row.text] {
        words::each(text, |word, _, _| f(word));
    }
}

impl<'r> Lost<'r> {
    /// Of each session with something of `gone`, which was taken out already. They are
    /// gone through together: a block has rows of several.
    fn of_all(conn: &Connection, gone: &'r [Row]) -> Result<BTreeMap<&'r str, Lost<'r>>> {
        let mut all: BTreeMap<&str, Lost> = BTreeMap::new();
        for row in gone {
            if let Some(session) = &row.session_id {
                all.entry(session).or_default().gone.push(row);
            }
        }
        for (session, lost) in &mut all {
            lost.now = session::read(conn, session)?;
            let state = lost.now.as_ref().map(|now| &now.state);
            let started = state.iter().flat_map(|s| &s.started).map(|run| &run.what);
            let asked = state.iter().flat_map(|s| &s.asked);
            let named: HashSet<u32> = asked.chain(started).flat_map(|t| words::query(t)).collect();
            for row in &lost.gone {
                words_of(row, |word| {
                    if named.contains(&word) {
                        lost.words.insert(word);
                    }
                });
            }
        }
        let sessions: BTreeSet<&str> = all.keys().copied().collect();
        let which = Which {
            sessions: Some(&sessions),
            ..Default::default()
        };
        seen::newest(conn, &which, |row| {
            let session = row.session_id.as_deref().unwrap_or_default();
            if let Some(lost) = all.get_mut(session) {
                lost.stays(row);
            }
            Ok(true)
        })?;
        Ok(all)
    }

    fn stays(&mut self, row: Row) {
        if !self.words.is_empty() {
            words_of(&row, |word| {
                self.words.remove(&word);
            });
        }
        for (last, is) in [
            (&mut self.asked, asks(&row)),
            (&mut self.answered, answers(&row)),
        ] {
            if is {
                *last = last.take().max(Some((row.seen_at.clone(), row.id)));
            }
        }
        let at = parse_iso_micros(&row.seen_at);
        let last = Some((row.seen_at, row.id, row.folder));
        self.last = self.last.take().max(last);
        if let (Some(tool), Some(subject)) = (row.tool, row.subject) {
            self.calls.push(Call { tool, subject, at });
        }
    }

    fn calls(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        let calls = self.gone.iter().filter(|r| r.seen == Kind::Tool.as_str());
        calls.map(|r| {
            let tool = r.tool.as_deref().unwrap_or_default();
            (tool, r.subject.as_deref().unwrap_or_default(), &*r.seen_at)
        })
    }

    /// Whether the note that `tool` was called with `subject` goes.
    fn ran(&self, tool: &str, subject: &str, at: &str) -> bool {
        let mut mine = self.calls().filter(|call| call.0 == tool);
        let says = self
            .calls()
            .any(|call| call.0 == tool && is_same_call(call.1, subject));
        goes(says, mine.any(|call| at_once(call.2, at)), || {
            let mut others = self.calls.iter();
            others.any(|other| other.tool == tool && is_same_call(&other.subject, subject))
        })
    }

    fn is_named(&self, path: &str) -> bool {
        self.calls().any(|(_, subject, _)| names(subject, path))
    }

    fn is_named_elsewhere(&self, path: &str) -> bool {
        self.calls.iter().any(|call| names(&call.subject, path))
    }

    /// Whether the note that `tool` touched the file at `path` goes: whether it is of a
    /// call that is erased. It was written down right after that. Where two calls can be
    /// meant, it is the one that names the file. But not every call names all of its
    /// files: of a patch only the first are kept.
    fn touched(&self, path: &str, tool: &str, at: &str) -> bool {
        // One without a path is of a call to crag itself, which is no entry.
        if path.is_empty() {
            return false;
        }
        let erased = self.calls().filter(|call| call.0 == tool);
        let erased = erased.map(|(_, subject, then)| (true, subject, parse_iso_micros(then)));
        let stay = self.calls.iter().filter(|call| call.tool == tool);
        let stay = stay.map(|call| (false, &*call.subject, call.at));
        let noted = parse_iso_micros(at);
        let of_then = erased.chain(stay).filter_map(|(is_erased, subject, then)| {
            let (noted, then) = noted.zip(then)?;
            let apart = noted.abs_diff(then);
            (apart <= AT_ONCE).then(|| (!names(subject, path), then > noted, apart, is_erased))
        });
        match of_then.min() {
            Some((.., is_erased)) => is_erased,
            // It was written down later, or under another name of the tool.
            None => {
                let mut erased = self.calls().filter(|call| names(call.1, path));
                erased.any(|call| call.0 == tool || at_once(call.2, at))
                    && !self.is_named_elsewhere(path)
            }
        }
    }

    /// Whether a few words an agent wrote are out of what is erased: they are in it as
    /// they stand, or have a word only it had.
    fn says(&self, text: &str) -> bool {
        let flat = one_line(text);
        let is_quoted = || {
            let texts = self.gone.iter().map(|row| &row.text);
            let subjects = self.gone.iter().filter_map(|row| row.subject.as_ref());
            texts.chain(subjects).any(|t| one_line(t).contains(&flat))
        };
        let has_its_own = |word: &u32| self.words.contains(word);
        words::query(&flat).iter().any(has_its_own) || flat.split(' ').count() > 2 && is_quoted()
    }

    /// Whether a run in the background was begun by a call that is erased.
    fn began(&self, run: &Started) -> bool {
        let seconds = |at: &str| crate::clock::unix_seconds(at).unwrap_or(0);
        self.calls()
            .any(|(_, _, at)| seconds(at).abs_diff(run.at) <= 1)
            || self.says(&run.what)
    }

    /// Whether what is `kept` as the last prompt, or as the last answer, was erased.
    fn was_last(&self, is_prompt: bool, kept: &str) -> bool {
        let flat = one_line(kept.trim_end_matches('\u{2026}'));
        if flat.is_empty() {
            return false;
        }
        // Of a prompt the start is kept, and of an answer the end.
        let count = flat.chars().count();
        let from = if is_prompt {
            0
        } else {
            count.saturating_sub(PIECE)
        };
        let piece: String = flat.chars().skip(from).take(PIECE).collect();
        let (kind, last) = match is_prompt {
            true => (Kind::Message, &self.asked),
            false => (Kind::Reply, &self.answered),
        };
        let mut mine = self.gone.iter().filter(|r| r.seen == kind.as_str());
        mine.any(|row| {
            let at = (row.seen_at.as_str(), row.id);
            let is_after = last.as_ref().is_none_or(|(l, id)| at > (l.as_str(), *id));
            is_after && (asks(row) || answers(row)) || one_line(&row.text).contains(&piece)
        })
    }
}

/// Takes out what else has words of `gone`, which is out of the record already.
pub(super) fn copies(conn: &Connection, gone: &[Row]) -> Result<()> {
    crate::import::ledger::never_again(conn, gone)?;
    for row in gone {
        // A message that was good for "ask me first". The mark stays with its note.
        conn.prepare_cached("DELETE FROM asks_said WHERE message = ?1")?
            .execute([row.id])?;
        conn.prepare_cached("UPDATE asks_waiting SET message = NULL WHERE message = ?1")?
            .execute([row.id])?;
    }
    passages(conn, gone)?;

    let lost = Lost::of_all(conn, gone)?;
    let known = seen::folders(conn)?;
    let columns = ["session_id", "tool", "subject", "at"];
    purge(conn, "tool_calls", &columns, &mut |of| {
        let lost = lost.get(of[0].as_str());
        lost.is_some_and(|lost| lost.ran(&of[1], &of[2], &of[3]))
    })?;
    let mut files: HashSet<(String, String)> = HashSet::new();
    let columns = ["session_id", "path", "tool", "touched_at"];
    purge(conn, "working_set", &columns, &mut |of| {
        let lost = lost.get(of[0].as_str());
        let goes = lost.is_some_and(|lost| lost.touched(&of[1], &of[2], &of[3]));
        if goes {
            files.insert((of[0].clone(), of[1].clone()));
        }
        goes
    })?;
    // What another call did to a file stays, also where that call does not name it.
    let mut left: HashSet<(String, String)> = HashSet::new();
    purge(conn, "working_set", &columns[..2], &mut |of| {
        if lost.contains_key(of[0].as_str()) {
            left.insert((of[0].clone(), of[1].clone()));
        }
        false
    })?;
    let is_gone = |session: &str, path: &str| {
        let file = (session.to_string(), path.to_string());
        lost.get(session).is_some_and(|lost| {
            (files.contains(&file) || lost.is_named(path))
                && !left.contains(&file)
                && !lost.is_named_elsewhere(path)
        })
    };
    purge(conn, "note_edits", &["session_id", "path"], &mut |of| {
        is_gone(&of[0], &of[1])
    })?;
    for (session, lost) in &lost {
        // What a reading for the first notes knows of the files it touched.
        conn.prepare_cached("DELETE FROM first_files WHERE session_id = ?1")?
            .execute([session])?;
        now(conn, session, lost, &known, &|path| is_gone(session, path))?;
    }
    folders(conn, gone, &known)?;
    old_answers(conn, gone)
}

/// The name of a folder in which nothing else was seen. What a hook says of itself keeps
/// where it ran last.
fn folders(conn: &Connection, gone: &[Row], known: &HashSet<String>) -> Result<()> {
    let mut only_there: BTreeSet<&str> = gone.iter().map(|row| row.folder.as_str()).collect();
    only_there.retain(|folder| !known.contains(*folder));
    if only_there.is_empty() {
        return Ok(());
    }
    let sql = "SELECT DISTINCT last_cwd FROM harness_sightings WHERE last_cwd IS NOT NULL";
    for place in super::strings(conn, sql)? {
        if only_there.contains(crate::observe::folder_key(&place).as_str()) {
            conn.execute(
                "UPDATE harness_sightings SET last_cwd = NULL WHERE last_cwd = ?1",
                [place],
            )?;
        }
    }
    for folder in only_there {
        // Which notes a prompt there was given.
        conn.execute("DELETE FROM notes_shown_in WHERE folder = ?1", [folder])?;
    }
    Ok(())
}

/// What was said, as an older crag cut it to find it.
fn passages(conn: &Connection, gone: &[Row]) -> Result<()> {
    let mut said: HashMap<&str, BTreeSet<i64>> = HashMap::new();
    for row in gone.iter().filter(|r| r.seen != Kind::Tool.as_str()) {
        let whose = row.session_id.as_ref().unwrap_or(&row.folder);
        said.entry(whose).or_default().insert(row.id);
    }
    let columns = ["session_key", "first_obs", "last_obs"];
    purge(conn, "passages", &columns, &mut |of| {
        let turns = of[1].parse::<i64>().ok().zip(of[2].parse::<i64>().ok());
        let said = said.get(of[0].as_str()).zip(turns);
        said.is_some_and(|(said, (first, last))| {
            first <= last && said.range(first..=last).next().is_some()
        })
    })
}

/// What the session is doing, by which the next one is told where it stopped. What it
/// was asked and answered before that takes the place of what is erased.
fn now(
    conn: &Connection,
    session: &str,
    lost: &Lost,
    known: &HashSet<String>,
    is_gone: &dyn Fn(&str) -> bool,
) -> Result<()> {
    let Some(was) = &lost.now else {
        return Ok(());
    };
    let mut now = was.clone();
    // Where it stands is the top of a repository, and an entry is of a folder in it.
    let is_there = |folder: &str| {
        let below = folder.strip_prefix(now.folder.as_str());
        below.is_some_and(|below| below.is_empty() || below.starts_with('/'))
    };
    if let Some((.., last)) = &lost.last {
        if lost.gone.iter().any(|row| is_there(&row.folder))
            && !known.iter().any(|folder| is_there(folder))
        {
            now.folder.clone_from(last);
        }
    }
    let state = &mut now.state;
    state.files.retain(|(_, path)| !is_gone(path));
    state.asked.retain(|query| !lost.says(query));
    state.started.retain(|run| !lost.began(run));
    let is_prompt = lost.was_last(true, &state.prompt);
    let is_reply = lost.was_last(false, &state.reply);
    if is_prompt || is_reply {
        let mut left = State::default();
        left.heard(conn, session)?;
        if is_prompt {
            state.prompt = left.prompt;
        }
        if is_reply {
            state.reply = left.reply;
        }
    }
    if now != *was {
        session::write(conn, &now)?;
    }
    Ok(())
}

/// The least characters of an entry that say which one it is.
const TELLING: usize = 8;

/// How entries begin, to look for all of them in a text at once: by their first
/// [`TELLING`] characters.
struct Beginnings(HashMap<String, Vec<String>>);

impl Beginnings {
    fn of(gone: &[Row]) -> Beginnings {
        let mut all: HashMap<String, Vec<String>> = HashMap::new();
        for row in gone {
            for text in [row.subject.as_deref(), Some(&row.text)] {
                let flat = one_line(uncut(text.unwrap_or_default()).0);
                let start: String = flat.chars().take(TELLING).collect();
                if start.chars().count() == TELLING {
                    let piece = flat.chars().take(PIECE).collect();
                    all.entry(start).or_default().push(piece);
                }
            }
        }
        Beginnings(all)
    }

    fn are_in(&self, text: &str) -> bool {
        let flat = one_line(text);
        let ends = flat.char_indices().map(|(at, _)| at).skip(TELLING);
        let ends = ends.chain([flat.len()]);
        flat.char_indices().zip(ends).any(|((at, _), end)| {
            let known = self.0.get(&flat[at..end]);
            known.is_some_and(|all| all.iter().any(|piece| flat[at..].starts_with(piece)))
        })
    }
}

/// An older crag answered questions about what a session did, and an answer could say
/// the command it was about. Nobody reads those tables any more.
fn old_answers(conn: &Connection, gone: &[Row]) -> Result<()> {
    let begin = Beginnings::of(gone);
    if begin.0.is_empty() {
        return Ok(());
    }
    for (table, columns) in [
        (
            "check_results",
            &["reply", "receipt_json", "locations_json"][..],
        ),
        ("fact_deliveries", &["fact"]),
        ("fact_cache", &["fact"]),
    ] {
        purge(conn, table, columns, &mut |of| {
            of.iter().any(|text| begin.are_in(text))
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_names_a_file_by_its_path_or_by_the_end_of_that() {
        for (subject, path) in [
            ("D:\\w\\src\\A.rs", "src/a.rs"),
            ("{\"file\":\"D:\\\\w\\\\src\\\\a.rs\"}", "src/a.rs"),
            ("cat src/a.rs | head", "src/a.rs"),
            ("a.rs", "src/a.rs"),
            ("./a.rs", "src/a.rs"),
        ] {
            assert!(names(subject, path), "{subject} {path}");
        }
        for (subject, path) in [
            ("b.rs", "src/a.rs"),
            ("ba.rs", "src/a.rs"),
            ("src/data.rs", "a.rs"),
            ("", "src/a.rs"),
        ] {
            assert!(!names(subject, path), "{subject} {path}");
        }
    }

    #[test]
    fn a_copy_that_was_cut_shorter_is_the_same_call() {
        assert!(is_same_call("ls -la", "ls -la") && !is_same_call("ls -la", "ls"));
        let long = "cargo test --workspace";
        assert!(is_same_call("cargo te\u{2026} (+14 chars)", long));
        assert!(is_same_call(long, "cargo\u{2026} (+17 chars)"));
        assert!(!is_same_call("cargo b\u{2026} (+14 chars)", long));
    }
}
