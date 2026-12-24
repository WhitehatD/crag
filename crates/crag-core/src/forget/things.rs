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
use crate::keep::{self, Folder};
use crate::moving::purge;
use crate::observe::{Seen as Kind, OPERATOR};
use crate::session::{self, Now, Started, State};
use crate::store::stamp::parse_iso_micros;
use crate::words::{clip, one_line};
use anyhow::{bail, Result};
use crag_find::words;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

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
    /// The searches that stand in what is erased as they are, and in nothing else of the
    /// session.
    quotes: Vec<String>,
    calls: Vec<Call>,
    /// The call that began each run in the background, by the place of the run in what the
    /// session is doing: how long after the run it was written down, its number, and
    /// whether it is erased.
    began: HashMap<usize, (u64, i64, bool)>,
    /// When it was last asked and last answered, of what is left.
    asked: Option<(String, i64)>,
    answered: Option<(String, i64)>,
    /// When and where it was last, of what is left.
    last: Option<(String, i64, String)>,
}

/// Whether `row` has `text`, which is on one line, as it stands.
fn is_in(row: &Row, text: &str) -> bool {
    let subject = row.subject.as_deref().unwrap_or_default();
    [subject, &row.text]
        .iter()
        .any(|said| one_line(said).contains(text))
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
            let asked = state.iter().flat_map(|s| &s.asked).map(|s| one_line(s));
            lost.quotes = asked.filter(|search| lost.is_quote(search)).collect();
            for row in lost.gone.clone() {
                lost.begins(row, true);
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

    /// Looks whether `row` is the call that began a run in the background. Its answer has
    /// the name of the run on a line of its own. A later call that asks after the run can
    /// have it as well, so the one next to when the run began counts.
    fn begins(&mut self, row: &Row, is_erased: bool) {
        let Lost { now, began, .. } = self;
        if row.seen != Kind::Tool.as_str() {
            return;
        }
        let runs = now.iter().flat_map(|now| &now.state.started).enumerate();
        for (place, run) in runs.filter(|(_, run)| !run.id.is_empty()) {
            if row.text.lines().any(|line| line.trim() == run.id) {
                let at = crate::clock::unix_seconds(&row.seen_at).unwrap_or(0);
                let this = (at.abs_diff(run.at), row.id, is_erased);
                let first = began.entry(place).or_insert(this);
                *first = this.min(*first);
            }
        }
    }

    fn stays(&mut self, row: Row) {
        self.begins(&row, false);
        self.quotes.retain(|search| !is_in(&row, search));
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

    /// Whether a few words an agent wrote, on one line, stand in what is erased as they are.
    fn is_quote(&self, text: &str) -> bool {
        text.split(' ').count() > 2 && self.gone.iter().any(|row| is_in(row, text))
    }

    /// What is left of a few words an agent wrote: all of them, but for those that the
    /// session has nowhere but in what is erased. Nothing when no word is left that says
    /// something.
    fn left_of(&self, text: &str) -> Option<String> {
        let has_its_own = |word: &u32| self.words.contains(word);
        if words::query(text).iter().all(has_its_own) {
            return None;
        }
        let (mut left, mut at) = (String::new(), 0);
        words::each(text, |word, from, to| {
            if has_its_own(&word) {
                left.push_str(&text[at..from]);
                at = to;
            }
        });
        match at {
            0 => Some(text.into()),
            _ => Some(one_line(&(left + &text[at..]))),
        }
    }

    /// Whether the run in the background at this place of what the session is doing was
    /// begun by a call that is erased. Agents begin several in one second, so the time does
    /// not say which call it was.
    fn began(&self, place: usize, run: &Started) -> bool {
        if let Some((.., is_erased)) = self.began.get(&place) {
            return *is_erased;
        }
        // Its answer was cut before the name, or the program that wrote it down did not
        // keep that. Then a call that says what the run is for is the one.
        let what = one_line(run.what.trim_end_matches("..."));
        let is_then = |at: Option<u64>| {
            let run_at = u64::try_from(run.at).unwrap_or(0) * 1_000_000;
            at.is_some_and(|at| at.abs_diff(run_at) <= 2 * AT_ONCE)
        };
        let is_its = |call: &Call| is_then(call.at) && one_line(&call.subject).contains(&what);
        if !what.is_empty() && self.calls.iter().any(is_its) {
            return false;
        }
        let has_its_own = |word: &u32| self.words.contains(word);
        self.calls().any(|(.., at)| is_then(parse_iso_micros(at)))
            || words::query(&run.what).iter().any(has_its_own)
            || self.is_quote(&what)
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

/// What a folder is compared by. Elsewhere two folders can differ in capitals alone.
fn spelled(folder: &str) -> String {
    match cfg!(any(windows, target_os = "macos")) {
        true => keep::key(folder),
        false => crate::observe::folder_key(folder),
    }
}

/// Where links lead: each folder something was seen in that is reached by one, with where
/// it is. A repository is written down by that. Asked of the disk, so before anybody is kept
/// from writing.
pub(super) fn links(conn: &Connection, ids: &BTreeSet<i64>) -> Result<Vec<(String, String)>> {
    let leads = |folder: String| {
        // What is on another computer can take long to answer.
        let is_near = !crate::pages::is_far(Path::new(&folder));
        let real = is_near
            .then(|| Folder::at(Path::new(&folder)).ok())
            .flatten()?;
        (spelled(&real.path) != spelled(&folder)).then_some((folder, real.path))
    };
    let gone: BTreeSet<String> = seen::by_ids(conn, ids)?
        .into_iter()
        .map(|row| row.folder)
        .collect();
    if gone.into_iter().filter_map(leads).next().is_none() {
        return Ok(Vec::new());
    }
    Ok(seen::folders(conn)?.into_iter().filter_map(leads).collect())
}

/// Where what is erased was seen, and where anything that stays was. The name of a folder
/// nothing is left of goes from everything that was put down beside the entries.
struct Places {
    gone: BTreeSet<String>,
    known: BTreeSet<String>,
    /// Where a note was saved that stays. What says that of the note stays with it.
    noted: BTreeSet<String>,
}

impl Places {
    fn of(conn: &Connection, gone: &[Row], links: &[(String, String)]) -> Result<Places> {
        let gone: BTreeSet<&str> = gone.iter().map(|row| row.folder.as_str()).collect();
        let known = seen::folders(conn)?;
        let noted = "SELECT folder FROM save_attempts WHERE folder IS NOT NULL
                        AND note_id IN (SELECT id FROM insights WHERE status IS NOT 'deleted')
                      UNION SELECT folder FROM project_folders WHERE project IN
                         (SELECT project FROM insights WHERE status IS NOT 'deleted')";
        let noted = super::strings(conn, noted)?;
        let as_spelled = |folders: &mut dyn Iterator<Item = &str>| {
            let mut all = BTreeSet::new();
            for folder in folders {
                all.insert(spelled(folder));
                let leads = links.iter().filter(|(link, _)| link == folder);
                all.extend(leads.map(|(_, real)| spelled(real)));
            }
            all
        };
        Ok(Places {
            gone: as_spelled(&mut gone.into_iter()),
            known: as_spelled(&mut known.iter().map(String::as_str)),
            noted: as_spelled(&mut noted.iter().map(String::as_str)),
        })
    }

    /// Whether nothing is left that was seen in `folder` or below it, where something
    /// erased was. It can be the top of the repository that was in.
    fn is_gone(&self, folder: &str) -> bool {
        has_in(&self.gone, folder) && !has_in(&self.known, folder)
    }

    /// Whether an agent keeps this file of its own in a folder it named after one nothing is
    /// left of, with a dash for whatever is no letter and no digit.
    fn is_named_after(&self, file: &str) -> bool {
        let plain = |text: &str| {
            let text = text.to_lowercase();
            let parts = text.split(|c: char| !c.is_ascii_alphanumeric());
            let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
            parts.join("-")
        };
        let of_file: Vec<String> = file.split(['/', '\\']).map(plain).collect();
        self.gone.iter().any(|folder| {
            let above = Path::new(folder).ancestors().filter_map(Path::to_str);
            above
                .take_while(|folder| self.is_gone(folder))
                .any(|folder| of_file.contains(&plain(folder)))
        })
    }
}

/// Whether one of `places` is `folder` or below it.
fn has_in(places: &BTreeSet<String>, folder: &str) -> bool {
    let folder = spelled(folder);
    let is_in = |place: &String| {
        let below = place.strip_prefix(&folder);
        below.is_some_and(|below| below.is_empty() || below.starts_with('/'))
    };
    !folder.is_empty() && places.iter().any(is_in)
}

/// Takes out what else has words of `gone`, which is out of the record already. `links` says
/// where the folders lead that it was seen in ([`links`]).
pub(super) fn copies(conn: &Connection, gone: &[Row], links: &[(String, String)]) -> Result<()> {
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
    let places = Places::of(conn, gone, links)?;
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
        now(conn, session, lost, &places, &|path| is_gone(session, path))?;
    }
    folders(conn, &places)?;
    old_answers(conn, gone)
}

/// The names of the folders nothing is left of, from every table that has one beside the
/// entries, and the pages crag read there.
fn folders(conn: &Connection, places: &Places) -> Result<()> {
    let is_gone = |folder: &str| places.is_gone(folder);
    let changes = [
        // Where a hook ran last.
        (
            "harness_sightings",
            "last_cwd",
            "UPDATE harness_sightings SET last_cwd = NULL",
        ),
        // Which notes a prompt there was given.
        ("notes_shown_in", "folder", "DELETE FROM notes_shown_in"),
        // The session goes on, and stands nowhere until its next hook says where.
        (
            "session_now",
            "folder",
            "UPDATE session_now SET folder = ''",
        ),
        super::BEGAN_THERE,
    ];
    super::out_of_folders(conn, &changes, &is_gone)?;
    let of_no_note = [
        (
            "save_attempts",
            "folder",
            "UPDATE save_attempts SET folder = NULL",
        ),
        ("project_folders", "folder", "DELETE FROM project_folders"),
    ];
    let has_no_note = |folder: &str| is_gone(folder) && !has_in(&places.noted, folder);
    super::out_of_folders(conn, &of_no_note, &has_no_note)?;
    purge(conn, "git_watermarks", &["repo_path"], &mut |of| {
        is_gone(&of[0])
    })?;
    crate::pages::leave(conn, &is_gone)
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
    places: &Places,
    is_gone: &dyn Fn(&str) -> bool,
) -> Result<()> {
    let Some(was) = &lost.now else {
        return Ok(());
    };
    let mut now = was.clone();
    if let Some((.., last)) = lost.last.as_ref().filter(|_| places.is_gone(&now.folder)) {
        now.folder.clone_from(last);
    }
    let state = &mut now.state;
    state.files.retain(|(_, path)| !is_gone(path));
    let searches = std::mem::take(&mut state.asked).into_iter();
    let searches = searches.filter(|search| !lost.quotes.contains(&one_line(search)));
    state.asked = searches.filter_map(|s| lost.left_of(&s)).collect();
    let runs = std::mem::take(&mut state.started).into_iter().enumerate();
    let runs = runs.filter(|(place, run)| !lost.began(*place, run));
    state.started = runs
        .map(|(_, run)| Started {
            what: lost.left_of(&run.what).unwrap_or_default(),
            ..run
        })
        .collect();
    // It is only read to see which runs ended, and found by the session when it is not here.
    if state.started.is_empty() || places.is_named_after(&state.transcript) {
        state.transcript.clear();
    }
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
