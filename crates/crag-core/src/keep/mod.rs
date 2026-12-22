//! What crag leaves alone: folders it is kept out of, a pause, sessions that were
//! forgotten, agents it was removed from.
//!
//! One function decides, [`Rules::may`], over one [`Moment`]. A hook, the MCP
//! bridge, everything that writes a session down, an import of old transcripts
//! and [`crate::forget`] all ask it. In a moment it refuses, crag does nothing at
//! all: it records nothing and hands over no notes. That is one rule to explain,
//! and one that can be checked.
//!
//! The rules are in `privacy.toml` in crag's folder (`~/.crag`), one file for the
//! computer and not one for each ledger: a pause has to hold for an agent that
//! uses another ledger than the shell it was given in. A file that cannot be read
//! stops everything ([`Why::Unreadable`]), since nobody can know what it said.
//!
//! A refusal reaches further than the moment it is about ([`Held`]). An answer
//! repeats what was asked and what was read, so after a refused moment nothing is
//! kept until something is typed again, and a session in which something was typed
//! in a folder that is left alone is left alone from then on.
//!
//! Every function takes crag's folder and none needs the daemon.

mod names;
#[cfg(test)]
mod tests;

use crate::store::stamp;
use anyhow::{bail, Context, Result};
use names::{key, Look, Reach, Spelled};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The file that keeps crag out of the folder it is in, and of everything below
/// it, from the top of that folder. A repository can carry it. What is in the
/// file does not matter.
pub const MARKER: &str = ".crag/keep-out";

/// What stands for every agent in [`Kept::uninstalled`], also those crag has no
/// name for.
pub const EVERY_AGENT: &str = "*";

/// One thing that happened, or is about to: what [`Rules::may`] decides about.
#[derive(Debug, Default, Clone, Copy)]
pub struct Moment<'a> {
    pub agent: Option<&'a str>,
    pub session: Option<&'a str>,
    /// Every folder the session stands in. One that is left alone is enough.
    pub places: &'a [PathBuf],
    /// Whether something was typed, which begins a turn.
    pub typed: bool,
    pub said: Said<'a>,
    /// When it happened, for something out of an old transcript. `None` is now.
    pub at: Option<u64>,
}

/// The words of a moment. A path among them that leads into a folder that is left
/// alone counts like standing there.
#[derive(Debug, Default, Clone, Copy)]
pub struct Said<'a> {
    /// A command line, any word of which can be a path.
    pub command: &'a str,
    /// The other arguments of a call. Each can be a path as a whole.
    pub values: &'a [String],
    /// Something printed, typed or answered. A word with a slash in it can be a
    /// path; `docs` alone is a word.
    pub text: &'a str,
}

/// Why crag does nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// `privacy.toml` cannot be read, and what is wrong with it.
    Unreadable(String),
    /// The session was forgotten.
    Forgotten,
    /// crag was removed from the agent.
    Uninstalled,
    /// Until when, in microseconds; `None` until somebody ends it.
    Paused(Option<u64>),
    /// A folder on the list of this computer.
    Folder(String),
    /// A folder with a [`MARKER`]: the file.
    Marked(String),
    /// Something was typed in such a folder earlier in this session.
    Began,
    /// Something was refused since the last thing that was typed.
    Turn,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const QUIET: &str = "It records nothing and hands over no notes";
        match self {
            Why::Unreadable(why) => write!(
                f,
                "crag cannot read its own file privacy.toml ({why}), so it does not know what to \
                 leave alone. {QUIET} until the file is right."
            ),
            Why::Forgotten => f.write_str(
                "This session was forgotten, as somebody asked. crag records nothing more of it.",
            ),
            Why::Uninstalled => {
                f.write_str("crag was removed from this agent. `crag init` connects it again.")
            }
            Why::Paused(Some(until)) => {
                write!(f, "crag is paused until {}. {QUIET}.", minute(*until))
            }
            Why::Paused(None) => write!(
                f,
                "crag is paused. {QUIET} until somebody runs `crag resume`."
            ),
            Why::Folder(folder) => {
                write!(f, "crag was told to leave {folder} alone. {QUIET} there.")
            }
            Why::Marked(file) => write!(
                f,
                "crag leaves this folder alone, because of the file {file}. {QUIET} there."
            ),
            Why::Began => f.write_str(
                "This session was used in a folder crag leaves alone, so crag records nothing \
                 more of it.",
            ),
            Why::Turn => f.write_str(
                "This turn was about something crag leaves alone, so crag records nothing more \
                 of it until something is typed again.",
            ),
        }
    }
}

