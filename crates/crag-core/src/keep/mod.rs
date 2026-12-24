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
//! stops everything ([`Why::Unreadable`]), since nobody can know what it said. That
//! is also so for one that was cut off, which its last line shows, and for one that
//! is gone, which a second file beside it shows ([`guard`]).
//!
//! A refusal reaches further than the moment it is about ([`Held`]). An answer
//! repeats what was asked and what was read, so after a refused moment nothing is
//! kept until something is typed again. What an agent finds out in the background
//! comes later than that, so it is never kept from a session in which something was
//! refused. A session in which something was typed in a folder that is left alone is
//! left alone from then on. All of it holds for a whole family of sessions
//! ([`Moment::family`]): what one agent of it read, the others hear of.
//!
//! Every function takes crag's folder.

mod names;
#[cfg(test)]
mod tests;

use crate::store::stamp;
use anyhow::{bail, Context, Result};
pub use names::folder_of_uri;
pub(crate) use names::key;
use names::{Look, Reach, Spelled};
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
    /// The sessions this one works for or hears from: some agents run a subagent in a
    /// session of its own.
    pub family: &'a [String],
    /// Every folder the session stands in. One that is left alone is enough.
    pub places: &'a [PathBuf],
    /// Whether a person typed something, which begins a turn.
    pub typed: bool,
    /// Whether it says what was found out before, or by another agent: a notice of the
    /// agent program ([`is_notice`]), what a background task came to ([`is_fetched`]).
    pub relayed: bool,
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
    /// Something was refused earlier in this session, and this can be about it.
    Earlier,
    /// It names more folders than can be looked at.
    TooMany,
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
                "This session was used in a folder crag was told to leave alone or to forget, so \
                 crag records nothing more of it.",
            ),
            Why::Turn => f.write_str(
                "This turn was about something crag leaves alone, so crag records nothing more \
                 of it until something is typed again.",
            ),
            Why::Earlier => f.write_str(
                "This can be about something in this session that crag leaves alone, so crag does \
                 not record it.",
            ),
            Why::TooMany => f.write_str(
                "This names more folders than crag can look at, so crag leaves it alone.",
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
            Why::Folder(_) | Why::Marked(_) | Why::Began => "folder",
            Why::Turn | Why::Earlier | Why::TooMany => "turn",
        }
    }

    /// Whether it is about what the session knows, and not about crag as a whole. A note
    /// its agent saved all the same is taken back then
    /// ([`crate::forget::take_back`]).
    pub fn is_about_the_session(&self) -> bool {
        !matches!(
            self,
            Why::Unreadable(_) | Why::Uninstalled | Why::Paused(_) | Why::TooMany
        )
    }

    /// The folder it is about, as its [`key`].
    fn folder(&self) -> Option<String> {
        match self {
            Why::Folder(folder) => Some(key(folder)),
            Why::Marked(file) => Some(key(file.strip_suffix(MARKER)?)),
            _ => None,
        }
    }
}

/// The tags an agent program puts around its own notices when it hands them to the
/// model as a prompt: Claude Code's about background tasks and agents.
const NOTICES: [&str; 2] = ["<task-notification>", "<agent-notification>"];

/// Whether `prompt` is a notice of the agent program and not something a person
/// typed: it opens with one of [`NOTICES`], after any reminder of the program.
pub fn is_notice(prompt: &str) -> bool {
    let mut rest = prompt.trim_start();
    while let Some(after) = rest.strip_prefix("<system-reminder>") {
        match after.split_once("</system-reminder>") {
            Some((_, after)) => rest = after.trim_start(),
            None => return false,
        }
    }
    NOTICES.iter().any(|tag| rest.starts_with(tag))
}

/// The tools that give what a task in the background printed or an agent there
/// answered, in small letters and without the marks in their names.
const FETCHES: [&str; 12] = [
    "taskoutput",
    "bashoutput",
    "agentoutput",
    "agentoutputtool",
    "writestdin",
    "wait",
    "waitagent",
    "readbash",
    "readpowershell",
    "readagent",
    "readsubagent",
    "readbackgroundoutput",
];

