//! Running git — the one place crag spawns it.
//!
//! One policy for every invocation: git is found on `PATH`, run in the
//! directory it is asked about, with stdin closed so it can never wait on a
//! prompt, and ended with every process it started after [`GIT_WAIT`]: a
//! repository on a drive that has gone, or a lock another program holds, must
//! not keep whoever asked for good. Output is bytes;
//! [`stdout`] decodes it as UTF-8, lossily, so a path git prints in another
//! encoding still comes back as text.

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The longest one invocation runs. What crag asks of git takes tens of
/// milliseconds; one still running after this has no answer coming.
const GIT_WAIT: Duration = Duration::from_secs(10);

/// Run `git <args>` in `cwd` and wait for it. `Err` when git could not be
/// started at all — `ErrorKind::NotFound` when it is not installed here —
/// and `ErrorKind::TimedOut` when it was ended for running past [`GIT_WAIT`].
pub fn run(args: &[&str], cwd: &Path) -> std::io::Result<Output> {
    run_with(args, cwd, &[])
}

/// [`run`] with these variables in git's environment, or without one that has no
/// value. What git must know and nobody else should see goes here: an argument is
/// for everybody on the machine to read.
pub fn run_with(
    args: &[&str],
    cwd: &Path,
    env: &[(String, Option<String>)],
) -> std::io::Result<Output> {
    let mut git = Command::new("git");
    git.args(args).current_dir(cwd);
    for (name, value) in env {
        match value {
            Some(value) => git.env(name, value),
            None => git.env_remove(name),
        };
    }
    output_within(git, GIT_WAIT)
}

/// `command`'s output, or `ErrorKind::TimedOut` when it runs longer than
/// `wait`, with it and every process it started ended.
///
/// The output is read on a thread of its own, left behind at the deadline: a
/// pipe ends when the last process holding it does, which may be one the
/// command started and not the command, so waiting for that end has no bound.
fn output_within(mut command: Command, wait: Duration) -> std::io::Result<Output> {
    tree::own(&mut command);
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let tree = tree::Tree::of(&child);
    let (done, ended) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(child.wait_with_output());
    });
    ended.recv_timeout(wait).unwrap_or_else(|_| {
        tree.end();
        Err(std::io::ErrorKind::TimedOut.into())
    })
}

/// A process and every process it starts, ended together. Git for Windows'
/// `git` on `PATH` is a small program that starts the real one: ending it
/// alone leaves the real one running.
#[cfg(windows)]
mod tree {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::{Child, Command};

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
    }

    pub fn own(_: &mut Command) {}

    /// The job the process runs in, which every process it starts joins. Its
    /// processes outlive the handle: git leaves a file watcher running on
    /// purpose, and only a deadline ends that too.
    pub struct Tree(Option<OwnedHandle>);

    impl Tree {
        pub fn of(child: &Child) -> Tree {
            // SAFETY: no attributes and no name; the handle is ours alone,
            // and closed by `OwnedHandle`.
            let job = unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                (!job.is_null()).then(|| OwnedHandle::from_raw_handle(job))
            };
            // SAFETY: both handles are open for as long as the call.
            Tree(job.filter(|job| unsafe {
                AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
            }))
        }

        pub fn end(&self) {
            if let Some(job) = &self.0 {
                // SAFETY: the job's handle is open.
                unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
            }
        }
    }
}

/// A process and every process it starts, ended together.
#[cfg(unix)]
mod tree {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command};

    /// Run `command` in a process group of its own, which what it starts joins.
    pub fn own(command: &mut Command) {
        command.process_group(0);
    }

    pub struct Tree(libc::pid_t);

    impl Tree {
        pub fn of(child: &Child) -> Tree {
            Tree(child.id() as libc::pid_t)
        }

        pub fn end(&self) {
            // SAFETY: a signal to the group `own` made, which holds nothing
            // but the command and what it started.
            unsafe { libc::kill(-self.0, libc::SIGKILL) };
        }
    }
}

/// `git <args>`'s stdout when it ran and succeeded; `None` for every reason
/// it did not — git missing, not a repository, a nonzero exit.
pub fn stdout(args: &[&str], cwd: &Path) -> Option<String> {
    let out = run(args, cwd).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Start `git <args>` in `cwd` for a conversation over its pipes — stdin and
/// stdout piped, stderr discarded — as `git cat-file --batch` needs.
pub fn spawn_piped(args: &[&str], cwd: &Path) -> std::io::Result<Child> {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command that runs for about `seconds`.
    fn sleeps(seconds: u32) -> Command {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", &(seconds + 1).to_string(), "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg(seconds.to_string());
            c
        };
        c.current_dir(std::env::temp_dir());
        c
    }

    #[test]
    fn a_process_that_does_not_end_is_ended() {
        let started = std::time::Instant::now();
        let e = output_within(sleeps(20), Duration::from_millis(300)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(output_within(sleeps(1), Duration::from_secs(20))
            .unwrap()
            .status
            .success());
    }

    /// A command that starts another holding the same output, as Git for
    /// Windows' `git` does, and waits for it. The other says it is still
    /// alive, in `late` in `dir`, after about two seconds.
    fn starts_another(dir: &Path) -> Command {
        let mut c = if cfg!(windows) {
            std::fs::write(
                dir.join("other.cmd"),
                "@ping -n 3 127.0.0.1\r\n@echo alive> late\r\n@ping -n 20 127.0.0.1\r\n",
            )
            .unwrap();
            std::fs::write(dir.join("first.cmd"), "@cmd /c other.cmd\r\n").unwrap();
            let mut c = Command::new("cmd");
            c.args(["/c", "first.cmd"]);
            c
        } else {
            std::fs::write(
                dir.join("other.sh"),
                "sleep 2; echo alive > late; sleep 20\n",
            )
            .unwrap();
            std::fs::write(dir.join("first.sh"), "sh other.sh; true\n").unwrap();
            let mut c = Command::new("sh");
            c.arg("first.sh");
            c
        };
        c.current_dir(dir);
        c
    }

    #[test]
    fn a_process_the_command_started_is_ended_with_it_and_never_waited_for() {
        let dir = std::env::temp_dir().join(format!("crag-git-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let started = std::time::Instant::now();
        let e = output_within(starts_another(&dir), Duration::from_millis(1000)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited {:?} for the other process",
            started.elapsed()
        );
        std::thread::sleep(Duration::from_secs(4));
        assert!(!dir.join("late").exists(), "the other process lived on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `git` on `PATH`, whatever it is made of, running something that
    /// does not end.
    #[test]
    fn git_itself_is_never_waited_for_past_its_time() {
        let mut git = Command::new("git");
        git.args(["-c", "alias.wait=!sleep 20", "wait"])
            .current_dir(std::env::temp_dir());
        let started = std::time::Instant::now();
        let e = output_within(git, Duration::from_millis(1000)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn stdout_is_the_output_of_a_success_and_none_for_a_failure() {
        let dir = std::env::temp_dir().join(format!("crag-git-none-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(stdout(&["--version"], &dir)
            .unwrap()
            .starts_with("git version"));
        let out = run(&["definitely-not-a-git-command"], &dir).unwrap();
        assert!(!out.status.success());
        assert_eq!(stdout(&["definitely-not-a-git-command"], &dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
