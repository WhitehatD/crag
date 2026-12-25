//! `crag tidy`: the work nobody waits for. It reads new notes with the encoder,
//! packs what was seen, moves an old ledger over, and sends the reports that are
//! due, a bounded piece of each at a time. A hook or a bridge starts it when
//! enough has gathered; it runs at low priority, one at a time, and ends.
//!
//! One at a time is held to by a lock on the file beside the ledger
//! ([`lock_path`]), which the system lets go of when a process dies, however it
//! dies. When that file was last written says when one last ran.

use anyhow::{Context, Result};
use crag_core::index::{self, meant, notes, seen};
use crag_core::moving::{stage, Stage};
use crag_core::record::{self, Install, Scope};
use crag_core::store::{open, stamp};
use crag_core::Deadline;
use rusqlite::{params, Connection};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// What a job works with.
pub(crate) struct Work<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) db: &'a Path,
    /// Who signs in it.
    pub(crate) install: &'a Install,
    /// The user's home folder: transcripts, and what crag keeps beside them.
    pub(crate) home: &'a Path,
    pub(crate) encoder: &'a notes::Encoder,
    pub(crate) until: Deadline,
}

/// One kind of work: its name, and a function that does one bounded piece of it
/// and says whether there is more.
pub(crate) type Job = (&'static str, fn(&Work) -> Result<bool>);

/// Everything there is to do, in the order it is done in. Each step of the
/// design puts its work behind the function named here, not in this list.
pub(crate) const JOBS: &[Job] = &[
    ("ending the old service", end_service),
    ("finishing a forget", finish_forget),
    ("reading notes", read_notes),
    ("reading what was said", read_said),
    ("packing what was seen", fold_seen),
    ("moving the ledger over", move_over),
    ("who wrote the messages", authors),
    ("which session saved a note", sessions),
    ("signing notes", sign_notes),
    ("the shared cores", sync_cores),
    ("copies an import left", left_copies),
    ("reports", reports),
    // Each of these can take a whole run, so what is quickly done comes before them.
    ("reading what the notes mean", read_meant),
    ("the pages of the projects", pages),
];

/// A forget that was cut off, by the power for one, ends here.
fn finish_forget(w: &Work) -> Result<bool> {
    if crag_core::forget::is_owed(w.conn)? {
        if let Some(why) = crag_core::forget::finish(w.conn, &w.home.join(".crag"))? {
            anyhow::bail!("{why}");
        }
    }
    Ok(false)
}

/// They can hold an agent's sign-in, and a `crag import` that was killed removed
/// none.
fn left_copies(w: &Work) -> Result<bool> {
    use crag_core::import::store::{clear_left, copies};
    // One that is running removes its own.
    let _ = clear_left(&copies(&w.home.join(".crag")));
    Ok(false)
}

/// First, so that nothing an older crag left running outlives the first run.
/// Once the ledger is packed there is none. Only on the ledger it serves: one
/// made to try something on ends nobody's memory.
fn end_service(w: &Work) -> Result<bool> {
    let its_own = crate::standing::same_dir(w.db, &crate::ledger_of(w.home));
    if its_own && stage(w.conn)? < Stage::Packed {
        crate::moving::end_service(w.home)?;
    }
    Ok(false)
}

/// Notes the encoder reads in one piece: a few seconds of one processor.
const NOTES_AT_ONCE: usize = 64;

fn read_notes(w: &Work) -> Result<bool> {
    Ok(index::read_some(w.conn, w.encoder, NOTES_AT_ONCE, index::hands())? > 0)
}

/// Notes the network reads in one piece: about a second.
const MEANT_AT_ONCE: usize = 16;

/// What the notes mean, for the prompts that are held against that. The first time that is
/// every note there is, some minutes for a few thousand, so what else gathers has its turn
/// between two pieces. What the last replies meant of sessions that are over goes.
fn read_meant(w: &Work) -> Result<bool> {
    if is_time_for(w.conn, "replies let go", HOUR)? {
        crag_core::session::let_go(w.conn, stamp::now().as_secs() as i64)?;
    }
    if !meant::waits(w.conn)? {
        return Ok(false);
    }
    gathered_meanwhile(w)?;
    Ok(meant::read_some(w.conn, MEANT_AT_ONCE, index::hands())? > 0)
}

/// What gathered while a long job was at work.
fn gathered_meanwhile(w: &Work) -> Result<()> {
    if notes::gathered(w.conn)? || seen::gathered(w.conn)? {
        read_notes(w)?;
        read_said(w)?;
        fold_seen(w)?;
    }
    Ok(())
}

fn read_said(w: &Work) -> Result<bool> {
    Ok(seen::read_some(w.conn, w.encoder, NOTES_AT_ONCE)? > 0)
}

fn fold_seen(w: &Work) -> Result<bool> {
    if !crate::moving::may_pack(w.conn, w.db)? {
        return Ok(false);
    }
    crate::moving::giving_way(|| seen::fold(w.conn, seen::WAITING))
}

fn move_over(w: &Work) -> Result<bool> {
    crate::moving::giving_way(|| crate::moving::step(w.conn, w.db, w.until))
}

/// Whether the job named `name` was ever finished on this ledger.
fn finished(conn: &Connection, name: &str) -> Result<bool> {
    let mut stmt = conn.prepare_cached("SELECT 1 FROM jobs_done WHERE name = ?1")?;
    Ok(stmt.exists([name])?)
}

fn finish(conn: &Connection, name: &str) -> Result<()> {
    conn.prepare_cached("INSERT OR IGNORE INTO jobs_done (name, done_at) VALUES (?1, ?2)")?
        .execute(params![name, stamp::utcnow_iso()])?;
    Ok(())
}

/// Give every message without an author the one its harness's records under the
/// home folder say ([`crag_core::observe::backfill`]), one harness at a time and
/// once per ledger: since then every turn's end sees to its own. A message stays
/// without one only where those records hold nothing that says.
fn authors(w: &Work) -> Result<bool> {
    for h in crate::harness::Harness::ALL {
        let job = format!("authors_from_transcripts {}", h.name());
        if finished(w.conn, &job)? {
            continue;
        }
        let (turns, _) = crate::harness::kept_turns(h, w.home);
        if !turns.is_empty() {
            crag_core::observe::backfill::authors(w.conn, h.name(), &turns, true)?;
        }
        finish(w.conn, &job)?;
        return Ok(true);
    }
    Ok(false)
}

/// Give every note saved before notes recorded their session the session that
/// saved it, as the Claude Code and Codex transcripts under the home folder show
/// it ([`crate::harness::settle_sessions`]): once per ledger, and before anything is
/// signed, since nothing can be added to a note that is.
fn sessions(w: &Work) -> Result<bool> {
    crate::harness::settle_sessions(|| w.conn, w.home)?;
    Ok(false)
}

/// The one usage report a day allows, when somebody said yes to it
/// ([`crate::telemetry::send_due`]). Looked for once an hour.
fn reports(w: &Work) -> Result<bool> {
    if is_time_for(w.conn, "reports", HOUR)? {
        let here = crate::telemetry::Here::of(w.home.to_path_buf(), w.db.to_path_buf());
        crate::telemetry::send_due(&here, stamp::now_micros());
    }
    Ok(false)
}

/// A few pages of the projects somebody works in, read so that a prompt finds the one it
/// is about ([`crag_core::pages`]). What else gathers meanwhile has its turn between two
/// pieces, as this may go on for a whole run. Nothing in a pause.
fn pages(w: &Work) -> Result<bool> {
    let crag_home = w.home.join(".crag");
    if crag_core::pages::are_off(&crag_home) {
        crag_core::pages::clear(w.conn)?;
        return Ok(false);
    }
    let rules = crag_core::keep::load(&crag_home);
    if rules.runs().is_err() {
        return Ok(false);
    }
    gathered_meanwhile(w)?;
    if is_time_for(w.conn, "pages taken out", HOUR)? {
        crag_core::pages::sweep(w.conn, &rules)?;
    }
    let in_project = crate::harness::Harness::ALL.map(|h| h.dialect().pages_at);
    let moved = crate::status::known_folders(w.home);
    let outside = |top: &Path| {
        crate::harness::with_folders(moved.clone(), || {
            crate::harness::memory::folders(w.home, top)
        })
    };
    let work = crag_core::pages::Work {
        rules: &|| crag_core::keep::load(&crag_home),
        outside: &outside,
        in_project: &in_project.concat(),
        hands: index::hands(),
        reader: &index::page_reader,
    };
    // It holds the writer's place for a thousandth of its time, so nobody has to be let in.
    crag_core::pages::step(w.conn, &work)
}

/// Whether the job named `name` was last begun `every` ago or longer; from now
/// on it was begun now. Said before the work is done, so that a report no
/// network takes is tried again an hour later and not a minute later.
fn is_time_for(conn: &Connection, name: &str, every: Duration) -> Result<bool> {
    let now = stamp::now();
    let before = stamp::iso(now.saturating_sub(every));
    let taken = conn
        .prepare_cached(
            "INSERT INTO jobs_done (name, done_at) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET done_at = ?2
              WHERE done_at <= ?3 OR done_at > ?2",
        )?
        .execute(params![name, stamp::iso(now), before])?;
    Ok(taken > 0)
}

/// How many notes are signed before others get their turn to write.
const SIGNED_AT_ONCE: usize = 100;

/// Sign every note that has no entry in the record: the ones that were there before
/// the record began, those an older crag saved, and those whose session no hook has
/// named. One that may still be spoken for is waited for: nobody waits here, and a
/// session that ended just now has nobody else who signs its last note.
fn sign_notes(w: &Work) -> Result<bool> {
    let entered = record::enter(w.conn, w.install, Scope::All, SIGNED_AT_ONCE)?;
    crate::core_cmd::say_started_again(w.conn);
    if entered.signed > 0 && entered.left > 0 {
        return crate::moving::giving_way(|| Ok(true));
    }
    if record::waits_for_a_session(w.conn)? && w.until.left() > 2 * record::SESSION_WAIT {
        std::thread::sleep(record::SESSION_WAIT + Duration::from_millis(500));
        record::enter(w.conn, w.install, Scope::Held, SIGNED_AT_ONCE)?;
    }
    Ok(false)
}

/// Take in and send what the shared cores of this machine lack, when no session
/// has for a while ([`crate::sync::InStep`]).
fn sync_cores(w: &Work) -> Result<bool> {
    crate::sync::if_behind(w.conn, w.db, w.install, &w.home.join(".crag"))?;
    Ok(false)
}

/// Do every job until none has more to do or `until` has passed. One that fails
/// is said and passed over: it does not hold up the others. Returns how many
/// failed. The caller holds the [`Turn`].
pub(crate) fn run(
    conn: &Connection,
    db: &Path,
    install: &Install,
    home: &Path,
    until: Deadline,
) -> usize {
    let encoder = index::encoder();
    let work = Work {
        conn,
        db,
        install,
        home,
        encoder: &encoder,
        until,
    };
    let mut failed = 0;
    for (name, job) in JOBS {
        loop {
            if until.passed() {
                return failed;
            }
            match job(&work) {
                Ok(more) => {
                    // The log is emptied as it goes, or a long run would leave
                    // one that every hook has to read.
                    open::empty_log(conn, db, open::Who::Bridge);
                    beat(db);
                    if !more {
                        break;
                    }
                }
                Err(e) => {
                    eprintln!("crag: {name}: {e:#}");
                    failed += 1;
                    break;
                }
            }
        }
    }
    failed
}

const HOUR: Duration = Duration::from_secs(3600);

/// How long after one run another is worth starting, however much has gathered:
/// a crowd that fills the ledger starts one a minute, not one a call.
const REST: Duration = Duration::from_secs(60);

/// The longest one run lasts. What is left waits for the next: whoever uses crag
/// starts it.
const LONGEST: Duration = Duration::from_secs(600);

/// Whether enough has gathered for [`start`] to be worth its while, or an hour
/// has passed since the last run, when reports may be due. A hook asks this in the
/// transaction it has open, so it costs a look at one file and at most a few
/// look-ups.
pub(crate) fn due(conn: &Connection) -> Result<bool> {
    let Some(db) = conn.path().filter(|p| !p.is_empty()) else {
        return Ok(false);
    };
    let rested = since_last(Path::new(db)).unwrap_or(HOUR);
    let gathered = || -> Result<bool> {
        Ok(notes::gathered(conn)?
            || seen::gathered(conn)?
            || meant::waits(conn)?
            || crag_core::pages::waits(conn)?)
    };
    Ok(rested >= HOUR || (rested >= REST && gathered()?))
}

/// The file beside the ledger that one run at a time holds a lock on.
fn lock_path(db: &Path) -> PathBuf {
    let mut p = db.as_os_str().to_owned();
    p.push("-tidy");
    PathBuf::from(p)
}

/// How long ago a run last did something. `None` when none ever did, or when the
/// clock was set back since.
pub(crate) fn since_last(db: &Path) -> Option<Duration> {
    let at = std::fs::metadata(lock_path(db)).and_then(|m| m.modified());
    let at = match at.ok()?.duration_since(UNIX_EPOCH) {
        Ok(at) => at,
        // A 32-bit Linux tells it in 32 bits: after January 2038 as if before 1970.
        Err(e) => Duration::from_secs(1 << 32).checked_sub(e.duration())?,
    };
    crag_core::store::stamp::system().checked_sub(at)
}

/// Give the file the time it is now.
fn touch(f: &std::fs::File) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the file is open, and without times the system takes its own,
        // which a 32-bit Linux could not be told after January 2038.
        unsafe { libc::futimens(f.as_raw_fd(), std::ptr::null()) };
    }
    #[cfg(not(unix))]
    let _ = f.set_modified(std::time::SystemTime::now());
}

