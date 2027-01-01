//! Putting a program in the place of another one that is running.
//!
//! A hook can be started at any moment, so the program's path has to lead to a whole
//! program all the while: the old one until one instant, and the new one from then on.
//! What runs goes on running with the file it was started from.

use std::io;
use std::path::{Path, PathBuf};

/// Gives the file `new` the name `at`. The program that had it stays under the name that is
/// returned, beside it, and begins with `old`.
pub fn swap(new: &Path, at: &Path, old: &Path) -> io::Result<PathBuf> {
    let old = free(old);
    // The old one gets a second name first. Where a file can have only one, it is copied.
    if std::fs::hard_link(at, &old).is_err() {
        std::fs::copy(at, &old)?;
    }
    match over(new, at) {
        Ok(()) => {
            settle(at);
            Ok(old)
        }
        Err(why) => two_steps(new, at, &old).map_err(|_| why).map(|()| old),
    }
}

/// A name like this that nothing has. One that is still running on Windows keeps its file.
fn free(name: &Path) -> PathBuf {
    let mut free = name.to_path_buf();
    for n in 2.. {
        match std::fs::remove_file(&free) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {}
            _ => break,
        }
        let mut next = name.as_os_str().to_owned();
        next.push(format!("-{n}"));
        free = next.into();
    }
    free
}

/// For a Windows, or a disk, that has no one step: the old one is moved away, and comes back
/// if the new one cannot take its place.
fn two_steps(new: &Path, at: &Path, old: &Path) -> io::Result<()> {
    std::fs::remove_file(old)?;
    std::fs::rename(at, old)?;
    std::fs::rename(new, at).inspect_err(|_| {
        let _ = std::fs::rename(old, at);
    })
}

/// A new name is only on the disk once its folder is.
fn settle(at: &Path) {
    #[cfg(unix)]
    if let Some(folder) = at.parent().and_then(|f| std::fs::File::open(f).ok()) {
        let _ = folder.sync_all();
    }
    #[cfg(not(unix))]
    let _ = at;
}

#[cfg(unix)]
fn over(new: &Path, at: &Path) -> io::Result<()> {
    std::fs::rename(new, at)
}