/// Whether a tool call gives what came of a task in the background. Claude Code
/// writes that to a file, and its agent reads the file like any other.
pub fn is_fetched(tool: &str, said: &Said) -> bool {
    let plain = tool.chars().filter(|c| c.is_alphanumeric());
    let plain = plain.collect::<String>().to_lowercase();
    let is_file = |text: &str| {
        let text = text.replace('\\', "/");
        let after = text.split("/tasks/").skip(1);
        after
            .filter_map(|after| after.split([' ', '"', '\'', '\n']).next())
            .any(|name| name.ends_with(".output"))
    };
    FETCHES.contains(&plain.as_str())
        || is_file(said.command)
        || said.values.iter().any(|value| is_file(value))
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
    /// What the disk knows it by ([`id_of`]), to find it again where it was moved to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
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

/// Says that there are rules, so that a [`file`] that is gone is not taken for one
/// that never was.
fn guard(crag_home: &Path) -> PathBuf {
    crag_home.join("privacy.there")
}

const GUARD: &str = "\
crag was told to leave something alone. What that is, is in privacy.toml beside this
file. While privacy.toml is missing, crag records nothing. `crag keep-out reset` starts
over without any rule.
";

/// The last line of [`file`]. One without it was cut off.
const END: &str = "# The file ends here.";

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
    let kept: Kept = toml::from_str(text).map_err(|e| {
        let is_new = e.message().starts_with("unknown field");
        let what = match is_new {
            true => "has a rule this version of crag does not know",
            false => "cannot be understood",
        };
        match e.span().and_then(|at| text.get(..at.start)) {
            Some(before) => format!("line {} {what}", before.matches('\n').count() + 1),
            None => format!("it {what}"),
        }
    })?;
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
    if !text.trim_end().ends_with(END) {
        return Err("its last line is missing, so more of it can be gone".into());
    }
    Ok(kept)
}

/// The file as it is. There is none until somebody asked for something.
fn read(crag_home: &Path) -> std::result::Result<Kept, String> {
    let path = file(crag_home);
    for left in [2, 1, 0] {
        match std::fs::read_to_string(&path) {
            Ok(text) => return parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // The second is a link to a place that is not there now.
                if guard(crag_home).exists() || path.symlink_metadata().is_ok() {
                    return Err("the file is gone".into());
                }
                return Ok(Kept::default());
            }
            // Windows can refuse a file for the instant another one takes its
            // name.
            Err(_) if left > 0 => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    }
    unreachable!("the last try returns")
}

/// What a person can do about a file that cannot be read.
pub const REPAIR: &str = "Put it right, or run `crag keep-out reset`: that takes every rule away, \
                          and crag is in every folder again";

/// The rules of one command at a time.
fn locked(crag_home: &Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(crag_home)
        .with_context(|| format!("making the folder {}", crag_home.display()))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(crag_home.join("privacy.lock"))
        .context("opening privacy.lock")?;
    lock.lock().context("waiting for privacy.lock")?;
    Ok(lock)
}

/// Changes the file, one command at a time: two that run at once both have their
/// effect. Nothing is changed in a file that cannot be read.
pub fn change<T>(crag_home: &Path, f: impl FnOnce(&mut Kept) -> T) -> Result<T> {
    let _lock = locked(crag_home)?;
    let path = file(crag_home);
    let mut kept = match read(crag_home) {
        Ok(kept) => kept,
        Err(why) => bail!(
            "{} cannot be read: {why}. Nothing was changed, and crag records nothing until it is \
             right. {REPAIR}",
            crate::paths::slash(&path)
        ),
    };
    let before = kept.clone();
    let done = f(&mut kept);
    if kept != before {
        let text = format!(
            "# What crag leaves alone on this computer. The commands crag keep-out, crag pause,\n\
             # crag resume and crag forget change it. If crag cannot read this file, it records\n\
             # nothing.\n{}\n{END}\n",
            toml::to_string(&kept)?
        );
        crate::private_file::write(&path, &text)
            .with_context(|| format!("writing {}", path.display()))?;
        // The rules hold already. Without the second file they are only less safe from
        // an accident.
        if kept == Kept::default() {
            let _ = std::fs::remove_file(guard(crag_home));
        } else if !guard(crag_home).exists() {
            let _ = std::fs::write(guard(crag_home), GUARD);
        }
    }
    Ok(done)
}

