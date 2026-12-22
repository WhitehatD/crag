//! `crag tidy`: the work nobody waits for. It reads new notes with the encoder,
//! packs what was seen, moves an old ledger over, and sends the reports that are
//! due, a bounded piece of each at a time. A hook or a bridge starts it when
//! enough has gathered; it runs at low priority, one at a time, and ends.

use anyhow::Result;
use crag_core::index::{self, notes, seen};
use crag_core::moving::{stage, Stage};
use crag_core::Deadline;
use rusqlite::Connection;
use std::path::Path;

/// What a job works with.
pub(crate) struct Work<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) db: &'a Path,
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
    ("reading notes", read_notes),
    ("reading what was said", read_said),
    ("packing what was seen", fold_seen),
    ("moving the ledger over", move_over),
    ("who wrote the messages", authors),
    ("which session saved a note", sessions),
    ("reports", reports),
];

/// First, so that nothing an older crag left running outlives the first run.
/// Once the ledger is packed there is none.
fn end_service(w: &Work) -> Result<bool> {
    if stage(w.conn)? < Stage::Packed {
        crate::moving::end_service(w.home)?;
    }
    Ok(false)
}

/// Notes the encoder reads in one piece: a few seconds of one processor.
const NOTES_AT_ONCE: usize = 64;

/// How many threads the encoder reads on: half the processors, four at most.
fn hands() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2).min(4))
}

fn read_notes(w: &Work) -> Result<bool> {
    Ok(index::read_some(w.conn, w.encoder, NOTES_AT_ONCE, hands())? > 0)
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

/// What the daemon does as it starts (`daemon::settle_authors`).
fn authors(_: &Work) -> Result<bool> {
    Err(crag_core::not_built(5, "authors from the transcripts"))
}

/// What the daemon does as it starts (`daemon::settle_sessions`).
fn sessions(_: &Work) -> Result<bool> {
    Err(crag_core::not_built(5, "sessions from the transcripts"))
}

/// The usage report and the account's heartbeat, with the same consent and the
/// same contents ([`crate::telemetry`], [`crate::account`]).
fn reports(_: &Work) -> Result<bool> {
    Err(crag_core::not_built(5, "reports without a daemon"))
}

/// Do every job until none has more to do or `until` has passed. One that fails
/// is said and passed over: it does not hold up the others. Returns how many
/// failed.
///
/// Step 5 adds the lock that lets one run at a time, and the low priority.
pub(crate) fn run(conn: &Connection, db: &Path, home: &Path, until: Deadline) -> usize {
    let encoder = notes::Encoder::open();
    let work = Work {
        conn,
        db,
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
                Ok(true) => {}
                Ok(false) => break,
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

/// Whether enough has gathered for [`start`] to be worth its while. A hook asks
/// this in the transaction it has open, so it costs one lookup.
#[allow(dead_code, reason = "step 5 calls it from the hooks and the bridge")]
pub(crate) fn due(_conn: &Connection) -> Result<bool> {
    Err(crag_core::not_built(5, "when tidy is due"))
}

/// Start `crag tidy` on the ledger at `db`, detached and at low priority, and
/// return at once. It is no error that one is running already.
pub(crate) fn start(_db: &Path) -> Result<()> {
    Err(crag_core::not_built(5, "starting crag tidy"))
}

/// `crag tidy [--db <path>]`.
pub(crate) fn command(db: &Path) -> Result<()> {
    use crag_core::store::open;
    let o = open::open(db, open::Who::Bridge)?;
    idle_priority();
    let failed = run(&o.conn, db, &crate::home_dir(), Deadline::never());
    open::empty_log(&o.conn, db, open::Who::Bridge);
    anyhow::ensure!(failed == 0, "{failed} of {} jobs failed", JOBS.len());
    Ok(())
}

/// `crag index`: have the encoder read every note it has not read yet, at idle
/// priority, so it takes only what no other program on the machine wants.
/// Writes only the index, which is worked out from the notes.
pub(crate) fn index(db: &Path) -> Result<()> {
    idle_priority();
    let conn = Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    crag_core::store::schema::ensure(&conn)?;
    index::settle(&conn)?;
    let waiting = notes::unread_count(&conn)?;
    println!("{waiting} notes to read at idle priority");
    let started = std::time::Instant::now();
    let encoder = notes::Encoder::open();
    let mut done = 0;
    loop {
        let read = index::read_some(&conn, &encoder, NOTES_AT_ONCE, hands())?;
        if read == 0 {
            break;
        }
        done += read;
        println!("  {done} read, {} s", started.elapsed().as_secs());
    }
    println!("done: {done} notes in {} s", started.elapsed().as_secs());
    Ok(())
}

/// Run this process at the lowest priority Windows schedules.
#[cfg(windows)]
fn idle_priority() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetPriorityClass(process: *mut std::ffi::c_void, class: u32) -> i32;
    }
    const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
    // SAFETY: the pseudo-handle of this process, which is always valid.
    unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) };
}

#[cfg(not(windows))]
fn idle_priority() {}
