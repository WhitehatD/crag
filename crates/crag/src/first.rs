//! `crag first-notes`: an agent reads short pieces of its tool's own old sessions
//! once, in the chat the person has open, and writes the first notes.
//!
//! Everything goes through the agent's shell, because that is there in every tool
//! and in the chat that installed crag, before crag's own tools have loaded.
//! crag starts no agent and calls no model. What is read is chosen in
//! [`crag_core::first`]; the daemon keeps where a reading stands. Notes are
//! handed over in a file: quoting differs from shell to shell.

use crate::answer::{self, Here, Said, Terminal};
use crate::harness::Harness;
use crate::import::{self, Writer};
use anyhow::{bail, Context, Result};
use crag_core::asked::{self, Answer, Answers, Question, State, BY_PERSON};
use crag_core::first::ledger::{self, Reading};
use crag_core::first::part::Ask;
use crag_core::first::{measure, Measured, LEAST_SESSIONS, LOOKED_AT, SESSIONS};
use crag_core::import::Places;
use crag_core::observe::Row;
use crag_core::store::{DeviceRoots, Store};
use crag_core::words::{clip, grouped, plural, printable};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const USAGE: &str = "\
crag first-notes: each tool reads its own recent sessions once and writes the
first notes. Only after a yes, and what it takes is said first

USAGE:
    crag first-notes [--agent <name>]
                                Run by an agent, the next part to read, or the
                                question when nobody said yes yet. At a terminal,
                                the notes that were written
    crag first-notes save [--agent <name>] [--file <path>]
                                Save the notes of a part and get the next one
    crag first-notes undo [<number>...]
                                Take them all back, or only the ones named
    crag first-notes --sessions <name> --agent <name>
                                Let a tool read the sessions of another one. They
                                then go to that tool's AI company, so only you can
                                say yes to it, at a terminal
";

// ---------------------------------------------------------------------------
// What a reading takes
// ---------------------------------------------------------------------------

/// How long counting may take, for all tools together. What was not read by then
/// is worked out from what was.
const COUNTING: Duration = Duration::from_secs(10);

/// What the model writes for one note, with looking at the file it is about, in
/// tokens. An estimate: a scripted model cannot show it.
const A_NOTE: (usize, usize) = (600, 2_000);
/// What a conversation holds before the reading begins, in tokens. A new one in
/// the tools' own programs begins with 31 to 83 thousand bytes, so 8,000 to
/// 28,000 (tests/install/first_notes.py). A person's own servers, instructions
/// and what was said before come on top.
const START: (usize, usize) = (8_000, 60_000);
/// Text that is not known when it is counted: the subjects that have a note by
/// the time a part is shown.
const MORE_PER_PART: usize = 1_000;

/// What one tool would read, and what that takes.
#[derive(Debug, Clone)]
pub struct Offer {
    pub agent: Harness,
    pub m: Measured,
    /// How many sessions, when not all of them were read to count.
    sessions: usize,
}

/// The first digits of a number that is only roughly known.
fn round(n: usize, digits: u32) -> usize {
    let size = n.max(1).ilog10() + 1;
    let unit = 10usize.pow(size.saturating_sub(digits));
    n.div_ceil(unit) * unit
}

impl Offer {
    /// `of` is how many times what was measured there is.
    pub fn new(agent: Harness, mut m: Measured, of: f64) -> Offer {
        let scaled = |n: usize| (n as f64 * of) as usize;
        let sessions = scaled(m.choice.sessions.len()).min(SESSIONS);
        m.bytes = scaled(m.bytes).min(crag_core::first::TEXT);
        m.wanted = crag_core::first::wanted(sessions);
        Offer { agent, m, sessions }
    }

    /// The new text a model takes in and writes, in tokens.
    fn tokens(&self) -> (usize, usize) {
        let more = self.m.parts.len() * MORE_PER_PART;
        (
            self.m.bytes / 4 + A_NOTE.0 * self.m.wanted,
            (self.m.bytes + more) / 3 + A_NOTE.1 * self.m.wanted,
        )
    }

