//! What runs when a harness fires.
//!
//! One entrypoint per moment, shared by every harness. The dialect was stripped
//! off in [`crate::harness`]; from here the loop is the same everywhere: open
//! the ledger, read what is needed, answer, then keep what was seen. Nothing
//! else runs on the machine, and nothing is left running.
//!
//! FOUR RULES, and the first two are why this can be installed once per
//! machine rather than once per repository:
//!
//! * **Resolve the git root, upstream, from wherever the agent is standing.**
//!   A harness reports a working directory that is often a subdirectory. The
//!   repository is what a project means, so the root is discovered, never
//!   assumed to be the cwd.
//! * **git is used when it is there, never required.** Inside a repository
//!   the repository is the project. A folder outside every repository is a
//!   project of its own (or part of a known one above it), except the home
//!   folder and a filesystem root, which are too broad to be one: there the
//!   hook answers by doing nothing at all — not an error, not a warning.
//! * **Answer first, then keep.** What was seen is written once the answer is
//!   out, all of it in one short transaction, with everything slow done before
//!   the writer's place is asked for. Where somebody holds the ledger for longer
//!   than a hook may take, as `crag forget` does, a process that nobody waits for
//!   writes it afterwards and ends ([`late`]). Where it cannot be written at all (a
//!   full disk, a folder that is only to be read) the answer was given all the same,
//!   and the moment is counted as not kept.
//! * **Never fail the session, never fail silently, never outstay.** Every path
//!   here exits 0 whatever happens: a memory that breaks the tool it attaches to
//!   is worse than no memory. But "nothing to say" and "crag is broken" must not
//!   look the same to the model reading stdout, so a hook that could not do its
//!   job prints exactly one line, `crag: <event> hook failed: <reason>.`, in the
//!   shape its harness reads, and tallies it in `harness_sightings.errored`. And
//!   whatever it waits for, it ends before its harness gives up on it.
//!
//! One question comes before all of this: whether crag was told to leave this
//! moment alone ([`crag_core::keep`]). Then the hook opens no ledger, asks no
//! daemon and counts nothing, and says so to the agent once in a session.
//!
//! What every moment prints is a deliberate change of what every agent sees:
//! the golden tests in [`crate::say`] pin the words.

use crate::calls::asks;
use crate::calls::moments::{self, Authors, Delivered, Sighting};
use crate::calls::pages;
use crate::calls::reading::Reading as Ahead;
use crate::calls::recall::{recall, Recall};
use crate::calls::unasked::Unasked;
use crate::calls::{Caller, Ledger, Refused};
use crate::harness::{self, Event, Harness, Incoming};
use crate::say;
use crate::standing::*;
use anyhow::{bail, Result};
use crag_core::forget::{self, Saved};
use crag_core::harness::Reading;
use crag_core::index::meant;
use crag_core::keep::{self, Moment, Said as Words, Why};
use crag_core::observe::Depth;
use crag_core::read::tool_log::{Touch, Touched};
use crag_core::record::Install;
use crag_core::session::{self, given, Did};
use crag_core::store::open::{self, Who};
use crag_core::store::{stamp, together, DeviceRoots};
use crag_core::{usage, Deadline};
use rusqlite::Connection;
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// Who signs in the ledger at a path: asked only by the one moment that signs, since
/// it reads files.
pub type Signer<'a> = &'a dyn Fn(&Path) -> Install;

/// Run one hook. Always succeeds.
///
/// `captures` is where a payload crag could not read is written (see
/// [`capture_unknown`]); `None` writes nothing.
pub fn run(
    event: Event,
    harness_name: Option<&str>,
    db: &Path,
    install: Signer,
    roots: Option<PathBuf>,
    captures: Option<&Path>,
    crag_home: &Path,
) -> Result<()> {
    let mut run = Run::new(event, harness_name);
    give_up_after(run.patience, event, run.speaks());
    let mut raw = Vec::new();
    // Stdin that is not UTF-8 reads as nothing, which `understand` reports as a
    // payload it could not read.
    let read = std::io::stdin().read_to_end(&mut raw);
    let _ = TOLD.set(Told {
        event,
        harness: harness_name.map(str::to_string),
        db: db.to_path_buf(),
        roots: roots.clone(),
        at: stamp::utcnow_iso(),
        raw: raw.clone(),
    });
    let raw = read.ok().and_then(|_| String::from_utf8(raw).ok());
    // The answer is out before anything is kept, so a panic there costs the
    // record and nothing else.
    let whole = std::panic::AssertUnwindSafe(|| {
        let given = Given {
            db,
            install,
            roots,
            captures,
            crag_home,
        };
        run.whole(&raw.unwrap_or_default(), given, &|out| {
            if !ANSWERED.swap(true, Ordering::SeqCst) {
                print(out);
            }
        })
    });
    let _ = std::panic::catch_unwind(whole);
    Ok(())
}

/// How long a hook that others wait for no longer may wait for the ledger: `crag
/// forget` holds a large one for as long as it writes it anew.
const LATE: Duration = Duration::from_secs(600);

/// `crag hook --late`: writes down what a hook was told that could not, in the order
/// they came ([`open::in_line`]). It prints nothing. Its clock stands at the moment the
/// hook ran. With `is_unheard` that one ended before it had answered.
pub fn late(
    event: Event,
    harness_name: Option<&str>,
    db: &Path,
    install: Signer,
    roots: Option<PathBuf>,
    crag_home: &Path,
    is_unheard: bool,
) -> Result<()> {
    let mut run = Run::new(event, harness_name);
    run.late = Some(Late { is_unheard });
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw)?;
    let given = Given {
        db,
        install,
        roots,
        captures: None,
        crag_home,
    };
    run.whole(&raw, given, &|_| {});
    Ok(())
}

/// What this hook was told, for the process that writes it down later.
struct Told {
    event: Event,
    harness: Option<String>,
    db: PathBuf,
    roots: Option<PathBuf>,
    at: String,
    raw: Vec<u8>,
}

static TOLD: std::sync::OnceLock<Told> = std::sync::OnceLock::new();

/// How far this process is with writing down what it was told.
static KEEPING: AtomicU8 = AtomicU8::new(WAITS);
const WAITS: u8 = 0;
const WRITES: u8 = 1;
const DONE: u8 = 2;
/// Another process writes it.
const GIVEN: u8 = 3;

/// This process writes it down now, unless another one was given it.
fn is_ours_to_write() -> bool {
    let order = Ordering::SeqCst;
    let mut is = KEEPING.load(order);
    while is != GIVEN {
        match KEEPING.compare_exchange(is, WRITES, order, order) {
            Ok(_) => return true,
            Err(now) => is = now,
        }
    }
    false
}

/// This hook cannot write down what it was told, for as long as it may take. Whether that
/// is written all the same, by a process that can wait. `is_unheard` says that the harness
/// never had an answer.
fn hand_over(is_unheard: bool) -> bool {
    let Some(told) = TOLD.get() else {
        return false;
    };
    let mut args: Vec<&std::ffi::OsStr> = vec![
        "hook".as_ref(),
        told.event.as_str().as_ref(),
        "--late".as_ref(),
        "--db".as_ref(),
        told.db.as_os_str(),
    ];
    if let Some(harness) = &told.harness {
        args.push("--harness".as_ref());
        args.push(harness.as_ref());
    }
    if let Some(roots) = &told.roots {
        args.push("--roots".as_ref());
        args.push(roots.as_os_str());
    }
    if is_unheard {
        args.push("--unheard".as_ref());
    }
    crate::tidy::hand_over(&args, &told.db, &told.at, &told.raw).is_ok()
}

/// Put `out` in front of the harness. A closed stdout is its own business.
fn print(out: &str) {
    if !out.is_empty() {
        let mut to = std::io::stdout();
        let _ = writeln!(to, "{out}").and_then(|()| to.flush());
    }
}

/// Whether this process has given its answer. Whoever sets it prints.
static ANSWERED: AtomicBool = AtomicBool::new(false);

