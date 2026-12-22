//! What git says about a change: which files it touches, where it began, and what
//! the files a note names are called now.
//!
//! Git gives names and dates and never runs anything of the change. Whatever a
//! caller names is made into the id of a commit first, so no name can be taken
//! for a flag. A path can be called like anything git prints, so what it prints is
//! read record by record, and only where a record has to start ([`records`]).

use anyhow::{bail, ensure, Context, Result};
use crag_core::check::{Changed, How};
use crag_core::read::git;
use crag_core::record::NamedFile;
use crag_core::words::quote;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::rc::Rc;

/// A repository, with or without files checked out.
pub struct Repo {
    /// The top of its files, or its git folder when it has none.
    pub folder: PathBuf,
    pub has_files: bool,
    /// What git is told in its environment ([`git::run_with`]).
    env: Vec<(String, Option<String>)>,
    /// What was asked about the history of a commit last. One run answers many pull
    /// requests that go into the same branch.
    asked: RefCell<Option<Rc<RefCell<History>>>>,
}

/// A name that was given up for another one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Moved {
    to: String,
    commit: String,
    /// When that commit was made, in seconds since the epoch.
    at: i64,
}

/// When a file had the name somebody gives it.
#[derive(Debug, Clone, Copy)]
pub enum When<'a> {
    /// In this commit.
    At(&'a str),
    /// When a note named it, which was saved at this moment, in microseconds since
    /// the epoch.
    Named(&'a NamedFile, Option<u64>),
}

/// The most names or commits that are given to git at once: a command line is
/// short on Windows.
const BATCH_BYTES: usize = 16_000;

/// The most new or deleted files in one commit that git compares with each other to
/// find renames. Each is compared with each of the others, which takes three seconds
/// for so many, and git's own limit is a fifth of this.
const RENAMES: usize = 5000;

/// How long before a commit, or before a pull request, the work on it can have begun,
/// in seconds. A note about that is often saved before there is anything to commit.
const SITTING: i64 = 86_400;

/// How long before a pull request is opened its commits can have been written, in
/// seconds. One from longer ago was taken from something else.
const MONTH: i64 = 30 * SITTING;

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
                asked: RefCell::default(),
            });
        }
        let bare = ask(&["--is-bare-repository", "--absolute-git-dir"])?;
        let said = String::from_utf8_lossy(&bare.stdout).into_owned();
        match said.lines().collect::<Vec<_>>()[..] {
            ["true", folder] => Ok(Repo {
                folder: PathBuf::from(folder),
                has_files: false,
                env: Vec::new(),
                asked: RefCell::default(),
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
            asked: RefCell::default(),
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
        args.extend(["--no-recurse-submodules", "--filter=blob:none"]);
        args.extend(["--end-of-options", "origin"]);
        args.extend(what.iter().map(String::as_str));
        self.git(&args)?;
        Ok(())
    }

    /// Those of these commits that have more new and deleted files than git compares.
    /// What it reads to compare the others is fetched first, in one go. By itself it
    /// would ask for it commit by commit, and a team that has notes about files of
    /// years ago would wait for minutes.
    fn ready_renames(&self, commits: &[String]) -> Result<HashSet<String>> {
        let mut too_many = HashSet::new();
        let mut wanted: HashSet<String> = HashSet::new();
        for commits in batches(commits) {
            let out = self.show(commits, &["--no-renames", "--diff-filter=AD"])?;
            let mut all: HashMap<String, [Vec<String>; 2]> = HashMap::new();
            for (commit, record) in records(&out)? {
                let ids = all.entry(commit.id).or_default();
                match record.how {
                    b'A' => ids[0].push(record.id),
                    _ => ids[1].push(record.id_before),
                }
            }
            for (commit, [added, deleted]) in all {
                // One that moved as it was is told by its id.
                let [new, old] = [&added, &deleted].map(|ids| ids.iter().collect::<HashSet<_>>());
                let lone = |ids: &[String], other: &HashSet<&String>| {
                    ids.iter().filter(|id| !other.contains(id)).count()
                };
                let pairs = lone(&added, &old) * lone(&deleted, &new);
                if pairs > RENAMES * RENAMES {
                    too_many.insert(commit);
                } else if pairs > 0 {
                    wanted.extend(new.symmetric_difference(&old).map(|id| id.to_string()));
                }
            }
        }
        if !self.env.is_empty() {
            let wanted: Vec<String> = wanted.into_iter().collect();
            for some in batches(&wanted) {
                // Nothing that is here helps to say what is wanted.
                self.take(&["-c", "fetch.negotiationAlgorithm=noop"], some)?;
            }
        }
        Ok(too_many)
    }

    /// What these commits changed, for [`records`]. One that merges says it once for
    /// each side.
    fn show(&self, commits: &[String], how: &[&str]) -> Result<Vec<u8>> {
        let mut args = vec!["show", "-m", "--no-show-signature", "--no-ext-diff", COMMIT];
        args.extend(["--raw", "--no-abbrev", "-z"]);
        args.extend(how);
        args.push("--end-of-options");
        args.extend(commits.iter().map(String::as_str));
        args.push("--");
        self.git(&args)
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

    /// The last commits a change has in common with what it goes into. There are
    /// several once each side has taken in some of the other, and then none of them
    /// alone says what the change does.
    pub fn forks(&self, base: &str, head: &str) -> Result<Vec<String>> {
        let found = self.git(&["merge-base", "--all", base, head]);
        let found = found.with_context(|| {
            let whole = match self.is_shallow() {
                true => format!(". {SHALLOW}"),
                false => String::new(),
            };
            format!("git finds no commit where this branch began{whole}")
        })?;
        let found = String::from_utf8_lossy(&found).into_owned();
        Ok(found.lines().map(String::from).collect())
    }

    /// The files a change touches that began at `forks` and goes into `base`: what
    /// differs between any of those and commit `to`, or the files as they are here.
    /// `ignore` are patterns git leaves out.
    pub fn changed(
        &self,
        forks: &[String],
        base: &str,
        to: Option<&str>,
        ignore: &[String],
    ) -> Result<Vec<Changed>> {
        let mut found: Vec<Changed> = Vec::new();
        for fork in forks {
            for file in self.differs(fork, to, ignore)? {
                if !found.iter().any(|known| known.path == file.path) {
                    found.push(file);
                }
            }
        }
        if forks.len() > 1 {
            // What the change took over from the other side is there already, and is
            // no change of it.
            let differs = self.differs(base, to, ignore)?;
            let differs: HashSet<&str> = differs.iter().flat_map(Changed::names).collect();
            found.retain(|file| file.names().any(|name| differs.contains(name)));
        }
        Ok(found)
    }

    fn differs(&self, from: &str, to: Option<&str>, ignore: &[String]) -> Result<Vec<Changed>> {
        let mut paths = vec!["--".to_string(), ":/".to_string()];
        paths.extend(ignore.iter().map(|p| format!(":(top,exclude,glob){p}")));
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let how = ["-M", "--raw", "--no-abbrev", "-z"];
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
                    id: None,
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

    /// When work on a change began, in microseconds since the epoch. `opened` is when
    /// its pull request was opened.
    ///
    /// That is the date of the commit it was started from. Bringing a branch up to
    /// date moves that commit, and GitHub has a button for it, so the change's own
    /// commits are asked too: for the one they were first put on, and for when they
    /// were written, which stays the same when they are put on another. Whoever makes
    /// one new commit of them all changes that as well, and nobody can change when the
    /// pull request was opened.
    pub fn began(
        &self,
        base: &str,
        head: &str,
        forks: &[String],
        opened: Option<u64>,
    ) -> Result<u64> {
        let opened = opened.map(|at| (at / 1_000_000) as i64);
        let range = format!("{base}..{head}");
        let format = "--format=%m %at %ct";
        let log = ["log", "--no-show-signature", "--boundary", format, &range];
        let log = self.git(&log)?;
        let mut dates: Vec<(bool, i64, i64)> = Vec::new();
        let mut read = |lines: &[u8]| -> Result<()> {
            for line in String::from_utf8_lossy(lines).lines() {
                let mut words = line.split(' ');
                let is_own = words.next() != Some("-");
                let mut date = || words.next().and_then(|date| date.parse::<i64>().ok());
                let (Some(written), Some(made)) = (date(), date()) else {
                    bail!("git gave a commit without a date");
                };
                dates.push((is_own, written, made));
            }
            Ok(())
        };
        read(&log)?;
        for fork in forks {
            let own = ["log", "-1", "--no-show-signature", "--format=- 0 %ct", fork];
            read(&self.git(&own)?)?;
        }
        let newest = dates.iter().map(|(_, _, made)| *made).max();
        let ended = opened.or(newest).unwrap_or(0);
        let own = dates.iter().filter_map(|(is_own, written, made)| {
            let is_other = *is_own && *written < ended - MONTH;
            match is_own {
                true => (!is_other).then_some(written - SITTING),
                false => Some(*made),
            }
        });
        let began = own.chain(opened.map(|at| at - SITTING)).min();
        Ok(began.unwrap_or(0).max(0) as u64 * 1_000_000)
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

    fn is_ancestor(&self, older: &str, newer: &str) -> bool {
        let args = ["merge-base", "--is-ancestor", older, newer];
        self.git(&args).is_ok()
    }

    /// What became of the files up to commit `base`, for these names at least.
    ///
    /// It asks about the whole history. A date would not do for a start: work that
    /// is merged today can have been committed long before somebody saved a note
    /// about what it renames. A copy without the older commits is refused when it
    /// cannot say what became of a name: a decision would be missing without a word.
    pub fn history(&self, base: &str, names: &[NamedFile]) -> Result<Rc<RefCell<History>>> {
        let known = self.asked.borrow().clone();
        let known = known.filter(|history| history.borrow().base == base);
        let history = match known {
            Some(history) => history,
            None => Rc::new(RefCell::new(History::of(self, base)?)),
        };
        history.borrow_mut().look(self, names)?;
        *self.asked.borrow_mut() = Some(history.clone());
        Ok(history)
    }

    /// Every commit up to `base` that took a file away, by the file, the newest first.
    /// With `merges` it is about those that merge, and what each side of one had.
    ///
    /// Git is not told which files are meant. For each commit it would compare each
    /// of them with each change, which takes minutes for some hundred files in a large
    /// repository. All of them in one go take seconds.
    fn removed(&self, base: &str, merges: bool) -> Result<HashMap<String, Vec<String>>> {
        let mut args = vec!["log", "--no-show-signature", "--no-ext-diff", COMMIT];
        args.extend([
            "--no-renames",
            "--diff-filter=D",
            "--raw",
            "--no-abbrev",
            "-z",
        ]);
        if merges {
            args.extend(["--merges", "-m"]);
        }
        args.extend(["--end-of-options", base, "--"]);
        let mut found: HashMap<String, Vec<String>> = HashMap::new();
        for (commit, record) in records(&self.git(&args)?)? {
            let commits = found.entry(record.path).or_default();
            if commits.last() != Some(&commit.id) {
                commits.push(commit.id);
            }
        }
        Ok(found)
    }

    /// The renames in these commits, by the commit and the old name.
    fn renames(&self, commits: &[String]) -> Result<HashMap<(String, String), Moved>> {
        let mut found = HashMap::new();
        let limit = format!("-l{RENAMES}");
        for commits in batches(commits) {
            let out = self.show(commits, &["-M", &limit, "--diff-filter=R"])?;
            for (commit, record) in records(&out)? {
                let to = record.to.context("git gave a rename without a new name")?;
                let moved = Moved {
                    to,
                    commit: commit.id.clone(),
                    at: commit.at,
                };
                found.insert((commit.id, record.path), moved);
            }
        }
        Ok(found)
    }

    /// Whether a file was renamed after it had the name in question: not by a commit
    /// that was there by then. When this copy does not have the commit a note was
    /// saved at, a file that was there under the name had not been renamed yet, and
    /// for one that was not, the date of the note decides.
    fn is_after(&self, moved: &Moved, when: When) -> bool {
        let (commit, by_date) = match when {
            When::At(commit) => (Some(commit.to_string()), true),
            When::Named(file, date) => {
                let commit = file.commit.as_deref().and_then(|commit| self.find(commit));
                let is_later = |date: u64| moved.at > date as i64 / 1_000_000;
                (commit, file.existed || date.is_none_or(is_later))
            }
        };
        match commit {
            Some(commit) => !self.is_ancestor(&moved.commit, &commit),
            None => by_date,
        }
    }
}

/// What the files of a repository were called before, up to one commit.
pub struct History {
    base: String,
    there: HashSet<String>,
    /// The files that are there, by their name in lower case.
    any_case: HashMap<String, Vec<String>>,
    removed: HashMap<String, Vec<String>>,
    /// The same for commits that merge, once somebody asked.
    removed_by_merges: Option<HashMap<String, Vec<String>>>,
    /// Each time a name was given up for another one, the newest first.
    moves: HashMap<String, Vec<Moved>>,
    looked: HashSet<String>,
    /// The names nobody can tell anything about.
    lost: HashSet<String>,
}

impl History {
    fn of(repo: &Repo, base: &str) -> Result<History> {
        let there = repo.git(&["ls-tree", "-r", "-z", "--name-only", "--full-tree", base])?;
        let there: HashSet<String> = split(&there).collect();
        let mut any_case: HashMap<String, Vec<String>> = HashMap::new();
        for name in &there {
            let names = any_case.entry(name.to_lowercase()).or_default();
            names.push(name.clone());
        }
        Ok(History {
            base: base.into(),
            there,
            any_case,
            removed: repo.removed(base, false)?,
            removed_by_merges: None,
            moves: HashMap::new(),
            looked: HashSet::new(),
            lost: HashSet::new(),
        })
    }

    /// Finds what became of these names, and of what they were renamed to.
    fn look(&mut self, repo: &Repo, names: &[NamedFile]) -> Result<()> {
        let mut next: Vec<String> = names.iter().map(|file| file.path.clone()).collect();
        let mut unexplained = Vec::new();
        loop {
            next.retain(|name| self.looked.insert(name.clone()));
            if next.is_empty() {
                break;
            }
            let mut removed: Vec<(String, Vec<String>)> = Vec::new();
            for name in std::mem::take(&mut next) {
                let commits = match self.removed.get(&name) {
                    Some(commits) => Some(commits),
                    None if self.there.contains(&name) => continue,
                    // Whoever merges can put a file elsewhere, as git suggests when the
                    // other side renamed its folder. Every other rename shows in such a
                    // commit as well, so it is asked only about what nothing explains.
                    None => {
                        if self.removed_by_merges.is_none() {
                            self.removed_by_merges = Some(repo.removed(&self.base, true)?);
                        }
                        let merges = self.removed_by_merges.as_ref();
                        merges.and_then(|merges| merges.get(&name))
                    }
                };
                match commits {
                    Some(commits) => removed.push((name, commits.clone())),
                    None => unexplained.push(name),
                }
            }
            let commits: HashSet<&String> = removed.iter().flat_map(|(_, all)| all).collect();
            let commits: Vec<String> = commits.into_iter().cloned().collect();
            let too_many = repo.ready_renames(&commits)?;
            let renames = repo.renames(&commits)?;
            for (name, commits) in removed {
                let mut moves = Vec::new();
                for commit in commits {
                    let key = (commit, name.clone());
                    if let Some(moved) = renames.get(&key) {
                        next.push(moved.to.clone());
                        moves.push(moved.clone());
                    } else if too_many.contains(&key.0) && !self.there.contains(&name) {
                        self.lost.insert(name.clone());
                    }
                }
                self.moves.insert(name, moves);
            }
        }
        ensure!(
            unexplained.is_empty() || !repo.is_shallow(),
            "crag cannot tell what some files were called before. {SHALLOW}"
        );
        for name in unexplained {
            if self.of_case(&name).is_none() && !self.look_across(repo, &name, names)? {
                self.lost.insert(name);
            }
        }
        Ok(())
    }

    /// Finds what a file is called now that was never here under its name: it was
    /// renamed on the branch it was made on, and the branch was merged as one commit.
    /// Where a commit is here that a note about it was saved at, git can compare the
    /// two.
    fn look_across(&mut self, repo: &Repo, name: &str, names: &[NamedFile]) -> Result<bool> {
        let commits = names.iter().filter(|file| file.path == name);
        let commits = commits.filter_map(|file| file.commit.as_deref());
        for commit in commits.filter_map(|commit| repo.find(commit)) {
            let limit = format!("-l{RENAMES}");
            let how = [
                "-M",
                &limit,
                "--diff-filter=R",
                "--raw",
                "--no-abbrev",
                "-z",
            ];
            let ends = ["--end-of-options", &commit, &self.base, "--"];
            let out = repo.git(&[&["diff-tree", "-r"], &how[..], &ends].concat())?;
            for (_, record) in records(&out)? {
                if let (true, Some(to)) = (record.path == name, record.to) {
                    let moved = Moved {
                        to,
                        commit: self.base.clone(),
                        at: i64::MAX,
                    };
                    self.moves.insert(name.into(), vec![moved]);
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// The file that is there and is called the same but for upper and lower case. A
    /// disk that does not tell the two apart can give a name that git does not have.
    fn of_case(&self, name: &str) -> Option<&String> {
        match &self.any_case.get(&name.to_lowercase())?[..] {
            [one] if one != name => Some(one),
            _ => None,
        }
    }

    /// What a file is called by now that had this name then. `None` when that is still
    /// its name, or it is gone. A file that was renamed and left something under its
    /// old name has its new one.
    pub fn now(&self, repo: &Repo, name: &str, when: When) -> Option<String> {
        let mut last: Option<&Moved> = None;
        let mut seen = HashSet::from([name]);
        loop {
            let at = last.map_or(name, |last| &last.to);
            let moves = self.moves.get(at).map_or(&[][..], Vec::as_slice);
            let mut older = moves.iter().rev();
            let next = match last {
                None => older.find(|moved| repo.is_after(moved, when)),
                Some(last) => {
                    let later = older.find(|moved| repo.is_ancestor(&last.commit, &moved.commit));
                    later.or(moves.first().filter(|_| !self.there.contains(at)))
                }
            };
            match next {
                Some(next) if seen.insert(&next.to) => last = Some(next),
                _ => break,
            }
        }
        match last {
            Some(last) => Some(last.to.clone()),
            None if self.there.contains(name) => None,
            None => self.of_case(name).cloned(),
        }
    }

    /// Whether a file of this name can be one of those `is_one` says yes to, whenever
    /// it had the name.
    pub fn can_be(&self, name: &str, is_one: &dyn Fn(&str) -> bool) -> bool {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut next = vec![name];
        while let Some(name) = next.pop() {
            if !seen.insert(name) {
                continue;
            }
            if is_one(name) {
                return true;
            }
            let moves = self.moves.get(name).map_or(&[][..], Vec::as_slice);
            next.extend(moves.iter().map(|moved| moved.to.as_str()));
            next.extend(self.of_case(name).map(String::as_str));
        }
        false
    }

    /// Whether nobody can tell what became of a file of this name: it was never here,
    /// or a commit took it away that changed more than git compares.
    pub fn is_lost(&self, name: &str) -> bool {
        self.lost.contains(name)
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

/// How git is asked to say which commit comes next: a character no record starts
/// with, the id and when it was made.
const COMMIT: &str = "--format=%x01%H %ct";

/// A commit, as [`COMMIT`] has it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Commit {
    id: String,
    at: i64,
}

/// One file that differs, as `--raw` prints it.
#[derive(Debug, PartialEq, Eq)]
struct Record {
    how: u8,
    /// What was in the file, and what is. All zeros where there is none.
    id_before: String,
    id: String,
    /// Whether it can be run, or is a link.
    mode: String,
    path: String,
    /// The other name, of one that was renamed or copied.
    to: Option<String>,
}

/// What `--raw -z` prints, each file with the commit it comes under. A path follows
/// its record, and is never taken for one.
fn records(out: &[u8]) -> Result<Vec<(Commit, Record)>> {
    let odd = || "git said something that crag does not read";
    let mut words = split(out);
    let mut found = Vec::new();
    let mut commit = Commit::default();
    while let Some(word) = words.next() {
        let word = word.trim_start_matches('\n');
        if let Some(head) = word.strip_prefix('\u{1}') {
            let (id, at) = head.split_once(' ').with_context(odd)?;
            ensure!(is_id(id), odd());
            commit = Commit {
                id: id.into(),
                at: at.trim().parse().with_context(odd)?,
            };
            continue;
        }
        // As in `:100644 000000 <id before> <id after> D`.
        let fields: Vec<&str> = word
            .strip_prefix(':')
            .with_context(odd)?
            .split(' ')
            .collect();
        let [_, mode, id_before, id, how] = fields[..] else {
            bail!(odd());
        };
        ensure!(is_id(id_before) && is_id(id) && !how.is_empty(), odd());
        let how = how.as_bytes()[0];
        let mut path = || words.next().context("git ended in the middle of a change");
        found.push((
            commit.clone(),
            Record {
                how,
                id_before: id_before.into(),
                id: id.into(),
                mode: mode.into(),
                path: path()?,
                to: matches!(how, b'R' | b'C').then(path).transpose()?,
            },
        ));
    }
    Ok(found)
}

fn is_id(word: &str) -> bool {
    [40, 64].contains(&word.len()) && word.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The files in what `--raw -z` prints about two commits.
fn changes(out: &[u8]) -> Result<Vec<Changed>> {
    let change = |(_, record): (Commit, Record)| {
        let (path, was, how) = match (record.how, record.to) {
            (b'R', Some(to)) => (to, Some(record.path), How::Renamed),
            // The file it is a copy of did not change.
            (b'C', Some(to)) => (to, None, How::Added),
            (b'A', _) => (record.path, None, How::Added),
            (b'D', _) => (record.path, None, How::Deleted),
            _ => (record.path, None, How::Modified),
        };
        // Git has no id for what is in a file here and was never committed.
        let is_known = how == How::Deleted || record.id.bytes().any(|b| b != b'0');
        Changed {
            path,
            was,
            how,
            now: None,
            id: is_known.then(|| format!("{} {}", record.mode, record.id)),
        }
    };
    Ok(records(out)?.into_iter().map(change).collect())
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