    /// What a tool's own counter can come to: at every step the whole
    /// conversation is sent again.
    fn counter(&self) -> (usize, usize) {
        let parts = self.m.parts.len();
        let (low, high) = self.tokens();
        (
            (2 * parts + 2) * (START.0 + low / 2),
            (3 * parts + 4) * (START.1 + high / 2),
        )
    }

    /// `26,000 to 50,000 tokens`.
    pub fn tokens_words(&self) -> String {
        let (low, high) = self.tokens();
        let (low, high) = (grouped(round(low, 2)), grouped(round(high, 2)));
        format!("{low} to {high} tokens")
    }

    fn since(&self) -> String {
        let day = crag_core::clock::day_in_words(self.m.choice.since);
        let today = crag_core::clock::day_in_words(crag_core::store::stamp::now_micros());
        // The year only where it is another one.
        match (day.rsplit_once(' '), today.rsplit_once(' ')) {
            (Some((short, year)), Some((_, this))) if year == this => short.into(),
            _ => day,
        }
    }

    /// `38 sessions since 4 October`.
    pub fn sessions_words(&self) -> String {
        format!(
            "{} since {}",
            plural(self.sessions, "session"),
            self.since()
        )
    }

    /// `your 38 Claude Code sessions since 4 October`.
    pub fn of_words(&self) -> String {
        let display = self.agent.dialect().display;
        format!(
            "the {} recent {display} sessions since {}",
            self.sessions,
            self.since()
        )
    }
}

/// `300,000 to 1,100,000`, over all of these.
pub fn counter_words(offers: &[Offer]) -> String {
    let low = offers.iter().map(|o| o.counter().0).min().unwrap_or(0);
    let high = offers.iter().map(|o| o.counter().1).max().unwrap_or(0);
    format!("{} to {}", grouped(round(low, 1)), grouped(round(high, 2)))
}

/// The ledger, read only. `None` before there is one.
fn ledger_at(db: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    conn.busy_timeout(Duration::from_secs(5)).ok()?;
    Some(conn)
}

/// How many notes there are.
pub fn notes_here(db: &Path) -> usize {
    let count = || -> Option<i64> {
        let sql = "SELECT COUNT(*) FROM insights WHERE status = 'active' AND origin = 'ledger'";
        ledger_at(db)?.query_row(sql, [], |r| r.get(0)).ok()
    };
    count().unwrap_or(0) as usize
}

/// Whether the sessions of `agent` are being read or were. Yes where nothing can
/// say: nobody is told of a reading that may be there.
pub fn is_begun(db: &Path, agent: Harness) -> bool {
    let there = ledger_at(db).and_then(|c| ledger::reading_of(&c, agent.name()).ok());
    !matches!(there, Some(None))
}

/// How a part is written for `reader`, of the sessions of `harness`.
fn ask_of<'a>(crag: &'a str, reader: Harness, harness: Harness, folder: &'a str) -> Ask<'a> {
    Ask {
        crag,
        reader: reader.name(),
        sessions: (reader != harness).then(|| harness.name()),
        folder,
    }
}

/// Where a folder with the notes of a reading goes.
fn temp(name: &str) -> String {
    crag_core::paths::slash(std::env::temp_dir().join(name))
}

/// What each of `agents` would read of its own sessions, those left out that have
/// too little or were read before. Its own files are read where the old sessions
/// are wanted or nobody has said, and what crag has seen itself always.
pub fn offers(places: &Places, agents: &[Harness], answers: &Answers, db: &Path) -> Vec<Offer> {
    let until = Instant::now() + COUNTING;
    let store = Store::open_readonly(db).ok();
    let roots = DeviceRoots::load(crate::hook::roots_file(db).as_deref());
    let project = |folder: &str| -> Option<String> {
        let dir = Path::new(folder);
        let store = store.as_ref().filter(|_| dir.is_absolute())?;
        crate::hook::project_at(dir, store, &roots)
    };
    let mut out = Vec::new();
    for &agent in agents {
        let found = measured(
            places,
            agent,
            agent,
            answers,
            store.as_ref(),
            &project,
            until,
        );
        if let Some((m, of)) = found.filter(|(m, _)| m.is_enough()) {
            out.push(Offer::new(agent, m, of));
        }
    }
    out
}