/// End this process once `patience` is over, whatever it is waiting for: a
/// folder on a drive that went away, a git that asks something, a stdin nobody
/// closes. The harness would stop waiting a little later, and say nothing. Being
/// ended half way harms no ledger: a transaction is whole or absent.
fn give_up_after(patience: Duration, event: Event, harness: Harness) {
    let watch = move || {
        std::thread::sleep(patience);
        let has_answered = ANSWERED.swap(true, Ordering::SeqCst);
        if !has_answered {
            let why = format!("crag did not answer within {} s", seconds(patience));
            let line = failure_line(event, &why);
            print(&harness::render_answer(harness, event, None, &line));
        }
        // One that is writing is done in a moment.
        for _ in 0..20 {
            if KEEPING.load(Ordering::SeqCst) == WRITES {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // Whoever comes first writes it: it would be there twice.
        let is_kept = KEEPING.swap(GIVEN, Ordering::SeqCst) == DONE;
        if !is_kept && !hand_over(!has_answered) {
            usage::count_unkept(&crate::crag_home());
        }
        std::process::exit(0);
    };
    // Where no thread can be had the hook does its work all the same.
    let small = std::thread::Builder::new().stack_size(256 << 10);
    let _ = small.spawn(watch);
}

/// `5` or `2.5`: a wait in seconds as a sentence names it.
fn seconds(wait: Duration) -> String {
    if wait.subsec_millis() == 0 {
        wait.as_secs().to_string()
    } else {
        format!("{:.1}", wait.as_secs_f64())
    }
}

/// One hook run: what it was told, what it has established so far, and what is
/// to be kept of it once it has answered.
struct Run {
    event: Event,
    started: Instant,
    /// How long it may take in all, and when its answer is due.
    patience: Duration,
    until: Deadline,
    /// Which harness speaks, from the flag or from what it sent.
    harness: Option<Harness>,
    payload: Value,
    incoming: Incoming,
    /// How much of the payload was read; `None` until it parsed.
    reading: Option<Reading>,
    /// Why it failed, as one of [`usage::FAIL_REASONS`].
    failed: Option<&'static str>,
    /// Where the agent works; `None` where crag has no project.
    standing: Option<Standing>,
    /// The session's row as it was read, and what its last reply means.
    now: session::State,
    meant: Option<session::Meant>,
    /// Whether this is the session's first prompt.
    first: bool,
    /// What the moment adds to the session's row.
    did: Did,
    touched: Vec<Touched>,
    /// The note a crag `save` call saved.
    saved: Option<i64>,
    /// The notes the prompt itself marks, or no longer ([`asks::in_prompt`]).
    asks: Vec<(i64, bool)>,
    /// What was put in front of the agent.
    delivered: Option<Delivered>,
    recalled: bool,
    /// Whose pages the session is given, and whether they have to be looked at again.
    place: Option<crag_core::pages::Place>,
    look_again: bool,
    /// The prompt, as a network reads it meanwhile.
    ahead: Option<Ahead>,
    /// crag's own folder.
    crag_home: PathBuf,
    /// Where it is [`late`]: nobody waits for it.
    late: Option<Late>,
    /// The moment as the rules are asked about it.
    about: About,
}

/// A run that writes down what another one was told.
#[derive(Clone, Copy)]
struct Late {
    /// Nothing that one found was put in front of the agent.
    is_unheard: bool,
}

/// What [`keep::Rules::may`] is asked with.
#[derive(Default)]
struct About {
    family: Vec<String>,
    places: Vec<PathBuf>,
    arguments: Vec<String>,
    text: String,
    /// Whether a person wrote the prompt.
    by_a_person: bool,
}

/// What a hook is started with, beside its payload.
struct Given<'a> {
    db: &'a Path,
    install: Signer<'a>,
    roots: Option<PathBuf>,
    captures: Option<&'a Path>,
    /// crag's own folder, with the rules about what it leaves alone.
    crag_home: &'a Path,
}

impl Run {
    fn new(event: Event, harness_name: Option<&str>) -> Self {
        let harness = harness_name.and_then(Harness::parse);
        let patience = event.wait_for(harness.unwrap_or_else(nobody));
        Run {
            event,
            started: Instant::now(),
            patience,
            // Printing and keeping have what is left.
            until: Deadline::within(patience * 3 / 4),
            harness,
            payload: Value::Null,
            incoming: Incoming::default(),
            reading: None,
            failed: None,
            standing: None,
            now: session::State::default(),
            meant: None,
            first: false,
            did: Did::default(),
            touched: Vec::new(),
            saved: None,
            asks: Vec::new(),
            delivered: None,
            recalled: false,
            place: None,
            look_again: false,
            ahead: None,
            crag_home: PathBuf::new(),
            late: None,
            about: About::default(),
        }
    }

    /// The harness to render for. A payload never read names none.
    fn speaks(&self) -> Harness {
        self.harness.unwrap_or_else(nobody)
    }

    /// The whole of one run on the payload `raw`: answer through `say`, then
    /// keep what was seen in the ledger at `db`.
    fn whole(&mut self, raw: &str, given: Given, say: &dyn Fn(&str)) {
        let Given {
            db,
            install,
            roots,
            captures,
            crag_home,
        } = given;
        self.crag_home = crag_home.to_path_buf();
        // Before everything else, for a payload that cannot be read as well.
        let read = self.understand(raw);
        if let Some(says) = self.left_alone(crag_home, db, install) {
            say(&says);
            return;
        }
        if self.event == Event::Prompt
            && self.speaks().dialect().prompt_context
            && self.late.is_none()
        {
            self.ahead = Ahead::begin(self.asks_about());
        }
        let mut ledger = None;
        let out = self.guarded(|run| {
            read?;
            let ledger = ledger.insert(run.open(db)?);
            if !ledger.ready {
                return Ok(String::new());
            }
            let roots = DeviceRoots::load(roots.or_else(|| roots_file(db)).as_deref());
            run.answer(&ledger.conn, &roots)
        });
        let took = self.started.elapsed();
        say(&out);
        if self.late.is_some_and(|late| late.is_unheard) {
            self.nobody_heard();
        }
        if self.reading.is_none() {
            // A payload that was never read opened nothing. That the hook ran and
            // could not do its job is kept all the same.
            ledger = open::open(db, Who::Hook).ok();
        }

        // A tool call crag could not read is kept whole, so the next unknown
        // payload shape is captured rather than guessed at. A call that named its
        // tool and simply carried nothing to log is not an unknown shape.
        if self.event == Event::PostTool && self.reading == Some(Reading::NotUnderstood) {
            if let Some(dir) = captures {
                let _ = capture_unknown(dir, self.speaks(), self.event, &self.payload);
            }
        }
        let kept = match &ledger {
            Some(l) if l.ready && l.keeps => {
                self.keep(&l.conn, db, install, crag_home, took).map(|due| {
                    match self.event {
                        Event::Reply => open::empty_log(&l.conn, db, Who::Hook),
                        _ => open::empty_long_log(&l.conn, db, Who::Hook),
                    }
                    if due && crate::tidy::start(db).is_err() && self.event == Event::Reply {
                        // No process can be started here. At a turn's end nobody is
                        // waiting for the next thing.
                        crate::tidy::a_little(&l.conn, db);
                    }
                    if self.is_answered_unasked(&l.conn) {
                        crate::ahead::begin(db, self.identity());
                    }
                })
            }
            Some(l) if l.keeps => {
                // An older crag's ledger: brought up to date by a process of its
                // own, which takes longer than anyone waits for a hook.
                let _ = crate::tidy::start(db);
                Err(anyhow::anyhow!("the ledger is being brought up to date"))
            }
            Some(_) => Err(anyhow::anyhow!("the ledger can only be read")),
            None => Err(anyhow::anyhow!("the ledger was not opened")),
        };
        let was = KEEPING.swap(DONE, Ordering::SeqCst);
        if let Err(e) = kept.or_else(|e| if was == GIVEN { Ok(()) } else { Err(e) }) {
            // Not of a ledger that can only be read: that does not pass.
            let passes = match &ledger {
                Some(l) => l.keeps && (!l.ready || open::is_busy(&e)),
                None => true,
            };
            if passes && self.late.is_none() && hand_over(false) {
                std::mem::forget(ledger);
                return;
            }
            eprintln!("crag: this moment was not kept: {e:#}");
            usage::count_unkept(crag_home);
        }
        // Nothing is torn down: the ledger is safe at every commit, and the
        // system takes the rest back.
        std::mem::forget(ledger);
    }

    /// The ledger, as a hook opens it. One that nobody waits for waits itself, until it can
    /// be opened and is brought up to date.
    fn open(&self, db: &Path) -> Result<open::Opened> {
        let until = Instant::now() + LATE;
        loop {
            let ledger = open::open(db, Who::Hook);
            let is_there = ledger.as_ref().is_ok_and(|l| l.ready || !l.keeps);
            if is_there || self.late.is_none() || Instant::now() >= until {
                return ledger;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// The harness gave up on the hook that was told this. What is found now was put in
    /// front of nobody, so none of it counts as given.
    fn nobody_heard(&mut self) {
        self.failed = Some(usage::fail_kind("crag did not answer within"));
        self.delivered = None;
        self.recalled = false;
        self.did.given = 0;
        self.did.told.clear();
    }

    /// Run `body` and return what the hook prints: `body`'s output, or, when it
    /// returns an error or panics, the one failure line, rendered for the harness
    /// and marked for the tally.
    fn guarded(&mut self, body: impl FnOnce(&mut Self) -> Result<String>) -> String {
        let tried = std::panic::AssertUnwindSafe(|| body(self));
        let reason = match std::panic::catch_unwind(tried) {
            Ok(Ok(out)) => return out,
            Ok(Err(e)) => failure_reason(&e),
            Err(_) => "panicked".to_string(),
        };
        self.failed = Some(usage::fail_kind(&reason));
        let line = failure_line(self.event, &reason);
        self.render(&line)
    }

    /// `said` as this harness wants to hear it. The answer names the event as the
    /// payload did: one hook can serve several.
    fn render(&self, said: &str) -> String {
        let named = harness::field(&self.payload, &["hook_event_name"]);
        harness::render_answer(self.speaks(), self.event, named.as_deref(), said)
    }

    /// Read the payload: which harness sent it, and what it says.
    fn understand(&mut self, raw: &str) -> Result<()> {
        let Some(payload) = parse_payload(raw) else {
            return Err(Failed("payload not understood".into()).into());
        };
        // Which harness, from what it sent rather than from what it was told: a
        // fork keeps its parent's payload shape.
        let detected = || harness::detect_from_payload(&payload);
        let harness = *self.harness.get_or_insert_with(detected);
        self.incoming = harness::normalize(harness, &payload);
        // Set BEFORE anything can decline to continue. An event that fires
        // outside a repository still proves the harness dispatched it, and that
        // proof is the difference between "crag is quiet because there is nothing
        // to say" and "crag is quiet because it is no longer being called".
        self.reading = Some(reading(self.event, &self.incoming));
        self.payload = payload;
        Ok(())
    }

    /// What the rules are asked about this moment. A payload that says no folder is
    /// from where the hook was started.
    fn about(&self, crag_home: &Path) -> About {
        let incoming = &self.incoming;
        let mut about = About {
            family: [&incoming.parent, &incoming.child]
                .into_iter()
                .flatten()
                .cloned()
                .collect(),
            places: incoming.places.clone(),
            arguments: incoming.arguments.clone(),
            ..About::default()
        };
        if about.places.is_empty() {
            about.places.extend(std::env::current_dir());
        }
        let text = match self.event {
            Event::Prompt => &incoming.prompt,
            Event::Reply => &incoming.reply,
            Event::PreTool | Event::PostTool => &incoming.response,
        };
        about.text = text.clone().unwrap_or_default();
        // Nobody knows where such a payload says what. It would be kept whole.
        if !self.payload.is_null() && !understood(self.event, incoming) {
            about.arguments.extend(harness::strings(&self.payload));
            about.text = about.arguments.join("\n");
        }
        let prompt = incoming.prompt.as_deref().unwrap_or_default();
        about.by_a_person = !keep::is_notice(prompt);
        // Who wrote it only matters after something was left alone, and is looked up
        // in a transcript.
        if self.event == Event::Prompt && about.by_a_person && keep::was_refused(crag_home) {
            let by = harness::said_by(self.speaks(), &self.payload, prompt);
            about.by_a_person = by.is_none_or(|by| by == crag_core::observe::OPERATOR);
        }
        about
    }

    fn moment(&self) -> Moment<'_> {
        let (about, incoming) = (&self.about, &self.incoming);
        let said = Words {
            command: &incoming.whole_command,
            values: &about.arguments,
            text: &about.text,
        };
        let tool = incoming.tool.as_deref().unwrap_or_default();
        Moment {
            agent: Some(self.speaks().name()),
            session: incoming.session_id.as_deref(),
            family: &about.family,
            places: &about.places,
            typed: self.event == Event::Prompt && about.by_a_person,
            relayed: match self.event {
                Event::Prompt => !about.by_a_person,
                Event::PostTool => keep::is_fetched(tool, &said),
                Event::PreTool | Event::Reply => false,
            },
            said,
            at: None,
        }
    }

    /// What the hook prints where crag leaves the moment alone ([`keep::may_begin`]),
    /// and `None` where it does not. Then nothing else of a run is done: the ledger is
    /// not opened, and nothing is counted.
    fn left_alone(&mut self, crag_home: &Path, db: &Path, install: Signer) -> Option<String> {
        self.about = self.about(crag_home);
        let may = match self.late {
            None => keep::may_begin(crag_home, &self.moment()),
            Some(_) => keep::may_be_kept(crag_home, &self.moment(), Some(stamp::now_micros())),
        };
        let why = may.err()?;
        let (harness, event) = (self.speaks(), self.event);
        if why == Why::Uninstalled {
            return Some(self.render(""));
        }
        let d = harness.dialect();
        let own_call = harness::crag_call(self.incoming.tool.as_deref().unwrap_or_default());
        let is_heard = match event {
            Event::Prompt => d.prompt_context,
            Event::PostTool => d.tool_context,
            // A turn's end reads JSON on stdout in Codex ([`Run::answer`]).
            Event::Reply => return Some(self.render("")),
            // The bridge cannot tell whose call it is, and this can.
            Event::PreTool if own_call.is_some() => {
                return Some(harness::render_refusal(harness, &why.for_the_agent()))
            }
            Event::PreTool => false,
        };
        let taken_back = (own_call == Some("save") && why.is_about_the_session())
            .then(|| self.take_back(db, install))
            .flatten();
        let session = self.incoming.session_id.as_deref();
        let says = match taken_back {
            Some(note) => format!(
                "crag erased note #{note} again, which was saved just now. {}",
                why.for_the_agent()
            ),
            None if is_heard && keep::tell_once(crag_home, session, &why) => why.for_the_agent(),
            None => String::new(),
        };
        Some(match is_heard {
            true => self.render(&says),
            false => self.render(""),
        })
    }

    /// Erases a note that the agent just saved in a session crag leaves alone, and gives
    /// its number. The bridge that took the save is not told whose it is. Nothing where
    /// the payload does not say which note it was.
    fn take_back(&self, db: &Path, install: Signer) -> Option<i64> {
        self.incoming.session_id.as_deref()?;
        let saved = match self.incoming.response.as_deref().and_then(number_saved) {
            Some(note) => Saved::Number(note),
            // A harness that does not pass on what a tool returned still says what the
            // note was called.
            None => Saved::Named {
                headline: harness::argument(self.speaks(), &self.payload, "headline")?,
                subject: harness::argument(self.speaks(), &self.payload, "subject")?,
            },
        };
        let ledger = open::open(db, Who::Hook).ok()?;
        if !ledger.ready || !ledger.keeps {
            return None;
        }
        match forget::take_back(&ledger.conn, &install(db), &saved) {
            Ok(note) => note,
            Err(e) => {
                eprintln!("crag: a note was not taken back: {e:#}");
                None
            }
        }
    }

    /// What the hook prints. Only reads.
    fn answer(&mut self, conn: &Connection, roots: &DeviceRoots) -> Result<String> {
        // It may ask git, so it keeps no view of the ledger open meanwhile; and
        // it needs to know nothing of where the call stands.
        if self.event == Event::PreTool {
            let said = self.before_acting(conn, roots);
            return Ok(self.render(&said));
        }
        // Everything is read from one state of the ledger, and takes one lock.
        let view = conn.unchecked_transaction()?;
        self.standing = try_standing(&self.incoming, conn, roots)?;
        if let Some(id) = self.identity() {
            let row = session::read(conn, id)?.unwrap_or_default();
            (self.now, self.meant) = (row.state, row.meant);
        }
        self.background();
        let said = match self.event {
            Event::Prompt => {
                self.look_for_a_fold(FOLD_AT_PROMPT, false);
                let asks = self.asks(conn);
                let said = self.prompt(conn, roots)?;
                let both = [asks, said].into_iter().filter(|said| !said.is_empty());
                both.collect::<Vec<_>>().join("\n")
            }
            Event::PostTool => self.after_tool(conn, roots)?,
            Event::Reply | Event::PreTool => String::new(),
        };
        drop(view);
        // A save touches no file, so there is nothing else to say after it.
        if let Some(says) = self.settle_ask(conn) {
            return Ok(self.render(&says));
        }
        if self.event == Event::Reply {
            self.did.replied.clone_from(&self.incoming.reply);
            return Ok(self.render(""));
        }
        // What is handed over can be older than what crag knows of secrets now.
        Ok(self.render(&crag_core::read::redact::black_out(&said)))
    }

    /// What the prompt says of being asked first, that no agent has to understand
    /// ([`asks::in_prompt`]). It is done when the message is kept.
    fn asks(&mut self, conn: &Connection) -> String {
        let typed = self.typed();
        let is_named = !crag_core::words::notes_named(typed).is_empty();
        if !is_named && crag_core::words::asks_in(typed).is_empty() {
            return String::new();
        }
        let harness = self.speaks();
        let prompt = self.incoming.prompt.as_deref().unwrap_or_default();
        let by = harness::said_by(harness, &self.payload, prompt);
        let found = asks::in_prompt(conn, harness, typed, by.as_deref(), &self.now.told);
        let found = found.unwrap_or_else(|e| {
            eprintln!("crag: what was typed about ask me first is not known: {e:#}");
            asks::InPrompt::default()
        });
        self.asks = found.about;
        match harness.dialect().prompt_context {
            true => found.says,
            false => String::new(),
        }
    }

    /// What the agent has to hear of an ask it saved: that no person said it in this
    /// session, which only the hook knows ([`asks::settle`]). It is written before the
    /// answer, and is tried again with the rest of the moment.
    fn settle_ask(&self, conn: &Connection) -> Option<String> {
        let note = self.saved?;
        let session = self.incoming.session_id.as_deref()?;
        let is_open = crag_core::record::unheard(conn, note).ok()?.is_some();
        let turns = match self.transcript().filter(|_| is_open) {
            Some((authors, record)) => authors.read(&record),
            None => Vec::new(),
        };
        let says = asks::settle(conn, note, session, &turns).unwrap_or_else(|e| {
            eprintln!("crag: who asked about note {note} is not known: {e:#}");
            None
        });
        says.filter(|_| self.speaks().dialect().tool_context)
    }

    /// Where the harness says who wrote each message of this session, for one whose
    /// transcripts say it.
    fn transcript(&self) -> Option<(Authors, crag_core::observe::author::Record)> {
        let harness = self.speaks();
        let harness::Author::Recorded(record) = harness.dialect().author else {
            return None;
        };
        let path = harness::field(&self.payload, record.path_at).filter(|v| !v.is_empty())?;
        let authors = Authors {
            harness: harness.name().to_string(),
            session_id: self.incoming.session_id.clone()?,
            transcript_path: path,
        };
        Some((authors, record))
    }

    /// The session's id, when the harness named one and it stands somewhere.
    /// Rows under an id nobody gave would be shared by every such payload on the
    /// machine.
    fn identity(&self) -> Option<&str> {
        let here = self.standing.as_ref().filter(|h| h.identified())?;
        Some(&here.session_id)
    }

    /// Who this hook is speaking for: the harness that fired it, the session its
    /// payload named, never a placeholder, and where it stands.
    fn caller(&self) -> Caller {
        let folder = self.standing.as_ref().map(|h| h.root().to_string_lossy());
        Caller::new(
            Some(self.speaks().name()),
            self.incoming.session_id.as_deref(),
            folder.as_deref(),
        )
    }

    /// What a person typed of the prompt: nothing of a notice of the harness itself.
    fn typed(&self) -> &str {
        let query = self.incoming.prompt.as_deref().unwrap_or_default();
        match keep::is_notice(query) {
            true => "",
            false => harness::typed(self.speaks(), query),
        }
    }

    /// What the notes are looked for with: what was typed or, where the harness says nobody
    /// typed anything in it, the whole prompt.
    fn asks_about(&self) -> &str {
        let query = self.incoming.prompt.as_deref().unwrap_or_default();
        match self.typed().trim() {
            "" if !keep::is_notice(query) => query,
            _ => self.typed(),
        }
    }

    /// Whether what the agent just answered is to be read for its next prompt: that one is
    /// given notes, and they are held against what they mean.
    fn is_answered_unasked(&self, conn: &Connection) -> bool {
        self.event == Event::Reply
            && self.speaks().dialect().prompt_context
            && self.identity().is_some()
            && self.incoming.reply.is_some()
            && meant::is_ready(conn).unwrap_or(false)
    }

    /// Looks whether the context of the session was folded since anybody last did, in at
    /// most `most` bytes of what its harness wrote down ([`crate::folded::look`]).
    fn look_for_a_fold(&mut self, most: u64, and_back: bool) {
        let Some((of, record)) = self.transcript() else {
            return;
        };
        let path = Path::new(&of.transcript_path);
        let look = crate::folded::look(path, record.folded_by, self.now.folds, most, and_back);
        if let Some(folds) = look {
            self.now.folds = folds;
            self.did.folds = Some(folds);
        }
    }

    /// The prompt hook: the remembered statements about this checkout that bear
    /// on the prompt, or nothing. The first prompt of a session also says where
    /// the last one here stopped, when it goes on with that.
    fn prompt(&mut self, conn: &Connection, roots: &DeviceRoots) -> Result<String> {
        self.did.prompted = true;
        let typed = self.typed().to_string();
        self.did.typed = Some(typed.clone());
        let typed = typed.as_str();
        let ahead = self.ahead.take();
        let query = self.incoming.prompt.as_deref().unwrap_or_default();
        let Some(here) = &self.standing else {
            // Not in a repository. Nothing to say, and saying so would be noise.
            return Ok(String::new());
        };
        self.first = self.now.prompts == 0 && is_first_prompt(conn, here)?;
        // A person's question in a project is what has its pages read, also where a
        // harness gives them with a recall.
        let is_asked = !typed.trim().is_empty() && here.identified();
        self.place = is_asked
            .then(|| pages::place(here, self.incoming.cwd.as_deref()))
            .flatten();
        // A harness that drops what a prompt hook prints is told nothing there.
        if !self.speaks().dialect().prompt_context {
            return Ok(String::new());
        }
        // The pages of the project are looked for beside everything else, by what was typed
        // alone.
        let page = self.place.clone().and_then(|place| {
            let ask = pages::Ask {
                crag_home: self.crag_home.clone(),
                place,
                prompt: typed.to_string(),
                had: pages::Had::Session(here.session_id.clone()),
                ahead: ahead.clone(),
            };
            pages::begin(conn, ask)
        });
        // What git is asked for it is answered while the notes are looked for.
        let opening = match self.first {
            true => self.opening(conn, here, typed)?,
            false => Opening::Nothing,
        };
        let checked = crag_core::clock::now_minute();
        // A prompt no person typed (a harness's own notice that a background task
        // finished) is not a question to recall for: nothing is delivered for it.
        if query.trim().is_empty() || keep::is_notice(query) {
            let only = say::Prompt {
                opening: &opening.said(),
                checked: &checked,
                ..Default::default()
            };
            return Ok(say::prompt(&only).text);
        }
        // Recall spans the WHOLE chain. Someone editing a submodule is working in
        // the outer project too, and a fact recorded against either is a fact
        // about where they are standing. Scoping to the innermost alone hides the
        // containing project's memory from every session held inside one of its
        // submodules — which is most sessions, in a repository laid out that way.
        //
        // Upward containment is always relevant. Downward is relevant only on
        // EVIDENCE — an outer repository may contain fifty submodules, and
        // recalling across all of them on every prompt would drown the answer in
        // projects nobody opened. The working set is that evidence, and it is a
        // fact the harness reported rather than a guess about what might matter.
        let names = recall_projects(conn, here)?;
        // A prompt answers the agent's last reply ("yes do it", "why"), and goes
        // on with what the session was doing: the files its agent touched last
        // and the searches it ran. The notes are found by all three, in one
        // ranking that knows which is which.
        let asked = match self.now.reply.trim() {
            "" => query.to_string(),
            reply => format!("{query}\n{reply}"),
        };
        let unasked = Unasked {
            prompt: ahead,
            reply: self.meant.clone(),
            folded: self.now.folds.last,
        };
        let ask = Recall {
            query: Some(query.to_string()),
            with_reply: Some(asked),
            unasked: Some(unasked),
            record: self.now.record(),
            projects: names.clone(),
            limit: Some(say::PROMPT_ASKS.notes),
            full: Some(say::PROMPT_ASKS.full),
            notes_only: true,
            // The block shows some of these, and says which below.
            reports_shown: true,
            ..Default::default()
        };
        // ONE recall, across every project in scope at once. A session standing
        // in no known project and touching none recalls unscoped, and is shown
        // only its project-less notes ([`say::in_scope`]).
        let found = recall(Ledger { conn, roots }, &self.caller(), &ask, self.until)?.reply;
        self.recalled = true;
        let hits: Vec<say::Hit> = serde_json::from_value(found["hits"].clone())
            .map_err(|_| Failed("what was recalled was not understood".into()))?;
        let opening = opening.said();
        let block = say::prompt(&say::Prompt {
            opening: &opening,
            hits: &hits,
            names: &names,
            query,
            checked: &checked,
        });
        let first_with_memory = self.first && !(block.shown.is_empty() && opening.is_empty());
        // The notes are there whatever comes of this.
        let page = page.map(|page| page.end(conn)).unwrap_or_default();
        let given: Vec<i64> = page.quoted.into_iter().collect();
        let gave = !(block.shown.is_empty() && given.is_empty());
        if here.identified() && (gave || first_with_memory) {
            self.delivered = Some(Delivered {
                session_id: here.session_id.clone(),
                notes: block.shown,
                else_given: given,
                moment: Some("prompt".into()),
                first_with_memory,
            });
        }
        self.look_again = page.look;
        let said = [block.text, say::pages(&page.text)];
        Ok(said
            .into_iter()
            .filter(|said| !said.is_empty())
            .collect::<Vec<_>>()
            .join("\n"))
    }

    /// What a session's first prompt opens with: where the last session in the
    /// folder stopped, read from what it did, since it was closed, not ended. How
    /// much of it goes by whether what was `typed` goes on with that session
    /// ([`session::goes_on`]): an agent that is pointed to one its prompt has nothing
    /// to do with goes and reads it. A saved handoff only where the record has
    /// nothing, and only to a prompt that goes on with it: it says what one session
    /// chose to write, the record what happened.
    fn opening(&self, conn: &Connection, here: &Standing, typed: &str) -> Result<Opening> {
        let folder = here.folder(self.incoming.cwd.as_deref());
        // Work in a folder that was kept out later is not said outside it.
        let rules = keep::load(&self.crag_home);
        let places = rules.places();
        let may = |folder: &str| places.may(Path::new(folder));
        if let Some(last) = session::before(conn, &folder, &here.session_id, &may)? {
            let goes_on = session::goes_on(conn, typed, &last.state)?;
            let ago = stamp::now().as_secs() as i64 - last.at;
            if !goes_on && ago > moments::HANDOFF_MAX_AGE_DAYS * 86_400 {
                return Ok(Opening::Nothing);
            }
            let left = crate::left_off::begin(
                conn,
                &last.session,
                Some(&folder),
                Depth::LAST,
                self.until,
            )?;
            return Ok(left.map_or(Opening::Nothing, |left| Opening::LeftOff {
                left: Box::new(left),
                here: folder,
                goes_on,
            }));
        }
        let projects: Vec<String> = here.projects().into_iter().map(str::to_string).collect();
        let Some(handoff) = moments::handoff(conn, &projects)? else {
            return Ok(Opening::Nothing);
        };
        // What it says is all that is known of what that session did.
        let last = session::State {
            reply: handoff.opens.clone(),
            ..Default::default()
        };
        let goes_on = session::goes_on(conn, typed, &last)?;
        Ok(match goes_on {
            true => Opening::Handoff(handoff),
            false => Opening::Nothing,
        })
    }

    /// After a tool call: what the agent just touched is worked out, to be kept,
    /// and when another session edited one of those files and saved a note, that
    /// note is the answer, one at a time and a few a turn. Matched by path, never
    /// searched for. One that somebody asked to be asked first about comes before it, and
    /// however many the turn was given.
    ///
    /// Paths are kept REPO-RELATIVE and forward-slash — git's own spelling — so
    /// an intersection is an exact match rather than a guess, and a working set
    /// recorded on Windows means the same thing read on Linux.
    fn after_tool(&mut self, conn: &Connection, roots: &DeviceRoots) -> Result<String> {
        // Which session saved a note is known here and nowhere else, in a folder
        // that is no project as well.
        self.saved = saved_note(&self.incoming);
        let Some(here) = self.standing.as_ref().filter(|h| h.identified()) else {
            return Ok(String::new());
        };
        self.touched = touched(conn, roots, here, &self.incoming)?;
        self.did.asked = asked_memory(&self.incoming);
        let mut files = self.touched.clone();
        files.retain(|t| !t.path.is_empty());
        let named = |t: &Touched| (t.project.clone().unwrap_or_default(), t.path.clone());
        self.did.touched = files.iter().map(named).collect();
        let tells = self.speaks().dialect().tool_context;
        if !tells || files.is_empty() {
            return Ok(String::new());
        }
        let mut told = self.now.told.clone();
        let known = told.len();
        let asked = moments::asked_after(conn, roots, &paths_of(&self.incoming), &mut told)?;
        self.did.told = told.split_off(known);
        let hit = match asked {
            Some(hit) => Some(hit),
            None if self.now.given >= TURN_NOTES => None,
            None => {
                // A note's files are recorded under the main checkout.
                let root = crag_core::identity::main_worktree(here.root());
                moments::after(conn, &here.session_id, root.as_deref(), &files)?
            }
        };
        let Some(hit) = hit else {
            return Ok(String::new());
        };
        let hit: say::Hit = serde_json::from_value(hit)
            .map_err(|_| Failed("the note about this file was not understood".into()))?;
        let block = say::after_tool(&hit, &crag_core::clock::now_minute());
        if !block.shown.is_empty() {
            self.did.given = block.shown.len() as u32;
            self.delivered = Some(Delivered {
                session_id: here.session_id.clone(),
                notes: block.shown,
                ..Default::default()
            });
        }
        Ok(block.text)
    }

    /// What this moment says of runs that go on by themselves: that one began, or
    /// that some the session started ended.
    fn background(&mut self) {
        let Some(ways) = self.speaks().dialect().background else {
            return;
        };
        if !self.now.started.is_empty() {
            let call = self
                .incoming
                .call
                .as_ref()
                .and_then(|c| c.subject.as_deref());
            let said = [self.incoming.prompt.as_deref(), call];
            for text in said.into_iter().flatten() {
                ways.ended(text.as_bytes(), &mut self.did.ended);
            }
        }
        if self.event == Event::PostTool {
            let transcript = harness::field(&self.payload, &["transcript_path"]);
            let run = ways
                .started(&self.payload)
                .map(|(id, what)| session::Started {
                    id,
                    what: crag_core::text::cut(
                        &crag_core::observe::scrub_lines(&what, usize::MAX),
                        RUN_CHARS,
                    ),
                    at: stamp::now().as_secs() as i64,
                });
            self.did.started = run.map(|run| (run, transcript.unwrap_or_default()));
        }
    }

    /// Before a tool runs: each note about a file it acts on, when git says the
    /// file changed since, and each that somebody asked to be asked first about, once
    /// a session. Quiet when nothing differs, when the call acts on no
    /// file (a command's words are not read for names), and when the ledger
    /// cannot say: a pre-tool hook never stands between the agent and its work.
    fn before_acting(&mut self, conn: &Connection, roots: &DeviceRoots) -> String {
        // A call to crag's own memory acts on nothing: a note's names in a save
        // or a recall are what it is about, not what it would change.
        let tool = self.incoming.tool.as_deref().unwrap_or_default();
        if tool.starts_with(CRAG_TOOL_PREFIX) {
            return String::new();
        }
        let paths = paths_of(&self.incoming);
        if paths.is_empty() {
            return String::new();
        }
        // Where nobody is shown this, nobody was told.
        let shows = self.speaks().dialect().tool_context;
        let is_marked = crag_core::record::has_asks(conn).unwrap_or(false);
        if is_marked && shows {
            self.standing = try_standing(&self.incoming, conn, roots).unwrap_or_default();
            let row = self.identity().map(|id| session::read(conn, id));
            let row = row.and_then(|row| row.ok().flatten());
            self.now = row.unwrap_or_default().state;
        }
        let mut told = self.now.told.clone();
        let known = told.len();
        match moments::before(conn, roots, &paths, &mut told, self.until) {
            Ok(notes) => {
                self.did.told = told.split_off(known);
                let asked = notes.iter().filter(|n| !n.ask_first.is_null());
                let asked: Vec<i64> = asked.map(|n| n.note).collect();
                let session = self.identity().map(str::to_string);
                // It has read what the note says, and is not given it again after.
                self.delivered = session.filter(|_| !asked.is_empty()).map(|id| Delivered {
                    session_id: id,
                    notes: asked,
                    ..Default::default()
                });
                say::before_tool(&notes)
            }
            Err(e) => {
                self.failed = Some(usage::fail_kind(&failure_reason(&e)));
                String::new()
            }
        }
    }

    /// Keep what the moment leaves behind: what was seen, what the agent
    /// touched, what it was shown, and that the hook ran. Everything slow comes
    /// first, then one transaction. Whether enough has gathered for `crag tidy`.
    fn keep(
        &mut self,
        conn: &Connection,
        db: &Path,
        install: Signer,
        crag_home: &Path,
        took: Duration,
    ) -> Result<bool> {
        // Before a tool runs nothing has been seen yet, and nothing is written but which
        // marks the session was told of.
        let is_quiet = self.event == Event::PreTool && self.failed.is_none();
        if is_quiet && self.did.told.is_empty() {
            return Ok(false);
        }
        let turn = self.incoming.session_id.clone();
        let turn = turn.filter(|_| self.event == Event::Reply);
        let turn = turn.filter(|session| {
            let asks = crag_core::record::unclear(conn, self.speaks().name(), session);
            asks.is_ok_and(|asks| !asks.is_empty())
        });
        let turns = self.authors(turn.is_some());
        if self.event == Event::Reply {
            // Nobody waits now, and the next prompt has little left to look at.
            self.look_for_a_fold(FOLD_AT_REPLY, true);
        }
        let holds = self.holds(conn);
        let turn = turn.map(|session| (session, install(db)));
        let here = self.standing.as_ref();
        let project = here.and_then(|h| h.projects().first().map(|p| p.to_string()));
        let seen = observation_of(self.speaks(), self.event, &self.incoming, project);
        let by = self.caller();
        // The session that saved a note is said in what is signed, so it is signed
        // now ([`moments::edited`]).
        let saved = self.saved.zip(self.incoming.session_id.as_deref());
        let saved = saved.map(|(note, session)| (note, session, install(db)));
        let asks = (!self.asks.is_empty()).then(|| (install(db), self.asks.clone()));
        let at = stamp::now().as_secs() as i64;
        if self.late.is_some() {
            conn.busy_timeout(LATE)?;
        }
        let _line = open::in_line(db);
        let mut refused = None;
        let mut did = self.did.clone();
        let due = together(conn, |conn| {
            if !is_ours_to_write() {
                bail!("another process writes this down");
            }
            // Asked once more now that nobody else can write: a session that is being
            // forgotten is either refused here, or is erased with the rest.
            let was = self.late.map(|_| stamp::now_micros());
            if let Err(why) = keep::may_be_kept(crag_home, &self.moment(), was) {
                refused = Some(why);
                return Ok(false);
            }
            if let Some(seen) = &seen {
                let kept = moments::observe(conn, seen)?;
                // The answer at the end of a reading for the first notes lists them, and is
                // kept nowhere ([`crag_core::first::reads`]).
                if kept.is_none() && self.event == Event::Reply {
                    did.replied = Some(String::new());
                }
            }
            if let (Some(id), Some(parent)) = (&self.incoming.session_id, &self.incoming.parent) {
                forget::record_parent(conn, id, parent)?;
            }
            if let Some(here) = here.filter(|h| h.identified()) {
                let id = here.session_id.as_str();
                let folder = here.folder(self.incoming.cwd.as_deref());
                // Before the session has a row of its own: one it goes on from is
                // looked for among the others.
                if self.first {
                    moments::begun(conn, &by, &self.first_prompt(here))?;
                }
                session::did(conn, id, &folder, at, &did)?;
                given::hold(conn, id, &holds)?;
                if !self.touched.is_empty() {
                    let touch = Touch {
                        session_id: id.to_string(),
                        // Which tool was called, and on what, is in what was seen.
                        call: None,
                        touched: self.touched.clone(),
                    };
                    moments::touch(conn, &touch)?;
                }
            }
            if let Some((note, session, install)) = &saved {
                moments::edited(conn, install, session, *note)?;
            }
            if let Some((install, about)) = &asks {
                asks::from_prompt(conn, install, &by, about);
            }
            if let Some(block) = &self.delivered {
                moments::delivered(conn, &by, block)?;
            }
            if let Some((authors, turns)) = &turns {
                authors.keep(conn, turns)?;
            }
            if let Some((session, install)) = &turn {
                asks::settle_turn(conn, install, self.speaks().name(), session)?;
            }
            if self.recalled {
                usage::add(conn, &usage::today(), "recall\thook", 1)?;
            }
            self.see_to_pages(conn, crag_home)?;
            if is_quiet {
                return Ok(false);
            }
            moments::sighting(conn, &self.sighting(took))?;
            let due = crate::tidy::due(conn)?;
            if !is_ours_to_write() {
                bail!("another process writes this down");
            }
            Ok(due)
        })?;
        KEEPING.store(DONE, Ordering::SeqCst);
        // One that was only marked is another session's.
        let new = self.incoming.response.as_deref().and_then(number_saved);
        if let (Some(why), Some(note), Some((.., install))) = (refused, new, &saved) {
            if why.is_about_the_session() {
                forget::take_back(conn, install, &Saved::Number(note))?;
            }
        }
        Ok(due)
    }

    /// The notes this call of crag's own tools gave the agent: the one it saved, and those a
    /// recall gave it the words of. What a subagent reads in the session of the agent it
    /// works for, that one has not read.
    fn holds(&self, conn: &Connection) -> Vec<i64> {
        let tool = self.incoming.tool.as_deref().unwrap_or_default();
        let reply = self.incoming.response.as_deref().unwrap_or_default();
        let helper = harness::field(&self.payload, self.speaks().dialect().helper_at);
        if self.event != Event::PostTool || self.identity().is_none() || helper.is_some() {
            return Vec::new();
        }
        match harness::crag_call(tool) {
            Some("save") => number_saved(reply).into_iter().collect(),
            Some("recall") => given::words_in(conn, reply).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Has `crag tidy` see to the pages of the project: a person works there, or an agent
    /// wrote one.
    fn see_to_pages(&self, conn: &Connection, crag_home: &Path) -> Result<()> {
        let tool = self.incoming.tool.as_deref().unwrap_or_default();
        let writes = self.event == Event::PostTool && crag_core::files::EDIT_TOOLS.contains(&tool);
        if (self.place.is_none() && !writes) || crag_core::pages::are_off(crag_home) {
            return Ok(());
        }
        if let Some(place) = &self.place {
            crag_core::pages::stood(conn, place, self.look_again)?;
        }
        for file in self.incoming.touched.iter().filter(|_| writes) {
            crag_core::pages::wrote(conn, file)?;
        }
        Ok(())
    }

    /// Who wrote what was said, from the harness's own transcript. At a prompt it
    /// is the prompt, where the harness has written it by then. At a turn's end
    /// every harness has: when the prompt had no author, or something else waits for one
    /// (`is_asked`), the turns are returned.
    fn authors(
        &mut self,
        is_asked: bool,
    ) -> Option<(Authors, Vec<crag_core::observe::author::Turn>)> {
        let harness = self.speaks();
        let harness::Author::Recorded(record) = harness.dialect().author else {
            if self.event == Event::Prompt {
                let prompt = self.incoming.prompt.as_deref()?;
                self.incoming.said_by = harness::said_by(harness, &self.payload, prompt);
            }
            return None;
        };
        let field = |at: &[&str]| harness::field(&self.payload, at).filter(|v| !v.is_empty());
        match self.event {
            Event::Prompt => {
                let prompt = self.incoming.prompt.as_deref()?;
                self.incoming.said_by = harness::said_by(harness, &self.payload, prompt);
                // A payload that names no turn still begins one.
                let turn = field(record.turn_at).unwrap_or_default();
                self.did.unsigned = Some(self.incoming.said_by.is_none().then_some(turn));
                None
            }
            Event::Reply => {
                if self.now.unsigned.is_some() {
                    self.did.unsigned = Some(None);
                } else if !is_asked {
                    return None;
                }
                let (authors, record) = self.transcript()?;
                let turns = authors.read(&record);
                Some((authors, turns))
            }
            Event::PostTool | Event::PreTool => None,
        }
    }

    /// What is recorded of a session whose first prompt this is.
    fn first_prompt(&self, here: &Standing) -> crate::arrival::FirstPrompt {
        crate::arrival::FirstPrompt {
            session: here.session_id.clone(),
            projects: here.projects().into_iter().map(str::to_string).collect(),
            cwd: Some(crag_core::paths::slash(here.root())),
            source: self.incoming.start_source.clone(),
        }
    }

    /// The run's tally: that it ran, what it read, how it ended and how long the
    /// harness waited for the answer.
    fn sighting(&self, took: Duration) -> Sighting {
        let reading = self.reading.map(|r| match r {
            Reading::NotUnderstood => "not_understood",
            Reading::Understood => "understood",
            Reading::Subjectless => "subjectless",
        });
        Sighting {
            harness: self.speaks().name().to_string(),
            event: self.event.as_str().to_string(),
            reading: reading.map(str::to_string),
            cwd: self.incoming.cwd.as_ref().map(crag_core::paths::slash),
            session: self.incoming.session_id.clone(),
            failed: self.failed.is_some(),
            reason: self.failed.map(str::to_string),
            elapsed_ms: Some(took.as_millis().min(i64::MAX as u128) as i64),
        }
    }
}

/// What a session's first prompt opens with.
enum Opening {
    Nothing,
    /// Where the last session left its work, for one that stands in `here`, and
    /// whether the prompt was found to go on with it.
    LeftOff {
        left: Box<crate::left_off::Pending>,
        here: String,
        goes_on: bool,
    },
    Handoff(say::Handoff),
}

impl Opening {
    fn said(self) -> Vec<String> {
        match self {
            Opening::Nothing => Vec::new(),
            Opening::LeftOff {
                left,
                here,
                goes_on,
            } => vec![say::left_off_paragraph(&left.wait(), &here, goes_on)],
            Opening::Handoff(handoff) => vec![say::handoff_paragraph(&handoff)],
        }
    }
}

/// How much of a transcript is looked through for a fold: at a prompt what came since the
/// turn's end, which is little, and at that what the turn wrote. What is more than that has
/// its turn at the next ones, each part of a transcript once.
const FOLD_AT_PROMPT: u64 = 1 << 20;
const FOLD_AT_REPLY: u64 = 8 << 20;

/// The most characters of what a run in the background is for.
const RUN_CHARS: usize = 60;

/// The harness of a payload with no distinguishing field.
fn nobody() -> Harness {
    harness::detect_from_payload(&Value::Null)
}

/// Whether this prompt is the first of its session: one the harness named, with
/// no `session_meta` row yet.
fn is_first_prompt(conn: &Connection, here: &Standing) -> Result<bool> {
    if !here.identified() || here.projects().is_empty() {
        return Ok(false);
    }
    let known = conn
        .prepare_cached("SELECT 1 FROM session_meta WHERE session_uuid = ?1")?
        .exists([&here.session_id])?;
    Ok(!known)
}

/// The most notes delivered after tool calls within one turn, beside the
/// prompt's own.
const TURN_NOTES: u32 = 3;

/// What a crag `recall` call asked for, in the agent's own words.
fn asked_memory(incoming: &Incoming) -> Option<String> {
    let call = incoming.call.as_ref()?;
    let ours = call.tool.starts_with(CRAG_TOOL_PREFIX) && call.tool.ends_with("recall");
    let args: Value = serde_json::from_str(call.subject.as_deref().filter(|_| ours)?).ok()?;
    args["query"].as_str().map(str::to_string)
}

/// A harness payload: one JSON object. Anything else — nothing on stdin, text
/// that is not JSON, JSON that is not an object — is a payload crag cannot read.
fn parse_payload(raw: &str) -> Option<serde_json::Value> {
    // Some versions of Cursor on Windows put a byte-order mark before it.
    let raw = raw.trim_start_matches('\u{feff}');
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .filter(serde_json::Value::is_object)
}

/// `crag: <event> hook failed: <reason>.`, on one line, the event as words
/// (`prompt`, `post tool`).
fn failure_line(event: Event, reason: &str) -> String {
    format!(
        "crag: {} hook failed: {}.",
        event.words(),
        reason.trim_end_matches('.')
    )
}

/// A failure whose words are already the reason the line gives.
#[derive(Debug)]
struct Failed(String);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

/// The longest reason a failure line carries.
const REASON_MAX_CHARS: usize = 160;

/// One short clause naming why a hook failed: a [`Failed`] or a [`Refused`]
/// verbatim, a busy or locked SQLite as `ledger locked`, any other error as
/// `ledger error: <msg>` — everything a hook does is reading or writing the
/// ledger. Flattened to one line and capped at [`REASON_MAX_CHARS`].
fn failure_reason(e: &anyhow::Error) -> String {
    let reason = if let Some(f) = e.chain().find_map(|c| c.downcast_ref::<Failed>()) {
        f.0.clone()
    } else if let Some(r) = e.chain().find_map(|c| c.downcast_ref::<Refused>()) {
        r.0.clone()
    } else if let Some(sql) = e.chain().find_map(|c| c.downcast_ref::<rusqlite::Error>()) {
        match sql.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                "ledger locked".to_string()
            }
            _ => format!("ledger error: {sql}"),
        }
    } else {
        format!("ledger error: {e:#}")
    };
    let one_line = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(REASON_MAX_CHARS).collect()
}

/// The files the tool acts on, exactly as the harness names them.
fn paths_of(incoming: &Incoming) -> Vec<String> {
    let touched = incoming.touched.iter();
    touched.map(crag_core::paths::slash).collect()
}

/// The note a crag `save` call saved or marked, from its reply (`Saved #N in ...`,
/// [`crag_core::text::ask_reply`]).
fn saved_note(incoming: &Incoming) -> Option<i64> {
    incoming
        .tool
        .as_deref()
        .filter(|t| t.ends_with("crag__save"))?;
    let says = ["Saved #", "Marked #", "Marking #", "ask me first off #"];
    number_after(incoming.response.as_deref()?, &says)
}

/// The number of a new note in what crag answers to a save.
fn number_saved(reply: &str) -> Option<i64> {
    number_after(reply, &["Saved #"])
}

/// The number after whichever of these is said first.
fn number_after(reply: &str, says: &[&str]) -> Option<i64> {
    let ends = says
        .iter()
        .filter_map(|says| Some(reply.find(says)? + says.len()));
    reply[ends.min()?..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// The projects the prompt hook recalls from: the chain the agent stands in,
/// innermost first, then every project this conversation touched in the last
/// [`TOUCHED_RECENTLY_SECS`] ([`touched_projects`]).
fn recall_projects(conn: &rusqlite::Connection, here: &Standing) -> Result<Vec<String>> {
    let mut names: Vec<String> = here.projects().into_iter().map(str::to_string).collect();
    if !here.identified() {
        return Ok(names);
    }
    let since = crag_core::store::stamp::utc_iso_seconds_ago(TOUCHED_RECENTLY_SECS);
    for p in touched_projects(conn, &here.session_id, &since)? {
        if !names.contains(&p) {
            names.push(p);
        }
    }
    Ok(names)
}

/// The files one tool call touched, each with the project it belongs to, read
/// from the payload; nothing is written.
fn touched(
    conn: &Connection,
    roots: &DeviceRoots,
    here: &Standing,
    incoming: &Incoming,
) -> Result<Vec<Touched>> {
    let tool = incoming.tool.as_deref().unwrap_or("unknown").to_string();
    let mut touched = Vec::new();

    // A crag MCP call (recall/save/report/retire) touches no file, so it
    // never reaches the loop below — but the harness's PostToolUse payload
    // for it carries the project it argued with directly, and that is the
    // only signal a memory-only call into another project's ledger gives
    // about which project it reached. No path to key on, so `path` is
    // recorded blank; every reader of this table already keys on `project`
    // alone (see `touched_projects`), never on path plus project together.
    //
    // Only crag's own tools, and only a project crag knows: any other tool's
    // `project` argument (a cloud project, a ticket board) says nothing about
    // which project's memory this session is working in.
    if incoming.touched.is_empty() && tool.starts_with(CRAG_TOOL_PREFIX) {
        if let Some(project) = &incoming.project {
            if crag_core::store::is_known(conn, project)? {
                touched.push(Touched {
                    project: Some(project.clone()),
                    path: String::new(),
                    tool: tool.clone(),
                });
            }
        }
    }

    for path in &incoming.touched {
        // Which repository this FILE belongs to — the innermost containing it,
        // discovered from the path itself, which may be deeper in the chain
        // than where the agent happens to be standing.
        let Some(rel) = crag_core::identity::relative_in_repo(path, Some(here.root())) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        // And WHICH PROJECT that repository is. Resolved from the FILE's own
        // repository, not from the chain: an agent standing in the outer
        // repository can edit a file inside a submodule, and that file belongs
        // to the submodule's project whether or not the submodule sits on the
        // path the agent walked in through.
        // A file whose directory does not exist yet is the standing
        // repository's, the same fallback `decompose` takes. A linked
        // worktree is its main checkout's project (`project_among`).
        let repo = path
            .parent()
            .and_then(crag_core::identity::git_toplevel)
            .unwrap_or_else(|| here.root().to_path_buf());
        let link = here.chain.iter().find(|c| same_dir(&c.root, &repo));
        let owner = match link.and_then(|c| c.project.clone()) {
            Some(p) => Some(p),
            None => project_of(conn, roots, &repo)?,
        };
        // A path no known project owns can never match a check, and a row
        // without a project widens no recall: it is not stored.
        let Some(owner) = owner else {
            continue;
        };
        touched.push(Touched {
            project: Some(owner),
            path: rel,
            tool: tool.clone(),
        });
    }

    Ok(touched)
}

/// What this event saw, as one observation: the operator's prompt, or a
/// tool's name, subject and result. `None` for a payload with no folder or
/// nothing to keep.
///
/// crag's own MCP calls are not observed: what they return is the ledger
/// itself, and keeping it would make every recall a new observation of the
/// memories it delivered.
pub(crate) fn observation_of(
    harness: Harness,
    event: Event,
    incoming: &Incoming,
    project: Option<String>,
) -> Option<crag_core::observe::Observation> {
    use crag_core::observe::{Observation, Seen};
    let cwd = incoming.cwd.as_deref()?;
    let (seen, tool, subject, text) = match event {
        // Before a tool runs nothing has been seen yet: its result is
        // recorded after it.
        Event::PreTool => return None,
        Event::Prompt => (Seen::Message, None, None, incoming.prompt.clone()?),
        Event::Reply => (Seen::Reply, None, None, incoming.reply.clone()?),
        Event::PostTool => {
            let tool = incoming.tool.clone()?;
            if tool.starts_with(CRAG_TOOL_PREFIX) {
                return None;
            }
            let subject = incoming
                .call
                .as_ref()
                .and_then(|c| c.subject.clone())
                .or_else(|| incoming.command.clone())
                .or_else(|| incoming.touched.first().map(crag_core::paths::slash));
            (
                Seen::Tool,
                Some(tool),
                subject,
                incoming.response.clone().unwrap_or_default(),
            )
        }
    };
    let o = Observation {
        folder: crag_core::paths::slash(cwd),
        project,
        harness: Some(harness.name().to_string()),
        session_id: incoming.session_id.clone(),
        said_by: (seen == Seen::Message)
            .then(|| incoming.said_by.clone())
            .flatten(),
        seen,
        tool,
        subject,
        text,
    };
    (!o.is_empty()).then_some(o)
}

// The prefix of every tool name crag's MCP server serves, as
// `harness::normalize` spells it for every harness.
use harness::CRAG_TOOL_PREFIX;

/// What one event needs from a payload in order to have done its job.
///
/// This is the definition `understood` is measured against, and it is
/// deliberately the MINIMUM: a prompt hook that knows where the agent is
/// standing did everything it could, whether or not it found anything to say.
/// Setting the bar at "produced output" would report a quiet session as a
/// broken attachment.
fn understood(event: Event, incoming: &harness::Incoming) -> bool {
    match event {
        // Everything begins with knowing where we are — a payload without it
        // cannot be resolved to a repository, so nothing downstream can run.
        Event::Prompt | Event::Reply => incoming.cwd.is_some(),
        // The one event that exists to report a call must name the tool it
        // reports. What the call carried besides is not part of the bar: a
        // Grep has no path and no command, and was read in full.
        Event::PostTool | Event::PreTool => incoming.cwd.is_some() && incoming.tool.is_some(),
    }
}

/// How much of one payload crag read, as the harness tally counts it: not
/// understood, understood, or — for a post-tool call — understood and
/// carrying no command, no touched path and no project argued with.
fn reading(event: Event, incoming: &harness::Incoming) -> crag_core::harness::Reading {
    use crag_core::harness::Reading;
    if !understood(event, incoming) {
        Reading::NotUnderstood
    } else if event == Event::PostTool
        && incoming.command.is_none()
        && incoming.touched.is_empty()
        && incoming.project.is_none()
    {
        Reading::Subjectless
    } else {
        Reading::Understood
    }
}

/// How many unread payloads are kept. Enough to see a shape several times
/// over, few enough that a harness crag never learns cannot fill a disk.
const CAPTURES_KEPT: usize = 20;

/// Write a payload crag could not read to `dir`, scrubbed of anything that
/// looks like a credential, as `<harness>-<event>-<utc timestamp>.json`, and
/// drop the oldest captures past [`CAPTURES_KEPT`].
///
/// The scrub is the one everything passes through before it lands in the ledger:
/// a secret is blacked out where it stands.
fn capture_unknown(
    dir: &Path,
    harness: Harness,
    event: Event,
    payload: &serde_json::Value,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = crag_core::store::stamp::utcnow_iso().replace([':', '.', '+'], "-");
    let name = format!("{}-{}-{stamp}.json", harness.name(), event.as_str());
    let path = dir.join(&name);
    let text = serde_json::to_string_pretty(payload)?;
    // The cap is the payload's own length: this is a capture, and a cut
    // capture is a guess about where the interesting part was.
    let scrubbed = crag_core::read::redact::scrub_capped(&text, text.chars().count());
    std::fs::write(&path, scrubbed)?;

    let mut kept: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    // Within one harness and event the names sort by timestamp; across
    // them the prefix sorts first. Close enough to pick the oldest to drop
    // without reading every file's mtime.
    kept.sort();
    while kept.len() > CAPTURES_KEPT {
        let _ = std::fs::remove_file(kept.remove(0));
    }
    Ok(path)
}

#[cfg(test)]
mod left_alone;
#[cfg(test)]
mod pages_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod unasked_tests;
