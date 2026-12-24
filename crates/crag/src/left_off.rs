//! Where the last session left its work, put together for whoever goes on with
//! it: its own record ([`crag_core::observe::session`]), what it had put in the
//! background and nobody saw end, and what git says now of the checkouts it
//! worked in. A session's first prompt and `recall(session)` say the same.

use crate::harness::{Background, Harness};
use anyhow::Result;
use crag_core::files::disk::{Disk, There};
use crag_core::observe::{self, durable, Depth, LeftOff, Open, Place};
use crag_core::read::checkout::{self, Asked};
use crag_core::read::gitdir::{self, Repo};
use crag_core::session::{self, Started};
use crag_core::{clock, paths, Deadline};
use rusqlite::Connection;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The longest git is waited for. It runs beside the recall, so a first prompt
/// waits for what is left of this once the notes are found.
const GIT_WAIT: Duration = Duration::from_millis(300);

/// How long before the session was last heard of another working tree of the same
/// repository may have been changed, and still be said: a day, in seconds.
const LATELY: i64 = 86_400;

/// The most checkouts git is asked about, and files in none that are named.
const CHECKOUTS: usize = 3;
const OUTSIDE: usize = 2;

/// The most files named of one checkout.
const CHANGED: usize = 3;

/// A session's record with git's answer still to come.
pub(crate) struct Pending {
    left: LeftOff,
    asked: Asked,
    until: Deadline,
}

/// Read the record of `session` and ask git about where it worked, for one that
/// stands in `here`. `None` when nothing of it was kept.
pub(crate) fn begin(
    conn: &Connection,
    session: &str,
    here: Option<&str>,
    depth: Depth,
    until: Deadline,
) -> Result<Option<Pending>> {
    let home = paths::slash(crate::home_dir());
    let Some(mut left) = observe::session(conn, session, Some(&home), depth)? else {
        return Ok(None);
    };
    if let Some(now) = session::read(conn, session)? {
        left.running = running(
            left.harness.as_deref(),
            session,
            &now.state,
            Path::new(&home),
        );
    }
    let until = Deadline::within(GIT_WAIT.min(until.left()));
    let (mut open, mut repos) = places(&left.places);
    if let Some(here) = here {
        let since = clock::unix_seconds(&left.last_seen_at).unwrap_or(i64::MAX) - LATELY;
        beside(Path::new(here), since, &mut open, &mut repos);
    }
    // Work seen in a folder before it was kept out is not said from outside it.
    let rules = crag_core::keep::load(&crate::crag_home());
    open.retain(|o| rules.keeps_out_of(Path::new(&o.at)).is_none());
    left.open = open;
    Ok(Some(Pending {
        left,
        asked: checkout::ask(repos),
        until,
    }))
}

impl Pending {
    /// It, with what git has said by now or says in time.
    pub(crate) fn wait(mut self) -> LeftOff {
        for is in self.asked.answers(self.until) {
            if let Some(open) = self.left.open.iter_mut().find(|o| o.at == is.folder) {
                (open.git, open.late) = (Some(is), false);
            }
        }
        self.left
    }
}

/// The checkouts and the files outside any among `places`, last first, with the
/// checkouts git can be asked about. Where files were changed comes before where
/// commands ran.
fn places(places: &[Place]) -> (Vec<Open>, Vec<Repo>) {
    let mut disk = Disk::default();
    let (mut open, mut repos, mut outside) = (Vec::<Open>::new(), Vec::new(), Vec::new());
    let changed = places.iter().filter(|p| p.changed);
    let ran = places.iter().filter(|p| !p.changed);
    for place in changed.chain(ran) {
        let folder = match place.changed {
            true => place.path.rsplit_once('/').map_or("", |p| p.0),
            false => &place.path,
        };
        let name = place.path.rsplit('/').next().unwrap_or_default();
        // A folder that is not there now, or on a machine that may not answer, is
        // not looked into. That it was worked in is all that is said.
        let is = disk.there(folder);
        let repo = match is {
            There::Folder(_) => gitdir::discover(Path::new(folder)),
            _ => None,
        };
        let at = match &repo {
            Some(repo) => paths::slash(&repo.work),
            None if matches!(is, There::Folder(_)) => {
                let kept = place.changed && durable(&place.path) && disk.is_file(&place.path);
                if kept && outside.len() < OUTSIDE {
                    outside.push(Open {
                        at: place.path.clone(),
                        ..Default::default()
                    });
                }
                continue;
            }
            None if durable(&place.path) => folder.to_string(),
            None => continue,
        };
        if let Some(known) = open.iter_mut().find(|o| o.at == at) {
            if place.changed && known.changed.len() < CHANGED {
                known.changed.push(name.to_string());
            }
            continue;
        }
        let (late, unread) = (repo.is_some(), repo.is_none());
        if late && repos.len() == CHECKOUTS {
            continue;
        }
        repos.extend(repo);
        open.push(Open {
            at,
            changed: place
                .changed
                .then(|| name.to_string())
                .into_iter()
                .collect(),
            git: None,
            unread,
            late,
        });
    }
    open.extend(outside);
    (open, repos)
}

