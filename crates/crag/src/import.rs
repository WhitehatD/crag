//! `crag import`: the sessions each agent kept before crag was attached,
//! brought into the memory at the times they happened. Whether to is asked in
//! [`crate::answer`].
//!
//! Entries are read ([`crag_core::import`]) and written in small batches, and
//! between two batches this waits at least as long as the last one took, so a hook
//! or a recall always gets its turn. It runs at the lowest priority the system
//! has. Stopped anywhere, it carries on from there the next time, and takes
//! the copies it made of agents' databases with it ([`stopping`]).

use crate::harness::Harness;
use anyhow::{bail, ensure, Context, Result};
use crag_core::asked::{self, Answer};
use crag_core::first::outside::{in_a_repository, Files};
use crag_core::import::ledger::{self, Added, Done, Import};
use crag_core::import::{Entry, Found, Places, Reader, Readout, Source, Stores, READERS};
use crag_core::keep::{self, Past};
use crag_core::observe::rows::Row;
use crag_core::store::stamp::parse_iso_micros;
use crag_core::store::{open, DeviceRoots};
use crag_core::words::{grouped, many, plural};
use rusqlite::Connection;
use std::cell::RefCell;
use std::collections::hash_map::Entry as Slot;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{IsTerminal, Write};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Entries sent together, at most.
const BATCH: usize = 32;
/// And the most characters of them. Both keep the writer's place taken for some
/// tens of milliseconds: a hook waits for it.
const BATCH_CHARS: usize = 64 * 1024;

pub const USAGE: &str = "\
crag import: bring in the sessions your agents kept before crag was attached

USAGE:
    crag import [--agent <name>]... [--db <path>]
                                Bring them in, or only the named agents'.
                                Safe to stop and to run again: nothing is
                                recorded twice
    crag import --dry-run       Say what is there and bring in nothing
    crag import --list          The imports this memory holds
    crag import --undo [<n>]    Take one back whole, the last by default
";

/// What one agent kept.
pub struct History {
    pub agent: Harness,
    pub found: Found,
}

impl History {
    pub fn display(&self) -> &'static str {
        self.agent.dialect().display
    }

    /// There is something to bring in, or there may be: a database in use
    /// can hold all of it in its log.
    pub fn any(&self) -> bool {
        !self.found.sources.is_empty() || !self.found.in_use.is_empty()
    }
}

/// What the agents in `agents` kept, those with none left out.
pub fn survey(places: &Places, agents: &[Harness]) -> Vec<History> {
    let folder = copies();
    stop_with(&folder);
    let all = READERS
        .iter()
        .take_while(|_| !stopping())
        .filter_map(|r| {
            let agent = *agents.iter().find(|h| h.name() == r.agent())?;
            // An agent's copies go before the next one's are made.
            let stores = Stores::looking(&folder);
            Some(History {
                agent,
                found: r.find(places, &stores),
            })
        })
        .filter(|h| !h.found.is_empty())
        .collect();
    // Only when it is empty.
    let _ = std::fs::remove_dir(all_copies());
    all
}

/// `352 sessions of Claude Code, 96 of Codex and 66 of Kiro, going back to
/// March 2025`. `None` when no agent kept any that can be read.
pub fn told(all: &[History]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for h in all.iter().filter(|h| h.any()) {
        let n = h.found.sessions();
        parts.push(if n == 0 && !h.found.in_use.is_empty() {
            format!("those of {} (in use, counted when brought in)", h.display())
        } else if parts.is_empty() {
            format!(
                "{} of {}",
                crag_core::words::many(n, "session"),
                h.display()
            )
        } else {
            format!("{} of {}", grouped(n), h.display())
        });
    }
    let last = parts.pop()?;
    let told = match parts.is_empty() {
        true => last,
        false => format!("{} and {last}", parts.join(", ")),
    };
    let since = all.iter().filter_map(|h| h.found.since()).min();
    let since = since.map(|s| format!(", going back to {}", month(s)));
    Some(told + &since.unwrap_or_default())
}

/// What stands beside the counts: what else is there, and what is not
/// brought in and why.
pub fn beside(all: &[History]) -> Vec<String> {
    let mut out = Vec::new();
    for h in all {
        for a in &h.found.also {
            out.push(format!("{}: also {a}", h.display()));
        }
        for what in &h.found.in_use {
            out.push(format!(
                "{what} is in use: what was written to it last is not counted here, and is brought in"
            ));
        }
        for u in &h.found.unread {
            out.push(format!(
                "{}: {} cannot be brought in: {}",
                h.display(),
                u.what,
                u.why
            ));
        }
    }
    out
}

/// `March 2025`, in this machine's time zone.
fn month(micros: u64) -> String {
    let at = time::OffsetDateTime::from_unix_timestamp((micros / 1_000_000) as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let at = time::UtcOffset::local_offset_at(at).map_or(at, |o| at.to_offset(o));
    format!("{} {}", at.month(), at.year())
}

// ---------------------------------------------------------------------------
// The copies, and being stopped
// ---------------------------------------------------------------------------

fn all_copies() -> PathBuf {
    crag_core::import::store::copies(&crate::crag_home())
}

/// Where this run copies agents' databases to read them.
fn copies() -> PathBuf {
    all_copies().join(std::process::id().to_string())
}

/// Remove copies a run that was killed left. They can hold an agent's
/// sign-in, so every command of this file does it.
pub fn clear_copies() {
    // Another import can be running.
    let _ = crag_core::import::store::clear_left(&all_copies());
}

static STOPPING: AtomicBool = AtomicBool::new(false);

/// The person or the system asked this process to end.
fn stopping() -> bool {
    STOPPING.load(Ordering::SeqCst)
}

/// How long a stopped run may take to put its copies away itself. Windows
/// ends a process five seconds after its window is closed.
const TO_STOP: Duration = Duration::from_secs(4);

/// From here on, being asked to end removes `folder` first. The reading
/// stops at its next entry and closes what it has open, which Windows needs
/// before a file can go; a read stuck in one long step is not waited for.
fn stop_with(folder: &Path) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let folder = folder.to_path_buf();
    ONCE.call_once(|| {
        watch_for_the_end();
        std::thread::spawn(move || {
            while !stopping() {
                std::thread::sleep(Duration::from_millis(20));
            }
            let asked = Instant::now();
            // Without copies, only what is said last is waited for.
            while asked.elapsed() < Duration::from_millis(500)
                || folder.exists() && asked.elapsed() < TO_STOP
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = std::fs::remove_dir_all(&folder);
            let _ = std::fs::remove_dir(all_copies());
            std::process::exit(STOPPED);
        });
    });
}

/// What a process ended with Ctrl-C exits with.
const STOPPED: i32 = 130;

/// Have [`STOPPING`] set when this process is asked to end.
#[cfg(unix)]
fn watch_for_the_end() {
    extern "C" fn asked(_: libc::c_int) {
        STOPPING.store(true, Ordering::SeqCst);
    }
    let asked = asked as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler does nothing but set a flag, which may be done in one.
        unsafe { libc::signal(signal, asked) };
    }
}

/// Have [`STOPPING`] set when this process is asked to end. Windows calls this on a
/// thread of its own, and ends the process as soon as it returns when the window was
/// closed or the machine goes down: so then it does not, and the one who puts the
/// copies away ends it.
#[cfg(windows)]
fn watch_for_the_end() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    unsafe extern "system" fn asked(why: u32) -> i32 {
        const CTRL_C: u32 = 0;
        const CTRL_BREAK: u32 = 1;
        STOPPING.store(true, Ordering::SeqCst);
        if why != CTRL_C && why != CTRL_BREAK {
            std::thread::sleep(2 * TO_STOP);
        }
        1
    }
    // SAFETY: the handler lives as long as the process.
    unsafe { SetConsoleCtrlHandler(Some(asked), 1) };
}

/// End here when that was asked for, now that nothing is open.
pub fn end_if_stopping(e: Option<&anyhow::Error>) {
    if stopping() {
        if let Some(e) = e {
            println!("\n{e:#}");
        }
        std::process::exit(STOPPED);
    }
}

// ---------------------------------------------------------------------------
// The ledger's side of it
// ---------------------------------------------------------------------------

/// The ledger history is brought into.
pub struct Writer {
    db: PathBuf,
    conn: Connection,
    roots: DeviceRoots,
    /// Which project each folder is, asked once.
    projects: RefCell<HashMap<String, Option<String>>>,
}

