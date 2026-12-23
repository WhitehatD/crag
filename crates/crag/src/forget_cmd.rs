//! `crag forget`: erasing a session or a folder from the record
//! ([`crag_core::forget`]). It shows what it found, and erases it only after a yes.

use crate::harness::Harness;
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::clock::local_minute;
use crag_core::forget::{self, short, Done, Found, Note, Seen, What};
use crag_core::keep::{self, Folder, Rules, Why};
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
    crag forget note <number>        Erase one note
        --yes                        Do not ask

It shows what it found and asks before it erases. What you typed, the answers, and
every command with what it printed go, from the tables, the search index and the
file itself. Nothing more is recorded of a session that was forgotten. Notes stay
without --notes, and your agents still get them.

The ledger is written anew for this. That takes about three seconds for 100 MB, and
for that time up to three times its size of free disk space. What they do
meanwhile is written once it is over.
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
    // An agent can be writing, and another forget takes a while.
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
        ["note", first, ref more @ ..] => {
            let ids: Vec<&str> = std::iter::once(first).chain(more.iter().copied()).collect();
            return notes(&conn, here, &ids, yes, person, out);
        }
        _ => bail!("crag forget does not know {:?}\n\n{USAGE}", words.join(" ")),
    };
    // Before anybody is asked: what is forgotten has to be written down there first.
    if let Err(why) = keep::load(&here.crag_home).kept() {
        bail!(
            "nothing was erased. {} cannot be read: {why}. {}",
            slash(here.crag_home.join("privacy.toml")),
            keep::REPAIR
        );
    }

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
    let rules = keep::load(&here.crag_home);
    let stay = if with_notes { &[][..] } else { &found.notes };
    write!(out, "{}", done_text(&what, &found, stay, &done, &rules))?;
    write!(out, "{}", elsewhere_text(here, &found))?;
    Ok(0)
}

/// `crag forget note <number>...`
fn notes(
    conn: &Connection,
    here: &Here,
    words: &[&str],
    yes: bool,
    person: Option<&mut dyn BufRead>,
    out: &mut dyn Write,
) -> Result<i32> {
    let number = |word: &&str| {
        let digits = word.trim_start_matches('#').trim_end_matches(',');
        let how = || anyhow!("{word:?} is not the number of a note, like 12");
        digits.parse::<i64>().map_err(|_| how())
    };
    let ids = words.iter().map(number).collect::<Result<Vec<i64>>>()?;
    let found = forget::notes_numbered(conn, &ids)?;
    writeln!(out, "This is erased:")?;
    write!(out, "{}", note_lines(&found))?;
    write!(out, "{}", shared_text(&found))?;
    if !yes && !says_yes(person, out)? {
        return Ok(1);
    }
    let done = forget::forget_notes(conn, here.install, &ids)?;
    for line in crate::core_cmd::started_again(conn) {
        writeln!(out, "{line}")?;
    }
    write!(
        out,
        "{}{}",
        match &done.left {
            None => "\nErased.\n".into(),
            Some(why) => format!("\nErased from the ledger.\n{}", not_finished(why)),
        },
        deleted_text(&done)
    )?;
    Ok(0)
}

