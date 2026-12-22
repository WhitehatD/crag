//! How much room is left where a file is.

use std::path::Path;

/// The bytes this user may still write in folder `dir`, when the system says.
#[cfg(unix)]
pub fn left(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let dir = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut said = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `dir` ends in a nought, and `said` is what the call fills.
    let said = unsafe {
        if libc::statvfs(dir.as_ptr(), said.as_mut_ptr()) != 0 {
            return None;
        }
        said.assume_init()
    };
    #[allow(clippy::unnecessary_cast, reason = "their width differs by system")]
    Some(said.f_bavail as u64 * said.f_frsize as u64)
}

#[cfg(windows)]
pub fn left(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            mine: *mut u64,
            all: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let dir: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut mine = 0;
    let none = std::ptr::null_mut();
    // SAFETY: `dir` ends in a nought, `mine` is filled, and the other two may be
    // null.
    let said = unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut mine, none, none) };
    (said != 0).then_some(mine)
}

#[cfg(not(any(unix, windows)))]
pub fn left(_dir: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_folder_has_room_and_one_that_is_not_there_says_nothing() {
        let dir = std::env::temp_dir();
        assert!(super::left(&dir).is_some_and(|n| n > 0));
        assert_eq!(super::left(&dir.join("crag-no-such-folder")), None);
    }
}
