//! The ledger, opened by a process that lives for one call or for one session.
//! No other process stands between it and the file.

use super::schema;
use anyhow::{Context, Result};
use rusqlite::{config::DbConfig, Connection, OpenFlags};
use std::path::Path;
use std::time::Duration;

/// Who opens it: what it may cost, and how long it waits for others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// One moment of a session. It waits about 3 s for another's write, and
    /// leaves a ledger of an older crag as it is ([`Opened::ready`]).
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
        let conn = Connection::open(path).with_context(named)?;
        // Two that make it at once: the second waits for the first.
        conn.busy_timeout(Duration::from_secs(10))?;
        write_ahead(&conn)?;
        schema::ensure(&conn)?;
        tune(&conn, who)?;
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
    let mut ready = schema::user_version(&conn)? >= schema::latest();
    if !ready && keeps && who == Who::Bridge {
        schema::ensure(&conn)?;
        ready = true;
    }
    Ok(Opened { conn, keeps, ready })
}

fn to_write(path: &Path, who: Who) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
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
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))?;
    Ok(conn)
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
    conn.busy_handler(Some(match who {
        Who::Hook => |n| wait(n, 700),
        Who::Bridge => |n| wait(n, 1400),
    }))?;
    Ok(())
}

/// Wait for another's write, which takes well under a millisecond: short
/// waits, each a little different, so that many do not wake together.
fn wait(n: i32, most: i32) -> bool {
    let n = n.unsigned_abs();
    let apart = (u64::from(std::process::id()) * 7919 + u64::from(n) * 104_729) % 600;
    let each = 200 + apart + u64::from(n / 50) * 500;
    std::thread::sleep(Duration::from_micros(each));
    n < most.unsigned_abs()
}

/// How long the log may grow before it is copied back, in bytes.
const LOG: u64 = 512 << 10;

/// Copy the write-ahead log back into the ledger and empty it, once it is long.
/// Whoever wrote calls this after its commit.
///
/// Left to itself SQLite copies back and keeps the log, and how far it had
/// copied is forgotten with the last process that has the ledger open: with
/// none, every open reads the whole log again. Copying holds up nobody; only
/// emptying takes the writer's place, for an instant, and gives way to others.
pub fn empty_log(conn: &Connection, path: &Path, who: Who) {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    let long = std::fs::metadata(&log).map_or(0, |m| m.len());
    if long < LOG {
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

    fn mode(conn: &Connection) -> String {
        conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_ledger_that_is_not_there_is_made_and_found_again() {
        let db = place("made");
        let first = open(&db, Who::Hook).unwrap();
        assert!(first.keeps && first.ready);
        crate::save_note(
            &first.conn,
            "the kettle is blue",
            None,
            "decision",
            None,
            None,
        )
        .unwrap();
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
        old.execute_batch("CREATE TABLE anything (x)").unwrap();
        drop(old);
        let hook = open(&db, Who::Hook).unwrap();
        assert!(hook.keeps && !hook.ready);
        assert_eq!(mode(&hook.conn), "wal", "whoever finds it otherwise");
        assert!(open(&db, Who::Bridge).unwrap().ready);
        assert!(open(&db, Who::Hook).unwrap().ready);
    }

    #[test]
    fn a_long_log_is_emptied_by_whoever_wrote() {
        let db = place("log");
        let o = open(&db, Who::Hook).unwrap();
        let log = || std::fs::metadata(db.with_file_name("engine.db-wal")).map_or(0, |m| m.len());
        o.conn
            .execute_batch("CREATE TABLE big AS SELECT randomblob(1000000) AS b")
            .unwrap();
        assert!(log() > LOG, "{}", log());
        empty_log(&o.conn, &db, Who::Hook);
        assert_eq!(log(), 0);
    }
}
