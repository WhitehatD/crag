//! Running git — the one place crag spawns it.
//!
//! One policy for every invocation: git is found on `PATH`, run in the
//! directory it is asked about, with stdin closed so it can never wait on a
//! prompt. No timeout is imposed; an invocation is bounded by git's own
//! behaviour. Output is bytes; [`stdout`] decodes it as UTF-8, lossily, so a
//! path git prints in another encoding still comes back as text.

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

/// Run `git <args>` in `cwd` and wait for it. `Err` when git could not be
/// started at all — `ErrorKind::NotFound` when it is not installed here.
pub fn run(args: &[&str], cwd: &Path) -> std::io::Result<Output> {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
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
}
