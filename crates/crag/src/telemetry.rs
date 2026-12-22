//! Usage counts: asking whether crag may send them, showing what a report
//! holds, and sending one a day.
//!
//! Nothing leaves this computer before its owner said yes, and nothing after a
//! no. The rules are [`crag_core::choice`]'s; this holds the question, the
//! commands and the network. The counts themselves stay in the ledger either
//! way ([`crag_core::usage`]).
//!
//! [`send_due`] is the only thing that sends counts, for a computer with an
//! account and for one without. What it sends is what [`next`] gives, and
//! `crag telemetry status` prints that same value.

use crate::account::{self, Linked};
use anyhow::{bail, Result};
use crag_core::choice::{self, Answer, Choice, Sent};
use crag_core::store::{stamp, Store};
use crag_core::usage;
use serde_json::Value;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::time::Duration;

/// Where the reports of a computer without an account go.
/// `CRAG_TELEMETRY_URL` moves it (a test server).
const ENDPOINT: &str = "https://api.crag.sh/v1/usage";

/// How often the daemon looks whether a report is due.
const EVERY: Duration = Duration::from_secs(3600);

pub const USAGE: &str = "\
crag telemetry: usage counts, sent once a day at most, and only after a yes

USAGE:
    crag telemetry                    Your answer, and the next report as it will be sent
    crag telemetry on                 Yes, send them
    crag telemetry off                No. No more counts are sent
    crag telemetry show [<day>]       Print only the report, of a day like 2026-12-20
    crag telemetry reset-id           Send them under a new random number

A report counts how fast crag ran, what failed, how many prompts, sessions, notes and
projects there were, and which agents you use. What you type is never in it, nor a note,
code, or the name of a file or a project. A day begins and ends at midnight UTC.
";

/// Why nothing is asked and nothing is sent, whatever the answer on file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Never {
    DoNotTrack,
    /// A build machine, and the variable that says so.
    Build(&'static str),
}

impl Never {
    fn found(set: impl Fn(&str) -> bool) -> Option<Never> {
        if set("DO_NOT_TRACK") {
            return Some(Never::DoNotTrack);
        }
        ["CI", "GITHUB_ACTIONS", "BUILD_BUILDID", "GITLAB_CI"]
            .into_iter()
            .find(|name| set(name))
            .map(Never::Build)
    }

    fn why(self) -> String {
        match self {
            Never::DoNotTrack => "DO_NOT_TRACK is set".into(),
            Never::Build(name) => format!("{name} is set, as on a build machine"),
        }
    }
}

/// Whether an environment variable is set to something other than 0.
fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

/// Everything that decides what becomes of this computer's counts.
pub struct Here {
    /// The home folder: crag's own folder is in it, and so are the settings of
    /// the agents.
    pub home: PathBuf,
    pub db: PathBuf,
    url: String,
    never: Option<Never>,
}

impl Here {
    pub fn new(db: PathBuf) -> Here {
        Here {
            home: crate::home_dir(),
            db,
            url: std::env::var("CRAG_TELEMETRY_URL").unwrap_or_else(|_| ENDPOINT.into()),
            never: Never::found(is_set),
        }
    }

    pub fn crag_home(&self) -> PathBuf {
        self.home.join(".crag")
    }

    fn linked(&self) -> Option<Linked> {
        account::load_in(&self.crag_home())
    }

    /// The yes that lets a report go now, and the account it goes to.
    fn allowed(&self) -> Option<(Choice, Option<Linked>)> {
        let linked = self.linked();
        let choice = choice::load(&self.crag_home());
        let may = self.never.is_none() && choice.allows(&under(linked.as_ref()));
        may.then_some((choice, linked))
    }

    /// Whether the owner has still to be asked.
    fn is_open(&self) -> bool {
        let under = under(self.linked().as_ref());
        self.never.is_none() && choice::load(&self.crag_home()).is_open(&under)
    }
}

/// Under what the reports of this computer are kept, as the file with the
/// answer names it.
fn under(linked: Option<&Linked>) -> String {
    match linked {
        None => choice::ANONYMOUS.into(),
        Some(l) if l.login.is_empty() => format!("account {}", l.machine_id),
        Some(l) => format!("account {}", l.login),
    }
}

