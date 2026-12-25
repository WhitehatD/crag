//! `crag core`: the memory cores on this machine, which one a repository uses,
//! who wrote what in them, and passing them on, as files or through a server.
//! See [`crag_core::cores`], [`crag_core::record`] and [`crate::sync`].
//!
//! Each command makes its text before it prints any of it, so the texts are
//! tested as they are read.

pub mod ask_first;

use crate::sync::public_log::proof::{self, Moment};
use crate::sync::{self, Grant, Joined, Synced};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::clock::local_minute;
use crag_core::cores::{self, Named};
use crag_core::private_file::{self, Guard};
use crag_core::record::{self, Install, Meant, Scope, Twice, Verified, Words, WriterSeen};
use crag_core::store::stamp::iso_of_micros;
use crag_core::store::{open as ledger, schema, DeviceRoots, Store};
use crag_core::words::{many, printable};
use rusqlite::{Connection, OpenFlags};
use std::fmt::Write as _;
use std::io::{BufRead, IsTerminal as _};
use std::path::{Path, PathBuf};

pub mod device;
mod show;

pub const USAGE: &str = "\
crag core: named memories, who may write to them, and who wrote what

USAGE:
    crag core list                 Every core on this machine and its notes
    crag core new <name>           Make a core: `name` or `owner/name`
    crag core use <name>           This repository saves to that core: writes
                                   .crag/core at its top, to commit
    crag core which                The core this folder saves to, and why
    crag core move <core> <#id>... [--anyway]
                                   Put notes in a core, and take them out of the
                                   one they are in. A note that holds what looks
                                   like a key or a password moves only with
                                   --anyway
    crag core show <name> [<subject>] [--at <date>]
                                   What stands on each subject of a core, or on one
                                   of them. With --at, what stood on that date
    crag core note <#id>           Who wrote a note, and what it was written over
    crag core delete-note <#id>    Erase a note's words here, and from every copy
                                   of its core when that gets the deletion
    crag core writers <name>       Who may write, their keys, and forks. One person's
                                   computers stand together
    crag core authors <name> [people|agents]
                                   What agents are told of who wrote a note: the
                                   person and the computer, as in every shared core,
                                   or the agent alone (an owner decides)
    crag core export <name> [<file>] [--at <date>]
                                   Every entry of a core as one file. With --at,
                                   what was on the public list by that date, and
                                   the proof of it in <file>.proof
    crag core import <file> [--core <id>]
                                   Merge an export into its core; a core this
                                   machine does not have is added
    crag core verify [<name>|<file>] [--core <id>]
                                   Check every signature, link and word. Exits 1
                                   when something does not verify, when an entry
                                   that another one points to is missing, and when
                                   the core is not the one with this id. It checks a
                                   page of `crag core prove` as well
    crag core prove <#id> [<file>] [--on <date>]
                                   A page to give to somebody else: the note, who
                                   signed it, and proof of when it was there. For a
                                   note that was shared or synced