/// A folder by its name. One that is gone can still be on record.
fn named(path: &Path) -> Folder {
    Folder::at(path).unwrap_or_else(|_| {
        Folder::named(slash(
            std::path::absolute(path).unwrap_or_else(|_| path.into()),
        ))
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
        // A daemon that is still there goes on writing to the same file.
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

fn name_of(what: &What) -> String {
    match what {
        What::Session(id) => format!("session {}", printable(short(id))),
        What::Folder(folder) => folder.path.clone(),
    }
}

fn session_line(seen: &Seen) -> String {
    let id = seen.id.as_deref().map_or("no number", short);
    format!(
        "  {:<10} {:<22} {}  {:>6}  {}\n",
        printable(id),
        agent_name(seen.agent.as_deref()),
        local_minute(&seen.last),
        crag_core::words::grouped(seen.count),
        printable(&seen.folder)
    )
}

const COLUMNS: &str = "  number     agent                  last used         things  folder\n";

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
    let has_more = !found.notes.is_empty() || found.pages > 0;
    if found.sessions.is_empty() && has_more {
        out += "  nothing any more that was typed, answered or run\n";
    } else if !found.sessions.is_empty() {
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
    if found.pages > 0 {
        out += &format!(
            "  what crag read of {} there, to find the one a prompt is about. The files stay\n",
            plural(found.pages, "page")
        );
    }
    if !found.beside.is_empty() {
        out += "\nThese ran in the same folder at the same time, and nobody typed in them. They can be\n\
                helpers that the agent started. They stay, unless you erase them too:\n";
        for seen in found.beside.iter().take(SHOWN) {
            out += &session_line(seen);
        }
    }
    if found.notes.is_empty() {
        return out;
    }
    let is = |n: usize| if n == 1 { "was" } else { "were" };
    let n = found.notes.len();
    out += &format!("\n{} {} saved there:\n", plural(n, "note"), is(n));
    out += &note_lines(&found.notes);
    out += match (with_notes, n) {
        (true, 1) => "It is erased as well.\n",
        (true, _) => "They are erased as well.\n",
        (false, 1) => {
            "It stays, and your agents still get it, since one kept it on purpose. With --notes it\n\
             is erased too.\n"
        }
        (false, _) => {
            "They stay, and your agents still get them, since they were kept on purpose. With\n\
             --notes they are erased too.\n"
        }
    };
    if with_notes {
        out += &shared_text(&found.notes);
    }
    out
}

/// How many notes are shown by name.
const NOTES_SHOWN: usize = 20;

fn note_lines(notes: &[Note]) -> String {
    let shown = notes.iter().take(NOTES_SHOWN);
    let lines = shown.map(|note| format!("  #{} {}\n", note.id, printable(&note.says)));
    let mut out: String = lines.collect();
    if notes.len() > NOTES_SHOWN {
        out += &format!("  and {} more\n", notes.len() - NOTES_SHOWN);
    }
    out
}

fn shared_text(notes: &[Note]) -> String {
    let mut shared: Vec<&str> = notes.iter().filter_map(|n| n.shared.as_deref()).collect();
    shared.sort_unstable();
    shared.dedup();
    if shared.is_empty() {
        return String::new();
    }
    let names: Vec<String> = shared.iter().map(|name| printable(name)).collect();
    format!(
        "Some are in {}, which others have. They lose the words too, at their next sync.\n",
        names.join(", ")
    )
}

/// What came of it. `stay` are the notes that were left.
fn done_text(what: &What, found: &Found, stay: &[Note], done: &Done, rules: &Rules) -> String {
    let left = done.left.as_deref().map(not_finished).unwrap_or_default();
    let mut out = match (stay.len(), &done.left) {
        (0, None) => format!(
            "\nErased. Nothing of {} is in the ledger or in its files any more.\n",
            name_of(what)
        ),
        (0, Some(_)) => format!("\nErased from the ledger.\n{left}"),
        (n, _) => {
            let (what, one) = match what {
                What::Session(id) => ("session", printable(short(id))),
                What::Folder(folder) => ("folder", format!("\"{}\"", folder.path)),
            };
            format!(
                "\nErased, except {}, which your agents still get:\n{}\
                 This erases {} too:\n  crag forget {what} {one} --notes\n{left}",
                plural(n, "note"),
                note_lines(stay),
                if n == 1 { "it" } else { "them" }
            )
        }
    };
    out += &match what {
        What::Session(_) => {
            let mut unseen = found.sessions.iter().filter_map(|seen| {
                let agent = Harness::parse(seen.agent.as_deref()?)?;
                (!agent.sees_a_save()).then(|| agent.dialect().display)
            });
            let ends = unseen.next().map_or_else(String::new, |agent| {
                format!(
                    "{agent} does not tell crag which session saves a note, so close the session if \
                     it is open.\n"
                )
            });
            format!("Nothing more of the session is recorded, even if it is still open.\n{ends}")
        }
        What::Folder(folder) => {
            let path = &folder.path;
            let end = format!("To keep crag out of it: crag keep-out add \"{path}\"\n");
            match (rules.keeps_out_of(Path::new(path)), rules.runs()) {
                (Some(_), _) => {
                    "crag leaves this folder alone, so nothing new is recorded there.\n".into()
                }
                (None, Err(Why::Paused(_))) => {
                    format!("crag is paused now. After that it records in the folder again.\n{end}")
                }
                (None, Err(_)) => {
                    "crag was removed from every agent, so nothing new is recorded.\n".into()
                }
                (None, Ok(())) => format!(
                    "Sessions that were used in the folder are left alone from now on. What new ones do\n\
                     there is recorded. {end}"
                ),
            }
        }
    };
    out + &deleted_text(done)
}

/// What is to say of the notes that were erased.
fn deleted_text(done: &Done) -> String {
    let mut out = String::new();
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
    // Its output goes to a file of crag's now ([`clean_beside`]).
    let unit = here.home.join(".config/systemd/user/crag.service");
    if cfg!(target_os = "linux") && unit.exists() {
        out +=
            "An earlier version of crag wrote how your prompts begin into the log of the system.\n\
                This shows it: journalctl --user -u crag\n";
    }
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
            format!("{:#}", done.unwrap_err())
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

    /// The natural order: only the first run says that notes stay and how they go.
    #[test]
    fn notes_that_stayed_are_said_and_still_go_when_they_are_asked_for() {
        let bed = Bed::new("stayed");
        std::fs::create_dir_all(bed.dir.join("one")).unwrap();
        let one = named(&bed.dir.join("one")).path;
        let save = |session: &str, story: &str| {
            let conn = bed.conn();
            let new = crag_core::record::NewNote {
                story,
                note_type: "decision",
                ..Default::default()
            };
            let note = crag_core::save_note(&conn, &new).unwrap();
            crag_core::origin::record_session(&conn, note, session).unwrap();
            let logged = crag_core::refs::Logged {
                folder: Some(&one),
                note_id: Some(note),
                ..Default::default()
            };
            crag_core::refs::log_attempt(&conn, crag_core::refs::Attempt::Refs, &logged).unwrap();
            note
        };
        let has = |note: i64| {
            let sql = "SELECT COUNT(*) FROM insights WHERE id = ?1 AND status = 'active'";
            let left: i64 = bed.conn().query_row(sql, [note], |r| r.get(0)).unwrap();
            left == 1
        };
        for (session, folder) in [(ONE, &one), (TWO, &one)] {
            bed.see(session, folder, Kind::Message, "the pin");
        }
        let first = save(ONE, "The pin is papaya19");
        let second = save(TWO, "The door is quince42");

        let (_, said) = bed.run(&["session", "9f1c2a3b", "--yes"], None);
        let still = format!(
            "\nErased, except 1 note, which your agents still get:\n  #{first} The pin is papaya19\n\
             This erases it too:\n  crag forget session 9f1c2a3b --notes\n"
        );
        assert!(said.contains(&still), "{said}");
        assert!(!said.contains("Nothing of"), "{said}");
        let (code, said) = bed.run(&["session", "9f1c2a3b", "--notes", "--yes"], None);
        assert!(said.contains("nothing any more that was typed"), "{said}");
        assert!(
            said.contains("Nothing of session 9f1c2a3b is in the ledger"),
            "{said}"
        );
        assert_eq!((code, has(first), has(second)), (0, false, true));

        let (_, said) = bed.run(&["folder", &one, "--yes"], None);
        assert!(
            said.contains(&format!("  crag forget folder \"{one}\" --notes\n")),
            "{said}"
        );
        // Also by a folder above, and by its number.
        let above = named(&bed.dir).path;
        let (_, said) = bed.run(&["folder", &above], None);
        assert!(
            said.contains(&format!("#{second} The door is quince42")),
            "{said}"
        );
        let (code, said) = bed.run(&["note", &format!("#{second}")], Some("yes\n"));
        assert!(
            said.contains("The door is quince42") && said.contains("\nErased.\n"),
            "{said}"
        );
        assert_eq!((code, has(second)), (0, false));
        let (_, said) = bed.run(&["folder", &one, "--notes"], None);
        assert_eq!(said, format!("Nothing about {one} is on record.\n"));
        let why = bed.why(&["note", "x"]);
        assert_eq!(why, "\"x\" is not the number of a note, like 12");
        assert!(bed.why(&["note", "99"]).contains("there is no note #99"));
    }

    #[test]
    fn what_is_said_after_a_folder_was_forgotten_is_what_holds_now() {
        let bed = Bed::new("after");
        let acme = named(&bed.dir.join("acme")).path;
        let forgets = || {
            bed.see(ONE, &acme, Kind::Message, "one");
            bed.run(&["folder", &acme, "--yes"], None).1
        };
        assert!(
            forgets().contains("What new ones do\nthere is recorded. To keep crag out of it: crag")
        );
        let home = bed.here().crag_home;
        keep::change(&home, |kept| kept.begin_pause(0, None)).unwrap();
        assert!(forgets().contains("crag is paused now. After that it records"));
        keep::change(&home, |kept| {
            kept.end_pause(1);
            kept.add_folder(named(Path::new(&acme)))
        })
        .unwrap();
        let said = forgets();
        assert!(
            said.contains("crag leaves this folder alone, so nothing new"),
            "{said}"
        );
        assert!(!said.contains("To keep crag out"), "{said}");

        // Rules that cannot be read are said before anybody is asked.
        bed.see(ONE, &acme, Kind::Message, "one");
        std::fs::write(home.join("privacy.toml"), "").unwrap();
        for words in [&["last"][..], &["folder", &acme, "--yes"]] {
            let why = bed.why(words);
            assert!(
                why.starts_with("nothing was erased. ") && why.contains("reset"),
                "{why}"
            );
        }
        assert_eq!(bed.count(), 1);
    }

    #[test]
    fn an_agent_that_does_not_say_who_saves_is_named() {
        for h in Harness::ALL {
            let bed = Bed::new(&format!("saves-{}", h.name()));
            let o = Observation {
                folder: "/work".into(),
                project: None,
                harness: Some(h.name().into()),
                session_id: Some(ONE.into()),
                seen: Kind::Message,
                tool: None,
                subject: None,
                text: "hello".into(),
                said_by: None,
            };
            observe::record(&bed.conn(), &o).unwrap();
            let (_, said) = bed.run(&["last", "--yes"], None);
            let named = format!(
                "{} does not tell crag which session saves a note",
                h.dialect().display
            );
            assert_eq!(said.contains(&named), !h.sees_a_save(), "{said}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_log_of_the_system_is_named_where_crag_is_a_service_of_it() {
        let bed = Bed::new("journal");
        let forgets = || {
            bed.see(ONE, "/work", Kind::Message, "one");
            let conn = bed.conn();
            let rules = bed.here().crag_home;
            // The same session again: it is not left alone for this test.
            let _ = std::fs::remove_file(rules.join("privacy.toml"));
            let _ = std::fs::remove_file(rules.join("privacy.there"));
            drop(conn);
            bed.run(&["last", "--yes"], None).1
        };
        assert!(!forgets().contains("journalctl"));
        let unit = bed.dir.join(".config/systemd/user/crag.service");
        std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
        std::fs::write(unit, "").unwrap();
        assert!(forgets().contains("journalctl --user -u crag"));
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
        assert!(
            said.contains("\n1 note was saved there:\n  #1 Acme pays in advance.\nIt stays, and")
        );

        let (code, said) = bed.run(&["folder", &acme, "--notes", "--yes"], None);
        assert_eq!(code, 0);
        assert!(said.contains("It is erased as well."), "{said}");
        assert!(said.contains("The words of 1 note are gone."), "{said}");
        assert!(
            said.contains(&format!("Nothing of {path} is in the ledger")),
            "{said}"
        );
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
