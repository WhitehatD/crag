//! `crag forget`: erasing a session or a folder from the record
//! ([`crag_core::forget`]). It shows what it found, and erases it only after a yes.

use crate::harness::Harness;
use anyhow::{bail, ensure, Context, Result};
use crag_core::clock::local_minute;
use crag_core::forget::{self, Done, Found, Seen, What};
use crag_core::keep::Folder;
use crag_core::paths::slash;
use crag_core::record::Install;
use crag_core::words::{many, plural, printable};
use rusqlite::Connection;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
crag forget: erase what crag recorded, from this computer

USAGE:
    crag forget                      The last sessions on record
    crag forget last                 Erase the last one
    crag forget session <number>     Erase one. How its number begins is enough
    crag forget folder <folder>      Erase everything about a folder
        --notes                      Also the notes that were saved there. From a shared
                                     core they go on every computer that has it
        --yes                        Do not ask

It shows what it found and asks before it erases. What you typed, the answers, and
every command with what it printed go, from the tables, the search index and the
file itself. Nothing more is recorded of a session that was forgotten.

The ledger is written anew for this. That takes about three seconds for 100 MB, and
for that time up to three times its size of free disk space. Agents wait for it.
";

/// How many sessions `crag forget` shows.
const SHOWN: usize = 10;

/// What a command works on.
pub struct Here<'a> {
    pub folder: PathBuf,
    /// Where the agents keep their own transcripts.
    pub home: PathBuf,
    /// crag's own folder.
    pub crag_home: PathBuf,
    /// Where a hook keeps payloads it could not read.
    pub captures: PathBuf,
    pub db: PathBuf,
    pub install: &'a Install,
}

/// Runs one command. `person` is who can answer a question, when somebody is there.
/// Returns the exit code: 1 when nothing was erased because nobody said yes.
pub fn command(
    args: &[String],
    here: &Here,
    person: Option<&mut dyn BufRead>,
    out: &mut dyn Write,
) -> Result<i32> {
    let (mut words, mut with_notes, mut yes) = (Vec::new(), false, false);
    for arg in args {
        match arg.as_str() {
            "--notes" => with_notes = true,
            "--yes" => yes = true,
            flag if flag.starts_with("--") => bail!("unknown argument {flag:?}\n\n{USAGE}"),
            word => words.push(word),
        }
    }
    ensure!(
        here.db.exists(),
        "there is no ledger at {}, so nothing is on record",
        slash(&here.db)
    );
    let conn = Connection::open(&here.db)
        .with_context(|| format!("opening the ledger at {}", slash(&here.db)))?;
    // A daemon can be writing, and another forget takes a while.
    conn.busy_timeout(std::time::Duration::from_secs(120))?;
    crag_core::store::schema::ensure(&conn)?;
    if forget::is_owed(&conn)? {
        if let Some(why) = forget::finish(&conn)? {
            write!(out, "{}", not_finished(&why))?;
        } else {
            writeln!(out, "An earlier forget was not finished. It is now.\n")?;
        }
    }
    let what = match words[..] {
        [] => {
            write!(out, "{}", last_text(&forget::sessions(&conn, SHOWN)?))?;
            return Ok(0);
        }
        ["last"] => match forget::sessions(&conn, 1)?.pop().and_then(|last| last.id) {
            Some(id) => What::Session(id),
            None => bail!("no session is on record"),
        },
        ["session", id] => What::Session(forget::session_named(&conn, id)?),
        ["folder", folder] => What::Folder(named(&here.folder.join(folder))),
        _ => bail!("crag forget does not know {:?}\n\n{USAGE}", words.join(" ")),
    };

    let found = forget::look(&conn, &here.crag_home, &what)?;
    if found.is_empty() {
        writeln!(out, "Nothing about {} is on record.", name_of(&what))?;
        return Ok(0);
    }
    write!(out, "{}", found_text(&what, &found, with_notes))?;
    if !yes && !says_yes(person, out)? {
        return Ok(1);
    }
    let done = forget::forget(&conn, here.install, &here.crag_home, &what, with_notes)?;
    for line in crate::core_cmd::started_again(&conn) {
        writeln!(out, "{line}")?;
    }
    clean_beside(here);
    write!(out, "{}", done_text(&what, &done))?;
    write!(out, "{}", elsewhere_text(here, &found))?;
    Ok(0)
}