/// What `reader` would read of the sessions of `agent`. `None` when there is a
/// reading of them.
fn measured(
    places: &Places,
    agent: Harness,
    reader: Harness,
    answers: &Answers,
    store: Option<&Store>,
    project: &dyn Fn(&str) -> Option<String>,
    until: Instant,
) -> Option<(Measured, f64)> {
    let conn = store.map(Store::conn);
    let name = agent.name();
    if conn.is_some_and(|c| ledger::reading_of(c, name).ok().flatten().is_some()) {
        return None;
    }
    let (mut sessions, of) = match answers.history(name) {
        State::No => (Vec::new(), 1.0),
        _ => import::recent(agent, places, LOOKED_AT, until, project),
    };
    let there: HashSet<String> = sessions.iter().map(|s| s[0].session.clone()).collect();
    let seen = conn.and_then(|c| ledger::sessions(c, name).ok());
    let more = seen.into_iter().flatten();
    sessions.extend(more.filter(|s: &Vec<Row>| !there.contains(&s[0].session)));
    let taken = conn.and_then(|c| ledger::taken(c, name).ok());
    let (crag, folder) = (answer::crag(), temp("crag-first-00000000"));
    let ask = ask_of(&crag, reader, agent, &folder);
    let m = measure(
        &sessions,
        &taken.unwrap_or_default(),
        crag_core::store::stamp::now_micros(),
        reader.dialect().part_bytes,
        &ask,
    );
    Some((m, of))
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

/// The one tool `flag` names, if it is given.
pub fn one_agent(argv: &[String], flag: &str) -> Result<Option<Harness>> {
    let Some(name) = crate::flag(argv, flag) else {
        if argv.iter().any(|a| a == flag) {
            bail!("{flag} needs a name");
        }
        return Ok(None);
    };
    match Harness::parse(name.trim()) {
        Some(h) => Ok(Some(h)),
        None => {
            let known: Vec<&str> = Harness::ALL.iter().map(|h| h.name()).collect();
            bail!("unknown agent {name:?}: one of {}", known.join(", "))
        }
    }
}

/// `crag first-notes`.
pub fn command(argv: &[String], db: &Path, url: &str) -> Result<()> {
    let agent = one_agent(argv, "--agent")?;
    let other = one_agent(argv, "--sessions")?;
    let file = crate::flag(argv, "--file").map(PathBuf::from);
    let mut rest = argv.to_vec();
    for flag in ["--agent", "--sessions", "--file"] {
        rest = crate::strip_flag(&rest, flag);
    }
    let done = match rest.split_first() {
        None => read(agent, other, db, url),
        Some((what, [])) if what == "save" => save(agent, other, file.as_deref(), db, url),
        Some((what, which)) if what == "undo" => undo(which, agent, db, url),
        _ => bail!("unknown argument {:?}\n\n{USAGE}", rest.join(" ")),
    };
    done.map_err(|e| {
        match format!("{e:#}").contains("does not answer") {
        true if answer::here() == Here::Agent => e.context(
            "crag could not reach its daemon. If your shell is closed off from this computer's own \
             network, ask the person to let this command out of it, then run it again",
        ),
        _ => e,
    }
    })
}

/// What a reader is told when there is not enough to read.
fn too_little(answers: &Answers, of: Harness) -> String {
    let (display, name) = (of.dialect().display, of.name());
    let more = match answers.history(name) {
        State::Yes => String::new(),
        _ => format!(
            " The sessions from before crag are not in its memory, because the person has not said yes to \
             that. If they want it, run `{} answer history=yes --again`.",
            answer::crag()
        ),
    };
    format!(
        "There is too little to read. First notes take at least {LEAST_SESSIONS} {display} sessions of the \
         last three months that are over.{more} Notes also come by themselves as you work."
    )
}

fn read(agent: Option<Harness>, other: Option<Harness>, db: &Path, url: &str) -> Result<()> {
    let crag_home = crate::crag_home();
    let person = answer::here() == Here::Person;
    if person && other.is_some() {
        return allow(agent, other, db);
    }
    if person && agent.is_none() {
        return at_a_terminal(db);
    }
    let me = answer::caller(agent)?;
    let of = other.unwrap_or(me);
    let answers = asked::load(&crag_home);
    if !answers.may_read(me.name(), of.name()) {
        bail!(
            "what {} kept would go to another AI company than before, so only the person can say yes to it, \
             at a terminal: crag first-notes --sessions {} --agent {}",
            of.dialect().display,
            of.name(),
            me.name()
        );
    }
    let conn = ledger_at(db).context("crag has no memory here yet: run `crag init`")?;
    let there = ledger::reading_of(&conn, of.name())?;
    match &there {
        Some(r) if r.is_finished() => {
            print!("{}", list(&conn)?);
            return Ok(());
        }
        Some(r) if r.reader != me.name() => {
            bail!("{} is reading these sessions already", shown(&r.reader))
        }
        Some(r) if was_stopped(&answers, me, of) => {
            // Put again, so that a yes is one to this.
            let tools = vec![of.name().to_string()];
            asked::change(&crag_home, |a| a.put(Question::FirstNotes, tools))?;
            println!(
                "The person said no after this had begun, so nothing more is read. It stands at part {} of \
                 {}. If they want it to go on, ask them if they are sure, and after a yes run \
                 `{} answer first-notes=yes --agent {}`.",
                r.part,
                r.parts,
                answer::crag(),
                me.name()
            );
            return Ok(());
        }
        Some(_) => {}
        None => {
            // To read another tool's sessions is agreed to by itself.
            let agreed = of != me || answers.first_notes(of.name()) == State::Yes;
            if !agreed {
                if !answer::put_first_notes(Some(of), db)? {
                    println!("{}", too_little(&answers, of));
                }
                return Ok(());
            }
            if answers.history(of.name()) == State::Yes {
                bring_what_is_read(&answers, of, me, db, url)?;
            }
        }
    }
    let agreed: Option<&Answer> = match of == me {
        true => answers.first_notes.as_ref().map(|f| &f.answer),
        false => answers
            .may_read
            .get(me.name())
            .and_then(|m| m.get(of.name())),
    };
    let got = Writer::at(url).call(
        "first/begin",
        &json!({
            "harness": of.name(),
            "reader": me.name(),
            "agreed_at": agreed.map(|a| a.at.clone()),
            "agreed_by": agreed.map(|a| a.by.clone()),
            "crag": answer::crag(),
            "temp": temp(""),
        }),
    )?;
    let Some(text) = got["text"].as_str() else {
        println!("{}", too_little(&answers, of));
        return Ok(());
    };
    own_folder(Path::new(got["folder"].as_str().unwrap_or_default()))?;
    println!("{text}");
    Ok(())
}

/// Whether a reading that has begun was said no to since. A tool that reads
/// another's sessions has a yes of its own.
fn was_stopped(answers: &Answers, me: Harness, of: Harness) -> bool {
    me == of && answers.first_notes(of.name()) == State::No
}

/// Brings in the sessions that are about to be read, and starts the rest beside
/// this.
fn bring_what_is_read(
    answers: &Answers,
    of: Harness,
    me: Harness,
    db: &Path,
    url: &str,
) -> Result<()> {
    let places = Places::here(&crate::home_dir());
    let store = Store::open_readonly(db).ok();
    let until = Instant::now() + COUNTING * 3;
    let m = measured(&places, of, me, answers, store.as_ref(), &|_| None, until);
    drop(store);
    let sessions: HashSet<String> = m
        .map(|(m, _)| m.choice.sessions.into_iter().collect())
        .unwrap_or_default();
    import::bring_sessions(url, &places, of, &sessions)?;
    let yes = answers.history_all().filter(|(_, a)| a.yes);
    let all: Vec<Harness> = yes.filter_map(|(t, _)| Harness::parse(t)).collect();
    if let Err(e) = import::start(&all, url) {
        eprintln!("the other old sessions are not brought in yet ({e:#}): `crag import` does it");
    }
    Ok(())
}

/// Makes the folder for the notes, for this account alone.
fn own_folder(folder: &Path) -> Result<()> {
    let made = || -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt};
            match std::fs::DirBuilder::new().mode(0o700).create(folder) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Anybody can make a folder with this name in a shared one.
                    let there = std::fs::symlink_metadata(folder)?;
                    // SAFETY: reads this process's own user id.
                    let me = unsafe { libc::geteuid() };
                    match there.is_dir() && there.uid() == me {
                        true => Ok(()),
                        false => Err(e),
                    }
                }
                done => done,
            }
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(folder)
    };
    made().with_context(|| format!("making {}", folder.display()))
}

