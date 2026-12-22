//! `crag import`, and what `crag init` asks: the sessions each agent kept
//! before crag was attached, brought into the memory at the times they
//! happened.
//!
//! This process reads ([`crag_core::import`]) and the daemon writes, as with
//! everything: entries go to it in small batches, and between two batches
//! this waits at least as long as the last one took, so a hook or a recall
//! always finds the daemon free. It runs at the lowest priority the system
//! has. Stopped anywhere, it carries on from there the next time.

use crate::harness::Harness;
use anyhow::{bail, Context, Result};
use crag_core::import::ledger::{Added, Done, Import};
use crag_core::import::{Entry, Found, Places, Reader, Source, Stores, READERS};
use crag_core::words::plural;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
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
    display: &'static str,
    found: Found,
}

/// What the agents in `agents` kept, those with none left out.
fn survey(places: &Places, agents: &[Harness]) -> Vec<History> {
    let stores = Stores::look();
    READERS
        .iter()
        .filter_map(|r| {
            let h = agents.iter().find(|h| h.name() == r.agent())?;
            Some(History {
                display: h.dialect().display,
                found: r.find(places, &stores),
            })
        })
        .filter(|h| !h.found.is_empty())
        .collect()
}

/// `Claude Code 352 sessions, Codex 96, Cursor 66, going back to March 2025`.
/// `None` when no agent kept any that can be read.
fn told(all: &[History]) -> Option<String> {
    let mut parts = Vec::new();
    for h in all.iter().filter(|h| !h.found.sources.is_empty()) {
        let n = h.found.sessions();
        parts.push(if parts.is_empty() {
            format!("{} {}", h.display, plural(n, "session"))
        } else {
            format!("{} {}", h.display, grouped(n))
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
            out.push(format!("{}: also {a}", h.display));
        }
        for u in &h.found.unread {
            out.push(format!(
                "{}: {} cannot be brought in: {}",
                h.display, u.what, u.why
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
// The daemon's side of it
// ---------------------------------------------------------------------------

/// The daemon this import writes through.
struct Writer {
    url: String,
    agent: ureq::Agent,
}

impl Writer {
    fn at(url: &str) -> Self {
        Writer {
            url: url.trim_end_matches('/').to_string(),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout(Duration::from_secs(120))
                .build(),
        }
    }

    /// One call. A daemon that is restarting (an update, a new login) is
    /// waited for: every call can be sent again without recording anything
    /// twice.
    fn call(&self, path: &str, body: &Value) -> Result<Value> {
        let url = format!("{}/import/{path}", self.url);
        let mut waited = 0;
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
                    bail!("{}", said["error"].as_str().unwrap_or("the daemon refused"));
                }
                Err(e) => e.to_string(),
            };
            if waited >= 6 {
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

/// Copies of the agents' databases, made to read them: a folder per run, and
/// what a run that was killed left behind removed.
fn copies() -> PathBuf {
    let base = crate::crag_home().join("import");
    for old in std::fs::read_dir(&base).into_iter().flatten().flatten() {
        let _ = std::fs::remove_dir_all(old.path());
    }
    base.join(std::process::id().to_string())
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
    let stores = Stores::copying_to(&folder)?;
    let started = Instant::now();
    let mut total = Added::default();
    let mut progress = Progress::new();
    for reader in READERS {
        let Some(h) = agents.iter().find(|h| h.name() == reader.agent()) else {
            continue;
        };
        let display = h.dialect().display;
        let begun = Instant::now();
        let found = reader.find(places, &stores);
        for u in &found.unread {
            progress.done(&format!("{display}: {} not brought in: {}", u.what, u.why));
        }
        if found.sources.is_empty() {
            continue;
        }
        let mut tally = Tally {
            sources: found.sources.len(),
            ..Default::default()
        };
        for (i, source) in found.sources.iter().enumerate() {
            let key = (reader.agent().to_string(), source.id.clone());
            if read.get(&key) == Some(&source.stamp) {
                tally.unchanged += 1;
                continue;
            }
            progress.show(&format!(
                "{display}: {} of {}, {} entries",
                grouped(i),
                grouped(tally.sources),
                grouped(tally.added.added)
            ));
            one(&writer, import, reader, places, &stores, source, &mut tally)?;
        }
        tally.took = begun.elapsed();
        progress.done(&summed(display, &found, &tally));
        for line in trouble(&tally) {
            println!("    {line}");
        }
        total += tally.added;
    }
    drop(stores);
    let _ = std::fs::remove_dir(crate::crag_home().join("import"));
    writer.call("finish", &json!({ "import": import }))?;
    if total.added == 0 {
        println!("Nothing new: everything there was already in the memory.");
        return Ok(());
    }
    println!(
        "Brought in {} entries in {}. They are found by their words now, and by meaning as\nthe daemon gets to them. `crag import --undo` takes them back.",
        grouped(total.added),
        seconds(started.elapsed())
    );
    Ok(())
}

/// Read one source and send what it holds.
fn one(
    writer: &Writer,
    import: i64,
    reader: &dyn Reader,
    places: &Places,
    stores: &Stores,
    source: &Source,
    tally: &mut Tally,
) -> Result<()> {
    let mut held: Vec<Entry> = Vec::new();
    let mut chars = 0;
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
    let read = reader.read(places, stores, source, &mut |e| {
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
    if let Some(e) = lost {
        return Err(e.context(
            "the import stopped; what it brought in is kept, and `crag import` carries on",
        ));
    }
    match read {
        Ok(r) if r.unknown_format() => {
            // Not marked read: a crag that knows the form will read it.
            send(&mut held, None)?;
            tally.unknown.0 += 1;
            tally.unknown.1.get_or_insert_with(|| source.id.clone());
        }
        Ok(r) => {
            let done = Done {
                agent: reader.agent().into(),
                source: source.id.clone(),
                stamp: source.stamp.clone(),
                session: source.session.clone(),
            };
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
fn summed(display: &str, found: &Found, t: &Tally) -> String {
    let mut line = format!(
        "{display}: {}, {} entries in {}",
        plural(found.sessions(), "session"),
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
    let writer = Writer::at(&url);
    if list {
        return listed(&writer);
    }
    if let Some(which) = undo {
        return take_back(&writer, which);
    }
    let places = Places::here(&crate::home_dir());
    if !dry {
        remember(true)?;
        return bring(&url, &places, &agents);
    }
    let all = survey(&places, &agents);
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

/// Where the answer to init's question is kept, so it is asked once.
fn answer_file() -> PathBuf {
    crate::crag_home().join("import.toml")
}

fn remember(yes: bool) -> Result<()> {
    let path = answer_file();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("import = {yes}\n"))?;
    Ok(())
}

fn answered(path: &Path) -> Option<bool> {
    let v: toml::Value = std::fs::read_to_string(path).ok()?.parse().ok()?;
    v.get("import")?.as_bool()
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
    /// The person said yes or no before: not asked again.
    Answered(bool),
}

/// What to do, from what the flags said, what was answered before, and
/// whether a person is at the terminal. Nothing is ever brought in without
/// a yes, and a flag is one.
fn step(flag: Option<bool>, before: Option<bool>, person: bool) -> Step {
    match (flag, before, person) {
        (Some(true), ..) => Step::Bring,
        (Some(false), ..) => Step::Leave,
        (None, Some(yes), _) => Step::Answered(yes),
        (None, None, true) => Step::Ask,
        (None, None, false) => Step::Tell,
    }
}

/// The end of `crag init`: say what the agents kept, and with a yes bring it
/// in through the daemon at `url`, when one answers there.
pub fn at_init(agents: &[Harness], flag: Option<bool>, url: Option<&str>) -> Result<()> {
    let person = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let step = step(flag, answered(&answer_file()), person);
    match step {
        Step::Leave => {
            remember(false)?;
            println!("history     not brought in; `crag import` does it any time");
            return Ok(());
        }
        Step::Answered(yes) => {
            // A yes that was stopped before its end is worth a line.
            let open = |url| {
                imports(&Writer::at(url))
                    .is_ok_and(|all| all.iter().any(|i| i.finished_at.is_none()))
            };
            if yes && url.is_some_and(open) {
                println!("history     an import stopped before its end: `crag import` carries on");
            }
            return Ok(());
        }
        Step::Bring | Step::Ask | Step::Tell => {}
    }
    let places = Places::here(&crate::home_dir());
    let all = survey(&places, agents);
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
    let yes = step == Step::Bring || ask()?;
    remember(yes)?;
    if !yes {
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
    bring(url, &places, agents)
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

    fn history(display: &'static str, n: usize, from: Option<u64>) -> History {
        History {
            display,
            found: Found {
                sources: (0..n)
                    .map(|i| Source {
                        id: format!("{display}-{i}"),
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
            history("Claude Code", 1214, Some(march + 9_000_000_000_000)),
            history("Codex", 37, Some(march)),
            history("Cursor", 1, None),
        ];
        assert_eq!(
            told(&all).unwrap(),
            "Claude Code 1214 sessions, Codex 37, Cursor 1, going back to March 2025"
        );
        assert_eq!(told(&[]), None);
    }

    #[test]
    fn history_that_cannot_be_read_is_said_with_the_reason() {
        let mut h = history("Devin (Windsurf)", 0, None);
        h.found.unread.push(Unread {
            what: "3 old Cascade chats".into(),
            why: "encrypted".into(),
        });
        assert_eq!(told(std::slice::from_ref(&h)), None);
        assert_eq!(
            beside(&[h]),
            ["Devin (Windsurf): 3 old Cascade chats cannot be brought in: encrypted"]
        );
    }

    #[test]
    fn nothing_is_brought_in_without_a_yes_and_the_question_comes_once() {
        for person in [true, false] {
            for before in [None, Some(true), Some(false)] {
                assert_eq!(step(Some(true), before, person), Step::Bring);
                assert_eq!(step(Some(false), before, person), Step::Leave);
            }
            for said in [true, false] {
                assert_eq!(step(None, Some(said), person), Step::Answered(said));
            }
        }
        assert_eq!(step(None, None, true), Step::Ask);
        assert_eq!(step(None, None, false), Step::Tell);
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
        assert_eq!(answered(&f), None);
        std::fs::write(&f, "import = false\n").unwrap();
        assert_eq!(answered(&f), Some(false));
        std::fs::write(&f, "import = [").unwrap();
        assert_eq!(answered(&f), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
