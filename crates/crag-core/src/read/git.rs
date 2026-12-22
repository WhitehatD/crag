//! Running git — the one place crag spawns it.
//!
//! One policy for every invocation: git is found on `PATH`, run in the
//! directory it is asked about, with stdin closed so it can never wait on a
//! prompt, and ended after [`LONGEST`]. Output is bytes; [`stdout`] decodes it
//! as UTF-8, lossily, so a path git prints in another encoding still comes back
//! as text.

use crate::deadline::Deadline;
use std::io::{Error, ErrorKind, Read};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;

/// The longest one git is waited for: on a drive that went away it never
/// answers, and would hold the call that asked. As long as a save may take, so
/// one it held up is refused, and never kept without what git had to say.
const LONGEST: Duration = Duration::from_secs(10);

/// Run `git <args>` in `cwd` and wait for it. `Err` when git could not be
/// started at all (`ErrorKind::NotFound` when it is not installed here) or was
/// ended after [`LONGEST`] (`ErrorKind::TimedOut`).
pub fn run(args: &[&str], cwd: &Path) -> std::io::Result<Output> {
    run_within(args, cwd, Deadline::within(LONGEST))
}

fn run_within(args: &[&str], cwd: &Path, until: Deadline) -> std::io::Result<Output> {
    let mut git = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (said, hear) = channel();
    let pipes = [
        read_apart(git.stdout.take(), true, said.clone()),
        read_apart(git.stderr.take(), false, said),
    ];
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut heard = pipes.into_iter().collect::<std::io::Result<()>>();
    for _ in 0..2 {
        if heard.is_ok() {
            heard = match hear.recv_timeout(until.left()) {
                Ok((true, all)) => all.map(|all| stdout = all),
                Ok((false, all)) => all.map(|all| stderr = all),
                Err(_) => Err(Error::new(ErrorKind::TimedOut, "git did not answer")),
            };
        }
    }
    if heard.is_err() {
        // What git itself started may hold the pipes still, so the threads that
        // read them are left to end by themselves.
        let _ = git.kill();
    }
    let status = git.wait()?;
    heard.map(|()| Output {
        status,
        stdout,
        stderr,
    })
}

/// Read all of `pipe` on a thread of its own, then say it.
fn read_apart(
    pipe: Option<impl Read + Send + 'static>,
    is_stdout: bool,
    said: Sender<(bool, std::io::Result<Vec<u8>>)>,
) -> std::io::Result<()> {
    let read = move || {
        let mut all = Vec::new();
        let done = pipe.map_or(Ok(0), |mut p| p.read_to_end(&mut all));
        let _ = said.send((is_stdout, done.map(|_| all)));
    };
    let small = std::thread::Builder::new().stack_size(128 << 10);
    small.spawn(read).map(|_| ())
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

    #[test]
    fn a_git_that_does_not_answer_is_ended() {
        let began = std::time::Instant::now();
        let until = Deadline::within(Duration::from_millis(300));
        let hangs = ["-c", "alias.hang=!sleep 20", "hang"];
        let ended = run_within(&hangs, &std::env::temp_dir(), until).unwrap_err();
        assert_eq!(ended.kind(), ErrorKind::TimedOut);
        assert!(began.elapsed() < Duration::from_secs(10));
    }
}