/// The same for a person to read.
fn under_words(under: &str) -> String {
    match under.strip_prefix("account ") {
        None => "under a random number".into(),
        Some(name) => format!("under the account {}", crag_core::words::printable(name)),
    }
}

/// Before any command does its work: brings the files of earlier versions up
/// to date, so that a daemon of such a version stops sending as well.
pub fn settle() {
    let crag_home = crate::crag_home();
    // A folder that cannot be written to keeps its old files, whose yes counts
    // for nothing here.
    let _ = choice::settle(&crag_home, is_set("DO_NOT_TRACK"), stamp::now_micros());
    let _ = account::settle(&crag_home);
}

// --- The report

fn os() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        _ => "other",
    }
}

fn reporter(install: &str, unreached: i64) -> usage::Reporter<'_> {
    usage::Reporter {
        install,
        crag: env!("CARGO_PKG_VERSION"),
        os: os(),
        unreached,
    }
}

/// The report of `day`, under `install`. With it goes what each connected
/// agent's own settings say about running crag now: codes only
/// ([`crate::gates::CODES`]), never a folder.
fn report(here: &Here, conn: &rusqlite::Connection, day: &str, install: &str) -> Result<Value> {
    let unreached = usage::unreached(&here.crag_home(), day);
    let mut body = usage::report(conn, day, &reporter(install, unreached))?;
    body["agents"] = crate::status::agent_checks(conn, &here.home);
    Ok(body)
}

/// A whole report with made-up numbers.
fn example() -> Result<Value> {
    let mut body = usage::example(&reporter("0123456789abcdef0123456789abcdef", 1))?;
    let code = crate::gates::CODES[0];
    body["agents"] = serde_json::json!({
        "claude-code": { "blocked": {} },
        "codex": { "blocked": { code: 1 } },
    });
    Ok(body)
}

fn has_counts(here: &Here, conn: &rusqlite::Connection, day: &str) -> bool {
    usage::any(conn, day) || usage::unreached(&here.crag_home(), day) > 0
}

/// The first day a yes given at `now` covers: this one, or the next when crag
/// already counted something today, before the yes.
fn first_day(here: &Here, now: u64) -> String {
    let today = choice::day_of(now);
    let counted = match Store::open_readonly(&here.db) {
        Ok(store) => has_counts(here, store.conn(), &today),
        Err(_) => here.db.exists(),
    };
    if counted {
        choice::next_day(now)
    } else {
        today
    }
}

/// The report that goes next, as it stands now.
struct Next {
    choice: Choice,
    linked: Option<Linked>,
    day: String,
    report: Value,
    /// What the account page shows of a linked computer. It goes along.
    card: Option<Value>,
    /// The soonest it goes.
    at: u64,
}

impl Next {
    fn to<'a>(&'a self, here: &'a Here) -> &'a str {
        self.linked.as_ref().map_or(&here.url, |l| &l.api)
    }
}

/// The next report: of the newest finished day that has counts and was not
/// sent, or else of the first day that is not over. Older days that were
/// missed are not sent later. `None` when none may go.
fn next(here: &Here, sent: &Sent, now: u64) -> Result<Option<Next>> {
    let Some((choice, linked)) = here.allowed() else {
        return Ok(None);
    };
    let store = Store::open_readonly(&here.db)?;
    let conn = store.conn();
    let left = sent.days_left(&choice.from, now);
    let (day, ready) = match left.into_iter().find(|day| has_counts(here, conn, day)) {
        Some(day) => (day, now),
        None => {
            let day = choice::day_of(now).max(choice.from.clone());
            let over = choice::end_of(&day);
            (day, over)
        }
    };
    let install = match &linked {
        Some(l) => account::install_of(&l.machine_id),
        None => choice.install.clone(),
    };
    Ok(Some(Next {
        report: report(here, conn, &day, &install)?,
        card: linked.as_ref().map(|_| account::card(&here.home)),
        at: sent.next_try().max(ready),
        choice,
        linked,
        day,
    }))
}

// --- Sending