/// How a tool is called where a person reads it.
fn shown(name: &str) -> String {
    Harness::parse(name).map_or(name.to_string(), |h| h.dialect().display.to_string())
}

// ---------------------------------------------------------------------------
// Saving
// ---------------------------------------------------------------------------

/// The text of a file however a shell wrote it: an older PowerShell writes
/// UTF-16, others put a mark in front.
fn decoded(bytes: &[u8]) -> Result<String> {
    let wide = |from: fn([u8; 2]) -> u16| {
        let (pairs, _) = bytes[2..].as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|p| from(*p)).collect();
        String::from_utf16(&units).context("it is no text")
    };
    match bytes {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => Ok(String::from_utf8(rest.to_vec())?),
        _ => Ok(String::from_utf8(bytes.to_vec())?),
    }
}

/// The notes in a file: a list, or a list under `notes`.
fn notes_in(path: &Path) -> Result<Vec<Value>> {
    let read = || -> Result<Vec<Value>> {
        let v: Value = serde_json::from_str(&decoded(&std::fs::read(path)?)?)?;
        match v {
            Value::Array(a) => Ok(a),
            Value::Object(mut o) => match o.remove("notes") {
                Some(Value::Array(a)) => Ok(a),
                _ => bail!("it is not a list of notes"),
            },
            _ => bail!("it is not a list of notes"),
        }
    };
    read().with_context(|| format!("reading the notes in {}", path.display()))
}

