//! Files only this account can read: keys and tokens, and a ledger, which holds
//! every note in plain text.
//!
//! On Unix such a file is made with mode 0600. On Windows a new file takes the
//! access list of its folder, and outside the user's profile that usually lets
//! every account of the machine in. A key or token therefore gets a list of
//! its own there: this account, SYSTEM and administrators. A ledger keeps its
//! folder's, because SQLite makes two more files beside it that would not have
//! the same one.
//!
//! A process of this same account can read all of them. The account is the
//! boundary.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

/// What keeps other accounts out of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// Its own mode or access list.
    Itself,
    /// Only what its folder lets in: the filesystem or Windows did not take a
    /// mode or a list for the file.
    Folder,
}

/// What [`read`] found.
#[derive(Debug, PartialEq, Eq)]
pub struct Found {
    pub text: String,
    /// Other accounts could read the file until now. A restored backup is the
    /// usual cause. Never set on Windows, where nobody is asked.
    pub was_open: bool,
}

/// Write `text` to `path`, making its folder if there is none. A reader sees
/// the old file or the whole new one: the text goes to a file of another name
/// beside it, reaches the disk, and is then renamed.
pub fn write(path: &Path, text: &str) -> io::Result<Guard> {
    let folder = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(folder)?;
    // The name is random: two containers that share a folder can also share a
    // process number.
    let random = crag_crypto::random::<8>().map_err(io::Error::other)?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".{}.part",
        crag_crypto::encoding::hex(random.expose())
    ));
    let part = folder.join(name);
    let written = (|| {
        let mut file = create(&part)?;
        // Before the first byte of the text is in it.
        let guard = guard(&file, &part);
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        put(&part, path)?;
        Ok(guard)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    // On Unix the new name is only on the disk once the folder is.
    #[cfg(unix)]
    if let Ok(folder) = File::open(folder) {
        let _ = folder.sync_all();
    }
    written
}

/// Gives `part` the name `path`, in place of what has it now. Windows refuses that while
/// another program has the file open in a certain way, as one that looks for viruses
/// does for a moment.
pub(crate) fn put(part: &Path, path: &Path) -> io::Result<()> {
    let mut again = if cfg!(windows) { 50 } else { 0 };
    loop {
        match std::fs::rename(part, path) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && again > 0 => {
                again -= 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

/// Read the text at `path`. On Unix a file that other accounts can read is
/// closed to them first, when this account may do that.
pub fn read(path: &Path) -> io::Result<Found> {
    let mut file = File::open(path)?;
    let was_open = is_open(&file)?;
    #[cfg(unix)]
    if was_open {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(Found { text, was_open })
}

/// What keeps other accounts out of the file at `path` as it is now.
pub fn guarded(path: &Path) -> io::Result<Guard> {
    let file = File::open(path)?;
    Ok(found_guard(&file, path))
}

/// Make the file of a database that does not exist yet, empty, for SQLite to
/// open. On Unix it has mode 0600, which SQLite gives the `-wal` and `-shm`
/// files beside it too. A database that is there is left as it is. On Windows
/// this does nothing: all three files have their folder's access list.
pub fn new_database(path: &Path) -> io::Result<()> {
    if cfg!(windows) || path.exists() {
        return Ok(());
    }
    match create(path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

/// Closes the database at `path` to other accounts, with the files SQLite keeps
/// beside it, before a secret goes into it that others have a part in. Says what
/// keeps them out then. On Windows that is the folder, as [`new_database`] says.
pub fn close_database(path: &Path) -> io::Result<Guard> {
    #[cfg(unix)]
    for more in ["", "-wal", "-shm", "-journal"] {
        use std::os::unix::fs::PermissionsExt;
        let mut file = path.as_os_str().to_os_string();
        file.push(more);
        // Where this does not work, say on a filesystem without modes, what is
        // returned says so.
        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
    }
    let file = File::open(path)?;
    Ok(if cfg!(windows) {
        Guard::Folder
    } else {
        found_guard(&file, path)
    })
}

/// A new empty file at `path`, which must not exist. On Unix nobody else can
/// open it even while it is empty.
fn create(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Whether the file's mode lets another account in.
#[cfg(unix)]
fn is_open(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    Ok(file.metadata()?.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
fn is_open(_: &File) -> io::Result<bool> {
    Ok(false)
}

/// What guards the file just made at `path`. Some filesystems keep no modes
/// and give every file the same one.
#[cfg(unix)]
fn guard(file: &File, _: &Path) -> Guard {
    match is_open(file) {
        Ok(false) => Guard::Itself,
        _ => Guard::Folder,
    }
}

/// Gives the file just made at `path` an access list of its own.
#[cfg(windows)]
fn guard(_: &File, path: &Path) -> Guard {
    let (Ok(domain), Ok(user)) = (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) else {
        return Guard::Folder;
    };
    // SYSTEM and administrators by number: their names differ by language.
    let closed = icacls(
        path,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:F",
            "*S-1-5-32-544:F",
            &format!("{domain}\\{user}:F"),
        ],
    )
    .is_some();
    // The name is the environment's word. If it is another account's, this one
    // has just shut itself out, and the folder's list is put back.
    if closed && File::open(path).is_err() {
        icacls(path, &["/reset"]);
        return Guard::Folder;
    }
    if closed {
        Guard::Itself
    } else {
        Guard::Folder
    }
}

#[cfg(not(any(unix, windows)))]
fn guard(_: &File, _: &Path) -> Guard {
    Guard::Folder
}

/// What guards a file that was made some time ago. On Windows it is the folder
/// as soon as one entry of the file's list comes from there: icacls writes
/// `(I)` behind such an entry, in every language of Windows.
#[cfg(windows)]
fn found_guard(_: &File, path: &Path) -> Guard {
    match icacls(path, &[]) {
        Some(list) if !list.contains("(I)") => Guard::Itself,
        _ => Guard::Folder,
    }
}

#[cfg(not(windows))]
use guard as found_guard;

/// Whether what is at `path` belongs to this account or to the administrators of the
/// computer. Every account may make a folder at the root of a Windows drive, above what
/// all the others have there.
#[cfg(windows)]
pub fn is_ours(path: &Path) -> bool {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    #[link(name = "advapi32")]
    extern "system" {
        fn GetNamedSecurityInfoW(
            name: *const u16,
            kind: i32,
            what: u32,
            owner: *mut *mut c_void,
            group: *mut *mut c_void,
            list: *mut *mut c_void,
            audit: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn CheckTokenMembership(token: *mut c_void, account: *mut c_void, is: *mut i32) -> i32;
        fn IsWellKnownSid(account: *mut c_void, kind: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(what: *mut c_void) -> *mut c_void;
    }
    const FILE: i32 = 1;
    const OWNER: u32 = 1;
    const SYSTEM: i32 = 22;
    const ADMINISTRATORS: i32 = 26;
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut owner, mut descriptor, mut is) = (null_mut(), null_mut(), 0);
    // SAFETY: the name ends in a zero and outlives the call. The owner points into the
    // descriptor, which is ours until it is freed, once, at the end.
    unsafe {
        let none = null_mut();
        let failed = GetNamedSecurityInfoW(
            name.as_ptr(),
            FILE,
            OWNER,
            &mut owner,
            none,
            none.cast(),
            none.cast(),
            &mut descriptor,
        );
        if failed != 0 || owner.is_null() {
            return false;
        }
        let asked = CheckTokenMembership(null_mut(), owner, &mut is) != 0;
        let kinds = [SYSTEM, ADMINISTRATORS];
        let theirs = kinds
            .into_iter()
            .any(|kind| IsWellKnownSid(owner, kind) != 0);
        LocalFree(descriptor);
        asked && is != 0 || theirs
    }
}

/// Only an administrator writes to the root folder elsewhere.
#[cfg(not(windows))]
pub fn is_ours(_: &Path) -> bool {
    true
}

/// Windows' own tool for access lists. What it printed when it did what `args`
/// say; without any it prints the list.
#[cfg(windows)]
fn icacls(path: &Path, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    /// Without it a program that has no console would flash one.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // By its full path: this runs in whatever folder crag was started in.
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let out = Command::new(Path::new(&system).join("System32").join("icacls.exe"))
        .arg(path)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let done = out.status.success();
    done.then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-private-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn what_this_account_made_is_its_own() {
        let dir = folder("own");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(is_ours(&dir));
        assert_eq!(is_ours(&dir.join("absent")), !cfg!(windows));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_is_written_whole_and_replaced_whole_and_leaves_nothing_beside_it() {
        let dir = folder("whole");
        let path = dir.join("made/for it/a.token");
        write(&path, "first, and longer").unwrap();
        assert_eq!(read(&path).unwrap().text, "first, and longer");
        write(&path, "second").unwrap();
        let found = read(&path).unwrap();
        assert_eq!((found.text.as_str(), found.was_open), ("second", false));
        assert_eq!(names(path.parent().unwrap()), ["a.token"]);

        // What cannot be written leaves what was there, and nothing beside it.
        let taken = dir.join("taken");
        std::fs::create_dir_all(taken.join("full")).unwrap();
        assert!(write(&taken, "x").is_err());
        assert_eq!(names(&taken), ["full"]);
        assert!(!names(&dir).iter().any(|n| n.ends_with(".part")));
        assert_eq!(
            read(&dir.join("absent")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writers_at_the_same_moment_never_mix_their_texts() {
        let dir = folder("race");
        let path = dir.join("a.token");
        let texts: Vec<String> = (0..4u8)
            .map(|i| char::from(b'a' + i).to_string().repeat(9000))
            .collect();
        write(&path, &texts[0]).unwrap();
        std::thread::scope(|s| {
            for text in &texts {
                let path = &path;
                // On Windows a rename can lose to another one. That writer is
                // told, and the file stays whole.
                s.spawn(move || {
                    for _ in 0..5 {
                        let _ = write(path, text);
                    }
                });
            }
            for _ in 0..50 {
                if let Ok(found) = read(&path) {
                    assert!(texts.contains(&found.text), "{} bytes", found.text.len());
                }
            }
        });
        assert_eq!(names(&dir), ["a.token"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_another_program_has_open_for_a_moment_is_written() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = folder("held");
        let path = dir.join("a.token");
        write(&path, "one").unwrap();
        // It lets others read and write, and not give the name to another file.
        let mut how = std::fs::OpenOptions::new();
        let held = how.read(true).share_mode(1 | 2).open(&path).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });
        write(&path, "two").unwrap();
        assert_eq!(read(&path).unwrap().text, "two");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_database_that_is_there_is_left_as_it_is() {
        let dir = folder("database");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("engine.db");
        for _ in 0..2 {
            new_database(&path).unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE IF NOT EXISTS t (x); INSERT INTO t VALUES (1);")
                .unwrap();
        }
        let conn = rusqlite::Connection::open(&path).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
        drop(conn);
        let guard = close_database(&path).unwrap();
        assert_eq!(guard == Guard::Folder, cfg!(windows));
        assert!(close_database(&dir.join("absent.db")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        fn mode(path: &Path) -> u32 {
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777
        }

        #[test]
        fn a_secret_has_mode_0600_also_where_a_wider_one_was() {
            let dir = folder("mode");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("a.token");
            std::fs::write(&path, "old").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(guarded(&path).unwrap(), Guard::Folder);
            assert_eq!(write(&path, "new").unwrap(), Guard::Itself);
            assert_eq!(mode(&path), 0o600);
            assert_eq!(guarded(&path).unwrap(), Guard::Itself);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_file_others_can_read_is_closed_to_them_when_it_is_read() {
            let dir = folder("open");
            let path = dir.join("a.token");
            write(&path, "text").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
            let found = read(&path).unwrap();
            assert_eq!((found.text.as_str(), found.was_open), ("text", true));
            assert_eq!(mode(&path), 0o600);
            assert!(!read(&path).unwrap().was_open);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_new_database_and_the_files_sqlite_makes_beside_it_are_closed() {
            let dir = folder("wal");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("engine.db");
            new_database(&path).unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute_batch("CREATE TABLE t (x);").unwrap();
            for file in ["engine.db", "engine.db-wal", "engine.db-shm"] {
                assert_eq!(mode(&dir.join(file)), 0o600, "{file}");
            }
            // One an owner opened to a group stays so.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
            new_database(&path).unwrap();
            assert_eq!(mode(&path), 0o640);
            // Until it holds what other people's machines are let in with.
            let wal = dir.join("engine.db-wal");
            std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o640)).unwrap();
            assert_eq!(close_database(&path).unwrap(), Guard::Itself);
            assert_eq!((mode(&path), mode(&wal)), (0o600, 0o600));
            assert!(new_database(&dir.join("no folder/engine.db")).is_err());
            drop(conn);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_secret_has_an_access_list_of_its_own() {
        let dir = folder("list");
        let path = dir.join("a.token");
        assert_eq!(write(&path, "text").unwrap(), Guard::Itself);
        let out = std::process::Command::new("icacls")
            .arg(&path)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout).into_owned();
        // One line for each account let in, none of them from the folder.
        let list: Vec<&str> = out.lines().filter(|l| l.contains(":(")).collect();
        assert_eq!(list.len(), 3, "{out}");
        assert!(!out.contains("(I)"), "{out}");
        let user = std::env::var("USERNAME").unwrap();
        assert!(
            out.to_lowercase()
                .contains(&format!("\\{}:(f)", user.to_lowercase())),
            "{out}"
        );
        assert_eq!(read(&path).unwrap().text, "text");
        assert_eq!(guarded(&path).unwrap(), Guard::Itself);
        let plain = dir.join("plain");
        std::fs::write(&plain, "text").unwrap();
        assert_eq!(guarded(&plain).unwrap(), Guard::Folder);
        assert!(guarded(&dir.join("absent")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