/// Sends the one report a day allows, when it is due, and says of which day it
/// was when it arrived. It tries once: a report that did not arrive is left
/// for the next day's.
pub fn send_due(here: &Here, now: u64) -> Option<String> {
    // Before anything is written or read: without a yes nothing happens here.
    here.allowed()?;
    let crag_home = here.crag_home();
    // Nor in a pause, nor once crag was removed from every agent.
    crag_core::keep::load(&crag_home).runs().ok()?;
    let mut claim = choice::claim(&crag_home, now)?;
    let next = next(here, &claim.sent, now).ok()??;
    if next.at > now {
        return None;
    }
    keep_copies(here, &next);
    claim.begin(now).ok()?;
    // The owner may have said no since, or linked the computer to an account.
    if here.allowed()?.0 != next.choice {
        return None;
    }
    let arrived = match (&next.linked, &next.card) {
        (Some(l), Some(card)) => account::send_counts(&crag_home, l, card, &next.report),
        _ => ureq::post(&here.url)
            .timeout(Duration::from_secs(5))
            .send_json(&next.report)
            .is_ok(),
    };
    arrived.then(|| {
        claim.arrived(&next.day);
        next.day
    })
}

/// Leaves what is about to be sent beside the answer, for its owner to read.
fn keep_copies(here: &Here, next: &Next) {
    let folder = choice::folder(&here.crag_home());
    let copy = |name: String, body: &Value| {
        let _ = std::fs::write(folder.join(name), laid_out(body) + "\n");
    };
    copy(format!("{}.json", next.day), &next.report);
    if let Some(card) = &next.card {
        copy(format!("{}-computer.json", next.day), card);
    }
}

/// The daemon's sender: looks a minute after start, then every hour, on a
/// thread of its own so no call ever waits on it.
pub fn spawn(db: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("crag-usage".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            loop {
                send_due(&Here::new(db.clone()), stamp::now_micros());
                std::thread::sleep(EVERY);
            }
        });
}

// --- The question

/// Variables that agents set for the commands they run. One of them means that
/// no person reads the question, whatever the terminal says. An agent that is
/// not here is still never taken for a yes: a yes has to be typed out.
const AGENT_VARIABLES: [&str; 12] = [
    "AI_AGENT",
    "AGENT",
    "CLAUDECODE",
    "CODEX_SANDBOX",
    "CODEX_THREAD_ID",
    "CODEX_CI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "QWEN_CODE",
    "OPENCODE",
    "OPENCODE_CLIENT",
    "COPILOT_CLI",
];

/// Whether a person is at this terminal and can answer.
pub fn a_person_is_here() -> bool {
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && !AGENT_VARIABLES.iter().any(|name| is_set(name))
}

/// Asks, and gives the answer. There is no default: an empty line, or
/// anything that is neither yes nor no, is asked about once more and is then
/// no answer.
fn ask(input: &mut dyn BufRead, out: &mut dyn Write, here: &Here) -> Result<Option<Answer>> {
    let linked = here.linked();
    let kept = match &linked {
        None => "  It goes under a random number, without your name.\n".into(),
        Some(l) => format!(
            "  This computer is linked to an account, so reports are kept\n  {}. \
             With each goes what its page shows of this computer:\n\n{}\n\n",
            under_words(&under(Some(l))),
            indented(&laid_out(&account::card(&here.home))),
        ),
    };
    write!(
        out,
        "\nUsage counts\n  \
         May crag send counts of how it runs, once a day at most? How fast it was,\n  \
         what failed, how many prompts, sessions, notes and projects there were,\n  \
         which agents you use, its version and your system. They help find what is\n  \
         slow or broken. A day ends at midnight UTC. This is one whole report, with\n  \
         example numbers:\n\n\
         {}\n\n  \
         Never in it: what you type, your notes, code, file names, project names.\n\
         {kept}  \
         Change it any time with `crag telemetry on` or `crag telemetry off`.\n\n  \
         Send them? Type yes or no: ",
        indented(&laid_out(&example()?)),
    )?;
    out.flush()?;
    for left in [1, 0] {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        match line.trim().to_lowercase().as_str() {
            "yes" | "y" => return Ok(Some(Answer::Yes)),
            "no" | "n" => return Ok(Some(Answer::No)),
            _ if left > 0 => {
                write!(out, "  Please type yes or no: ")?;
                out.flush()?;
            }
            _ => {}
        }
    }
    writeln!(out)?;
    Ok(None)
}