/// Say that a run is at work, so that nobody starts another meanwhile.
fn beat(db: &Path) {
    if let Ok(f) = std::fs::File::options().append(true).open(lock_path(db)) {
        touch(&f);
    }
}

/// The right to tidy the ledger at a path. Let go of when it is dropped, or when
/// the process ends in any way.
pub(crate) struct Turn(std::fs::File);

impl Turn {
    /// Take it, or `None` when another process has it.
    fn take(db: &Path) -> Result<Option<Turn>> {
        Turn::by(&lock_path(db))
    }

    /// The right to read ahead on the ledger at `db`, which is another one: that takes a
    /// moment, and does not wait for a run of `crag tidy` to end.
    pub(crate) fn ahead(db: &Path) -> Result<Option<Turn>> {
        let mut path = db.as_os_str().to_owned();
        path.push("-ahead");
        Turn::by(Path::new(&path))
    }

    fn by(path: &Path) -> Result<Option<Turn>> {
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Turn(file))),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => {
                Err(e).with_context(|| format!("locking {}", path.display()))
            }
        }
    }

    /// Keep what went wrong in this run, for [`last_failure`].
    fn note(&mut self, failure: &str) {
        let kept = self.0.set_len(0).and_then(|()| {
            use std::io::Seek;
            self.0.rewind()?;
            self.0.write_all(failure.as_bytes())
        });
        if kept.is_ok() {
            touch(&self.0);
        }
    }
}