impl Why {
    /// What an agent is told. It is told once ([`tell_once`]), and has crag's
    /// tools whatever it is told.
    pub fn for_the_agent(&self) -> String {
        let said = self.to_string();
        let who = if said.starts_with("crag ") {
            ""
        } else {
            "crag: "
        };
        format!("{who}{said} Do not call crag's save and recall for it.")
    }

    /// The name of what is told once.
    fn kind(&self) -> &'static str {
        match self {
            Why::Unreadable(_) => "unreadable",
            Why::Forgotten => "forgotten",
            Why::Uninstalled => "uninstalled",
            Why::Paused(_) => "paused",
            Why::Folder(_) | Why::Marked(_) | Why::Began | Why::Turn => "folder",
        }
    }
}

fn minute(micros: u64) -> String {
    crate::clock::local_minute(&stamp::iso_of_micros(micros))
}

// --- The file

/// What `privacy.toml` holds. A field this version does not know makes the file
/// unreadable: it may be a rule.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Kept {
    /// The agents crag was removed from, so that one that is still open stops too.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    uninstalled: Vec<String>,
    /// The sessions that were forgotten, each as the hash of its id.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    forgotten: Vec<String>,
    /// The pause that began last, which can be over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pause: Option<Pause>,
    #[serde(rename = "folder", skip_serializing_if = "Vec::is_empty")]
    folders: Vec<Folder>,
    /// The pauses before that one. An import of old transcripts leaves out what
    /// happened in them.
    #[serde(rename = "paused", skip_serializing_if = "Vec::is_empty")]
    earlier: Vec<Pause>,
    #[serde(rename = "forgotten_folder", skip_serializing_if = "Vec::is_empty")]
    forgotten_folders: Vec<ForgottenFolder>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pause {
    since: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    until: Option<String>,
}

/// A folder crag is kept out of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    /// Where it is, as the system says it.
    pub path: String,
    /// How it was named, when a link leads there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A folder whose record was erased: the hash of its [`key`], and until when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForgottenFolder {
    hash: String,
    before: String,
}

fn file(crag_home: &Path) -> PathBuf {
    crag_home.join("privacy.toml")
}

fn hash(text: &str) -> String {
    crate::identity::sha256_hex(text.as_bytes())
}

/// The instants of a pause, in microseconds. An error for a text that is none.
fn times(pause: &Pause) -> std::result::Result<(u64, Option<u64>), String> {
    let time =
        |text: &str| stamp::parse_iso_micros(text).ok_or_else(|| format!("{text:?} is not a time"));
    let until = pause.until.as_deref().map(time).transpose()?;
    Ok((time(&pause.since)?, until))
}

fn parse(text: &str) -> std::result::Result<Kept, String> {
    let kept: Kept = toml::from_str(text).map_err(|e| crate::words::one_line(e.message()))?;
    for pause in kept.pause.iter().chain(&kept.earlier) {
        times(pause)?;
    }
    for folder in &kept.forgotten_folders {
        stamp::parse_iso_micros(&folder.before)
            .ok_or_else(|| format!("{:?} is not a time", folder.before))?;
    }
    if kept.folders.iter().any(|f| f.path.trim().is_empty()) {
        return Err("a folder has no path".into());
    }
    Ok(kept)
}

/// The file as it is. There is none until somebody asked for something.
fn read(crag_home: &Path) -> std::result::Result<Kept, String> {
    let path = file(crag_home);
    for left in [2, 1, 0] {
        match std::fs::read_to_string(&path) {
            Ok(text) => return parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Kept::default()),
            // Windows can refuse a file for the instant another one takes its
            // name.
            Err(_) if left > 0 => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    }
    unreachable!("the last try returns")
}