/// Asks the person who is here and writes down what they say.
fn ask_and_keep(here: &Here, input: &mut dyn BufRead, out: &mut dyn Write, now: u64) -> Result<()> {
    const HOW: &str = "when crag asked";
    let crag_home = here.crag_home();
    let under = under(here.linked().as_ref());
    match ask(input, out, here)? {
        Some(Answer::Yes) => {
            choice::say_yes(&crag_home, HOW, &under, &first_day(here, now), now)?;
        }
        Some(Answer::No) => {
            choice::say_no(&crag_home, HOW, now)?;
        }
        None => choice::leave_open(&crag_home, &under)?,
    }
    Ok(())
}

/// What an agent that set crag up has to do about an open question.
const FOR_AN_AGENT: &str = "\
Nobody was here to ask. If you are an agent: show the person what
`crag telemetry show` prints, ask whether crag may send it once a day,
and run `crag telemetry on` only if they say yes.";

/// What `crag init` was told ahead: by `--telemetry`, or else by the variable
/// `CRAG_TELEMETRY`, with how it was told.
pub fn told(flag: Option<String>) -> Result<Option<(Answer, &'static str)>> {
    let variable = || std::env::var("CRAG_TELEMETRY").ok();
    let (said, how) = match flag {
        Some(said) => (said, "with --telemetry"),
        None => match variable().filter(|v| !v.is_empty()) {
            Some(said) => (said, "with CRAG_TELEMETRY"),
            None => return Ok(None),
        },
    };
    match said.as_str() {
        "on" => Ok(Some((Answer::Yes, how))),
        "off" => Ok(Some((Answer::No, how))),
        other => bail!("usage counts are on or off ({how}), not {other:?}"),
    }
}

/// `crag init`: takes the answer it was told, or asks the person who is here
/// when there is none on file. Gives the line init prints.
pub fn at_init(
    here: &Here,
    told: Option<(Answer, &'static str)>,
    person: Option<(&mut dyn BufRead, &mut dyn Write)>,
    now: u64,
) -> Result<String> {
    let crag_home = here.crag_home();
    match told {
        Some((Answer::No, how)) => {
            choice::say_no(&crag_home, how, now)?;
        }
        Some((Answer::Yes, how)) if here.never.is_none() => {
            let under = under(here.linked().as_ref());
            choice::say_yes(&crag_home, how, &under, &first_day(here, now), now)?;
        }
        _ if !here.is_open() => {}
        _ => match person {
            Some((input, out)) => ask_and_keep(here, input, out, now)?,
            None => {
                let hint = FOR_AN_AGENT.replace('\n', "\n            ");
                return Ok(format!("{}\n            {hint}", line(here)));
            }
        },
    }
    Ok(line(here))
}

/// After a command a person ran: asks what was never asked, once. A computer
/// where crag is not set up yet is asked by `crag init`.
pub fn ask_after(here: &Here) -> Result<()> {
    if !here.is_open() || !here.db.exists() || !a_person_is_here() {
        return Ok(());
    }
    if choice::load(&here.crag_home()).left_open == under(here.linked().as_ref()) {
        return Ok(());
    }
    let now = stamp::now_micros();
    ask_and_keep(here, &mut io::stdin().lock(), &mut io::stdout(), now)?;
    println!("\nUsage counts: {}", line(here));
    Ok(())
}

/// What `crag login` says about counts once the computer is linked: nothing
/// when the question comes next ([`ask_after`]).
pub fn after_login(here: &Here) -> Option<String> {
    match here.is_open() {
        false => Some(format!("Usage counts: {}", line(here))),
        true if a_person_is_here() => None,
        true => Some(format!(
            "No usage counts are sent to the account yet.\n{FOR_AN_AGENT}"
        )),
    }
}

/// What `crag logout` says when the counts end with the link: the yes was to
/// that account. It is not the moment to ask for another.
pub fn after_logout(here: &Here) -> Option<&'static str> {
    let choice = choice::load(&here.crag_home());
    if choice.answer != Some(Answer::Yes) || !here.is_open() {
        return None;
    }
    let _ = choice::leave_open(&here.crag_home(), choice::ANONYMOUS);
    Some(
        "Usage counts have stopped too. `crag telemetry on` sends them under a random \
         number instead.",
    )
}