/// What `crag status` says of it: whether one runs now, and what went wrong in
/// the last one, empty when nothing did.
pub(crate) fn last_failure(db: &Path) -> (bool, String) {
    if !lock_path(db).exists() {
        return (false, String::new());
    }
    match Turn::take(db) {
        Ok(None) => (true, String::new()),
        Ok(Some(mut turn)) => {
            let mut said = String::new();
            let _ = turn.0.read_to_string(&mut said);
            (false, said.trim().to_string())
        }
        Err(_) => (false, String::new()),
    }
}

/// Start `crag tidy` on the ledger at `db`, detached and at low priority, and
/// return at once. It is no error that one is running already.
pub(crate) fn start(db: &Path) -> Result<()> {
    // One that was just started has no lock yet.
    if is_at_work("--db") || Turn::take(db)?.is_none() {
        return Ok(());
    }
    let args = ["tidy".as_ref(), "--db".as_ref(), db.as_os_str()];
    detached(&args, db, None)
}

/// A hook that could not write for as long as it may take hands what it was told to
/// a process that can wait: `crag hook` once more, with `args`, `said` on its input,
/// and `at` as the time it is. That one says nothing, and ends once it has written.
pub(crate) fn hand_over(args: &[&std::ffi::OsStr], db: &Path, at: &str, said: &[u8]) -> Result<()> {
    detached(args, db, Some((Some(at), said)))
}