/// The file with the notes of a part, and which part that is: the current one,
/// or one before it that was saved already and is still lying there.
fn file_of(r: &Reading, folder: &Path) -> Option<(usize, PathBuf)> {
    let at = |part: usize| (part, folder.join(format!("part-{part}.json")));
    std::iter::once(r.part)
        .chain((1..r.part).rev())
        .map(at)
        .find(|(_, path)| path.is_file())
}

fn save(
    agent: Option<Harness>,
    other: Option<Harness>,
    file: Option<&Path>,
    db: &Path,
    url: &str,
) -> Result<()> {
    let me = answer::caller(agent)?;
    let of = other.unwrap_or(me);
    let crag = answer::crag();
    let begun = ledger_at(db).and_then(|c| ledger::reading_of(&c, of.name()).ok().flatten());
    let Some(r) = begun.filter(|r| r.reader == me.name()) else {
        bail!(
            "no reading has begun: run `{crag} first-notes --agent {}`",
            me.name()
        );
    };
    if !r.is_finished() && was_stopped(&asked::load(&crate::crag_home()), me, of) {
        bail!("the person said no to this after it had begun, so nothing of this part is saved");
    }
    let folder = temp(&r.folder_name());
    let found = match file {
        Some(path) => Some((r.part, path.to_path_buf())),
        None => file_of(&r, Path::new(&folder)),
    };
    let Some((part, path)) = found else {
        if r.is_finished() {
            println!("Every part is saved. `{crag} first-notes` lists the notes.");
            return Ok(());
        }
        bail!(
            "{folder}/part-{}.json is not there: write the notes of this part into it, or an empty list, \
             or name another file with --file",
            r.part
        );
    };
    let got = Writer::at(url).call(
        "first/save",
        &json!({
            "harness": of.name(),
            "part": part,
            "notes": notes_in(&path)?,
            "crag": crag,
            "temp": temp(""),
        }),
    )?;
    // Only now: until here the same command could be run again.
    if file.is_none() {
        let _ = std::fs::remove_file(&path);
    }
    let is_over = got["finished"] == true && got["refused"].as_array().is_none_or(Vec::is_empty);
    if is_over {
        let _ = std::fs::remove_dir(&folder);
    }
    println!("{}", saved_words(&got, part, &crag, &folder));
    Ok(())
}