/// Starts over without any rule, when the file cannot be read. What is left of the
/// file is kept under the name that is returned. `None` when it can be read, and then
/// nothing is changed.
pub fn reset(crag_home: &Path) -> Result<Option<PathBuf>> {
    let _lock = locked(crag_home)?;
    if read(crag_home).is_ok() {
        return Ok(None);
    }
    let (path, old) = (file(crag_home), crag_home.join("privacy.toml.old"));
    if path.symlink_metadata().is_ok() {
        std::fs::rename(&path, &old)
            .with_context(|| format!("giving {} another name", path.display()))?;
    }
    let _ = std::fs::remove_file(guard(crag_home));
    Ok(Some(old))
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

    /// Lets crag into a folder again, named in any way it was. `None` when it is not on
    /// the list. The sessions that were used in it are for [`let_in`].
    pub fn remove_folder(&mut self, path: &str) -> Option<Folder> {
        let at = self.folders.iter().position(|f| f.is(path))?;
        Some(self.folders.remove(at))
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
        let on = self.pause.as_ref().filter(|on| holds(on, now))?;
        let (since, _) = times(on).ok()?;
        // With a clock that was set back in it, now is before it began.
        let (since, until) = (since.min(now), since.max(now));
        self.earlier.push(Pause {
            since: stamp::iso_of_micros(since),
            until: Some(stamp::iso_of_micros(until)),
        });
        self.pause = None;
        Some(since)
    }

    /// Something happened in the pause at `now`, before it began by the clock: that was
    /// set back. The pause then covers what happens from now on, also for an import.
    fn reach_back(&mut self, now: u64) {
        if let Some(on) = self.pause.as_mut().filter(|on| holds(on, now)) {
            on.since = stamp::iso_of_micros(now.saturating_sub(A_MINUTE));
        }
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
    /// A folder that is only known by its name, and need not be there.
    pub fn named(path: impl Into<String>) -> Folder {
        Folder {
            path: path.into(),
            link: None,
            id: None,
        }
    }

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
            id: id_of(Path::new(&there)),
            path: there,
        })
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.path.as_str()).chain(self.link.as_deref())
    }

    fn is(&self, path: &str) -> bool {
        self.names().any(|name| key(name) == key(path))
    }
}

/// The number the disk has for a folder, with when it was made: numbers are used again.
/// Both stay when the folder is moved or gets another name on the same disk. `None`
/// where the disk does not say, and for a share, where asking can take long.
pub(crate) fn id_of(folder: &Path) -> Option<String> {
    if names::text_of(folder).starts_with("//") {
        return None;
    }
    let made = std::fs::metadata(folder).ok()?.created().ok()?;
    let made = made.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    Some(format!("{}-{made}", number_of(folder)?))
}

#[cfg(unix)]
fn number_of(folder: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(std::fs::metadata(folder).ok()?.ino())
}

#[cfg(windows)]
fn number_of(folder: &Path) -> Option<u64> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    /// `BY_HANDLE_FILE_INFORMATION`. Only the last two are read.
    #[repr(C)]
    #[derive(Default)]
    struct Known {
        attributes: u32,
        times: [u32; 6],
        volume: u32,
        size: [u32; 2],
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(file: *mut std::ffi::c_void, known: *mut Known) -> i32;
    }
    /// `FILE_FLAG_BACKUP_SEMANTICS`, without which a folder cannot be opened.
    const A_FOLDER: u32 = 0x0200_0000;
    let mut how = OpenOptions::new();
    let file = how
        .access_mode(0)
        .custom_flags(A_FOLDER)
        .open(folder)
        .ok()?;
    let mut known = Known::default();
    // SAFETY: the handle is open for as long as `file` is, and `known` has the layout
    // the function fills.
    let done = unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut known) };
    (done != 0).then(|| u64::from(known.index_high) << 32 | u64::from(known.index_low))
}