/// Windows refuses to put a file in the place of one that runs, unless it is asked for what
/// a rename does everywhere else (Windows 10, 1709 and later). A program that looks for
/// viruses can hold a new file for a moment.
#[cfg(windows)]
fn over(new: &Path, at: &Path) -> io::Result<()> {
    let mut again = 50;
    loop {
        match windows::rename_over(new, at) {
            Err(e) if again > 0 && matches!(e.raw_os_error(), Some(5 | 32)) => {
                again -= 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileInformationByHandle(
            file: *mut c_void,
            class: i32,
            info: *const c_void,
            size: u32,
        ) -> i32;
    }

    /// `FILE_RENAME_INFO`, before the name.
    #[repr(C)]
    struct Head {
        flags: u32,
        root: *mut c_void,
        /// Of the name, in bytes.
        length: u32,
    }

    pub fn rename_over(new: &Path, at: &Path) -> io::Result<()> {
        const DELETE: u32 = 0x0001_0000;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const FILE_RENAME_INFO_EX: i32 = 22;
        const REPLACE_IF_EXISTS: u32 = 1;
        const POSIX_SEMANTICS: u32 = 2;
        let file = std::fs::File::options()
            .access_mode(DELETE | SYNCHRONIZE)
            .open(new)?;
        let name: Vec<u16> = std::path::absolute(at)?.as_os_str().encode_wide().collect();
        let head = Head {
            flags: REPLACE_IF_EXISTS | POSIX_SEMANTICS,
            root: std::ptr::null_mut(),
            length: (name.len() * 2) as u32,
        };
        // The name begins right behind the length, and a zero ends it.
        let start = std::mem::offset_of!(Head, length) + 4;
        let size = (start + name.len() * 2 + 2).max(size_of::<Head>());
        let mut info = vec![0u64; size.div_ceil(8)];
        // SAFETY: the buffer is as long as the head and the name together, and aligned for
        // the head; the two do not overlap with what they are copied from.
        let done = unsafe {
            let to = info.as_mut_ptr().cast::<u8>();
            std::ptr::addr_of_mut!((*to.cast::<Head>()).flags).write(head.flags);
            std::ptr::addr_of_mut!((*to.cast::<Head>()).root).write(head.root);
            std::ptr::addr_of_mut!((*to.cast::<Head>()).length).write(head.length);
            let bytes = name.as_ptr().cast::<u8>();
            std::ptr::copy_nonoverlapping(bytes, to.add(start), name.len() * 2);
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FILE_RENAME_INFO_EX,
                to.cast(),
                size as u32,
            )
        };
        match done {
            0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }
}

/// How much room there is on the disk of `folder` for this account, in bytes. `None` where
/// that cannot be told.
pub fn room(folder: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
        let mut said = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: the path ends in a zero, and the answer is read only when there is one.
        let said = unsafe {
            (libc::statvfs(path.as_ptr(), said.as_mut_ptr()) == 0).then(|| said.assume_init())?
        };
        #[allow(clippy::unnecessary_cast, reason = "they differ from system to system")]
        Some((said.f_bavail as u64).saturating_mul(said.f_frsize as u64))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                folder: *const u16,
                free: *mut u64,
                all: *mut u64,
                free_of_all: *mut u64,
            ) -> i32;
        }
        let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        let none = std::ptr::null_mut();
        // SAFETY: the path ends in a zero, and the two answers nobody wants may be null.
        let said = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, none, none) };
        (said != 0).then_some(free)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-place-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_new_one_is_there_and_the_old_one_beside_it() {
        let dir = place("swap");
        let (new, at) = (dir.join("new"), dir.join("crag"));
        std::fs::write(&new, "new").unwrap();
        std::fs::write(&at, "old").unwrap();
        let old = swap(&new, &at, &dir.join("crag.old-1")).unwrap();
        assert_eq!((read(&at), read(&old)), ("new".into(), "old".into()));
        assert!(!new.exists());
        // And the way back is the same.
        swap(&old, &at, &dir.join("crag.old-2")).unwrap();
        assert_eq!(read(&at), "old");
        assert_eq!(read(&dir.join("crag.old-2")), "new");
    }

    #[test]
    fn what_cannot_be_put_there_leaves_everything_as_it_was() {
        let dir = place("none");
        let at = dir.join("crag");
        std::fs::write(&at, "old").unwrap();
        assert!(swap(&dir.join("not there"), &at, &dir.join("crag.old-1")).is_err());
        assert_eq!(read(&at), "old");
    }

    /// The path never leads to nothing, however often it is looked at meanwhile.
    #[test]
    fn whoever_looks_meanwhile_finds_a_whole_one() {
        let dir = place("whole");
        let at = dir.join("crag");
        std::fs::write(&at, "x".repeat(4096)).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let looks = s.spawn(|| {
                let mut looked = 0;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    assert!(at.exists(), "gone at look {looked}");
                    looked += 1;
                }
                looked
            });
            for n in 0..100 {
                let new = dir.join("new");
                std::fs::write(&new, n.to_string().repeat(2048)).unwrap();
                swap(&new, &at, &dir.join("crag.old-1")).unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(looks.join().unwrap() > 100);
        });
    }

    #[test]
    fn a_program_that_runs_gives_up_its_place_and_goes_on() {
        let dir = place("runs");
        let ending = std::env::consts::EXE_SUFFIX;
        let at = dir.join(format!("crag{ending}"));
        std::fs::copy(std::env::current_exe().unwrap(), &at).unwrap();
        let mut running = crag_core::start::program(&at)
            .args(["--exact", "update::place::tests::waits", "--ignored"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let new = dir.join("new");
        std::fs::write(&new, "new").unwrap();
        let old = swap(&new, &at, &dir.join("crag.old-1")).unwrap();
        assert_eq!(read(&at), "new");
        assert!(running.try_wait().unwrap().is_none(), "it goes on");
        // A second time while the first is still there: that one keeps its name.
        std::fs::write(&new, "newer").unwrap();
        let second = swap(&new, &at, &dir.join("crag.old-1")).unwrap();
        assert_eq!(read(&at), "newer");
        assert_eq!(read(&second), "new");
        drop(running.stdin.take());
        assert!(running.wait().unwrap().success());
        drop(old);
    }

    #[test]
    #[ignore = "another test starts it"]
    fn waits() {
        let _ = std::io::stdin().read_line(&mut String::new());
    }

    #[test]
    fn a_disk_says_how_much_room_it_has() {
        assert!(room(&std::env::temp_dir()).is_some_and(|n| n > 0));
        assert_eq!(room(Path::new("/no/such/folder/anywhere")), None);
    }
}