/// Changes the file, one command at a time: two that run at once both have their
/// effect. Nothing is changed in a file that cannot be read.
pub fn change<T>(crag_home: &Path, f: impl FnOnce(&mut Kept) -> T) -> Result<T> {
    std::fs::create_dir_all(crag_home)
        .with_context(|| format!("making the folder {}", crag_home.display()))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(crag_home.join("privacy.lock"))
        .context("opening privacy.lock")?;
    lock.lock().context("waiting for privacy.lock")?;
    let path = file(crag_home);
    let mut kept = match read(crag_home) {
        Ok(kept) => kept,
        Err(why) => bail!(
            "{} cannot be read: {why}. Put it right or delete it. Until then crag records \
             nothing and hands over no notes",
            path.display()
        ),
    };
    let before = kept.clone();
    let done = f(&mut kept);
    if kept != before {
        let text = format!(
            "# What crag leaves alone on this computer. The commands crag keep-out, crag pause,\n\
             # crag resume and crag forget change it. If crag cannot read this file, it records\n\
             # nothing.\n{}",
            toml::to_string(&kept)?
        );
        crate::private_file::write(&path, &text)
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(done)
}

impl Kept {
    pub fn folders(&self) -> &[Folder] {
        &self.folders
    }

    /// Keeps crag out of a folder. `false` when it is out of it already.
    pub fn add_folder(&mut self, folder: Folder) -> bool {
        let is_new = !self.folders.iter().any(|f| f.is(&folder.path));
        if is_new {
            self.folders.push(folder);
        }
        is_new
    }

    /// Lets crag into a folder again, named in any way it was. `false` when it is
    /// not on the list.
    pub fn remove_folder(&mut self, path: &str) -> bool {
        let before = self.folders.len();
        self.folders.retain(|f| !f.is(path));
        self.folders.len() < before
    }

    /// Pauses from `now` until `until`. One that is on goes on from when it began.
    pub fn begin_pause(&mut self, now: u64, until: Option<u64>) {
        let until = until.map(stamp::iso_of_micros);
        match &mut self.pause {
            Some(on) if holds(on, now) => on.until = until,
            pause => {
                let since = stamp::iso_of_micros(now);
                self.earlier.extend(pause.replace(Pause { since, until }));
            }
        }
    }

    /// Ends the pause, and says since when it was on. `None` when none is.
    pub fn end_pause(&mut self, now: u64) -> Option<u64> {
        let on = self.pause.as_ref().filter(|on| holds(on, now))?.clone();
        self.earlier.push(Pause {
            until: Some(stamp::iso_of_micros(now)),
            since: on.since.clone(),
        });
        self.pause = None;
        times(&on).ok().map(|(since, _)| since)
    }

    /// Nothing more is recorded of these sessions, and no import brings them back.
    pub fn forget_sessions(&mut self, ids: &[String]) {
        for id in ids {
            let hash = hash(id);
            if !self.forgotten.contains(&hash) {
                self.forgotten.push(hash);
            }
        }
    }

    /// No import brings back what happened in a folder before `now`.
    pub fn forget_folder(&mut self, folder: &Folder, now: u64) {
        for path in folder.names() {
            let hash = hash(&key(path));
            self.forgotten_folders.retain(|f| f.hash != hash);
            let before = stamp::iso_of_micros(now);
            self.forgotten_folders
                .push(ForgottenFolder { hash, before });
        }
    }

    /// crag was removed from these agents.
    pub fn remove_agents<'a>(&mut self, agents: impl IntoIterator<Item = &'a str>) {
        for agent in agents {
            if !self.uninstalled.iter().any(|a| a == agent) {
                self.uninstalled.push(agent.into());
            }
        }
    }

    /// crag was connected to these agents.
    pub fn add_agents(&mut self, agents: &[&str]) {
        self.uninstalled
            .retain(|a| a != EVERY_AGENT && !agents.contains(&a.as_str()));
    }

    pub fn uninstalled(&self) -> &[String] {
        &self.uninstalled
    }
}