/// The processes this one started, by the first of their options, that had not ended when it
/// last looked. The system keeps one that has ended until it is asked after, so none is let
/// go of before.
#[cfg(not(test))]
static STARTED: std::sync::Mutex<Vec<(String, std::process::Child)>> =
    std::sync::Mutex::new(Vec::new());

/// Whether a `crag tidy` that this process started with `option` is still at work. Notes are
/// saved in bursts, faster than a process begins, and on a small computer a dozen of them
/// have no room beside each other.
#[cfg(not(test))]
pub(crate) fn is_at_work(option: &str) -> bool {
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    started.retain_mut(|(_, child)| matches!(child.try_wait(), Ok(None)));
    started.iter().any(|(with, _)| with == option)
}

/// A test starts none.
#[cfg(test)]
pub(crate) fn is_at_work(_: &str) -> bool {
    false
}

/// This program with `args`, on its own: it outlives whoever starts it, holds
/// none of the pipes its harness waits on, and stands in no folder of the user's. What it
/// is `told` is on its input, with the time that it is to take for now, if any.
#[cfg(not(test))]
pub(crate) fn detached(
    args: &[&std::ffi::OsStr],
    db: &Path,
    told: Option<(Option<&str>, &[u8])>,
) -> Result<()> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(dir) = db.parent().filter(|d| d.is_dir()) {
        command.current_dir(dir);
    }
    if let Some((at, _)) = told {
        command.stdin(Stdio::piped());
        command.envs(at.map(|at| ("CRAG_REPLAY_AT", at)));
    }
    let mut child = apart(&mut command)?;
    if let (Some((_, said)), Some(mut input)) = (told, child.stdin.take()) {
        input.write_all(said)?;
    }
    let option = args.get(1).map(|a| a.to_string_lossy().into_owned());
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    started.retain_mut(|(_, child)| matches!(child.try_wait(), Ok(None)));
    started.push((option.unwrap_or_default(), child));
    Ok(())
}

