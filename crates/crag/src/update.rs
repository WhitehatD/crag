//! `crag update`: crag keeps itself up to date.
//!
//! No process of crag stays alive, so none waits for a release. `crag tidy`, which a
//! session starts in the background at least once an hour, starts [`by_itself`] once a day
//! ([`start_if_due`]), a process of its own that looks, and ends. It does so before it does
//! anything else, also with a ledger it cannot open. Nobody waits for it, and nothing it meets
//! is said anywhere but in `crag status`.
//!
//! - **What it may replace**: a program that `tools/build/build.sh` made, where the
//!   installers put it, `bin` in crag's own folder ([`Here::not_ours`]). One built from
//!   source, a server's or a build machine's is its owner's.
//! - **What it takes**: a release that two of three signed ([`crag_release`]), that was out
//!   at the last look already and still is, so that there is a day to see that something is
//!   wrong with it and take it back. Never an older one than the one that runs.
//! - **How it goes in**: [`take_over`] has the new one try itself before it is put in place,
//!   and the old one back if it does not run there.
//!
//! `crag update` does the same now, for somebody who asks, without the day.

mod fetch;
mod kept;
mod place;
mod take_over;

use anyhow::{bail, ensure, Context, Result};
use crag_core::paths::slash;
use crag_core::store::stamp;
use crag_release::{Opened, Signatures, Trust, Version};
use kept::{Failed, State, Why, Wish};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

pub const USAGE: &str = "\
crag update: crag keeps itself up to date

USAGE:
    crag update          Bring crag up to the newest release now
    crag update check    Only look, and say what there is
    crag update off      Stay on this version
    crag update on       Keep it up to date again
    crag update back     Put the version before this one back, and stay on it

Once a day, while you work, crag asks GitHub for its newest release, in a process of its own.
A release goes in by itself a day after crag first saw it, and only when two of these three
signed it: the workflow on GitHub that built it, the owner of crag, and the owner's spare key.
It tries itself on this computer before it takes the place of the old one.

CRAG_NO_UPDATE=1 in the environment turns this off as well, and so does DO_NOT_TRACK, unless
you ran `crag update on`. CRAG_RELEASES names a mirror.
";

