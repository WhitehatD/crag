//! The ledger, opened by a process that lives for one call or for one session.
//! No other process stands between it and the file.

use super::schema;
use anyhow::{Context, Result};
use rusqlite::{config::DbConfig, ffi, Connection, OpenFlags};
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::path::Path;
use std::time::{Duration, Instant};

/// Who opens it: what it may cost, and how long it waits for others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// One moment of a session. It waits about 3 s for another's write, and
    /// leaves a ledger of an older crag as it is ([`Opened::ready`]), unless all
    /// it lacks is made in no time ([`schema::catch_up`]).
    Hook,
    /// A session's bridge, or a command. It waits about 10 s, and brings an
    /// older ledger up to date first.
    Bridge,
}

/// An open ledger.
pub struct Opened {
    pub conn: Connection,
    /// Whether anything can be written. In a folder that is only to be read, or
    /// on a full disk, what the file holds is still found.
    pub keeps: bool,
    /// Whether it has every table this crag reads. A hook that finds it has not
    /// starts `crag tidy` and says nothing.
    pub ready: bool,
}

/// Open the ledger at `path`; one that is not there is made.
pub fn open(path: &Path, who: Who) -> Result<Opened> {
    let named = || format!("opening the ledger at {}", path.display());
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(named)?;
        }
        // One that only this account can read.
        crate::private_file::new_database(path).with_context(named)?;
        let conn = Connection::open(path).with_context(named)?;
        make(&conn, who).with_context(named)?;
        return Ok(Opened {
            conn,
            keeps: true,
            ready: true,
        });
    }
    let (conn, keeps) = match to_write(path, who) {
        Ok(conn) => (conn, true),
        Err(why) => (to_read(path).map_err(|_| why).with_context(named)?, false),
    };
    let mut ready = schema::is_current(&conn)?;
    if !ready && keeps && schema::user_version(&conn)? == 0 && !schema::is_established(&conn) {
        // Another process is making it at this moment. There is nothing in it to
        // move, so nobody has to come back later.
        make(&conn, who).with_context(named)?;
        ready = true;
    }
    if !ready && keeps && who == Who::Hook {
        ready = schema::catch_up(&conn).unwrap_or(false);
    }
    if !ready && keeps && who == Who::Bridge {
        let older = || format!("bringing {} up to date", path.display());
        schema::ensure(&conn).with_context(older)?;
        ready = true;
    }
    Ok(Opened { conn, keeps, ready })
}

/// Give a new file its tables, all at once: nobody ever finds it half made.
/// Several may do so together, and each waits for the one before it. There is
/// nothing to lose yet, so it does not wait for the disk.
fn make(conn: &Connection, who: Who) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(10))?;
    write_ahead(conn)?;
    conn.execute_batch("PRAGMA synchronous = NORMAL")?;
    super::together(conn, schema::ensure)?;
    tune(conn, who)
}

fn to_write(path: &Path, who: Who) -> Result<Connection> {
    // One thread has it, so SQLite takes no lock of its own around every call.
    let alone = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, alone)?;
    tune(&conn, who)?;
    write_ahead(&conn)?;
    // Where the folder cannot be written, this is what fails.
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))?;
    Ok(conn)
}

/// The ledger as it was when its log was last copied back.
fn to_read(path: &Path) -> Result<Connection> {
    let mut p = crate::paths::slash(path);
    for (c, code) in [("%", "%25"), ("?", "%3f"), ("#", "%23")] {
        p = p.replace(c, code);
    }
    // A drive letter is not the name of a host.
    let root = match p.as_bytes().get(1) {
        Some(b':') => "/",
        _ => "",
    };
    let conn = Connection::open_with_flags(
        format!("file:{root}{p}?immutable=1"),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))?;
    Ok(conn)
}