/// How often a ledger somebody else is writing to is asked again before the import
/// stops, each time after the ten seconds a command waits by itself. History can
/// wait, and the agents at work go first.
const BUSY_TRIES: usize = 30;

impl Writer {
    pub fn at(db: &Path) -> Result<Self> {
        let ledger = open::open(db, open::Who::Bridge)?;
        ensure!(
            ledger.keeps && ledger.ready,
            "nothing can be written to the ledger at {}",
            db.display()
        );
        let roots = crate::standing::roots_file(db);
        Ok(Writer {
            db: db.to_path_buf(),
            conn: ledger.conn,
            roots: DeviceRoots::load(roots.as_deref()),
            projects: RefCell::default(),
        })
    }

    /// One step. While the writer's place is taken it is tried again: every step is
    /// one transaction, and none records anything twice.
    pub fn step<T>(&self, step: impl Fn(&Connection) -> Result<T>) -> Result<T> {
        let mut tries = 0;
        loop {
            let e = match step(&self.conn) {
                Ok(done) => return Ok(done),
                Err(e) => e,
            };
            tries += 1;
            if !open::is_busy(&e) || tries >= BUSY_TRIES || stopping() {
                return Err(e);
            }
        }
    }

    /// The project `folder` is, as live recording asks it.
    fn project(&self, folder: &str) -> Option<String> {
        if let Some(known) = self.projects.borrow().get(folder) {
            return known.clone();
        }
        let dir = Path::new(folder);
        let project = dir
            .is_absolute()
            .then(|| crate::standing::project_at(dir, &self.conn, &self.roots))
            .flatten();
        let mut all = self.projects.borrow_mut();
        all.insert(folder.to_string(), project.clone());
        project
    }

    /// `still` is asked when nobody else can write any more, whether all of it may go in.
    fn add(
        &self,
        import: i64,
        source: &str,
        all: &[Entry],
        done: Option<&Done>,
        still: &dyn Fn() -> Result<()>,
    ) -> Result<Added> {
        // The disk is asked before the writer's place is.
        for e in all {
            self.project(&e.seen.folder);
        }
        let project = |folder: &str| self.project(folder);
        let added = self.step(|conn| {
            crag_core::store::together(conn, |conn| {
                still()?;
                ledger::add(conn, import, source, all, done, &project)
            })
        })?;
        crate::tidy::pack_gathered(&self.conn, &self.db)?;
        open::empty_log(&self.conn, &self.db, open::Who::Bridge);
        Ok(added)
    }
}

// ---------------------------------------------------------------------------
// Bringing it in
// ---------------------------------------------------------------------------

/// What one agent's history came to.
#[derive(Default)]
struct Tally {
    added: Added,
    sources: usize,
    /// Read before and unchanged since.
    unchanged: usize,
    broken: usize,
    /// Sources in a form no reader knows, and the first of them.
    unknown: (usize, Option<String>),
    /// Sources that could not be opened, and the first reason.
    failed: (usize, Option<String>),
    /// Entries crag was told to leave alone.
    left: usize,
    took: Duration,
}

/// Where the progress of a long read is shown: one line, rewritten, on a
/// terminal; elsewhere a line now and then.
struct Progress {
    terminal: bool,
    last: Instant,
    quiet: bool,
}

impl Progress {
    fn new() -> Self {
        Progress {
            terminal: std::io::stdout().is_terminal(),
            last: Instant::now(),
            quiet: false,
        }
    }

    /// Says nothing: an agent reads what this command prints.
    fn quiet() -> Self {
        Progress {
            quiet: true,
            ..Self::new()
        }
    }

    fn show(&mut self, line: &str) {
        if self.quiet {
            return;
        }
        let every = Duration::from_millis(if self.terminal { 200 } else { 30_000 });
        if self.last.elapsed() < every {
            return;
        }
        self.last = Instant::now();
        if self.terminal {
            print!("\r  {line:<76}");
            let _ = std::io::stdout().flush();
        } else {
            println!("  {line}");
        }
    }

    fn done(&self, line: &str) {
        if self.terminal {
            print!("\r{:<78}\r", "");
        }
        println!("  {line}");
    }
}

/// Somebody told crag something about what it leaves alone while an import ran, which had
/// asked before. It begins again, and finds what it brought in already there.
#[derive(Debug)]
struct Changed;

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("what crag leaves alone was changed meanwhile")
    }
}

impl std::error::Error for Changed {}

/// How often an import begins again for that.
const AGAIN: usize = 20;

/// Whether it was that an import ended with.
fn has_changed(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Changed>().is_some()
}

/// Bring in everything `agents` kept, into the ledger at `db`.
pub fn bring(db: &Path, places: &Places, agents: &[Harness]) -> Result<()> {
    let started = Instant::now();
    let mut total = Added::default();
    let mut left = AGAIN;
    while let Err(e) = bring_all(db, places, agents, &mut total) {
        if !has_changed(&e) || left == 0 {
            return Err(e);
        }
        left -= 1;
    }
    // The encoder reads what was said, a process of its own that ends.
    let _ = crate::tidy::start(db);
    if total.added == 0 {
        println!("Nothing new: everything there was already in the memory.");
        return Ok(());
    }
    println!(
        "Brought in {} in {}. They are found by their words now. What was said is found by\nmore than its words once crag has read it, over your next sessions and at low\npriority. `crag import --undo` takes them back.",
        crag_core::words::many(total.added, "entry"),
        seconds(started.elapsed())
    );
    Ok(())
}

fn bring_all(db: &Path, places: &Places, agents: &[Harness], total: &mut Added) -> Result<()> {
    crate::tidy::idle_priority();
    let rules = rules()?;
    let writer = Writer::at(db)?;
    let (import, done) = writer.step(ledger::begin)?;
    let read: HashMap<(String, String), String> = done
        .into_iter()
        .map(|d| ((d.agent, d.source), d.stamp))
        .collect();
    let folder = copies();
    stop_with(&folder);
    let mut progress = Progress::new();
    let run = Run {
        writer: &writer,
        import,
        places,
        read,
        stop: &STOPPING,
        past: RefCell::new(Past::new(&rules)),
    };
    let mut logs = Vec::new();
    for reader in READERS {
        let Some(h) = agents.iter().find(|h| h.name() == reader.agent()) else {
            continue;
        };
        let display = h.dialect().display;
        let begun = Instant::now();
        // Its own, so its copies go when it is read and not when all are.
        let stores = Stores::reading(&folder);
        let found = reader.find(places, &stores);
        for u in &found.unread {
            progress.done(&format!("{display}: {} not brought in: {}", u.what, u.why));
        }
        if found.sources.is_empty() {
            continue;
        }
        // Here and not before: a yes no import came of is asked again.
        remember(*h)?;
        let sessions = found.sessions();
        let (late, now): (Vec<_>, Vec<_>) = found.sources.into_iter().partition(Source::of_many);
        if !late.is_empty() {
            logs.push((reader, display, late));
        }
        if now.is_empty() {
            continue;
        }
        let mut tally = Tally::default();
        let read = run.all(reader, display, &stores, &now, &mut progress, &mut tally);
        *total += tally.added;
        read?;
        tally.took = begun.elapsed();
        progress.done(&summed(display, sessions, &tally));
        for line in trouble(&tally) {
            println!("    {line}");
        }
    }
    // Every agent's logs of prompts, for what no session above had.
    for (reader, display, late) in logs {
        let stores = Stores::reading(&folder);
        let mut tally = Tally::default();
        let read = run.all(reader, display, &stores, &late, &mut progress, &mut tally);
        *total += tally.added;
        read?;
        if tally.added.added > 0 {
            progress.done(&format!(
                "{display}: {} from its log of prompts, of sessions or parts of them kept nowhere else",
                plural(tally.added.added, "prompt")
            ));
        }
        for line in trouble(&tally) {
            progress.done(&format!("{display}'s log of prompts: {line}"));
        }
    }
    let _ = std::fs::remove_dir(all_copies());
    writer.step(|conn| ledger::finish(conn, import))?;
    Ok(())
}

/// What crag was told to leave alone. Nothing is read where that cannot be known.
fn rules() -> Result<keep::Rules> {
    let rules = keep::load(&crate::crag_home());
    if let Err(why) = rules.kept() {
        bail!(
            "nothing is brought in: privacy.toml cannot be read: {why}. {}",
            keep::REPAIR
        );
    }
    Ok(rules)
}

