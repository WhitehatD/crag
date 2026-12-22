//! What git says about a change: which files it touches, where it began, and what
//! the files a note names are called now.
//!
//! Git gives names and dates and never runs anything of the change. Whatever a
//! caller names is made into the id of a commit first, so no name can be taken
//! for a flag.

use anyhow::{bail, ensure, Context, Result};
use crag_core::check::{Changed, How};
use crag_core::read::git;
use crag_core::record::NamedFile;
use crag_core::words::quote;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Output;

/// A repository, with or without files checked out.
pub struct Repo {
    /// The top of its files, or its git folder when it has none.
    pub folder: PathBuf,
    pub has_files: bool,
    /// What git is told in its environment ([`git::run_with`]).
    env: Vec<(String, Option<String>)>,
}

/// What a file is called now, and which commit renamed it first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Moved {
    pub to: String,
    commit: String,
    /// When that commit was made, in seconds since the epoch.
    at: i64,
}

/// The most names or commits that are given to git at once: a command line is
/// short on Windows.
const BATCH_BYTES: usize = 16_000;

/// The most new or deleted files in one commit that git compares with each other to
/// find renames, unless it is told otherwise.
const RENAMES: usize = 1000;

/// How long before a commit the work on it can have begun, in seconds. A note about
/// that is often saved before there is anything to commit.
const SITTING: i64 = 86_400;

/// What to do about a copy that has only the newest commits.
const SHALLOW: &str = "This copy of the repository has only its newest commits. Fetch the whole \
                       history, for example with git fetch --unshallow";

impl Repo {
    pub fn open(folder: &Path) -> Result<Repo> {
        ensure!(
            folder.is_dir(),
            "there is no folder {}",
            crag_core::paths::slash(folder)
        );
        let ask = |what: &[&str]| -> Result<Output> {
            git::run(&[&["rev-parse"], what].concat(), folder)
                .context("crag needs git to compare the files, and could not start it")
        };
        let top = ask(&["--show-toplevel"])?;
        if top.status.success() {
            return Ok(Repo {
                folder: PathBuf::from(line_of(&top.stdout)),
                has_files: true,
                env: Vec::new(),
            });
        }
        let bare = ask(&["--is-bare-repository", "--absolute-git-dir"])?;
        let said = String::from_utf8_lossy(&bare.stdout).into_owned();
        match said.lines().collect::<Vec<_>>()[..] {
            ["true", folder] => Ok(Repo {
                folder: PathBuf::from(folder),
                has_files: false,
                env: Vec::new(),
            }),
            _ => bail!(
                "{} is in no git repository that git can read. {}",
                crag_core::paths::slash(folder),
                refusal(&top)
            ),
        }
    }

    /// A new one in an empty folder. It has nothing until [`Repo::fetch`] takes
    /// something from its `origin`, which is named in `env`.
    pub fn empty(folder: &Path, env: Vec<(String, Option<String>)>) -> Result<Repo> {
        let repo = Repo {
            folder: folder.to_path_buf(),
            has_files: false,
            env,
        };
        // Without a template it has no hooks.
        repo.git(&["init", "-q", "--bare", "--template="])?;
        Ok(repo)
    }

    /// Takes commits from `origin`, each named by its id or by where it goes. They
    /// come with the names of their files. What is in a file is fetched when git
    /// needs it to tell a rename, or when it is read here, and no file is ever
    /// checked out.
    pub fn fetch(&self, what: &[String]) -> Result<()> {
        self.take(&[], what)
    }

    fn take(&self, settings: &[&str], what: &[String]) -> Result<()> {
        let mut args = settings.to_vec();
        args.extend(["fetch", "-q", "--no-tags", "--no-write-fetch-head"]);
        args.extend(["--no-recurse-submodules", "--filter=blob:none", "origin"]);
        args.extend(what.iter().map(String::as_str));
        self.git(&args)?;
        Ok(())
    }