/// Another connection to the ledger `conn` is open on, that only reads: for a
/// second thread to look something up while `conn` does. None where that cannot
/// be: then the one has to do.
pub fn beside(conn: &Connection) -> Option<Connection> {
    let path = conn.path().filter(|p| !p.is_empty())?;
    let alone = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let other = Connection::open_with_flags(path, alone).ok()?;
    // It reads the file the way the first does ([`tune`]).
    let set = |what: &str| -> Result<()> {
        let of: i64 = conn.query_row(&format!("PRAGMA {what}"), [], |r| r.get(0))?;
        Ok(other.execute_batch(&format!("PRAGMA {what} = {of}"))?)
    };
    set("mmap_size").and_then(|()| set("cache_size")).ok()?;
    // What was opened to be read as it is has no log beside it to agree on.
    let reads = other.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()));
    let written = !conn.is_readonly(rusqlite::MAIN_DB).ok()?;
    (written && reads.is_ok()).then_some(other)
}

/// Readers beside a writer. In the old journal mode one hook waited 96 s behind
/// others. A network file system has no such mode: there it stays the old one.
fn write_ahead(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    if mode != "wal" {
        let _ = conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()));
    }
    Ok(())
}

fn tune(conn: &Connection, who: Who) -> Result<()> {
    // Nothing is copied back as a process leaves, and never by itself: see
    // [`empty_log`]. A commit is safe from a killed process at once.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    let (mapped, kept, sync) = match who {
        // A hook reads a few pages once: from the system's own copy of them.
        Who::Hook => (1 << 30, 1024, "NORMAL"),
        // A bridge lives long: it maps nothing, and keeps a few pages. A note it
        // says is saved is on disk, whatever happens to the power.
        Who::Bridge => (0, 2048, "FULL"),
    };
    conn.execute_batch(&format!(
        "PRAGMA synchronous = {sync}; PRAGMA wal_autocheckpoint = 0;
         PRAGMA journal_size_limit = 0; PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = {mapped}; PRAGMA cache_size = -{kept};"
    ))?;
    take_turns(conn, who)
}

fn take_turns(conn: &Connection, who: Who) -> Result<()> {
    unsafe extern "C" fn as_a_hook(_: *mut c_void, n: c_int) -> c_int {
        wait(n, Duration::from_secs(3)).into()
    }
    unsafe extern "C" fn as_a_bridge(_: *mut c_void, n: c_int) -> c_int {
        wait(n, Duration::from_secs(10)).into()
    }
    when_busy(
        conn,
        match who {
            Who::Hook => as_a_hook,
            Who::Bridge => as_a_bridge,
        },
    )
}

/// Has SQLite ask `ask` whether to try once more each time somebody else is writing.
/// rusqlite wants a connection nobody else has for that, since it lets go of the closure
/// from before. Here there is none.
fn when_busy(
    conn: &Connection,
    ask: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
) -> Result<()> {
    // SAFETY: the connection is open for as long as it is borrowed, one thread has it, and a
    // function without anything of its own is there for as long as the program.
    let done = unsafe { ffi::sqlite3_busy_handler(conn.handle(), Some(ask), std::ptr::null_mut()) };
    match done {
        ffi::SQLITE_OK => Ok(()),
        code => Err(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None).into()),
    }
}

/// Have a connection that [`open`] gave wait for its turn as it did before
/// somebody gave it a time to wait.
pub(super) fn wait_as_before(conn: &Connection) -> Result<()> {
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0))?;
    // What [`tune`] tells the two apart by.
    take_turns(conn, if sync >= 2 { Who::Bridge } else { Who::Hook })
}

/// Do `f` on a connection that [`open`] gave, and wait for others as long as `most` in all.
/// Almost everybody is done in no time. `crag forget` is not: it writes the whole ledger
/// anew, and what an agent has to say meanwhile cannot be put down later by somebody else.
pub fn patiently<T>(conn: &Connection, most: Duration, f: impl FnOnce() -> Result<T>) -> Result<T> {
    UNTIL.set(Instant::now() + most);
    unsafe extern "C" fn until(_: *mut c_void, n: c_int) -> c_int {
        (wait(n, Duration::MAX) && Instant::now() < UNTIL.get()).into()
    }
    when_busy(conn, until)?;
    let done = f();
    wait_as_before(conn)?;
    done
}