/// Add the other working trees of the repository at `here` that git changed
/// something of since `since`, where there is room: an agent the session sent off
/// works in one of its own, and not every harness tells a hook what it does there.
/// Those where nothing waits are not said ([`crag_core::text::left_off`]).
fn beside(here: &Path, since: i64, open: &mut Vec<Open>, repos: &mut Vec<Repo>) {
    let Some(repo) = gitdir::discover(here) else {
        return;
    };
    let lately = repo.others().into_iter().filter(|(_, at)| *at >= since);
    for (work, _) in lately {
        if repos.len() >= CHECKOUTS {
            return;
        }
        let known = |r: &Repo| r.work == work;
        let Some(tree) = gitdir::discover(&work).filter(known) else {
            continue;
        };
        let at = paths::slash(&tree.work);
        if !open.iter().any(|o| o.at == at) {
            repos.push(tree);
            open.push(Open {
                at,
                late: true,
                ..Default::default()
            });
        }
    }
}

/// The most runs that are named.
const RUNNING: usize = 4;

/// The most of a transcript that is read for what ended, in bytes. The largest
/// session seen was 155 MB.
const TRANSCRIPT: u64 = 32 << 20;

/// What the session put in the background and nobody saw end, by its name.
///
/// A hook hears of an end only when it opens a turn. One that comes while the
/// agent works is in the transcript alone, so that is read, once, by whoever goes
/// on with the session. Where it cannot be read nothing is said: most have ended.
fn running(
    harness: Option<&str>,
    session: &str,
    state: &session::State,
    home: &Path,
) -> Vec<String> {
    let of = harness.and_then(Harness::parse);
    let ways = of.and_then(|h| Some((h, h.dialect().background?)));
    let Some((of, ways)) = ways.filter(|_| !state.started.is_empty()) else {
        return Vec::new();
    };
    let transcript = match state.transcript.as_str() {
        "" => kept_of(of, session, home),
        path => Some(PathBuf::from(path)),
    };
    let Some((since, ended)) = transcript.and_then(|path| ended(&path, &ways)) else {
        return Vec::new();
    };
    let open = |s: &&Started| s.at >= since && !ended.contains(&s.id);
    let mut out: Vec<String> = Vec::new();
    for s in state.started.iter().filter(open) {
        let what = match s.what.as_str() {
            "" => &s.id,
            what => what,
        };
        if out.len() < RUNNING && !out.iter().any(|w| w == what) {
            out.push(what.to_string());
        }
    }
    out
}

/// The transcript of a session whose row does not say where that is: its folder is named
/// after one that a person had crag forget.
fn kept_of(of: Harness, session: &str, home: &Path) -> Option<PathBuf> {
    let all = crate::harness::transcripts(of, home).into_iter();
    let mut its = all.filter(|path| path.file_stem().is_some_and(|name| name == session));
    its.next()
}

/// What stands before the time of a line of a transcript, and how much of it is
/// read: to the second.
const WHEN: &[u8] = b"\"timestamp\":\"";
const WHEN_CHARS: usize = "2026-01-01T00:00:00".len();