/// Starts bringing in what `agents` kept, in a process of its own that ends when it is
/// done. An agent's shell ends a command long before a whole history is read. Two that
/// run at once do no harm: nothing is recorded twice.
pub fn start(agents: &[Harness], db: &Path) -> Result<()> {
    if agents.is_empty() {
        return Ok(());
    }
    let db_name = db.to_string_lossy();
    let mut args = vec!["import", "--db", &db_name];
    for h in agents {
        args.extend(["--agent", h.name()]);
    }
    let args: Vec<&std::ffi::OsStr> = args.into_iter().map(AsRef::as_ref).collect();
    crate::tidy::detached(&args, db, None)
}

/// The newest sources of `agent` that hold a session of its own, at most `n`.
fn newest(reader: &dyn Reader, places: &Places, stores: &Stores, n: usize) -> Vec<Source> {
    let found = reader.find(places, stores).sources.into_iter();
    let mut all: Vec<Source> = found.filter(|s| s.counted && s.session.is_some()).collect();
    // One whose beginning is not known is looked at as well, after the others.
    all.sort_by_key(|s| std::cmp::Reverse(s.from));
    all.truncate(n);
    all
}

/// What an agent kept of its recent sessions.
#[derive(Default)]
pub struct Recent {
    /// Each session as its rows.
    pub sessions: Vec<Vec<Row>>,
    /// How many times that much there is: 1 unless the time was over before the
    /// last of them was read.
    pub of: f64,
    /// Until when each one's own file shows that nothing came in from outside.
    pub files: Files,
}

/// The recent sessions `agent` kept, read until `until`. What `rules` say crag may not
/// have is not in them.
pub fn recent(
    agent: Harness,
    places: &Places,
    n: usize,
    until: Instant,
    rules: &keep::Rules,
    project: &dyn Fn(&str) -> Option<String>,
) -> Recent {
    let folder = copies();
    stop_with(&folder);
    let Some(reader) = READERS.iter().find(|r| r.agent() == agent.name()) else {
        return Recent {
            of: 1.0,
            ..Recent::default()
        };
    };
    let stores = Stores::looking(&folder);
    let sources = newest(*reader, places, &stores, n);
    let (mut rows, mut read) = (Vec::new(), 0);
    let mut files = Files::new();
    for source in &sources {
        if stopping() || Instant::now() >= until && read >= crag_core::first::LEAST_SESSIONS {
            break;
        }
        let mut entries = Vec::new();
        let mut past = Past::new(rules);
        let done = reader.read(places, &stores, source, &mut |e| {
            if e.may(&mut past) {
                entries.push(e);
            }
            Ok(())
        });
        read += 1;
        if done.is_ok() && !entries.is_empty() {
            // Below nothing: these numbers are never one of the ledger's.
            let from = -1_000_000_000 + rows.iter().map(Vec::len).sum::<usize>() as i64;
            rows.push(crag_core::first::rows(entries, from, project));
        }
        let may = crag_core::first::may_read(rules);
        let judged = reader.judged(places, &stores, source, &may);
        // Where it began decides what is of the project.
        let began = rows.last().and_then(|r: &Vec<Row>| r.first());
        let began = began.filter(|r| Some(&r.session) == source.session.as_ref());
        let judged = judged.filter(|_| began.is_some_and(|r| in_a_repository(&r.folder)));
        let session = source.session.clone().unwrap_or_default();
        // Two files of one session: both have to show it.
        let judged = judged.unwrap_or_default();
        files
            .entry(session)
            .and_modify(|j| j.own_until = j.own_until.min(judged.own_until))
            .or_insert(judged);
    }
    Recent {
        sessions: rows,
        of: sources.len().max(1) as f64 / read.max(1) as f64,
        files,
    }
}