/// In microseconds. An agent writes down when something was typed before its hook
/// runs.
const A_MINUTE: u64 = 60_000_000;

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
    /// Those that are not where they were, by their [`id_of`]: each with its path.
    moved: HashMap<String, String>,
    /// The home folder, which `~` stands for.
    home: String,
    /// The folder the file is in.
    crag_home: PathBuf,
}

/// Reads the rules in crag's folder.
pub fn load(crag_home: &Path) -> Rules {
    Rules::of(read(crag_home), crag_home)
}

impl Rules {
    fn of(kept: std::result::Result<Kept, String>, crag_home: &Path) -> Rules {
        let home = crag_home.parent().unwrap_or(Path::new(""));
        let home = names::text_of(home);
        let folders = || kept.iter().flat_map(|kept| &kept.folders);
        let spelled = folders()
            .flat_map(Folder::names)
            .map(|path| Spelled::new(path, &home))
            .collect();
        let gone = folders().filter_map(|folder| Some((folder.id.clone()?, &folder.path)));
        let gone = gone.filter(|(_, path)| !Path::new(path).exists());
        let moved = gone.map(|(id, path)| (id, path.clone())).collect();
        Rules {
            kept,
            spelled,
            moved,
            home,
            crag_home: crag_home.to_path_buf(),
        }
    }

    /// Whether the file still says what it said when it was read.
    pub fn still_hold(&self) -> bool {
        read(&self.crag_home) == self.kept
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
        let mut sessions = m
            .session
            .into_iter()
            .chain(m.family.iter().map(String::as_str));
        if sessions.any(|id| self.forgot(id)) {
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

    /// Whether crag was ever told about a folder on this computer, to leave it alone or
    /// to forget it. A [`MARKER`] in a repository says so only to whoever comes by it.
    fn name_a_folder(&self) -> bool {
        !self.spelled.is_empty() || self.has_forgotten()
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

    /// The same for many folders one after another, where the disk is asked about none
    /// twice.
    pub fn places(&self) -> Places<'_> {
        Places(Look::new(self, Reach::Whole))
    }

    /// Whether `folder`, or one above it that is below `top`, was forgotten after `at`, in
    /// microseconds. What is about all of `top` comes back when somebody works there
    /// again, and a part of it only when it is written anew.
    pub fn was_forgotten(&self, folder: &Path, top: Option<&Path>, at: u64) -> bool {
        if !self.has_forgotten() {
            return false;
        }
        let top = top.map(|top| key(&names::text_of(top)));
        let folder = key(&names::text_of(folder));
        let mut here = Some(folder.as_str());
        while let Some(one) = here.filter(|one| top.as_deref() != Some(*one)) {
            if self.is_forgotten(&hash(one), at) {
                return true;
            }
            here = one.rsplit_once('/').map(|(above, _)| above);
        }
        false
    }

    /// Whether anything at all goes on: no pause, a file that can be read, and an
    /// agent left that crag is connected to. For work that is about no session,
    /// like sending counts.
    pub fn runs(&self) -> std::result::Result<(), Why> {
        self.may(&Moment::default())
    }
}

/// [`Rules::keeps_out_of`] for many folders.
pub struct Places<'r>(Look<'r>);

impl Places<'_> {
    /// Whether crag may look into `folder`.
    pub fn may(&self, folder: &Path) -> bool {
        self.0.is_at(None);
        self.0.place(folder).is_ok()
    }
}

/// What came before in a session, as far as it decides about what comes next.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    /// Something was typed in a folder that is left alone.
    began: bool,
    /// Something was refused since the last thing that was typed.
    turn: bool,
    /// Something was refused at any time.
    refused: bool,
}

impl Held {
    /// [`Rules::may`] for the next moment of a session. The moments have to come in
    /// the order they happened.
    pub fn may(&mut self, rules: &Rules, m: &Moment) -> std::result::Result<(), Why> {
        let look = Look::new(rules, Reach::Whole);
        self.next(rules, m, &look).map_err(|(why, _)| why)
    }