/// This crag's version.
pub(crate) fn version() -> &'static str {
    option_env!("CRAG_TEST_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// What this program was built for, when `tools/build/build.sh` made it whole.
const TARGET: Option<&str> = option_env!("CRAG_RELEASE_TARGET");

/// Where releases come from unless somebody named a mirror.
const RELEASES: &str = "https://github.com/WhitehatD/crag/releases";

/// How the name of a program begins that was fetched and has no place yet.
const NEW: &str = "crag.new-";

/// How long a new program may take to try itself: it may have a large ledger to copy.
const TRIES: Duration = Duration::from_secs(1800);

/// Everything that decides what becomes of updates on this computer.
pub(crate) struct Here {
    home: PathBuf,
    crag_home: PathBuf,
    db: PathBuf,
    /// This program.
    exe: PathBuf,
    target: Option<&'static str>,
    version: Version,
    trust: Trust,
    /// The variables of [`OFF`] that are set.
    set: Vec<&'static str>,
    mirror: Option<String>,
}

/// The variables that turn it off.
const OFF: [&str; 6] = [
    "CRAG_NO_UPDATE",
    "CI",
    "GITHUB_ACTIONS",
    "BUILD_BUILDID",
    "GITLAB_CI",
    DO_NOT_TRACK,
];
/// This one is not about updates alone, so whoever ran `crag update on` meant more than it.
const DO_NOT_TRACK: &str = "DO_NOT_TRACK";

impl Here {
    pub(crate) fn new(home: PathBuf, crag_home: PathBuf, db: PathBuf) -> Here {
        let is_set =
            |name: &&str| std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0");
        Here {
            home,
            crag_home,
            db,
            exe: std::env::current_exe().unwrap_or_default(),
            target: TARGET,
            version: Version::parse(version()).expect("crag's own version is one"),
            trust: trust(),
            set: OFF.into_iter().filter(is_set).collect(),
            mirror: std::env::var("CRAG_RELEASES").ok(),
        }
    }

    /// Where the installers put crag, and where its agents look for it.
    fn place(&self) -> PathBuf {
        let name = format!("crag{}", std::env::consts::EXE_SUFFIX);
        self.crag_home.join("bin").join(name)
    }

    /// Why this program is not crag's to replace.
    fn not_ours(&self) -> Option<&'static str> {
        let place = self.place();
        let is_link = std::fs::symlink_metadata(&place).is_ok_and(|m| m.is_symlink());
        let is_there = || match (self.exe.canonicalize(), place.canonicalize()) {
            (Ok(exe), Ok(place)) => exe == place,
            _ => false,
        };
        match self.target {
            None => Some("this crag was built from source"),
            Some(_) if is_link => Some("another program manages where crag is"),
            Some(_) if !is_there() => Some("this crag is not where its installer puts it"),
            Some(_) if !self.trust.is_whole() => Some("this crag knows no key to check one with"),
            Some(_) => None,
        }
    }

    /// Why crag does not keep itself up to date here, as `crag status` says it.
    fn off(&self) -> Option<String> {
        if let Some(why) = self.not_ours() {
            return Some(format!("{why}. `crag update` says what to do"));
        }
        let Some(wish) = Wish::load(&self.crag_home) else {
            let file = slash(self.crag_home.join("update.toml"));
            return Some(format!("{file} cannot be read"));
        };
        let counts = |name: &&&str| **name != DO_NOT_TRACK || wish.by_itself != Some(true);
        if let Some(name) = self.set.iter().find(counts) {
            return Some(format!("{name} is set"));
        }
        if wish.by_itself == Some(false) {
            let why = match wish.why {
                Some(Why::ThisVersion) => "this version was asked for when crag was installed",
                Some(Why::PutBack) => "the version before was put back",
                _ => "you turned them off",
            };
            return Some(format!("{why}. `crag update on` turns them on"));
        }
        // In a pause nothing is sent, and a look is a request.
        let runs = crag_core::keep::load(&self.crag_home).runs().is_ok();
        (!runs).then(|| "crag is paused, or taken out of every agent".to_string())
    }

    /// Where releases come from: what this process was told, what the installer was told, or
    /// GitHub.
    fn releases(&self) -> String {
        let named = self.mirror.clone().filter(|m| !m.is_empty());
        let named = named.or_else(|| Wish::load(&self.crag_home)?.releases);
        let named = named.unwrap_or_else(|| RELEASES.into());
        named.trim_end_matches('/').to_string()
    }

    /// The newest release, when it is newer than this crag: its version, and its
    /// `update.json`, which nobody has checked yet.
    fn newest(&self) -> Result<Option<(Version, Vec<u8>)>> {
        let url = format!("{}/latest/download/update.json", self.releases());
        // One from before crag had updates has none, and so has a mirror that leaves it out.
        let Some(text) = fetch::small(&url)? else {
            return Ok(None);
        };
        let release = match crag_release::read_unchecked(&text) {
            Ok(release) => release,
            Err(why) => bail!("the newest release cannot be taken by this crag: {why}"),
        };
        Ok((release.version > self.version).then_some((release.version, text)))
    }

    /// A release that showed what it has to, with its `update.json` where that was fetched
    /// already. `None` when it is not out, or not any more.
    fn opened(&self, version: Version, text: Option<Vec<u8>>) -> Result<Option<Opened>> {
        let at = |file: &str| format!("{}/download/v{version}/{file}", self.releases());
        let text = match text {
            Some(text) => text,
            None => match fetch::small(&at("update.json"))? {
                Some(text) => text,
                None => return Ok(None),
            },
        };
        let workflow = fetch::small(&at("update.json.sigstore.json"))?;
        let keys = fetch::small(&at("update.json.sig"))?;
        let signed = Signatures {
            workflow: workflow.as_deref(),
            keys: keys.as_deref(),
        };
        let opened = crag_release::open(&text, signed, &self.trust)?;
        ensure!(
            opened.release.version == version,
            "what is out as {version} says it is {}",
            opened.release.version
        );
        Ok(Some(opened))
    }

    /// Fetches that release and has it take this one's place.
    fn install(&self, opened: &Opened, say: &dyn Fn(&str)) -> Result<()> {
        let release = &opened.release;
        let target = self.target.context("this crag was built from source")?;
        let program = release.programs.get(target);
        let program = program.with_context(|| format!("it was not built for {target}"))?;
        let version = release.version;
        let name = format!("{NEW}{version}{}", std::env::consts::EXE_SUFFIX);
        let new = self.place().with_file_name(name);
        let from = format!("{}/download/v{version}/{}", self.releases(), program.file);
        say(&format!(
            "fetching it, {} MB",
            program.size.div_ceil(1 << 20)
        ));
        fetch::program(&from, program, &new)?;
        say("it is the one that was signed. Now it tries itself on this computer");
        let done = (|| {
            let said = take_over::said_version(&new)?;
            ensure!(said == version.to_string(), "it says it is {said}");
            run_program(&new, &["update", "--try"], TRIES)?;
            run_program(&new, &["update", "--take-over", self::version()], TRIES)
        })();
        // In its place it has another name.
        let _ = std::fs::remove_file(&new);
        done.map(drop)
    }
}