/// Brings in these sessions of `agent` and no others. The import stays open for the rest,
/// which [`start`] brings in.
pub fn bring_sessions(
    writer: &Writer,
    places: &Places,
    agent: Harness,
    sessions: &HashSet<String>,
) -> Result<()> {
    let folder = copies();
    stop_with(&folder);
    let Some(reader) = READERS.iter().find(|r| r.agent() == agent.name()) else {
        return Ok(());
    };
    let stores = Stores::reading(&folder);
    let wanted = |s: &Source| s.session.as_ref().is_some_and(|s| sessions.contains(s));
    // A session's own file and those of its subagents, in one order.
    let found = reader.find(places, &stores).sources;
    let sources: Vec<Source> = found.into_iter().filter(wanted).collect();
    // One that goes on beside this may end the import meanwhile. Then it is begun again.
    for again in [true, true, true, false] {
        let rules = rules()?;
        let (import, done) = writer.step(ledger::begin)?;
        let run = Run {
            writer,
            import,
            places,
            read: done
                .into_iter()
                .map(|d| ((d.agent, d.source), d.stamp))
                .collect(),
            stop: &STOPPING,
            past: RefCell::new(Past::new(&rules)),
        };
        let display = agent.dialect().display;
        let (mut quiet, mut tally) = (Progress::quiet(), Tally::default());
        match run.all(*reader, display, &stores, &sources, &mut quiet, &mut tally) {
            Ok(()) => return Ok(()),
            Err(e) if again && (has_changed(&e) || format!("{e:#}").contains("is not open")) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// What every source of an import is read with.
struct Run<'a> {
    writer: &'a Writer,
    import: i64,
    places: &'a Places,
    /// The sources read before, by agent, and what they looked like.
    read: HashMap<(String, String), String>,
    stop: &'a AtomicBool,
    /// What crag was told to leave alone, over everything that is read.
    past: RefCell<Past<'a>>,
}

impl Run<'_> {
    fn all(
        &self,
        reader: &dyn Reader,
        display: &str,
        stores: &Stores,
        sources: &[Source],
        progress: &mut Progress,
        tally: &mut Tally,
    ) -> Result<()> {
        tally.sources = sources.len();
        let is_new = |source: &&Source| {
            let key = (reader.agent().to_string(), source.id.clone());
            self.read.get(&key) != Some(&source.stamp)
        };
        let mut seen = 0;
        for of in families(sources) {
            let new: Vec<&Source> = of.iter().copied().filter(is_new).collect();
            tally.unchanged += of.len() - new.len();
            if !new.is_empty() {
                progress.show(&format!(
                    "{display}: {} of {}, {} entries",
                    grouped(seen),
                    grouped(tally.sources),
                    grouped(tally.added.added)
                ));
                let whole = AssertUnwindSafe(|| match of[..] {
                    [source] => one(self, reader, stores, source, tally),
                    _ => family(self, reader, stores, &of, &new, tally),
                });
                // A fault of crag's own in one session ends that session, not the
                // import. It is not marked read, so a crag without the fault reads it.
                match std::panic::catch_unwind(whole) {
                    Ok(done) => done?,
                    Err(_) => {
                        tally.failed.0 += new.len();
                        let first = || format!("crag failed on {}", new[0].id);
                        tally.failed.1.get_or_insert_with(first);
                    }
                }
            }
            seen += of.len();
        }
        Ok(())
    }

    /// The import was asked to stop.
    fn stops(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn may(&self, e: &Entry) -> bool {
        e.may(&mut self.past.borrow_mut())
    }

    /// Whether nothing was said since [`Run::may`] that these would not be let in by.
    fn still_may(&self, all: &[Entry]) -> Result<()> {
        let rules = self.past.borrow().rules();
        let places = rules.places();
        let folders: BTreeSet<&str> = all.iter().map(|e| e.seen.folder.as_str()).collect();
        let mut folders = folders.into_iter().filter(|folder| !folder.is_empty());
        let is_let_in = folders.all(|folder| places.may(Path::new(folder)));
        ensure!(rules.still_hold() && is_let_in, Changed);
        Ok(())
    }
}

/// The sources of one session together, in the order of the first of each: its own
/// file, those of its subagents, a second record of it.
fn families(sources: &[Source]) -> Vec<Vec<&Source>> {
    let mut all: Vec<Vec<&Source>> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for source in sources {
        let known = source.session.as_deref().map(|id| at.entry(id));
        match known {
            Some(Slot::Occupied(of)) => all[*of.get()].push(source),
            other => {
                if let Some(Slot::Vacant(of)) = other {
                    of.insert(all.len());
                }
                all.push(vec![source]);
            }
        }
    }
    all
}

/// Said when an import ends before everything was read.
const KEPT: &str = "the import stopped; what it brought in is kept, and `crag import` carries on";

/// What one source gave so far.
#[derive(Default)]
struct Gave {
    held: Vec<Entry>,
    chars: usize,
    given: usize,
    /// How many of them crag was told to leave alone.
    left: usize,
}

impl Gave {
    /// Takes one entry, or passes it over when crag may not have it. Whether enough
    /// is held to be sent.
    fn take(&mut self, e: Entry, may: bool) -> bool {
        self.given += 1;
        if !may {
            self.left += 1;
            return false;
        }
        self.chars += e.seen.text.len();
        self.held.push(e);
        self.held.len() >= BATCH || self.chars >= BATCH_CHARS
    }

    fn send(
        &mut self,
        run: &Run<'_>,
        source: &Source,
        done: Option<Done>,
        added: &mut Added,
    ) -> Result<()> {
        let began = Instant::now();
        *added += run
            .writer
            .add(run.import, &source.id, &self.held, done.as_ref(), &|| {
                run.still_may(&self.held)
            })?;
        self.held.clear();
        self.chars = 0;
        std::thread::sleep(began.elapsed().max(Duration::from_millis(1)));
        Ok(())
    }

    /// The source was read as far as it could be.
    fn end(
        mut self,
        run: &Run<'_>,
        reader: &dyn Reader,
        source: &Source,
        read: Result<Readout>,
        tally: &mut Tally,
    ) -> Result<()> {
        tally.left += self.left;
        match read {
            Ok(r) if r.unknown_format() => {
                // Not marked read: a crag that knows the form will read it.
                self.send(run, source, None, &mut tally.added)?;
                tally.unknown.0 += 1;
                tally.unknown.1.get_or_insert_with(|| source.id.clone());
            }
            Ok(r) => {
                // Nor is one with something in it that was left out: crag may be let in
                // there later.
                let is_whole = self.left == 0;
                let done = is_whole.then(|| Done::of(reader.agent(), source, self.given));
                self.send(run, source, done, &mut tally.added)?;
                tally.broken += r.broken;
            }
            Err(e) => {
                self.send(run, source, None, &mut tally.added)?;
                tally.failed.0 += 1;
                tally.failed.1.get_or_insert_with(|| format!("{e:#}"));
            }
        }
        Ok(())
    }
}

/// Read one source and send what it holds.
fn one(
    run: &Run<'_>,
    reader: &dyn Reader,
    stores: &Stores,
    source: &Source,
    tally: &mut Tally,
) -> Result<()> {
    let mut gave = Gave::default();
    // An error of the ledger's ends the import; one of the source, only it.
    let mut lost: Option<anyhow::Error> = None;
    let read = reader.read(run.places, stores, source, &mut |e| {
        if run.stops() {
            bail!("stopped");
        }
        let may = run.may(&e);
        if gave.take(e, may) {
            if let Err(e) = gave.send(run, source, None, &mut tally.added) {
                lost = Some(e);
                bail!("stopped");
            }
        }
        Ok(())
    });
    if run.stops() {
        bail!(KEPT);
    }
    if let Some(e) = lost {
        return Err(e.context(KEPT));
    }
    gave.end(run, reader, source, read, tally)
}

/// Read the sources of one session and send what the `new` ones hold. What crag may
/// have of it is decided over all of them at once, in the order it happened: what a
/// subagent read in a folder crag is kept out of comes back in the file of the session
/// it worked for.
fn family(
    run: &Run<'_>,
    reader: &dyn Reader,
    stores: &Stores,
    of: &[&Source],
    new: &[&Source],
    tally: &mut Tally,
) -> Result<()> {
    let mut all: Vec<(u64, usize, Entry)> = Vec::new();
    let mut reads = Vec::new();
    for (i, source) in of.iter().enumerate() {
        let mut last = 0;
        reads.push(reader.read(run.places, stores, source, &mut |e| {
            if run.stops() {
                bail!("stopped");
            }
            // One that says an earlier time than the one before it stays behind it.
            last = parse_iso_micros(&e.at).unwrap_or(0).max(last);
            all.push((last, i, e));
            Ok(())
        }));
        if run.stops() {
            bail!(KEPT);
        }
    }
    all.sort_by_key(|(at, ..)| *at);
    let mut kept: Vec<Vec<(Entry, bool)>> = of.iter().map(|_| Vec::new()).collect();
    for (_, i, e) in all {
        let may = run.may(&e);
        kept[i].push((e, may));
    }
    for ((source, read), entries) in of.iter().zip(reads).zip(kept) {
        if !new.iter().any(|n| n.id == source.id) {
            continue;
        }
        let mut gave = Gave::default();
        for (e, may) in entries {
            if run.stops() {
                bail!(KEPT);
            }
            if gave.take(e, may) {
                gave.send(run, source, None, &mut tally.added)
                    .context(KEPT)?;
            }
        }
        gave.end(run, reader, source, read, tally)?;
    }
    Ok(())
}

/// One agent's line when it is done.
fn summed(display: &str, sessions: usize, t: &Tally) -> String {
    let mut line = format!(
        "{display}: {}, {} entries in {}",
        plural(sessions, "session"),
        grouped(t.added.added),
        seconds(t.took)
    );
    if t.unchanged > 0 {
        line += &format!(", {} unchanged since last time", grouped(t.unchanged));
    }
    if t.added.live > 0 {
        line += &format!(", {} crag had seen itself", grouped(t.added.live));
    }
    line
}

/// What did not go in, and why: never only a smaller number.
fn trouble(t: &Tally) -> Vec<String> {
    let mut out = Vec::new();
    if let (n, Some(first)) = (t.unknown.0, &t.unknown.1) {
        out.push(format!(
            "{} in a form this crag does not know, left for a newer one: {first}",
            plural(n, "file")
        ));
    }
    if let (n, Some(first)) = (t.failed.0, &t.failed.1) {
        out.push(format!("{} could not be read: {first}", plural(n, "file")));
    }
    if t.left > 0 {
        out.push(format!(
            "{} left out: crag was told to leave that alone, it was forgotten, or it came with a call that named more folders than crag can look at",
            many(t.left, "entry")
        ));
    }
    if t.broken > 0 {
        out.push(format!(
            "{} cut short or damaged, passed over",
            plural(t.broken, "line")
        ));
    }
    out
}

fn seconds(d: Duration) -> String {
    match d.as_secs() {
        s if s >= 120 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{s} s"),
    }
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

/// `crag import`.
pub fn command(argv: &[String]) -> Result<()> {
    let mut db = crate::default_db();
    let mut agents: Vec<String> = Vec::new();
    let (mut dry, mut list, mut undo) = (false, false, None);
    let mut it = argv.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = PathBuf::from(it.next().context("--db needs a value")?),
            "--agent" => {
                agents.push(a.clone());
                agents.push(it.next().context("--agent needs a name")?.clone());
            }
            "--dry-run" => dry = true,
            "--list" => list = true,
            "--undo" => {
                let n = it.next_if(|n| n.parse::<i64>().is_ok());
                undo = Some(n.and_then(|n| n.parse::<i64>().ok()));
            }
            other => bail!("unknown argument {other:?}\n\n{USAGE}"),
        }
    }
    let agents = crate::selected_agents(&agents)?;
    clear_copies();
    if list {
        return listed(&imports(&db)?);
    }
    if let Some(which) = undo {
        return take_back(&db, which);
    }
    let places = Places::here(&crate::home_dir());
    if !dry {
        let brought = bring(&db, &places, &agents);
        end_if_stopping(brought.as_ref().err());
        return brought;
    }
    let all = survey(&places, &agents);
    end_if_stopping(None);
    match told(&all) {
        Some(t) => println!("{t}"),
        None => println!("No agent here kept sessions crag can bring in."),
    }
    for line in beside(&all) {
        println!("  {line}");
    }
    Ok(())
}

/// The imports the ledger at `db` holds, newest first. None when there is no ledger.
pub fn imports(db: &Path) -> Result<Vec<Import>> {
    match db.exists() {
        true => ledger::list(&Writer::at(db)?.conn),
        false => Ok(Vec::new()),
    }
}

fn listed(all: &[Import]) -> Result<()> {
    if all.is_empty() {
        println!("no imports");
    }
    for i in all {
        let state = match (&i.finished_at, i.leaving) {
            (_, true) => " (half taken back: `crag import --undo` finishes that)",
            (None, _) => " (stopped before its end: `crag import` carries on)",
            _ => "",
        };
        println!(
            "{:>4}  {}  {} entries of {}{state}",
            i.id,
            crag_core::clock::local_minute(&i.started_at),
            grouped(i.entries as usize),
            plural(i.sessions as usize, "session"),
        );
    }
    Ok(())
}

/// About how many rows one step takes back, before others get their turn.
const UNDO_ROWS: usize = 100;

/// Take import `which` back, the newest when none is named.
fn take_back(db: &Path, which: Option<i64>) -> Result<()> {
    let all = imports(db)?;
    let id = match which {
        Some(id) if all.iter().any(|i| i.id == id) => id,
        Some(id) => bail!("there is no import {id}: `crag import --list` shows them"),
        None => match all.first() {
            Some(i) => i.id,
            None => {
                println!("nothing to take back: no import in this memory");
                return Ok(());
            }
        },
    };
    crate::tidy::idle_priority();
    let writer = Writer::at(db)?;
    let mut progress = Progress::new();
    let mut gone = 0;
    loop {
        let began = Instant::now();
        let got = writer.step(|conn| ledger::undo(conn, id, UNDO_ROWS))?;
        open::empty_log(&writer.conn, db, open::Who::Bridge);
        gone += got.rows;
        if got.done {
            break;
        }
        progress.show(&format!("taking back import {id}: {} rows", grouped(gone)));
        std::thread::sleep(began.elapsed());
    }
    progress.done(&format!(
        "Import {id} is taken back. What crag recorded itself and every note is untouched."
    ));
    Ok(())
}

/// What `agent` kept is brought in: a yes, unless there was one already.
fn remember(agent: Harness) -> Result<()> {
    let home = crate::crag_home();
    if asked::load(&home).history(agent.name()) == asked::State::Yes {
        return Ok(());
    }
    let yes = Answer::now(true, "crag import");
    asked::change(&home, |a| {
        a.answer_history(&[agent.name().to_string()], &yes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_core::import::Unread;
    use serde_json::json;

    fn history(name: &str, n: usize, from: Option<u64>) -> History {
        let agent = Harness::parse(name).unwrap();
        History {
            agent,
            found: Found {
                sources: (0..n)
                    .map(|i| Source {
                        id: format!("{name}-{i}"),
                        stamp: String::new(),
                        session: Some(i.to_string()),
                        counted: true,
                        from,
                        folder: None,
                    })
                    .collect(),
                ..Default::default()
            },
        }
    }

    #[test]
    fn every_agent_crag_attaches_to_has_a_reader() {
        for h in Harness::ALL {
            assert!(
                READERS.iter().any(|r| r.agent() == h.name()),
                "no reader for {}",
                h.name()
            );
        }
        assert_eq!(READERS.len(), Harness::ALL.len());
    }

    #[test]
    fn what_was_found_is_told_per_agent_with_how_far_back_it_goes() {
        // 15 March 2025, noon: the same month in every time zone.
        let march = 1_742_040_000_000_000;
        let all = [
            history("claude-code", 1214, Some(march + 9_000_000_000_000)),
            history("codex", 37, Some(march)),
            history("cursor", 1, None),
        ];
        assert_eq!(
            told(&all).unwrap(),
            "1,214 sessions of Claude Code, 37 of Codex and 1 of Grok Build desktop app, going back to \
             March 2025"
        );
        assert_eq!(told(&[]), None);
    }

    #[test]
    fn a_database_in_use_is_still_asked_about() {
        let mut h = history("opencode", 0, None);
        h.found.in_use.push("OpenCode's opencode.db".into());
        assert_eq!(
            told(std::slice::from_ref(&h)).unwrap(),
            "those of OpenCode (in use, counted when brought in)"
        );
        assert!(beside(&[h])[0].starts_with("OpenCode's opencode.db is in use: "));
    }

    /// Counting stops when its time is over, and says how much more there is.
    #[test]
    fn counting_what_is_kept_has_an_end() {
        let dir = std::env::temp_dir().join(format!("crag-import-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let at = dir.join(".claude/projects/-w-shop");
        // One of them began in a repository, the others in a folder that is gone.
        std::fs::create_dir_all(dir.join("shop/.git")).unwrap();
        std::fs::create_dir_all(&at).unwrap();
        for i in 0..8 {
            let shop = match i {
                0 => crag_core::paths::slash(dir.join("shop")),
                _ => "/w/shop".into(),
            };
            let line = json!({
                "type": "user", "uuid": format!("u{i}"), "sessionId": format!("s{i}"),
                "cwd": shop, "timestamp": format!("2026-12-0{}T10:00:00.000Z", i + 1),
                "promptSource": "typed",
                "message": { "role": "user", "content": format!("we decided on plan {i}") },
            });
            let name = format!("0000000{i}-0000-4000-8000-000000000000.jsonl");
            std::fs::write(at.join(name), format!("{line}\n")).unwrap();
        }
        let places = Places::new(&dir, crag_core::import::Os::Linux, []);
        let claude = Harness::parse("claude-code").unwrap();
        let recent = |until| {
            recent(claude, &places, 120, until, &keep::load(&dir), &|_| {
                Some("shop".into())
            })
        };
        let got = recent(Instant::now() + Duration::from_secs(60));
        let all = got.sessions;
        assert_eq!((all.len(), got.of), (8, 1.0));
        let own = got.files.iter().filter(|(_, j)| j.own_until > 0);
        assert_eq!(own.count(), 1, "{:?}", got.files);
        assert_eq!(got.files.len(), 8);
        let ids: HashSet<i64> = all.iter().flatten().map(|r| r.id).collect();
        assert_eq!(ids.len(), 8, "no two rows have one number");
        assert!(all
            .iter()
            .flatten()
            .all(|r| r.project.as_deref() == Some("shop")));
        let some = recent(Instant::now());
        assert_eq!(
            (some.sessions.len(), some.of),
            (5, 1.6),
            "the fewest there can be a reading of"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_that_cannot_be_read_is_said_with_the_reason() {
        let mut h = history("devin", 0, None);
        let display = h.display();
        h.found.unread.push(Unread {
            what: "3 old Cascade chats".into(),
            why: "encrypted".into(),
        });
        assert_eq!(told(std::slice::from_ref(&h)), None);
        assert_eq!(
            beside(&[h]),
            [format!(
                "{display}: 3 old Cascade chats cannot be brought in: encrypted"
            )]
        );
    }

    /// A reader whose one source goes on for as long as it is taken from.
    struct Long(std::sync::atomic::AtomicUsize);

    impl Reader for Long {
        fn agent(&self) -> &'static str {
            "codex"
        }

        fn find(&self, _: &Places, _: &Stores) -> Found {
            Found::default()
        }

        fn read(
            &self,
            _: &Places,
            _: &Stores,
            _: &Source,
            out: &mut crag_core::import::Sink<'_>,
        ) -> Result<crag_core::import::Readout> {
            for i in 0..BATCH - 1 {
                out(serde_json::from_value(serde_json::json!({
                    "key": i.to_string(), "at": "2026-03-01T10:00:00.000000+00:00",
                    "folder": "/w", "seen": "message", "text": "x",
                }))?)?;
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            Ok(Default::default())
        }
    }

    #[test]
    fn a_stopped_import_takes_nothing_more_from_the_source_it_is_in() {
        let writer = writer("stopped-source");
        let places = Places::new(Path::new("/none"), crag_core::import::Os::Linux, []);
        let stop = AtomicBool::new(true);
        let rules = crag_core::keep::load(&writer.db.with_extension("rules"));
        let run = Run {
            writer: &writer,
            import: 1,
            places: &places,
            read: HashMap::new(),
            stop: &stop,
            past: RefCell::new(Past::new(&rules)),
        };
        let long = Long(Default::default());
        let source = history("codex", 1, None).found.sources.remove(0);
        let stores = Stores::reading(Path::new("/none/copies"));
        let e = one(&run, &long, &stores, &source, &mut Tally::default());
        assert!(e.is_err());
        assert_eq!(long.0.load(Ordering::SeqCst), 0);
    }

    /// A reader with a fault that the second of its sources brings out.
    struct Faulty;

    impl Reader for Faulty {
        fn agent(&self) -> &'static str {
            "codex"
        }

        fn find(&self, _: &Places, _: &Stores) -> Found {
            Found::default()
        }

        fn read(
            &self,
            _: &Places,
            _: &Stores,
            source: &Source,
            out: &mut crag_core::import::Sink<'_>,
        ) -> Result<crag_core::import::Readout> {
            assert_ne!(source.id, "codex-1", "the fault");
            out(said(&source.id, "the kettle"))?;
            Ok(Default::default())
        }
    }

    #[test]
    fn a_fault_in_one_session_does_not_end_the_import() {
        let writer = writer("fault");
        let (import, _) = writer.step(ledger::begin).unwrap();
        let places = Places::new(Path::new("/none"), crag_core::import::Os::Linux, []);
        let rules = crag_core::keep::load(&writer.db.with_extension("rules"));
        let run = Run {
            writer: &writer,
            import,
            places: &places,
            read: HashMap::new(),
            stop: &AtomicBool::new(false),
            past: RefCell::new(Past::new(&rules)),
        };
        let sources = history("codex", 3, None).found.sources;
        let stores = Stores::reading(Path::new("/none/copies"));
        let (mut quiet, mut tally) = (Progress::quiet(), Tally::default());
        let read = run.all(&Faulty, "Codex", &stores, &sources, &mut quiet, &mut tally);
        read.unwrap();
        assert_eq!(tally.added.added, 2);
        assert_eq!(
            trouble(&tally),
            ["1 file could not be read: crag failed on codex-1"]
        );
        // The next import asks for it again, and for no other.
        let (_, done) = writer.step(ledger::begin).unwrap();
        let mut done: Vec<String> = done.into_iter().map(|d| d.source).collect();
        done.sort();
        assert_eq!(done, ["codex-0", "codex-2"]);
    }

    fn writer(tag: &str) -> Writer {
        let dir = std::env::temp_dir().join(format!("crag-writes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Writer::at(&dir.join("engine.db")).unwrap()
    }

    fn said(key: &str, text: &str) -> Entry {
        serde_json::from_value(serde_json::json!({
            "key": key, "at": "2026-03-01T10:00:00.000000+00:00", "folder": "/w",
            "harness": "codex", "session_id": "s", "seen": "message", "text": text,
            "said_by": "operator",
        }))
        .unwrap()
    }

    #[test]
    fn history_is_brought_in_once_packed_as_it_comes_and_taken_back_whole() {
        let writer = writer("whole");
        let (import, _) = writer.step(ledger::begin).unwrap();
        let all: Vec<Entry> = (0..400)
            .map(|i| said(&i.to_string(), &format!("the kettle number {i}")))
            .collect();
        for some in all.chunks(BATCH) {
            assert_eq!(
                writer
                    .add(import, "f", some, None, &|| Ok(()))
                    .unwrap()
                    .added,
                some.len()
            );
        }
        let waiting = "SELECT COUNT(*) FROM observations";
        let waiting: i64 = writer.conn.query_row(waiting, [], |r| r.get(0)).unwrap();
        assert!(
            waiting < 200,
            "{waiting} rows wait: a hook looks through them"
        );
        let again = writer.add(import, "f", &all[..9], None, &|| Ok(()));
        assert_eq!(again.unwrap().known, 9);
        writer.step(|conn| ledger::finish(conn, import)).unwrap();
        let there = imports(&writer.db).unwrap();
        assert_eq!((there.len(), there[0].entries), (1, 400));
        take_back(&writer.db, None).unwrap();
        assert!(imports(&writer.db).unwrap().is_empty());
        let mut left = 0;
        crag_core::index::seen::each(&writer.conn, 0, |_| {
            left += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(left, 0);
    }

    /// The agents at work go first. What could not be written is tried again, and
    /// what is refused is not.
    #[test]
    fn a_busy_ledger_is_asked_again_and_one_that_refuses_is_not() {
        let writer = writer("busy");
        writer.conn.busy_timeout(Duration::from_millis(50)).unwrap();
        let other = Connection::open(&writer.db).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let let_go = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            other.execute_batch("COMMIT").unwrap();
        });
        let (import, _) = writer.step(ledger::begin).unwrap();
        let_go.join().unwrap();
        writer.step(|conn| ledger::finish(conn, import)).unwrap();
        let refused = writer
            .add(import, "f", &[said("a", "x")], None, &|| Ok(()))
            .unwrap_err();
        assert!(refused.to_string().contains("is not open"), "{refused:#}");
    }

    #[test]
    fn a_stopped_import_says_so_and_its_copies_are_gone() {
        let dir = std::env::temp_dir().join(format!("crag-import-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join(".local/share/opencode");
        std::fs::create_dir_all(&data).unwrap();
        // The agent is running: its tables are in its log alone.
        let theirs = rusqlite::Connection::open(data.join("opencode.db")).unwrap();
        theirs.pragma_update(None, "journal_mode", "WAL").unwrap();
        theirs.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
        theirs
            .execute_batch(
                r#"CREATE TABLE session (id, parent_id, directory, time_created, time_updated);
                 CREATE TABLE message (id, session_id, time_created, data);
                 CREATE TABLE part (id, message_id, data);
                 INSERT INTO session VALUES ('s', NULL, '/w', 1797900000000, 1797900000000);
                 INSERT INTO message VALUES ('m', 's', 1797900000000, '{"role":"user"}');
                 INSERT INTO part VALUES ('p', 'm', '{"type":"text","text":"hello"}');"#,
            )
            .unwrap();
        let places = Places::new(&dir, crag_core::import::Os::Linux, []);
        let copies = dir.join("copies");
        let writer = writer("stopped-import");
        let stop = AtomicBool::new(true);
        let rules = crag_core::keep::load(&writer.db.with_extension("rules"));
        let run = Run {
            writer: &writer,
            import: 1,
            places: &places,
            read: HashMap::new(),
            stop: &stop,
            past: RefCell::new(Past::new(&rules)),
        };
        let reader = *READERS.iter().find(|r| r.agent() == "opencode").unwrap();
        let stores = Stores::reading(&copies);
        let found = reader.find(&places, &stores);
        assert_eq!(found.sessions(), 1);
        assert!(copies.exists(), "it had to be copied");
        let e = run
            .all(
                reader,
                "OpenCode",
                &stores,
                &found.sources,
                &mut Progress::new(),
                &mut Tally::default(),
            )
            .err()
            .unwrap();
        assert!(e.to_string().contains("`crag import` carries on"), "{e:#}");
        drop(stores);
        assert!(!copies.exists());
        drop(theirs);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a person kept out, paused or forgot does not come back out of an agent's own
    /// files, and neither does what a subagent read there out of its parent's.
    #[test]
    fn an_import_brings_back_nothing_crag_was_told_to_leave_alone() {
        use serde_json::{json, Value};
        let dir = std::env::temp_dir().join(format!("crag-import-rules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let line = |id: &str, at: &str, cwd: &str, rest: Value| {
            let mut v = json!({ "sessionId": id, "cwd": cwd, "version": "2.0.0",
                "timestamp": format!("2026-10-01T{at}Z"), "uuid": format!("{id}{at}{cwd}") });
            for (key, value) in rest.as_object().unwrap() {
                v[key] = value.clone();
            }
            v
        };
        let says = |id: &str, at: &str, cwd: &str, text: &str| {
            line(
                id,
                at,
                cwd,
                json!({ "type": "user", "message": { "role": "user", "content": text } }),
            )
        };
        let ran = |id: &str, at: &str, path: &str, prints: &str| {
            let call = json!([{ "type": "tool_use", "id": at, "name": "Grep",
                "input": { "pattern": "x", "path": path } }]);
            let result = json!([{ "type": "tool_result", "tool_use_id": at, "content": prints }]);
            [
                line(
                    id,
                    &format!("{at}:00"),
                    "/work",
                    json!({ "type": "assistant", "message": { "role": "assistant", "content": call } }),
                ),
                line(
                    id,
                    &format!("{at}:30"),
                    "/work",
                    json!({ "type": "user", "message": { "role": "user", "content": result } }),
                ),
            ]
        };
        let [main, there, gone] =
            ["1", "2", "3"].map(|n| format!("{n}{}", "1111111-1111-4111-8111-111111111111"));
        let put = |path: String, lines: Vec<Value>| {
            let path = dir.join(".claude/projects/-work").join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text: Vec<String> = lines.iter().map(Value::to_string).collect();
            std::fs::write(path, text.join("\n") + "\n").unwrap();
        };
        let mut lines = vec![says(&main, "09:00:00", "/work", "stays 1")];
        lines.extend(ran(
            &main,
            "09:05",
            "/work",
            "goes: the other agent said 12",
        ));
        lines.push(says(&main, "09:06:00", "/work", "stays 2"));
        lines.extend(ran(&main, "09:07", "/work", "stays 3"));
        lines.extend(ran(
            &main,
            "09:08",
            "/clients/acme",
            "goes: an argument names it",
        ));
        lines.push(says(&main, "10:30:00", "/work", "goes: in the pause"));
        lines.push(says(&main, "11:30:00", "/work", "stays 4"));
        put(format!("{main}.jsonl"), lines);
        let mut lines = Vec::from(ran(&main, "09:02", "/work", "stays: nothing here"));
        lines.extend(ran(&main, "09:03", "/clients/acme/key", "goes: 12"));
        for one in &mut lines {
            one["isSidechain"] = true.into();
            one["agentId"] = "a1".into();
        }
        put(format!("{main}/subagents/agent-a1.jsonl"), lines);
        put(
            format!("{there}.jsonl"),
            vec![
                says(
                    &there,
                    "09:00:00",
                    "/clients/acme/src",
                    "goes: in the folder",
                ),
                says(&there, "09:01:00", "/work", "goes: it was used there"),
            ],
        );
        put(
            format!("{gone}.jsonl"),
            vec![says(&gone, "09:00:00", "/work", "goes: forgotten")],
        );

        let writer = writer("rules");
        let home = writer.db.with_extension("rules");
        let at =
            |hour: u64| parse_iso_micros("2026-10-01T00:00:00Z").unwrap() + hour * 3_600_000_000;
        crag_core::keep::change(&home, |kept| {
            kept.add_folder(crag_core::keep::Folder::named("/clients/acme"));
            kept.begin_pause(at(10), Some(at(11)));
            kept.forget_sessions(std::slice::from_ref(&gone));
        })
        .unwrap();
        let rules = crag_core::keep::load(&home);
        let places = Places::new(&dir, crag_core::import::Os::Linux, []);
        let (import, _) = writer.step(ledger::begin).unwrap();
        let run = Run {
            writer: &writer,
            import,
            places: &places,
            read: HashMap::new(),
            stop: &AtomicBool::new(false),
            past: RefCell::new(Past::new(&rules)),
        };
        let reader = *READERS.iter().find(|r| r.agent() == "claude-code").unwrap();
        let stores = Stores::reading(&dir.join("copies"));
        let found = reader.find(&places, &stores);
        let (mut quiet, mut tally) = (Progress::quiet(), Tally::default());
        let read = run.all(
            reader,
            "Claude Code",
            &stores,
            &found.sources,
            &mut quiet,
            &mut tally,
        );
        read.unwrap();
        let mut stmt = writer
            .conn
            .prepare("SELECT text FROM observations ORDER BY seen_at")
            .unwrap();
        let kept = stmt.query_map([], |r| r.get(0)).unwrap();
        let kept: Vec<String> = kept.collect::<rusqlite::Result<_>>().unwrap();
        let stays = [
            "stays 1",
            "stays: nothing here",
            "stays 2",
            "stays 3",
            "stays 4",
        ];
        assert_eq!(kept, stays);
        assert_eq!((tally.added.added, tally.left), (5, 7));
        // It is read again once crag may have more of it.
        let done: i64 = writer
            .conn
            .query_row("SELECT COUNT(*) FROM import_sources", [], |r| r.get(0))
            .unwrap();
        assert_eq!(done, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What somebody says while an import runs holds for what it has yet to write, of
    /// which it had asked before.
    #[test]
    fn an_import_that_runs_heeds_what_it_is_told_meanwhile() {
        let home = Home::new("meanwhile");
        home.transcript(ONE, &[("09:00:00", "the first secret")]);
        let there = home.dir.join("there");
        std::fs::create_dir_all(there.join(".crag")).unwrap();
        let places = Places::new(&home.dir, crag_core::import::Os::Linux, []);
        let reader = *READERS.iter().find(|r| r.agent() == "claude-code").unwrap();
        let stores = Stores::reading(&home.dir.join("copies"));
        let sources = reader.find(&places, &stores).sources;
        let (import, _) = home.writer.step(ledger::begin).unwrap();
        let bring = |then: &dyn Fn(&Run)| {
            let rules = keep::load(&home.crag);
            let run = Run {
                writer: &home.writer,
                import,
                places: &places,
                read: HashMap::new(),
                stop: &AtomicBool::new(false),
                past: RefCell::new(Past::new(&rules)),
            };
            then(&run);
            let (mut quiet, mut tally) = (Progress::quiet(), Tally::default());
            run.all(
                reader,
                "Claude Code",
                &stores,
                &sources,
                &mut quiet,
                &mut tally,
            )
        };
        let told = |f: &dyn Fn(&mut keep::Kept)| {
            let ended = bring(&|_| keep::change(&home.crag, |kept| f(kept)).unwrap());
            assert!(has_changed(&ended.unwrap_err()));
            assert_eq!(home.texts(), Vec::<String>::new());
            // It begins again, and is let in to nothing.
            bring(&|_| {}).unwrap();
            assert_eq!(home.texts(), Vec::<String>::new());
        };
        told(&|kept| kept.forget_sessions(&[ONE.to_string()]));
        std::fs::remove_dir_all(&home.crag).unwrap();
        told(&|kept| {
            kept.add_folder(keep::Folder::named("/work"));
        });
        std::fs::remove_dir_all(&home.crag).unwrap();
        // A repository says it for itself, and that is in no list.
        bring(&|run| {
            let mut one = said("k", "x");
            one.seen.folder = there.to_string_lossy().into();
            let all = [one];
            run.still_may(&all).unwrap();
            std::fs::write(there.join(".crag/keep-out"), "").unwrap();
            assert!(has_changed(&run.still_may(&all).unwrap_err()));
        })
        .unwrap();
        assert_eq!(home.texts(), ["the first secret"]);
    }

    /// The home of somebody who uses Claude Code, with transcripts in it.
    struct Home {
        dir: PathBuf,
        writer: Writer,
        crag: PathBuf,
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const ONE: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER: &str = "00000000-1111-4111-8111-111111111111";

    impl Home {
        fn new(tag: &str) -> Home {
            let name = format!("crag-import-{tag}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            let writer = writer(tag);
            let crag = writer.db.with_extension("home");
            Home { dir, writer, crag }
        }

        /// A transcript of `session`: when each was typed, and what. A line keeps its name
        /// in a fork.
        fn transcript(&self, session: &str, lines: &[(&str, &str)]) {
            let folder = self.dir.join(".claude/projects/-work");
            std::fs::create_dir_all(&folder).unwrap();
            let lines = lines.iter().map(|(at, text)| {
                serde_json::json!({ "sessionId": session, "cwd": "/work", "version": "2.0.0",
                    "type": "user", "timestamp": format!("2026-10-01T{at}Z"), "uuid": at,
                    "message": { "role": "user", "content": text } })
                .to_string()
                    + "\n"
            });
            std::fs::write(
                folder.join(format!("{session}.jsonl")),
                lines.collect::<String>(),
            )
            .unwrap();
        }

        /// crag saw this itself.
        fn live(&self, session: &str, at: &str, text: &str) {
            let o = crag_core::observe::Observation {
                folder: "/work".into(),
                project: None,
                harness: Some("claude-code".into()),
                session_id: Some(session.into()),
                seen: crag_core::observe::Seen::Message,
                tool: None,
                subject: None,
                text: text.into(),
                said_by: None,
            };
            let at = format!("2026-10-01T{at}.000000+00:00");
            crag_core::observe::record_at(&self.writer.conn, &o, &at).unwrap();
        }

        /// `crag import`, and its number.
        fn bring(&self) -> i64 {
            self.bring_of("claude-code")
        }

        fn bring_of(&self, agent: &str) -> i64 {
            let rules = keep::load(&self.crag);
            let places = Places::new(&self.dir, crag_core::import::Os::Linux, []);
            let (import, _) = self.writer.step(ledger::begin).unwrap();
            let run = Run {
                writer: &self.writer,
                import,
                places: &places,
                read: HashMap::new(),
                stop: &AtomicBool::new(false),
                past: RefCell::new(Past::new(&rules)),
            };
            let reader = *READERS.iter().find(|r| r.agent() == agent).unwrap();
            let stores = Stores::reading(&self.dir.join("copies"));
            let sources = reader.find(&places, &stores).sources;
            let (late, now): (Vec<_>, Vec<_>) = sources.into_iter().partition(Source::of_many);
            for sources in [now, late] {
                run.all(
                    reader,
                    "Claude Code",
                    &stores,
                    &sources,
                    &mut Progress::quiet(),
                    &mut Tally::default(),
                )
                .unwrap();
            }
            let conn = &self.writer.conn;
            ledger::finish(conn, import).unwrap();
            import
        }

        fn undo(&self, import: i64) {
            let step = || self.writer.step(|conn| ledger::undo(conn, import, 10));
            while !step().unwrap().done {}
        }

        /// The session, the number and the words of everything on record, in the order it
        /// happened.
        fn all(&self) -> Vec<(String, i64, String)> {
            let sql = "SELECT session_id, id, text FROM observations ORDER BY seen_at, session_id";
            let mut stmt = self.writer.conn.prepare(sql).unwrap();
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
            rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
        }

        fn texts(&self) -> Vec<String> {
            self.all().into_iter().map(|(.., text)| text).collect()
        }

        /// Has crag erase what has `word` in it, as a person does by its number.
        fn erase(&self, word: &str) {
            use crag_core::forget::{forget, What};
            let ids = self.all().into_iter();
            let ids = ids
                .filter(|(.., text)| text.contains(word))
                .map(|one| one.1);
            let install = crag_core::record::Install {
                given: Some("01".repeat(32)),
                ..Default::default()
            };
            let what = What::Things(ids.collect());
            forget(&self.writer.conn, &install, &self.crag, &what, false).unwrap();
        }
    }

    /// The transcript of an agent still has what a person had crag erase by its number.
    #[test]
    fn a_thing_that_was_erased_does_not_come_back_out_of_the_transcript() {
        let home = Home::new("erased");
        home.transcript(
            ONE,
            &[
                ("09:00:00.100", "before crag"),
                ("09:10:00.200", "the zanzibarquokka before crag"),
                ("10:00:00.300", "seen live"),
                ("10:10:00.400", "the zanzibarquokka, seen live"),
            ],
        );
        home.live(ONE, "10:00:00", "seen live");
        home.live(ONE, "10:10:00", "the zanzibarquokka, seen live");
        let first = home.bring();
        assert_eq!(home.all().len(), 4);
        home.erase("zanz");
        for is_taken_back in [false, true] {
            if is_taken_back {
                home.undo(first);
                assert_eq!(home.all().len(), 1);
            }
            home.bring();
            assert_eq!(
                home.texts(),
                ["before crag", "seen live"],
                "{is_taken_back}"
            );
        }
    }

    /// A fork begins with what was said before it, under an id of its own. It can be read
    /// before the session it is of: both began at the same time.
    #[test]
    fn a_thing_that_was_erased_does_not_come_back_out_of_a_fork() {
        let said = [
            ("10:00:00.300", "hello"),
            ("10:10:00.400", "the password is zanzibarquokka"),
            ("10:20:00.500", "and now the tests"),
        ];
        let after = [("11:00:00.100", "another way"), ("11:00:09.100", "go on")];
        for is_live in [true, false] {
            for (session, fork) in [(ONE, OTHER), (OTHER, ONE)] {
                for is_gone in [false, true] {
                    let home = Home::new("forked");
                    let case = format!("live {is_live}, {session}, its file is gone: {is_gone}");
                    home.transcript(session, &said);
                    home.transcript(fork, &[&said[..], &after[..]].concat());
                    let mut import = None;
                    if is_live {
                        for (at, text) in said {
                            home.live(session, &at[..8], text);
                        }
                    } else {
                        import = Some(home.bring());
                    }
                    home.erase("zanz");
                    if let Some(import) = import {
                        home.undo(import);
                    }
                    if is_gone {
                        let file = format!(".claude/projects/-work/{session}.jsonl");
                        std::fs::remove_file(home.dir.join(file)).unwrap();
                    }
                    let import = home.bring();
                    let texts = home.texts();
                    assert!(!texts.concat().contains("zanz"), "{case}: {texts:?}");
                    for text in ["hello", "and now the tests", "another way", "go on"] {
                        assert!(texts.iter().any(|t| t == text), "{case}: {text} {texts:?}");
                    }
                    // And not when that is taken back, either.
                    home.undo(import);
                    home.bring();
                    assert_eq!(home.texts(), texts, "{case}");
                }
            }
        }
    }

    /// The plain transcript of Cursor has no times: all of it is as old as the file.
    #[test]
    fn a_thing_that_was_erased_does_not_come_back_out_of_a_transcript_without_times() {
        let said = [
            ("user", "hello"),
            ("assistant", "hi"),
            ("user", "the password is zanzibarquokka"),
            ("assistant", "ok"),
            ("user", "one more thing"),
            ("assistant", "sure"),
        ];
        let write = |home: &Home, upto: usize, hours_ago: u64| {
            let folder = home.dir.join(".cursor/projects/work/agent-transcripts/c1");
            std::fs::create_dir_all(&folder).unwrap();
            let line = |(role, text): &(&str, &str)| {
                let content = serde_json::json!([{ "type": "text", "text": text }]);
                serde_json::json!({ "role": role, "message": { "content": content } }).to_string()
                    + "\n"
            };
            let file = folder.join("c1.jsonl");
            std::fs::write(&file, said[..upto].iter().map(line).collect::<String>()).unwrap();
            let at = std::time::SystemTime::now() - Duration::from_secs(hours_ago * 3600);
            let file = std::fs::File::options().append(true).open(&file).unwrap();
            file.set_modified(at).unwrap();
        };
        let left = ["hello", "hi", "ok", "one more thing", "sure"];
        let home = Home::new("undated");
        write(&home, 4, 3);
        let first = home.bring_of("cursor");
        assert_eq!(home.all().len(), 4);
        home.erase("zanz");
        write(&home, 6, 2);
        let second = home.bring_of("cursor");
        assert_eq!(home.texts(), left);
        home.undo(second);
        home.undo(first);
        write(&home, 6, 1);
        home.bring_of("cursor");
        assert_eq!(home.texts(), left);

        // crag saw this one itself, and the file is from a while after that.
        let home = Home::new("undated-live");
        for (at, (_, text)) in ["10:00:00", "10:01:00", "10:02:00"].iter().zip(said) {
            let o = crag_core::observe::Observation {
                folder: "/work".into(),
                project: None,
                harness: Some("cursor".into()),
                session_id: Some("c1".into()),
                seen: crag_core::observe::Seen::Message,
                tool: None,
                subject: None,
                text: text.into(),
                said_by: None,
            };
            let at = format!("2026-10-01T{at}.000000+00:00");
            crag_core::observe::record_at(&home.writer.conn, &o, &at).unwrap();
        }
        home.erase("zanz");
        write(&home, 6, 2);
        home.bring_of("cursor");
        assert_eq!(home.texts(), ["hello", "hi"]);
    }

    /// The log of prompts has several a minute, and only one of them was erased.
    #[test]
    fn what_was_typed_right_before_and_after_an_erased_prompt_comes_back() {
        let home = Home::new("log");
        let typed = [
            (0, "one"),
            (12, "the zanzibarquokka"),
            (24, "two"),
            (90, "three"),
        ];
        let line = |(at, text): (i64, &str)| {
            let line = serde_json::json!({ "display": text, "pastedContents": {},
                "timestamp": 1_790_000_000_000i64 + at * 1000, "project": "/work",
                "sessionId": ONE });
            line.to_string() + "\n"
        };
        std::fs::create_dir_all(home.dir.join(".claude")).unwrap();
        let log = home.dir.join(".claude/history.jsonl");
        std::fs::write(log, typed.map(line).concat()).unwrap();
        let import = home.bring();
        assert_eq!(home.all().len(), 4);
        home.erase("zanz");
        assert_eq!(imports(&home.writer.db).unwrap()[0].entries, 3);
        home.undo(import);
        home.bring();
        assert_eq!(home.texts(), ["one", "two", "three"]);
    }
}
