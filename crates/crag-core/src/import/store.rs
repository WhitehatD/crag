//! An agent's database, read without touching it.
//!
//! SQLite writes beside a database it opens, even to read it, when the
//! database keeps a write-ahead log; and opened as unchanging, it leaves out
//! what is only in that log. So a database whose log is empty is opened in
//! place as unchanging, and any other is copied with its log into crag's own
//! folder and opened there. The copies are deleted when reading is done:
//! these files can hold an agent's sign-in beside its conversations.

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The agent databases of one run, each opened once.
pub struct Stores {
    /// Where copies go. `None` only looks: a database is opened in place as
    /// it was last settled, which is enough to count what it holds.
    copies: Option<PathBuf>,
    open: RefCell<HashMap<PathBuf, Rc<Connection>>>,
}

impl Stores {
    /// To count what is there; nothing is copied.
    pub fn look() -> Self {
        Stores {
            copies: None,
            open: Default::default(),
        }
    }

    /// To read everything, copying into `copies`, a folder of crag's own: it
    /// is emptied first (a run that was killed leaves its copies) and
    /// removed after.
    pub fn copying_to(copies: &Path) -> Result<Self> {
        let _ = std::fs::remove_dir_all(copies);
        std::fs::create_dir_all(copies)
            .with_context(|| format!("creating {}", copies.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(copies, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(Stores {
            copies: Some(copies.to_path_buf()),
            open: Default::default(),
        })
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
        let settled = std::fs::metadata(&wal).map_or(true, |m| m.len() == 0);
        let conn = match &self.copies {
            Some(dir) if !settled => {
                let copy = dir.join(format!("{}.db", self.open.borrow().len()));
                copied(path, &wal, &copy)?;
                Connection::open(&copy)?
            }
            _ => unchanging(path)?,
        };
        // A file that is no database is only found out by reading it.
        conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |_| Ok(()))
            .with_context(|| format!("{} is not a readable database", path.display()))?;
        Ok(conn)
    }
}

impl Drop for Stores {
    fn drop(&mut self) {
        self.open.borrow_mut().clear();
        if let Some(dir) = &self.copies {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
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
