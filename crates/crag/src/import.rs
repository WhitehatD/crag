//! `crag import`: the sessions each agent kept before crag was attached,
//! brought into the memory at the times they happened. Whether to is asked in
//! [`crate::answer`].
//!
//! This process reads ([`crag_core::import`]) and the daemon writes, as with
//! everything: entries go to it in small batches, and between two batches
//! this waits at least as long as the last one took, so a hook or a recall
//! always finds the daemon free. It runs at the lowest priority the system
//! has. Stopped anywhere, it carries on from there the next time, and takes
//! the copies it made of agents' databases with it ([`stopping`]).

use crate::harness::Harness;
use anyhow::{bail, Context, Result};
use crag_core::asked::{self, Answer};
use crag_core::first::outside::{in_a_repository, Files};
use crag_core::import::ledger::{Added, Done, Import};
use crag_core::import::{Entry, Found, Places, Reader, Source, Stores, READERS};
use crag_core::observe::Row;
use crag_core::words::{grouped, plural};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Entries sent together, at most.
const BATCH: usize = 32;
/// And the most characters of them. Both keep the daemon's writer taken for
/// some tens of milliseconds: a hook's observation waits at most 300.
const BATCH_CHARS: usize = 64 * 1024;

pub const USAGE: &str = "\
crag import: bring in the sessions your agents kept before crag was attached

USAGE:
    crag import [--agent <name>]... [--url <daemon-url>]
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

/// `352 sessions of Claude Code, 96 of Codex and 66 of Cursor, going back to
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
    crate::crag_home().join("import")
}

/// Where this run copies agents' databases to read them.
fn copies() -> PathBuf {
    all_copies().join(std::process::id().to_string())
}

