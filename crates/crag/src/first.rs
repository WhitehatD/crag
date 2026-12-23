//! `crag first-notes`: an agent reads short pieces of its tool's own old sessions
//! once, in the chat the person has open, and writes the first notes.
//!
//! Everything goes through the agent's shell, because that is there in every tool
//! and in the chat that installed crag, before crag's own tools have loaded.
//! crag starts no agent and calls no model. What is read is chosen in
//! [`crag_core::first`]; the ledger keeps where a reading stands. Notes are
//! handed over in a file: quoting differs from shell to shell.

use crate::answer::{self, Here, Said, Terminal};
use crate::calls::first as call;
use crate::harness::Harness;
use crate::hook::Signer;
use crate::import::{self, Writer};
use anyhow::{bail, Context, Result};
use crag_core::asked::{self, Answer, Answers, Question, State, BY_UNKNOWN};
use crag_core::first::ledger::{self, Reading};
use crag_core::first::outside::Files;
use crag_core::first::part::Ask;
use crag_core::first::{may_read, measure, Measured, Rules, LEAST_SESSIONS, LOOKED_AT, SESSIONS};
use crag_core::import::Places;
use crag_core::keep;
use crag_core::observe::rows::Row;
use crag_core::store::DeviceRoots;
use crag_core::words::{clip, grouped, plural, printable};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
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
    crag first-notes show [<number>...]
                                The notes whole, or only the ones named
    crag first-notes undo [<number>...]
                                Take them all back, or only the ones named
    crag first-notes ask [--agent <name>]
                                Ask about them again after a no
    crag first-notes --agent <name>, at a terminal
                                Say yes for one tool. A tool whose shell does not
                                say its name reads nothing until you typed this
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

    /// The most of it, as it is remembered with an answer.
    pub fn most(&self) -> u64 {
        self.tokens().1 as u64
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

/// Whether what was told is no longer what it takes: it has come to more than half
/// as much again.
pub fn has_grown(told: u64, now: u64) -> bool {
    now * 2 > told * 3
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
    let conn = ledger_at(db);
    let roots = DeviceRoots::load(crate::standing::roots_file(db).as_deref());
    let project = |folder: &str| -> Option<String> {
        let dir = Path::new(folder);
        let conn = conn.as_ref().filter(|_| dir.is_absolute())?;
        crate::standing::project_at(dir, conn, &roots)
    };
    let mut out = Vec::new();
    for &agent in agents {
        let found = measured(
            places,
            agent,
            agent,
            answers,
            conn.as_ref(),
            &project,
            until,
        );
        if let Some(found) = found.filter(|f| f.m.is_enough()) {
            out.push(Offer::new(agent, found.m, found.of));
        }
    }
    out
}

/// What there is to read of one tool.
struct Found {
    m: Measured,
    /// How many times that much there is.
    of: f64,
    /// What the sessions' own files show of them.
    files: Files,
}

/// What `reader` would read of the sessions of `agent`. `None` when there is a
/// reading of them.
fn measured(
    places: &Places,
    agent: Harness,
    reader: Harness,
    answers: &Answers,
    conn: Option<&Connection>,
    project: &dyn Fn(&str) -> Option<String>,
    until: Instant,
) -> Option<Found> {
    let name = agent.name();
    if conn.is_some_and(|c| ledger::reading_of(c, name).ok().flatten().is_some()) {
        return None;
    }
    let left_alone = keep::load(&crate::crag_home());
    let import::Recent {
        mut sessions,
        of,
        files,
    } = match answers.history(name) {
        State::No => import::Recent {
            of: 1.0,
            ..import::Recent::default()
        },
        _ => import::recent(agent, places, LOOKED_AT, until, &left_alone, project),
    };
    let there: HashSet<String> = sessions.iter().map(|s| s[0].session.clone()).collect();
    let seen = conn.and_then(|c| ledger::sessions(c, name).ok());
    let more = seen.into_iter().flatten();
    sessions.extend(more.filter(|s: &Vec<Row>| !there.contains(&s[0].session)));
    let taken = conn.and_then(|c| ledger::taken(c, name).ok());
    let (crag, folder) = (answer::crag(), temp("crag-first-00000000"));
    let ask = ask_of(&crag, reader, agent, &folder);
    let may = may_read(&left_alone);
    let rules = Rules {
        taken: &taken.unwrap_or_default(),
        files: &files,
        may: &may,
    };
    let m = measure(
        &sessions,
        &rules,
        crag_core::store::stamp::now_micros(),
        reader.dialect().part_bytes,
        &ask,
    );
    Some(Found { m, of, files })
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
pub fn command(argv: &[String], db: &Path, install: Signer) -> Result<()> {
    let agent = one_agent(argv, "--agent")?;
    let other = one_agent(argv, "--sessions")?;
    let file = crate::flag(argv, "--file").map(PathBuf::from);
    let mut rest = argv.to_vec();
    for flag in ["--agent", "--sessions", "--file"] {
        rest = crate::strip_flag(&rest, flag);
    }
    let is_read = matches!(rest.first().map(String::as_str), None | Some("save"));
    if let Err(why) = keep::load(&crate::crag_home()).runs() {
        if is_read {
            bail!(
                "nothing is read and nothing is saved now. {}",
                why.for_the_agent()
            );
        }
    }
    match rest.split_first() {
        None => read(agent, other, db),
        Some((what, [])) if what == "save" => save(agent, other, file.as_deref(), db, install),
        Some((what, [])) if what == "ask" => ask_again(agent, db),
        Some((what, which)) if what == "show" => show(which, db),
        Some((what, which)) if what == "undo" => undo(which, agent, db, install),
        _ => bail!("unknown argument {:?}\n\n{USAGE}", rest.join(" ")),
    }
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

fn read(agent: Option<Harness>, other: Option<Harness>, db: &Path) -> Result<()> {
    let crag_home = crate::crag_home();
    let person = answer::here() == Here::Person;
    if person && other.is_some() {
        return allow(agent, other, db);
    }
    if person {
        return match agent {
            Some(me) => let_in(me, db),
            None => at_a_terminal(db),
        };
    }
    let me = answer::caller(agent)?;
    let of = other.unwrap_or(me);
    let answers = asked::load(&crag_home);
    if let Some(why) = not_named(me, &answers) {
        println!("{why}");
        return Ok(());
    }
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
    let mut files = Files::new();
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
        None if of == me && answers.first_notes(of.name()) == State::No => {
            println!("{}", said_no(&answers, Some(me)));
            return Ok(());
        }
        None => {
            // To read another tool's sessions is agreed to by itself.
            let agreed = of != me || answers.first_notes(of.name()) == State::Yes;
            if !agreed {
                if !answer::put_first_notes(Some(of), db)? {
                    println!("{}", too_little(&answers, of));
                }
                return Ok(());
            }
            let places = Places::here(&crate::home_dir());
            let until = Instant::now() + COUNTING * 3;
            // What is not in the memory is not read, so its files are not either.
            let brings = answers.history(of.name()) == State::Yes;
            let mut wanted = answers.clone();
            if !brings {
                let no = Answer::now(false, BY_UNKNOWN);
                wanted.answer_history(&[of.name().to_string()], &no);
            }
            let found = measured(&places, of, me, &wanted, Some(&conn), &|_| None, until);
            if let Some(found) = found {
                let told = answers.first_notes.as_ref().filter(|_| of == me);
                let told = told.and_then(|f| f.told.get(of.name()).copied());
                let most = Offer::new(of, found.m.clone(), 1.0).most();
                if told.is_some_and(|told| found.m.is_enough() && has_grown(told, most)) {
                    asked::change(&crag_home, |a| a.ask_again(of.name()))?;
                    println!("{}", answer::GROWN);
                    answer::put_first_notes(Some(of), db)?;
                    return Ok(());
                }
                let chosen: HashSet<String> = found.m.choice.sessions.into_iter().collect();
                if brings {
                    bring_what_is_read(&answers, &places, of, &chosen, db)?;
                }
                files = found.files;
                files.retain(|session, _| chosen.contains(session));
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
    drop(conn);
    let (crag, temp) = (answer::crag(), temp(""));
    let rules = keep::load(&crag_home);
    let ask = call::Ask {
        of,
        reader: me,
        crag: &crag,
        temp: &temp,
        rules: &rules,
    };
    let by = agreed.map_or(("", ""), |a| (a.at.as_str(), a.by.as_str()));
    let part = Writer::at(db)?.step(|conn| call::begin(conn, &ask, by, &files))?;
    let Some(part) = part else {
        println!("{}", too_little(&answers, of));
        return Ok(());
    };
    own_folder(Path::new(&part.folder))?;
    println!("{}", crag_core::read::redact::black_out(&part.text));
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
    places: &Places,
    of: Harness,
    sessions: &HashSet<String>,
    db: &Path,
) -> Result<()> {
    import::bring_sessions(&Writer::at(db)?, places, of, sessions)?;
    let yes = answers.history_all().filter(|(_, a)| a.yes);
    let all: Vec<Harness> = yes.filter_map(|(t, _)| Harness::parse(t)).collect();
    if let Err(e) = import::start(&all, db) {
        eprintln!("the other old sessions are not brought in yet ({e:#}): `crag import` does it");
    }
    Ok(())
}

/// Why a shell that says of no tool that it is its own gets nothing to read, unless
/// the person typed the yes for the tool it calls itself. What it is given with
/// `--agent` is only its word.
fn not_named(me: Harness, answers: &Answers) -> Option<String> {
    if answer::is_named() || answers.is_let_in(me.name()) {
        return None;
    }
    let (display, name) = (me.dialect().display, me.name());
    let crag = answer::crag();
    Some(format!(
        "This shell does not say which tool it is of, so crag cannot know that this is {display}, and \
         nothing is shown. Ask the person to open a terminal of their own, outside any tool, and type\n\n   \
         {crag} first-notes --agent {name}\n\nIt asks them for a yes for {display}. Do not type it for \
         them. After that, run this again."
    ))
}

/// What stands where the first notes were answered with no: nobody asks again
/// unless the person wants it.
fn said_no(answers: &Answers, me: Option<Harness>) -> String {
    let when = answers.first_notes.as_ref().map(|f| f.answer.at.as_str());
    let when = when.and_then(crag_core::store::stamp::parse_iso_micros);
    let on = when.map(|at| format!(" on {}", crag_core::clock::day_in_words(at)));
    let of = me.map(|h| format!(" --agent {}", h.name()));
    format!(
        "There are no first notes to write: they were answered with no{}. Nobody asks again by itself. \
         To be asked again, run `{} first-notes ask{}`.",
        on.unwrap_or_default(),
        answer::crag(),
        of.unwrap_or_default()
    )
}

/// `crag first-notes ask`: the question again, because the person wants it.
fn ask_again(agent: Option<Harness>, db: &Path) -> Result<()> {
    let of = match answer::here() {
        Here::Person => agent,
        _ => Some(answer::caller(agent)?),
    };
    if !answer::put_first_notes(of, db)? {
        println!("{}", nothing_to_read(of, &asked::load(&crate::crag_home())));
    }
    Ok(())
}

fn nothing_to_read(of: Option<Harness>, answers: &Answers) -> String {
    match of {
        Some(of) => too_little(answers, of),
        None => format!(
            "There is too little to read. First notes take at least {LEAST_SESSIONS} sessions of one tool \
             from the last three months that are over."
        ),
    }
}

/// `crag first-notes --agent <name>` where a person types: the yes for that one
/// tool. It is asked for whatever was answered before, and it alone lets a shell
/// that names no tool read as this one.
fn let_in(me: Harness, db: &Path) -> Result<()> {
    let crag_home = crate::crag_home();
    let display = me.dialect().display;
    let conn = ledger_at(db).context("crag has no memory here yet: run `crag init`")?;
    let there = ledger::reading_of(&conn, me.name())?;
    drop(conn);
    if there.as_ref().is_some_and(Reading::is_finished) {
        println!(
            "{display} has done this. `{} first-notes` lists the notes.",
            answer::crag()
        );
        return Ok(());
    }
    let places = Places::here(&crate::home_dir());
    let offer = first_of(&places, me, db);
    let brings = asked::load(&crag_home).history(me.name()) == State::Open;
    if there.is_none() && offer.is_none() {
        println!("{}", too_little(&asked::load(&crag_home), me));
        return Ok(());
    }
    if let Some(offer) = &offer {
        print!("{}", answer::one_tool_words(offer));
    }
    if brings {
        println!(
            "  For that its sessions from before crag are added to crag's memory. They stay on this\n  \
             computer."
        );
    }
    if me.dialect().shell_env.is_empty() {
        println!(
            "  {display} does not say its name where it runs commands. After a yes any tool here that\n  \
             does not either could call itself {display} and be given this. crag cannot tell them apart."
        );
    }
    let ask = format!("Let {display} read them?");
    let said = answer::ask(&mut Terminal::open(), &mut std::io::stdout(), &ask)?;
    if said != Said::Yes {
        println!("  Nothing is read.");
        return Ok(());
    }
    // A tool that names itself nowhere can hold this terminal as well, so nobody is
    // written down as the one who typed.
    let yes = Answer::now(true, BY_UNKNOWN);
    asked::change(&crag_home, |a| {
        a.unnamed.insert(me.name().into(), yes.clone());
        let told = offer.iter().map(|o| (me.name().to_string(), o.most()));
        a.put_with(Question::FirstNotes, vec![me.name().into()], told.collect());
        a.answer_first_notes(&[me.name().into()], &yes);
        if brings {
            a.answer_history(&[me.name().into()], &yes);
        }
    })?;
    println!(
        "\nAgreed. Nothing is read until you say so in {display}. Open it in one of your projects and say\n\n    \
         Run {} first-notes --agent {} and do what it says.\n",
        answer::crag(),
        me.name()
    );
    Ok(())
}

/// What `me` would read of its own sessions, when that is enough.
fn first_of(places: &Places, me: Harness, db: &Path) -> Option<Offer> {
    let answers = asked::load(&crate::crag_home());
    offers(places, &[me], &answers, db).pop()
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
    install: Signer,
) -> Result<()> {
    let me = answer::caller(agent)?;
    let of = other.unwrap_or(me);
    let crag = answer::crag();
    if let Some(why) = not_named(me, &asked::load(&crate::crag_home())) {
        bail!("{why}");
    }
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
    let (notes, temp) = (notes_in(&path)?, temp(""));
    let (install, rules) = (install(db), keep::load(&crate::crag_home()));
    let ask = call::Ask {
        of,
        reader: me,
        crag: &crag,
        temp: &temp,
        rules: &rules,
    };
    let got = Writer::at(db)?.step(|conn| call::save(conn, &install, &ask, part, &notes))?;
    // The encoder reads them, a process of its own that ends.
    let _ = crate::tidy::start(db);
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
    let replaced = list("replaced");
    if !replaced.is_empty() {
        let of: Vec<String> = replaced.iter().map(|n| format!("#{n}")).collect();
        out += &format!(
            "  In the place of {}, on something said before that.\n",
            of.join(", ")
        );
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
        0 if !refused.is_empty() => "\nThat was the last part, and no note was saved.\n".into(),
        0 => "\nThat was the last part, and there was nothing worth a note. Tell the person so.\n".into(),
        _ => format!(
            "\nThat was the last part. That makes {} now. List their headlines to the person and ask them to \
             look them through. Say that they were written from old sessions, that `{crag} first-notes show` \
             shows them whole, that `{crag} first-notes undo` takes all of them back, and that a number \
             behind either is about one.\n",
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
        let project = n.project.as_deref().map(printable).unwrap_or_default();
        let replaced = if n.replaced { "  (replaced since)" } else { "" };
        out += &format!(
            "  #{:<5} {:<16} {:<11} {}{replaced}\n",
            n.id,
            clip(&project, 16),
            n.happened_on,
            printable(&n.headline),
        );
    }
    out += &format!(
        "`{crag} first-notes show` shows them whole. `{crag} first-notes undo` takes all of them back, \
         `{crag} first-notes undo {}` only that one.\n",
        notes[0].id
    );
    Ok(out)
}

/// The numbers a command was given.
fn numbers(which: &[String]) -> Result<Vec<i64>> {
    let numbers = which.iter().map(|n| n.trim_start_matches('#').parse());
    numbers
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("{:?} is not a note's number", which.join(" ")))
}

/// `crag first-notes show`: the notes whole, as they are kept.
fn show(which: &[String], db: &Path) -> Result<()> {
    let numbers = numbers(which)?;
    let conn = ledger_at(db).context("crag has no memory here yet: run `crag init`")?;
    print!("{}", whole(&ledger::notes(&conn)?, &numbers)?);
    Ok(())
}

fn whole(notes: &[ledger::Note], which: &[i64]) -> Result<String> {
    if let Some(n) = which
        .iter()
        .find(|n| !notes.iter().any(|note| note.id == **n))
    {
        bail!("#{n} is not one of the first notes: `crag first-notes` lists them");
    }
    if notes.is_empty() {
        return Ok("There are no first notes.\n".into());
    }
    let mut out = String::new();
    for n in notes
        .iter()
        .filter(|n| which.is_empty() || which.contains(&n.id))
    {
        let project = n.project.as_deref().map(printable);
        let project = project.map(|p| format!(", {p}")).unwrap_or_default();
        let replaced = if n.replaced { ", replaced since" } else { "" };
        out += &format!(
            "#{}{project}{replaced}\n{}\n\n",
            n.id,
            printable(&n.headline)
        );
        // Each line by itself, so nothing in it can pass for the lines around it.
        for line in n.story.lines() {
            out += format!("  {}", crag_core::words::harmless(line)).trim_end();
            out.push('\n');
        }
        out.push('\n');
    }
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
    let is_no = answers.first_notes.as_ref().is_some_and(|f| !f.answer.yes);
    for r in readings.iter().filter(|r| !r.is_finished()) {
        if is_no {
            println!(
                "{} stopped at part {} of {}, because you said no. `{crag} first-notes undo` takes back                  what is there.",
                shown(&r.reader),
                r.part,
                r.parts
            );
            continue;
        }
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
    if !readings.is_empty() || !waiting.is_empty() {
        return Ok(());
    }
    // A look is no question: after a no, or after they were taken back, none comes.
    if is_no {
        println!("{}", said_no(&answers, None));
    } else if !answer::put_first_notes(None, db)? {
        println!("{}", nothing_to_read(None, &answers));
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
    let conn = ledger_at(db);
    let until = Instant::now() + COUNTING;
    let found = measured(&places, of, me, &answers, conn.as_ref(), &|_| None, until);
    let Some(Found { m, of: scale, .. }) = found.filter(|f| f.m.is_enough()) else {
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
         \x20 That is {} of new text. Its own counter shows more.\n\
         \x20 It goes to the model you have set in {reads} now. That can be another AI company than the\n\
         \x20 one {kept} sent it to.",
        offer.of_words(),
        offer.tokens_words(),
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
        of_me.insert(
            of.name().into(),
            Answer::now(true, answer::at_the_terminal()),
        );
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
///
/// The no is written first. Ended between the two, the notes are still there and
/// nothing is read again. The other way round the old sessions would be read once
/// more on a yes that was taken back.
fn undo(which: &[String], agent: Option<Harness>, db: &Path, install: Signer) -> Result<()> {
    let numbers = numbers(which)?;
    let crag_home = crate::crag_home();
    let begun = ledger_at(db).and_then(|c| ledger::readings(&c).ok());
    let nothing = begun.is_none_or(|r| r.is_empty());
    let answers = asked::load(&crag_home);
    let agreed = answers.first_notes.as_ref().is_some_and(|f| f.answer.yes);
    if numbers.is_empty() && (!nothing || agreed) {
        let by = match answer::here() {
            Here::Person => answer::at_the_terminal().to_string(),
            _ if !answer::is_named() => BY_UNKNOWN.into(),
            _ => match answer::caller(agent) {
                Ok(h) => format!("{} for the person", h.dialect().display),
                Err(_) => BY_UNKNOWN.into(),
            },
        };
        asked::change(&crag_home, |a| {
            a.answer_first_notes(&[], &Answer::now(false, &by));
            a.may_read.clear();
        })?;
    }
    if nothing {
        match agreed && numbers.is_empty() {
            true => println!("Nothing was read yet. The yes is taken back, and nothing will be."),
            false => println!("There are no first notes to take back."),
        }
        return Ok(());
    }
    let install = install(db);
    let undone = Writer::at(db).and_then(|w| w.step(|conn| call::undo(conn, &install, &numbers)));
    let gone = undone.map_err(|e| match numbers.is_empty() {
        true => e.context(
            "nothing more is read, but the notes are still there: run this again to take them back",
        ),
        false => e,
    })?;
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