    /// The same, and with a refusal the folder that something was typed in.
    fn next(
        &mut self,
        rules: &Rules,
        m: &Moment,
        look: &Look,
    ) -> std::result::Result<(), (Why, Option<String>)> {
        let is_prompt = m.typed || m.relayed;
        if self.began && !is_prompt {
            return Err((Why::Began, None));
        }
        let why = match rules.decide(m, look) {
            // crag is gone from there, and leaves no mark either.
            Err((Why::Uninstalled, _)) => return Err((Why::Uninstalled, None)),
            // Nothing was found, there was only too much to look at. Where crag was
            // told about no folder, that is no reason to leave the rest of a turn alone:
            // one search over a whole disk would silence a session of many agents.
            Err((Why::TooMany, _)) if !self.refused && !rules.name_a_folder() => {
                return Err((Why::TooMany, None));
            }
            Err((why, is_place)) => {
                (self.turn, self.refused) = (true, true);
                let folder = why.folder().filter(|_| is_place && is_prompt);
                let was_there = self.began;
                self.began |= folder.is_some();
                return Err((if was_there { Why::Began } else { why }, folder));
            }
            Ok(()) if self.began => Why::Began,
            Ok(()) if m.typed => {
                self.turn = false;
                return Ok(());
            }
            Ok(()) if self.turn => Why::Turn,
            // The agent goes on with what it is told here.
            Ok(()) if self.refused && m.relayed => {
                self.turn = true;
                Why::Earlier
            }
            Ok(()) => return Ok(()),
        };
        Err((why, None))
    }

    /// What is written down of a session.
    fn of(crag_home: &Path, session: &str) -> Held {
        let is_marked = |what| mark(crag_home, session, what).exists();
        Held {
            began: is_marked(BEGAN),
            turn: is_marked(TURN),
            refused: is_marked(REFUSED),
        }
    }

    /// What is true of one of two sessions of a family is true of both.
    fn with(self, other: Held) -> Held {
        Held {
            began: self.began || other.began,
            turn: self.turn || other.turn,
            refused: self.refused || other.refused,
        }
    }

    /// Whether anything of it has to be remembered.
    pub(crate) fn is_quiet(self) -> bool {
        self.began || self.turn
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
            look: Look::of_many(rules, reach),
            held: HashMap::new(),
        }
    }

    /// [`Rules::may`] for the next moment. A family of sessions goes by one name in
    /// [`Moment::session`], with the moments of all of them in one order.
    pub fn may(&mut self, m: &Moment) -> std::result::Result<(), Why> {
        let place = || m.places.first().map(|p| p.to_string_lossy().to_string());
        let whose = m.session.map(String::from).or_else(place);
        let held = self.held.entry(whose.unwrap_or_default()).or_default();
        let done = held.next(self.rules, m, &self.look);
        done.map_err(|(why, _)| why)
    }

    pub fn rules(&self) -> &'r Rules {
        self.rules
    }

    /// How it stands with a session after its last moment.
    pub(crate) fn held(&self, session: &str) -> Held {
        self.held.get(session).copied().unwrap_or_default()
    }

    /// The decision about one moment alone.
    pub fn may_alone(&self, m: &Moment) -> std::result::Result<(), Why> {
        self.rules.decide(m, &self.look).map_err(|(why, _)| why)
    }
}

/// Whether crag may record this moment, and hand notes over in it, by the rules
/// in crag's folder and by what came before in the session. Writes nothing.
pub fn may(crag_home: &Path, m: &Moment) -> std::result::Result<(), Why> {
    held(crag_home, m).may(&load(crag_home), m)
}

/// [`may`] where a moment first reaches crag, a hook. What it comes to is written
/// down for the rest of the session, and for its family.
pub fn may_begin(crag_home: &Path, m: &Moment) -> std::result::Result<(), Why> {
    begins(crag_home, m, &load(crag_home), true)
}