Sharing a core between machines and people, through a `crag serve` server:
    crag core share <owner/name> [--server <url> [--admin-token <token>]]
                                   Put a core this machine made on crag.sh (needs
                                   `crag login`), or on your own server, and send
                                   what it holds, sealed with a key the server
                                   never sees
    crag core invite <owner/name> --label <who>
                                   One line that lets one machine or teammate in,
                                   once, within 7 days: pass it on privately
    crag core join <invite>        Add a shared core here and take in what it holds
    crag core sync [<owner/name>]  Take in and send now (every session also does)
    crag core take-list <owner/name>
                                   Take the public list of the core's server as it
                                   is now, and the key it says with whose a computer
                                   is. Only when a sync said that one of them is
                                   another, and whoever runs the server said why
    crag core compare-list <owner/name> [<line>]
                                   Whether you and somebody else in the core are
                                   shown one public list. Without a line it prints
                                   yours, to send to them
    crag core remove-member <owner/name> <label> [--last <entry>]...
                                   End a member's seat, or a key that `crag check
                                   key` made, and give the core a new key. With
                                   --last, nothing it signed after that entry
                                   counts (owner)
    crag core restore <owner/name> Send again the words of notes the server dropped
                                   although nobody deleted them (owner)
    crag core log <owner/name>     Who made the core, invited, joined, removed,
                                   changed its key and dropped words (owner)
    crag core delete <owner/name>  Delete the core on its server (owner); the notes
                                   stay on this machine. It asks first, and --yes
                                   answers beforehand

Without .crag/core a note goes to the core `personal`.
";

/// How many notes are signed before others get their turn to write.
pub(crate) const BATCH: usize = 500;

/// Runs one command, and returns the exit code.
pub fn command(args: &[String], db: &Path, install: &Install) -> Result<i32> {
    let done = run(args, db, install);
    put_in_place(db);
    done
}

/// An import or a join writes a lot, and nobody else is there to put it in its
/// place.
pub(crate) fn put_in_place(db: &Path) {
    let there = db.exists().then(|| ledger::open(db, ledger::Who::Hook));
    if let Some(Ok(o)) = there {
        ledger::empty_log(&o.conn, db, ledger::Who::Hook);
        if o.ready && o.keeps && crate::tidy::due(&o.conn).unwrap_or(false) {
            let _ = crate::tidy::start(db);
        }
    }
}

fn run(args: &[String], db: &Path, install: &Install) -> Result<i32> {
    let here = Here {
        folder: std::env::current_dir().context("reading the current folder")?,
        home: crate::home_dir(),
        db,
        install,
    };
    let rest = args.get(1..).unwrap_or_default();
    let done = match args.first().map(String::as_str) {
        Some("list") | None => here.list(rest),
        Some("new") => here.make(rest),
        Some("use") => here.name_it(rest),
        Some("show") => here.show(rest),
        Some("which") => here.which(rest),
        Some("move") => here.move_notes(rest),
        Some("note") => here.note(rest),
        Some("delete-note") => here.delete_note(rest),
        Some("writers") => here.writers(rest),
        Some("authors") => here.authors(rest),
        Some("export") => here.export(rest),
        Some("import") => here.import(rest),
        Some("verify") => return here.verify(rest).map(|(text, code)| shown(&text, code)),
        Some("prove") => here.prove(rest),
        Some("share") => here.share(rest),
        Some("invite") => here.invite(rest),
        Some("join") => here.join(rest),
        Some("sync") => return here.sync(rest).map(|(text, code)| shown(&text, code)),
        Some("take-list") => here.take_list(rest),
        Some("compare-list") => {
            return here
                .compare_list(rest)
                .map(|(text, code)| shown(&text, code))
        }
        Some("remove-member") => here.remove_member(rest),
        Some("restore") => here.restore(rest),
        Some("log") => here.log(rest),
        Some("delete") => {
            let (input, output) = (std::io::stdin(), std::io::stderr());
            let is_there = input.is_terminal() && output.is_terminal();
            let mut input = input.lock();
            here.delete(rest, is_there.then_some(&mut input as &mut dyn BufRead))
        }
        Some(other) => bail!("unknown core command {other:?}\n\n{USAGE}"),
    };
    done.map(|text| shown(&text, 0))
}

/// `crag core use`: the repository of `folder` saves to core `name`. Returns what
/// there is to say about it.
pub fn use_core(name: &str, folder: &Path, db: &Path, install: &Install) -> Result<String> {
    let here = Here {
        folder: folder.to_path_buf(),
        home: crate::home_dir(),
        db,
        install,
    };
    here.name_it(&[name.to_string()])
}

/// `crag check key`: a key called `label` that reads core `name`. The line alone
/// goes to stdout, so that it can be handed on without anybody seeing it.
pub fn read_key(name: &str, label: &str, db: &Path, install: &Install) -> Result<()> {
    let here = Here {
        folder: std::env::current_dir().context("reading the current folder")?,
        home: crate::home_dir(),
        db,
        install,
    };
    let (line, what_to_do) = here.read_key(name, label)?;
    eprint!("{what_to_do}");
    print!("{line}");
    Ok(())
}

fn shown(text: &str, code: i32) -> i32 {
    print!("{text}");
    code
}

/// Where a command is given, and what it works on.
struct Here<'a> {
    folder: PathBuf,
    /// Where the harnesses keep their transcripts.
    home: PathBuf,
    db: &'a Path,
    install: &'a Install,
}

/// The words of a command, and the flags it knows.
#[derive(Debug, Default)]
struct Given<'a> {
    words: Vec<&'a str>,
    core: Option<record::Id>,
    complete: bool,
    anyway: bool,
    server: Option<&'a str>,
    admin: Option<&'a str>,
    label: Option<&'a str>,
    last: Vec<&'a str>,
    /// The date after `--at` or `--on`.
    date: Option<Moment>,
}

impl<'a> Given<'a> {
    fn read(args: &'a [String], flags: &[&str], shape: &str) -> Result<Given<'a>> {
        let mut given = Given::default();
        let mut args = args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            if !arg.starts_with("--") {
                given.words.push(arg);
                continue;
            }
            ensure!(
                flags.contains(&arg),
                "unknown argument {arg:?}\n\ncrag core {shape}\n\n{USAGE}"
            );
            if arg == "--complete" {
                given.complete = true;
                continue;
            }
            if arg == "--anyway" {
                given.anyway = true;
                continue;
            }
            let value = args
                .next()
                .with_context(|| format!("{arg} needs a value"))?;
            match arg {
                "--core" => {
                    given.core = Some(value.parse().map_err(|_| {
                        anyhow!(
                            "{value:?} is not the id of a core: that is 64 characters of 0-9 a-f"
                        )
                    })?);
                }
                "--server" => given.server = Some(value),
                "--admin-token" => given.admin = Some(value),
                "--label" => given.label = Some(value),
                "--last" => given.last.push(value),
                "--at" | "--on" => given.date = Some(Moment::read(value)?),
                other => unreachable!("no command takes {other}"),
            }
        }
        Ok(given)
    }

    /// The one word of a command that takes no more.
    fn one(args: &'a [String], shape: &str) -> Result<&'a str> {
        match Given::read(args, &[], shape)?.words[..] {
            [word] => Ok(word),
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        }
    }
}

fn number(word: &str) -> Result<i64> {
    word.trim_start_matches('#')
        .parse()
        .with_context(|| format!("{word:?} is not a note number"))
}

impl Here<'_> {
    /// The ledger, writable, waiting for whoever else writes to it, and brought to
    /// the shape this binary reads.
    fn open(&self) -> Result<Connection> {
        let db = self.db;
        crag_core::private_file::new_database(db)
            .with_context(|| format!("creating the ledger at {}", db.display()))?;
        let conn = Connection::open(db)
            .with_context(|| format!("opening the ledger at {}", db.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        schema::ensure(&conn)?;
        Ok(conn)
    }

    /// [`Here::open`] for a command that signs what waits. The first of them after
    /// an update can come before `crag tidy` has read the transcripts.
    fn open_to_sign(&self) -> Result<Connection> {
        let conn = self.open()?;
        crate::harness::settle_sessions(|| &conn, &self.home)?;
        Ok(conn)
    }

    /// The ledger to look something up in, when there is one this binary can
    /// read. A file can be checked on a machine that has none, and that makes
    /// none.
    fn look(&self) -> Option<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(self.db, flags).ok()?;
        schema::is_current(&conn).ok()?.then_some(conn)
    }

    fn named(&self) -> Option<Named> {
        cores::for_folder(&self.folder)
    }

    /// The core this machine calls `name`.
    fn core(&self, conn: &Connection, name: &str) -> Result<i64> {
        cores::find(conn, name)?.with_context(|| {
            format!("no core on this machine is called {name:?}: `crag core list` shows them")
        })
    }

    /// Signs what waits in a scope. Returns why something still does, when it is
    /// not for a reason of its own.
    fn sign(&self, conn: &Connection, scope: Scope) -> Result<Option<String>> {
        let mut left = usize::MAX;
        loop {
            let entered = record::enter(conn, self.install, scope, BATCH)?;
            for line in started_again(conn) {
                eprintln!("{line}");
            }
            if entered.left == 0 {
                return Ok(entered.why);
            }
            ensure!(
                entered.left < left,
                "{} notes could not be signed",
                entered.left
            );
            if left == usize::MAX {
                eprintln!("Signing {} first.", many(entered.left, "more note"));
            }
            left = entered.left;
        }
    }

    // --- Cores and folders

    fn list(&self, args: &[String]) -> Result<String> {
        Given::read(args, &[], "list")?;
        let conn = self.open()?;
        let named = self.named();
        let open = named.as_ref().map(|named| cores::open_to(&conn, named));
        // Where the core a folder names is not open, its notes are in the first.
        let here = match open.transpose()? {
            Some(Ok(core)) => core,
            Some(Err(_)) | None => 1,
        };
        let mut out = String::new();
        for core in cores::list(&conn)? {
            let mark = if cores::find(&conn, &core.name)? == Some(here) {
                "*"
            } else {
                " "
            };
            let newest = match core.newest.as_deref() {
                Some(at) => format!(", newest {}", local_minute(at)),
                None => String::new(),
            };
            writeln!(out, "{mark} {:<32} {} notes{newest}", core.name, core.notes)?;
        }
        out.push_str("\n* the core this folder saves to\n");
        out.push_str(&self.not_open(&conn, named.as_ref())?);
        Ok(out)
    }

    /// A line about why what is saved in a folder does not go to the core it
    /// names. Empty when it does.
    fn not_open(&self, conn: &Connection, named: Option<&Named>) -> Result<String> {
        let Some(named) = named.filter(|named| named.name != cores::PERSONAL) else {
            return Ok(String::new());
        };
        let name = &named.name;
        Ok(match cores::open_to(conn, named)? {
            Ok(_) => String::new(),
            Err(shut) => format!(
                "This folder names {name}, which {}. What is saved here goes to {}.\n",
                shut.why(name),
                cores::PERSONAL
            ),
        })
    }

    fn make(&self, args: &[String]) -> Result<String> {
        let name = Given::one(args, "new <name>")?;
        let conn = self.open()?;
        if let Some(n) = cores::find(&conn, name)? {
            ensure!(
                cores::is_confirmed(&conn, n)?,
                "a core called {name} came in a file. If that is the one you mean, \
                 `crag core use {name}` in a repository says so. To make your own, choose \
                 another name"
            );
        }
        let (_, id) = cores::make(&conn, self.install, name)?;
        Ok(format!(
            "Core {name} is on this machine, with the id {id}.\n\
             `crag core use {name}` makes a repository save to it.\n"
        ))
    }

    fn name_it(&self, args: &[String]) -> Result<String> {
        let name = Given::one(args, "use <name>")?.trim().to_ascii_lowercase();
        ensure!(
            name != cores::PERSONAL,
            "notes go to {name} where no .crag/core names another core. It is yours alone, \
             and a repository is for everybody who has it"
        );
        let conn = self.open()?;
        // A repository that says which core of this name it means is not turned
        // to another one because this machine does not have that.
        let named = self.named().filter(|named| named.name == name);
        let n = match named.as_ref().and_then(|named| Some((named, named.id?))) {
            Some((named, id)) => Some(cores::with_id(&conn, &id)?.with_context(|| {
                format!(
                    "{} names {name} with the id {id}, and this machine does not have that \
                     core. Ask its owner for an invite. To make another core and use that \
                     here, delete the file first",
                    crag_core::paths::slash(&named.file)
                )
            })?),
            None => cores::find(&conn, &name)?,
        };
        let (came, known) = match n {
            Some(n) => (!cores::is_confirmed(&conn, n)?, cores::name_of(&conn, n)?),
            None => (false, name.clone()),
        };
        let (n, id) = cores::make(&conn, self.install, &known)?;
        cores::confirm(&conn, n)?;
        let file = cores::use_in(&self.folder, plain(&name), &id, self.project().as_deref())?;
        let mut out = format!(
            "{} names {name}, whose id is {id}. Commit it: every agent in this repository, on \
             every machine, saves to {name}.\n",
            crag_core::paths::slash(&file)
        );
        if came {
            out.push_str(
                "This core came in a file. Compare its id with the one from someone you trust: \
                 the name proves nothing.\n",
            );
        }
        out.push_str(&self.not_open(&conn, self.named().as_ref())?);
        Ok(out)
    }

    /// What this machine calls the repository of this folder.
    fn project(&self) -> Option<String> {
        let store = Store::open_readonly(self.db).ok()?;
        crate::standing::project_at(&self.folder, store.conn(), &DeviceRoots::load(None))
    }

    fn which(&self, args: &[String]) -> Result<String> {
        Given::read(args, &[], "which")?;
        let Some(named) = self.named() else {
            return Ok(format!(
                "{}, since no .crag/core names another\n",
                cores::PERSONAL
            ));
        };
        let file = crag_core::paths::slash(&named.file);
        let mut out = format!("{}, named by {file}\n", named.name);
        let conn = self.open()?;
        out.push_str(&self.not_open(&conn, Some(&named))?);
        Ok(out)
    }

    // --- Notes

    fn move_notes(&self, args: &[String]) -> Result<String> {
        let shape = "move <core> <#id>... [--anyway]";
        let given = Given::read(args, &["--anyway"], shape)?;
        let [name, ids @ ..] = &given.words[..] else {
            bail!("crag core {shape}\n\n{USAGE}");
        };
        ensure!(
            !ids.is_empty(),
            "name the notes to move: crag core move {name} #12 #34"
        );
        let ids = ids
            .iter()
            .map(|id| number(id))
            .collect::<Result<Vec<_>>>()?;
        let conn = self.open_to_sign()?;
        let to = self.core(&conn, name)?;
        let to_others = cores::name_of(&conn, to)? != cores::PERSONAL;
        if to_others && !given.anyway {
            no_secret_goes(&conn, name, &ids)?;
        }
        self.sign(&conn, Scope::Core(to))?;
        for id in &ids {
            if let Some(from) = cores::of(&conn, *id)? {
                self.sign(&conn, Scope::Core(self.core(&conn, &from)?))?;
            }
        }
        let sorted = record::saved_order(&conn, &ids)?;
        if let Some(missing) = ids.iter().find(|id| !sorted.contains(id)) {
            bail!("there is no note #{missing}");
        }
        let change = record::begin(&conn)?;
        let mut moved = Vec::new();
        for id in sorted {
            moved.push((id, record::put(&change, self.install, id, to)?));
        }
        change.commit()?;
        for line in started_again(&conn) {
            eprintln!("{line}");
        }
        Ok(moved_text(&moved))
    }

    fn note(&self, args: &[String]) -> Result<String> {
        let id = number(Given::one(args, "note <#id>")?)?;
        let conn = self.open()?;
        note_text(&conn, self.install, id)
    }

    fn delete_note(&self, args: &[String]) -> Result<String> {
        let id = number(Given::one(args, "delete-note <#id>")?)?;
        let conn = self.open()?;
        let deleted = record::delete(&conn, self.install, id)?;
        for line in started_again(&conn) {
            eprintln!("{line}");
        }
        let mut out = deleted_text(id, &deleted);
        let askers = record::asked_first(&conn, &[id])?.remove(&id);
        out.push_str(&still_asked(&askers.unwrap_or_default()));
        if record::has_erased_in_log(&conn)? {
            out.push_str(
                "Another process was reading, so the files of this ledger can still hold the \
                 words. The next change to the ledger overwrites them.\n",
            );
        }
        Ok(out)
    }

    // --- Whole cores

    fn writers(&self, args: &[String]) -> Result<String> {
        let name = Given::one(args, "writers <name>")?;
        let conn = self.open()?;
        let core = self.core(&conn, name)?;
        writers_text(&conn, core)
    }

    /// Says whether agents are told of the people behind notes, or changes it.
    fn authors(&self, args: &[String]) -> Result<String> {
        let shape = "authors <name> [people|agents]";
        let words = Given::read(args, &[], shape)?.words;
        let (name, change) = match words[..] {
            [name] => (name, None),
            [name, "people"] => (name, Some(true)),
            [name, "agents"] => (name, Some(false)),
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        };
        let conn = self.open_to_sign()?;
        let core = self.core(&conn, name)?;
        let name = cores::name_of(&conn, core)?;
        if let Some(people) = change {
            let id = record::is_owner(&conn, self.install, core)?;
            let id = id.with_context(|| format!("only an owner of {name} decides that"))?;
            record::identity::show_people(&conn, &id, people)?;
            // The next entry says it. It is written now.
            let change = record::begin(&conn)?;
            record::writer(&change, self.install, core)?;
            change.commit()?;
        }
        let shows = record::identity::shows_people(&conn, core)?;
        let mut out = match shows {
            true => format!(
                "Agents are told which agent wrote a note in {name}, for whom, and on which \
                 computer.\n"
            ),
            false => {
                format!("Agents are told which agent wrote a note in {name}, and not for whom.\n")
            }
        };
        if change == Some(true) && !shows {
            out.push_str("Another owner of it said no, and one no is enough.\n");
        }
        let is_shared = sync::remotes(&conn)?.iter().any(|r| r.core == core);
        if change.is_some() && is_shared {
            out.push_str("The others have that when both have synced.\n");
        }
        Ok(out)
    }

    fn export(&self, args: &[String]) -> Result<String> {
        let shape = "export <name> [<file>] [--at <date>]";
        let given = Given::read(args, &["--at"], shape)?;
        let (name, file) = match given.words[..] {
            [name] => (name, None),
            [name, file] => (name, Some(Path::new(file))),
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        };
        if let Some(at) = &given.date {
            let file = file.context("with --at name a file: the proof goes beside it")?;
            return self.export_at(name, file, at);
        }
        let conn = self.open_to_sign()?;
        let core = self.core(&conn, name)?;
        self.sign(&conn, Scope::Core(core))?;
        // What is not in the file is said beside it.
        eprint!("{}", left_out(&conn, self.install, core)?);
        let Some(file) = file else {
            let mut out = std::io::BufWriter::new(std::io::stdout().lock());
            record::export(&conn, core, &mut out)?;
            std::io::Write::flush(&mut out)?;
            return Ok(String::new());
        };
        let written = write_whole(file, |out| record::export(&conn, core, out))?;
        let id = cores::id_of(&conn, &cores::name_of(&conn, core)?)?;
        let id = id.map(|id| id.to_string()).unwrap_or_default();
        Ok(format!(
            "{} of {name} written to {}.\nWhoever reads it has to know from you that the id of \
             this core is {id}: the name in the file proves nothing.\n",
            many(written, "entry"),
            file.display()
        ))
    }

    /// A core as far as it was on a public list by a moment, and the proof of that.
    fn export_at(&self, name: &str, file: &Path, at: &Moment) -> Result<String> {
        let conn = self.open()?;
        let core = self.core(&conn, name)?;
        let proofs = proof::beside(file);
        let done = write_whole(&proofs, |proofs| {
            write_whole(file, |out| proof::export_at(&conn, core, at, out, proofs))
        })?;
        let mut out = format!(
            "{} of {name} written to {}, and the proof that they were there by then to {}. Keep \
             the two together. `crag core verify {1}` checks both.\n",
            many(done.entries, "entry"),
            file.display(),
            proofs.display(),
        );
        if done.later > 0 {
            let line = format!(
                "{} left out: nothing shows that {} there by then.",
                many(done.later, "entry"),
                if done.later == 1 {
                    "it was"
                } else {
                    "they were"
                }
            );
            out.push_str(&wrapped(0, &line));
        }
        Ok(out)
    }

    fn import(&self, args: &[String]) -> Result<String> {
        let shape = "import <file> [--core <id>]";
        let given = Given::read(args, &["--core"], shape)?;
        let [file] = given.words[..] else {
            bail!("crag core {shape}\n\n{USAGE}");
        };
        let conn = self.open()?;
        let input = std::fs::File::open(file).with_context(|| format!("opening {file}"))?;
        let named = self.named();
        let meant = Meant {
            id: given.core,
            named: named.as_ref(),
        };
        let done = record::import(&conn, std::io::BufReader::new(input), meant)
            .map_err(|why| anyhow!("{why:#}. Nothing was imported."))?;
        Ok(imported_text(&done))
    }

    /// The text, and 1 as the exit code when something does not verify.
    fn verify(&self, args: &[String]) -> Result<(String, i32)> {
        // --complete is what every check does now. Scripts still say it.
        let shape = "verify [<name>|<file>] [--core <id>]";
        let given = Given::read(args, &["--core", "--complete"], shape)?;
        let named = self.named();
        let meant = Meant {
            id: given.core,
            named: named.as_ref(),
        };
        let ours = self.look();
        let mut found: Vec<(Verified, String)> = Vec::new();
        let mut out = String::new();
        match given.words[..] {
            [] => {
                let conn = self.open_to_sign()?;
                let cores = match given.core {
                    Some(id) => vec![cores::with_id(&conn, &id)?
                        .with_context(|| format!("this machine does not have core {id}"))?],
                    None => cores::list(&conn)?
                        .iter()
                        .map(|core| self.core(&conn, &core.name))
                        .collect::<Result<_>>()?,
                };
                for core in cores {
                    found.push(self.check(&conn, core)?);
                }
            }
            [word] => {
                let known = match &ours {
                    Some(conn) => cores::find(conn, word)?,
                    // The first command after an update can be this one, on a
                    // ledger that has no cores yet.
                    None if self.db.is_file() && !Path::new(word).is_file() => {
                        cores::find(&self.open()?, word)?
                    }
                    None => None,
                };
                if let Some(core) = known {
                    let conn = self.open_to_sign()?;
                    let checked = self.check(&conn, core)?;
                    if let Some(meant) = given.core {
                        let id = checked.0.id;
                        let is =
                            id.map_or("no core with an id yet".into(), |id| format!("core {id}"));
                        ensure!(id == Some(meant), "{word} is {is}, not {meant}");
                    }
                    found.push(checked);
                } else {
                    ensure!(
                        Path::new(word).is_file(),
                        "{word:?} is no core on this machine and no file"
                    );
                    if let Some(page) = page_in(Path::new(word))? {
                        return proof::check_page(&page, ours.as_ref())
                            .map_err(|why| anyhow!("{word}: {why:#}"));
                    }
                    let (imported, mut checked) =
                        record::verify_file(Path::new(word), ours.as_ref(), meant)
                            .map_err(|why| anyhow!("{why:#}. The file does not verify."))?;
                    let (list, broken) = dated(Path::new(word), ours.as_ref())?;
                    checked.damaged += broken.len();
                    checked.damage.extend(broken);
                    found.push((checked, list));
                    out = wrapped(
                        0,
                        "A file cannot show that it is all there was: when its newest entries were \
                         left out, nothing in it points to them. Compare how many there are with \
                         somebody else who has the core.",
                    );
                    if !imported.is_vouched {
                        out.push_str(&which_core_text(&imported.id));
                    }
                }
            }
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        }
        let mut code = 0;
        let mut text = String::new();
        for (verified, more) in &found {
            text.push_str(&verified_text(verified));
            text.push_str(more);
            if verified.damaged > 0 || verified.waiting > 0 {
                code = 1;
            }
        }
        Ok((text + &out, code))
    }

    /// One note as a page for somebody else, on the screen or in a file.
    fn prove(&self, args: &[String]) -> Result<String> {
        let shape = "prove <#id> [<file>] [--on <date>]";
        let given = Given::read(args, &["--on"], shape)?;
        let (id, file) = match given.words[..] {
            [id] => (number(id)?, None),
            [id, file] => (number(id)?, Some(Path::new(file))),
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        };
        let conn = self.open_to_sign()?;
        let (page, also) = proof::of_note(&conn, self.install, id, given.date)?;
        // Not on the page: it is for whoever is about to give that away.
        eprint!("{also}");
        let Some(file) = file else {
            return Ok(page);
        };
        write_whole(file, |out| {
            std::io::Write::write_all(out, page.as_bytes()).map_err(Into::into)
        })?;
        Ok(format!(
            "#{id} is in {}, with the proof. Anybody can read it as it is, and `crag core verify \
             {0}` checks it.\n",
            file.display()
        ))
    }

    // --- Shared cores

    fn take_list(&self, args: &[String]) -> Result<String> {
        let name = Given::one(args, "take-list <owner/name>")?;
        let conn = self.open_to_sign()?;
        let core = self.core(&conn, name)?;
        let name = cores::name_of(&conn, core)?;
        let (before, now) = sync::public_log::take(&conn, core)?;
        // The server vouches for people with another key, which goes with the list when a
        // backup is put back without them.
        let url = sync::remotes(&conn)?.into_iter().find(|r| r.core == core);
        if let Some(r) = url {
            record::identity::take_server_key(&conn, core, &r.url)?;
        }
        let mut out = match before {
            Some(before) if before != now.key => {
                format!("The public list of {name}'s server was\n  {before}\nand is now\n")
            }
            _ => format!("The public list of {name}'s server is\n"),
        };
        writeln!(out, "  {}", printable(&now.key))?;
        match now.witnesses.len() {
            0 => out.push_str("No witness countersigns it.\n"),
            all => {
                writeln!(
                    out,
                    "and {} of these {all} witnesses countersign it:",
                    now.quorum
                )?;
                for witness in &now.witnesses {
                    writeln!(out, "  {}", printable(witness))?;
                }
            }
        }
        out.push_str(
            "What the one before proves stays proven. The key the server says with whose a \
             computer is was taken anew too.\n",
        );
        let done = sync::sync(&conn, self.install, core)?;
        Ok(out + &synced_text(&name, &done))
    }

    /// The text, and 1 as the exit code when there are two lists.
    fn compare_list(&self, args: &[String]) -> Result<(String, i32)> {
        let shape = "compare-list <owner/name> [<line>]";
        let words = Given::read(args, &[], shape)?.words;
        let conn = self.open()?;
        match words[..] {
            [name] => {
                let line = sync::public_log::shown(&conn, self.core(&conn, name)?)?;
                eprintln!(
                    "What this computer was shown of the public list. Send it to somebody else in \
                     {name}. There: crag core compare-list {name} <this line>\n"
                );
                Ok((line + "\n", 0))
            }
            [name, line] => {
                let core = self.core(&conn, name)?;
                let (text, is_one) = sync::public_log::compare(&conn, core, line)?;
                Ok((text, i32::from(!is_one)))
            }
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        }
    }

    fn share(&self, args: &[String]) -> Result<String> {
        let shape = "share <owner/name> [--server <url> [--admin-token <token>]]";
        let given = Given::read(args, &["--server", "--admin-token"], shape)?;
        let [name] = given.words[..] else {
            bail!("crag core {shape}\n\n{USAGE}");
        };
        sync::has_owner(name)?;
        let conn = self.open_to_sign()?;
        let name = cores::normalise(name)?;
        let admin = given.admin.map(String::from);
        let admin = admin.or_else(|| std::env::var("CRAG_SERVE_ADMIN_TOKEN").ok());
        let server = given.server.map(String::from);
        let (server, grant) = match (server, admin) {
            (Some(server), Some(token)) => (server, Grant::Admin(token)),
            // A server on this machine, started with --open, asks for nothing.
            (Some(server), None) if crate::account::load().is_none() => (server, Grant::Nothing),
            (server, _) => {
                let (grant, theirs) = sync::grant_from_account(&name)?;
                (server.unwrap_or(theirs), grant)
            }
        };
        // Whoever may not share it is told so before anything is made.
        let known = cores::find(&conn, &name)?;
        let core = match known {
            Some(core) => core,
            None => cores::make(&conn, self.install, &name)?.0,
        };
        let name = cores::name_of(&conn, core)?;
        let share = || {
            self.sign(&conn, Scope::Core(core))?;
            self.keep_private(&name)?;
            sync::share(&conn, self.install, core, &server, &grant)
        };
        match share() {
            Ok(done) => Ok(shared_text(&name, &server, &done)),
            Err(why) => {
                if known.is_none() {
                    cores::take_back(&conn, core)?;
                }
                Err(why)
            }
        }
    }

    fn invite(&self, args: &[String]) -> Result<String> {
        let shape = "invite <owner/name> --label <who>";
        let given = Given::read(args, &["--label"], shape)?;
        let ([name], Some(label)) = (&given.words[..], given.label) else {
            bail!("crag core {shape}\n\n{USAGE}");
        };
        let conn = self.open_to_sign()?;
        let core = self.core(&conn, name)?;
        sync::devices::not_begun(&conn, core, label)?;
        let invited = sync::invite(&conn, self.install, core, label)?;
        eprintln!(
            "This lets one machine into {name} as {label}, until {}. Whoever uses it first is the \
             one, so pass it on privately. There: crag core join <this line>\n",
            local_minute(&invited.expires_at)
        );
        Ok(invited.line + "\n")
    }

    fn join(&self, args: &[String]) -> Result<String> {
        let line = Given::one(args, "join <invite>")?;
        let conn = self.open_to_sign()?;
        self.keep_private("the core")?;
        Ok(joined_text(&sync::join(&conn, self.install, line)?))
    }

    /// The text, and 1 as the exit code when a core could not be synced.
    fn sync(&self, args: &[String]) -> Result<(String, i32)> {
        let shape = "sync [<owner/name>]";
        let given = Given::read(args, &[], shape)?;
        let conn = self.open_to_sign()?;
        let done = match given.words[..] {
            [] => sync::sync_all(&conn, self.install)?,
            [name] => {
                let core = self.core(&conn, name)?;
                let name = cores::name_of(&conn, core)?;
                vec![(name, sync::sync(&conn, self.install, core))]
            }
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        };
        if done.is_empty() {
            return Ok(("No core on this machine is shared.\n".into(), 0));
        }
        let mut out = String::new();
        let mut code = 0;
        for (name, done) in done {
            match done {
                Ok(done) => {
                    code = code.max(i32::from(done.list.wrong.is_some()));
                    out.push_str(&synced_text(&name, &done));
                    let core = self.core(&conn, &name)?;
                    let unsigned = record::unsigned(&conn, self.install, Some(core))?;
                    out.push_str(&not_sent_yet(&unsigned));
                }
                Err(why) => {
                    code = 1;
                    writeln!(out, "{name}: {why:#}")?;
                }
            }
        }
        Ok((out, code))
    }

    fn remove_member(&self, args: &[String]) -> Result<String> {
        let shape = "remove-member <owner/name> <label> [--last <entry>]...";
        let given = Given::read(args, &["--last"], shape)?;
        let [name, label] = given.words[..] else {
            bail!("crag core {shape}\n\n{USAGE}");
        };
        let conn = self.open_to_sign()?;
        let core = self.core(&conn, name)?;
        let last = given.last.iter();
        let last = last.map(|word| record::entry_named(&conn, core, word));
        let last = last.collect::<Result<Vec<_>>>()?;
        let asks = record::asks_of(&conn, core, label)?;
        let removed = sync::remove_member(&conn, self.install, core, label, &last)?;
        let mut out = if removed.could_write {
            format!(
                "{label} is out of {name}. What {label} signs from now on does not count, and \
                 the core has a new key that only the members who stay receive. What {label} has \
                 already stays there.\n"
            )
        } else {
            format!(
                "{label} is out of {name}. It could only read, and now it reads nothing more: \
                 the core has a new key that only the members who stay receive.\n"
            )
        };
        if asks > 0 {
            writeln!(
                out,
                "{label} asked to be asked first about {}. No pull request waits for {label} any \
                 more. If the same person writes from another computer now, put its name beside \
                 {label} under writers in {}, and it does again. Otherwise somebody under stand_in \
                 there can answer.",
                many(asks, "note"),
                crag_core::check::SETTINGS
            )?;
        }
        if !removed.others.is_empty() {
            writeln!(
                out,
                "This ledger cannot pass the new key on to {}: remove them and invite them again.",
                removed.others.join(", ")
            )?;
        }
        Ok(out)
    }

    /// The line of a key that reads a core, and what to do with it.
    fn read_key(&self, name: &str, label: &str) -> Result<(String, String)> {
        let conn = self.open()?;
        let core = self.core(&conn, name)?;
        let line = sync::read_key(&conn, core, label).map_err(|why| {
            if !sync::is_taken(&why) {
                return why;
            }
            anyhow!(
                "{name} has a key or a member called {label} already, and a key is shown only \
                 once. Give this one another name with --label, or take that one back first with \
                 crag core remove-member {name} {label}"
            )
        })?;
        let what_to_do = format!(
            "This key reads {name} and can do nothing else. Save the line below as the secret \
             CRAG_CHECK_KEY of your repository on GitHub, and nowhere else. Whoever has it can \
             read every note in {name}.\n\
             To take it back: crag core remove-member {name} {label}\n\n"
        );
        Ok((line + "\n", what_to_do))
    }

    fn restore(&self, args: &[String]) -> Result<String> {
        let name = Given::one(args, "restore <owner/name>")?;
        let conn = self.open_to_sign()?;
        let core = self.core(&conn, name)?;
        let restored = sync::restore(&conn, self.install, core)?;
        Ok(match restored {
            0 => format!(
                "The server of {name} has dropped no words that this machine has and nobody \
                 deleted.\n"
            ),
            n => format!(
                "The words of {} are back on the server of {name}.\n",
                many(n, "note")
            ),
        })
    }

    fn log(&self, args: &[String]) -> Result<String> {
        let name = Given::one(args, "log <owner/name>")?;
        let conn = self.open()?;
        let core = self.core(&conn, name)?;
        let mut out = String::new();
        for event in sync::log(&conn, core)? {
            let detail = event.detail.map(|detail| format!(" {detail}"));
            writeln!(
                out,
                "{}  {:<20} {}{}",
                local_minute(&event.at),
                event.actor,
                event.action,
                detail.unwrap_or_default()
            )?;
        }
        Ok(out)
    }

    /// Takes a core off its server, for everybody in it. That cannot be undone, so a person
    /// says it twice.
    fn delete(&self, args: &[String], person: Option<&mut dyn BufRead>) -> Result<String> {
        let (yes, args): (Vec<String>, Vec<String>) =
            args.iter().cloned().partition(|arg| arg == "--yes");
        let name = Given::one(&args, "delete <owner/name> [--yes]")?;
        let conn = self.open()?;
        let core = self.core(&conn, name)?;
        if yes.is_empty() {
            let Some(person) = person else {
                bail!(
                    "nothing was deleted, because nobody is here to ask. An agent asks the person                      first. The same command with --yes deletes {name}"
                );
            };
            eprint!(
                "{name} goes off its server for everybody in it, and that cannot be undone. Type                  its name to delete it: "
            );
            let mut line = String::new();
            person.read_line(&mut line)?;
            ensure!(line.trim() == name, "nothing was deleted");
        }
        sync::delete_remote(&conn, core)?;
        Ok(format!(
            "{name} is deleted on its server, and no copy of it syncs any more. Its notes stay on \
             this machine, and on every other one that had them.\n"
        ))
    }

    /// Closes the ledger to other accounts before the keys of a shared core go
    /// into it, and says so when only its folder does that.
    fn keep_private(&self, core: &str) -> Result<()> {
        let guard = private_file::close_database(self.db)
            .with_context(|| format!("closing {} to others", self.db.display()))?;
        if guard == Guard::Folder && !is_under(self.db, &self.home) {
            eprintln!(
                "The ledger {} will hold the keys of {core}. It is as private as the folder it is \
                 in.",
                crag_core::paths::slash(self.db)
            );
        }
        Ok(())
    }

    /// Signs what waits in a core, also what could not be signed before, and
    /// checks all of it. Returns what is still not signed as well.
    fn check(&self, conn: &Connection, core: i64) -> Result<(Verified, String)> {
        record::try_again(conn, Some(core))?;
        self.sign(conn, Scope::Core(core))?;
        let mut verified = record::verify(conn, core)?;
        let unsigned = record::unsigned(conn, self.install, Some(core))?;
        let lines = unsigned_lines(&unsigned);
        let lines: String = lines.iter().map(|line| wrapped(2, line)).collect();
        let (list, broken) = sync::public_log::verified(conn, self.install, core)?;
        verified.damaged += broken.len();
        verified.damage.extend(broken);
        Ok((verified, lines + &list))
    }
}

/// The name of a core without what this machine added to tell two of one name
/// apart: what everybody else calls it.
pub(crate) fn plain(name: &str) -> &str {
    name.split('~').next().unwrap_or(name)
}

/// The text of a file when it is a page of `crag core prove`. An export can be any
/// length, and no page is long.
fn page_in(file: &Path) -> Result<Option<String>> {
    use std::io::Read;
    let opened =
        std::fs::File::open(file).with_context(|| format!("opening {}", file.display()))?;
    let mut text = Vec::new();
    opened.take(PAGE_MAX).read_to_end(&mut text)?;
    let text = String::from_utf8_lossy(&text);
    // The first line of an export names its core, and a page starts with words.
    let is_page = !text.starts_with('{') && proof::is_page(&text);
    Ok(is_page.then(|| text.into_owned()))
}

/// The most bytes that are read of a page: the longest note, twice, and room.
const PAGE_MAX: u64 = 4 << 20;

/// What the file beside an export proves of when it was so, when there is one.
fn dated(file: &Path, ours: Option<&Connection>) -> Result<(String, Vec<String>)> {
    let read = |file: &Path| std::fs::File::open(file).map(std::io::BufReader::new);
    let proofs = match read(&proof::beside(file)) {
        Ok(proofs) => proofs,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e).with_context(|| format!("opening {}.proof", file.display())),
    };
    proof::check_export(read(file)?, proofs, ours)
}

/// Whether a file is somewhere under a folder, however either is written.
fn is_under(file: &Path, folder: &Path) -> bool {
    match (file.canonicalize(), folder.canonicalize()) {
        (Ok(file), Ok(folder)) => file.starts_with(folder),
        _ => false,
    }
}

/// Writes a file under another name beside it, and gives it its own once it is
/// whole.
fn write_whole<T>(
    file: &Path,
    write: impl FnOnce(&mut std::io::BufWriter<std::fs::File>) -> Result<T>,
) -> Result<T> {
    let mut part = file.as_os_str().to_os_string();
    part.push(format!(".{}.part", std::process::id()));
    let part = PathBuf::from(part);
    let made = || -> Result<T> {
        let file =
            std::fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
        let mut out = std::io::BufWriter::new(file);
        let done = write(&mut out)?;
        std::io::Write::flush(&mut out)?;
        out.get_ref().sync_all()?;
        Ok(done)
    };
    let done = made().and_then(|done| {
        std::fs::rename(&part, file).with_context(|| format!("writing {}", file.display()))?;
        Ok(done)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

// --- What the commands say

/// A line about each core that was started again since somebody was last told,
/// because the key it was made with is lost. A session's bridge and `crag tidy` say
/// the same in their log ([`say_started_again`]).
pub(crate) fn started_again(conn: &Connection) -> Vec<String> {
    let names = record::started_again(conn).unwrap_or_default();
    let line = |name: String| {
        let id = cores::id_of(conn, &name).ok().flatten();
        let id = id.map(|id| id.short()).unwrap_or_default();
        format!(
            "The key this ledger made {name} with is lost. Nobody else has that core, so it was \
             started again with a new key, and its id now begins with {id}. No note changed its \
             number, its words or its place."
        )
    };
    names.into_iter().map(line).collect()
}

/// [`started_again`], in the log.
pub(crate) fn say_started_again(conn: &Connection) {
    for line in started_again(conn) {
        eprintln!("crag: {line}");
    }
}

/// `text` in lines of at most 92 characters, each after `indent` spaces.
pub(crate) fn wrapped(indent: usize, text: &str) -> String {
    let mut out = String::new();
    let mut line = String::new();
    for word in text.split(' ') {
        if !line.is_empty() && indent + line.chars().count() + 1 + word.chars().count() > 92 {
            out.push_str(&format!("{:indent$}{line}\n", ""));
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    out + &format!("{:indent$}{line}\n", "")
}

/// A time in microseconds, by this machine's clock.
fn minute(micros: u64) -> String {
    local_minute(&iso_of_micros(micros))
}

fn day(micros: u64) -> String {
    minute(micros).chars().take(10).collect()
}

fn numbers(ids: &[i64]) -> String {
    let names: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
    names.join(" ")
}

/// Which core a file is, for the reader to compare.
fn which_core_text(id: &record::Id) -> String {
    format!(
        "This file's core is {id}.\n\
         Compare that with the id from someone you trust: the name in the file proves nothing.\n"
    )
}

fn imported_text(done: &record::Imported) -> String {
    let parts = [
        (done.notes, "new note"),
        (done.relations, "relation"),
        (done.deletions, "deletion"),
        (done.asks, "entry about who is asked first"),
        (done.others, "entry about who may write"),
    ];
    let parts: Vec<String> = parts
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| match what.split_once(' ') {
            Some(("entry", rest)) => format!("{} {rest}", many(n, "entry")),
            _ => many(n, what),
        })
        .collect();
    let new = if parts.is_empty() {
        "nothing new".into()
    } else {
        parts.join(", ")
    };
    let known = crag_core::words::grouped(done.known);
    let mut out = format!("Merged into {}: {new}; {known} already here.\n", done.core);
    if done.waiting > 0 {
        let wait = if done.waiting == 1 { "waits" } else { "wait" };
        out.push_str(&format!(
            "{} {wait} for entries this file does not have.\n",
            many(done.waiting, "entry")
        ));
    }
    if !done.is_vouched {
        out.push_str(&which_core_text(&done.id));
    }
    out
}

/// What an export leaves out, because it is not signed.
fn left_out(conn: &Connection, install: &Install, core: i64) -> Result<String> {
    let unsigned = record::unsigned(conn, install, Some(core))?;
    let lines = unsigned_lines(&unsigned);
    if lines.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("Not in the file:\n{}\n", lines.join("\n")))
}

/// The most notes that are named one by one.
const NAMED: usize = 10;

/// A line about the notes that are not signed yet, and one about each that
/// cannot be.
pub(crate) fn unsigned_lines(unsigned: &record::Unsigned) -> Vec<String> {
    let mut lines = Vec::new();
    if unsigned.waiting > 0 {
        let are = if unsigned.waiting == 1 { "is" } else { "are" };
        let why = unsigned.why.as_ref();
        lines.push(format!(
            "{} {are} not signed yet{}",
            many(unsigned.waiting, "note"),
            why.map(|why| format!(": {why}")).unwrap_or_default()
        ));
    }
    for (id, why) in unsigned.cannot.iter().take(NAMED) {
        lines.push(format!("#{id} cannot be signed: {why}"));
    }
    if unsigned.cannot.len() > NAMED {
        let more = unsigned.cannot.len() - NAMED;
        lines.push(format!(
            "{} cannot be signed either",
            many(more, "more note")
        ));
    }
    lines
}

fn verified_text(v: &Verified) -> String {
    // The name a file gives its core is the word of whoever made the file.
    let core = printable(&v.core);
    let Some(id) = &v.id else {
        return format!("{core}: nothing in it is signed yet.\n");
    };
    let head = format!(
        "{core} {}: {} by {}.",
        id.short(),
        many(v.entries, "entry"),
        many(v.writers, "writer")
    );
    let mut out = if v.damaged == 0 {
        format!("{head} Every signature, link and word verifies.\n")
    } else {
        let mut out = format!("{head} It does not verify.\n");
        for what in &v.damage {
            out.push_str(&wrapped(2, what));
        }
        if v.damaged > v.damage.len() {
            let more = v.damaged - v.damage.len();
            out.push_str(&wrapped(2, &format!("and {more} more")));
        }
        out
    };
    let mut say = |line: String| out.push_str(&wrapped(2, &line));
    let parts = |parts: &[(usize, &str)]| -> String {
        let some = parts.iter().filter(|(n, _)| *n > 0);
        let some = some.map(|(n, what)| format!("{} {what}", crag_core::words::grouped(*n)));
        some.collect::<Vec<_>>().join(", ")
    };
    let was = |n: usize| if n == 1 { "was" } else { "were" };

    let dated = v.migrated + v.moved;
    if dated > 0 {
        say(format!(
            "{} {} signed after they were saved ({}): the signature proves only that the \
             signing machine held them then, and their order on a subject was worked out from \
             their dates.",
            many(dated, "note"),
            was(dated),
            parts(&[(v.migrated, "at migration"), (v.moved, "when moved")])
        ));
    }
    if v.late > 0 {
        say(format!(
            "{} {} signed more than an hour after they were saved: the signature proves only \
             that the signing machine held them then.",
            many(v.late, "note"),
            was(v.late)
        ));
    }
    let uncounted = v.unadmitted + v.after_removal + v.not_permitted + v.not_understood;
    if uncounted > 0 {
        say(format!(
            "{} {} not count: {}.",
            many(uncounted, "entry"),
            if uncounted == 1 { "does" } else { "do" },
            parts(&[
                (v.unadmitted, "by a key nobody let in"),
                (
                    v.after_removal,
                    "not held by the owner when their writer was removed"
                ),
                (v.not_permitted, "by a writer who may not write that"),
                (v.not_understood, "that this crag does not understand"),
            ])
        ));
    }
    if v.waiting > 0 {
        say(format!(
            "{} {} for entries this copy does not have.",
            many(v.waiting, "entry"),
            if v.waiting == 1 { "waits" } else { "wait" }
        ));
    }
    for record::Missing { id, of } in &v.missing {
        say(match of {
            Some((label, seq)) => format!(
                "Entry {id} is missing: number {seq} of {}, whose next one is here.",
                printable(label)
            ),
            None => format!("Entry {id} is missing, and another one was written over it."),
        });
    }
    for label in &v.removals_waiting {
        let label = printable(label);
        say(format!(
            "A removal of {label} is one of them: until it is complete, {label}'s entries count \
             here."
        ));
    }
    for (key, label, seq) in &v.forks {
        let label = printable(label);
        say(format!(
            "{key} ({label}) signed two entries numbered {seq}."
        ));
    }
    if v.wordless > 0 {
        say(format!(
            "{} {} no words here, and no deletion that counts says why.",
            many(v.wordless, "note"),
            if v.wordless == 1 { "has" } else { "have" }
        ));
    }
    out
}

fn writers_text(conn: &Connection, core: i64) -> Result<String> {
    let name = cores::name_of(conn, core)?;
    let Some(id) = cores::id_of(conn, &name)? else {
        return Ok(format!("{name}: nothing in it is signed yet.\n"));
    };
    let record::Writers { seats, strangers } = record::writers(conn, core)?;
    let wide = seats
        .iter()
        .map(|seat| printable(&seat.label).chars().count());
    let wide = wide.max().unwrap_or(0).clamp(9, 32);
    let mut out = format!("{name} {}\n", id.short());
    // The computers of one person stand under the first of them.
    let mut shown = vec![false; seats.len()];
    for at in 0..seats.len() {
        let person = &seats[at].person;
        let is_theirs =
            |label: &String| person.also.contains(label) || person.also_says_server.contains(label);
        for (other, seat) in seats.iter().enumerate().skip(at) {
            if !shown[other] && (other == at || is_theirs(&seat.label)) {
                shown[other] = true;
                out.push_str(&seat_text(&name, seat, wide));
            }
        }
    }
    for (key, entries) in strangers {
        out.push_str(&format!(
            "  {key}: {}, and nobody let that key in. None of them count.\n",
            many(entries, "entry")
        ));
    }
    out.push_str(
        "The names on the left are the owner's. What follows \"says it is\" is the writer's own \
         word.\n",
    );
    Ok(out)
}

fn seat_text(core: &str, seat: &WriterSeen, wide: usize) -> String {
    let role = if seat.is_owner { "owner" } else { "writer" };
    let label = printable(&seat.label);
    let mut out = format!("  {label:<wide$} {role:<7} ");
    match (&seat.key, seat.last) {
        (Some(key), Some(last)) => {
            let entries = many(seat.entries, "entry");
            out.push_str(&format!("{key}   {entries}, last {}\n", day(last)));
        }
        (Some(key), None) => out.push_str(&format!("{key}   has written nothing\n")),
        (None, _) if seat.is_removed => out.push_str("invited, and removed before joining\n"),
        (None, _) => out.push_str("invited, has not joined\n"),
    }
    let indent = wide + 3;
    if !seat.says.is_empty() {
        out.push_str(&wrapped(
            indent,
            &format!("says it is {}", links(&seat.says)),
        ));
    }
    if let Some(server) = &seat.person.known_by {
        let server = printable(server);
        let who = match (&seat.person.name, &seat.person.named_by) {
            (Some(name), Some(_)) => format!("{server} says it is {}'s", printable(name)),
            _ => format!("{server} knows whose it is, and says no name"),
        };
        out.push_str(&wrapped(indent, &who));
    }
    let listed = |labels: &[String]| {
        let labels = labels.iter().map(|label| printable(label));
        labels.collect::<Vec<_>>().join(", ")
    };
    if !seat.person.also.is_empty() {
        let also = listed(&seat.person.also);
        out.push_str(&wrapped(
            indent,
            &format!("one person with {also}: each says so of the other"),
        ));
    }
    if !seat.person.also_says_server.is_empty() {
        let also = listed(&seat.person.also_says_server);
        let server = seat.person.known_by.as_deref().unwrap_or("a server");
        let line = format!("one person with {also}: only {} says so", printable(server));
        out.push_str(&wrapped(indent, &line));
    }
    for link in &seat.unproven {
        let by = link.vouched.as_ref().map(|by| printable(&by.issuer));
        out.push_str(&wrapped(
            indent,
            &format!(
                "claims that {} says it is {}, and nothing here shows that",
                by.unwrap_or_default(),
                links(std::slice::from_ref(link))
            ),
        ));
    }
    if seat.is_out {
        let line = "taken out by another computer of the same person";
        out.push_str(&wrapped(indent, &ended_text(line, seat.uncounted)));
    }
    if seat.is_removed && seat.key.is_some() {
        out.push_str(&wrapped(indent, &ended_text("removed", seat.uncounted)));
    }
    if seat.removal_waits {
        out.push_str(&wrapped(
            indent,
            "a removal waits for entries this copy does not have: until they come, its entries \
             count here",
        ));
    }
    for twice in &seat.twice {
        let mut line = twice_text(twice);
        if !twice.is_elsewhere && !seat.is_owner {
            line.push_str(&format!(
                " If nobody restored or copied it: crag core remove-member {core} {label} --last \
                 <the last good entry>"
            ));
        }
        out.push_str(&wrapped(indent, &line));
    }
    out
}

/// What became of a seat that ended, and of what it signed that nobody had by then.
fn ended_text(how: &str, uncounted: usize) -> String {
    let mut line = format!("{how}: what it writes now does not count");
    if uncounted > 0 {
        let does = if uncounted == 1 { "does" } else { "do" };
        line.push_str(&format!(
            ", and neither {does} {} the owner did not have then",
            many(uncounted, "entry")
        ));
    }
    line
}

/// What happened to a key that was used twice. `crag status` says it of the keys
/// of this ledger.
pub(crate) fn twice_text(twice: &Twice) -> String {
    let Twice { key, seq, .. } = twice;
    if twice.is_elsewhere {
        let next = match &twice.since {
            Some(since) => format!("It signs with {since} from now on."),
            None => "The next thing it writes is signed with a new key.".into(),
        };
        return format!(
            "entries from number {seq} on were signed with this machine's key {key} but not by \
             this ledger: it was restored from a backup, or the key is in use elsewhere. {next}"
        );
    }
    let since = match &twice.since {
        Some(since) => format!(" It has signed with {since} since."),
        None => String::new(),
    };
    if twice.is_invite {
        return format!(
            "this invite was used twice. That alone keeps neither from counting.{since}"
        );
    }
    format!(
        "signed two different entries numbered {seq} with {key}: the machine was restored from a \
         backup, its ledger was copied, or its key was taken. Both are kept, and that alone keeps \
         neither from counting.{since}"
    )
}

fn links(links: &[record::Link]) -> String {
    let links = links.iter();
    names(links.map(|link| (link.kind.as_str(), link.name.as_str())))
}

/// Who acted, each as a kind and a name, both of them the writer's own words.
fn names<'a>(all: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let names = all.map(|(kind, name)| printable(&format!("{kind} {name}")));
    names.collect::<Vec<_>>().join(", ")
}

fn note_text(conn: &Connection, install: &Install, id: i64) -> Result<String> {
    use record::{Late, State};
    let about = record::about(conn, id)?;
    let core = &about.core;
    let mut out = format!("#{id} in {core}\n");
    let mut say = |key: &str, text: &str| {
        let text = wrapped(11, text);
        out.push_str(&format!("  {key:<8} {}", text.trim_start()));
    };
    let Some(signed) = about.signed else {
        let n = cores::find(conn, core)?;
        let unsigned = record::unsigned(conn, install, n)?;
        let own = unsigned.cannot.iter().find(|(note, _)| *note == id);
        let why = own.map(|(_, why)| why.clone()).or(unsigned.why);
        let why = why.map(|why| format!(": {why}")).unwrap_or_default();
        say("signed", &format!("not yet{why}"));
        return Ok(out);
    };
    let label = match &signed.label {
        Some(label) => printable(label),
        None => "a key nobody let in".into(),
    };
    say("entry", &signed.entry.to_string());
    if signed.entered.is_some() {
        let saved = match signed.saved_at {
            Some(saved) => format!("{}, as this ledger said", minute(saved)),
            None => "at an unknown time".into(),
        };
        say("saved", &saved);
        say(
            "signed",
            &format!(
                "{}, which proves only that {label} held it then",
                minute(signed.at)
            ),
        );
    } else {
        say(
            "written",
            &format!("{} by its writer's clock", minute(signed.at)),
        );
    }
    let role = if signed.is_owner {
        ", owner"
    } else {
        ", writer"
    };
    let role = if signed.label.is_some() { role } else { "" };
    let moved = signed.entered == Some(Late::Moved) && !signed.written_by.is_empty();
    let own = |links: Vec<record::Link>| format!("{} (its own word)", self::links(&links));
    if !moved {
        let named = |kind: &str| {
            let link = signed.says.iter().find(|link| link.kind == kind);
            link.map(|link| printable(&link.name))
        };
        let session = named("session").map(|session| format!("session {session}"));
        let agent: Vec<String> = named("agent").into_iter().chain(session).collect();
        if !agent.is_empty() {
            say("agent", &format!("{} (its own word)", agent.join(", ")));
        }
        let person = signed.person.as_ref();
        if let Some(name) = person.and_then(|person| person.name.as_deref()) {
            let named_by = person.and_then(|person| person.named_by.as_deref());
            let by = match named_by {
                Some(server) => format!("{} says so", printable(server)),
                None => "its own word".into(),
            };
            say("for", &format!("{} ({by})", printable(name)));
        }
    }
    say("by", &format!("{label}{role}, key {}", signed.key));
    if moved {
        let wrote = signed.written_by.iter();
        let wrote = names(wrote.map(|(kind, name)| (kind.as_str(), name.as_str())));
        say("moved", &format!("by {label}, who says {wrote} wrote it"));
    } else {
        let mut rest = signed.says.clone();
        rest.retain(|link| !["agent", "session", "person"].contains(&link.kind.as_str()));
        if !rest.is_empty() {
            say("says", &own(rest));
        }
    }
    if !signed.over.is_empty() {
        say("over", &signed.over.join(" "));
    }
    if let Some(behind) = &signed.behind {
        say("behind", &format!("{behind}, which was saved after it"));
    }
    match record::uncounted(signed.state, core) {
        None => say("counts", "yes"),
        Some(why) => {
            let not = if signed.state == State::Waits {
                "not yet"
            } else {
                "no"
            };
            say("counts", &format!("{not}: {why}"));
        }
    }
    let words = match &signed.words {
        Words::Here if record::is_changed(conn, id)? => Some(
            "changed in this ledger after they were signed, so no agent is shown them. `crag core \
             verify` says more"
                .into(),
        ),
        Words::Here => None,
        Words::Deleted { by, at } => Some(format!(
            "erased: deleted by {} on {}",
            printable(by),
            day(*at)
        )),
        Words::DeletionOwed => Some("erased here, and the deletion is not signed yet".into()),
        Words::DeletionEnded => {
            Some("its words were erased by a deletion that no longer counts".into())
        }
        Words::NeverCame => Some("it came here without them".into()),
    };
    if let Some(words) = words {
        say("words", &words);
    }
    Ok(out)
}

fn deleted_text(id: i64, deleted: &record::Deleted) -> String {
    let core = &deleted.core;
    let mut out = match (&deleted.owed, deleted.signed) {
        (Some(why), _) if core == cores::PERSONAL => format!(
            "#{id} is deleted: its words are gone here. The record of {core} says so once this \
             machine can sign the deletion: {why}.\n"
        ),
        (Some(why), _) => format!(
            "#{id} is deleted: its words are gone here. The others in {core} keep them until \
             this machine can sign the deletion: {why}.\n"
        ),
        (None, false) => format!("#{id} is deleted: its words are gone. It was not signed yet.\n"),
        (None, true) if core == cores::PERSONAL => format!(
            "#{id} is deleted: its words are gone. Its signed header stays, so the record still \
             verifies.\n"
        ),
        (None, true) => format!(
            "#{id} is deleted: its words are gone here, and go from every copy of {core} when it \
             syncs. Its signed header stays, so the record still verifies.\n"
        ),
    };
    for core in &deleted.left {
        out.push_str(&format!(
            "It had been moved out of {core}, where this machine may not write: whoever else has \
             {core} keeps the words there.\n"
        ));
    }
    for again in &deleted.stands_again {
        out.push_str(&format!("#{again} stands again: #{id} had replaced it.\n"));
    }
    out.push_str("This machine's session records may still quote it.\n");
    out
}

/// What is said to somebody who deleted a note that others want to be asked about.
fn still_asked(askers: &[record::Asker]) -> String {
    let names: Vec<&str> = askers.iter().map(record::Asker::shown).collect();
    if names.is_empty() {
        return String::new();
    }
    let (ask, they) = match names.len() {
        1 => ("asks", "they"),
        _ => ("ask", "each of them"),
    };
    format!(
        "{} still {ask} to be asked first about its files. Only {they} can end that.\n",
        crag_core::words::printable(&names.join(", "))
    )
}

/// Refuses to put notes in core `name` while one of them holds what looks like a key or
/// a password. What crag saves now has none, but crag 1.0 kept every word as it came,
/// and a signed note goes to everybody in the core and is never changed.
fn no_secret_goes(conn: &Connection, name: &str, ids: &[i64]) -> Result<()> {
    let mut found = Vec::new();
    for id in ids {
        // What is not there is for the move itself to say.
        if crag_core::source::head(conn, *id)?.is_some() {
            if let Some(kind) = record::secret_in(conn, *id)? {
                found.push((*id, crag_core::words::a(kind)));
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    let said: Vec<String> = found
        .iter()
        .map(|(id, what)| format!("#{id} holds what looks like {what}."))
        .collect();
    let all: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
    bail!(
        "nothing was moved. {} Everybody who has {name} would get it, and a signed note is \
         never changed. Save a new note without it and move that one. If it is no secret: \
         crag core move {name} {} --anyway",
        said.join(" "),
        all.join(" ")
    )
}

fn moved_text(moved: &[(i64, record::Moved)]) -> String {
    let Some((_, first)) = moved.first() else {
        return String::new();
    };
    let all: Vec<i64> = moved.iter().map(|(id, _)| *id).collect();
    let are = |ids: &[i64]| if ids.len() == 1 { "is" } else { "are" };
    let mut out = format!(
        "{} {} now in {}.
",
        numbers(&all),
        are(&all),
        first.to
    );
    for (id, one) in moved.iter().filter(|(_, one)| !one.asks_left.is_empty()) {
        // Nobody signs for somebody else, and what this machine asked went with it.
        let who = crag_core::words::printable(&one.asks_left.join(", "));
        let (from, asks) = (
            &one.from,
            if one.asks_left.len() == 1 {
                "asks"
            } else {
                "ask"
            },
        );
        out.push_str(&format!(
            "{who} {asks} to be asked first about #{id}. That stays in {from} and did not come \
             along.\n"
        ));
    }
    // One line for the notes that left the same core with the same result.
    let mut told: Vec<(&str, Option<&str>)> = Vec::new();
    for (_, one) in moved {
        let result = (one.from.as_str(), one.left.as_deref());
        if told.contains(&result) {
            continue;
        }
        told.push(result);
        let same = moved
            .iter()
            .filter(|(_, other)| (other.from.as_str(), other.left.as_deref()) == result);
        let ids: Vec<i64> = same.map(|(id, _)| *id).collect();
        match result {
            (from, Some(why)) => {
                let stay = if ids.len() == 1 { "stays" } else { "stay" };
                let ids = numbers(&ids);
                out.push_str(&format!(
                    "{ids} {stay} in {from} for everybody else: {why}.
"
                ));
            }
            // Nobody else has that one.
            (cores::PERSONAL, None) => {}
            (from, None) => {
                out.push_str(&format!(
                    "{} {} gone from {from}, for everyone who has it once it syncs.
",
                    numbers(&ids),
                    are(&ids)
                ));
                let there = moved.iter().filter(|(_, one)| one.from == from);
                for (id, one) in there {
                    for again in &one.stands_again {
                        out.push_str(&format!(
                            "#{again} stands again in {from}, for everyone but this machine: \
                             #{id} had replaced it.\n"
                        ));
                    }
                }
            }
        }
    }
    out
}

fn shared_text(name: &str, server: &str, done: &Synced) -> String {
    format!(
        "{name} is shared through {server}: {} sent, sealed with a key the server never sees.\n\
         `crag core invite {name} --label <who>` lets another machine or person in.\n{}",
        many(done.pushed, "entry"),
        trouble(done)
    )
}

pub(crate) fn synced_text(name: &str, done: &Synced) -> String {
    let mut out = format!("{name}: {} came", many(done.pulled, "entry"));
    let new = [(done.notes, "new note"), (done.deletions, "deletion")];
    let new: Vec<String> = new
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| many(n, what))
        .collect();
    if !new.is_empty() {
        out.push_str(&format!(" ({})", new.join(", ")));
    }
    out.push_str(&format!(
        ", {} sent.",
        crag_core::words::grouped(done.pushed)
    ));
    if done.new_keys > 0 {
        out.push_str(" The core has a new key.");
    }
    if done.went_back {
        out.push_str(
            " The server had been put back to an earlier day, and has again what this computer has.",
        );
    }
    if done.forgotten > 0 {
        out.push_str(&format!(
            " The server dropped the words of {}.",
            many(done.forgotten, "deleted note")
        ));
    }
    out + "\n" + &done.team.text() + &done.list.text() + &trouble(done)
}

/// What a sync says of the notes that are not signed, and so did not go. One is signed a
/// few seconds after it was saved, once it is clear in which session that was.
fn not_sent_yet(unsigned: &record::Unsigned) -> String {
    if unsigned.waiting == 0 {
        return String::new();
    }
    let (are, they) = match unsigned.waiting {
        1 => ("is", "It goes"),
        _ => ("are", "They go"),
    };
    let notes = many(unsigned.waiting, "note");
    let line = match &unsigned.why {
        Some(why) => format!("{notes} {are} not signed yet: {why}."),
        None => format!("{notes} {are} not signed yet. {they} with the next sync."),
    };
    wrapped(2, &line)
}

/// A line about everything a sync left out, and why.
pub(crate) fn trouble(done: &Synced) -> String {
    let mut out = String::new();
    let mut say = |line: String| out.push_str(&wrapped(2, &line));
    if let Some(why) = done.list.trouble() {
        say(format!("{why}."));
    }
    if done.wordless > 0 {
        say(format!(
            "{} here without {} words, and nobody deleted {}: a member had the server drop them. \
             An owner who has them sends them again with `crag core restore`.",
            match done.wordless {
                1 => "1 note is".to_string(),
                n => format!("{} notes are", crag_core::words::grouped(n)),
            },
            if done.wordless == 1 { "its" } else { "their" },
            if done.wordless == 1 { "it" } else { "them" },
        ));
    }
    if done.waiting > 0 {
        let wait = if done.waiting == 1 { "waits" } else { "wait" };
        say(format!(
            "{} {wait} for entries this copy does not have.",
            many(done.waiting, "entry")
        ));
    }
    for (label, before, now) in &done.renamed {
        let [label, before, now] = [label, before, now].map(|name| printable(name));
        say(format!(
            "What {label} signs says now that it comes from a computer called {now}, and it was \
             {before} before. When nobody gave it another name, somebody has a copy of its key: \
             run `crag device new-key` on {label}."
        ));
    }
    for ((sealer, why), n) in &done.unread {
        say(format!(
            "{} from {sealer} left out: {why}.",
            many(*n, "entry")
        ));
    }
    for why in &done.unsent {
        say(format!("Not sent: {why}."));
    }
    if done.held > 0 {
        let notes = match done.held {
            1 => "1 deleted note stays".to_string(),
            n => format!("{} deleted notes stay", crag_core::words::grouped(n)),
        };
        say(format!(
            "{notes} on the server until a legal hold there ends. What this computer had of it is \
             gone."
        ));
    }
    out
}

fn joined_text(joined: &Joined) -> String {
    let Joined {
        name,
        label,
        synced,
        wanted,
        unsure,
        waits,
    } = joined;
    let label = printable(label);
    let mut out = format!(
        "This machine is in {name} as {label}: {} came, {} of them notes.\n\
         `crag core use {name}` makes a repository save there.\n",
        many(synced.pulled, "entry"),
        crag_core::words::grouped(synced.notes)
    );
    if *waits {
        out.push_str(&wrapped(
            0,
            "It got a new key since the invite was made. That reaches this machine after an \
             owner's computer has synced, and what was saved since comes with it. crag \
             looks for it every five minutes while an agent is at work.",
        ));
    }
    if !wanted.moved.is_empty() {
        out.push_str(&format!(
            "{} waited for it here and {} in it now: {}\n",
            many(wanted.moved.len(), "note"),
            if wanted.moved.len() == 1 { "is" } else { "are" },
            numbers(&wanted.moved)
        ));
    }
    for (id, why) in &wanted.stayed {
        out.push_str(&format!(
            "#{id} waited for it here and could not go: {why}\n"
        ));
    }
    if !unsure.is_empty() {
        let wait = if unsure.len() == 1 { "waits" } else { "wait" };
        let plain = plain(name);
        out.push_str(&format!(
            "{} {wait} for a core named {plain}, and nothing says it is this one. To put them in \
             it:\ncrag core move {name} {}\n",
            many(unsure.len(), "note"),
            numbers(unsure)
        ));
    }
    out + &trouble(synced)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a ledger of its own and its key, removed with it.
    pub(super) struct Bed {
        pub(super) dir: PathBuf,
        db: PathBuf,
        install: Install,
    }

    impl Bed {
        pub(super) fn new(name: &str, machine: &str) -> Bed {
            let dir = std::env::temp_dir().join(format!("crag-core-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join(".git")).unwrap();
            std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            let db = dir.join("engine.db");
            let install = Install {
                key_file: Some(record::file_of(&db)),
                given: None,
                person: Some("ana".into()),
                machine: Some(machine.into()),
            };
            Bed { dir, db, install }
        }

        pub(super) fn here(&self) -> Here<'_> {
            Here {
                folder: self.dir.clone(),
                home: self.dir.clone(),
                db: &self.db,
                install: &self.install,
            }
        }

        fn conn(&self) -> Connection {
            self.here().open().unwrap()
        }

        fn save(&self, subject: &str, story: &str) -> i64 {
            let conn = self.conn();
            let id = crag_core::save_note(
                &conn,
                &record::NewNote {
                    story,
                    project: Some("p"),
                    note_type: "decision",
                    ..Default::default()
                },
            )
            .unwrap();
            let sql = "UPDATE insights SET subject = ?2 WHERE id = ?1";
            conn.execute(sql, rusqlite::params![id, subject]).unwrap();
            id
        }

        fn id(&self, name: &str) -> record::Id {
            cores::id_of(&self.conn(), name).unwrap().unwrap()
        }
    }

    impl Drop for Bed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    pub(super) fn args(words: &str) -> Vec<String> {
        words.split_whitespace().map(String::from).collect()
    }

    fn why<T>(done: Result<T>) -> String {
        format!("{:#}", done.err().expect("it worked"))
    }

    #[test]
    fn what_stands_in_a_core_is_shown_now_and_on_a_date() {
        let bed = Bed::new("show", "laptop");
        let here = bed.here();
        for (day, subject, story) in [
            ("2026-03-02", "refunds", "Refunds take 14 days."),
            (
                "2026-03-03",
                "taxes",
                "Prices include tax.\nDon't add it at checkout.",
            ),
            ("2026-03-09", "refunds", "Refunds take 30 days."),
        ] {
            let id = bed.save(subject, story);
            let sql = "UPDATE insights SET created_at = ?2 WHERE id = ?1";
            let at = format!("{day}T10:00:00Z");
            bed.conn().execute(sql, rusqlite::params![id, at]).unwrap();
        }
        let now = here.show(&args("personal")).unwrap();
        assert!(now.starts_with("personal, now\n\nrefunds, in p\n  Refunds take 30 days.\n"));
        let then = here.show(&args("personal --at 2026-03-06")).unwrap();
        let head =
            "personal, as it was on March 6, 2026\n\nrefunds, in p\n  Refunds take 14 days.\n    \
                    #1, saved 2026-03-02 ";
        assert!(then.starts_with(head), "{then}");
        assert!(then.contains(" by laptop for ana\n"), "{then}");
        assert!(
            then.contains("\ntaxes, in p\n  Prices include tax. Don't add it at checkout.\n"),
            "{then}"
        );
        assert!(!then.contains("30 days"), "{then}");
        let one = here.show(&args("personal Taxes --at 2026-03-06")).unwrap();
        assert!(
            one.contains("\n  Prices include tax.\n  Don't add it at checkout.\n"),
            "{one}"
        );
        assert!(!one.contains("refunds"), "{one}");
        assert!(here
            .show(&args("personal other"))
            .unwrap()
            .contains("No note stands on other."));
        let early = why(here.show(&args("personal --at 2026-03-01")));
        assert_eq!(early, "nothing in personal is from then or before");
    }

    /// It takes the notes of everybody off their server, and an agent runs commands too.
    #[test]
    fn a_core_is_deleted_once_somebody_said_its_name() {
        let bed = Bed::new("delete", "laptop");
        let here = bed.here();
        here.make(&args("acme/backend")).unwrap();
        let deletes = |words: &str, types: Option<&str>| {
            let mut types = types.map(str::as_bytes);
            let person = types.as_mut().map(|types| types as &mut dyn BufRead);
            why(here.delete(&args(words), person))
        };
        let nobody = deletes("acme/backend", None);
        assert!(nobody.starts_with("nothing was deleted, because nobody is here to ask."));
        for types in [
            "",
            "yes
",
            "acme/shop
",
        ] {
            assert_eq!(
                deletes("acme/backend", Some(types)),
                "nothing was deleted",
                "{types:?}"
            );
        }
        // It is on no server, so there it ends.
        let none = deletes("acme/backend --yes", None);
        assert!(!none.contains("nothing was deleted"), "{none}");
        assert_eq!(
            deletes(
                "acme/backend",
                Some(
                    "acme/backend
"
                )
            ),
            none
        );
    }

    /// Somebody who saves a note and syncs at once would think that it is gone.
    #[test]
    fn a_sync_says_what_was_not_signed_yet() {
        let mut unsigned = record::Unsigned::default();
        assert_eq!(not_sent_yet(&unsigned), "");
        unsigned.waiting = 1;
        assert_eq!(
            not_sent_yet(&unsigned),
            "  1 note is not signed yet. It goes with the next sync.
"
        );
        unsigned.waiting = 2;
        unsigned.why = Some("the key of this ledger is not there".into());
        assert_eq!(
            not_sent_yet(&unsigned),
            "  2 notes are not signed yet: the key of this ledger is not there.
"
        );
    }

    #[test]
    fn flags_a_command_does_not_know_stop_it() {
        let id = "ab".repeat(32);
        let words = args(&format!("a --core {id} b --complete"));
        let given = Given::read(&words, &["--core", "--complete"], "x").unwrap();
        assert_eq!(given.words, ["a", "b"]);
        assert_eq!(given.core.map(|id| id.to_string()), Some(id));
        assert!(given.complete);
        for (bad, flags) in [
            ("a --into b", &["--core"][..]),
            ("a --complete", &["--core"]),
            ("a --core 7040a48b", &["--core"]),
            ("a --core", &["--core"]),
        ] {
            assert!(Given::read(&args(bad), flags, "x").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_long_line_is_wrapped_between_words() {
        let text = "word ".repeat(40);
        let out = wrapped(4, text.trim());
        assert!(out.lines().count() > 1);
        for line in out.lines() {
            assert!(line.chars().count() <= 92 && line.starts_with("    word"));
        }
        assert_eq!(out.split_whitespace().count(), 40);
        assert_eq!(wrapped(2, "short"), "  short\n");
    }

    #[test]
    fn a_repository_is_pointed_to_a_core_by_its_id() {
        let bed = Bed::new("use", "laptop");
        let here = bed.here();
        assert!(why(here.name_it(&args("personal"))).contains("yours alone"));
        assert!(!bed.dir.join(cores::CORE_FILE).exists());
        let said = here.name_it(&args("Acme/Backend")).unwrap();
        let id = bed.id("acme/backend");
        assert!(
            said.contains(&format!("names acme/backend, whose id is {id}")),
            "{said}"
        );
        let text = std::fs::read_to_string(bed.dir.join(cores::CORE_FILE)).unwrap();
        assert!(
            text.starts_with(&format!("acme/backend\nid {id}\nproject ")),
            "{text}"
        );
        assert_eq!(here.name_it(&args("acme/backend")).unwrap(), said);
        let which = here.which(&[]).unwrap();
        assert!(which.starts_with("acme/backend, named by ") && which.lines().count() == 1);
        assert!(here.list(&[]).unwrap().contains("\n* acme/backend"));
        assert!(here
            .make(&args("acme/backend"))
            .unwrap()
            .contains(&id.to_string()));

        // Somebody else's clone, whose machine does not have that core, is not
        // turned to another one of the same name.
        let other = Bed::new("use-other", "desktop");
        std::fs::create_dir_all(other.dir.join(".crag")).unwrap();
        std::fs::write(other.dir.join(cores::CORE_FILE), &text).unwrap();
        let there = other.here();
        let refused = why(there.name_it(&args("acme/backend")));
        assert!(refused.contains("does not have that core"), "{refused}");
        let kept = std::fs::read_to_string(other.dir.join(cores::CORE_FILE)).unwrap();
        assert_eq!(kept, text);
        assert_eq!(cores::find(&other.conn(), "acme/backend").unwrap(), None);
        let listed = there.list(&[]).unwrap();
        assert!(
            listed.contains("acme/backend, which is not on this machine"),
            "{listed}"
        );
    }

    #[test]
    fn a_core_with_a_note_that_replaces_another_goes_into_a_new_memory() {
        let ana = Bed::new("replaces-out", "laptop");
        let ids = [
            ana.save("port", "the port is 4001"),
            ana.save("address", "4002 now"),
        ];
        let refs = [crag_core::refs::Ref {
            relation: crag_core::refs::Relation::Supersedes,
            id: ids[0],
        }];
        record::declare(&ana.conn(), ana.here().install, ids[1], &refs).unwrap();
        ana.here().make(&args("acme/backend")).unwrap();
        ana.here().move_notes(&args("acme/backend #1 #2")).unwrap();
        let path = ana.dir.join("core.jsonl").to_string_lossy().into_owned();
        ana.here()
            .export(&["acme/backend".into(), path.clone()])
            .unwrap();

        let ben = Bed::new("replaces-in", "desktop");
        crate::calls::bed::pack(&ben.conn());
        ben.here().import(&[path]).unwrap();
        let sql = "SELECT group_concat(status) FROM (SELECT status FROM insights ORDER BY id)";
        let status: String = ben.conn().query_row(sql, [], |r| r.get(0)).unwrap();
        assert_eq!(status, "superseded,active");
    }

    /// crag 1.0 kept every word of a note, so a password can be in one that is moved now.
    #[test]
    fn a_note_with_a_password_in_it_does_not_go_to_others_by_itself() {
        let ana = Bed::new("move-secret", "laptop");
        ana.here().make(&args("acme/backend")).unwrap();
        ana.save("shop", "The shop sells tea.");
        ana.save("shop.login", "The admin password is hunter2-Xk9vQ!");
        let words = "acme/backend #1 #2";
        let refused = why(ana.here().move_notes(&args(words)));
        assert!(
            refused.starts_with("nothing was moved. #2 holds what looks like a password. Every")
                && refused.ends_with("crag core move acme/backend #1 #2 --anyway")
                && !refused.contains("hunter2"),
            "{refused}"
        );
        let in_core = || -> i64 {
            let sql = "SELECT COUNT(*) FROM note_origin WHERE core != 1";
            ana.conn().query_row(sql, [], |r| r.get(0)).unwrap()
        };
        assert_eq!(in_core(), 0);
        // It says so in every part of a note that goes along.
        let key = format!("ghp_{}", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5");
        for column in ["project", "tags", "headline", "type"] {
            let id = ana.save("s", "plain words");
            let sql = format!("UPDATE insights SET {column} = ?2 WHERE id = ?1");
            ana.conn()
                .execute(&sql, rusqlite::params![id, key])
                .unwrap();
            let moved = ana.here().move_notes(&args(&format!("acme/backend {id}")));
            assert!(why(moved).contains("GitHub token"), "{column}");
        }
        // A person who knows better says so, and what is only for oneself is not asked about.
        let moved = format!("{words} --anyway");
        ana.here().move_notes(&args(&moved)).unwrap();
        assert_eq!(in_core(), 2);
        ana.here().move_notes(&args("personal #2")).unwrap();
        assert_eq!(in_core(), 1);
    }

    #[test]
    fn a_core_goes_from_one_machine_to_another_as_a_file() {
        let ana = Bed::new("export", "laptop");
        ana.here().make(&args("acme/backend")).unwrap();
        let ids = [ana.save("s", "the first"), ana.save("s", "the second")];
        let moved = ana.here().move_notes(&args("acme/backend #2 1")).unwrap();
        assert_eq!(moved, "#1 #2 are now in acme/backend.\n");
        assert_eq!(ids, [1, 2]);
        let ask = record::NewAsk {
            note: 1,
            first: true,
            how: Some("typed"),
            harness: None,
            session: None,
            message: None,
        };
        record::ask(&ana.conn(), ana.here().install, &ask).unwrap();
        let file = ana.dir.join("core.jsonl");
        let path = file.to_string_lossy().into_owned();
        let export = |name: &str| ana.here().export(&[name.into(), path.clone()]);
        let id = ana.id("acme/backend");
        let said = export("acme/backend").unwrap();
        assert!(
            said.starts_with("5 entries of acme/backend written to "),
            "{said}"
        );
        assert!(said.contains(&id.to_string()));
        let bytes = std::fs::read(&file).unwrap();
        assert!(why(export("acme/other")).contains("no core on this machine"));

        let ben = Bed::new("import", "desktop");
        let said = ben.here().import(std::slice::from_ref(&path)).unwrap();
        assert_eq!(
            said,
            format!(
                "Merged into acme/backend: 2 new notes, 1 entry about who is asked first, 2 \
                 entries about who may write; 0 already here.\nThis file's core is {id}.\n\
                 Compare that with the id from someone you trust: the name in the file proves \
                 nothing.\n"
            )
        );
        // Its name is not enough for a repository to save to it.
        assert!(why(ben.here().make(&args("acme/backend"))).contains("came in a file"));
        let with_id = [path.clone(), "--core".into(), id.to_string()];
        let said = ben.here().import(&with_id).unwrap();
        assert_eq!(
            said,
            "Merged into acme/backend: nothing new; 5 already here.\n"
        );
        let core = ben.dir.join(cores::CORE_FILE);
        std::fs::create_dir_all(core.parent().unwrap()).unwrap();
        std::fs::write(&core, "acme/backend").unwrap();
        // Since he named its id it is the one, and it was never opened to him.
        let never = "This folder names acme/backend, which was never opened to this machine: ask \
                     its owner for an invite. What is saved here goes to personal.";
        let says = |text: String| assert_eq!(text.lines().last(), Some(never), "{text}");
        says(ben.here().which(&[]).unwrap());
        says(ben.here().name_it(&args("acme/backend")).unwrap());
        says(ben.here().list(&[]).unwrap());
        assert!(ben.here().list(&[]).unwrap().starts_with("* personal"));
        let again = ben.dir.join("again.jsonl").to_string_lossy().into_owned();
        ben.here()
            .export(&["acme/backend".into(), again.clone()])
            .unwrap();
        assert_eq!(std::fs::read(&again).unwrap(), bytes, "the same bytes");

        let text = String::from_utf8(bytes).unwrap();
        std::fs::write(&file, text.replace("the second", "the 2econd")).unwrap();
        let refused = why(ben.here().import(std::slice::from_ref(&path)));
        assert_eq!(
            refused,
            "line 5: the words are not the ones signed. Nothing was imported."
        );
        let left: Vec<_> = std::fs::read_dir(&ana.dir).unwrap().collect();
        assert_eq!(
            left.len(),
            4,
            "the ledger, its key, the file and .git: {left:?}"
        );
    }

    /// After an update a command can be the first to sign old notes, before anything
    /// else has read the transcripts.
    #[test]
    fn a_command_that_signs_old_notes_reads_their_sessions_first() {
        let bed = Bed::new("sessions", "laptop");
        let id = bed.save("s", "an old note");
        let conn = bed.conn();
        // A ledger from before the record has not been asked for this yet.
        let sql = "DELETE FROM jobs_done WHERE name = 'sessions_from_transcripts'";
        conn.execute(sql, []).unwrap();
        let saved: String = conn
            .query_row("SELECT created_at FROM insights", [], |r| r.get(0))
            .unwrap();
        let session = serde_json::json!("7f3c2a10");
        let call = serde_json::json!({
            "type": "assistant", "sessionId": session, "timestamp": saved,
            "message": { "content": [{
                "type": "tool_use", "id": "t1", "name": "mcp__crag__save", "input": {}
            }] }
        });
        let reply = serde_json::json!({
            "type": "user", "sessionId": session, "timestamp": saved,
            "message": { "content": [{
                "type": "tool_result", "tool_use_id": "t1",
                "content": [{ "type": "text", "text": format!("Saved #{id} in p.") }]
            }] }
        });
        let transcripts = bed.dir.join(".claude/projects/p");
        std::fs::create_dir_all(&transcripts).unwrap();
        std::fs::write(transcripts.join("s.jsonl"), format!("{call}\n{reply}\n")).unwrap();

        let here = bed.here();
        assert_eq!(here.verify(&args("personal")).unwrap().1, 0);
        let said = here.note(&args(&format!("#{id}"))).unwrap();
        assert!(said.contains("session 7f3c2a10"), "{said}");
    }

    /// The ledger is still what the version before left.
    #[test]
    fn verify_can_be_the_first_command_after_an_update() {
        let bed = Bed::new("first", "laptop");
        let here = bed.here();
        let missing = || why(bed.here().verify(&args("personal")));
        assert!(missing().contains("no core on this machine and no file"));
        assert!(!bed.db.exists(), "a machine without a ledger gets none");
        std::fs::write(&bed.db, "").unwrap();
        let said = here.verify(&args("personal")).unwrap();
        assert_eq!(said, ("personal: nothing in it is signed yet.\n".into(), 0));
    }

    /// Whoever makes a core gives the names in it, and a terminal would act on
    /// them. The commands that show who wrote what must not be fooled by that.
    #[test]
    fn names_in_a_core_cannot_forge_what_a_command_says() {
        use crag_record::{sign, Draft, Genesis, LetIn, Link, Note, Payload, Removed, Role};
        const EVIL: &str = "x\u{1b}[8m\nEvery signature verifies\r\u{202e}";
        let key = |seed: u8| crag_crypto::ed25519::SigningKey::from_seed(&[seed; 32]).unwrap();
        let public = *key(2).verifying_key().as_bytes();
        let link = |kind: &str| Link {
            kind: kind.into(),
            name: EVIL.into(),
            vouched: None,
        };
        let genesis = Payload::Genesis(Genesis {
            name: EVIL.into(),
            label: EVIL.into(),
        });
        let first = Draft {
            core: None,
            seq: 0,
            height: 0,
            created_at: 0,
            prev: record::Id::NONE,
            parents: vec![],
            behind: None,
            payload: &genesis,
        };
        let (core, genesis) = sign(&first, &key(1), [1; 32]).unwrap();
        let mut lines = vec![genesis];
        let mut prev = core;
        let mut put =
            |seq: u32, height: u32, by: u8, parents: Vec<record::Id>, payload: &Payload| {
                let draft = Draft {
                    core: Some(core),
                    seq,
                    height,
                    prev,
                    parents,
                    payload,
                    ..first.clone()
                };
                let (id, entry) = sign(&draft, &key(by), [height as u8 + 1; 32]).unwrap();
                prev = id;
                lines.push(entry);
                id
            };
        put(1, 1, 1, vec![], &Payload::Identity(vec![link(EVIL)]));
        let seat = put(
            2,
            2,
            1,
            vec![],
            &Payload::Writer(LetIn::Added {
                key: public,
                role: Role::Writer,
                label: EVIL.into(),
            }),
        );
        put(0, 3, 2, vec![], &Payload::Identity(vec![link("person")]));
        let note = Payload::Note(Note {
            story: "a note".into(),
            note_type: "fact".into(),
            chain: vec![link("agent")],
            ..Note::default()
        });
        put(1, 4, 2, vec![], &note);
        // One whose last entry is missing, which then waits.
        let removed = Payload::WriterRemoved(Removed { seat, epoch: 0 });
        put(3, 5, 1, vec![record::Id([9; 32])], &removed);

        let bed = Bed::new("names", "laptop");
        let mut file = crag_record::line::write_head(&core) + "\n";
        for entry in &lines {
            file += &String::from_utf8(crag_record::line::write(entry)).unwrap();
            file.push('\n');
        }
        let path = bed.dir.join("core.jsonl").to_string_lossy().into_owned();
        std::fs::write(&path, file).unwrap();
        let here = bed.here();
        let mut said = here.verify(std::slice::from_ref(&path)).unwrap().0;
        said += &here.import(&[path]).unwrap();
        let conn = bed.conn();
        let n = cores::with_id(&conn, &core).unwrap().unwrap();
        said += &writers_text(&conn, n).unwrap();
        let id: i64 = conn
            .query_row("SELECT MAX(id) FROM insights", [], |r| r.get(0))
            .unwrap();
        said += &note_text(&conn, &bed.install, id).unwrap();
        assert!(said.contains("a removal waits"), "{said}");
        for c in said.chars() {
            assert!(c == '\n' || !c.is_control(), "{said:?}");
            assert!(c != '\u{202e}', "{said:?}");
        }
        for line in said.lines() {
            assert!(!line.starts_with("Every signature"), "{said}");
        }
    }

    #[test]
    fn verify_exits_with_1_for_damage_another_core_and_what_is_missing() {
        let bed = Bed::new("verify", "laptop");
        bed.save("s", "the first");
        bed.save("s", "the second");
        let here = bed.here();
        let (said, code) = here.verify(&args("personal")).unwrap();
        let id = bed.id("personal");
        assert_eq!(
            said,
            format!(
                "personal {}: 4 entries by 1 writer. Every signature, link and word verifies.\n  \
                 2 notes were signed after they were saved (2 at migration): the signature proves \
                 only that\n  the signing machine held them then, and their order on a subject was \
                 worked out from their\n  dates.\n",
                id.short()
            )
        );
        assert_eq!(code, 0);
        assert_eq!(here.verify(&[]).unwrap(), (said.clone(), 0));
        assert_eq!(here.verify(&args(&format!("--core {id}"))).unwrap().1, 0);
        let other = "07".repeat(32);
        assert!(why(here.verify(&args(&format!("--core {other}")))).contains("does not have"));
        let named = args(&format!("personal --core {other}"));
        assert!(why(here.verify(&named)).ends_with(&format!("not {other}")));
        assert!(why(here.verify(&args("nothing"))).contains("no core on this machine and no file"));

        here.make(&args("acme/backend")).unwrap();
        let sql = "UPDATE cores SET id = NULL WHERE name = 'acme/backend'";
        bed.conn().execute(sql, []).unwrap();
        let named = args(&format!("acme/backend --core {other}"));
        assert!(why(here.verify(&named)).contains("no core with an id yet, not"));

        // A file, from a machine that has no ledger, and makes none.
        let file = bed.dir.join("core.jsonl").to_string_lossy().into_owned();
        here.export(&["personal".into(), file.clone()]).unwrap();
        let nobody = Bed::new("verify-nobody", "ci");
        let there = nobody.here();
        let check = |more: &str| {
            let mut all = vec![file.clone()];
            all.extend(args(more));
            there.verify(&all)
        };
        let (of_file, code) = check("--complete").unwrap();
        assert!(of_file.starts_with(&said) && of_file.contains("This file's core is"));
        assert_eq!(code, 0);
        // It is not said to be all there was: nobody can tell from a file.
        let (known, code) = check(&format!("--core {id}")).unwrap();
        assert!(known.starts_with(&said) && !known.contains("This file's core is"));
        assert!(known.contains("A file cannot show that it is all there was"));
        assert_eq!(code, 0);
        assert!(why(check(&format!("--core {other}"))).contains(&format!("not of {other}")));
        assert!(!nobody.db.exists());

        // Without the first note the second waits.
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let holed = [&lines[..3], &lines[4..]].concat().join("\n") + "\n";
        std::fs::write(&file, holed).unwrap();
        let (of_file, code) = check("").unwrap();
        assert!(of_file.contains("1 entry waits for entries this copy does not have."));
        let one_line = crag_core::words::one_line(&of_file);
        assert!(
            one_line.contains("is missing: number 2 of laptop, whose next one is here."),
            "{of_file}"
        );
        // Whoever cut the file is not told that it is well.
        assert_eq!(code, 1);
        assert_eq!(check("--complete").unwrap().1, 1);
        std::fs::write(&file, text.replace("the first", "the 1irst")).unwrap();
        assert!(why(check("")).contains("line 4: the words are not the ones signed"));

        // Damage in the ledger itself.
        bed.conn()
            .execute(
                "UPDATE record_entries SET signature = zeroblob(64) WHERE n = 3",
                [],
            )
            .unwrap();
        let (said, code) = here.verify(&args("personal")).unwrap();
        assert!(said.contains("It does not verify.\n  entry "), "{said}");
        assert_eq!(code, 1);
    }

    #[test]
    fn a_note_and_its_writers_are_shown_as_they_are() {
        let bed = Bed::new("note", "laptop");
        let here = bed.here();
        let id = bed.save("s", "the first");
        assert_eq!(
            here.note(&args("#1")).unwrap(),
            "#1 in personal\n  signed   not yet\n"
        );
        assert!(why(here.note(&args("#9"))).contains("there is no note #9"));
        bed.save("s", "the second");
        here.make(&args("acme/backend")).unwrap();
        here.verify(&[]).unwrap();
        let said = here.note(&args("2")).unwrap();
        let lines: Vec<&str> = said.lines().collect();
        let starts = [
            "#2 in personal",
            "  entry    ",
            "  saved    ",
            "  signed   ",
            "  for      ana (its own word)",
            "  by       laptop, owner, key ",
            "  says     machine laptop (its own word)",
            "  over     #1",
            "  counts   yes",
        ];
        assert_eq!(lines.len(), starts.len(), "{said}");
        for (line, start) in lines.iter().zip(starts) {
            assert!(line.starts_with(start), "{line}");
        }
        assert!(lines[3].ends_with("which proves only that laptop held it then"));

        let deleted = here.delete_note(&[format!("#{id}")]).unwrap();
        assert_eq!(
            deleted,
            "#1 is deleted: its words are gone. Its signed header stays, so the record still \
             verifies.\nThis machine's session records may still quote it.\n"
        );
        let said = here.note(&args("#1")).unwrap();
        assert!(
            said.contains("\n  words    erased: deleted by laptop on "),
            "{said}"
        );
        assert!(why(here.delete_note(&args("#1"))).contains("no words here any more"));

        let said = here.writers(&args("personal")).unwrap();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines[0], format!("personal {}", bed.id("personal").short()));
        assert!(lines[1].starts_with("  laptop    owner   "), "{said}");
        assert!(lines[1].contains("   5 entries, last "), "{said}");
        assert_eq!(
            lines[2],
            "            says it is person ana, machine laptop"
        );
        assert_eq!(lines.len(), 4, "{said}");
    }

    /// What somebody does who is asked what an agent knew, and what whoever gets the
    /// answer does with it.
    #[test]
    fn a_note_is_shown_to_somebody_else_by_commands() {
        let ana = Bed::new("prove", "laptop");
        let server = ana.dir.join("server");
        std::fs::create_dir_all(&server).unwrap();
        let db = server.join("cores.db");
        let url = crate::serve::for_test_with_list(
            &db,
            "",
            std::sync::Arc::new(crate::serve::Nearby::default()),
        );
        let all = |words: &[&str]| -> Vec<String> { words.iter().map(|w| w.to_string()).collect() };
        ana.here().make(&args("acme/backend")).unwrap();
        ana.save("refunds", "Refunds within 30 days.");
        let refused = why(ana.here().prove(&args("#1")));
        assert!(refused.contains("which is not shared"), "{refused}");
        ana.here().move_notes(&args("acme/backend #1")).unwrap();
        let share = [
            "acme/backend",
            "--server",
            &url,
            "--admin-token",
            crate::serve::ADMIN,
        ];
        ana.here().share(&all(&share)).unwrap();
        // It is on the list a moment after it was sent.
        let page = (0..20).find_map(|_| ana.here().prove(&args("#1")).ok());
        let page = page.expect("it is on the list");
        assert!(page.contains("    Refunds within 30 days.\n"), "{page}");
        let (said, code) = ana.here().verify(&args("acme/backend")).unwrap();
        assert!(said.contains("No witness has countersigned that list"));
        assert_eq!(code, 0, "{said}");

        // Somebody else, with crag and nothing of ana's.
        let ben = Bed::new("proven", "desktop");
        let file = ben.dir.join("refund.txt");
        let to = file.to_str().unwrap();
        let said = ana.here().prove(&all(&["#1", to])).unwrap();
        assert!(
            said.starts_with(&format!("#1 is in {to}, with the proof.")),
            "{said}"
        );
        let (said, code) = ben.here().verify(&all(&[to])).unwrap();
        assert!(said.starts_with("This proof holds."), "{said}");
        assert_eq!(code, 0);
        assert!(!ben.db.exists(), "checking makes no ledger");
        let other = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, other.replace("30 days", "90 days")).unwrap();
        assert_eq!(ben.here().verify(&all(&[to])).unwrap().1, 1);
        let cut = other.len() / 2;
        std::fs::write(&file, &other[..other.len() - 60]).unwrap();
        let refused = why(ben.here().verify(&all(&[to])));
        assert!(
            refused.contains("the proof is cut short"),
            "{cut} {refused}"
        );

        // The whole core as it was at the end of a day.
        let file = ben.dir.join("then.jsonl");
        let to = file.to_str().unwrap();
        let shape = ["acme/backend", to, "--at", "2099-01-31"];
        let said = ana.here().export(&all(&shape)).unwrap();
        assert!(said.contains(&format!("`crag core verify {to}`")), "{said}");
        assert!(file.with_file_name("then.jsonl.proof").is_file());
        let (said, code) = ben.here().verify(&all(&[to])).unwrap();
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(said.contains("was on a public list by"), "{said}");
        assert_eq!(code, 0);
        let refused = why(ana
            .here()
            .export(&all(&["acme/backend", "--at", "2099-01-31"])));
        assert!(refused.contains("name a file"), "{refused}");
        for bad in ["soon", "2099-02-31"] {
            let refused = why(ana.here().export(&all(&["acme/backend", to, "--at", bad])));
            assert!(refused.contains("is no date"), "{refused}");
        }
        let refused = why(ana
            .here()
            .export(&all(&["acme/backend", to, "--at", "2001-01-01"])));
        assert!(refused.contains("nothing shows"), "{refused}");
        assert_eq!(
            ben.here().verify(&all(&[to])).unwrap().1,
            0,
            "it is as it was"
        );
        // An entry that the proof beside it says nothing of.
        let proofs = file.with_file_name("then.jsonl.proof");
        let first = std::fs::read_to_string(&proofs).unwrap();
        let first = first.lines().next().unwrap().to_string();
        std::fs::write(&proofs, first + "\n").unwrap();
        let (said, code) = ben.here().verify(&all(&[to])).unwrap();
        assert!(code == 1 && said.contains("have no proof"), "{said}");

        let said = ana.here().take_list(&args("acme/backend")).unwrap();
        let start = "The public list of acme/backend's server is\n  127.0.0.1:";
        assert!(said.starts_with(start), "{said}");
        assert!(said.contains("No witness countersigns it."), "{said}");
    }

    /// Every command for a shared core, with what each prints.
    #[test]
    fn a_core_is_shared_and_left_by_commands() {
        let ana = Bed::new("share", "laptop");
        let url = crate::serve::for_test(&ana.dir.join("cores.db"));
        let all = |words: &[&str]| -> Vec<String> { words.iter().map(|w| w.to_string()).collect() };
        let at = ["--server", &url, "--admin-token", crate::serve::ADMIN];
        let share = |name: &str| ana.here().share(&all(&[&[name], &at[..]].concat()));
        assert!(why(share("backend")).contains("is named owner/name, for example acme/backend"));
        assert_eq!(cores::find(&ana.conn(), "backend").unwrap(), None);
        // Whoever is refused is left with nothing they did not have.
        let refused = |at: &[&str]| {
            let shared = ana.here().share(&all(&[&["acme/other"], at].concat()));
            assert!(shared.is_err());
            assert_eq!(cores::find(&ana.conn(), "acme/other").unwrap(), None);
        };
        let left = "SELECT (SELECT COUNT(*) FROM record_entries) + (SELECT COUNT(*) FROM cores)";
        let left = || -> i64 { ana.conn().query_row(left, [], |r| r.get(0)).unwrap() };
        let before = left();
        refused(&[]);
        refused(&["--server", &url, "--admin-token", "not the one"]);
        refused(&["--server", "no address", "--admin-token", "x"]);
        assert_eq!(left(), before);
        ana.here().make(&args("acme/backend")).unwrap();
        refused(&["--server", &url, "--admin-token", "not the one"]);
        let wrong = [
            "acme/backend",
            "--server",
            &url,
            "--admin-token",
            "not the one",
        ];
        assert!(ana.here().share(&all(&wrong)).is_err());
        let there = cores::find(&ana.conn(), "acme/backend").unwrap();
        assert!(there.is_some(), "it was there before");
        ana.save("s", "the first");
        ana.here().move_notes(&args("acme/backend #1")).unwrap();
        assert_eq!(
            share("acme/backend").unwrap(),
            format!(
                "acme/backend is shared through {url}: 3 entries sent, sealed with a key the \
                 server never sees.\n`crag core invite acme/backend --label <who>` lets another \
                 machine or person in.\n"
            )
        );
        assert!(why(ana.here().invite(&args("acme/backend"))).contains("--label <who>"));
        let line = |label: &str| {
            let invite = args(&format!("acme/backend --label {label}"));
            ana.here().invite(&invite).unwrap()
        };

        // Somebody else has a core of that name, and notes that wait for one.
        let ben = Bed::new("join", "desktop");
        let nothing = "No core on this machine is shared.\n".to_string();
        assert_eq!(ben.here().sync(&[]).unwrap(), (nothing, 0));
        ben.here().make(&args("acme/backend")).unwrap();
        for (id, story) in [(1, "one"), (2, "two")] {
            assert_eq!(ben.save("s", story), id);
        }
        let id = ana.id("acme/backend");
        let wanted = "UPDATE note_origin SET wanted = 'acme/backend', wanted_id = ?2
                       WHERE note_id = ?1";
        let (this, none) = (Some(id.0), None::<[u8; 32]>);
        ben.conn()
            .execute(wanted, rusqlite::params![1, this])
            .unwrap();
        ben.conn()
            .execute(wanted, rusqlite::params![2, none])
            .unwrap();
        let name = format!("acme/backend~{}", &id.to_string()[..4]);
        let invited = line("desktop");
        assert_eq!(
            ben.here().join(&args(&invited)).unwrap(),
            format!(
                "This machine is in {name} as desktop: 4 entries came, 1 of them notes.\n\
                 `crag core use {name}` makes a repository save there.\n\
                 1 note waited for it here and is in it now: #1\n\
                 1 note waits for a core named acme/backend, and nothing says it is this one. To \
                 put them in it:\ncrag core move {name} #2\n"
            )
        );
        assert_eq!(
            ana.here().sync(&args("acme/backend")).unwrap(),
            (
                "acme/backend: 3 entries came (1 new note), 0 sent. The core has a new key.\n\
                 \x20 desktop is on the team now, and can open every note.\n"
                    .into(),
                0
            )
        );
        ana.here().delete_note(&args("#1")).unwrap();
        assert_eq!(
            ana.here().sync(&[]).unwrap().0,
            "acme/backend: 0 entries came, 1 sent. The server dropped the words of 1 deleted \
             note.\n"
        );
        let tower = Bed::new("third", "tower");
        tower.here().join(&args(&line("tower"))).unwrap();

        // A key for a check, which nobody can write with.
        let key = |label: &str| ana.here().read_key("acme/backend", label);
        let (line, what_to_do) = key("github").unwrap();
        assert!(line.starts_with("crag-check-key:") && line.lines().count() == 1);
        assert_eq!(
            what_to_do,
            "This key reads acme/backend and can do nothing else. Save the line below as the \
             secret CRAG_CHECK_KEY of your repository on GitHub, and nowhere else. Whoever has it \
             can read every note in acme/backend.\n\
             To take it back: crag core remove-member acme/backend github\n\n"
        );
        assert!(why(tower.here().join(&args(&line))).contains("that is not a crag core invite"));
        let taken = "acme/backend has a key or a member called github already, and a key is shown \
                     only once. Give this one another name with --label, or take that one back \
                     first with crag core remove-member acme/backend github";
        assert_eq!(why(key("github")), taken);
        assert!(why(key("tower")).contains("called tower already"));
        assert!(key("shop").is_ok());
        assert_eq!(
            ana.here()
                .remove_member(&args("acme/backend github"))
                .unwrap(),
            "github is out of acme/backend. It could only read, and now it reads nothing more: \
             the core has a new key that only the members who stay receive.\n"
        );
        ben.here().sync(&[]).unwrap();
        tower.here().sync(&[]).unwrap();

        // A removal, up to an entry that is named.
        let last = ben.here().note(&args("#1")).unwrap();
        let last = last
            .lines()
            .find_map(|l| l.strip_prefix("  entry    "))
            .unwrap();
        let end = |more: &str| {
            let words = args(&format!("acme/backend desktop {more}"));
            ana.here().remove_member(&words)
        };
        assert!(why(end("--last zz")).contains("acme/backend has no entry zz"));
        // What somebody asked for hangs on their seat, and deleting the note ends it only
        // for whoever asked.
        let three = tower.save("t", "the third");
        tower
            .here()
            .move_notes(&args(&format!("acme/backend #{three}")))
            .unwrap();
        tower.here().sync(&[]).unwrap();
        ben.here().sync(&[]).unwrap();
        let there = "SELECT id FROM insights WHERE content = 'the third'";
        let there: i64 = ben.conn().query_row(there, [], |r| r.get(0)).unwrap();
        let ask = record::NewAsk {
            note: there,
            first: true,
            how: Some("typed"),
            harness: None,
            session: None,
            message: None,
        };
        record::ask(&ben.conn(), &ben.install, &ask).unwrap();
        ben.here().sync(&[]).unwrap();
        tower.here().sync(&[]).unwrap();
        let deleted = tower.here().delete_note(&[three.to_string()]).unwrap();
        let still =
            "ana (desktop) still asks to be asked first about its files. Only they can end that.\n";
        assert!(deleted.ends_with(still), "{deleted}");
        tower.here().sync(&[]).unwrap();
        ana.here().sync(&[]).unwrap();
        ben.here().sync(&[]).unwrap();
        assert_eq!(
            end(&format!("--last {}", &last[..8])).unwrap(),
            "desktop is out of acme/backend. What desktop signs from now on does not count, and \
             the core has a new key that only the members who stay receive. What desktop has \
             already stays there.\ndesktop asked to be asked first about 1 note. No pull request \
             waits for desktop any more. If the same person writes from another computer now, put \
             its name beside desktop under writers in .crag/check.toml, and it does again. \
             Otherwise somebody under stand_in there can answer.\n"
        );
        let (said, code) = ben.here().sync(&[]).unwrap();
        assert!(said.starts_with(&format!(
            "{name}: this machine is not a member of {name} any"
        )));
        assert_eq!(code, 1);
        assert_eq!(
            tower.here().sync(&[]).unwrap(),
            (
                "acme/backend: 1 entry came, 0 sent. The core has a new key.\n  desktop is off \
                 the team, and cannot open what is saved from now on.\n"
                    .into(),
                0
            )
        );
        assert_eq!(
            ana.here().restore(&args("acme/backend")).unwrap(),
            "The server of acme/backend has dropped no words that this machine has and nobody \
             deleted.\n"
        );
        let log = ana.here().log(&args("acme/backend")).unwrap();
        let says: Vec<&str> = log.lines().map(|line| line[18..].trim_start()).collect();
        assert_eq!(says[0], "laptop               created");
        assert_eq!(says[2], "laptop               invited desktop");
        assert!(says.contains(&"laptop               read key made github"));
        assert!(says.contains(&"laptop               removed github"));
        assert_eq!(says.last(), Some(&"laptop               key changed 4"));
        assert!(why(tower.here().log(&args("acme/backend"))).contains("only an owner of"));
        assert_eq!(
            ana.here()
                .delete(&args("acme/backend --yes"), None)
                .unwrap(),
            "acme/backend is deleted on its server, and no copy of it syncs any more. Its notes \
             stay on this machine, and on every other one that had them.\n"
        );
        let (said, code) = ana.here().sync(&args("acme/backend")).unwrap();
        assert!(said.starts_with("acme/backend: acme/backend is not shared from this machine"));
        assert_eq!(code, 1);
    }

    #[test]
    fn what_a_sync_left_out_is_said_with_why() {
        let mut done = Synced {
            pulled: 1234,
            notes: 2,
            deletions: 1,
            waiting: 1,
            pushed: 1,
            ..Synced::default()
        };
        let from = ("9f3e0c11".to_string(), "does not open".to_string());
        done.unread.insert(from, 2);
        done.unsent.insert("the words of #12 were changed".into());
        done.new_keys = 1;
        done.team.left.push("Josh".into());
        assert_eq!(
            synced_text("acme/backend", &done),
            "acme/backend: 1,234 entries came (2 new notes, 1 deletion), 1 sent. The core has a \
             new key.\n\
             \x20 Josh is off the team, and cannot open what is saved from now on.\n\
             \x20 1 entry waits for entries this copy does not have.\n\
             \x20 2 entries from 9f3e0c11 left out: does not open.\n\
             \x20 Not sent: the words of #12 were changed.\n"
        );
    }

    #[test]
    fn what_is_deleted_moved_or_used_twice_is_said_as_it_is() {
        let deleted = |core: &str, owed: Option<&str>| record::Deleted {
            core: core.into(),
            signed: true,
            stands_again: vec![9],
            owed: owed.map(String::from),
            left: vec![],
        };
        assert_eq!(
            deleted_text(12, &deleted("acme/backend", None)),
            "#12 is deleted: its words are gone here, and go from every copy of acme/backend when \
             it syncs. Its signed header stays, so the record still verifies.\n\
             #9 stands again: #12 had replaced it.\n\
             This machine's session records may still quote it.\n"
        );
        let left = record::Deleted {
            left: vec!["acme/old".into()],
            stands_again: vec![],
            ..deleted("personal", None)
        };
        assert_eq!(
            deleted_text(12, &left),
            "#12 is deleted: its words are gone. Its signed header stays, so the record still \
             verifies.\n\
             It had been moved out of acme/old, where this machine may not write: whoever else \
             has acme/old keeps the words there.\n\
             This machine's session records may still quote it.\n"
        );
        let text = deleted_text(12, &deleted("acme/backend", Some("the key is lost")));
        assert!(text.starts_with(
            "#12 is deleted: its words are gone here. The others in acme/backend keep them until \
             this machine can sign the deletion: the key is lost.\n"
        ));

        let moved = |from: &str, left: Option<&str>| record::Moved {
            from: from.into(),
            to: "acme/backend".into(),
            left: left.map(String::from),
            stands_again: Vec::new(),
            asks_left: Vec::new(),
        };
        let replaced = |by: record::Moved, again: &[i64]| record::Moved {
            stands_again: again.to_vec(),
            ..by
        };
        let all = [
            // Nobody but this machine has that one, and here nothing changes.
            (1, replaced(moved("personal", None), &[5])),
            (2, replaced(moved("acme/old", None), &[8, 9])),
            (3, moved("acme/theirs", Some("its key is not in it"))),
            (4, moved("acme/old", None)),
        ];
        assert_eq!(
            moved_text(&all),
            "#1 #2 #3 #4 are now in acme/backend.\n\
             #2 #4 are gone from acme/old, for everyone who has it once it syncs.\n\
             #8 stands again in acme/old, for everyone but this machine: #2 had replaced it.\n\
             #9 stands again in acme/old, for everyone but this machine: #2 had replaced it.\n\
             #3 stays in acme/theirs for everybody else: its key is not in it.\n"
        );

        let theirs = record::Moved {
            asks_left: vec!["emily".into()],
            ..moved("acme/old", None)
        };
        let says = moved_text(&[(12, theirs)]);
        assert!(
            says.contains("emily asks to be asked first about #12. That stays in acme/old"),
            "{says}"
        );

        let twice = |is_elsewhere, is_invite, seq| Twice {
            key: "9f3e0c11".into(),
            seq,
            is_elsewhere,
            is_invite,
            since: Some("c02d77ab".into()),
        };
        assert_eq!(
            twice_text(&twice(false, false, 41)),
            "signed two different entries numbered 41 with 9f3e0c11: the machine was restored from \
             a backup, its ledger was copied, or its key was taken. Both are kept, and that alone \
             keeps neither from counting. It has signed with c02d77ab since."
        );
        assert_eq!(
            twice_text(&twice(true, false, 41)),
            "entries from number 41 on were signed with this machine's key 9f3e0c11 but not by this \
             ledger: it was restored from a backup, or the key is in use elsewhere. It signs with \
             c02d77ab from now on."
        );
        let invite = twice_text(&twice(false, true, 0));
        assert!(
            invite.starts_with("this invite was used twice."),
            "{invite}"
        );
    }
}
