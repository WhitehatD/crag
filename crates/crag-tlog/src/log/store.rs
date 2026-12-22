//! Where a log's files are kept.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, RwLock};
use std::time::Duration;

/// The path of the signed checkpoint (tlog-tiles, "Checkpoints").
pub(crate) const CHECKPOINT: &str = "checkpoint";

/// Storage for one log: a map from paths to bytes, changed one [`Commit`] at
/// a time.
///
/// The paths are those of tlog-tiles: `checkpoint`, `tile/0/x001/234.p/56`,
/// `tile/entries/000`. They hold ASCII letters, digits, `.` and `/`.
///
/// Everything the log promises rests on two duties of `commit`, whatever
/// happens to the process or the machine in the middle of it:
///
/// - the new checkpoint is stored only after every tile it comes with is, for
///   good, and nobody can read it before it is stored for good itself;
/// - it replaces the checkpoint the commit was made from and no other, even
///   when another process commits at the same time. Two histories signed by
///   one key are the one thing a log must never produce.
///
/// In a database both are one transaction.
pub trait TileStore {
    /// The bytes at a path. `None` when there are none.
    fn read(&self, path: &str) -> io::Result<Option<Vec<u8>>>;

    /// Makes a change, whole. `Ok(false)`, with nothing changed, when the
    /// stored checkpoint is not `commit.old`. After an error the change may or
    /// may not have been made.
    fn commit(&self, commit: &Commit<'_>) -> io::Result<bool>;
}

/// One step of a log, from a checkpoint to the next.
pub struct Commit<'a> {
    /// The checkpoint this follows. `None` for a new log.
    pub old: Option<&'a str>,
    pub new: &'a str,
    /// Paths to write. One may have bytes already, left by a commit that did
    /// not finish: they are replaced.
    pub tiles: Vec<(String, Vec<u8>)>,
    /// Paths nothing reads once `new` is stored: the narrower forms of the
    /// tiles that grew. They are to be deleted after that, and leaving one
    /// behind only wastes its space.
    pub superseded: Vec<String>,
}

/// A log in memory, for tests.
#[derive(Default)]
pub struct MemStore(Mutex<BTreeMap<String, Vec<u8>>>);

impl TileStore for MemStore {
    fn read(&self, path: &str) -> io::Result<Option<Vec<u8>>> {
        let files = self.0.lock().expect("no holder of the lock panics");
        Ok(files.get(path).cloned())
    }

    fn commit(&self, commit: &Commit<'_>) -> io::Result<bool> {
        let mut files = self.0.lock().expect("no holder of the lock panics");
        if files.get(CHECKPOINT).map(Vec::as_slice) != commit.old.map(str::as_bytes) {
            return Ok(false);
        }
        files.extend(commit.tiles.iter().cloned());
        files.insert(CHECKPOINT.to_owned(), commit.new.into());
        for path in &commit.superseded {
            files.remove(path);
        }
        Ok(true)
    }
}

/// A log in a directory of its own, each file at the path it is served at.
///
/// The directory must be on a local disk: a file lock keeps processes from
/// committing at the same time, and network file systems do not always honour
/// one.
pub struct FsStore {
    root: PathBuf,
    /// The file a commit replaces: the checkpoint, or what a witness keeps in
    /// the place of one.
    head: &'static str,
    /// Held to write while a new checkpoint is in place and a power cut could
    /// still undo it, so nobody is given one that is then lost. A reader in
    /// another process could see it that moment too early.
    settling: RwLock<()>,
}

impl FsStore {
    /// The directory is made on the first commit, with those above it.
    pub fn new(root: impl Into<PathBuf>) -> FsStore {
        FsStore::with_head(root, CHECKPOINT)
    }

    pub(crate) fn with_head(root: impl Into<PathBuf>, head: &'static str) -> FsStore {
        FsStore {
            root: root.into(),
            head,
            settling: RwLock::new(()),
        }
    }
}