/// Which runs the transcript at `path` says ended, and from when on it was read,
/// in seconds since 1970.
fn ended(path: &Path, ways: &Background) -> Option<(i64, Vec<String>)> {
    let mut file = std::fs::File::open(path).ok()?;
    let from = file.metadata().ok()?.len().saturating_sub(TRANSCRIPT);
    file.seek(SeekFrom::Start(from)).ok()?;
    let (mut since, mut out) = ((from == 0).then_some(0), Vec::<String>::new());
    // A piece at a time, each with the end of the one before: a word may stand
    // across two.
    const PIECE: usize = 256 << 10;
    const ACROSS: usize = 128;
    let (mut piece, mut kept) = (vec![0; PIECE + ACROSS], 0);
    loop {
        let n = file.read(&mut piece[kept..]).ok()?;
        let held = &piece[..kept + n];
        if since.is_none() {
            let at = held.windows(WHEN.len()).position(|w| w == WHEN);
            let at = at.and_then(|at| held[at + WHEN.len()..].get(..WHEN_CHARS));
            since = at.and_then(|at| clock::unix_seconds(std::str::from_utf8(at).ok()?));
        }
        ways.ended(held, &mut out);
        if n == 0 {
            return since.map(|s| (s, out));
        }
        let end = kept + n;
        kept = ACROSS.min(end);
        piece.copy_within(end - kept..end, 0);
    }
}

/// The folder a session is known by, with every link and mapped drive in it
/// resolved, so that one that came by another name finds it.
pub(crate) fn resolved(folder: &Path) -> PathBuf {
    let real = std::fs::canonicalize(folder);
    let plain = |p: PathBuf| crag_core::identity::strip_verbatim(&p.to_string_lossy()).to_string();
    real.map_or_else(|_| folder.to_path_buf(), |p| PathBuf::from(plain(p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-left-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn started(ids: &[(&str, i64)]) -> Vec<Started> {
        let one = |(id, at): &(&str, i64)| Started {
            id: id.to_string(),
            what: format!("run {id}"),
            at: *at,
        };
        ids.iter().map(one).collect()
    }

    #[test]
    fn what_ran_in_the_background_is_open_until_the_transcript_says_it_ended() {
        let dir = scratch("running");
        let file = dir.join("s.jsonl");
        let line = |what: &str| format!("{{\"timestamp\":\"2026-01-02T00:00:00Z\",{what}}}\n");
        let mut text = line(r#""content":"<task-notification>\n<task-id>b1</task-id>\n<status>""#);
        // Long enough that the pieces it is read in part it at every place.
        for n in 0..9000 {
            let pad = "x".repeat(n % 97);
            text.push_str(&line(&format!(r#""pad":"{pad}""#)));
        }
        text.push_str(&line(r#""name":"TaskStop","input":{"task_id":"b2"}"#));
        std::fs::write(&file, text).unwrap();
        let state = session::State {
            started: started(&[("b3", 9), ("b3", 9), ("b2", 8), ("b1", 7)]),
            transcript: file.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let running = |harness: &str, state: &session::State| {
            super::running(Some(harness), "one", state, &dir)
        };
        assert_eq!(running("claude-code", &state), ["run b3"]);
        // Where the row does not say where it is, it is found by its session.
        let at = dir.join(".claude/projects/-clients-acme");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::copy(&file, at.join("one.jsonl")).unwrap();
        let unsaid = session::State {
            transcript: String::new(),
            ..state.clone()
        };
        assert_eq!(running("claude-code", &unsaid), ["run b3"]);
        // A harness nobody has seen say so, and a transcript that is not there.
        assert!(running("kiro", &state).is_empty());
        let gone = session::State {
            transcript: dir.join("gone").to_string_lossy().into_owned(),
            ..state
        };
        assert!(running("claude-code", &gone).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn of_a_very_long_transcript_only_what_began_in_the_part_read_is_said() {
        let dir = scratch("long");
        let file = dir.join("s.jsonl");
        let early = "{\"timestamp\":\"2026-01-01T00:00:00Z\"}\n";
        let late = "{\"timestamp\":\"2026-01-03T00:00:00Z\"}\n";
        let many = |line: &str| line.repeat(TRANSCRIPT as usize / line.len() + 1);
        std::fs::write(&file, early.to_string() + &many(late)).unwrap();
        let at = |iso| clock::unix_seconds(iso).unwrap();
        let state = session::State {
            started: started(&[
                ("new", at("2026-01-04T00:00:00Z")),
                ("old", at("2026-01-02T00:00:00Z")),
            ]),
            transcript: file.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let told = running(Some("claude-code"), "one", &state, &dir);
        assert_eq!(told, ["run new"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
