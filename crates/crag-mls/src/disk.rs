//! A directory of small secret files, for one user of the machine.
//!
//! Several processes may use it at once: a change takes the lock, and a file
//! is replaced whole, so a reader needs none.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use zeroize::Zeroizing;

/// How long another program may have hold of a file before that is an error.
const PATIENCE: Duration = Duration::from_secs(1);

pub(crate) struct Dir(PathBuf);

/// Held for the length of a change; dropping it lets the next one start.
pub(crate) struct Lock(#[allow(dead_code)] File);

impl Dir {
    /// Opens the directory, or makes it. It is closed to other users before
    /// the lock file is made, so a directory that has one is known to be.
    pub fn open(path: &Path) -> io::Result<Dir> {
        let dir = Dir(path.to_owned());
        let lock = dir.0.join("lock");
        if !lock.exists() {
            on_file("make", &lock, || {
                fs::create_dir_all(path)?;
                owner_only(path)?;
                create(&lock)
            })?;
        }
        Ok(dir)
    }

    pub fn lock(&self) -> io::Result<Lock> {
        let path = self.0.join("lock");
        on_file("lock", &path, || {
            let file = OpenOptions::new().write(true).open(&path)?;
            file.lock()?;
            Ok(Lock(file))
        })
    }

    pub fn read(&self, name: &str) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let path = self.0.join(name);
        match on_file("read", &path, || fs::read(&path)) {
            Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// How long ago a file was written, or nothing if it is not there or was
    /// written in the future.
    pub fn age(&self, name: &str) -> io::Result<Option<Duration>> {
        let path = self.0.join(name);
        match on_file("read", &path, || fs::metadata(&path)?.modified()) {
            Ok(written) => Ok(SystemTime::now().duration_since(written).ok()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Replaces a file. After a crash or a power cut it is the old one or the
    /// new one, whole.
    pub fn write(&self, _: &Lock, name: &str, bytes: &[u8]) -> io::Result<()> {
        let (partial, path) = (self.0.join("partial"), self.0.join(name));
        on_file("write", &partial, || {
            let mut file = create(&partial)?;
            file.write_all(bytes)?;
            file.sync_all()
        })?;
        on_file("replace", &path, || fs::rename(&partial, &path))?;
        // On Unix the new name is on disk only once the directory is.
        #[cfg(unix)]
        on_file("save", &self.0, || File::open(&self.0)?.sync_all())?;
        Ok(())
    }

    pub fn remove(&self, _: &Lock, name: &str) -> io::Result<()> {
        let path = self.0.join(name);
        match on_file("remove", &path, || fs::remove_file(&path)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Removes the files whose name starts with `prefix` and that were last
    /// written longer than `age` ago.
    pub fn remove_older(&self, lock: &Lock, prefix: &str, age: Duration) -> io::Result<()> {
        for entry in on_file("read", &self.0, || fs::read_dir(&self.0))? {
            let name = entry?.file_name();
            let Some(name) = name.to_str().filter(|name| name.starts_with(prefix)) else {
                continue;
            };
            if self.age(name)?.is_some_and(|written| written > age) {
                self.remove(lock, name)?;
            }
        }
        Ok(())
    }
}

/// Does something to a file that can be done again, and says what and to which
/// file if it fails.
///
/// Windows refuses it for as long as another program has hold of the file in
/// certain ways, as a virus scanner or an indexer has of one that was just
/// written. They are soon done, so it is tried again.
fn on_file<T>(what: &str, path: &Path, step: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let start = Instant::now();
    loop {
        let error = match step() {
            Ok(done) => return Ok(done),
            Err(error) => error,
        };
        // ERROR_ACCESS_DENIED and ERROR_SHARING_VIOLATION.
        let held = cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32));
        if !held || start.elapsed() > PATIENCE {
            let text = format!("cannot {what} {}: {error}", path.display());
            return Err(io::Error::new(error.kind(), text));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// An empty file only its owner can read.
fn create(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

#[cfg(unix)]
fn owner_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// Gives the directory an access list with one entry, for the user this
/// process runs as, that what is made inside inherits. What the directory
/// itself inherited is dropped: outside a user's profile, Windows lets every
/// user of the machine read a new directory.
#[cfg(windows)]
#[allow(unsafe_code)]
fn owner_only(path: &Path) -> io::Result<()> {
    use std::mem::size_of_val;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        AddAccessAllowedAceEx, GetTokenInformation, InitializeAcl, TokenUser, ACL, ACL_REVISION,
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
        PROTECTED_DACL_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn check(succeeded: i32) -> io::Result<()> {
        match succeeded {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // A user's identifier is at most 68 bytes; both buffers hold one and the
    // header before it, aligned as the pointers and words in them need.
    let mut user = [0u64; 16];
    let mut acl = [0u64; 16];
    // SAFETY: every pointer is to a buffer above that outlives the call, given
    // with its true size, and is read as a type only after the call that
    // fills it with that type succeeded. `sid` points into `user`.
    unsafe {
        let mut token = null_mut();
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let mut used = 0;
        let got = check(GetTokenInformation(
            token,
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of_val(&user) as u32,
            &mut used,
        ));
        CloseHandle(token);
        got?;
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;

        let list = acl.as_mut_ptr().cast::<ACL>();
        check(InitializeAcl(list, size_of_val(&acl) as u32, ACL_REVISION))?;
        check(AddAccessAllowedAceEx(
            list,
            ACL_REVISION,
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
            FILE_ALL_ACCESS,
            sid,
        ))?;
        match SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            list,
            null(),
        ) {
            0 => Ok(()),
            code => Err(io::Error::from_raw_os_error(code as i32)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a/keys");
        (temp, path)
    }

    #[test]
    fn a_file_is_replaced_whole_while_others_read_it() {
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        assert!(dir.read("x").unwrap().is_none());
        dir.write(&dir.lock().unwrap(), "x", &[0; 5000]).unwrap();
        std::thread::scope(|scope| {
            for value in 1..=4u8 {
                let path = &path;
                scope.spawn(move || {
                    let dir = Dir::open(path).unwrap();
                    for _ in 0..10 {
                        let bytes = dir.read("x").unwrap().unwrap();
                        assert_eq!(*bytes, vec![bytes[0]; 5000]);
                        let lock = dir.lock().unwrap();
                        dir.write(&lock, "x", &[value; 5000]).unwrap();
                        assert_eq!(dir.read("x").unwrap().unwrap()[0], value);
                    }
                });
            }
        });
        let lock = dir.lock().unwrap();
        dir.remove(&lock, "x").unwrap();
        dir.remove(&lock, "x").unwrap();
        assert!(dir.read("x").unwrap().is_none());
    }

    #[test]
    fn only_old_files_of_the_kind_are_removed() {
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        let lock = dir.lock().unwrap();
        let day = Duration::from_secs(24 * 3600);
        for (name, days) in [("a-old", 3), ("a-new", 1), ("b-old", 3)] {
            dir.write(&lock, name, b"").unwrap();
            let file = OpenOptions::new().write(true).open(path.join(name));
            let time = SystemTime::now() - day * days;
            file.unwrap().set_modified(time).unwrap();
        }
        dir.remove_older(&lock, "a-", day * 2).unwrap();
        let left = ["a-old", "a-new", "b-old"].map(|name| dir.read(name).unwrap().is_some());
        assert_eq!(left, [false, true, true]);
    }

    #[test]
    fn an_error_says_what_failed_and_on_which_file() {
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        let lock = dir.lock().unwrap();
        fs::create_dir(path.join("x")).unwrap();
        for (error, what) in [
            (dir.read("x").map(|_| ()), "cannot read"),
            (dir.write(&lock, "x", b""), "cannot replace"),
            (dir.remove(&lock, "x"), "cannot remove"),
        ] {
            let error = error.unwrap_err().to_string();
            assert!(error.starts_with(what) && error.contains("x: "), "{error}");
        }
    }

    /// As a virus scanner does with a file it reads, or an indexer.
    #[cfg(windows)]
    #[test]
    fn another_program_may_have_a_file_for_a_moment() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        let lock = dir.lock().unwrap();
        // Nobody else may open the file, or delete it, or put another there.
        let hold = || {
            let mut alone = OpenOptions::new();
            let file = alone.read(true).share_mode(0).open(path.join("x"));
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(file.unwrap());
            });
        };
        dir.write(&lock, "x", b"1").unwrap();
        hold();
        dir.write(&lock, "x", b"2").unwrap();
        hold();
        assert_eq!(**dir.read("x").unwrap().unwrap(), *b"2");
        hold();
        dir.remove(&lock, "x").unwrap();
        assert!(dir.read("x").unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        dir.write(&dir.lock().unwrap(), "x", b"secret").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o700);
        assert_eq!(mode(&path.join("x")), 0o600);
        assert_eq!(mode(&path.join("lock")), 0o600);
    }

    #[cfg(windows)]
    #[test]
    fn only_the_owner_can_read() {
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        dir.write(&dir.lock().unwrap(), "x", b"secret").unwrap();
        let user = std::process::Command::new("whoami").output().unwrap();
        let user = String::from_utf8_lossy(&user.stdout).trim().to_lowercase();
        for (path, flags) in [(path.clone(), "(OI)(CI)(F)"), (path.join("x"), "(I)(F)")] {
            let list = std::process::Command::new("icacls").arg(&path).output();
            let list = String::from_utf8_lossy(&list.unwrap().stdout).to_lowercase();
            // One entry for each "name:(rights)", after the path itself.
            let list = list.replace(&path.to_str().unwrap().to_lowercase(), "");
            assert_eq!(list.matches(":(").count(), 1, "{list}");
            let entry = format!("{user}:{}", flags.to_lowercase());
            assert!(list.contains(&entry), "{list}");
        }
    }
}