/// Whether `e` says that others were writing for longer than was waited.
pub fn is_busy(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseBusy, DatabaseLocked};
    let code = |e: &rusqlite::Error| e.sqlite_error_code();
    let mut codes = e.chain().filter_map(|c| c.downcast_ref().and_then(code));
    codes.any(|code| matches!(code, DatabaseBusy | DatabaseLocked))
}

thread_local! {
    /// Since when this thread waits for its turn.
    static SINCE: Cell<Instant> = Cell::new(Instant::now());
    /// Until when it does, in [`patiently`].
    static UNTIL: Cell<Instant> = Cell::new(Instant::now());
}

/// Wait for another's write, which takes well under a millisecond: short
/// waits, each a little different, so that many do not wake together. They grow
/// to about 8 ms, for a crowd that kept looking would leave the one that writes
/// no processor to finish with.
fn wait(n: i32, most: Duration) -> bool {
    if n == 0 {
        SINCE.set(Instant::now());
    }
    let n = u64::from(n.unsigned_abs());
    let apart = (u64::from(std::process::id()) * 7919 + n * 104_729) % 600;
    std::thread::sleep(Duration::from_micros((200 + apart) * (1 + n / 4).min(16)));
    SINCE.get().elapsed() < most
}

/// A place in the line of hooks that want to write to the ledger at `path`, kept
/// for as long as it is held and let go of when its process ends, however it
/// ends. The system wakes them one at a time and in the order they came, so in a
/// crowd nobody is passed over again and again, and none spends the processor on
/// asking. Whoever has it waits for the writers outside the line, a bridge or
/// `crag tidy`, as anyone does. `None` where a file cannot be locked: then all
/// of them ask.
///
/// It has no limit of its own: a hook ends itself before its harness gives up.
pub fn in_line(path: &Path) -> Option<std::fs::File> {
    let mut name = path.as_os_str().to_owned();
    name.push("-line");
    let mut how = std::fs::File::options();
    let line = how.write(true).create(true).truncate(false);
    let line = line.open(name).ok()?;
    line.lock().ok()?;
    Some(line)
}

/// How long the log may grow before it is copied back, in bytes.
const LOG: u64 = 512 << 10;

/// Copy the write-ahead log back into the ledger and empty it, once it is long.
/// Whoever wrote calls this after its commit.
pub fn empty_log(conn: &Connection, path: &Path, who: Who) {
    empty_log_past(conn, path, who, LOG);
}

/// [`empty_log`], by somebody whose harness is waiting to go on: only once the
/// log is twice as long. Emptying it waits for the disk twice, which is most of
/// what such a call would take, and at a turn's end nobody is waiting. Up to
/// this length reading the log costs less than emptying it does.
pub fn empty_long_log(conn: &Connection, path: &Path, who: Who) {
    empty_log_past(conn, path, who, 2 * LOG);
}