impl Folder {
    /// The folder at `path`, which has to be there.
    pub fn at(path: &Path) -> std::io::Result<Folder> {
        let path = std::path::absolute(path)?;
        let real = |path: &Path| path.canonicalize().map(|p| names::text_of(&p));
        let there = real(&path)?;
        // Without the `..` in it, which is another folder when a link comes before.
        let named = names::joined("", &names::text_of(&path));
        let is_link =
            key(&named) != key(&there) && real(Path::new(&named)).is_ok_and(|leads| leads == there);
        Ok(Folder {
            link: is_link.then_some(named),
            path: there,
        })
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.path.as_str()).chain(self.link.as_deref())
    }

    fn is(&self, path: &str) -> bool {
        self.names().any(|name| key(name) == key(path))
    }
}

/// Whether a pause is on at `now`. A clock that was set back does not end one.
fn holds(pause: &Pause, now: u64) -> bool {
    times(pause).is_ok_and(|(_, until)| until.is_none_or(|until| now < until))
}

// --- Deciding

/// The rules of this computer, as the file says them now.
pub struct Rules {
    kept: std::result::Result<Kept, String>,
    /// The folders, each in every way a path can name it.
    spelled: Vec<Spelled>,
    /// The home folder, which `~` stands for.
    home: String,
}

/// Reads the rules in crag's folder.
pub fn load(crag_home: &Path) -> Rules {
    Rules::of(read(crag_home), crag_home)
}

impl Rules {
    fn of(kept: std::result::Result<Kept, String>, crag_home: &Path) -> Rules {
        let home = crag_home.parent().unwrap_or(Path::new(""));
        let home = names::text_of(home);
        let folders = kept.iter().flat_map(|kept| &kept.folders);
        let spelled = folders
            .flat_map(Folder::names)
            .map(|path| Spelled::new(path, &home))
            .collect();
        Rules {
            kept,
            spelled,
            home,
        }
    }

    /// The rules of a computer that keeps crag out of this one folder.
    pub(crate) fn only(folder: &Folder, crag_home: &Path) -> Rules {
        let kept = Kept {
            folders: vec![folder.clone()],
            ..Kept::default()
        };
        Rules::of(Ok(kept), crag_home)
    }

    pub fn kept(&self) -> std::result::Result<&Kept, &str> {
        self.kept.as_ref().map_err(String::as_str)
    }

    /// Whether crag may record this moment, and hand notes over in it. This is the
    /// whole of what decides that.
    pub fn may(&self, m: &Moment) -> std::result::Result<(), Why> {
        let look = Look::new(self, Reach::Whole);
        self.decide(m, &look).map_err(|(why, _)| why)
    }

    /// The same, and whether it is because of where the session stands.
    fn decide(&self, m: &Moment, look: &Look) -> std::result::Result<(), (Why, bool)> {
        let kept = match &self.kept {
            Ok(kept) => kept,
            Err(why) => return Err((Why::Unreadable(why.clone()), false)),
        };
        if m.session.is_some_and(|id| self.forgot(id)) {
            return Err((Why::Forgotten, false));
        }
        // An import is asked for by name, and brings what an agent did before.
        let is_removed = |agent: &str| kept.uninstalled.iter().any(|a| a == agent);
        if m.at.is_none() && (is_removed(EVERY_AGENT) || m.agent.is_some_and(is_removed)) {
            return Err((Why::Uninstalled, false));
        }
        let pause = match m.at {
            None => kept
                .pause
                .as_ref()
                .filter(|p| holds(p, stamp::now_micros())),
            Some(at) => kept
                .pause
                .iter()
                .chain(&kept.earlier)
                .find(|p| times(p).is_ok_and(|(since, _)| since <= at) && holds(p, at)),
        };
        if let Some(pause) = pause {
            let until = times(pause).ok().and_then(|(_, until)| until);
            return Err((Why::Paused(until), false));
        }
        look.is_at(m.at);
        for place in m.places {
            look.place(place).map_err(|why| (why, true))?;
        }
        look.words(m.places, &m.said).map_err(|why| (why, false))
    }

