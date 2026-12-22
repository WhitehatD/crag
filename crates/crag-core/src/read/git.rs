//! Running git — the one place crag spawns it.
//!
//! One policy for every invocation: git is found on `PATH`, run in the
//! directory it is asked about, with stdin closed so it can never wait on a
//! prompt, and ended after [`GIT_WAIT`]: a repository on a drive that has
//! gone, or a lock another program holds, must not keep the daemon's thread
//! that asked for good. Output is bytes; [`stdout`] decodes it as UTF-8, lossily, so a
//! path git prints in another encoding still comes back as text.

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

/// The longest one invocation runs. What crag asks of git takes tens of
/// milliseconds; one still running after this has no answer coming.
const GIT_WAIT: Duration = Duration::from_secs(10);

/// Run `git <args>` in `cwd` and wait for it. `Err` when git could not be
/// started at all — `ErrorKind::NotFound` when it is not installed here —
/// and `ErrorKind::TimedOut` when it was ended for running past [`GIT_WAIT`].
pub fn run(args: &[&str], cwd: &Path) -> std::io::Result<Output> {
    let mut git = Command::new("git");
    git.args(args).current_dir(cwd);
    output_within(git, GIT_WAIT)
}

/// `command`'s output, or `ErrorKind::TimedOut` with the process ended when
/// it runs longer than `wait`.
fn output_within(mut command: Command, wait: Duration) -> std::io::Result<Output> {
    use std::io::Read;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let child = Arc::new(Mutex::new(child));
    let (done, ended) = mpsc::channel::<()>();
    let watched = child.clone();
    let watch = std::thread::spawn(move || {
        let late = ended.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout);
        if late {
            let _ = watched.lock().unwrap_or_else(|e| e.into_inner()).kill();
        }
        late
    });
    // Both pipes are read to their end, which is the process's: read one
    // after the other, a full second pipe would stop it.
    let stderr = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_end(&mut bytes);
        }
        bytes
    });
    let mut stdout = Vec::new();
    let read = match out.as_mut() {
        Some(o) => o.read_to_end(&mut stdout).map(|_| ()),
        None => Ok(()),
    };
    let stderr = stderr.join().unwrap_or_default();
    let _ = done.send(());
    let late = watch.join().unwrap_or(false);
    let status = child.lock().unwrap_or_else(|e| e.into_inner()).wait()?;
    if late {
        return Err(std::io::ErrorKind::TimedOut.into());
    }
    read?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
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
