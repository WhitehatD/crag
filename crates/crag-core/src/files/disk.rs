//! Whether a path is a file on this machine's own disks.
//!
//! A path on another machine is never touched: a share that does not answer
//! holds whoever asks it for half a minute. So a path is walked from its root,
//! folder by folder, and each is looked up only once it is known to be here: not
//! a network drive, not a place where one is mounted, not a link to either.

use super::named::{full, rooted};
use std::collections::HashMap;

/// The most links one path is followed through.
const LINKS: u8 = 8;

/// What a path is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum There {
    File,
    /// A folder, by its path with every link followed.
    Folder(String),
    /// Nothing there, or neither a file nor a folder.
    Nothing,
    /// On another machine, or it may be: not looked up.
    Away,
}

/// Whether looking at `path`, which a call names that is made in `folder`, would ask another
/// computer. An agent reads such a path anywhere, a hook runs before anybody is asked
/// whether the call may be made, and Windows signs in to the computer that is named. One
/// the session works on is asked all the time.
pub fn is_far(path: &str, folder: &str) -> bool {
    let path = full(path, folder);
    // `//server/share`, `d:`, and nothing for `/`.
    let root = |path: &str| -> String {
        let names = if path.starts_with("//") { 4 } else { 1 };
        let root: Vec<&str> = path.split('/').take(names).collect();
        root.join("/").to_lowercase()
    };
    let is_there = path.starts_with("//") && root(&path) == root(&full(folder, ""));
    !is_there && Disk::default().there(&path) == There::Away
}

/// This machine's disks as one answer needs them: what was looked up is kept, so
/// ten files of one folder cost that folder once.
#[derive(Default)]
pub struct Disk {
    known: HashMap<String, There>,
    /// Where another machine's folders are mounted; read when first needed.
    mounts: Option<Vec<String>>,
}

impl Disk {
    /// Whether `path`, whole and with forward slashes, is a file here.
    pub fn is_file(&mut self, path: &str) -> bool {
        self.there(path) == There::File
    }

    pub fn there(&mut self, path: &str) -> There {
        self.walk(path, LINKS)
    }

    fn walk(&mut self, path: &str, links: u8) -> There {
        let (root, rest) = match path.as_bytes() {
            [b'/', b'/', ..] => return There::Away,
            [b'/', ..] => path.split_at(1),
            [_, b':', b'/', ..] => path.split_at(3),
            _ => return There::Nothing,
        };
        if !self.known.contains_key(root) {
            let is = match drive_is_here(root) {
                true => There::Folder(root.to_string()),
                false => There::Away,
            };
            self.known.insert(root.to_string(), is);
        }
        let mut is = self.known[root].clone();
        for name in rest.split('/').filter(|n| !n.is_empty()) {
            is = match is {
                There::Folder(at) => self.step(&at, name, links),
                There::Away => return There::Away,
                There::File | There::Nothing => return There::Nothing,
            };
        }
        is
    }

    /// What `name` is in the folder `at`.
    fn step(&mut self, at: &str, name: &str, links: u8) -> There {
        let path = format!("{}/{name}", at.trim_end_matches('/'));
        if let Some(is) = self.known.get(&path) {
            return is.clone();
        }
        let is = match self.mounts.get_or_insert_with(mounted).contains(&path) {
            true => There::Away,
            false => self.look(at, &path, links),
        };
        self.known.insert(path, is.clone());
        is
    }

    fn look(&mut self, at: &str, path: &str, links: u8) -> There {
        let Ok(is) = std::fs::symlink_metadata(path) else {
            return There::Nothing;
        };
        if is.is_file() {
            return There::File;
        }
        if is.is_dir() {
            return There::Folder(path.to_string());
        }
        if !is.is_symlink() || links == 0 {
            return There::Nothing;
        }
        let Ok(to) = std::fs::read_link(path) else {
            return There::Nothing;
        };
        let to = crate::paths::slash(to);
        // Windows writes where a link leads as `\\?\D:\a`, and a share as
        // `\\?\UNC\server\share`.
        let to = match to.strip_prefix("//?/") {
            Some(plain) if rooted(plain) => plain,
            _ => &to,
        };
        self.walk(&full(to, at), links - 1)
    }
}