// --- What a person is told

/// What becomes of usage counts on this computer, in one line.
pub fn line(here: &Here) -> String {
    if let Some(never) = here.never {
        return format!("off, nothing is sent: {}", never.why());
    }
    match (here.allowed(), stopped(here)) {
        (Some(_), Some(why)) => format!("on, but nothing is sent {why}"),
        (Some((choice, _)), None) => format!(
            "on, one report a day at most, {}",
            under_words(&choice.covers)
        ),
        (None, _) if here.is_open() => "not answered, so nothing is sent".into(),
        (None, _) => "off, nothing is sent".into(),
    }
}

/// Why no report goes now, whatever the answer is.
fn stopped(here: &Here) -> Option<&'static str> {
    use crag_core::keep::{load, Why};
    let why = load(&here.crag_home()).runs().err()?;
    Some(match why {
        Why::Paused(_) => "in the pause",
        Why::Unreadable(_) => "until crag can read privacy.toml again",
        _ => "while crag is removed from every agent",
    })
}

/// How the answer came about.
fn answered(here: &Here) -> String {
    let c = choice::load(&here.crag_home());
    let when = if c.at.is_empty() {
        String::new()
    } else {
        format!(" on {}", crag_core::clock::local_minute(&c.at))
    };
    let how = if c.how.is_empty() {
        String::new()
    } else {
        format!(", {}", c.how)
    };
    match c.answer {
        None => "not yet".into(),
        Some(Answer::No) => format!("no{when}{how}"),
        Some(Answer::Yes) if here.never.is_none() && here.is_open() => format!(
            "yes{when}, but to reports {}. They would go {} now",
            under_words(&c.covers),
            under_words(&under(here.linked().as_ref()))
        ),
        Some(Answer::Yes) => format!("yes{when}{how}"),
    }
}

fn minute(micros: u64) -> String {
    crag_core::clock::local_minute(&stamp::iso_of_micros(micros))
}

/// The answer, the last report and the next one, whole.
fn status(here: &Here, now: u64) -> String {
    let mut out = format!(
        "usage counts   {}\nanswered       {}\n",
        line(here),
        answered(here)
    );
    let sent = choice::sent(&here.crag_home(), now);
    if let Some(at) = sent.last_try {
        let arrived = match sent.through.as_str() {
            "" => "none has arrived yet".into(),
            day => format!("the last that arrived is about {day}"),
        };
        let folder = crag_core::paths::slash(choice::folder(&here.crag_home()));
        out += &format!(
            "last report    tried {}, {arrived}\ncopies         {folder}\n",
            minute(at)
        );
    }
    let runs = crag_core::keep::load(&here.crag_home()).runs();
    match next(here, &sent, now) {
        Ok(Some(next)) => {
            let when = if runs.is_err() {
                "once crag is running again".into()
            } else if next.at <= now {
                "within the hour".into()
            } else {
                format!("not before {}", minute(next.at))
            };
            out += &format!(
                "next report    about {}, {when}, to {}\n               \
                 A day ends at midnight UTC.\n\n\
                 The next report, with what was counted so far:\n{}\n",
                next.day,
                next.to(here),
                laid_out(&next.report)
            );
            if let Some(card) = &next.card {
                out += &format!("With it, this computer's card:\n{}\n", laid_out(card));
            }
        }
        Ok(None) => {
            out += "next report    none\n\n\
                    `crag telemetry show` prints what a report would hold.\n"
        }
        Err(why) => out += &format!("next report    the ledger cannot be read: {why:#}\n"),
    }
    out
}

/// What `crag telemetry show` prints: the report, and below it where it goes.
fn show(here: &Here, day: Option<&str>, now: u64) -> Result<(Value, String)> {
    if let Some(day) = day.filter(|d| d.len() != 10 || choice::end_of(d) == u64::MAX) {
        bail!("crag telemetry show [YYYY-MM-DD], not {day:?}");
    }
    if !here.db.exists() {
        return Ok((
            example()?,
            "crag is not set up on this computer, so these are example numbers. Nothing is sent."
                .into(),
        ));
    }
    let said = format!("Usage counts: {}.", line(here));
    let next = next(here, &choice::sent(&here.crag_home(), now), now)?;
    if let Some(next) = next.filter(|next| day.is_none_or(|d| d == next.day)) {
        let mut more = format!("{said} This is the next report, as it stands now.");
        if let Some(card) = &next.card {
            more += &format!("\nWith it goes this computer's card:\n{}", laid_out(card));
        }
        return Ok((next.report, more));
    }
    let store = Store::open_readonly(&here.db)?;
    let day = day.map_or_else(|| choice::day_of(now), String::from);
    let install = "0".repeat(32);
    Ok((report(here, store.conn(), &day, &install)?, said))
}

