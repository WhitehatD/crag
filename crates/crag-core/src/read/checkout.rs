//! What is still open in a checkout: read from git at the moment it is asked.
//!
//! `git status` takes tens of milliseconds, and seconds in a large repository
//! nobody touched for a while. So it is started before anything else is worked
//! out, one process a checkout, side by side, and what has not answered by the
//! deadline is ended and left out. Nothing it is asked changes the repository.

use super::gitdir::{self, Repo};
use crate::Deadline;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::Duration;

/// What git says of one checkout.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checkout {
    /// The top of it, forward slashes.
    pub folder: String,
    /// Its branch; `None` when it is on none.
    pub branch: Option<String>,
    /// How many files, or new folders, are changed and not committed.
    pub uncommitted: usize,
    /// The first of them, by their paths in it.
    pub names: Vec<String>,
    /// How many commits its upstream has not. `None` where it has no upstream.
    pub ahead: Option<usize>,
    /// It has no upstream, its repository has remotes, and none of them has a
    /// branch of its name.
    pub never_pushed: bool,
    /// What was begun and not ended: a rebase, a merge, ...
    pub unfinished: Option<String>,
}

impl Checkout {
    /// Whether nothing in it waits for anybody.
    pub fn at_rest(&self) -> bool {
        self.uncommitted == 0
            && self.unfinished.is_none()
            && !self.never_pushed
            && self.ahead.unwrap_or(0) == 0
    }
}

/// How many changed files are named.
const NAMES: usize = 3;

/// How often a process is asked whether it has ended.
const LOOK: Duration = Duration::from_millis(2);

/// Checkouts git was asked about, and has yet to answer.
#[derive(Default)]
pub struct Asked(Vec<One>);

struct One {
    repo: Repo,
    /// `None` where git could not be started.
    git: Option<(Child, JoinHandle<Vec<u8>>)>,
}

/// Ask git about each of `repos`. Returns at once.
pub fn ask(repos: Vec<Repo>) -> Asked {
    let start = |repo: Repo| One {
        git: status(&repo.work),
        repo,
    };
    Asked(repos.into_iter().map(start).collect())
}

/// `git status` begun in `dir`, with a thread that reads it: a pipe nobody reads
/// is a git that never ends.
fn status(dir: &Path) -> Option<(Child, JoinHandle<Vec<u8>>)> {
    let mut child = Command::new("git")
        // It takes no lock another git would wait for, and starts no helper that
        // a repository names in its own settings.
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(["-c", "core.quotepath=off"])
        .args(["status", "--porcelain=v2", "--branch"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut from = child.stdout.take()?;
    let read = move || {
        let mut said = Vec::new();
        let _ = std::io::Read::read_to_end(&mut from, &mut said);
        said
    };
    let small = std::thread::Builder::new().stack_size(256 << 10);
    let reader = small.spawn(read).ok()?;
    Some((child, reader))
}

impl Asked {
    /// What git answered by `until`, in the order it was asked.
    pub fn answers(self, until: Deadline) -> Vec<Checkout> {
        let mut out = Vec::new();
        for one in self.0 {
            let Some((mut child, reader)) = one.git else {
                continue;
            };
            let ended = loop {
                match child.try_wait() {
                    Ok(None) if !until.passed() => std::thread::sleep(LOOK),
                    Ok(is) => break is,
                    Err(_) => break None,
                }
            };
            if ended.is_none() {
                let _ = child.kill();
                let _ = child.wait();
            } else if ended.is_some_and(|is| is.success()) {
                let said = reader.join().unwrap_or_default();
                out.extend(read(&one.repo, &said));
            }
        }
        out
    }
}

/// `git status --porcelain=v2 --branch` of `repo`, with what its files say
/// besides.
fn read(repo: &Repo, said: &[u8]) -> Option<Checkout> {
    let said = String::from_utf8_lossy(said);
    let mut out = Checkout {
        folder: crate::paths::slash(&repo.work),
        unfinished: unfinished(repo).map(str::to_string),
        ..Default::default()
    };
    for line in said.lines() {
        let (kind, rest) = line.split_once(' ')?;
        // How many fields stand before the path.
        let fields = match kind {
            "#" => {
                match rest.split_once(' ') {
                    Some(("branch.head", name)) if name != "(detached)" => {
                        out.branch = Some(name.to_string());
                    }
                    Some(("branch.ab", ab)) => {
                        let ahead = ab.split(' ').next().unwrap_or_default();
                        out.ahead = ahead.trim_start_matches('+').parse().ok();
                    }
                    _ => {}
                }
                continue;
            }
            "1" => 7,
            "2" => 8,
            "u" => 9,
            "?" => 0,
            _ => continue,
        };
        out.uncommitted += 1;
        if out.names.len() < NAMES {
            let path = rest.splitn(fields + 1, ' ').nth(fields).unwrap_or_default();
            // A file that was moved is followed by what it was called.
            let path = path.split('\t').next().unwrap_or_default();
            out.names.push(path.trim_matches('"').to_string());
        }
    }
    if let (Some(branch), None) = (&out.branch, out.ahead) {
        out.never_pushed = repo.on_a_remote(branch) == Some(false);
    }
    Some(out)
}

/// What was begun in `repo` and not ended, as git itself remembers it.
fn unfinished(repo: &Repo) -> Option<&'static str> {
    const LEFT: [(&str, &str); 6] = [
        ("rebase-merge", "a rebase"),
        ("rebase-apply", "a rebase"),
        ("MERGE_HEAD", "a merge"),
        ("CHERRY_PICK_HEAD", "a cherry-pick"),
        ("REVERT_HEAD", "a revert"),
        ("BISECT_LOG", "a bisect"),
    ];
    let left = |(file, _): &&(&str, &str)| repo.git_dir.join(file).exists();
    LEFT.iter().find(left).map(|(_, what)| *what)
}

/// The checkouts that hold `folders`, each once, in the order they are first met.
pub fn holding<'a>(folders: impl IntoIterator<Item = &'a Path>) -> Vec<Repo> {
    let mut out: Vec<Repo> = Vec::new();
    for folder in folders {
        if let Some(repo) = gitdir::discover(folder) {
            if !out.iter().any(|r| r.work == repo.work) {
                out.push(repo);
            }
        }
    }
    out
}