/// Whether the drive `root` (`D:/`) is one of this machine's. Asks Windows, which
/// knows without asking the drive.
#[cfg(windows)]
fn drive_is_here(root: &str) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    // Removable, fixed, and a disk in memory; not a share (4), a disc (5), or a
    // letter nothing has (1).
    const HERE: [u32; 3] = [2, 3, 6];
    let root: Vec<u16> = root.replace('/', "\\").encode_utf16().chain([0]).collect();
    // SAFETY: a string that ends in a zero, alive for the length of the call.
    HERE.contains(&unsafe { GetDriveTypeW(root.as_ptr()) })
}

#[cfg(not(windows))]
fn drive_is_here(root: &str) -> bool {
    root == "/"
}

/// Where other machines' folders are mounted, and where the system would mount
/// one when it is touched.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn mounted() -> Vec<String> {
    away(&std::fs::read_to_string("/proc/self/mounts").unwrap_or_default())
}

#[cfg(any(target_os = "macos", target_os = "freebsd"))]
fn mounted() -> Vec<String> {
    // SAFETY: the first call only counts; the second is given room for as many
    // as it is told, and only those it says it filled are read.
    unsafe {
        let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT);
        let mut all: Vec<libc::statfs> = Vec::with_capacity(count.max(0) as usize + 4);
        let room = all.capacity() * std::mem::size_of::<libc::statfs>();
        let filled = libc::getfsstat(all.as_mut_ptr(), room as _, libc::MNT_NOWAIT);
        all.set_len(filled.max(0) as usize);
        all.iter()
            .filter(|m| m.f_flags as u64 & libc::MNT_LOCAL as u64 == 0)
            .map(|m| std::ffi::CStr::from_ptr(m.f_mntonname.as_ptr()))
            .map(|at| at.to_string_lossy().into_owned())
            .collect()
    }
}

/// Windows has none: a folder cannot be another machine's but through a link.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "freebsd"
)))]
fn mounted() -> Vec<String> {
    Vec::new()
}