/// What `save` answers: what was kept, what was not and why, and what is next.
fn saved_words(got: &Value, part: usize, crag: &str, folder: &str) -> String {
    let mut out = String::new();
    let list = |field: &str| got[field].as_array().cloned().unwrap_or_default();
    let text = |v: &Value| printable(v.as_str().unwrap_or_default());
    if got["again"] == true {
        out += &format!(
            "Part {part} was saved before, here or in another window. Nothing of this file was saved.\n"
        );
    } else {
        let saved = list("saved");
        out += &format!(
            "Part {part} is saved with {}.\n",
            plural(saved.len(), "note")
        );
        for note in &saved {
            out += &format!("  #{} {}\n", note["id"], text(&note["headline"]));
        }
    }
    let refused = list("refused");
    let finished = got["finished"] == true;
    if !refused.is_empty() {
        out += "\nNot saved\n";
        for r in &refused {
            let subject = text(&r["subject"]);
            out += &format!("  note {}, {subject}: {}\n", r["nth"], text(&r["why"]));
        }
        let into = match finished {
            true => {
                format!("{folder}/part-{part}.json again, only these, and run the same command.")
            }
            false => "the file of the next part.".into(),
        };
        out += &format!("What can be put right goes into {into}\n");
    }
    let without: Vec<String> = list("without").iter().map(text).collect();
    if !without.is_empty() {
        out += &format!(
            "\nKept without files that git does not know here: {}\n",
            without.join(", ")
        );
    }
    if let Some(next) = got["text"].as_str() {
        return out + "\n" + next;
    }
    let all = got["notes"].as_u64().unwrap_or(0) as usize;
    out += &match all {
        0 => "\nThat was the last part, and there was nothing worth a note. Tell the person so.\n".into(),
        _ => format!(
            "\nThat was the last part. There are {} now. List their headlines to the person and ask them to \
             look them through. Say that they were written from old sessions, that `{crag} first-notes undo` \
             takes all of them back, and that a number behind it takes back one.\n",
            plural(all, "first note")
        ),
    };
    out
}

// ---------------------------------------------------------------------------
// For a person
// ---------------------------------------------------------------------------

/// The first notes, for whoever looks them through.
fn list(conn: &Connection) -> Result<String> {
    let notes = ledger::notes(conn)?;
    let crag = answer::crag();
    if notes.is_empty() {
        return Ok("The old sessions were read, and there are no first notes.\n".into());
    }
    let mut out = format!(
        "{}, written afterwards from old sessions.\n",
        plural(notes.len(), "first note")
    );
    for n in &notes {
        let at = crag_core::store::stamp::parse_iso_micros(&n.happened_at).unwrap_or(0);
        let project = n.project.as_deref().map(printable).unwrap_or_default();
        let replaced = if n.replaced { "  (replaced since)" } else { "" };
        out += &format!(
            "  #{:<5} {:<16} {:<18} {}{replaced}\n",
            n.id,
            clip(&project, 16),
            crag_core::clock::day_in_words(at),
            printable(&n.headline),
        );
    }
    out += &format!(
        "`{crag} first-notes undo` takes all of them back, `{crag} first-notes undo {}` only that one.\n",
        notes[0].id
    );
    Ok(out)
}

/// `crag first-notes` where a person types: what was written, what is under way,
/// or the question.
fn at_a_terminal(db: &Path) -> Result<()> {
    let answers = asked::load(&crate::crag_home());
    let conn = ledger_at(db).context("crag has no memory here yet: run `crag init`")?;
    let readings = ledger::readings(&conn)?;
    if !readings.is_empty() {
        print!("{}", list(&conn)?);
    }
    let crag = answer::crag();
    for r in readings.iter().filter(|r| !r.is_finished()) {
        println!(
            "{} is at part {} of {}. Say there: Run {crag} first-notes and do what it says.",
            shown(&r.reader),
            r.part,
            r.parts
        );
    }
    let agreed = answers.first_notes.as_ref().filter(|f| f.answer.yes);
    let waiting: Vec<String> = agreed
        .iter()
        .flat_map(|f| &f.tools)
        .filter(|t| !readings.iter().any(|r| r.harness == **t))
        .map(|t| shown(t))
        .collect();
    if !waiting.is_empty() {
        println!(
            "Agreed and not begun in {}. Say there: Run {crag} first-notes and do what it says.",
            waiting.join(", ")
        );
    }
    drop(conn);
    if readings.is_empty() && waiting.is_empty() && !answer::put_first_notes(None, db)? {
        println!(
            "There is too little to read. First notes take at least {LEAST_SESSIONS} sessions of one tool \
             from the last three months that are over."
        );
    }
    Ok(())
}