impl TileStore for FsStore {
    fn read(&self, path: &str) -> io::Result<Option<Vec<u8>>> {
        let _settled = self.settling.read().unwrap_or_else(PoisonError::into_inner);
        let mut tries = 0;
        loop {
            match fs::read(self.root.join(path)) {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                // Windows refuses to open a file in the moment it is being
                // replaced or deleted.
                Err(e)
                    if cfg!(windows)
                        && e.kind() == io::ErrorKind::PermissionDenied
                        && tries < 100 =>
                {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn commit(&self, commit: &Commit<'_>) -> io::Result<bool> {
        make_dir(&self.root)?;
        // Held until this returns; the system lets go of it if the process
        // dies.
        let lock = File::create(self.root.join(".lock"))?;
        lock.lock()?;
        if self.read(self.head)?.as_deref() != commit.old.map(str::as_bytes) {
            return Ok(false);
        }

        // Nobody reads a tile until a checkpoint needs it, so these are
        // written in place.
        let mut dirs = BTreeSet::new();
        for (path, bytes) in &commit.tiles {
            let file = self.root.join(path);
            let dir = file.parent().expect("a tile's path has a directory");
            fs::create_dir_all(dir)?;
            write_durably(&file, bytes)?;
            let made = dir.ancestors().take_while(|d| d.starts_with(&self.root));
            dirs.extend(made.map(Path::to_owned));
        }
        for dir in &dirs {
            sync_dir(dir)?;
        }

        // The step that counts: the checkpoint is the old one or the new one,
        // never half of either.
        let next = self.root.join(format!(".{}", self.head));
        write_durably(&next, commit.new.as_bytes())?;
        {
            let settling = self.settling.write();
            let _settling = settling.unwrap_or_else(PoisonError::into_inner);
            fs::rename(&next, self.root.join(self.head))?;
            sync_dir(&self.root)?;
        }

        // The change is made. What cannot be deleted is only left over.
        for path in &commit.superseded {
            let file = self.root.join(path);
            let _ = fs::remove_file(&file);
            // The `.p` directory, once its last partial tile is gone.
            let _ = file.parent().map(fs::remove_dir);
        }
        Ok(true)
    }
}

fn write_durably(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Makes a directory and what is missing above it, for good: a power cut
/// could otherwise take a whole log away with the name of its directory.
fn make_dir(dir: &Path) -> io::Result<()> {
    let gaining = gaining_a_name(dir);
    fs::create_dir_all(dir)?;
    gaining.into_iter().try_for_each(sync_dir)
}

/// The directories that have one more name in them once `dir` is made. Those
/// that need none are left alone: they may not be ours to open.
fn gaining_a_name(dir: &Path) -> Vec<&Path> {
    let missing = dir.ancestors().take_while(|d| !d.exists());
    let above = missing.filter_map(Path::parent);
    // What is above the first part of a relative path.
    let above = above.map(|d| match d.as_os_str().is_empty() {
        true => Path::new("."),
        false => d,
    });
    above.collect()
}

/// Makes the names in a directory durable, a separate step from the contents of
/// its files. Without it a power cut could bring back a checkpoint older than
/// one the log has already given out.
fn sync_dir(dir: &Path) -> io::Result<()> {
    let mut options = File::options();
    #[cfg(unix)]
    options.read(true);
    // Windows flushes only what is open for writing. FILE_ADD_SUBDIRECTORY is
    // enough, and all one may have in the directory above a log. It opens a
    // directory only with FILE_FLAG_BACKUP_SEMANTICS.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.access_mode(0x4).custom_flags(0x0200_0000);
    }
    options.open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No test can cut the power, so this one checks which directories are
    /// synced when some are made.
    #[test]
    fn a_new_directory_is_synced_where_its_name_is() {
        let here = std::env::temp_dir().join(format!("crag-tlog-store-{}", std::process::id()));
        fs::create_dir(&here).unwrap();
        let (one, two) = (here.join("one"), here.join("one/two"));
        let log = here.join("one/two/log");
        assert_eq!(gaining_a_name(&log), [&*two, &*one, &*here]);
        fs::create_dir(&one).unwrap();
        assert_eq!(gaining_a_name(&log), [&*two, &*one]);
        make_dir(&log).unwrap();
        assert!(log.is_dir());
        assert!(gaining_a_name(&log).is_empty());
        make_dir(&log).unwrap();
        fs::remove_dir_all(&here).unwrap();

        let relative = Path::new("no-such-directory/log");
        let expected = [Path::new("no-such-directory"), Path::new(".")];
        assert_eq!(gaining_a_name(relative), expected);
        sync_dir(Path::new(".")).unwrap();
    }
}
