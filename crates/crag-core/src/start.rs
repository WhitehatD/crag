//! Starting another program: the one place crag does.
//!
//! crag works while somebody does something else, so nothing it starts may show. Windows
//! opens a window for every program made for a terminal that is started by one without a
//! console, and for whatever that one starts. So what crag starts always has a console to
//! be in: crag's own, or one without a window ([`program`]). When crag goes on alone it
//! takes one without a window along ([`apart`]).
//!
//! `clippy.toml` refuses every other way to start one, here and in the tests.

use std::ffi::OsStr;
use std::io;
use std::process::{Child, Command};

/// `program`, to be given its arguments and started. It opens no window, and neither does
/// what it starts.
#[expect(clippy::disallowed_methods, reason = "it is what is used instead")]
pub fn program(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    if !windows::has_console() {
        windows::flags(&mut command, windows::CREATE_NO_WINDOW);
    }
    command
}

/// Where this program is, for starting it again. One that was replaced while it runs is said
/// by Linux to be a file that is gone, `crag (deleted)`: what is there now has its name.
pub fn this_program() -> io::Result<std::path::PathBuf> {
    let path = std::env::current_exe()?;
    Ok(as_it_is_called(path))
}

fn as_it_is_called(path: std::path::PathBuf) -> std::path::PathBuf {
    let gone = path
        .to_str()
        .and_then(|p| p.strip_suffix(" (deleted)"))
        .filter(|_| cfg!(target_os = "linux") || cfg!(target_os = "android"));
    match gone {
        Some(name) if !path.exists() => name.into(),
        _ => path,
    }
}

/// Start `command` in a process group of its own, so that what ends the caller's
/// terminal does not end it.
#[cfg(unix)]
pub fn apart(command: &mut Command) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    command.process_group(0).spawn()
}

/// Start `command` with a console of its own that has no window, so that what ends the
/// caller's terminal does not end it, out of the harness's job where it is let go, at the
/// lowest priority. Windows hands a child every handle that is marked to be inherited, and
/// the pipes a harness gave this process are: the harness waits until the last of them is
/// closed, so they are unmarked first.
#[cfg(windows)]
pub fn apart(command: &mut Command) -> io::Result<Child> {
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    windows::keep_pipes();
    // Not `DETACHED_PROCESS`: with no console at all, each program it starts would open one.
    let flags = windows::CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | IDLE_PRIORITY_CLASS;
    match windows::flags(command, flags | CREATE_BREAKAWAY_FROM_JOB).spawn() {
        Ok(child) => Ok(child),
        // A job that lets nobody go.
        Err(_) => windows::flags(command, flags).spawn(),
    }
}

/// The lowest priority a process can have.
#[cfg(windows)]
pub const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    /// A console, and no window for it. What is started from there is in it too.
    pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleCP() -> u32;
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }

    /// Whether this process is in a console, with a window or without. One for each program
    /// would do as well, and take ten milliseconds each time.
    pub fn has_console() -> bool {
        // SAFETY: it takes nothing, and answers 0 where there is no console.
        unsafe { GetConsoleCP() != 0 }
    }

    /// Every flag `command` is started with: these take the place of earlier ones.
    #[expect(clippy::disallowed_methods, reason = "only `start` sets any")]
    pub fn flags(command: &mut Command, flags: u32) -> &mut Command {
        command.creation_flags(flags)
    }

    /// Has no child inherit the input, output and error of this process.
    pub fn keep_pipes() {
        const HANDLE_FLAG_INHERIT: u32 = 1;
        // Input, output, error.
        for which in [-10i32, -11, -12] {
            // SAFETY: a standard handle of this process, or none, which the call
            // refuses; nothing but a mark on it is changed.
            unsafe { SetHandleInformation(GetStdHandle(which as u32), HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    #[test]
    fn a_program_that_was_replaced_is_started_by_its_name() {
        let gone = |p: &str| as_it_is_called(p.into()).to_string_lossy().into_owned();
        assert_eq!(gone("/no/such/crag (deleted)"), "/no/such/crag");
        assert_eq!(gone("/no/such/crag"), "/no/such/crag");
        // Somebody can call a file so.
        let odd = std::env::temp_dir().join(format!("crag-{} (deleted)", std::process::id()));
        std::fs::write(&odd, "").unwrap();
        assert_eq!(as_it_is_called(odd.clone()), odd);
        std::fs::remove_file(odd).unwrap();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::process::Stdio;

    /// How the processes of a test start each other, first to last, by the first letters.
    const HOW: &str = "CRAG_TEST_START";

    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }

    /// `command`, which is this program, made to be the first of those `how` names.
    fn one<'a>(command: &'a mut Command, how: &str) -> &'a mut Command {
        command
            .args(["--exact", "start::tests::says_whether_it_shows"])
            .args(["--ignored", "--nocapture"])
            .env(HOW, how)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
    }

    /// As every other program starts one, git too.
    #[expect(clippy::disallowed_methods, reason = "what others do is what is tried")]
    fn as_others_do() -> Command {
        Command::new(std::env::current_exe().unwrap())
    }

    #[test]
    #[ignore = "another test starts it"]
    fn says_whether_it_shows() {
        let Ok(how) = std::env::var(HOW) else {
            return;
        };
        // SAFETY: it takes nothing, and answers null where there is no window.
        let shows = !unsafe { GetConsoleWindow() }.is_null();
        println!("\n{}", if shows { "a window" } else { "no window" });
        let mut next = match how.chars().next() {
            Some('c') => program(std::env::current_exe().unwrap()),
            Some(_) => as_others_do(),
            None => return,
        };
        let out = one(&mut next, &how[1..]).output().unwrap();
        println!("{}", String::from_utf8_lossy(&out.stdout));
    }

    /// What a process and all those under it say.
    fn said(child: Child) -> Vec<String> {
        let out = child.wait_with_output().unwrap();
        let said = String::from_utf8(out.stdout).unwrap();
        let ours = |line: &&str| line.ends_with(" window");
        said.lines().filter(ours).map(str::to_string).collect()
    }

    #[test]
    fn a_harness_without_a_console_sees_no_window_of_what_crag_starts() {
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let mut crag = as_others_do();
        // crag starts one, which starts another.
        let crag = windows::flags(one(&mut crag, "co"), DETACHED_PROCESS);
        assert_eq!(said(crag.spawn().unwrap()), ["no window"; 3]);
    }

    #[test]
    fn crag_on_its_own_shows_nothing_and_nothing_under_it_does() {
        for how in ["co", "oo"] {
            let mut crag = as_others_do();
            let crag = apart(one(&mut crag, how)).unwrap();
            assert_eq!(said(crag), ["no window"; 3], "{how}");
        }
    }
}