    /// Fetches what git reads to tell the renames in these commits, in one go. By
    /// itself it would ask for it commit by commit, and a team that has notes about
    /// files of years ago would wait for minutes.
    fn fetch_renamed(&self, commits: &[String]) -> Result<()> {
        if self.env.is_empty() {
            return Ok(());
        }
        let mut wanted: HashSet<String> = HashSet::new();
        for commits in batches(commits) {
            let mut args = vec![
                "show",
                "--no-show-signature",
                "--no-ext-diff",
                "-z",
                "--raw",
            ];
            args.extend([
                "--no-renames",
                "--no-abbrev",
                "--diff-filter=AD",
                "--format=%x01",
            ]);
            args.extend(commits.iter().map(String::as_str));
            args.push("--");
            let out = self.git(&args)?;
            let (mut added, mut deleted) = (HashSet::new(), HashSet::new());
            let mut end = |added: &mut HashSet<String>, deleted: &mut HashSet<String>| {
                // One that moved as it was is told by its id. Where there are more than
                // these, git does not look into them either.
                let is_looked_into = added.len().max(deleted.len()) <= RENAMES;
                if is_looked_into && !added.is_empty() && !deleted.is_empty() {
                    wanted.extend(added.symmetric_difference(deleted).cloned());
                }
                added.clear();
                deleted.clear();
            };
            for word in split(&out) {
                if word.starts_with('\u{1}') {
                    end(&mut added, &mut deleted);
                }
                // As in `:100644 000000 <id before> <id after> D`. The rest are paths.
                let raw = word.trim_start_matches(['\u{1}', '\n']).strip_prefix(':');
                let words: Vec<&str> = raw.unwrap_or_default().split(' ').collect();
                match words[..] {
                    [_, _, _, id, "A"] => added.insert(id.into()),
                    [_, _, id, _, "D"] => deleted.insert(id.into()),
                    _ => continue,
                };
            }
            end(&mut added, &mut deleted);
        }
        let wanted: Vec<String> = wanted.into_iter().collect();
        for some in batches(&wanted) {
            // Nothing that is here helps to say what is wanted.
            self.take(&["-c", "fetch.negotiationAlgorithm=noop"], some)?;
        }
        Ok(())
    }

    fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        let out = git::run_with(args, &self.folder, &self.env);
        let out = out.context("crag could not start git")?;
        ensure!(out.status.success(), "{}", refusal(&out));
        Ok(out.stdout)
    }

    fn line(&self, args: &[&str]) -> Result<String> {
        Ok(line_of(&self.git(args)?))
    }

    /// The id of the commit somebody means.
    pub fn commit(&self, name: &str) -> Result<String> {
        self.find(name)
            .with_context(|| format!("git does not know the commit {}", quote(name)))
    }

    /// [`Repo::commit`] for one that need not be here.
    pub fn find(&self, name: &str) -> Option<String> {
        let commit = format!("{name}^{{commit}}");
        self.line(&["rev-parse", "-q", "--verify", "--end-of-options", &commit])
            .ok()
    }

    /// The branch everything goes into, as far as this copy says.
    pub fn default_branch(&self) -> Option<String> {
        let head = ["symbolic-ref", "-q", "refs/remotes/origin/HEAD"];
        let usual = [
            "refs/remotes/origin/main",
            "refs/remotes/origin/master",
            "refs/heads/main",
            "refs/heads/master",
        ];
        let named = self.line(&head).ok();
        let mut names = named.into_iter().chain(usual.map(String::from));
        names.find(|name| self.find(name).is_some())
    }

    /// The last commit a change has in common with what it goes into.
    pub fn fork(&self, base: &str, head: &str) -> Result<String> {
        self.line(&["merge-base", base, head]).with_context(|| {
            let whole = match self.is_shallow() {
                true => format!(". {SHALLOW}"),
                false => String::new(),
            };
            format!("git finds no commit where this branch began{whole}")
        })
    }

    /// The files that differ between commit `from` and commit `to`, or the files as
    /// they are here. `ignore` are patterns git leaves out.
    pub fn changed(&self, from: &str, to: Option<&str>, ignore: &[String]) -> Result<Vec<Changed>> {
        let mut paths = vec!["--".to_string(), ":/".to_string()];
        paths.extend(ignore.iter().map(|p| format!(":(top,exclude,glob){p}")));
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let how = ["-M", "--name-status", "-z"];
        let Some(to) = to else {
            ensure!(
                self.has_files,
                "this repository has no files checked out. Say which commit to look at with --head"
            );
            let plain = [
                "--no-ext-diff",
                "--no-relative",
                "--ignore-submodules=dirty",
            ];
            let args = [&["diff"], &how[..], &plain, &[from], &paths].concat();
            let mut found = changes(&self.git(&args)?)?;
            // A file git was not told of yet will be part of the change as well.
            let new = ["ls-files", "--others", "--exclude-standard", "-z"];
            for path in split(&self.git(&[&new[..], &paths].concat())?) {
                found.push(Changed {
                    path,
                    was: None,
                    how: How::Added,
                    now: None,
                });
            }
            return Ok(found);
        };
        changes(&self.git(&[&["diff-tree", "-r"], &how[..], &[from, to], &paths].concat())?)
    }

    /// What is in a file in a commit. `None` when the commit has no such file. One
    /// that is there and cannot be read is an error: it can say which core is meant,
    /// and without that no decision would seem to apply.
    pub fn file(&self, commit: &str, path: &str) -> Result<Option<Vec<u8>>> {
        let file = format!("{commit}:{path}");
        // This asks the names in the commit, and not what is in the file.
        let id = ["rev-parse", "-q", "--verify", "--end-of-options", &file];
        let Ok(id) = self.line(&id) else {
            return Ok(None);
        };
        let read = self.git(&["cat-file", "blob", &id]);
        read.map(Some)
            .with_context(|| format!("crag cannot read {path}"))
    }

    /// [`Repo::file`] as text.
    pub fn text(&self, commit: &str, path: &str) -> Result<Option<String>> {
        let file = self.file(commit, path)?;
        Ok(file.map(|file| String::from_utf8_lossy(&file).into_owned()))
    }

    /// When work on a change began, in microseconds since the epoch.
    ///
    /// That is the date of the commit it was started from. Bringing a branch up to
    /// date moves that commit, and GitHub has a button for it, so the change's own
    /// commits are asked too: for the one they were first put on, and for when they
    /// were written, which stays the same when they are put on another.
    pub fn began(&self, base: &str, head: &str, fork: &str) -> Result<u64> {
        let range = format!("{base}..{head}");
        let format = "--format=%m %at %ct";
        let log = ["log", "--no-show-signature", "--boundary", format, &range];
        let log = self.git(&log)?;
        let own = self.line(&["log", "-1", "--no-show-signature", "--format=- 0 %ct", fork])?;
        let mut began = i64::MAX;
        for line in String::from_utf8_lossy(&log).lines().chain([own.as_str()]) {
            let mut words = line.split(' ');
            let side = words.next().unwrap_or_default();
            let mut date = || words.next().and_then(|date| date.parse::<i64>().ok());
            let (Some(written), Some(made)) = (date(), date()) else {
                bail!("git gave a commit without a date");
            };
            began = began.min(if side == "-" { made } else { written - SITTING });
        }
        Ok(began.max(0) as u64 * 1_000_000)
    }

    /// Who wrote the newest commits, each as a name and an address, the last first.
    pub fn authors(&self) -> Vec<(String, String)> {
        let log = [
            "log",
            "-n",
            "5000",
            "--no-show-signature",
            "-z",
            "--format=%aN%x01%aE",
        ];
        // Where nothing is committed yet there is nobody.
        let log = self.git(&log).unwrap_or_default();
        let pair = |line: String| {
            let (name, address) = line.split_once('\u{1}')?;
            Some((name.to_string(), address.to_string()))
        };
        split(&log).filter_map(pair).collect()
    }

    /// Where the repository came from, as git was told.
    pub fn origin(&self) -> Option<String> {
        self.line(&["remote", "get-url", "origin"]).ok()
    }

    /// Whether git leaves a file out of commits. One it knows already is not.
    pub fn ignores(&self, path: &str) -> bool {
        self.git(&["check-ignore", "-q", "--", path]).is_ok()
    }

    fn is_shallow(&self) -> bool {
        let shallow = self.line(&["rev-parse", "--is-shallow-repository"]);
        shallow.is_ok_and(|said| said == "true")
    }

    /// Those of `names` that are no file in commit `base` and were one before, with
    /// what they were renamed to, whatever happened to that later.
    ///
    /// It asks about the whole history. A date would not do for a start: work that
    /// is merged today can have been committed long before somebody saved a note
    /// about what it renames. A copy without the older commits is refused when it
    /// cannot say what became of a name: a decision would be missing without a word.
    pub fn moved(&self, base: &str, names: &[String]) -> Result<HashMap<String, Moved>> {
        let there = self.git(&["ls-tree", "-r", "-z", "--name-only", "--full-tree", base])?;
        let there: HashSet<String> = split(&there).collect();
        let missing = names.iter().filter(|name| !there.contains(*name));
        let missing: Vec<String> = missing.cloned().collect();

        let mut steps: HashMap<String, Moved> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut look = missing.clone();
        while !look.is_empty() {
            seen.extend(look.iter().cloned());
            let removed = self.last_removed(base, &look)?;
            let is_cut_short = removed.len() < look.len() && self.is_shallow();
            ensure!(
                !is_cut_short,
                "crag cannot tell what some files were called before. {SHALLOW}"
            );
            let renames = self.renames(removed.values())?;
            look.clear();
            for (path, commit) in removed {
                let Some(step) = renames.get(&(commit, path.clone())) else {
                    continue;
                };
                if !there.contains(&step.to) && !seen.contains(&step.to) {
                    look.push(step.to.clone());
                }
                steps.insert(path, step.clone());
            }
        }
        let mut moved = HashMap::new();
        for path in missing {
            let Some(first) = steps.get(&path) else {
                continue;
            };
            let mut end = first;
            // No more steps than there are, should two names lead to each other.
            for _ in 0..steps.len() {
                match steps.get(&end.to).filter(|_| !there.contains(&end.to)) {
                    Some(next) => end = next,
                    None => break,
                }
            }
            let to = end.to.clone();
            let first = first.clone();
            moved.insert(path, Moved { to, ..first });
        }
        Ok(moved)
    }

    /// The newest commit up to `base` that took each of these files away.
    fn last_removed(&self, base: &str, paths: &[String]) -> Result<HashMap<String, String>> {
        let mut found = HashMap::new();
        for paths in batches(paths) {
            // A path may have characters of a pattern in its name.
            let mut args = vec!["--literal-pathspecs", "log", "--no-show-signature"];
            args.extend(["--no-renames", "--diff-filter=D", "--name-only", "-z"]);
            args.push("--format=%x01%H");
            args.extend([base, "--"]);
            args.extend(paths.iter().map(String::as_str));
            let mut commit = String::new();
            for word in split(&self.git(&args)?) {
                match word.strip_prefix('\u{1}') {
                    Some(id) => commit = id.into(),
                    None => {
                        let path = word.strip_prefix('\n').unwrap_or(&word).to_string();
                        found.entry(path).or_insert_with(|| commit.clone());
                    }
                }
            }
        }
        // A name that is a folder brings what is in it.
        found.retain(|path, _| paths.contains(path));
        Ok(found)
    }

    /// The renames in these commits, by the commit and the old name.
    fn renames<'a>(
        &self,
        commits: impl Iterator<Item = &'a String>,
    ) -> Result<HashMap<(String, String), Moved>> {
        let commits: HashSet<String> = commits.cloned().collect();
        let commits: Vec<String> = commits.into_iter().collect();
        self.fetch_renamed(&commits)?;
        let mut found = HashMap::new();
        for commits in batches(&commits) {
            let mut args = vec!["show", "--no-show-signature", "--no-ext-diff", "-z", "-M"];
            args.extend(["--diff-filter=R", "--name-status", "--format=%x01%H %ct"]);
            args.extend(commits.iter().map(String::as_str));
            args.push("--");
            let out = self.git(&args)?;
            let mut words = split(&out);
            let (mut commit, mut at) = (String::new(), 0);
            while let Some(word) = words.next() {
                if let Some(head) = word.strip_prefix('\u{1}') {
                    let (id, date) = head.split_once(' ').unwrap_or((head, ""));
                    (commit, at) = (id.into(), date.parse().unwrap_or(0));
                    continue;
                }
                let (Some(old), Some(to)) = (words.next(), words.next()) else {
                    bail!("git ended in the middle of a rename");
                };
                let moved = Moved {
                    to,
                    commit: commit.clone(),
                    at,
                };
                found.insert((commit.clone(), old), moved);
            }
        }
        Ok(found)
    }

    /// Whether a file was renamed after a note named it: not by the commit the note
    /// was saved at, or one before that. When this copy does not have that commit, a
    /// file that was there under the name had not been renamed yet, and for one that
    /// was not, the date of the note decides, in microseconds since the epoch.
    pub fn is_after(&self, moved: &Moved, file: &NamedFile, date: Option<u64>) -> bool {
        match file.commit.as_deref().and_then(|commit| self.find(commit)) {
            Some(commit) => {
                let args = ["merge-base", "--is-ancestor", &moved.commit, &commit];
                self.git(&args).is_err()
            }
            None => file.existed || date.is_none_or(|date| moved.at > date as i64 / 1_000_000),
        }
    }
}

