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
    /// Opens the directory, or makes it.
    ///
    /// What is in it says nothing about who made it. So each time it is looked
    /// at whose it is, because its owner can let anyone in later, and whether
    /// others can open it now.
    pub fn open(path: &Path) -> io::Result<Dir> {
        let lock = path.join("lock");
        on_file("open", path, || {
            let new = !lock.exists();
            if new {
                fs::create_dir_all(path)?;
            }
            let refused = |why| Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
            if !access(path)?.ours {
                return refused("it belongs to another user");
            }
            if new {
                owner_only(path)?;
            }
            if !access(path)?.closed {
                return refused("other users can open it");
            }
            // Last, so that a crash before it has all of this done again.
            // Another process may have made it by now.
            if new {
                new_file().create(true).open(&lock)?;
            }
            Ok(())
        })?;
        Ok(Dir(path.to_owned()))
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
        self.put(name, bytes, None)
    }

    /// Replaces a file by one that counts as old as it was.
    pub fn edit(&self, _: &Lock, name: &str, bytes: &[u8]) -> io::Result<()> {
        let path = self.0.join(name);
        let written = on_file("read", &path, || fs::metadata(&path)?.modified())?;
        self.put(name, bytes, Some(written))
    }

    fn put(&self, name: &str, bytes: &[u8], written: Option<SystemTime>) -> io::Result<()> {
        let partial = self.0.join("partial");
        on_file("write", &partial, || {
            // Never into one that is there: a crash left it, or someone who
            // could write here before and has it open.
            remove(&partial)?;
            let mut file = new_file().create_new(true).open(&partial)?;
            file.write_all(bytes)?;
            if let Some(written) = written {
                file.set_modified(written)?;
            }
            file.sync_all()
        })?;
        self.name(&partial, name)
    }

    /// Gives a file another name.
    pub fn rename(&self, _: &Lock, from: &str, to: &str) -> io::Result<()> {
        self.name(&self.0.join(from), to)
    }

    fn name(&self, file: &Path, name: &str) -> io::Result<()> {
        let path = self.0.join(name);
        on_file("replace", &path, || fs::rename(file, &path))?;
        // On Unix the new name is on disk only once the directory is.
        #[cfg(unix)]
        on_file("save", &self.0, || File::open(&self.0)?.sync_all())?;
        Ok(())
    }

    pub fn remove(&self, _: &Lock, name: &str) -> io::Result<()> {
        let path = self.0.join(name);
        on_file("remove", &path, || remove(&path))
    }

    /// The files whose name starts with `prefix`, and the [age](Dir::age) of
    /// each. The last one written comes first, and any without an age last.
    pub fn list(&self, prefix: &str) -> io::Result<Vec<(String, Option<Duration>)>> {
        let mut files = Vec::new();
        for entry in on_file("read", &self.0, || fs::read_dir(&self.0))? {
            let name = entry?.file_name();
            if let Some(name) = name.to_str().filter(|name| name.starts_with(prefix)) {
                files.push((name.to_owned(), self.age(name)?));
            }
        }
        files.sort_by_key(|(_, age)| age.unwrap_or(Duration::MAX));
        Ok(files)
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

/// To write to a file that, if it is made, only its owner can read.
fn new_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Who can get into a directory.
struct Access {
    /// It belongs to the user this process runs as.
    ours: bool,
    /// Nobody but that user can open it.
    closed: bool,
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn access(path: &Path) -> io::Result<Access> {
    use std::os::unix::fs::MetadataExt;
    let dir = fs::metadata(path)?;
    // SAFETY: it takes nothing and always succeeds.
    let user = unsafe { libc::geteuid() };
    Ok(Access {
        ours: dir.uid() == user,
        closed: dir.mode() & 0o077 == 0,
    })
}

#[cfg(unix)]
fn owner_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

/// The user this process runs as: Windows' TOKEN_USER, which points to the
/// user's identifier further on in the same bytes. An identifier is at most 68
/// bytes, and words keep the pointer aligned.
#[cfg(windows)]
struct User(Box<[u64; 16]>);

#[cfg(windows)]
#[allow(unsafe_code)]
impl User {
    fn current() -> io::Result<User> {
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let mut user = Box::new([0u64; 16]);
        let (mut token, mut used) = (null_mut(), 0);
        // SAFETY: both calls write to the buffers given, which outlive them,
        // and the second is told the true size of its own.
        unsafe {
            check(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            let got = check(GetTokenInformation(
                token,
                TokenUser,
                user.as_mut_ptr().cast(),
                size_of_val(&*user) as u32,
                &mut used,
            ));
            CloseHandle(token);
            got?;
        }
        Ok(User(user))
    }

    fn sid(&self) -> windows_sys::Win32::Security::PSID {
        use windows_sys::Win32::Security::TOKEN_USER;
        // SAFETY: `current` had Windows fill the bytes with this type.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }
}

#[cfg(windows)]
fn check(succeeded: i32) -> io::Result<()> {
    match succeeded {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Closed is what [`owner_only`] makes: one entry in the access list, that
/// lets this user in. What a program with an administrator's rights makes
/// belongs to all administrators, who can open anything as it is.
#[cfg(windows)]
#[allow(unsafe_code)]
fn access(path: &Path) -> io::Result<Access> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        EqualSid, GetAce, IsWellKnownSid, WinBuiltinAdministratorsSid, ACCESS_ALLOWED_ACE,
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    };
    /// The kind of an entry that allows something.
    const ALLOWED: u8 = 0;

    let user = User::current()?;
    let (mut owner, mut list) = (null_mut(), null_mut());
    let (mut descriptor, mut entry) = (null_mut(), null_mut());
    // SAFETY: the first call points `owner` and `list` into `descriptor`, which
    // is freed after their last use. A list that is not there is a null
    // pointer. An entry is read as one that allows something only after its
    // header, which all kinds begin with, says so.
    unsafe {
        match GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut list,
            null_mut(),
            &mut descriptor,
        ) {
            0 => {}
            code => return Err(io::Error::from_raw_os_error(code as i32)),
        }
        let ours = EqualSid(owner, user.sid()) != 0
            || IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0;
        let closed =
            !list.is_null() && (*list).AceCount == 1 && GetAce(list, 0, &mut entry) != 0 && {
                let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                (*entry).Header.AceType == ALLOWED
                    && EqualSid((&raw mut (*entry).SidStart).cast(), user.sid()) != 0
            };
        LocalFree(descriptor);
        Ok(Access { ours, closed })
    }
}

/// Gives the directory an access list with one entry, for the user this
/// process runs as, that what is made inside inherits. What the directory
/// itself inherited is dropped: outside a user's profile, Windows lets every
/// user of the machine read a new directory.
#[cfg(windows)]
#[allow(unsafe_code)]
fn owner_only(path: &Path) -> io::Result<()> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Security::Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        AddAccessAllowedAceEx, InitializeAcl, ACL, ACL_REVISION, CONTAINER_INHERIT_ACE,
        DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE, PROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;

    let user = User::current()?;
    // Room for the list's header and an entry with the longest identifier.
    let mut acl = [0u64; 16];
    // SAFETY: every pointer is to a buffer that outlives the call, given with
    // its true size.
    unsafe {
        let list = acl.as_mut_ptr().cast::<ACL>();
        check(InitializeAcl(list, size_of_val(&acl) as u32, ACL_REVISION))?;
        check(AddAccessAllowedAceEx(
            list,
            ACL_REVISION,
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
            FILE_ALL_ACCESS,
            user.sid(),
        ))?;
        match SetNamedSecurityInfoW(
            wide(path).as_ptr(),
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
    fn files_of_a_kind_come_newest_first_and_an_edited_one_stays_as_old() {
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        let lock = dir.lock().unwrap();
        const DAY: Duration = Duration::from_secs(24 * 3600);
        let now = SystemTime::now();
        for (name, time) in [
            ("a-old", now - DAY * 3),
            ("a-new", now - DAY),
            ("b-old", now - DAY * 3),
            ("a-ahead", now + DAY),
        ] {
            dir.write(&lock, name, b"").unwrap();
            let file = OpenOptions::new().write(true).open(path.join(name));
            file.unwrap().set_modified(time).unwrap();
        }
        dir.edit(&lock, "a-old", b"changed").unwrap();
        assert_eq!(**dir.read("a-old").unwrap().unwrap(), *b"changed");
        let days = |age: Option<Duration>| age.map(|age| age.as_secs() / DAY.as_secs());
        let list = dir.list("a-").unwrap();
        let list: Vec<_> = list.iter().map(|(n, age)| (&**n, days(*age))).collect();
        assert_eq!(
            list,
            [("a-new", Some(1)), ("a-old", Some(3)), ("a-ahead", None)]
        );

        dir.rename(&lock, "a-old", "b-old").unwrap();
        assert!(dir.read("a-old").unwrap().is_none());
        assert_eq!(**dir.read("b-old").unwrap().unwrap(), *b"changed");
    }

    fn refused(path: &Path, why: &str) {
        let error = Dir::open(path).map(|_| ()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let error = error.to_string();
        assert!(
            error.starts_with("cannot open") && error.ends_with(why),
            "{error}"
        );
    }

    /// Someone who made the directory first, with a lock file in it so that it
    /// looks like one of ours, could read everything that was put there.
    #[test]
    fn a_directory_others_can_open_is_refused() {
        let (_temp, path) = dir();
        fs::create_dir_all(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(path.join("lock"), b"").unwrap();
        refused(&path, "other users can open it");

        // One without a lock file is this user's to close, and stays closed.
        fs::remove_file(path.join("lock")).unwrap();
        Dir::open(&path).unwrap();
        Dir::open(&path).unwrap();
    }

    #[test]
    fn a_directory_of_another_user_is_refused_and_left_as_it_is() {
        #[cfg(windows)]
        let theirs = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        #[cfg(unix)]
        let theirs = PathBuf::from("/usr");
        // In a container everything may be root's, who can give things away.
        #[cfg(unix)]
        let (_temp, given) = dir();
        #[cfg(unix)]
        let theirs = match access(&theirs).unwrap().ours {
            true => {
                fs::create_dir_all(&given).unwrap();
                std::os::unix::fs::chown(&given, Some(65534), None).unwrap();
                given
            }
            false => theirs,
        };
        refused(&theirs, "it belongs to another user");
        assert!(!theirs.join("lock").exists());
    }

    /// Whoever could write here before may have left a file and kept it open.
    #[test]
    fn nothing_is_written_into_a_file_that_was_there() {
        let (_temp, path) = dir();
        let dir = Dir::open(&path).unwrap();
        fs::write(path.join("partial"), b"before").unwrap();
        fs::hard_link(path.join("partial"), path.join("theirs")).unwrap();
        dir.write(&dir.lock().unwrap(), "x", b"secret").unwrap();
        assert_eq!(fs::read(path.join("theirs")).unwrap(), b"before");
        assert_eq!(fs::read(path.join("x")).unwrap(), b"secret");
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
    #[expect(clippy::disallowed_methods, reason = "this crate has no `start`")]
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
