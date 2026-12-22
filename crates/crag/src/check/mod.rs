//! `crag check`: the decisions about the files a change touches, and who has to
//! answer before it is merged.
//!
//! It reads this machine's ledger, or a file `crag core export` wrote, and writes
//! to neither. No daemon has to run. The rules are in [`crag_core::check`], what
//! git knows is asked in `compare`, and `print` says what came of it.

mod compare;
mod print;

#[cfg(test)]
mod tests;

use anyhow::{anyhow, bail, ensure, Context, Result};
use compare::{Moved, Repo};
use crag_core::check::{
    judge, Change, Changed, How, Review, Said, Saw, Settings, SETTINGS, UNREADABLE,
};
use crag_core::cores::{self, Named, CORE_FILE};
use crag_core::record::{self, Id, Meant};
use crag_core::store::{schema, stamp, DeviceRoots, Store};
use print::Shown;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
crag check: the decisions about the files a change touches, and who has to answer

USAGE:
    crag check                     What a pull request from this folder would wait
                                   for: the files as they are here, compared with
                                   where this branch left the default branch

What to compare:
    --repo <folder>                The repository, when it is not this folder's
    --base <commit>                What the change goes into, when that is not the
                                   default branch
    --head <commit>                The change, when it is not the files here

Where the decisions are:
    --db <ledger>                  A ledger, when it is not this machine's
    --record <file>                A file that `crag core export` wrote
    --core <id>                    Which core is meant, when .crag/core does not say

Who has answered, by their names on GitHub:
    --author <name>                Who opened the pull request
    --opened <time>                When, as in 2026-12-21T09:30:00Z. A decision that is
                                   replaced after that is answered
    --approved-by <name>[@<commit>]
                                   Who approves it, and the version they looked at.
                                   Once for each of them

What to print:
    --warn                         Show the decisions and hold nothing back
    --json                         For a program
    --markdown                     For a comment on the pull request

It exits with 0 when nobody has to answer, with 1 while it waits for somebody, and
with 2 when it could not look. With --warn all three are 0. A flag it does not know
is always 2.