/// [`may_begin`] once more for a moment that is about to be written down. A prompt ends
/// what was refused before it and not what was refused since: it can be written long
/// after the turn went on. `was` is when the moment was, where that is some time ago.
pub fn may_be_kept(crag_home: &Path, m: &Moment, was: Option<u64>) -> std::result::Result<(), Why> {
    let rules = load(crag_home);
    let is_forgotten = |place: &PathBuf| was.is_some_and(|at| rules.was_forgotten(place, None, at));
    if m.places.iter().any(is_forgotten) {
        return Err(Why::Forgotten);
    }
    begins(crag_home, m, &rules, false)
}

/// `ends` is whether what a person typed ends the turn before.
fn begins(crag_home: &Path, m: &Moment, rules: &Rules, ends: bool) -> std::result::Result<(), Why> {
    let mut held = held(crag_home, m);
    let was_turn = held.turn && ends;
    let done = held.next(rules, m, &Look::new(rules, Reach::Whole));
    let Some(session) = m.session.filter(|_| m.at.is_none()) else {
        return done.map_err(|(why, _)| why);
    };
    match done {
        Ok(()) => {
            if was_turn && m.typed {
                let _ = std::fs::remove_file(mark(crag_home, session, TURN));
            }
            Ok(())
        }
        Err((Why::Uninstalled, _)) => Err(Why::Uninstalled),
        // It stands for itself, and the rest of the turn goes on ([`Held::next`]).
        Err((Why::TooMany, _)) if !held.refused => Err(Why::TooMany),
        Err((why, folder)) => {
            let family = m.family.iter().map(String::as_str);
            for session in std::iter::once(session).chain(family) {
                make_mark(crag_home, session, TURN);
                make_mark(crag_home, session, REFUSED);
            }
            if let Some(folder) = folder {
                mark_began(crag_home, session, &hash(&folder));
            }
            if matches!(why, Why::Paused(_)) {
                see_clock(crag_home, rules);
            }
            Err(why)
        }
    }
}

/// Lets a pause that is on reach back when the clock was set back in it.
fn see_clock(crag_home: &Path, rules: &Rules) {
    let now = stamp::now_micros();
    let pause = rules
        .kept
        .as_ref()
        .ok()
        .and_then(|kept| kept.pause.as_ref());
    let since = pause
        .and_then(|pause| times(pause).ok())
        .map(|(since, _)| since);
    if since.is_some_and(|since| now + A_MINUTE < since) {
        // What cannot be written down is only missing for an import.
        let _ = change(crag_home, |kept| kept.reach_back(now));
    }
}

/// Whether anything was ever refused in a session of this computer.
pub fn was_refused(crag_home: &Path) -> bool {
    marks(crag_home).exists()
}

fn held(crag_home: &Path, m: &Moment) -> Held {
    let family = m.family.iter().map(String::as_str);
    let live = m.session.filter(|_| m.at.is_none());
    let sessions = live
        .into_iter()
        .flat_map(|id| std::iter::once(id).chain(family.clone()));
    sessions
        .map(|id| Held::of(crag_home, id))
        .fold(Held::default(), Held::with)
}

/// Writes down for sessions what a rule means for them that was made after they saw
/// something: no hook was refused in them yet, so nothing else says so. `folder` is the
/// folder of the rule, or `None` when it was forgotten, which no command takes back.
pub(crate) fn leave_alone<'a>(
    crag_home: &Path,
    folder: Option<&Folder>,
    sessions: impl IntoIterator<Item = (&'a str, Held)>,
) {
    let about = folder.map_or_else(|| FORGOTTEN.into(), |folder| hash(&key(&folder.path)));
    for (session, held) in sessions {
        if held.is_quiet() {
            make_mark(crag_home, session, REFUSED);
        }
        if held.turn {
            make_mark(crag_home, session, TURN);
        }
        if held.began {
            mark_began(crag_home, session, &about);
        }
    }
}

/// How a session stands in which something was typed in a folder.
pub(crate) const USED_THERE: Held = Held {
    began: true,
    turn: true,
    refused: true,
};