/// Asks the person at the terminal whether one tool may read what another kept.
fn allow(agent: Option<Harness>, other: Option<Harness>, db: &Path) -> Result<()> {
    let (Some(me), Some(of)) = (agent, other) else {
        bail!("say which tool is to read them with --agent\n\n{USAGE}");
    };
    if me == of {
        bail!(
            "{} reads its own sessions without this",
            me.dialect().display
        );
    }
    let crag_home = crate::crag_home();
    let answers = asked::load(&crag_home);
    let places = Places::here(&crate::home_dir());
    let store = Store::open_readonly(db).ok();
    let until = Instant::now() + COUNTING;
    let found = measured(&places, of, me, &answers, store.as_ref(), &|_| None, until);
    let Some((m, scale)) = found.filter(|(m, _)| m.is_enough()) else {
        println!(
            "{} has nothing to read, or it was read already.",
            of.dialect().display
        );
        return Ok(());
    };
    let (reads, kept) = (me.dialect().display, of.dialect().display);
    let offer = Offer::new(of, m, scale);
    println!(
        "\n{reads} would read {}.\n\
         \x20 That is {} of new text, and {} on its own counter.\n\
         \x20 It goes to the model you have set in {reads} now. That can be another AI company than the\n\
         \x20 one {kept} sent it to.",
        offer.of_words(),
        offer.tokens_words(),
        counter_words(std::slice::from_ref(&offer))
    );
    let said = answer::ask(
        &mut Terminal::open(),
        &mut std::io::stdout(),
        &format!("Let {reads} read them?"),
    )?;
    if said != Said::Yes {
        println!("  Nothing is read.");
        return Ok(());
    }
    asked::change(&crag_home, |a| {
        let of_me = a.may_read.entry(me.name().into()).or_default();
        of_me.insert(of.name().into(), Answer::now(true, BY_PERSON));
    })?;
    println!(
        "\nAgreed. Open {reads} in one of your projects and say\n\n    \
         Run {} first-notes --sessions {} and do what it says.\n",
        answer::crag(),
        of.name()
    );
    Ok(())
}

/// Takes them back: all, or the ones named. After all of them, the answer is a no
/// until the person asks again.
fn undo(which: &[String], agent: Option<Harness>, db: &Path, url: &str) -> Result<()> {
    let numbers = which
        .iter()
        .map(|n| n.trim_start_matches('#').parse::<i64>())
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("{:?} is not a note's number", which.join(" ")))?;
    let begun = ledger_at(db).and_then(|c| ledger::readings(&c).ok());
    if begun.is_none_or(|r| r.is_empty()) {
        println!("There are no first notes to take back.");
        return Ok(());
    }
    let got = Writer::at(url).call("first/undo", &json!({ "notes": numbers }))?;
    let gone = got["gone"].as_u64().unwrap_or(0) as usize;
    if numbers.is_empty() {
        let by = match answer::here() {
            Here::Person => BY_PERSON.to_string(),
            _ => match answer::caller(agent) {
                Ok(h) => format!("{} for the person", h.dialect().display),
                Err(_) => "crag first-notes undo".into(),
            },
        };
        asked::change(&crate::crag_home(), |a| {
            a.answer_first_notes(&[], &Answer::now(false, &by));
            a.may_read.clear();
        })?;
    }
    println!(
        "{} taken back. Every other note is untouched.",
        match gone {
            1 => "1 first note is".to_string(),
            n => format!("{n} first notes are"),
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests;