// A program somebody is given never believes the keys of a test, whatever the machine that
// builds it has in its environment.
const _: () = assert!(
    cfg!(debug_assertions)
        || (option_env!("CRAG_TEST_KEYS").is_none() && option_env!("CRAG_TEST_VERSION").is_none()),
    "CRAG_TEST_KEYS and CRAG_TEST_VERSION are for a test's own build"
);

/// Whom this program believes: the keys in it, or those of the test it was built for.
fn trust() -> Trust {
    match option_env!("CRAG_TEST_KEYS").and_then(|keys| keys.split_once(',')) {
        Some((owner, spare)) => Trust::with_keys(owner, spare),
        None => Trust::built_in(),
    }
}

/// Runs a program to its end and gives what it printed. One that fails, or takes longer than
/// `most`, is an error, with its own last words where it has any.
fn run_program(program: &Path, args: &[&str], most: Duration) -> Result<String> {
    run(crag_core::start::program(program).args(args), b"", most)
}

/// [`run_program`], with something on its input.
fn run(program: &mut std::process::Command, input: &[u8], most: Duration) -> Result<String> {
    use std::io::{Read, Write};
    let args: Vec<_> = program.get_args().map(|a| a.to_string_lossy()).collect();
    let name = format!("{} {}", slash(program.get_program()), args.join(" "));
    let what = || name.clone();
    let mut child = program
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("{} does not start", what()))?;
    // It is short, and one that does not read it is found out by what it answers.
    let _ = child.stdin.take().map(|mut to| to.write_all(input));
    // Read as it comes: a pipe that is full holds up whoever writes to it.
    let (send, all) = std::sync::mpsc::channel();
    let read = |from: Option<Box<dyn Read + Send>>, is_error: bool| {
        let send = send.clone();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = from.map(|from| from.take(1 << 20).read_to_end(&mut text));
            let _ = send.send((is_error, String::from_utf8_lossy(&text).into_owned()));
        });
    };
    read(child.stdout.take().map(|o| Box::new(o) as _), false);
    read(child.stderr.take().map(|e| Box::new(e) as _), true);
    let until = crag_core::Deadline::within(most);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if until.passed() {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} did not end in {} s", what(), most.as_secs());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (mut out, mut error) = (String::new(), String::new());
    for _ in 0..2 {
        // What it started itself may hold the other end for longer.
        match all.recv_timeout(Duration::from_secs(2)) {
            Ok((true, text)) => error = text,
            Ok((false, text)) => out = text,
            Err(_) => break,
        }
    }
    if status.success() {
        return Ok(out);
    }
    let error = error.trim();
    match one_line(error.strip_prefix("Error: ").unwrap_or(error)) {
        said if said.is_empty() => bail!("{} ended with {status}", what()),
        said => bail!("{said}"),
    }
}

/// What anyhow lays out over several lines, in one.
fn one_line(text: &str) -> String {
    let lines = text.lines().map(str::trim);
    let lines = lines.filter(|l| !l.is_empty() && *l != "Caused by:");
    let all: Vec<&str> = lines.collect();
    let all: String = crag_core::words::printable(&all.join(": "));
    all.chars().take(400).collect()
}