/// Lists of names that each fit on a command line.
fn batches(names: &[String]) -> Vec<&[String]> {
    let mut found = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (at, name) in names.iter().enumerate() {
        if bytes + name.len() > BATCH_BYTES && at > start {
            found.push(&names[start..at]);
            (start, bytes) = (at, 0);
        }
        bytes += name.len() + 3;
    }
    if start < names.len() {
        found.push(&names[start..]);
    }
    found
}

/// The names in what git prints with `-z`.
fn split(out: &[u8]) -> impl Iterator<Item = String> + '_ {
    out.split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
}

/// The files in what `--name-status -z` prints.
fn changes(out: &[u8]) -> Result<Vec<Changed>> {
    let mut words = split(out);
    let mut found = Vec::new();
    while let Some(how) = words.next() {
        let mut path = || words.next().context("git ended in the middle of a change");
        let first = path()?;
        let (path, was, how) = match how.as_bytes()[0] {
            b'R' => (path()?, Some(first), How::Renamed),
            // The file it is a copy of did not change.
            b'C' => (path()?, None, How::Added),
            b'A' => (first, None, How::Added),
            b'D' => (first, None, How::Deleted),
            _ => (first, None, How::Modified),
        };
        let now = None;
        found.push(Changed {
            path,
            was,
            how,
            now,
        });
    }
    Ok(found)
}

fn line_of(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_string()
}

/// Why git did not do what it was asked, in its own words.
fn refusal(out: &Output) -> String {
    let said = String::from_utf8_lossy(&out.stderr);
    match said.lines().find(|line| !line.trim().is_empty()) {
        Some(line) => format!("git says {}", quote(line)),
        None => "git gave no reason".into(),
    }
}
