//! `crag import`, and what `crag init` asks: the sessions each agent kept
//! before crag was attached, brought into the memory at the times they
//! happened.
//!
//! This process reads ([`crag_core::import`]) and the daemon writes, as with
//! everything: entries go to it in small batches, and between two batches
//! this waits at least as long as the last one took, so a hook or a recall
//! always finds the daemon free. It runs at the lowest priority the system
//! has. Stopped anywhere, it carries on from there the next time, and takes
//! the copies it made of agents' databases with it ([`stopping`]).

use crate::harness::Harness;
use anyhow::{bail, Context, Result};
use crag_core::import::ledger::{Added, Done, Import};
use crag_core::import::{Entry, Found, Places, Reader, Source, Stores, READERS};
use crag_core::words::plural;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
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
struct History {
    agent: Harness,
    found: Found,
}

impl History {
    fn display(&self) -> &'static str {
        self.agent.dialect().display
    }

    /// There is something to bring in, or there may be: a database in use
    /// can hold all of it in its log.
    fn any(&self) -> bool {
        !self.found.sources.is_empty() || !self.found.in_use.is_empty()
    }
}

/// What the agents in `agents` kept, those with none left out.
fn survey(places: &Places, agents: &[Harness]) -> Vec<History> {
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

/// `Claude Code 352 sessions, Codex 96, Cursor 66, going back to March 2025`.
/// `None` when no agent kept any that can be read.
fn told(all: &[History]) -> Option<String> {
    let mut parts = Vec::new();
    for h in all.iter().filter(|h| h.any()) {
        let n = h.found.sessions();
        parts.push(if n == 0 && !h.found.in_use.is_empty() {
            format!("{} (in use, counted when brought in)", h.display())
        } else if parts.is_empty() {
            format!("{} {}", h.display(), plural(n, "session"))
        } else {
            format!("{} {}", h.display(), grouped(n))
        });
    }
    if parts.is_empty() {
        return None;
    }
    let since = all.iter().filter_map(|h| h.found.since()).min();
    let since = since.map(|s| format!(", going back to {}", month(s)));
    Some(parts.join(", ") + &since.unwrap_or_default())
}

/// What stands beside the counts: what else is there, and what is not
/// brought in and why.
fn beside(all: &[History]) -> Vec<String> {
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

/// `12,345`.
fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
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
            rt.block_on(async {
                if asked_to_end().await.is_err() {
                    std::future::pending::<()>().await;
                }
            });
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

#[cfg(windows)]
async fn asked_to_end() -> std::io::Result<()> {
    use tokio::signal::windows as on;
    let (mut c, mut b) = (on::ctrl_c()?, on::ctrl_break()?);
    let (mut closed, mut down) = (on::ctrl_close()?, on::ctrl_shutdown()?);
    tokio::select! {
        _ = c.recv() => {}
        _ = b.recv() => {}
        _ = closed.recv() => {}
        _ = down.recv() => {}
    }
    Ok(())
}

#[cfg(unix)]
async fn asked_to_end() -> std::io::Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut c = signal(SignalKind::interrupt())?;
    let mut end = signal(SignalKind::terminate())?;
    let mut closed = signal(SignalKind::hangup())?;
    tokio::select! {
        _ = c.recv() => {}
        _ = end.recv() => {}
        _ = closed.recv() => {}
    }
    Ok(())
}

/// End here when that was asked for, now that nothing is open.
fn end_if_stopping(e: Option<&anyhow::Error>) {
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
struct Writer {
    url: String,
    agent: ureq::Agent,
    /// How long a busy daemon is left alone before it is asked again.
    busy_wait: Duration,
}

/// How often a busy daemon is asked again before the import stops.
const BUSY_TRIES: usize = 60;

impl Writer {
    fn at(url: &str) -> Self {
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
    fn call(&self, path: &str, body: &Value) -> Result<Value> {
        let url = format!("{}/import/{path}", self.url);
        let (mut waited, mut busy) = (0, 0);
        loop {
            let sent = crate::auth::signed(self.agent.post(&url), &self.url).send_json(body);
            let why = match sent {
                Ok(r) => return Ok(r.into_json()?),
                Err(ureq::Error::Status(404, _)) => bail!(
                    "the daemon running at {} is of an older crag: restart it, then run `crag import`",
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
}

impl Progress {
    fn new() -> Self {
        Progress {
            terminal: std::io::stdout().is_terminal(),
            last: Instant::now(),
        }
    }

    fn show(&mut self, line: &str) {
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
fn bring(url: &str, places: &Places, agents: &[Harness]) -> Result<()> {
    crate::idle_priority();
    let writer = Writer::at(url);
    let begun = writer.call("begin", &json!({}))?;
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
        remember(&[*h], true)?;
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
    writer.call("finish", &json!({ "import": import }))?;
    if total.added == 0 {
        println!("Nothing new: everything there was already in the memory.");
        return Ok(());
    }
    println!(
        "Brought in {} in {}. They are found by their words now. Finding them by\nmeaning comes over the next hours: the daemon works through them slowly, to keep\nthis machine cool. `crag import --undo` takes them back.",
        crag_core::words::many(total.added, "entry"),
        seconds(started.elapsed())
    );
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
        let got = writer.call("add", &body)?;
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

fn imports(writer: &Writer) -> Result<Vec<Import>> {
    let got = writer.call("list", &json!({}))?;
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
        let got = writer.call("undo", &json!({ "import": id }))?;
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

// ---------------------------------------------------------------------------
// What init asks
// ---------------------------------------------------------------------------

/// Where the answers to init's question are kept, one per agent, so it is
/// asked once about each and still asked about one that comes later.
fn answer_file() -> PathBuf {
    crate::crag_home().join("import.toml")
}

/// By agent, whether its history was wanted.
type Answers = BTreeMap<String, bool>;

fn answers(path: &Path) -> Answers {
    let kept = || -> Option<Answers> {
        let v: toml::Value = std::fs::read_to_string(path).ok()?.parse().ok()?;
        let of = v.get("import")?.as_table()?.iter();
        Some(
            of.filter_map(|(k, v)| Some((k.clone(), v.as_bool()?)))
                .collect(),
        )
    };
    kept().unwrap_or_default()
}

fn write_answers(path: &Path, all: &Answers) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lines: String = all.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
    std::fs::write(path, format!("[import]\n{lines}"))?;
    Ok(())
}

fn remember(agents: &[Harness], yes: bool) -> Result<()> {
    let path = answer_file();
    let mut all = answers(&path);
    all.extend(agents.iter().map(|h| (h.name().to_string(), yes)));
    write_answers(&path, &all)
}

/// `agents` are detached: what they do from here on crag does not see, so
/// when they come back they are asked about like new ones.
pub fn forget(agents: &[Harness]) -> Result<()> {
    let path = answer_file();
    let mut all = answers(&path);
    let before = all.len();
    all.retain(|k, _| !agents.iter().any(|h| h.name() == k));
    if all.len() == before {
        return Ok(());
    }
    write_answers(&path, &all)
}

/// Those of `agents` a run of init is about: all of them when a flag says
/// what to do, else the ones nobody has answered for.
fn asked_about(agents: &[Harness], flag: Option<bool>, before: &Answers) -> Vec<Harness> {
    let open = |h: &&Harness| flag.is_some() || !before.contains_key(h.name());
    agents.iter().filter(open).copied().collect()
}

/// What the end of `crag init` does about history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Say what is there and bring it in.
    Bring,
    /// Say what is there and ask the person.
    Ask,
    /// Say what is there and how to bring it in: nobody is at the terminal.
    Tell,
    /// Bring in nothing, now or at the next init.
    Leave,
}

/// What to do about the agents nobody has answered for, from what the flags
/// said and whether a person is at the terminal. Nothing is ever brought in
/// without a yes, and a flag is one.
fn step(flag: Option<bool>, person: bool) -> Step {
    match (flag, person) {
        (Some(true), _) => Step::Bring,
        (Some(false), _) => Step::Leave,
        (None, true) => Step::Ask,
        (None, false) => Step::Tell,
    }
}

/// The end of `crag init`: say what the agents kept, and with a yes bring it
/// in through the daemon at `url`, when one answers there.
pub fn at_init(agents: &[Harness], flag: Option<bool>, url: Option<&str>) -> Result<()> {
    clear_copies();
    let person = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let step = step(flag, person);
    let home = crate::home_dir();
    let here = |of: &[Harness]| -> Vec<Harness> {
        let there = of.iter().filter(|h| h.is_present(&home));
        there.copied().collect()
    };
    if step == Step::Leave {
        // For the agents there are. One that comes later is asked about.
        remember(&here(agents), false)?;
        println!("history     not brought in; `crag import` does it any time");
        return Ok(());
    }
    let before = answers(&answer_file());
    // A yes that was stopped before its end is worth a line.
    let open = |url| {
        imports(&Writer::at(url)).is_ok_and(|all| all.iter().any(|i| i.finished_at.is_none()))
    };
    if flag.is_none() && before.values().any(|yes| *yes) && url.is_some_and(open) {
        println!("history     an import stopped before its end: `crag import` carries on");
    }
    let agents = asked_about(agents, flag, &before);
    if agents.is_empty() {
        return Ok(());
    }
    let places = Places::here(&home);
    let all = survey(&places, &agents);
    end_if_stopping(None);
    // An agent that is here and kept nothing has no history from before crag:
    // from now on crag sees its sessions itself.
    let none: Vec<Harness> = here(&agents)
        .into_iter()
        .filter(|h| !all.iter().any(|a| a.agent == *h))
        .collect();
    remember(&none, false)?;
    let Some(found) = told(&all) else {
        for line in beside(&all) {
            println!("history     {line}");
        }
        return Ok(());
    };
    println!(
        "
Before crag, your agents kept: {found}."
    );
    for line in beside(&all) {
        println!("  {line}");
    }
    if step == Step::Tell {
        println!("`crag import` brings it into crag's memory.");
        return Ok(());
    }
    if step != Step::Bring && !ask()? {
        let about = all.iter().filter(|h| h.any()).map(|h| h.agent);
        remember(&about.collect::<Vec<_>>(), false)?;
        println!("Left where it is; `crag import` brings it in any time.");
        return Ok(());
    }
    let Some(url) = url else {
        println!("The daemon is not running yet: `crag import` brings it in once it is.");
        return Ok(());
    };
    println!(
        "Bringing it in. You can work meanwhile, and stop this any time: `crag import` carries on."
    );
    let brought = bring(url, &places, &agents);
    end_if_stopping(brought.as_ref().err());
    brought
}

/// The one question. Enter is yes; no answer at all is no.
fn ask() -> Result<bool> {
    print!("Bring it into crag's memory? It stays on this machine. [Y/n] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 {
        println!();
        return Ok(false);
    }
    Ok(is_yes(&line))
}

fn is_yes(line: &str) -> bool {
    matches!(line.trim().to_ascii_lowercase().as_str(), "" | "y" | "yes")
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
            "Claude Code 1214 sessions, Codex 37, Cursor 1, going back to March 2025"
        );
        assert_eq!(told(&[]), None);
    }

    #[test]
    fn a_database_in_use_is_still_asked_about() {
        let mut h = history("opencode", 0, None);
        h.found.in_use.push("OpenCode's opencode.db".into());
        assert_eq!(
            told(std::slice::from_ref(&h)).unwrap(),
            "OpenCode (in use, counted when brought in)"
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

    #[test]
    fn nothing_is_brought_in_without_a_yes() {
        for person in [true, false] {
            assert_eq!(step(Some(true), person), Step::Bring);
            assert_eq!(step(Some(false), person), Step::Leave);
        }
        assert_eq!(step(None, true), Step::Ask);
        assert_eq!(step(None, false), Step::Tell);
    }

    #[test]
    fn the_question_comes_once_about_each_agent_whatever_was_said_of_the_others() {
        let dir = std::env::temp_dir().join(format!("crag-import-agents-{}", std::process::id()));
        let f = dir.join("import.toml");
        let [claude, codex, cursor] =
            ["claude-code", "codex", "cursor"].map(|n| Harness::parse(n).unwrap());
        let all = [claude, codex, cursor];
        assert_eq!(asked_about(&all, None, &answers(&f)), all);
        // `crag import --agent codex`, then a no about Cursor.
        write_answers(&f, &BTreeMap::from([("codex".into(), true)])).unwrap();
        assert_eq!(asked_about(&all, None, &answers(&f)), [claude, cursor]);
        let mut now = answers(&f);
        now.insert("cursor".into(), false);
        write_answers(&f, &now).unwrap();
        assert_eq!(asked_about(&all, None, &answers(&f)), [claude]);
        assert_eq!(answers(&f), now, "read back as written");
        for flag in [true, false] {
            assert_eq!(asked_about(&all, Some(flag), &answers(&f)), all);
        }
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
        let got = writer.call("begin", &json!({})).unwrap();
        assert_eq!(got["import"], 1);
        let refused = writer.call("add", &json!({})).unwrap_err();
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

    #[test]
    fn enter_is_yes_and_anything_else_but_yes_is_no() {
        for yes in ["\n", "y\n", "YES\r\n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["n\n", "no\n", "later\n"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }

    #[test]
    fn an_answer_is_kept_and_a_broken_file_is_no_answer() {
        let dir = std::env::temp_dir().join(format!("crag-import-answer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("import.toml");
        assert_eq!(answers(&f), Answers::new());
        std::fs::write(&f, "[import]\ncodex = false\n").unwrap();
        assert_eq!(answers(&f), Answers::from([("codex".into(), false)]));
        std::fs::write(&f, "import = [").unwrap();
        assert_eq!(answers(&f), Answers::new());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