/// Asked about once an hour, in the background: starts [`by_itself`] when a look is due. The
/// first one is due a day after crag was first used here, so a container that is thrown away
/// never looks, and nothing is asked on the day somebody installs crag.
pub(crate) fn start_if_due(here: &Here) -> Result<()> {
    // Also where updates are off: `crag update back` turns them off, and leaves a copy.
    take_over::tidy(&here.crag_home);
    if here.off().is_some() {
        return Ok(());
    }
    let mut state = State::load(&here.crag_home);
    if state.looked_at.is_none() && state.tried_at.is_none() {
        state.looked_at = Some(stamp::utcnow_iso());
        return state.save(&here.crag_home);
    }
    if state.is_due() {
        crate::tidy::detached(&["update".as_ref(), "--by-itself".as_ref()], &here.db, None)?;
    }
    Ok(())
}

/// The daily look. Whatever it meets is kept for `crag status`, and said nowhere else.
fn by_itself(here: &Here) -> Result<()> {
    if here.off().is_some() {
        return Ok(());
    }
    let Some(_turn) = kept::turn(&here.crag_home, "looking")? else {
        return Ok(());
    };
    let mut state = State::load(&here.crag_home);
    // Whoever had the turn until now has looked.
    if !state.is_due() {
        return Ok(());
    }
    state.tried_at = Some(stamp::utcnow_iso());
    state.save(&here.crag_home)?;
    let found = match look(here, &state) {
        Ok(found) => found,
        Err(why) => {
            // Nobody could be reached: the day is not over yet.
            state.said = Some(format!("the last look found nobody: {why:#}"));
            return state.save(&here.crag_home);
        }
    };
    state.looked_at = state.tried_at.clone();
    state.waits = found.waits.map(|v| v.to_string());
    state.said = found.said;
    state.save(&here.crag_home)?;
    let Some(opened) = found.goes_in else {
        return Ok(());
    };
    if let Err(why) = here.install(&opened, &|_| {}) {
        let mut state = State::load(&here.crag_home);
        let version = opened.release.version.to_string();
        let before = state.failed.filter(|f| f.version == version);
        state.failed = Some(Failed {
            times: before.map_or(0, |f| f.times) + 1,
            why: format!("{why:#}"),
            version: version.clone(),
        });
        // A newer one that is out as well comes before it.
        state.waits = state.waits.or(Some(version));
        state.save(&here.crag_home)?;
    }
    Ok(())
}

/// What a look found.
#[derive(Default)]
struct Found {
    /// The release that was there at the last look too.
    goes_in: Option<Opened>,
    /// One that goes in at the next look, if it is still there.
    waits: Option<Version>,
    /// Why the newest one does not.
    said: Option<String>,
}

/// An error is that nobody could be reached. Everything else is an answer.
fn look(here: &Here, state: &State) -> Result<Found> {
    let mut found = Found::default();
    let newest = here.newest()?;
    let failed = state.failed.as_ref().filter(|f| f.is_given_up());
    let failed = failed.map(|f| f.version.as_str());
    let may_come = |v: &Version| *v > here.version && failed != Some(v.to_string().as_str());
    // If it was taken back since, it is not there, or not signed any more.
    let waited = state.waits.as_deref().and_then(Version::parse);
    if let Some(v) = waited.filter(may_come) {
        let text = newest
            .as_ref()
            .filter(|(n, _)| *n == v)
            .map(|n| n.1.clone());
        let opened = here.opened(v, text).ok().flatten();
        found.goes_in = opened.filter(|o| may_by_itself(here, o).is_ok());
    }
    let Some((version, text)) = newest.filter(|(v, _)| may_come(v)) else {
        return Ok(found);
    };
    if found
        .goes_in
        .as_ref()
        .is_some_and(|o| o.release.version == version)
    {
        return Ok(found);
    }
    let opened = match here.opened(version, Some(text)) {
        Ok(Some(opened)) => may_by_itself(here, &opened),
        Ok(None) => Ok(()),
        Err(why) => Err(format!("{why:#}")),
    };
    match opened {
        Ok(()) => found.waits = Some(version),
        Err(why) => found.said = Some(format!("crag {version} is out, and does not go in: {why}")),
    }
    Ok(found)
}