/// A test never starts this program: it is the tests themselves.
#[cfg(test)]
pub(crate) fn detached(
    _: &[&std::ffi::OsStr],
    _: &Path,
    _: Option<(Option<&str>, &[u8])>,
) -> Result<()> {
    Ok(())
}

/// Start `command` in a process group of its own, so that what ends the caller's
/// terminal does not end it.
#[cfg(all(unix, not(test)))]
fn apart(command: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    command.process_group(0).spawn()
}

/// Start `command` with no console, out of the harness's job where it is let go,
/// at the lowest priority. Windows hands a child every handle that is marked to
/// be inherited, and the pipes a harness gave this process are: the harness waits
/// until the last of them is closed, so they are unmarked first.
#[cfg(all(windows, not(test)))]
fn apart(command: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut std::ffi::c_void;
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 1;
    // Input, output, error.
    for which in [-10i32, -11, -12] {
        // SAFETY: a standard handle of this process, or none, which the call
        // refuses; nothing but a mark on it is changed.
        unsafe { SetHandleInformation(GetStdHandle(which as u32), HANDLE_FLAG_INHERIT, 0) };
    }
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | IDLE_PRIORITY_CLASS;
    match command
        .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        Ok(child) => Ok(child),
        // A job that lets nobody go.
        Err(_) => command.creation_flags(flags).spawn(),
    }
}

/// A little of the same work here and now, where no other process can be
/// started: a few notes read, one block packed. Nothing when one is at work.
pub(crate) fn a_little(conn: &Connection, db: &Path) {
    let little = || -> Result<()> {
        let Some(_turn) = Turn::take(db)? else {
            return Ok(());
        };
        beat(db);
        let encoder = index::encoder();
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(200)
            && index::read_some(conn, &encoder, 1, 1)? > 0
        {}
        seen::read_some(conn, &encoder, 1)?;
        seen::fold(conn, seen::WAITING)?;
        open::empty_log(conn, db, open::Who::Hook);
        Ok(())
    };
    if let Err(e) = little() {
        eprintln!("crag: tidying: {e:#}");
    }
}

/// Pack what an import has gathered so far, so that no hook looks through more of it
/// than it does on any other day. Nothing while another run is at it.
pub(crate) fn pack_gathered(conn: &Connection, db: &Path) -> Result<()> {
    if !seen::gathered(conn)? || !crate::moving::may_pack(conn, db)? {
        return Ok(());
    }
    let Some(_turn) = Turn::take(db)? else {
        return Ok(());
    };
    beat(db);
    while seen::fold(conn, seen::WAITING)? {}
    open::empty_log(conn, db, open::Who::Bridge);
    Ok(())
}

/// `crag tidy [--db <path>]`.
pub(crate) fn command(db: &Path, install: &Install) -> Result<()> {
    let Some(turn) = Turn::take(db)? else {
        println!("crag is tidying this ledger already");
        return Ok(());
    };
    beat(db);
    idle_priority();
    crate::harness::look_around(&crate::home_dir());
    let o = open::open(db, open::Who::Bridge)?;
    finish_run(turn, &o.conn, db, install, Deadline::within(LONGEST))
}