/// Left to itself SQLite copies back and keeps the log, and how far it had
/// copied is forgotten with the last process that has the ledger open: with
/// none, every open reads the whole log again. Copying holds up nobody; only
/// emptying takes the writer's place, for an instant, and gives way to others.
fn empty_log_past(conn: &Connection, path: &Path, who: Who, most: u64) {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    let long = std::fs::metadata(&log).map_or(0, |m| m.len());
    if long < most {
        return;
    }
    let copied = conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
        Ok(r.get::<_, i64>(0)? == 0 && r.get::<_, i64>(1)? == r.get::<_, i64>(2)?)
    });
    if copied.unwrap_or(false) {
        // Under steady load there is always someone: once it is really long, a
        // turn is waited for.
        let turn = if long >= 8 * LOG { 40 } else { 0 };
        let _ = conn.busy_timeout(Duration::from_millis(turn));
        let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        let _ = take_turns(conn, who);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-open-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("deep").join("engine.db")
    }

    #[test]
    fn a_second_reader_sees_what_the_first_wrote_and_writes_nothing() {
        let db = place("beside");
        let first = open(&db, Who::Hook).unwrap().conn;
        let made = "INSERT INTO beside_test (day, what, n) SELECT 'd', 'w', 1";
        let table = "CREATE TABLE IF NOT EXISTS beside_test (day TEXT, what TEXT, n INTEGER)";
        first.execute_batch(&format!("{table}; {made}")).unwrap();
        let second = beside(&first).unwrap();
        let seen = second.query_row("SELECT n FROM beside_test", [], |r| r.get::<_, i64>(0));
        assert_eq!(seen.unwrap(), 1);
        assert!(second.execute_batch(made).is_err());
        assert!(beside(&second).is_none(), "one that cannot write has none");
        assert!(beside(&Connection::open_in_memory().unwrap()).is_none());
    }

    fn mode(conn: &Connection) -> String {
        conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_ledger_that_is_not_there_is_made_and_found_again() {
        let db = place("made");
        let first = open(&db, Who::Hook).unwrap();
        assert!(first.keeps && first.ready);
        crate::a_note(&first.conn, "the kettle is blue").unwrap();
        let again = open(&db, Who::Bridge).unwrap();
        assert!(again.keeps && again.ready);
        assert_eq!(mode(&again.conn), "wal");
        let n: i64 = again
            .conn
            .query_row("SELECT COUNT(*) FROM insights", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn an_older_ledger_is_left_by_a_hook_and_brought_up_by_a_bridge() {
        let db = place("older");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let old = Connection::open(&db).unwrap();
        schema::ensure(&old).unwrap();
        old.execute_batch(
            "DROP TABLE session_now; DELETE FROM migrations_run WHERE name = 'session_now'",
        )
        .unwrap();
        drop(old);
        let hook = open(&db, Who::Hook).unwrap();
        assert!(hook.keeps && !hook.ready);
        assert_eq!(mode(&hook.conn), "wal", "whoever finds it otherwise");
        assert!(open(&db, Who::Bridge).unwrap().ready);
        assert!(open(&db, Who::Hook).unwrap().ready);
    }

    #[test]
    fn many_that_make_a_ledger_at_once_make_one() {
        let db = place("at-once");
        let one = |n: usize| {
            let who = [Who::Hook, Who::Bridge][n % 2];
            let o = open(&db, who).unwrap();
            assert!(o.keeps && o.ready, "{n}");
            crate::a_note(&o.conn, &format!("note {n}")).unwrap();
        };
        std::thread::scope(|s| {
            for n in 0..16 {
                s.spawn(move || one(n));
            }
        });
        let o = open(&db, Who::Bridge).unwrap();
        let ask = |sql: &str| {
            o.conn
                .query_row(sql, [], |r| r.get::<_, String>(0))
                .unwrap()
        };
        assert_eq!(ask("SELECT CAST(COUNT(*) AS TEXT) FROM insights"), "16");
        assert_eq!(ask("PRAGMA integrity_check"), "ok");
    }

    #[test]
    fn those_in_line_have_the_place_one_at_a_time() {
        let db = place("line");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let first = in_line(&db).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                let _second = in_line(&db).unwrap();
                tell.send(()).unwrap();
            });
            let early = told.recv_timeout(Duration::from_millis(50));
            assert!(early.is_err(), "the place is taken");
            drop(first);
            told.recv_timeout(Duration::from_secs(5)).unwrap();
        });
    }

    #[test]
    fn a_long_log_is_emptied_by_whoever_wrote() {
        let db = place("log");
        let o = open(&db, Who::Hook).unwrap();
        let log = || std::fs::metadata(db.with_file_name("engine.db-wal")).map_or(0, |m| m.len());
        empty_log(&o.conn, &db, Who::Hook);
        o.conn
            .execute_batch("CREATE TABLE big AS SELECT randomblob(600000) AS b")
            .unwrap();
        assert!(log() > LOG && log() < 2 * LOG, "{}", log());
        empty_long_log(&o.conn, &db, Who::Hook);
        assert!(log() > LOG, "left for whoever nobody waits for");
        empty_log(&o.conn, &db, Who::Hook);
        assert_eq!(log(), 0);
        o.conn
            .execute_batch("INSERT INTO big SELECT randomblob(1200000)")
            .unwrap();
        empty_long_log(&o.conn, &db, Who::Hook);
        assert_eq!(log(), 0, "but not for ever");
    }
}
