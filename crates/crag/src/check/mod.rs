//! `crag check`: the notes about the files a change touches, and who asked to be asked
//! before it is merged.
//!
//! It reads this machine's ledger, or a file `crag core export` wrote, and writes
//! to neither. The rules are in [`crag_core::check`], what
//! git knows is asked in `compare`, and `print` says what came of it. `github` does
//! the same for the pull requests of a repository on GitHub, with the calls in
//! `api`, and reads the record from the team's server. `app` gets the token it writes
//! there with. `setup` gets a repository
//! ready for that, and `page` writes what was decided for somebody who opens a file
//! and types nothing.

mod api;
mod app;
mod compare;
mod github;
mod page;
mod print;
mod setup;

#[cfg(test)]
mod tests;

use anyhow::{anyhow, bail, ensure, Context, Result};
use compare::{History, Repo, When};
use crag_core::check::{
    judge, Change, Changed, How, Review, Said, Saw, Settings, Void, SETTINGS, UNREADABLE,
};
use crag_core::cores::{self, Named, CORE_FILE};
use crag_core::record::{self, Decision, Id, Install, Meant, NamedFile};
use crag_core::store::{schema, stamp, DeviceRoots, Store};
use crag_core::words::{many, printable};
use print::Shown;
use rusqlite::Connection;
use std::collections::HashSet;
use std::io::{BufRead, Seek};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
crag check: the notes about the files a change touches, and who asked to be asked first

USAGE:
    crag check                     What a pull request from this folder would wait
                                   for: the files as they are here, compared with
                                   where this branch left the default branch

What to compare:
    --repo <folder>                The repository, when it is not this folder's
    --base <commit>                What the change goes into, when that is not the
                                   default branch
    --head <commit>                The change, when it is not the files here

Where the notes are:
    --db <ledger>                  A ledger, when it is not this machine's
    --record <file>                A file that `crag core export` wrote
    --core <id>                    Which core is meant, when .crag/core does not say

Who has answered, by their names on GitHub:
    --author <name>                Who opened the pull request
    --opened <time>                When, as in 2026-12-21T09:30:00Z. Whoever stopped
                                   asking after that is named
    --approved-by <name>[@<commit>]
                                   Who approves it, and the version they looked at.
                                   It counts while the files are as they were then.
                                   Once for each of them

To read everything that was decided:
    --page [<file>]                Write every decision about files of this repository
                                   as one page to open in a browser, each with what
                                   stood before it. Without a name it goes to your home
                                   folder. Only --repo, --db, --record and --core go
                                   with it

What to print:
    --json                         For a program
    --markdown                     For a comment on the pull request

It waits only for somebody who said \"ask me first\" about a note, until they approve or
no longer ask. Every other note is shown and holds nothing up. It exits with 0 when
nobody has to answer, with 1 while it waits, and with 2 when it could not look or does
not know a flag.

On GitHub, where it answers with one comment and one status on each pull request:

    crag check setup [--core <owner/name>]
                                   Get this repository ready. It writes the workflows
                                   and .crag/check.toml, and says what is left to do.
                                   A file that is there stays as it is. A name on
                                   GitHub that it guessed counts for nothing until
                                   you take the line guess = true out
    crag check key <owner/name> [--label <name>]
                                   Make a key that reads a shared core and can do
                                   nothing else, for the repository's secret
                                   CRAG_CHECK_KEY (owner)
    crag check --github [--record <file>] [--show-words]
                                   What the GitHub Action runs. Here --record is a
                                   file on the default branch, for a team without a
                                   server. --show-words writes what the notes say in a
                                   public repository too. It exits with 0 once every
                                   pull request has its answer, whatever that is