/// Remove copies a run that was killed left. They can hold an agent's
/// sign-in, so every command of this file and the daemon's start do it.
pub fn clear_copies() {
    crag_core::import::store::clear_left(&all_copies());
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
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let Ok(rt) = rt else { return };
            let by_hand = rt.block_on(async {
                match asked_to_end().await {
                    Ok(by_hand) => by_hand,
                    Err(_) => std::future::pending().await,
                }
            });
            // Ctrl-C is the person's: it goes on when they say so. Everything else
            // that ends this is not, and then it goes on by itself.
            if by_hand && std::io::stdout().is_terminal() {
                let _ = File::create(paused_file());
            }
            STOPPING.store(true, Ordering::SeqCst);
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

/// Whether it was asked for with Ctrl-C.
#[cfg(windows)]
async fn asked_to_end() -> std::io::Result<bool> {
    use tokio::signal::windows as on;
    let (mut c, mut b) = (on::ctrl_c()?, on::ctrl_break()?);
    let (mut closed, mut down) = (on::ctrl_close()?, on::ctrl_shutdown()?);
    Ok(tokio::select! {
        _ = c.recv() => true,
        _ = b.recv() => false,
        _ = closed.recv() => false,
        _ = down.recv() => false,
    })
}

#[cfg(unix)]
async fn asked_to_end() -> std::io::Result<bool> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut c = signal(SignalKind::interrupt())?;
    let mut end = signal(SignalKind::terminate())?;
    let mut closed = signal(SignalKind::hangup())?;
    Ok(tokio::select! {
        _ = c.recv() => true,
        _ = end.recv() => false,
        _ = closed.recv() => false,
    })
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
// The daemon's side of it
// ---------------------------------------------------------------------------

/// The daemon this import writes through.
pub struct Writer {
    url: String,
    agent: ureq::Agent,
    /// How long a busy daemon is left alone before it is asked again.
    busy_wait: Duration,
}

/// How often a busy daemon is asked again before the import stops.
const BUSY_TRIES: usize = 60;

impl Writer {
    pub fn at(url: &str) -> Self {
        Writer {
            url: url.trim_end_matches('/').to_string(),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout(Duration::from_secs(120))
                .build(),
            busy_wait: Duration::from_secs(5),
        }
    }

    /// One call. A daemon that is restarting (an update, a new login) is
    /// waited for, and so is one that is busy, for longer: history can wait, and
    /// the agents at work go first. Every call can be sent again without
    /// recording anything twice.
    pub fn call(&self, path: &str, body: &Value) -> Result<Value> {
        let url = format!("{}/{path}", self.url);
        let (mut waited, mut busy) = (0, 0);
        loop {
            let sent = crate::auth::signed(self.agent.post(&url), &self.url).send_json(body);
            let why = match sent {
                Ok(r) => return Ok(r.into_json()?),
                Err(ureq::Error::Status(404, _)) => bail!(
                    "the daemon running at {} is of an older crag: restart it, then run this again",
                    self.url
                ),
                // A new daemon has a new token, read again on the next try.
                Err(ureq::Error::Status(401, _)) if waited > 0 => "it refused the token".into(),
                Err(ureq::Error::Status(_, r)) => {
                    let said: Value = r.into_json().unwrap_or(Value::Null);
                    let why = said["error"].as_str().unwrap_or("the daemon refused");
                    if said["busy"] != true || busy >= BUSY_TRIES || stopping() {
                        bail!("{why}");
                    }
                    busy += 1;
                    std::thread::sleep(self.busy_wait);
                    continue;
                }
                Err(e) => e.to_string(),
            };
            if waited >= 6 || stopping() {
                bail!("the daemon at {} does not answer ({why})", self.url);
            }
            waited += 1;
            std::thread::sleep(Duration::from_millis(500 * waited));
        }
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

/// Bring in everything `agents` kept, through the daemon at `url`.
pub fn bring(url: &str, places: &Places, agents: &[Harness]) -> Result<()> {
    crate::idle_priority();
    let _ = std::fs::remove_file(paused_file());
    // For [`is_running`]. Two that run at once do no harm: nothing is recorded
    // twice.
    let mark = File::create(running_file());
    let _running = mark.as_ref().is_ok_and(|f| f.try_lock().is_ok());
    let writer = Writer::at(url);
    let begun = writer.call("import/begin", &json!({}))?;
    let import = begun["import"]
        .as_i64()
        .context("the daemon named no import")?;
    let done: Vec<Done> = serde_json::from_value(begun["done"].clone())?;
    let read: HashMap<(String, String), String> = done
        .into_iter()
        .map(|d| ((d.agent, d.source), d.stamp))
        .collect();
    let folder = copies();
    stop_with(&folder);
    let started = Instant::now();
    let mut total = Added::default();
    let mut progress = Progress::new();
    let run = Run {
        writer: &writer,
        import,
        places,
        read,
        stop: &STOPPING,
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
        let mut tally = run.all(reader, display, &stores, &now, &mut progress)?;
        tally.took = begun.elapsed();
        progress.done(&summed(display, sessions, &tally));
        for line in trouble(&tally) {
            println!("    {line}");
        }
        total += tally.added;
    }
    // Every agent's logs of prompts, for what no session above had.
    for (reader, display, late) in logs {
        let stores = Stores::reading(&folder);
        let tally = run.all(reader, display, &stores, &late, &mut progress)?;
        if tally.added.added > 0 {
            progress.done(&format!(
                "{display}: {} from its log of prompts, of sessions or parts of them kept nowhere else",
                plural(tally.added.added, "prompt")
            ));
        }
        for line in trouble(&tally) {
            progress.done(&format!("{display}'s log of prompts: {line}"));
        }
        total += tally.added;
    }
    let _ = std::fs::remove_dir(all_copies());
    writer.call("import/finish", &json!({ "import": import }))?;
    if total.added == 0 {
        println!("Nothing new: everything there was already in the memory.");
        return Ok(());
    }
    println!(
        "Brought in {} entries in {}. They are found by their words now. Finding them by\nmeaning comes over the next hours: the daemon works through them slowly, to keep\nthis machine cool. `crag import --undo` takes them back.",
        grouped(total.added),
        seconds(started.elapsed())
    );
    Ok(())
}

/// The file a running import holds.
fn running_file() -> PathBuf {
    crate::crag_home().join("import.lock")
}

/// There when a person stopped an import by hand.
fn paused_file() -> PathBuf {
    crate::crag_home().join("import.paused")
}

/// Whether an import in the ledger at `db` was stopped before its end, and none is
/// at it now.
pub fn is_broken_off(db: &Path) -> bool {
    let open = || -> Option<bool> {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        let conn = rusqlite::Connection::open_with_flags(db, flags).ok()?;
        let sql = "SELECT EXISTS(SELECT 1 FROM imports WHERE state = 'open')";
        conn.query_row(sql, [], |r| r.get(0)).ok()
    };
    open() == Some(true) && !is_running()
}

/// Goes on with an import that something killed, in a process of its own. One the
/// person stopped by hand waits for them.
pub fn go_on(db: &Path, url: &str) {
    if !is_broken_off(db) || paused_file().exists() {
        return;
    }
    let answers = asked::load(&crate::crag_home());
    let yes = answers.history_all().filter(|(_, a)| a.yes);
    let agents: Vec<Harness> = yes.filter_map(|(t, _)| Harness::parse(t)).collect();
    if let Err(e) = start(&agents, url) {
        eprintln!("crag: the old sessions are not brought in yet ({e:#}): `crag import` does it");
    }
}

/// Whether an import is going on, in this process or another.
pub fn is_running() -> bool {
    File::open(running_file())
        .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Starts bringing in what `agents` kept, in a process of its own that ends when
/// it is done. An agent's shell ends a command long before a whole history is
/// read. Nothing when one is at it already.
pub fn start(agents: &[Harness], url: &str) -> Result<()> {
    if agents.is_empty() || is_running() {
        return Ok(());
    }
    let mut args = vec!["import".to_string(), "--url".into(), url.into()];
    for h in agents {
        args.extend(["--agent".into(), h.name().into()]);
    }
    let logs = crate::crag_home().join("logs");
    std::fs::create_dir_all(&logs)?;
    crate::service::alone(&crate::own_exe()?, &args, &logs.join("import.log"))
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

/// The recent sessions `agent` kept, read until `until`.
pub fn recent(
    agent: Harness,
    places: &Places,
    n: usize,
    until: Instant,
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
        let done = reader.read(places, &stores, source, &mut |e| {
            entries.push(e);
            Ok(())
        });
        read += 1;
        if done.is_ok() && !entries.is_empty() {
            // Below nothing: these numbers are never one of the ledger's.
            let from = -1_000_000_000 + rows.iter().map(Vec::len).sum::<usize>() as i64;
            rows.push(crag_core::first::rows(entries, from, project));
        }
        let may = crag_core::first::may_read;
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

/// Brings in these sessions of `agent` and no others. The import stays open for
/// the rest, which [`start`] brings in; one that is going on beside this may end
/// it meanwhile, and then it is begun again.
pub fn bring_sessions(
    url: &str,
    places: &Places,
    agent: Harness,
    sessions: &HashSet<String>,
) -> Result<()> {
    let folder = copies();
    stop_with(&folder);
    let Some(reader) = READERS.iter().find(|r| r.agent() == agent.name()) else {
        return Ok(());
    };
    let writer = Writer::at(url);
    let stores = Stores::reading(&folder);
    let wanted = |s: &Source| s.session.as_ref().is_some_and(|s| sessions.contains(s));
    let sources: Vec<Source> = newest(*reader, places, &stores, usize::MAX)
        .into_iter()
        .filter(wanted)
        .collect();
    for again in [true, true, false] {
        let begun = writer.call("import/begin", &json!({}))?;
        let done: Vec<Done> = serde_json::from_value(begun["done"].clone())?;
        let run = Run {
            writer: &writer,
            import: begun["import"]
                .as_i64()
                .context("the daemon named no import")?,
            places,
            read: done
                .into_iter()
                .map(|d| ((d.agent, d.source), d.stamp))
                .collect(),
            stop: &STOPPING,
        };
        let display = agent.dialect().display;
        match run.all(*reader, display, &stores, &sources, &mut Progress::quiet()) {
            Ok(_) => return Ok(()),
            Err(e) if again && format!("{e:#}").contains("is not open") => {}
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
}

impl Run<'_> {
    fn all(
        &self,
        reader: &dyn Reader,
        display: &str,
        stores: &Stores,
        sources: &[Source],
        progress: &mut Progress,
    ) -> Result<Tally> {
        let mut tally = Tally {
            sources: sources.len(),
            ..Default::default()
        };
        for (i, source) in sources.iter().enumerate() {
            let key = (reader.agent().to_string(), source.id.clone());
            if self.read.get(&key) == Some(&source.stamp) {
                tally.unchanged += 1;
                continue;
            }
            progress.show(&format!(
                "{display}: {} of {}, {} entries",
                grouped(i),
                grouped(tally.sources),
                grouped(tally.added.added)
            ));
            one(self, reader, stores, source, &mut tally)?;
        }
        Ok(tally)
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
    let (writer, import) = (run.writer, run.import);
    let kept = "the import stopped; what it brought in is kept, and `crag import` carries on";
    let mut held: Vec<Entry> = Vec::new();
    let mut chars = 0;
    let mut given = 0;
    // An error of the daemon's ends the import; one of the source, only it.
    let mut lost: Option<anyhow::Error> = None;
    let mut send = |held: &mut Vec<Entry>, done: Option<Done>| -> Result<()> {
        let began = Instant::now();
        let body = json!({
            "import": import, "source": source.id, "entries": held, "done": done,
        });
        let got = writer.call("import/add", &body)?;
        held.clear();
        tally.added += serde_json::from_value::<Added>(got)?;
        std::thread::sleep(began.elapsed().max(Duration::from_millis(1)));
        Ok(())
    };
    let read = reader.read(run.places, stores, source, &mut |e| {
        if run.stop.load(Ordering::SeqCst) {
            bail!("stopped");
        }
        given += 1;
        chars += e.seen.text.len();
        held.push(e);
        if held.len() >= BATCH || chars >= BATCH_CHARS {
            chars = 0;
            if let Err(e) = send(&mut held, None) {
                lost = Some(e);
                bail!("stopped");
            }
        }
        Ok(())
    });
    if run.stop.load(Ordering::SeqCst) {
        bail!(kept);
    }
    if let Some(e) = lost {
        return Err(e.context(kept));
    }
    match read {
        Ok(r) if r.unknown_format() => {
            // Not marked read: a crag that knows the form will read it.
            send(&mut held, None)?;
            tally.unknown.0 += 1;
            tally.unknown.1.get_or_insert_with(|| source.id.clone());
        }
        Ok(r) => {
            let done = Done::of(reader.agent(), source, given);
            send(&mut held, Some(done))?;
            tally.broken += r.broken;
        }
        Err(e) => {
            send(&mut held, None)?;
            tally.failed.0 += 1;
            tally.failed.1.get_or_insert_with(|| format!("{e:#}"));
        }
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
    let mut url = crate::DAEMON_URL.to_string();
    let mut agents: Vec<String> = Vec::new();
    let (mut dry, mut list, mut undo) = (false, false, None);
    let mut it = argv.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--url" => url = it.next().context("--url needs a value")?.clone(),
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
    let writer = Writer::at(&url);
    if list {
        return listed(&writer);
    }
    if let Some(which) = undo {
        return take_back(&writer, which);
    }
    let places = Places::here(&crate::home_dir());
    if !dry {
        let brought = bring(&url, &places, &agents);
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

pub fn imports(writer: &Writer) -> Result<Vec<Import>> {
    let got = writer.call("import/list", &json!({}))?;
    Ok(serde_json::from_value(got["imports"].clone())?)
}

fn listed(writer: &Writer) -> Result<()> {
    let all = imports(writer)?;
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

/// Take import `which` back, the newest when none is named.
fn take_back(writer: &Writer, which: Option<i64>) -> Result<()> {
    let all = imports(writer)?;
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
    crate::idle_priority();
    let mut progress = Progress::new();
    let mut gone = 0;
    loop {
        let began = Instant::now();
        let got = writer.call("import/undo", &json!({ "import": id }))?;
        gone += got["rows"].as_u64().unwrap_or(0) as usize;
        if got["done"] == true {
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
            "1,214 sessions of Claude Code, 37 of Codex and 1 of Cursor, going back to March 2025"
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
        let recent = |until| recent(claude, &places, 120, until, &|_| Some("shop".into()));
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
                out(serde_json::from_value(json!({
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
        let writer = Writer::at("http://127.0.0.1:9");
        let places = Places::new(Path::new("/none"), crag_core::import::Os::Linux, []);
        let stop = AtomicBool::new(true);
        let run = Run {
            writer: &writer,
            import: 1,
            places: &places,
            read: HashMap::new(),
            stop: &stop,
        };
        let long = Long(Default::default());
        let source = history("codex", 1, None).found.sources.remove(0);
        let stores = Stores::reading(Path::new("/none/copies"));
        let e = one(&run, &long, &stores, &source, &mut Tally::default());
        assert!(e.is_err());
        assert_eq!(long.0.load(Ordering::SeqCst), 0);
    }

    /// The daemon says at once that it is busy, and the agents at work go first.
    /// What was sent is sent again, and the import does not end there.
    #[test]
    fn a_busy_daemon_is_asked_again_and_one_that_refuses_is_not() {
        use std::io::Read;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut writer = Writer::at(&format!("http://{}", server.local_addr().unwrap()));
        writer.busy_wait = Duration::from_millis(1);
        let answers = std::thread::spawn(move || {
            let busy = r#"{"ok":false,"busy":true,"error":"the daemon is busy"}"#;
            let refused = r#"{"ok":false,"error":"import 1 is not open"}"#;
            let mut asked = Vec::new();
            for (status, body) in [
                ("503 Service Unavailable", busy),
                ("503 Service Unavailable", busy),
                ("200 OK", r#"{"ok":true,"import":1}"#),
                ("400 Bad Request", refused),
            ] {
                let (mut client, _) = server.accept().unwrap();
                let mut said = [0; 4096];
                let n = client.read(&mut said).unwrap();
                asked.push(String::from_utf8_lossy(&said[..n]).into_owned());
                let length = body.len();
                let answer = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                     content-length: {length}\r\nconnection: close\r\n\r\n{body}"
                );
                client.write_all(answer.as_bytes()).unwrap();
            }
            asked
        });
        let got = writer.call("import/begin", &json!({})).unwrap();
        assert_eq!(got["import"], 1);
        let refused = writer.call("import/add", &json!({})).unwrap_err();
        assert_eq!(refused.to_string(), "import 1 is not open");
        let asked = answers.join().unwrap();
        assert_eq!(asked.len(), 4);
        assert!(asked[2].starts_with("POST /import/begin "), "{}", asked[2]);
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
        // Nothing listens there: a stopped run has nothing to say to it.
        let writer = Writer::at("http://127.0.0.1:9");
        let stop = AtomicBool::new(true);
        let run = Run {
            writer: &writer,
            import: 1,
            places: &places,
            read: HashMap::new(),
            stop: &stop,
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
            )
            .err()
            .unwrap();
        assert!(e.to_string().contains("`crag import` carries on"), "{e:#}");
        drop(stores);
        assert!(!copies.exists());
        drop(theirs);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