/// `crag telemetry <status|show|on|off|reset-id>`.
pub fn command(argv: &[String], here: &Here) -> Result<()> {
    let now = stamp::now_micros();
    let crag_home = here.crag_home();
    match argv.first().map(String::as_str) {
        Some("on") => {
            if let Some(never) = here.never {
                bail!(
                    "crag sends nothing here, because {}. Nothing was changed",
                    never.why()
                );
            }
            let under = under(here.linked().as_ref());
            let from = first_day(here, now);
            let how = "with crag telemetry on";
            let choice = choice::say_yes(&crag_home, how, &under, &from, now)?;
            println!("Usage counts: {}.", line(here));
            println!("The first day a report is about is {}.", choice.from);
            println!("`crag telemetry status` prints the next one, whole.");
        }
        Some("off") => {
            choice::say_no(&crag_home, "with crag telemetry off", now)?;
            println!("Usage counts: off. No more counts are sent from this computer.");
            if here.linked().is_some() {
                println!(
                    "It is still linked to its account, which gets no counts either. \
                     `crag logout` ends the link."
                );
            }
        }
        Some("reset-id") => match choice::renumber(&crag_home)? {
            Some(number) => println!("Reports go under a new random number now: {number}"),
            None => println!("There is no number to change: nothing is sent."),
        },
        Some("show") => {
            let day = argv.get(1).filter(|a| !a.starts_with("--"));
            let (report, more) = show(here, day.map(String::as_str), now)?;
            println!("{}", laid_out(&report));
            eprintln!("\n{more}");
        }
        Some("status") | None => print!("{}", status(here, now)),
        Some(other) => {
            bail!("crag telemetry: status | show [day] | on | off | reset-id, not {other:?}")
        }
    }
    Ok(())
}

// --- JSON for a person to read

/// The longest line of [`laid_out`], as far as its values allow.
const WIDTH: usize = 76;

/// `v` as JSON in as few lines as it takes: a group that does not fit on one
/// goes on below, further in.
fn laid_out(v: &Value) -> String {
    let mut page = Page {
        text: String::new(),
        column: 0,
    };
    page.lay(v, 0);
    page.text
}

struct Page {
    text: String,
    /// How long the last line is.
    column: usize,
}

impl Page {
    fn put(&mut self, text: &str) {
        self.text += text;
        self.column += text.len();
    }

    fn lay(&mut self, v: &Value, indent: usize) {
        let whole = flat(v);
        // One more for the comma or the brace that follows.
        let map = match v.as_object() {
            Some(map) if self.column + whole.len() >= WIDTH => map,
            _ => return self.put(&whole),
        };
        let indent = indent + 2;
        self.put("{");
        for (at, (key, value)) in map.iter().enumerate() {
            let name = format!("{}: ", Value::String(key.clone()));
            if at > 0 {
                self.put(",");
                if self.column + 1 + name.len() + flat(value).len() < WIDTH {
                    self.put(" ");
                } else {
                    self.text += &format!("\n{:indent$}", "");
                    self.column = indent;
                }
            }
            self.put(&name);
            self.lay(value, indent);
        }
        self.put("}");
    }
}

/// `v` as JSON on one line.
fn flat(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let entry = |(k, v)| format!("{}: {}", Value::String(String::clone(k)), flat(v));
            let entries: Vec<String> = map.iter().map(entry).collect();
            format!("{{{}}}", entries.join(", "))
        }
        Value::Array(list) => {
            let entries: Vec<String> = list.iter().map(flat).collect();
            format!("[{}]", entries.join(", "))
        }
        plain => plain.to_string(),
    }
}

fn indented(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|line| format!("    {line}")).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests;