    fn has_forgotten(&self) -> bool {
        let kept = self.kept.as_ref();
        kept.is_ok_and(|kept| !kept.forgotten_folders.is_empty())
    }

    /// Whether the folder with this hash was forgotten after `at`.
    fn is_forgotten(&self, hash: &str, at: u64) -> bool {
        let folders = self.kept.iter().flat_map(|kept| &kept.forgotten_folders);
        folders
            .filter(|f| f.hash == hash)
            .any(|f| stamp::parse_iso_micros(&f.before).is_some_and(|before| at < before))
    }

    /// Whether this session was forgotten.
    pub fn forgot(&self, session: &str) -> bool {
        let hash = hash(session);
        self.kept
            .as_ref()
            .is_ok_and(|kept| kept.forgotten.contains(&hash))
    }

    /// Why crag is kept out of a folder, whatever else is the case.
    pub fn keeps_out_of(&self, folder: &Path) -> Option<Why> {
        Look::new(self, Reach::Whole).place(folder).err()
    }

    /// Whether anything at all goes on: no pause, a file that can be read, and an
    /// agent left that crag is connected to. For work that is about no session,
    /// like sending counts.
    pub fn runs(&self) -> std::result::Result<(), Why> {
        self.may(&Moment::default())
    }
}

/// What came before in a session, as far as it decides about what comes next.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    /// Something was typed in a folder that is left alone.
    began: bool,
    /// Something was refused since the last thing that was typed.
    turn: bool,
}

impl Held {
    /// [`Rules::may`] for the next moment of a session. The moments have to come in
    /// the order they happened.
    pub fn may(&mut self, rules: &Rules, m: &Moment) -> std::result::Result<(), Why> {
        self.next(rules, m, &Look::new(rules, Reach::Whole))
    }

    fn next(&mut self, rules: &Rules, m: &Moment, look: &Look) -> std::result::Result<(), Why> {
        if self.began {
            return Err(Why::Began);
        }
        match rules.decide(m, look) {
            Ok(()) if m.typed => self.turn = false,
            Ok(()) if self.turn => return Err(Why::Turn),
            Ok(()) => {}
            // crag is gone from there, and leaves no mark either.
            Err((Why::Uninstalled, _)) => return Err(Why::Uninstalled),
            Err((why, is_place)) => {
                self.turn = true;
                self.began = is_place && m.typed;
                return Err(why);
            }
        }
        Ok(())
    }

    /// What is written down of the session.
    fn of(crag_home: &Path, session: &str) -> Held {
        let is_marked = |what| mark(crag_home, session, what).exists();
        Held {
            began: is_marked(BEGAN),
            turn: is_marked(TURN),
        }
    }
}

/// The same decision over what is over: the moments of old sessions, each session's
/// in the order they happened. An import and [`crate::forget`] ask this.
pub struct Past<'r> {
    rules: &'r Rules,
    look: Look<'r>,
    held: HashMap<String, Held>,
}