/// `crag index`: all that `crag tidy` does, waited for and to the end: every note
/// read by the encoder, all that was seen packed, and the pages of the projects read,
/// also of the one it is run in.
pub(crate) fn index(db: &Path, install: &Install) -> Result<()> {
    let turn = wait_for_turn(db, HOUR)?;
    beat(db);
    idle_priority();
    crate::harness::look_around(&crate::home_dir());
    let o = open::open(db, open::Who::Bridge)?;
    index::settle(&o.conn)?;
    see_to_this_project(&o.conn, db)?;
    let waiting = notes::unread_count(&o.conn)?;
    println!("{waiting} notes to read at idle priority");
    let started = Instant::now();
    let encoder = index::encoder();
    let mut done = 0;
    loop {
        let read = index::read_some(&o.conn, &encoder, NOTES_AT_ONCE, index::hands())?;
        if read == 0 {
            break;
        }
        done += read;
        open::empty_log(&o.conn, db, open::Who::Bridge);
        beat(db);
        println!("  {done} read, {} s", started.elapsed().as_secs());
    }
    println!("done: {done} notes in {} s", started.elapsed().as_secs());
    read_all_meant(&o.conn, db)?;
    finish_run(turn, &o.conn, db, install, Deadline::never())?;
    let pages = crate::status::page_line(&o.conn, &crate::crag_home());
    println!("pages: {pages}");
    Ok(())
}

/// What every note means, for [`index`], with how far it is every few seconds.
fn read_all_meant(conn: &Connection, db: &Path) -> Result<()> {
    let (mut done, mut said) = (0, Instant::now());
    loop {
        let read = meant::read_some(conn, MEANT_AT_ONCE, index::hands())?;
        if read == 0 {
            break;
        }
        done += read;
        open::empty_log(conn, db, open::Who::Bridge);
        beat(db);
        if said.elapsed() > Duration::from_secs(5) {
            said = Instant::now();
            println!("  read what {done} notes mean");
        }
    }
    if done > 0 {
        println!("done: read what {done} notes mean");
    }
    Ok(())
}

/// A person who runs `crag index` in a project wants its pages read, as after a prompt
/// there. Whether crag may is asked when they are looked at.
fn see_to_this_project(conn: &Connection, db: &Path) -> Result<()> {
    let Ok(cwd) = std::env::current_dir() else {
        return Ok(());
    };
    let roots = crate::standing::roots_file(db);
    let roots = crag_core::store::DeviceRoots::load(roots.as_deref());
    let incoming = crate::harness::Incoming {
        cwd: Some(cwd.clone()),
        ..Default::default()
    };
    let here = crate::standing::standing(&incoming, conn, &roots);
    match here.and_then(|here| crate::calls::pages::place(&here, Some(&cwd))) {
        Some(place) => crag_core::pages::stood(conn, &place, true),
        None => Ok(()),
    }
}

/// Run every job, keep how it went, and let go of the turn.
fn finish_run(
    mut turn: Turn,
    conn: &Connection,
    db: &Path,
    install: &Install,
    until: Deadline,
) -> Result<()> {
    let failed = run(conn, db, install, &crate::home_dir(), until);
    let said = match failed {
        0 => String::new(),
        n => format!("{n} of {} jobs failed: `crag tidy` says which", JOBS.len()),
    };
    turn.note(&said);
    anyhow::ensure!(failed == 0, said);
    Ok(())
}

/// The turn, once whoever has it is done, for at most `most`.
fn wait_for_turn(db: &Path, most: Duration) -> Result<Turn> {
    let until = Deadline::within(most);
    let mut said = false;
    loop {
        if let Some(turn) = Turn::take(db)? {
            return Ok(turn);
        }
        anyhow::ensure!(!until.passed(), "another crag is still tidying this ledger");
        if !said {
            println!("another crag is tidying this ledger: waiting for it");
            said = true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;

/// Run this process at the lowest priority there is, so that it takes only what
/// no other program wants.
#[cfg(windows)]
pub(crate) fn idle_priority() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetPriorityClass(process: *mut std::ffi::c_void, class: u32) -> i32;
    }
    // SAFETY: the pseudo-handle of this process, which is always valid.
    unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) };
}

#[cfg(unix)]
pub(crate) fn idle_priority() {
    // SAFETY: a number for this process's own priority.
    unsafe { libc::nice(19) };
}

#[cfg(test)]
mod tests;