/// The places in a Linux mount table that are another machine's.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn away(table: &str) -> Vec<String> {
    const NETWORK: [&str; 20] = [
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "smbfs",
        "ncpfs",
        "afs",
        "coda",
        "ceph",
        "gluster",
        "lustre",
        "beegfs",
        "gpfs",
        "pvfs2",
        "ocfs2",
        "gfs2",
        "davfs",
        "curlftpfs",
        "autofs",
        "sshfs",
    ];
    // What runs outside the kernel may be anything (sshfs, rclone, s3fs): only
    // these are known to be this machine's.
    const HERE: [&str; 7] = [
        "fuse.grpcfuse",
        "fuse.osxfs",
        "fuse.overlayfs",
        "fuse.fuse-overlayfs",
        "fuse.mergerfs",
        "fuse.ntfs-3g",
        "fuse.lxcfs",
    ];
    let network = |from: &str, kind: &str| {
        NETWORK.contains(&kind)
            || (kind.starts_with("fuse.") && !HERE.contains(&kind))
            // Android keeps its own shared storage this way.
            || (kind == "fuse" && from != "/dev/fuse")
    };
    table
        .lines()
        .filter_map(|line| {
            let mut at = line.split(' ');
            let (from, on, kind) = (at.next()?, at.next()?, at.next()?);
            network(from, kind).then(|| on.replace("\\040", " "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::slash;

    fn folder(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!("crag-disk-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("in")).unwrap();
        std::fs::write(dir.join("in/a b.rs"), "x").unwrap();
        slash(dir.canonicalize().unwrap())
            .trim_start_matches("//?/")
            .to_string()
    }

    #[test]
    fn another_computer_is_only_asked_for_where_the_session_works() {
        let here = std::env::temp_dir();
        let here = slash(&here);
        let started = std::time::Instant::now();
        // Nothing answers there: asking would take half a minute.
        for far in [r"\\192.0.2.1\share\a.txt", "//192.0.2.1/share/a.txt"] {
            assert!(is_far(far, &here), "{far}");
            assert!(is_far(far, "//192.0.2.1/other"));
            assert!(!is_far(far, "//192.0.2.1/Share/work"));
        }
        assert!(!is_far("a.txt", "//192.0.2.1/share/work"));
        assert!(!is_far("a.txt", &here) && !is_far("gone/a.txt", &here));
        assert!(started.elapsed().as_secs() < 5);
    }

    #[test]
    fn a_path_is_a_file_a_folder_or_nothing() {
        let dir = folder("is");
        let mut disk = Disk::default();
        let mut there = |rest: &str| disk.there(&format!("{dir}{rest}"));
        assert_eq!(there("/in/a b.rs"), There::File);
        assert_eq!(there("/in"), There::Folder(format!("{dir}/in")));
        assert_eq!(there("/in/b.rs"), There::Nothing);
        assert_eq!(there("/in/a b.rs/c"), There::Nothing);
        assert_eq!(disk.there("in/a b.rs"), There::Nothing, "not whole");
        // What was looked up is not looked up again: this answer has one disk.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(disk.is_file(&format!("{dir}/in/a b.rs")));
    }

    #[test]
    fn another_machines_files_are_never_looked_up() {
        let dir = folder("away");
        for path in ["//server/share/a.rs", "//?/UNC/server/share/a.rs", "//"] {
            assert_eq!(Disk::default().there(path), There::Away, "{path}");
        }
        // It is there, and still not said to be: it was not looked at.
        let mut disk = Disk {
            mounts: Some(vec![format!("{dir}/in")]),
            ..Default::default()
        };
        assert_eq!(disk.there(&format!("{dir}/in/a b.rs")), There::Away);
        assert_eq!(disk.there(&format!("{dir}/in")), There::Away);
        assert_eq!(disk.there(&format!("{dir}/none")), There::Nothing);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_but_not_to_another_machine() {
        let dir = folder("links");
        let link = |to: &str, name: &str| {
            std::os::unix::fs::symlink(to, format!("{dir}/{name}")).unwrap();
        };
        link("in", "near");
        link(&format!("{dir}/in"), "whole");
        link("near/a b.rs", "file");
        link("round", "round");
        link("//server/share", "far");
        link("mounted/x", "farther");
        let mut disk = Disk {
            mounts: Some(vec![format!("{dir}/mounted")]),
            ..Default::default()
        };
        let mut there = |rest: &str| disk.there(&format!("{dir}/{rest}"));
        assert_eq!(there("near/a b.rs"), There::File);
        assert_eq!(there("whole/a b.rs"), There::File);
        assert_eq!(there("file"), There::File);
        assert_eq!(there("round"), There::Nothing);
        assert_eq!(there("far/a.rs"), There::Away);
        assert_eq!(there("farther/a.rs"), There::Away);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_mount_table_says_which_folders_are_another_machines() {
        let table = "\
/dev/sda1 / ext4 rw 0 0
nas:/home /home/ana nfs4 rw 0 0
//nas/x /mnt/my\\040share cifs rw 0 0
ana@host: /mnt/ssh fuse.sshfs rw 0 0
/dev/fuse /storage/emulated fuse rw 0 0
grpcfuse /work fuse.grpcfuse rw 0 0
https://dav/ /mnt/dav fuse rw 0 0
systemd-1 /net autofs rw 0 0
C:\\134 /mnt/c 9p rw 0 0
short line";
        let want = ["/home/ana", "/mnt/my share", "/mnt/ssh", "/mnt/dav", "/net"];
        assert_eq!(away(table), want);
    }
}