/// Whether a release goes in without a person, or why not.
fn may_by_itself(here: &Here, opened: &Opened) -> std::result::Result<(), String> {
    let release = &opened.release;
    if here.version < release.from {
        return Err(format!(
            "something in it is yours to decide. Install it: {}",
            install_line()
        ));
    }
    match here
        .target
        .is_some_and(|t| release.programs.contains_key(t))
    {
        true => Ok(()),
        false => Err("it was not built for this computer".into()),
    }
}

fn install_line() -> &'static str {
    match cfg!(windows) {
        true => "irm https://crag.sh/install.ps1 | iex",
        false => "curl -fsSL https://crag.sh/install.sh | sh",
    }
}

/// `crag update ...`
pub(crate) fn command(args: &[String], here: &Here) -> Result<()> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        [] => now(here, true),
        ["check"] => now(here, false),
        ["on"] => set(here, true),
        ["off"] => set(here, false),
        ["back"] => back(here),
        // What crag and its installers start.
        ["--by-itself"] => by_itself(here),
        ["--try"] => take_over::try_out(here),
        ["--take-over", from] => take_over::take_over(here, from),
        ["--installed"] => installed(here, std::env::var("CRAG_VERSION").ok().as_deref()),
        ["--signed", folder] => signed(here, Path::new(folder)),
        _ => bail!("crag update does not know {:?}\n\n{USAGE}", words.join(" ")),
    }
}

/// Which locks of the release in a folder are open to this crag: what the workflow that makes
/// one, and the owner who lets it out, look at first.
fn signed(here: &Here, folder: &Path) -> Result<()> {
    let text = std::fs::read(folder.join("update.json"))?;
    let (workflow, keys) = (
        std::fs::read(folder.join("update.json.sigstore.json")).ok(),
        std::fs::read(folder.join("update.json.sig")).ok(),
    );
    let signed = Signatures {
        workflow: workflow.as_deref(),
        keys: keys.as_deref(),
    };
    let said = crag_release::open(&text, signed, &here.trust);
    let (open, shut) = match &said {
        Ok(opened) => (&opened.locks[..], &[][..]),
        Err(crag_release::Refused::Locked { open, shut }) => (&open[..], &shut[..]),
        Err(why) => bail!("{why}"),
    };
    for lock in open {
        println!("open: {lock}");
    }
    for (lock, why) in shut {
        println!("shut: {lock}: {why}");
    }
    let opened = said?;
    println!("crag {} is taken", opened.release.version);
    Ok(())
}

/// Somebody asks, and waits.
fn now(here: &Here, goes_in: bool) -> Result<()> {
    let Some((version, text)) = here.newest()? else {
        println!("crag {} is the newest there is", self::version());
        return Ok(());
    };
    if let Some(why) = here.not_ours() {
        println!(
            "crag {version} is out, and this is {}. It cannot be put in from here: {why}.\n\
             Update it the way it came:\n  \
             built from source   cargo install --git https://github.com/WhitehatD/crag crag\n  \
             a server's image    pull the newest one\n  \
             anything else       {}",
            self::version(),
            install_line()
        );
        return Ok(());
    }
    let opened = here.opened(version, Some(text)).with_context(|| {
        format!("crag {version} is out, and this crag does not take it. Nothing was changed")
    })?;
    let opened = opened.with_context(|| format!("crag {version} is not out any more"))?;
    let by: Vec<String> = opened.locks.iter().map(|l| l.to_string()).collect();
    println!("crag {version} is out, signed by {}", by.join(" and "));
    if let Some(commit) = &opened.commit {
        println!("built from https://github.com/WhitehatD/crag/commit/{commit}");
    }
    if !goes_in {
        println!("this is {}. `crag update` puts it in", self::version());
        return Ok(());
    }
    let turn = kept::turn(&here.crag_home, "looking")?;
    let _turn = turn.context("crag is updating itself at the moment")?;
    here.install(&opened, &|what| println!("{what}"))
        .with_context(|| {
            format!(
                "crag {version} was not put in, and {} goes on",
                self::version()
            )
        })?;
    println!(
        "crag {version} is in place. Sessions that are open go on with {} until they end.\n\
         `crag update back` puts that one back",
        self::version()
    );
    Ok(())
}