/// A folder by its name. One that is gone can still be on record.
fn named(path: &Path) -> Folder {
    Folder::at(path).unwrap_or_else(|_| Folder {
        path: slash(std::path::absolute(path).unwrap_or_else(|_| path.into())),
        link: None,
    })
}

fn says_yes(person: Option<&mut dyn BufRead>, out: &mut dyn Write) -> Result<bool> {
    let Some(person) = person else {
        writeln!(
            out,
            "\nNothing was erased, because nobody is here to ask. An agent asks the person first.\n\
             The same command with --yes erases it."
        )?;
        return Ok(false);
    };
    write!(out, "\nThis cannot be undone. Type yes to erase it: ")?;
    out.flush()?;
    let mut line = String::new();
    person.read_line(&mut line)?;
    let is_yes = line.trim().eq_ignore_ascii_case("yes");
    if is_yes {
        writeln!(out, "\nErasing. A large ledger takes a minute or more.")?;
    } else {
        writeln!(out, "\nNothing was erased.")?;
    }
    out.flush()?;
    Ok(is_yes)
}

/// What crag keeps beside the ledger that can hold something of a session: payloads
/// it could not read, and the log of a daemon of an earlier version, which had the
/// beginning of every prompt. Neither says whose it is, so all of it goes.
fn clean_beside(here: &Here) {
    for capture in std::fs::read_dir(&here.captures)
        .into_iter()
        .flatten()
        .flatten()
    {
        if capture.path().extension().is_some_and(|x| x == "json") {
            let _ = std::fs::remove_file(capture.path());
        }
    }
    let log = here.crag_home.join("logs").join("daemon.log");
    if log.exists() {
        // The daemon goes on writing to the same file.
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(log);
    }
}

// --- What a person reads

fn agent_name(agent: Option<&str>) -> String {
    let known = agent.and_then(Harness::parse).map(|h| h.dialect().display);
    let name = known.or(agent).unwrap_or("an agent without a name");
    printable(name)
}

/// How much of a session's number is shown. It is enough to name it by. When two
/// begin the same, both are said in full.
fn short(id: &str) -> &str {
    id.char_indices().nth(8).map_or(id, |(at, _)| &id[..at])
}

fn name_of(what: &What) -> String {
    match what {
        What::Session(id) => format!("session {}", printable(short(id))),
        What::Folder(folder) => folder.path.clone(),
    }
}

fn session_line(seen: &Seen) -> String {
    let id = seen.id.as_deref().map_or("no number", short);
    format!(
        "  {:<10} {:<16} {}  {:>6}  {}\n",
        printable(id),
        agent_name(seen.agent.as_deref()),
        local_minute(&seen.last),
        crag_core::words::grouped(seen.count),
        printable(&seen.folder)
    )
}

const COLUMNS: &str = "  number     agent            last used         things  folder\n";

fn last_text(sessions: &[Seen]) -> String {
    if sessions.is_empty() {
        return "No session is on record.\n".into();
    }
    let mut out = String::from("The last sessions on record:\n\n");
    out += COLUMNS;
    for seen in sessions {
        out += &session_line(seen);
    }
    out += "\nErase the last one:   crag forget last\n\
            Erase another one:    crag forget session <number>\n\
            Erase a folder:       crag forget folder <folder>\n";
    out
}

