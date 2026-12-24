//! An agent's database, read without touching it.
//!
//! SQLite writes beside a database it opens, even to read it, when the
//! database keeps a write-ahead log; and opened as unchanging, it leaves out
//! what is only in that log. So a database whose log is empty is opened in
//! place as unchanging, and any other is copied with its log into crag's own
//! folder and opened there.
//!
//! These files can hold an agent's sign-in beside its conversations, so a
//! copy is there for as long as one agent is read and no longer. The folder
//! is locked while its run lives: what a run that was killed left behind is
//! told from what another is reading now ([`clear_left`]).

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The most that is copied to count what a database holds. A larger one is
/// looked at in place, without its log.
const LOOK_MAX: u64 = 256 * 1024 * 1024;

/// The file in a folder of copies that is locked while its run lives.
const LOCK: &str = "in-use";

/// The databases of one agent, each opened once.
pub struct Stores {
    /// Where copies go, made with the first of them.
    copies: PathBuf,
    lock: RefCell<Option<File>>,
    /// The largest database that is copied, its log included.
    most: u64,
    made: Cell<usize>,
    open: RefCell<HashMap<PathBuf, Rc<Connection>>>,
    without_log: RefCell<HashSet<PathBuf>>,
}

impl Stores {
    /// To read everything, copying into `copies`, a folder of this run's own
    /// that is removed when this is dropped.
    pub fn reading(copies: &Path) -> Self {
        Self::up_to(copies, u64::MAX)
    }

    /// To count what is there. What is too much to copy for that is looked
    /// at as it was last settled ([`Stores::without_log`]).
    pub fn looking(copies: &Path) -> Self {
        Self::up_to(copies, LOOK_MAX)
    }

    pub(super) fn up_to(copies: &Path, most: u64) -> Self {
        Stores {
            copies: copies.to_path_buf(),
            lock: RefCell::new(None),
            most,
            made: Cell::new(0),
            open: Default::default(),
            without_log: Default::default(),
        }
    }

    /// Whether the database at `path` was looked at without its log, which
    /// may hold sessions, or the tables themselves.
    pub fn without_log(&self, path: &Path) -> bool {
        self.without_log.borrow().contains(path)
    }

    /// The database at `path`, open for reading.
    pub fn open(&self, path: &Path) -> Result<Rc<Connection>> {
        if let Some(c) = self.open.borrow().get(path) {
            return Ok(c.clone());
        }
        let conn = Rc::new(self.connect(path)?);
        self.open
            .borrow_mut()
            .insert(path.to_path_buf(), conn.clone());
        Ok(conn)
    }

    fn connect(&self, path: &Path) -> Result<Connection> {
        let wal = beside(path, "-wal");
        let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
        let log = size(&wal);
        let conn = if log == 0 {
            unchanging(path)?
        } else if self.most == u64::MAX {
            Connection::open(self.copy(path, &wal)?)?
        } else {
            // To count, a copy that cannot be made is no reason to stop.
            let copy = (size(path) + log <= self.most)
                .then(|| self.copy(path, &wal).ok())
                .flatten();
            match copy {
                Some(c) => Connection::open(c)?,
                None => {
                    self.without_log.borrow_mut().insert(path.to_path_buf());
                    unchanging(path)?
                }
            }
        };
        // A file that is no database is only found out by reading it.
        conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))
            .with_context(|| format!("{} is not a readable database", path.display()))?;
        Ok(conn)
    }

    fn copy(&self, path: &Path, wal: &Path) -> Result<PathBuf> {
        if self.lock.borrow().is_none() {
            *self.lock.borrow_mut() = Some(own_folder(&self.copies)?);
        }
        let to = self.copies.join(format!("{}.db", self.made.get()));
        self.made.set(self.made.get() + 1);
        copied(path, wal, &to)?;
        Ok(to)
    }
}

impl Drop for Stores {
    fn drop(&mut self) {
        self.open.borrow_mut().clear();
        if self.lock.borrow_mut().take().is_some() {
            let _ = std::fs::remove_dir_all(&self.copies);
        }
    }
}

/// Make `dir` for this run alone, readable by this account alone, and lock it.
fn own_folder(dir: &Path) -> Result<File> {
    let made = || -> Result<File> {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let lock = File::create(dir.join(LOCK))?;
        lock.lock()?;
        Ok(lock)
    };
    made().with_context(|| format!("creating {}", dir.display()))
}

/// The folder of crag's own that copies are made in, one folder for each run.
pub fn copies(crag_home: &Path) -> PathBuf {
    crag_home.join("import")
}