impl<'r> Past<'r> {
    pub fn new(rules: &'r Rules) -> Past<'r> {
        Past::reaching(rules, Reach::Whole)
    }

    /// For the record this ledger already has: only the list decides.
    pub(crate) fn of_record(rules: &'r Rules) -> Past<'r> {
        Past::reaching(rules, Reach::List)
    }

    fn reaching(rules: &'r Rules, reach: Reach) -> Past<'r> {
        Past {
            rules,
            look: Look::new(rules, reach),
            held: HashMap::new(),
        }
    }

    pub fn may(&mut self, m: &Moment) -> std::result::Result<(), Why> {
        let place = || m.places.first().map(|p| p.to_string_lossy().to_string());
        let whose = m.session.map(String::from).or_else(place);
        let held = self.held.entry(whose.unwrap_or_default()).or_default();
        held.next(self.rules, m, &self.look)
    }

    /// The decision about one moment alone.
    pub fn may_alone(&self, m: &Moment) -> std::result::Result<(), Why> {
        self.rules.decide(m, &self.look).map_err(|(why, _)| why)
    }
}

/// Whether crag may record this moment, and hand notes over in it, by the rules
/// in crag's folder and by what came before in the session. Writes nothing.
pub fn may(crag_home: &Path, m: &Moment) -> std::result::Result<(), Why> {
    let mut held = held(crag_home, m);
    held.may(&load(crag_home), m)
}

/// [`may`] where a moment first reaches crag, a hook. What it comes to is written
/// down for the rest of the session.
pub fn may_begin(crag_home: &Path, m: &Moment) -> std::result::Result<(), Why> {
    let before = held(crag_home, m);
    let mut held = before;
    let done = held.may(&load(crag_home), m);
    if let Some(session) = m.session {
        for (what, was, is) in [
            (BEGAN, before.began, held.began),
            (TURN, before.turn, held.turn),
        ] {
            if is {
                make_mark(crag_home, session, what);
            } else if was {
                let _ = std::fs::remove_file(mark(crag_home, session, what));
            }
        }
    }
    done
}

fn held(crag_home: &Path, m: &Moment) -> Held {
    let live = m.session.filter(|_| m.at.is_none());
    live.map_or_else(Held::default, |id| Held::of(crag_home, id))
}

/// Runs `write` in one transaction, if crag may keep what `m` is about. That is
/// asked once nobody else can write: a session that is being forgotten is either
/// refused here, or was written before and is erased with the rest.
pub fn writing<T>(
    conn: &Connection,
    crag_home: &Path,
    m: &Moment,
    write: impl FnOnce(&Connection) -> Result<T>,
) -> Result<std::result::Result<T, Why>> {
    let change = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if let Err(why) = may(crag_home, m) {
        return Ok(Err(why));
    }
    let done = write(&change)?;
    change.commit()?;
    Ok(Ok(done))
}

// --- Marks: one empty file each, named by the hash of a session

const BEGAN: &str = "began";
const TURN: &str = "turn";

/// How long a mark stays. It is made anew while it is still needed.
const MARKS_STAY: Duration = Duration::from_secs(30 * 86_400);

fn marks(crag_home: &Path) -> PathBuf {
    crag_home.join("quiet")
}

fn mark(crag_home: &Path, session: &str, what: &str) -> PathBuf {
    marks(crag_home).join(format!("{}.{what}", &hash(session)[..32]))
}

fn age(path: &Path) -> Option<Duration> {
    path.metadata().ok()?.modified().ok()?.elapsed().ok()
}

/// Makes a mark, and removes those nobody needs any more. `false` when it was
/// there.
fn make_mark(crag_home: &Path, session: &str, what: &str) -> bool {
    let path = mark(crag_home, session, what);
    let was_there = path.exists();
    if was_there && age(&path).is_none_or(|age| age < MARKS_STAY / 30) {
        return false;
    }
    let folder = marks(crag_home);
    let _ = std::fs::create_dir_all(&folder);
    let made = std::fs::write(&path, "").is_ok();
    for old in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        if age(&old.path()).is_some_and(|age| age > MARKS_STAY) {
            let _ = std::fs::remove_file(old.path());
        }
    }
    made && !was_there
}

/// Whether the agent of this session has still to be told `why`. It is asked
/// once: whoever gets a `true` tells it. A session without an id is never told,
/// or it would be told each time.
pub fn tell_once(crag_home: &Path, session: Option<&str>, why: &Why) -> bool {
    let told = format!("told-{}", why.kind());
    *why != Why::Turn && session.is_some_and(|id| make_mark(crag_home, id, &told))
}

/// Sessions that were left alone because of where they began are asked about anew.
/// For when crag is let into a folder again.
pub fn start_over(crag_home: &Path) {
    let marks = std::fs::read_dir(marks(crag_home)).into_iter().flatten();
    for path in marks.flatten().map(|entry| entry.path()) {
        if path.extension().is_some_and(|what| what == BEGAN) {
            let _ = std::fs::remove_file(path);
        }
    }
}