fn found_text(what: &What, found: &Found, with_notes: bool) -> String {
    let mut out = match what {
        What::Session(_) => String::from("This is on record of the session:\n\n"),
        What::Folder(folder) => format!("This is on record about {}:\n\n", folder.path),
    };
    if !found.sessions.is_empty() {
        out += COLUMNS;
        for seen in found.sessions.iter().take(SHOWN) {
            out += &session_line(seen);
        }
        if let Some(more) = found.sessions.len().checked_sub(SHOWN).filter(|n| *n > 0) {
            out += &format!("  and {} more\n", plural(more, "session"));
        }
        out += &format!(
            "\n  {} you typed, {}, {} and what {} printed\n",
            many(found.typed, "thing"),
            many(found.answers, "answer"),
            many(found.calls, "tool call"),
            if found.calls == 1 { "it" } else { "they" }
        );
    } else {
        out += "  when it began, and nothing that was said\n";
    }
    if found.elsewhere > 0 {
        out += &format!(
            "  {} of these came from other folders: calls that went into this one, with the rest\n  \
             of their turn, and what sessions did after they were used in it\n",
            crag_core::words::grouped(found.elsewhere)
        );
    }
    if found.notes.is_empty() {
        return out;
    }
    let is = |n: usize| if n == 1 { "was" } else { "were" };
    let n = found.notes.len();
    out += &format!("\n{} {} saved there:\n", plural(n, "note"), is(n));
    for note in found.notes.iter().take(20) {
        out += &format!("  #{} {}\n", note.id, printable(&note.says));
    }
    if n > 20 {
        out += &format!("  and {} more\n", n - 20);
    }
    out += match (with_notes, n) {
        (true, 1) => "It is erased as well.\n",
        (true, _) => "They are erased as well.\n",
        (false, 1) => {
            "It stays, since an agent kept it on purpose. With --notes it is erased too.\n"
        }
        (false, _) => {
            "They stay, since an agent kept them on purpose. With --notes they are erased too.\n"
        }
    };
    let mut shared: Vec<&str> = found
        .notes
        .iter()
        .filter_map(|n| n.shared.as_deref())
        .collect();
    shared.sort_unstable();
    shared.dedup();
    if with_notes && !shared.is_empty() {
        out += &format!(
            "Some are in {}, which others have. They lose the words too, at their next sync.\n",
            shared
                .iter()
                .map(|name| printable(name))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    out
}

fn done_text(what: &What, done: &Done) -> String {
    let mut out = match &done.left {
        None => format!(
            "\nErased. Nothing of {} is in the ledger or in its files any more.\n",
            name_of(what)
        ),
        Some(why) => format!("\nErased from the ledger.\n{}", not_finished(why)),
    };
    match what {
        What::Session(_) => {
            out += "Nothing more of the session is recorded, even if it is still open.\n"
        }
        What::Folder(folder) => {
            out += &format!(
                "crag goes on recording there. To end that: crag keep-out add \"{}\"\n",
                folder.path
            )
        }
    }
    if !done.notes.is_empty() {
        out += &format!(
            "The words of {} are gone.\n",
            plural(done.notes.len(), "note")
        );
    }
    for (id, deleted) in &done.notes {
        if !deleted.stands_again.is_empty() {
            let ids: Vec<String> = deleted
                .stands_again
                .iter()
                .map(|id| format!("#{id}"))
                .collect();
            out += &format!(
                "  #{id} had replaced {}, which counts again\n",
                ids.join(", ")
            );
        }
        if let Some(why) = &deleted.owed {
            out += &format!("  #{id}: others keep the words until this can be signed: {why}\n");
        }
    }
    out
}

/// What `crag status` and `crag forget` say while a forget is not finished.
pub fn not_finished(why: &str) -> String {
    format!(
        "The words can still be in unused parts of its file: {why}.\n\
         Run `crag forget` again to finish it.\n"
    )
}

/// What crag cannot reach, and where the agents keep their own copy of a session.
fn elsewhere_text(here: &Here, found: &Found) -> String {
    let mut out = String::from(
        "\ncrag cannot reach what is not its own: the agent's own history, backups you made, and\n\
         what the agent sent to its AI company.\n",
    );
    let mut copies: Vec<String> = Vec::new();
    for h in Harness::ALL {
        let ids: Vec<&str> = found
            .sessions
            .iter()
            .filter(|s| s.agent.as_deref() == Some(h.name()))
            .filter_map(|s| s.id.as_deref())
            .filter(|id| id.len() >= 8)
            .collect();
        if ids.is_empty() {
            continue;
        }
        for file in crate::harness::transcripts(h, &here.home) {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if ids.iter().any(|id| name.contains(id)) {
                copies.push(format!("  {}: {}\n", h.dialect().display, slash(&file)));
            }
        }
    }
    if !copies.is_empty() {
        out += "The agent's own history of it, which you can delete:\n";
        out.extend(copies.iter().take(SHOWN).map(String::as_str));
        if copies.len() > SHOWN {
            out += &format!("  and {} more\n", copies.len() - SHOWN);
        }
    }
    out
}

/// The line of `crag status` about a forget that is not finished. Nothing when
/// there is none.
pub fn status(conn: &Connection) -> String {
    match forget::is_owed(conn) {
        Ok(true) => "forget    not finished: erased words can still be in unused parts of the \
                     ledger's file. `crag forget` finishes it\n"
            .into(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_core::keep::{self, Moment};
    use crag_core::observe::{self, Observation, Seen as Kind};

    struct Bed {
        dir: PathBuf,
        install: Install,
    }

    impl Drop for Bed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Bed {
        fn new(name: &str) -> Bed {
            let dir =
                std::env::temp_dir().join(format!("crag-forget-cmd-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join(".crag/logs")).unwrap();
            Bed {
                install: Install {
                    given: Some("01".repeat(32)),
                    ..Install::default()
                },
                dir,
            }
        }

        fn here(&self) -> Here<'_> {
            Here {
                folder: self.dir.clone(),
                home: self.dir.clone(),
                crag_home: self.dir.join(".crag"),
                captures: self.dir.join(".crag/captures"),
                db: self.dir.join(".crag/engine.db"),
                install: &self.install,
            }
        }

        fn conn(&self) -> Connection {
            let conn = Connection::open(self.here().db).unwrap();
            crag_core::store::schema::ensure(&conn).unwrap();
            conn
        }

        fn see(&self, session: &str, folder: &str, seen: Kind, text: &str) {
            let o = Observation {
                folder: folder.into(),
                project: None,
                harness: Some("claude-code".into()),
                session_id: Some(session.into()),
                seen,
                tool: (seen == Kind::Tool).then(|| "Bash".into()),
                subject: None,
                text: text.into(),
                said_by: None,
            };
            observe::record(&self.conn(), &o).unwrap();
        }

        /// The exit code and what was printed, with `answer` typed when somebody is
        /// there.
        fn run(&self, words: &[&str], answer: Option<&str>) -> (i32, String) {
            let args: Vec<String> = words.iter().map(|w| w.to_string()).collect();
            let mut out = Vec::new();
            let mut input = answer.map(|a| std::io::Cursor::new(a.to_string()));
            let person = input.as_mut().map(|i| i as &mut dyn BufRead);
            let code = command(&args, &self.here(), person, &mut out).unwrap();
            (code, String::from_utf8(out).unwrap())
        }

        fn why(&self, words: &[&str]) -> String {
            let args: Vec<String> = words.iter().map(|w| w.to_string()).collect();
            let done = command(&args, &self.here(), None, &mut Vec::new());
            done.unwrap_err().to_string()
        }

        fn count(&self) -> i64 {
            self.conn()
                .query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
                .unwrap()
        }
    }

    const ONE: &str = "9f1c2a3b-0000-4000-8000-000000000001";
    const TWO: &str = "77aa2a3b-0000-4000-8000-000000000002";

    #[test]
    fn a_session_is_shown_and_goes_only_after_a_yes() {
        let bed = Bed::new("session");
        assert!(bed.why(&[]).starts_with("there is no ledger at "));
        drop(bed.conn());
        assert_eq!(bed.run(&[], None), (0, "No session is on record.\n".into()));
        assert_eq!(bed.why(&["last"]), "no session is on record");

        bed.see(TWO, "/work", Kind::Message, "hello");
        bed.see(
            ONE,
            "/clients/acme",
            Kind::Message,
            "what is the zanzibarquokka",
        );
        bed.see(ONE, "/clients/acme", Kind::Tool, "a zanzibarquokka");
        bed.see(ONE, "/clients/acme", Kind::Reply, "It is a zanzibarquokka.");
        let here = bed.here();
        std::fs::create_dir_all(&here.captures).unwrap();
        std::fs::write(here.captures.join("x.json"), "zanzibarquokka").unwrap();
        let log = here.crag_home.join("logs/daemon.log");
        std::fs::write(&log, "recall \"what is the zanzibarquokka\"").unwrap();
        let copy = bed.dir.join(format!(".claude/projects/x/{ONE}.jsonl"));
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, "{}").unwrap();

        let (code, said) = bed.run(&[], None);
        assert_eq!(code, 0);
        let lines: Vec<&str> = said.lines().collect();
        assert!(
            lines[3].starts_with("  9f1c2a3b   Claude Code      "),
            "{said}"
        );
        assert!(lines[3].ends_with("       3  /clients/acme"), "{said}");
        assert!(lines[4].starts_with("  77aa2a3b   "), "{said}");
        assert!(!said.contains("zanzibarquokka"));

        // Nobody there, an empty line and a no erase nothing.
        for (answer, says) in [
            (None, "nobody is here to ask"),
            (Some("\n"), "Nothing was erased."),
            (Some("no\n"), "Nothing was erased."),
            (Some(""), "Nothing was erased."),
        ] {
            let (code, said) = bed.run(&["last"], answer);
            assert_eq!(code, 1);
            assert!(
                said.contains("1 thing you typed, 1 answer, 1 tool call and what it"),
                "{said}"
            );
            assert!(said.contains(says), "{said}");
            assert_eq!(bed.count(), 4);
        }
        let (code, said) = bed.run(&["session", "9f1c"], Some("yes\n"));
        assert_eq!(code, 0);
        assert!(
            said.contains("Nothing of session 9f1c2a3b is in the ledger"),
            "{said}"
        );
        assert!(
            said.contains("Nothing more of the session is recorded"),
            "{said}"
        );
        let own = format!("  Claude Code: {}\n", slash(&copy));
        assert!(said.ends_with(&own), "{said}");
        assert_eq!(bed.count(), 1);
        assert_eq!(std::fs::read_dir(&here.captures).unwrap().count(), 0);
        assert_eq!(std::fs::read(&log).unwrap(), b"");
        let m = Moment {
            session: Some(ONE),
            ..Moment::default()
        };
        assert!(keep::may(&here.crag_home, &m).is_err());
        assert!(bed
            .why(&["session", "9f1c"])
            .contains("no session \"9f1c\" on record"));
        assert_eq!(status(&bed.conn()), "");
    }

    #[test]
    fn a_folder_goes_with_yes_said_ahead_and_its_notes_when_asked_for() {
        let bed = Bed::new("folder");
        let acme = slash(bed.dir.join("clients/acme"));
        bed.see(ONE, &format!("{acme}/src"), Kind::Message, "one");
        bed.see(TWO, "/work", Kind::Message, "stays");
        bed.see(TWO, "/work", Kind::Tool, &format!("{acme}/x: goes"));
        let conn = bed.conn();
        let note = crag_core::save_note(
            &conn,
            &crag_core::record::NewNote {
                story: "Acme pays in advance.",
                note_type: "decision",
                ..Default::default()
            },
        )
        .unwrap();
        crag_core::origin::record_session(&conn, note, ONE).unwrap();
        drop(conn);
        let folder = ["folder", "clients/acme"];
        let (_, said) = bed.run(&folder, None);
        let path = named(Path::new(&acme)).path;
        assert!(
            said.starts_with(&format!("This is on record about {path}:")),
            "{said}"
        );
        assert!(
            said.contains("1 of these came from other folders"),
            "{said}"
        );
        assert!(said.contains("\n1 note was saved there:\n  #1 Acme pays in advance.\nIt stays"));

        let (code, said) = bed.run(&["folder", &acme, "--notes", "--yes"], None);
        assert_eq!(code, 0);
        assert!(said.contains("It is erased as well."), "{said}");
        assert!(said.contains("The words of 1 note are gone."), "{said}");
        assert!(
            said.contains(&format!("crag keep-out add \"{path}\"")),
            "{said}"
        );
        assert_eq!(bed.count(), 1);
        let (_, said) = bed.run(&folder, None);
        assert_eq!(said, format!("Nothing about {path} is on record.\n"));

        for wrong in [
            &["folder"][..],
            &["session"],
            &["las"],
            &["last", "--all"],
            &["last", "2"],
        ] {
            assert!(bed.why(wrong).contains("USAGE"), "{wrong:?}");
        }
    }

    #[test]
    fn what_a_session_calls_itself_cannot_act_on_the_terminal() {
        let bed = Bed::new("names");
        bed.see(
            "\u{1b}[2Jevil\nsession",
            "/work\u{1b}[2J",
            Kind::Message,
            "x",
        );
        let (_, said) = bed.run(&[], None);
        assert!(!said.contains('\u{1b}'), "{said:?}");
        assert_eq!(said.lines().count(), 8, "{said}");
    }
}