Who is who on GitHub is in .crag/check.toml on the default branch:

    stand_in = []                          # who may answer for anybody

    [people.emilycarter]                   # her name on GitHub
    name = \"Emily Carter\"
    writers = [\"emily\", \"emily-desktop\"]   # as `crag core writers` lists them
    stand_in = [\"joshmiller\"]              # who may answer while she is away

    [files]
    ignore = [\"**/*.lock\"]                 # paths that bring no decision up

    [decisions]
    wait_for = [\"*\"]                       # subjects that wait, the others are shown
";

/// What it exits with while it waits for somebody, and when it could not look.
const WAITS: i32 = 1;
const UNSEEN: i32 = 2;

/// Runs the command, and returns the exit code.
pub fn command(args: &[String]) -> i32 {
    let done = Asked::read(args).and_then(|asked| {
        let here = std::env::current_dir().context("reading the current folder")?;
        Ok(asked.answer(&here, crate::default_db))
    });
    match done {
        Ok((text, code)) => {
            print!("{text}");
            code
        }
        Err(why) => {
            eprintln!("crag: {why:#}\n\n{USAGE}");
            UNSEEN
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Form {
    #[default]
    Text,
    Json,
    Markdown,
}

/// What a command line asks.
#[derive(Debug, Default)]
struct Asked {
    repo: Option<PathBuf>,
    base: Option<String>,
    head: Option<String>,
    db: Option<PathBuf>,
    record: Option<PathBuf>,
    core: Option<Id>,
    author: Option<String>,
    opened: Option<u64>,
    /// Each with the version they looked at, when that was said.
    approved_by: Vec<(String, Option<String>)>,
    warn: bool,
    form: Form,
}

/// Why the check could not look.
struct Failed {
    says: &'static str,
    why: anyhow::Error,
}

impl From<anyhow::Error> for Failed {
    fn from(why: anyhow::Error) -> Failed {
        let says = "crag could not check this change";
        Failed { says, why }
    }
}

fn unreadable(why: anyhow::Error) -> Failed {
    let says = UNREADABLE;
    Failed { says, why }
}

/// The record a check looks into.
struct Record {
    store: Store,
    core: i64,
    /// Whether the numbers of its notes mean something to whoever asks.
    is_ledger: bool,
    remarks: Vec<String>,
}

impl Asked {
    fn read(args: &[String]) -> Result<Asked> {
        let mut asked = Asked::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--warn" => {
                    asked.warn = true;
                    continue;
                }
                "--json" | "--markdown" => {
                    ensure!(asked.form == Form::Text, "it prints one form at a time");
                    asked.form = match arg.as_str() {
                        "--json" => Form::Json,
                        _ => Form::Markdown,
                    };
                    continue;
                }
                "--repo" | "--base" | "--head" | "--db" | "--record" | "--core" | "--author"
                | "--opened" | "--approved-by" => {}
                _ => bail!("crag check does not know {arg:?}"),
            }
            let value = args.next().filter(|value| !value.is_empty());
            let value = value.with_context(|| format!("{arg} needs a value"))?;
            match arg.as_str() {
                "--repo" => asked.repo = Some(value.into()),
                "--base" => asked.base = Some(value.clone()),
                "--head" => asked.head = Some(value.clone()),
                "--db" => asked.db = Some(value.into()),
                "--record" => asked.record = Some(value.into()),
                "--core" => {
                    let id = value.parse().map_err(|_| {
                        anyhow!("{value:?} is no id of a core. That is 64 characters of 0-9 a-f")
                    });
                    asked.core = Some(id?);
                }
                "--author" => asked.author = Some(value.clone()),
                "--opened" => {
                    let at = stamp::parse_iso_micros(value);
                    asked.opened = Some(at.with_context(|| {
                        format!("{value:?} is no time. Write it as in 2026-12-21T09:30:00Z")
                    })?);
                }
                _ => asked.approved_by.push(match value.split_once('@') {
                    Some((name, commit)) if !name.is_empty() && !commit.is_empty() => {
                        (name.into(), Some(commit.into()))
                    }
                    Some(_) => bail!("{value:?} is not a name, or a name@commit"),
                    None => (value.clone(), None),
                }),
            }
        }
        ensure!(
            asked.db.is_none() || asked.record.is_none(),
            "--db and --record both say where the decisions are. Give one of them"
        );
        Ok(asked)
    }

    /// What to print, and the exit code.
    fn answer(&self, here: &Path, default_db: impl FnOnce() -> PathBuf) -> (String, i32) {
        let (text, code) = match self.look(here, default_db) {
            Ok(shown) => {
                let code = if shown.report.is_waiting() { WAITS } else { 0 };
                let text = match self.form {
                    Form::Text => print::text(&shown),
                    Form::Json => print::json(&shown),
                    Form::Markdown => print::markdown(&shown),
                };
                (text, code)
            }
            Err(Failed { says, why }) => {
                let text = match self.form {
                    Form::Json => print::failed_json(says, &why, self.warn),
                    Form::Text | Form::Markdown => print::failed_text(says, &why),
                };
                (text, UNSEEN)
            }
        };
        (text, if self.warn { 0 } else { code })
    }

    fn look(
        &self,
        here: &Path,
        default_db: impl FnOnce() -> PathBuf,
    ) -> std::result::Result<Shown, Failed> {
        let repo = match &self.repo {
            Some(repo) => Repo::open(&here.join(repo))?,
            None => Repo::open(here)?,
        };
        let default = repo.default_branch();
        let base = self.base.as_ref().or(default.as_ref()).context(
            "crag cannot tell which branch is the default one here. Name what the change goes \
             into with --base",
        )?;
        let base = repo.commit(base)?;
        let head = self
            .head
            .as_ref()
            .map(|head| repo.commit(head))
            .transpose()?;
        let last = match &head {
            Some(head) => head.clone(),
            None => repo.commit("HEAD")?,
        };
        let fork = repo.fork(&base, &last)?;

        // A change must not say who answers for it, not even by going into another
        // branch. Only where the files here are looked at, and nothing is merged
        // yet, is it shown what a new file would do.
        let trusted = default.map(|name| repo.commit(&name)).transpose()?;
        let trusted = trusted.as_ref().unwrap_or(&base);
        let setting = |path: &str| {
            let here = || std::fs::read_to_string(repo.folder.join(path)).ok();
            let merged = repo.text(trusted, path);
            merged.or_else(|| head.is_none().then(here).flatten())
        };
        let settings = match setting(SETTINGS) {
            Some(text) => Settings::read(&text).map_err(anyhow::Error::msg)?,
            None => Settings::default(),
        };
        let named = match setting(CORE_FILE) {
            Some(text) => Some(cores::read_named(&text).with_context(|| {
                format!("{CORE_FILE} names no core. Its first line has to be the core's name")
            })?),
            None => None,
        };

        let record = match &self.record {
            Some(file) => self.read_file(&here.join(file), named.as_ref()),
            None => {
                let db = self.db.as_ref().map(|db| here.join(db));
                self.read_ledger(&db.unwrap_or_else(default_db), named.as_ref())
            }
        };
        let record = record.map_err(unreadable)?;
        let project = named.and_then(|named| named.project);
        let project = project.filter(|name| !name.is_empty()).or_else(|| {
            crate::hook::project_at(&repo.folder, &record.store, &DeviceRoots::load(None))
        });

        let mut change = Change {
            files: repo.changed(&fork, head.as_deref(), &settings.ignore)?,
            author: self.author.clone(),
            opened: self.opened,
            reviews: self.reviews(&repo, &base, &settings)?,
        };
        let conn = record.store.conn();
        let core = cores::name_of(conn, record.core).map_err(unreadable)?;
        let named = record::named_files(conn, record.core, project.as_deref());
        let named = named.map_err(unreadable)?;
        let is_empty = named.is_empty();
        let names = Names::of(&repo, &base, named, &mut change)?;
        let began = repo.began(&base, &last, &fork)?;
        let meets = |path: &str| names.meets(path);
        let found = record::decisions(conn, record.core, project.as_deref(), began, &meets);
        let mut found = found.map_err(unreadable)?;
        names.name_now(&repo, &mut found);
        let mut report = judge(&found, &change, &settings);
        if self.warn {
            report.warn_only();
        }
        report.remarks.extend(record.remarks);
        let plain = crate::core_cmd::plain(&core);
        if is_empty {
            // A name that is written differently would pass everything for ever.
            let here = project.as_deref().unwrap_or("this repository");
            report.remarks.push(format!(
                "No note in {plain} is about a file of {here}. That is what this repository is \
                 called there."
            ));
        }
        for path in [SETTINGS, CORE_FILE] {
            if change.files.iter().any(|file| file.path == path) {
                report.remarks.push(format!(
                    "This change also edits {path}. What it says there counts once it is merged."
                ));
            }
        }
        Ok(Shown {
            report,
            core_id: cores::id_of(conn, &core).map_err(unreadable)?,
            core: plain.into(),
            base: fork,
            head,
            is_warning: self.warn,
            is_numbered: record.is_ledger,
        })
    }

    fn reviews(&self, repo: &Repo, base: &str, settings: &Settings) -> Result<Vec<Review>> {
        let mut found = Vec::new();
        for (by, commit) in &self.approved_by {
            let saw = match commit {
                None => Saw::This,
                Some(commit) => match repo.find(commit) {
                    None => Saw::Unknown,
                    Some(commit) => {
                        let fork = repo.fork(base, &commit)?;
                        Saw::Files(repo.changed(&fork, Some(&commit), &settings.ignore)?)
                    }
                },
            };
            found.push(Review {
                by: by.clone(),
                said: Said::Approved,
                saw,
            });
        }
        Ok(found)
    }

    /// A core out of a file, in a ledger that is only in memory.
    fn read_file(&self, file: &Path, named: Option<&Named>) -> Result<Record> {
        let name = crag_core::paths::slash(file);
        ensure!(file.is_file(), "There is no file {name}");
        let input = std::fs::File::open(file).with_context(|| format!("opening {name}"))?;
        let conn = Connection::open_in_memory()?;
        schema::ensure(&conn)?;
        let id = self.meant(named)?;
        let input = std::io::BufReader::new(input);
        let taken = record::import(&conn, input, Meant { id, named })?;
        let mut remarks = Vec::new();
        if !taken.is_vouched {
            remarks.push(format!(
                "Nothing here says which core is meant, so crag took the one in the file. Its id \
                 is {}. Check that with whoever made the core, and put it in {CORE_FILE}.",
                taken.id
            ));
        }
        if taken.waiting > 0 {
            remarks.push(
                "The record file is not complete. A newer decision can be missing here.".into(),
            );
        }
        Ok(Record {
            store: Store::over(conn),
            core: taken.n,
            is_ledger: false,
            remarks,
        })
    }

    fn read_ledger(&self, db: &Path, named: Option<&Named>) -> Result<Record> {
        let name = crag_core::paths::slash(db);
        ensure!(
            db.is_file(),
            "There is no ledger at {name}. Name one with --db, or a file with --record"
        );
        let store = Store::open_anywhere(db)?;
        let conn = store.conn();
        let version = schema::user_version(conn)?;
        ensure!(
            version <= schema::latest(),
            "The ledger {name} is from a newer crag. Update crag to read it"
        );
        ensure!(
            version == schema::latest(),
            "The ledger {name} is from an older crag. Run crag core list once to bring it up to \
             date"
        );
        let core = match (self.meant(named)?, named) {
            (Some(id), _) => cores::with_id(conn, &id)?
                .with_context(|| format!("This machine does not have the core with the id {id}"))?,
            (None, Some(named)) if named.name != cores::PERSONAL => cores::resolve(conn, named)?
                .with_context(|| format!("This machine does not have the core {}", named.name))?,
            _ => 1,
        };
        Ok(Record {
            store,
            core,
            is_ledger: true,
            remarks: Vec::new(),
        })
    }

    /// The id of the core that is meant, by who asks or else by the repository.
    fn meant(&self, named: Option<&Named>) -> Result<Option<Id>> {
        let id = self.core.or(named.and_then(|named| named.id));
        ensure!(
            id != Some(Id::NONE),
            "The id in {CORE_FILE} is not one. It has 64 characters of 0-9 a-f"
        );
        Ok(id)
    }
}

/// What files are called: those a change touches, and those notes name.
struct Names {
    /// Every name of a file that changed.
    changed: HashSet<String>,
    /// The names that are no file any more where the change goes.
    moved: HashMap<String, Moved>,
}

impl Names {
    /// Finds what every file is called by now in commit `base`, where the change
    /// goes, and tells the change.
    fn of(repo: &Repo, base: &str, named: Vec<String>, change: &mut Change) -> Result<Names> {
        let before = |file: &Changed| match (file.how, &file.was) {
            (How::Added, _) => None,
            (_, Some(was)) => Some(was.clone()),
            (_, None) => Some(file.path.clone()),
        };
        let mut names = named;
        names.extend(change.files.iter().filter_map(before));
        names.sort_unstable();
        names.dedup();
        let moved = repo.moved(base, &names)?;
        let seen = change.reviews.iter_mut().filter_map(|review| {
            let Saw::Files(files) = &mut review.saw else {
                return None;
            };
            Some(files)
        });
        for file in seen.chain([&mut change.files]).flatten() {
            let moved = before(file).and_then(|name| moved.get(&name));
            file.now = moved.map(|moved| moved.to.clone());
        }
        let changed = change.files.iter().flat_map(Changed::names);
        Ok(Names {
            changed: changed.map(String::from).collect(),
            moved,
        })
    }

    /// Whether a file a note names can be one that changed.
    fn meets(&self, path: &str) -> bool {
        let now = self.moved.get(path);
        self.changed.contains(path) || now.is_some_and(|now| self.changed.contains(&now.to))
    }

    /// Says what the files of each decision are called now.
    fn name_now(&self, repo: &Repo, found: &mut record::Decisions) {
        let replaced = found.replaced.iter_mut().map(|old| &mut old.decision);
        for decision in found.current.iter_mut().chain(replaced) {
            let saved_at = decision.saved_at;
            for file in &mut decision.files {
                let moved = self.moved.get(&file.path);
                let moved = moved.filter(|moved| repo.is_after(moved, file, saved_at));
                file.now = moved.map(|moved| moved.to.clone());
            }
        }
    }
}