/// Runs `write` in one transaction, if crag may keep what `m` is about. That is
/// asked once nobody else can write: a session that is being forgotten is either
/// refused here, or was written before and is erased with the rest. A refusal counts
/// for the rest of the session, like that of a hook.
pub fn writing<T>(
    conn: &Connection,
    crag_home: &Path,
    m: &Moment,
    write: impl FnOnce(&Connection) -> Result<T>,
) -> Result<std::result::Result<T, Why>> {
    let change = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if let Err(why) = may_begin(crag_home, m) {
        return Ok(Err(why));
    }
    let done = write(&change)?;
    change.commit()?;
    Ok(Ok(done))
}

// --- Marks: one small file each, named by the hash of a session

/// Holds a line for each folder something was typed in: the hash of its [`key`], or
/// [`FORGOTTEN`]. The others are empty.
const BEGAN: &str = "began";
const TURN: &str = "turn";
const REFUSED: &str = "refused";

/// In place of a folder in a [`BEGAN`]: no command lets this session in again.
const FORGOTTEN: &str = "forgotten";

/// How long a mark stays that is about one turn, or about what an agent was told. It
/// is made anew while it is still needed. What was seen in a session is known in it for
/// good, so the others stay: a session can be resumed at any time.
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

/// Makes a mark. `false` when it was there.
fn make_mark(crag_home: &Path, session: &str, what: &str) -> bool {
    let path = mark(crag_home, session, what);
    let was_there = path.exists();
    let is_new = || age(&path).is_none_or(|age| age < MARKS_STAY / 30);
    if was_there && (stays(&path) || is_new()) {
        return false;
    }
    let _ = std::fs::create_dir_all(marks(crag_home));
    let made = std::fs::write(&path, "").is_ok();
    if !stays(&path) {
        sweep(crag_home);
    }
    made && !was_there
}

fn stays(path: &Path) -> bool {
    path.extension()
        .is_some_and(|what| what == BEGAN || what == REFUSED)
}

/// Removes the marks nobody needs any more.
fn sweep(crag_home: &Path) {
    let all = std::fs::read_dir(marks(crag_home)).into_iter().flatten();
    for path in all.flatten().map(|entry| entry.path()) {
        if !stays(&path) && age(&path).is_some_and(|age| age > MARKS_STAY) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Something was typed in the folder `about` stands for.
fn mark_began(crag_home: &Path, session: &str, about: &str) {
    let path = mark(crag_home, session, BEGAN);
    let mut lines = std::fs::read_to_string(&path).unwrap_or_default();
    if lines.lines().any(|line| line == about) {
        return;
    }
    lines += about;
    lines.push('\n');
    let _ = std::fs::create_dir_all(marks(crag_home));
    let _ = std::fs::write(&path, lines);
}

/// Whether the agent of this session has still to be told `why`. It is asked
/// once: whoever gets a `true` tells it. A session without an id is never told,
/// or it would be told each time.
pub fn tell_once(crag_home: &Path, session: Option<&str>, why: &Why) -> bool {
    let told = format!("told-{}", why.kind());
    why.kind() != "turn" && session.is_some_and(|id| make_mark(crag_home, id, &told))
}

/// crag is let into `folder` again. A session that was left alone because it was used
/// there, and in no other folder that is still left alone, is one like any other.
pub fn let_in(crag_home: &Path, folder: &Folder) {
    let gone: Vec<String> = folder.names().map(|name| hash(&key(name))).collect();
    let marks = std::fs::read_dir(marks(crag_home)).into_iter().flatten();
    for path in marks.flatten().map(|entry| entry.path()) {
        if path.extension().is_none_or(|what| what != BEGAN) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let left: Vec<&str> = text
            .lines()
            .filter(|l| !gone.iter().any(|g| g == l))
            .collect();
        if left.is_empty() && !text.is_empty() {
            let _ = std::fs::remove_file(path);
        } else if left.len() < text.lines().count() {
            let _ = std::fs::write(path, left.join("\n") + "\n");
        }
    }
}