/// The folder `path` is in, or `path` itself when it is a folder.
pub fn folder_of(path: &str) -> PathBuf {
    let path = Path::new(path);
    match path.is_dir() {
        true => path.to_path_buf(),
        false => path.parent().unwrap_or(path).to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "git {args:?}: {said}");
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-checkout-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn repository(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "first"]);
    }

    fn look(dirs: &[&Path]) -> Vec<Checkout> {
        ask(holding(dirs.iter().copied())).answers(Deadline::within(Duration::from_secs(20)))
    }

    #[test]
    fn a_checkout_says_what_is_not_committed_and_not_pushed() {
        let dir = scratch("open");
        let main = dir.join("main");
        repository(&main);
        let [is] = &look(&[&main])[..] else { panic!() };
        assert_eq!(is.branch.as_deref(), Some("main"));
        assert!(is.at_rest(), "a repository with no remote: {is:?}");

        // A clone has an upstream, and a branch made in it has none.
        git(&dir, &["clone", "-q", "main", "copy"]);
        let copy = dir.join("copy");
        std::fs::write(copy.join("a.txt"), "b\n").unwrap();
        git(&copy, &["commit", "-qam", "second"]);
        std::fs::write(copy.join("a.txt"), "c\n").unwrap();
        std::fs::write(copy.join("two words.txt"), "x\n").unwrap();
        let [is] = &look(&[&copy])[..] else { panic!() };
        assert_eq!((is.uncommitted, is.ahead), (2, Some(1)));
        assert_eq!(is.names, ["a.txt", "two words.txt"]);
        assert!(!is.at_rest() && !is.never_pushed);

        git(&copy, &["checkout", "-qb", "side"]);
        let [is] = &look(&[&copy])[..] else { panic!() };
        assert!(is.never_pushed, "{is:?}");
        git(&copy, &["push", "-q", "origin", "side"]);
        let [is] = &look(&[&copy])[..] else { panic!() };
        assert!(!is.never_pushed, "pushed without an upstream: {is:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_worktree_is_a_checkout_of_its_own_and_a_merge_left_half_way_is_said() {
        let dir = scratch("merge");
        let main = dir.join("main");
        repository(&main);
        let side = dir.join("side");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                side.to_str().unwrap(),
            ],
        );
        std::fs::write(side.join("a.txt"), "side\n").unwrap();
        git(&side, &["commit", "-qam", "side"]);
        std::fs::write(main.join("a.txt"), "main\n").unwrap();
        git(&main, &["commit", "-qam", "main"]);
        let merge = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "merge",
                "-q",
                "side",
            ])
            .current_dir(&main)
            .output()
            .unwrap();
        assert!(!merge.status.success(), "the two changed one line");
        std::fs::create_dir_all(main.join("deep/er")).unwrap();
        let both = look(&[&main.join("deep/er"), &side, &main]);
        assert_eq!(both.len(), 2, "each once: {both:?}");
        assert_eq!(both[0].unfinished.as_deref(), Some("a merge"));
        assert_eq!((both[0].uncommitted, &*both[0].names[0]), (1, "a.txt"));
        assert_eq!(both[1].branch.as_deref(), Some("side"));
        assert!(both[1].at_rest(), "{both:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_did_not_answer_in_time_is_left_out() {
        let dir = scratch("late");
        repository(&dir);
        let asked = ask(holding([&*dir]));
        assert_eq!(asked.answers(Deadline::within(Duration::ZERO)), []);
        assert!(look(&[&dir.join("not-there")]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
