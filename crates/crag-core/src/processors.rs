//! How many processors there are to work on.

/// How many processors this process may run on.
pub fn count() -> usize {
    let all = std::thread::available_parallelism().map_or(1, |n| n.get());
    bound_to().map_or(all, |some| some.min(all))
}

/// How many the process was bound to, by whoever started it for one. Rust asks Linux for that,
/// and Windows only for how many there are. None where nothing is known of it.
#[cfg(windows)]
fn bound_to() -> Option<usize> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessAffinityMask(
            process: *mut std::ffi::c_void,
            process_may: *mut usize,
            system_has: *mut usize,
        ) -> i32;
    }
    let (mut may, mut has) = (0, 0);
    // SAFETY: the pseudo-handle of this process, which is always valid, and two numbers to
    // write to.
    let is_known = unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut may, &mut has) } != 0;
    is_known.then(|| in_mask(may, has)).flatten()
}

/// How many processors `may` names, a bit for each, where that is not all the system `has`: a
/// process that is bound to nothing may use those in another group of 64 as well. Both are 0
/// for one that runs in more than one group.
#[cfg(any(windows, test))]
fn in_mask(may: usize, has: usize) -> Option<usize> {
    (may != has).then_some(may.count_ones() as usize)
}

#[cfg(not(windows))]
fn bound_to() -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_that_is_bound_to_some_processors_has_no_more_than_those() {
        assert_eq!(in_mask(0b0100, 0b1111), Some(1));
        assert_eq!(in_mask(0b1010, 0b1111), Some(2));
        assert_eq!(in_mask(0b1111, 0b1111), None);
        assert_eq!(in_mask(0, 0), None);
        assert!(count() > 0);
    }
}
