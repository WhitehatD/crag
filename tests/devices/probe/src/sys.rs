//! What differs between systems: ending a process at once, what a finished one
//! used, and being the only program on a machine.

use std::path::Path;
use std::process::Child;

/// What [`finish`] says of a process that [`end`] ended.
pub const ENDED: i64 = -9;

/// Wait for `c` to end: its exit code, or minus the signal that ended it, and
/// the most memory it held in KB (0 where nobody says).
#[cfg(unix)]
pub fn finish(c: &mut Child) -> (i64, u64) {
    let mut status = 0;
    // SAFETY: a zeroed rusage is a valid one, and both pointers are to locals.
    let peak = unsafe {
        let mut u: libc::rusage = std::mem::zeroed();
        if libc::wait4(c.id() as i32, &mut status, 0, &mut u) < 0 {
            return (-1, 0);
        }
        u.ru_maxrss as u64
    };
    let peak = if cfg!(target_os = "macos") {
        peak / 1024
    } else {
        peak
    };
    let code = match status & 0x7f {
        0 => i64::from((status >> 8) & 0xff),
        signal => -i64::from(signal),
    };
    (code, peak)
}

#[cfg(not(unix))]
pub fn finish(c: &mut Child) -> (i64, u64) {
    (
        c.wait().ok().and_then(|s| s.code()).map_or(-1, i64::from),
        0,
    )
}

/// End the process `pid` at once, as a lost machine or a full one would.
#[cfg(unix)]
pub fn end(pid: u32) {
    // SAFETY: a signal to a process this one started, or to nothing.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

#[cfg(windows)]
pub fn end(pid: u32) {
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
        fn TerminateProcess(process: *mut std::ffi::c_void, code: u32) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }
    const PROCESS_TERMINATE: u32 = 1;
    // SAFETY: the handle is checked, used and closed here.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, ENDED as u32);
            CloseHandle(h);
        }
    }
}

/// Every process now running `program`, whoever started it. Linux only: what
/// crag starts for itself is not a child of this program.
#[cfg(target_os = "linux")]
pub fn running(program: &Path) -> Vec<u32> {
    let want = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        let dir = e.path();
        let Ok(running) = std::fs::read_link(dir.join("exe")) else {
            continue;
        };
        // What runs is the program, or what runs the program: an emulator, which
        // has it among its first arguments, or a script's interpreter, which has
        // it as its first. Whoever else names it, further along, is not crag.
        let first = if running.to_string_lossy().contains("qemu") {
            4
        } else {
            2
        };
        let named = || {
            std::fs::read(dir.join("cmdline")).is_ok_and(|c| {
                c.split(|b| *b == 0)
                    .take(first)
                    .any(|a| Path::new(&*String::from_utf8_lossy(a)) == want)
            })
        };
        let ours = running == want || named();
        let status = std::fs::read_to_string(dir.join("status")).unwrap_or_default();
        if pid != std::process::id() && ours && !status.contains("State:\tZ") {
            out.push(pid);
        }
    }
    out
}

#[cfg(not(target_os = "linux"))]
pub fn running(_program: &Path) -> Vec<u32> {
    Vec::new()
}

/// Set this machine's clock.
#[cfg(target_os = "linux")]
pub fn set_clock(seconds: i64) -> Result<(), String> {
    // SAFETY: a zeroed timespec is a valid one.
    let failed = unsafe {
        let mut t: libc::timespec = std::mem::zeroed();
        t.tv_sec = seconds as _;
        libc::clock_settime(libc::CLOCK_REALTIME, &t)
    };
    match failed {
        0 => Ok(()),
        _ => Err(format!(
            "the clock cannot be set: {}",
            std::io::Error::last_os_error()
        )),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn set_clock(_seconds: i64) -> Result<(), String> {
    Err("the clock is only set on a Linux machine of our own".into())
}

/// What the first program on a machine does before anything can run on it.
#[cfg(target_os = "linux")]
pub fn begin_machine() {
    let c = |s: &str| std::ffi::CString::new(s).unwrap_or_default();
    for (kind, at) in [
        ("proc", "/proc"),
        ("sysfs", "/sys"),
        ("devtmpfs", "/dev"),
        ("tmpfs", "/tmp"),
    ] {
        let _ = std::fs::create_dir_all(at);
        // SAFETY: three strings that outlive the call.
        unsafe {
            libc::mount(
                c(kind).as_ptr(),
                c(at).as_ptr(),
                c(kind).as_ptr(),
                0,
                std::ptr::null(),
            )
        };
    }
    // The loopback interface is down until somebody raises it.
    // SAFETY: `ask` is as large as the kernel's `struct ifreq`, starts with the
    // interface's name, and has its flags after it.
    unsafe {
        let s = libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0);
        let mut ask = [0u8; 64];
        ask[..2].copy_from_slice(b"lo");
        ask[16] = libc::IFF_UP as u8;
        libc::ioctl(s, libc::SIOCSIFFLAGS as _, ask.as_mut_ptr());
        libc::close(s);
    }
}

/// Switch the machine off.
#[cfg(target_os = "linux")]
pub fn end_machine() -> ! {
    // SAFETY: only ever called as the machine's first program.
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