fn set(here: &Here, on: bool) -> Result<()> {
    let mut wish = Wish::load(&here.crag_home).unwrap_or_default();
    wish.set(on, Why::Asked);
    wish.save(&here.crag_home)?;
    println!("updates are {}", line(here));
    Ok(())
}

/// Puts the program before this one back, and stays on it.
fn back(here: &Here) -> Result<()> {
    if let Some(why) = here.not_ours() {
        bail!("{why}, so crag put nothing in its place");
    }
    let at = here.place();
    let all = take_over::old_ones(&at).into_iter();
    let all = all.filter_map(|old| {
        let version = Version::parse(&take_over::said_version(&old).ok()?)?;
        (version < here.version).then_some((version, old))
    });
    let Some((before, old)) = all.max() else {
        bail!("there is no version before this one on this computer");
    };
    let turn = kept::turn(&here.crag_home, "placing")?;
    let _turn = turn.context("another crag is taking this place at the moment")?;
    // First, so that it does not go forward again while nobody looks.
    let mut wish = Wish::load(&here.crag_home).unwrap_or_default();
    wish.set(false, Why::PutBack);
    wish.save(&here.crag_home)?;
    place::swap(&old, &at, &take_over::old_name(&at, version()))
        .with_context(|| format!("putting {before} back"))?;
    println!("crag {before} is back, and stays until you run `crag update on`");
    if let Some(copy) = take_over::copy_of_before(&here.crag_home) {
        println!(
            "It goes on with the memory as it is now. A copy from before the update is in\n{}",
            slash(copy)
        );
    }
    Ok(())
}

/// An installer put this program in its place. What it was told is kept, since nothing that
/// runs later has its environment.
fn installed(here: &Here, version: Option<&str>) -> Result<()> {
    let mut wish = Wish::load(&here.crag_home).unwrap_or_default();
    let was = wish.clone();
    match version.filter(|v| !v.is_empty()) {
        Some(_) if wish.by_itself.is_none() => wish.set(false, Why::ThisVersion),
        None if wish.why == Some(Why::ThisVersion) => (wish.by_itself, wish.why) = (None, None),
        _ => {}
    }
    wish.releases = here.mirror.clone().filter(|m| !m.is_empty());
    if wish != was {
        wish.save(&here.crag_home)?;
    }
    Ok(())
}

/// Whether crag keeps itself up to date here, in a line for `crag status` and `crag init`.
pub(crate) fn line(here: &Here) -> String {
    let asked = match here.releases() {
        from if from == RELEASES => "GitHub".to_string(),
        from => from,
    };
    match here.off() {
        Some(why) => format!("off: {why}"),
        None => format!("on, crag asks {asked} once a day. `crag update off` turns them off"),
    }
}

/// All that `crag status` says of them.
pub(crate) fn lines(here: &Here) -> Vec<String> {
    let mut all = vec![line(here)];
    let state = State::load(&here.crag_home);
    if let Some(u) = state.updated.filter(|u| u.to == version()) {
        let day = u.at.get(..10).unwrap_or(&u.at);
        all.push(format!("{} since {day}, {} before that", u.to, u.from));
    }
    let is_newer = |v: &String| Version::parse(v).is_some_and(|v| v > here.version);
    let failed = state.failed.filter(|f| is_newer(&f.version));
    let has_failed = |v: &String| failed.as_ref().is_some_and(|f| f.version == *v);
    if let Some(v) = state.waits.filter(|v| is_newer(v) && !has_failed(v)) {
        all.push(format!(
            "crag {v} is out. It goes in tomorrow, or now with `crag update`"
        ));
    }
    if let Some(f) = failed {
        let next = match f.is_given_up() {
            true => "`crag update` tries again",
            false => "crag tries again tomorrow",
        };
        let Failed { version, why, .. } = f;
        all.push(format!("!! crag {version} did not go in: {why}. {next}"));
    }
    all.extend(state.said);
    all
}

#[cfg(test)]
mod tests;