Who is who on GitHub is in .crag/check.toml on the default branch:

    stand_in = []                          # who may answer for anybody

    [people.emilycarter]                   # her name on GitHub
    name = \"Emily Carter\"
    writers = [\"emily\", \"emily-desktop\"]   # as `crag core writers` lists them
    stand_in = [\"joshmiller\"]              # who may answer while she is away

    [files]
    ignore = [\"**/*.lock\"]                 # paths that bring no note up
";

/// What it exits with while it waits for somebody, and when it could not look.
const WAITS: i32 = 1;
const UNSEEN: i32 = 2;

/// Runs the command, and returns the exit code.
pub fn command(args: &[String]) -> i32 {
    let done = Asked::read(args).and_then(|asked| {
        if asked.on_github {
            let env = |name: &str| std::env::var(name).ok();
            let mut log = std::io::stdout();
            return Ok((String::new(), github::run(&asked, &env, &mut log)));
        }
        let here = std::env::current_dir().context("reading the current folder")?;
        if let Some(file) = &asked.page {
            let home = crate::home_dir();
            return Ok(asked.write_page(file.as_deref(), &here, &home, crate::default_db));
        }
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

/// What gets a repository on GitHub ready, for the ledger `db`: `crag check setup`
/// and `crag check key`. Returns the exit code.
pub fn prepare(args: &[String], db: &Path, install: &Install) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["setup"] => set_up(None, db, install),
        ["setup", "--core", core] if !core.is_empty() => set_up(Some(core), db, install),
        ["setup", ..] => {
            eprintln!("crag check setup [--core <owner/name>]\n\n{USAGE}");
            UNSEEN
        }
        ["key", ref rest @ ..] => make_key(rest, db, install),
        _ => unreachable!("main asks for these two only"),
    }
}

fn set_up(core: Option<&str>, db: &Path, install: &Install) -> i32 {
    let here = std::env::current_dir().context("reading the current folder");
    match here.and_then(|here| setup::run(core, &here, db, install)) {
        Ok(text) => {
            print!("{text}");
            0
        }
        Err(why) => {
            eprint!("{}", print::failed_text("Nothing was set up", &why));
            1
        }
    }
}

fn make_key(words: &[&str], db: &Path, install: &Install) -> i32 {
    let (core, label) = match *words {
        [core] => (core, "github"),
        [core, "--label", label] | ["--label", label, core] => (core, label),
        _ => ("", ""),
    };
    if core.is_empty() || core.starts_with('-') {
        eprintln!("crag check key <owner/name> [--label <name>]\n\n{USAGE}");
        return UNSEEN;
    }
    match crate::core_cmd::read_key(core, label, db, install) {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("crag: {why:#}");
            1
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
#[derive(Debug, Default, PartialEq)]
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
    form: Form,
    on_github: bool,
    show_words: bool,
    /// Everything that was decided is written as a page, to this file when one was
    /// named.
    page: Option<Option<PathBuf>>,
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
    /// The file of the repository it was read from.
    file: Option<String>,
    /// How many of its entries wait for some that are not there.
    waiting: usize,
    remarks: Vec<String>,
}

/// What the default branch says: who is who, and which core the repository saves
/// to.
struct Merged {
    settings: Settings,
    named: Option<Named>,
}

/// What a check in a folder looks into.
struct Basis {
    merged: Merged,
    record: Record,
    project: Option<String>,
}

/// One change, and what is known of it that git does not know.
struct Asks {
    /// The commit it goes into.
    base: String,
    /// `None` for the files as they are here.
    head: Option<String>,
    author: Option<String>,
    /// Who its commits are by.
    helped: Vec<String>,
    opened: Option<u64>,
    reviews: Vec<Reviewed>,
}

/// What somebody said about a change.
struct Reviewed {
    by: String,
    said: Said,
    /// The version they looked at, or `None` for the one that is checked.
    commit: Option<String>,
    at: Option<u64>,
    void: Option<Void>,
}

impl Asked {
    fn read(args: &[String]) -> Result<Asked> {
        let mut asked = Asked::default();
        let mut args = args.iter().peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--page" => {
                    let file = args.next_if(|next| !next.starts_with("--"));
                    asked.page = Some(file.map(PathBuf::from));
                    continue;
                }
                "--github" => {
                    asked.on_github = true;
                    continue;
                }
                "--show-words" => {
                    asked.show_words = true;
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
            "--db and --record both say where the notes are. Give one of them"
        );
        ensure!(
            asked.on_github || !asked.show_words,
            "--show-words goes with --github"
        );
        let with_github = Asked {
            record: asked.record.clone(),
            on_github: true,
            show_words: asked.show_words,
            ..Asked::default()
        };
        ensure!(
            !asked.on_github || asked == with_github,
            "--github reads from GitHub what else there is to know. It goes with --record and \
             --show-words"
        );
        let with_page = Asked {
            repo: asked.repo.clone(),
            db: asked.db.clone(),
            record: asked.record.clone(),
            core: asked.core,
            page: asked.page.clone(),
            ..Asked::default()
        };
        ensure!(
            asked.page.is_none() || asked == with_page,
            "--page is about no change, only about what was decided. It goes with --repo, --db, \
             --record and --core"
        );
        Ok(asked)
    }

    /// What to print, and the exit code.
    fn answer(&self, here: &Path, default_db: impl FnOnce() -> PathBuf) -> (String, i32) {
        match self.look(here, default_db) {
            Ok(shown) => {
                let code = if shown.report.is_waiting() { WAITS } else { 0 };
                let text = match self.form {
                    Form::Text => print::text(&shown),
                    Form::Json => print::json(&shown),
                    Form::Markdown => print::markdown(&shown, true).whole(),
                };
                (text, code)
            }
            Err(Failed { says, why }) => {
                let text = match self.form {
                    Form::Json => print::failed_json(says, &why),
                    Form::Text | Form::Markdown => print::failed_text(says, &why),
                };
                (text, UNSEEN)
            }
        }
    }

    fn look(
        &self,
        here: &Path,
        default_db: impl FnOnce() -> PathBuf,
    ) -> std::result::Result<Shown, Failed> {
        let repo = self.repo(here)?;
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

        // A change must not say who answers for it, not even by going into another
        // branch. Only where the files here are looked at, and nothing is merged
        // yet, is it shown what a new file would do.
        let trusted = default.map(|name| repo.commit(&name)).transpose()?;
        let trusted = trusted.as_ref().unwrap_or(&base);
        let basis = self.basis(here, &repo, Some(trusted), head.is_none(), default_db)?;
        let reviews = self.approved_by.iter().map(|(by, commit)| Reviewed {
            by: by.clone(),
            said: Said::Approved,
            commit: commit.clone(),
            at: None,
            void: None,
        });
        let asks = Asks {
            base,
            head,
            author: self.author.clone(),
            helped: Vec::new(),
            opened: self.opened,
            reviews: reviews.collect(),
        };
        let project = basis.project.as_deref();
        basis.record.must_be_whole().map_err(unreadable)?;
        asks.answer(&repo, &basis.merged, &basis.record, project)
    }

    fn repo(&self, here: &Path) -> Result<Repo> {
        match &self.repo {
            Some(repo) => Repo::open(&here.join(repo)),
            None => Repo::open(here),
        }
    }

    /// What is said in commit `trusted`, or where it is not said there and `with_new`
    /// in the files here, and the record that names.
    fn basis(
        &self,
        here: &Path,
        repo: &Repo,
        trusted: Option<&str>,
        with_new: bool,
        default_db: impl FnOnce() -> PathBuf,
    ) -> std::result::Result<Basis, Failed> {
        let merged = Merged::read(|path| {
            let merged = trusted.map(|commit| repo.text(commit, path)).transpose()?;
            let new = || std::fs::read_to_string(repo.folder.join(path)).ok();
            Ok(merged.flatten().or_else(|| with_new.then(new).flatten()))
        })?;
        let named = merged.named.as_ref();
        let record = match &self.record {
            Some(file) => self.read_file(&here.join(file), named),
            None => {
                let db = self.db.as_ref().map(|db| here.join(db));
                self.read_ledger(&db.unwrap_or_else(default_db), named)
            }
        };
        let record = record.map_err(unreadable)?;
        let project = merged.project().or_else(|| {
            crate::standing::project_at(&repo.folder, record.store.conn(), &DeviceRoots::load(None))
        });
        Ok(Basis {
            merged,
            record,
            project,
        })
    }

    /// Writes everything that was decided as a page, and says where it is.
    fn write_page(
        &self,
        file: Option<&Path>,
        here: &Path,
        home: &Path,
        default_db: impl FnOnce() -> PathBuf,
    ) -> (String, i32) {
        let file = file.map(|file| here.join(file));
        match self.page(file, here, home, default_db) {
            Ok(text) => (text, 0),
            Err(Failed { says, why }) => (print::failed_text(says, &why), UNSEEN),
        }
    }

    fn page(
        &self,
        file: Option<PathBuf>,
        here: &Path,
        home: &Path,
        default_db: impl FnOnce() -> PathBuf,
    ) -> std::result::Result<String, Failed> {
        let no_page = |why| Failed {
            says: "crag could not write the page",
            why,
        };
        let repo = self.repo(here).map_err(no_page)?;
        let base = repo.default_branch().and_then(|name| repo.find(&name));
        let basis = self.basis(here, &repo, base.as_deref(), true, default_db)?;
        let record = &basis.record;
        let (conn, project) = (record.store.conn(), basis.project.as_deref());
        let mut topics = record::topics(conn, record.core, project).map_err(unreadable)?;
        if let Some(base) = &base {
            let answers = topics.all.iter_mut().flat_map(|topic| &mut topic.answers);
            let answers: Vec<&mut Decision> = answers.collect();
            let names = answers.iter().flat_map(|decision| &decision.files);
            let names: Vec<NamedFile> = names.cloned().collect();
            // A copy without the older commits cannot say what became of a file. Then
            // it has the name the note gives it.
            if let Ok(history) = repo.history(base, &names) {
                name_now(&repo, &history.borrow(), answers.into_iter());
            }
        }
        let core = cores::name_of(conn, record.core).map_err(unreadable)?;
        let mut remarks = record.remarks.clone();
        remarks.extend(record.must_be_whole().err().map(|why| format!("{why}.")));
        let mut settings = basis.merged.settings.clone();
        settings.call(record::called(conn, record.core).map_err(unreadable)?);
        let page = page::Page {
            topics: &topics,
            settings: &settings,
            core: crate::core_cmd::plain(&core),
            project: project.unwrap_or("this repository"),
            is_numbered: record.is_ledger,
            remarks: &remarks,
            made: stamp::now_micros(),
        };
        page.write(file, home).map_err(no_page)
    }

    /// A core out of a file, in a ledger that is only in memory.
    fn read_file(&self, file: &Path, named: Option<&Named>) -> Result<Record> {
        let name = crag_core::paths::slash(file);
        ensure!(file.is_file(), "There is no file {name}");
        let input = std::fs::File::open(file).with_context(|| format!("opening {name}"))?;
        Record::from_export(std::io::BufReader::new(input), self.core, named)
    }

    fn read_ledger(&self, db: &Path, named: Option<&Named>) -> Result<Record> {
        let name = crag_core::paths::slash(db);
        ensure!(
            db.is_file(),
            "There is no ledger at {name}. Name one with --db, or a file with --record. For the \
             pull requests of a repository, run crag check setup"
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
        let core = match (meant(self.core, named)?, named) {
            (Some(id), _) => cores::with_id(conn, &id)?
                .with_context(|| format!("This machine does not have the core with the id {id}"))?,
            (None, Some(named)) if named.name != cores::PERSONAL => cores::resolve(conn, named)?
                .with_context(|| format!("This machine does not have the core {}", named.name))?,
            _ => 1,
        };
        let waiting = record::server::waiting(conn, core)?;
        Ok(Record {
            store,
            core,
            is_ledger: true,
            file: None,
            waiting,
            remarks: Vec::new(),
        })
    }
}

/// The id of the core that is meant, by who asks or else by the repository.
fn meant(asked: Option<Id>, named: Option<&Named>) -> Result<Option<Id>> {
    let id = asked.or(named.and_then(|named| named.id));
    ensure!(
        id != Some(Id::NONE),
        "The id in {CORE_FILE} is not one. It has 64 characters of 0-9 a-f"
    );
    Ok(id)
}

impl Record {
    /// An error when some of it is known to be missing. That somebody asked to be asked
    /// first can be among that, and without it the change would pass.
    fn must_be_whole(&self) -> Result<()> {
        let wait = if self.waiting == 1 { "waits" } else { "wait" };
        ensure!(
            self.waiting == 0,
            "The record is not complete. {} {wait} for others that are missing, and somebody can \
             have asked to be asked first in those. Have everybody who writes in the core run \
             crag core sync",
            many(self.waiting, "entry")
        );
        Ok(())
    }

    /// A core out of what `crag core export` wrote.
    fn from_export(
        input: impl BufRead + Seek,
        asked: Option<Id>,
        named: Option<&Named>,
    ) -> Result<Record> {
        let conn = Connection::open_in_memory()?;
        schema::ensure(&conn)?;
        let id = meant(asked, named)?;
        let taken = record::import(&conn, input, Meant { id, named })?;
        let mut remarks = Vec::new();
        if !taken.is_vouched {
            remarks.push(format!(
                "Nothing here says which core is meant, so crag took the one in the file. Its id \
                 is {}. Check that with whoever made the core, and put it in {CORE_FILE}.",
                taken.id
            ));
        }
        Ok(Record {
            store: Store::over(conn),
            core: taken.n,
            is_ledger: false,
            file: None,
            waiting: taken.waiting,
            remarks,
        })
    }
}

impl Merged {
    /// Reads what the default branch says, by the text of each of its files.
    fn read(text_of: impl Fn(&str) -> Result<Option<String>>) -> Result<Merged> {
        let settings = match text_of(SETTINGS)? {
            Some(text) => Settings::read(&text).map_err(anyhow::Error::msg)?,
            None => Settings::default(),
        };
        let named = match text_of(CORE_FILE)? {
            Some(text) => Some(cores::read_named(&text).with_context(|| {
                format!("{CORE_FILE} names no core. Its first line has to be the core's name")
            })?),
            None => None,
        };
        Ok(Merged { settings, named })
    }

    /// What the repository is called in its core, when it says so.
    fn project(&self) -> Option<String> {
        let project = self.named.as_ref()?.project.clone();
        project.filter(|name| !name.is_empty())
    }
}

impl Asks {
    /// Says who asked to be asked first about the change, and where it stands with them.
    fn answer(
        &self,
        repo: &Repo,
        merged: &Merged,
        record: &Record,
        project: Option<&str>,
    ) -> std::result::Result<Shown, Failed> {
        let base = &self.base;
        let conn = record.store.conn();
        let mut settings = merged.settings.clone();
        settings.call(record::called(conn, record.core).map_err(unreadable)?);
        let settings = &settings;
        let last = match &self.head {
            Some(head) => head.clone(),
            None => repo.commit("HEAD")?,
        };
        let forks = repo.forks(base, &last)?;
        let head = self.head.as_deref();
        let mut change = Change {
            files: repo.changed(&forks, base, head, &settings.ignore)?,
            author: self.author.clone(),
            helped: self.helped.clone(),
            opened: self.opened,
            reviews: Vec::new(),
        };
        let core = cores::name_of(conn, record.core).map_err(unreadable)?;
        let named = record::named_files(conn, record.core, project);
        let named = named.map_err(unreadable)?;
        let is_empty = named.is_empty();
        let mut sides = self.reviews(repo, settings)?;
        let names = Names::of(repo, base, named, &forks, &mut change, &mut sides)?;
        change.reviews = sides.into_iter().map(|(review, _)| review).collect();
        let look = |meets: &dyn Fn(&str) -> bool| {
            record::decisions(conn, record.core, project, meets).map_err(unreadable)
        };
        let mut found = look(&|path| names.meets(path))?;
        names.name_now(repo, &mut found);
        let mut report = judge(&found, &change, settings);
        report.remarks.extend(record.remarks.iter().cloned());
        let plain = crate::core_cmd::plain(&core);
        let mut asides = Vec::new();
        if is_empty {
            // A name that is written differently would pass everything for ever.
            let here = project.unwrap_or("this repository");
            asides.push(format!(
                "No note in {plain} is about a file of {here}. That is what this repository is \
                 called there."
            ));
        }
        if !names.lost.is_empty() {
            let of_these = look(&|path| names.lost.contains(path))?;
            let asks = of_these.asks.iter().flat_map(|asked| &asked.files);
            let notes = of_these.notes.iter().flat_map(|note| &note.files);
            asides.extend(lost(asks.chain(notes), &names.lost));
        }
        let read = [SETTINGS, CORE_FILE].into_iter();
        let is_edited = |path: &&str| {
            let mut names = change.files.iter().flat_map(Changed::names);
            names.any(|name| name == *path)
        };
        let edits = read.chain(record.file.as_deref()).filter(is_edited);
        let edits = edits.map(|path| {
            let what = match path {
                SETTINGS => " That file says who answers for whom.",
                _ => "",
            };
            format!(
                "This change also edits {path}. What it says there counts once it is merged.{what}"
            )
        });
        let edits = edits.collect();
        Ok(Shown {
            report,
            asides,
            edits,
            is_unnamed: is_empty,
            core_id: cores::id_of(conn, &core).map_err(unreadable)?,
            core: plain.into(),
            base: forks.first().cloned().unwrap_or_default(),
            head: self.head.clone(),
            settings: settings.clone(),
            is_numbered: record.is_ledger,
        })
    }

    /// What everybody said whose word can count here, each with where the version they
    /// looked at began. Nobody else's is looked at: anybody can review, and what is
    /// odd about theirs must not stop the check.
    fn reviews(&self, repo: &Repo, settings: &Settings) -> Result<Vec<(Review, Vec<String>)>> {
        let mut found = Vec::new();
        for review in &self.reviews {
            if !settings.can_answer(&review.by) {
                continue;
            }
            let (mut saw, mut began) = (Saw::This, Vec::new());
            if let Some(commit) = &review.commit {
                saw = Saw::Unknown;
                // One from before the history was written anew has nothing in common
                // with what is there now.
                let commit = repo.find(commit);
                let forks = commit.map(|commit| (repo.forks(&self.base, &commit), commit));
                if let Some((Ok(forks), commit)) = forks {
                    let ignore = &settings.ignore;
                    saw = Saw::Files(repo.changed(&forks, &self.base, Some(&commit), ignore)?);
                    began = forks;
                }
            }
            let review = Review {
                by: review.by.clone(),
                said: review.said,
                saw,
                at: review.at,
                void: review.void,
            };
            found.push((review, began));
        }
        Ok(found)
    }
}

/// What is said about files notes name that nobody can find.
fn lost<'f>(files: impl Iterator<Item = &'f NamedFile>, lost: &HashSet<String>) -> Option<String> {
    let mut files: Vec<&str> = files.map(|file| file.path.as_str()).collect();
    files.retain(|path| lost.contains(*path));
    files.sort_unstable();
    files.dedup();
    let first = printable(files.first()?);
    let (what, one) = match files.len() {
        1 => (format!("{first}, which a note names"), "it has"),
        n => (
            format!("{} that notes name, such as {first}", many(n, "file")),
            "one of them has",
        ),
    };
    Some(format!(
        "crag cannot tell what became of {what}. If {one} another name by now, save the note \
         again with that name."
    ))
}

/// What files are called: those a change touches, and those notes name.
struct Names {
    /// Every name of a file that changed.
    changed: HashSet<String>,
    history: std::rc::Rc<std::cell::RefCell<History>>,
    /// Those notes name and nobody can find.
    lost: HashSet<String>,
}

impl Names {
    /// Finds what every file is called by now in commit `base`, where the change goes,
    /// and tells the change that began at `forks`, and every version of it that
    /// somebody looked at.
    fn of(
        repo: &Repo,
        base: &str,
        named: Vec<NamedFile>,
        forks: &[String],
        change: &mut Change,
        seen: &mut [(Review, Vec<String>)],
    ) -> Result<Names> {
        let before = |file: &Changed| match (file.how, &file.was) {
            (How::Added, _) => None,
            (_, Some(was)) => Some(was.clone()),
            (_, None) => Some(file.path.clone()),
        };
        let mut names = named;
        let notes = names.len();
        names.extend(
            change
                .files
                .iter()
                .filter_map(before)
                .map(|path| NamedFile {
                    path,
                    commit: forks.first().cloned(),
                    ..NamedFile::default()
                }),
        );
        let history = repo.history(base, &names)?;
        let known = history.borrow();
        let name = |files: &mut [Changed], forks: &[String]| {
            for file in files {
                let old = before(file).zip(forks.first());
                file.now = old.and_then(|(name, fork)| known.now(repo, &name, When::At(fork)));
            }
        };
        name(&mut change.files, forks);
        for (review, forks) in seen {
            if let Saw::Files(files) = &mut review.saw {
                name(files, forks);
            }
        }
        let changed = change.files.iter().flat_map(Changed::names);
        let changed: HashSet<String> = changed.map(String::from).collect();
        let lost = names[..notes].iter().map(|file| &file.path);
        let lost = lost.filter(|name| known.is_lost(name) && !changed.contains(*name));
        let lost = lost.cloned().collect();
        drop(known);
        Ok(Names {
            changed,
            history,
            lost,
        })
    }

    /// Whether a file a note names can be one that changed.
    fn meets(&self, path: &str) -> bool {
        let is_changed = |name: &str| self.changed.contains(name);
        self.history.borrow().can_be(path, &is_changed)
    }

    /// Says what the files of each note are called now.
    fn name_now(&self, repo: &Repo, found: &mut record::Decisions) {
        let history = self.history.borrow();
        name_now(repo, &history, found.notes.iter_mut());
        for asked in &mut found.asks {
            let notes = [&mut asked.marked].into_iter().chain(&mut asked.current);
            name_now(repo, &history, notes);
            let notes = || [&asked.marked].into_iter().chain(&asked.current);
            for file in &mut asked.files {
                let is_it = |known: &&NamedFile| known.path == file.path;
                let known = notes().flat_map(|note| &note.files).find(is_it);
                // One of a note in between has the date of the first.
                let named = When::Named(file, asked.marked.saved_at);
                let now = match known {
                    Some(known) => known.now.clone(),
                    None => history.now(repo, &file.path, named),
                };
                let since = history.since(repo, &file.path, named);
                (file.now, file.since) = (now, since);
            }
        }
    }
}

fn name_now<'d>(repo: &Repo, history: &History, decisions: impl Iterator<Item = &'d mut Decision>) {
    for decision in decisions {
        let saved_at = decision.saved_at;
        for file in &mut decision.files {
            file.now = history.now(repo, &file.path, When::Named(file, saved_at));
        }
    }
}