/// Remove the copies under `base` that no run is reading: one that was killed,
/// or a machine that lost power, removed nothing itself. An error says why there is
/// still one.
pub fn clear_left(base: &Path) -> std::result::Result<(), String> {
    let mut left = Ok(());
    for old in std::fs::read_dir(base).into_iter().flatten().flatten() {
        let old = old.path();
        // Asked for by opening what is there: one without the file was left
        // before it was made.
        let read_now = File::open(old.join(LOCK))
            .is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        if read_now {
            left = Err("a `crag import` is running, with a copy of an agent's history".into());
            continue;
        }
        match std::fs::remove_dir_all(&old) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                left = Err(format!(
                    "{} cannot be erased: {e}",
                    crate::paths::slash(&old)
                ));
            }
            _ => {}
        }
    }
    // Only when it is empty.
    let _ = std::fs::remove_dir(base);
    left
}

/// `path` opened in place, promising SQLite it does not change: nothing is
/// written beside it.
fn unchanging(path: &Path) -> Result<Connection> {
    let mut uri = String::from("file:");
    let p = crate::paths::slash(path);
    // `file:/d:/x` for a drive, `file:////server/share` for a network share:
    // two slashes alone would name a host, which SQLite refuses.
    if p.starts_with("//") {
        uri.push_str("//");
    } else if !p.starts_with('/') {
        uri.push('/');
    }
    for c in p.chars() {
        match c {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3f"),
            '#' => uri.push_str("%23"),
            c => uri.push(c),
        }
    }
    uri.push_str("?mode=ro&immutable=1");
    Ok(Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?)
}

/// Copy a database and its log so the two belong together: when the log's
/// header or the database changed meanwhile, the program folded one into the
/// other between the copies, and both are made again.
fn copied(db: &Path, wal: &Path, to: &Path) -> Result<()> {
    let look = || {
        let mut head = [0u8; 32];
        let _ =
            std::fs::File::open(wal).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head));
        let at = std::fs::metadata(db).ok().and_then(|m| m.modified().ok());
        (head, at)
    };
    let to_wal = beside(to, "-wal");
    for _ in 0..4 {
        let before = look();
        for (from, to) in [(db, to), (wal, to_wal.as_path())] {
            if let Err(e) = std::fs::copy(from, to) {
                let _ = std::fs::remove_file(to);
                let mb = std::fs::metadata(from).map_or(0, |m| m.len()) / 1_000_000;
                return Err(e)
                    .with_context(|| format!("copying {} ({mb} MB) to read it", from.display()));
            }
        }
        if look() == before {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    bail!(
        "{} is being written to faster than it can be copied: close the program and try again",
        db.display()
    )
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

/// Whether `conn` has the table `name`.
pub fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?1)",
        [name],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// Whether `table` has the column `name`.
pub fn has_column(conn: &Connection, table: &str, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
        [table, name],
        |r| r.get(0),
    )
    .unwrap_or(false)
}

/// A column as text, however it was written.
pub fn column(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Option<String>> {
    use rusqlite::types::ValueRef;
    Ok(match r.get_ref(i)? {
        ValueRef::Text(b) | ValueRef::Blob(b) => Some(String::from_utf8_lossy(b).into_owned()),
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(n) => Some(n.to_string()),
        ValueRef::Null => None,
    })
}

/// A column as JSON; `Null` where it is empty or broken.
pub fn json(r: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<serde_json::Value> {
    Ok(column(r, i)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_a_killed_run_left_are_removed_and_those_being_read_are_not() {
        let base = std::env::temp_dir().join(format!("crag-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let theirs = base.join("theirs");
        std::fs::create_dir_all(&theirs).unwrap();
        let db = theirs.join("a.db");
        let agent = Connection::open(&db).unwrap();
        agent.pragma_update(None, "journal_mode", "WAL").unwrap();
        agent.execute_batch("CREATE TABLE t (x)").unwrap();

        let ours = base.join("ours");
        let now = Stores::reading(&ours.join("1"));
        assert!(!ours.exists(), "nothing is made before it is needed");
        now.open(&db).unwrap();
        // As a process killed while it read leaves it: no lock is held.
        let killed = ours.join("2");
        std::fs::create_dir_all(&killed).unwrap();
        for f in [LOCK, "0.db"] {
            std::fs::write(killed.join(f), "sign-in").unwrap();
        }
        let still = clear_left(&ours).unwrap_err();
        assert!(still.contains("is running"), "{still}");
        assert!(!killed.exists());
        assert!(ours.join("1/0.db").is_file(), "it is being read");
        drop(now);
        assert!(!ours.join("1").exists());
        assert_eq!(clear_left(&ours), Ok(()));
        assert!(!ours.exists());
        drop(agent);
        let _ = std::fs::remove_dir_all(&base);
    }
}
