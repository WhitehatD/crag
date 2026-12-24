//! `crag forget`: erasing a session, a folder or single things from the record
//! ([`crag_core::forget`]). It shows what it found, and erases it only after a yes.

use crate::harness::Harness;
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::clock::local_minute;
use crag_core::forget::{self, short, Done, Found, Note, Seen, Thing, Things, What};
use crag_core::keep::{self, Folder, Rules, Why};
use crag_core::observe::{Seen as Kind, OPERATOR};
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
    crag forget thing <number>...    Erase single things: one message you typed, one
                                     answer, one command with what it printed
        --file <path>                Take the numbers from a file, one on a line
    crag forget note <number>        Erase one note

    With any of them:
        --dry-run                    Only show what would be erased
        --yes                        Do not ask

It shows what it found and asks before it erases. What you typed, the answers, and
every command with what it printed go, from the tables, the search index and the
file itself. Nothing more is recorded of a session that was forgotten. Notes stay
without --notes, and your agents still get them.

The number of a thing is the one recall shows for what was seen in sessions, like
-4711. Ask your agent to search for it. You can leave out the minus. The rest of the
session stays, and what it does next is recorded. What it searched for loses the words
that only the erased thing had. The name of the folder goes too, unless something else was
seen or a note was saved there.

`crag import` does not bring the thing back, though the agent still has it in its own
history and in every fork of the session. With it an import leaves out what another session
did in the same folder in the same quarter of a minute, unless crag saw that itself. A fork
that has no times brings it back: a plain transcript of the Grok Build desktop app, once
its database no longer has the session.

The ledger is written anew for this. That takes about three seconds for 100 MB, and
for that time up to three times its size of free disk space. What your agents do
meanwhile is written down once it is over. A note they save waits for it, for 45 seconds
at most. After that it is not saved, and the agent is told so.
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
    let (mut words, mut with_notes, mut file) = (Vec::new(), false, None);
    let mut how = How::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--notes" => with_notes = true,
            "--yes" => how.yes = true,
            "--dry-run" => how.dry_run = true,
            "--file" => match args.next() {
                Some(path) => file = Some(here.folder.join(path)),
                None => bail!("--file needs the path of a file\n\n{USAGE}"),
            },
            flag if flag.starts_with("--") => bail!("unknown argument {flag:?}\n\n{USAGE}"),
            word => words.push(word),
        }
    }
    let is_things = words.first() == Some(&"thing");
    if is_things && with_notes {
        bail!("--notes goes with a session or a folder. Notes stay when single things are erased");
    }
    ensure!(
        is_things || file.is_none(),
        "--file goes with `crag forget thing`\n\n{USAGE}"
    );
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
    if !how.dry_run && forget::is_owed(&conn)? {
        if let Some(why) = forget::finish(&conn, &here.crag_home)? {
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
            return notes(&conn, here, &ids, how, person, out);
        }
        ["thing", ref numbers @ ..] => {
            let ids = numbers_of(numbers, file.as_deref())?;
            return things(&conn, here, ids, how, person, out);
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
    if let Some(code) = how.stops(person, out)? {
        return Ok(code);
    }
    let done = forget::forget(&conn, here.install, &here.crag_home, &what, with_notes)?;
    for line in crate::core_cmd::started_again(&conn) {
        writeln!(out, "{line}")?;
    }
    let rules = keep::load(&here.crag_home);
    let stay = if with_notes { &[][..] } else { &found.notes };
    write!(out, "{}", done_text(&what, &found, stay, &done, &rules))?;
    write!(out, "{}", elsewhere_text(here, &what, &found))?;
    Ok(0)
}

/// How a command was asked for.
#[derive(Debug, Default, Clone, Copy)]
struct How {
    yes: bool,
    dry_run: bool,
}

impl How {
    /// Whether the command ends once it has shown what it found, and with which exit
    /// code. `None` when it is to be erased.
    fn stops(self, person: Option<&mut dyn BufRead>, out: &mut dyn Write) -> Result<Option<i32>> {
        if self.dry_run {
            writeln!(out, "\nNothing was erased. --dry-run only shows it.")?;
            return Ok(Some(0));
        }
        let goes_on = self.yes || says_yes(person, out)?;
        Ok((!goes_on).then_some(1))
    }
}

/// The numbers of things as a person gives them: those `words`, and those in `file`.
fn numbers_of(words: &[&str], file: Option<&Path>) -> Result<Vec<i64>> {
    let number = |word: &str| {
        let digits = word.trim_end_matches(',');
        if let Some(note) = digits.strip_prefix('#') {
            bail!("{word} is the number of a note. This erases it: crag forget note {note}");
        }
        let digits = digits.strip_prefix('-').unwrap_or(digits);
        let id = digits.parse::<i64>().ok().filter(|id| *id > 0);
        id.with_context(|| format!("{word:?} is not the number of a thing, like -4711"))
    };
    let mut ids = words
        .iter()
        .map(|w| number(w))
        .collect::<Result<Vec<i64>>>()?;
    if let Some(file) = file {
        let name = slash(file);
        let text = std::fs::read_to_string(file).with_context(|| format!("reading {name}"))?;
        // Some editors on Windows put a mark before the first line.
        let lines = text.trim_start_matches('\u{feff}').lines().map(str::trim);
        for (at, line) in lines.enumerate().filter(|(_, line)| !line.is_empty()) {
            ids.push(number(line).with_context(|| format!("line {} of {name}", at + 1))?);
        }
        ensure!(!ids.is_empty(), "there is no number in {name}");
    }
    ensure!(
        !ids.is_empty(),
        "crag forget thing needs the number recall shows for it, like -4711\n\n{USAGE}"
    );
    Ok(ids)
}

/// `crag forget thing <number>...`
fn things(
    conn: &Connection,
    here: &Here,
    ids: Vec<i64>,
    how: How,
    person: Option<&mut dyn BufRead>,
    out: &mut dyn Write,
) -> Result<i32> {
    let things = forget::things(conn, &ids)?;
    write!(out, "{}", things_text(&things))?;
    if things.found.is_empty() {
        return Ok(0);
    }
    if let Some(code) = how.stops(person, out)? {
        return Ok(code);
    }
    let what = What::Things(things.found.iter().map(|thing| thing.id).collect());
    let found = forget::look(conn, &here.crag_home, &what)?;
    let done = forget::forget(conn, here.install, &here.crag_home, &what, false)?;
    for line in crate::core_cmd::started_again(conn) {
        writeln!(out, "{line}")?;
    }
    let rules = keep::load(&here.crag_home);
    write!(out, "{}", done_text(&what, &found, &[], &done, &rules))?;
    write!(out, "{}", elsewhere_text(here, &what, &found))?;
    Ok(0)
}

/// `crag forget note <number>...`
fn notes(
    conn: &Connection,
    here: &Here,
    words: &[&str],
    how: How,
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
    if let Some(code) = how.stops(person, out)? {
        return Ok(code);
    }
    let done = forget::forget_notes(conn, here.install, &here.crag_home, &ids)?;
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
        What::Things(ids) => numbers_text(ids),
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
            Erase a folder:       crag forget folder <folder>\n\
            Erase single things:  crag forget thing <number>, as recall shows it\n";
    out
}

fn found_text(what: &What, found: &Found, with_notes: bool) -> String {
    let mut out = match what {
        What::Session(_) => String::from("This is on record of the session:\n\n"),
        What::Folder(folder) => format!("This is on record about {}:\n\n", folder.path),
        What::Things(_) => String::from("This is erased:\n\n"),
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

/// `-12`, `-12 and -13`, or the first few of many.
fn numbers_text(ids: &[i64]) -> String {
    let mut shown: Vec<String> = ids.iter().take(SHOWN).map(|id| format!("-{id}")).collect();
    if ids.len() > SHOWN {
        shown.push(format!("{} more", ids.len() - SHOWN));
    }
    let last = shown.pop().unwrap_or_default();
    match shown.is_empty() {
        true => last,
        false => format!("{} and {last}", shown.join(", ")),
    }
}

/// When it was, by which agent and where, and under that how it begins.
fn thing_lines(thing: &Thing) -> String {
    let who = match (thing.seen, thing.said_by.as_deref()) {
        (Kind::Tool, _) => thing.tool.clone().unwrap_or_else(|| "a tool".into()),
        (Kind::Reply, _) => "the agent".into(),
        (Kind::Message, Some(OPERATOR)) => "you typed".into(),
        (Kind::Message, None) => "a prompt".into(),
        (Kind::Message, Some(by)) => format!("a prompt from {by}"),
    };
    format!(
        "  {:<10} {}  {:<22} {}\n             {}: {}\n",
        format!("-{}", thing.id),
        local_minute(&thing.at),
        agent_name(thing.agent.as_deref()),
        printable(&thing.folder),
        printable(&who),
        printable(&thing.says)
    )
}

fn things_text(things: &Things) -> String {
    let mut out = String::new();
    if !things.gone.is_empty() {
        out += &format!(
            "{} {} gone. Nothing of {} is on record any more.\n",
            numbers_text(&things.gone),
            if things.gone.len() == 1 { "is" } else { "are" },
            if things.gone.len() == 1 { "it" } else { "them" }
        );
    }
    if things.found.is_empty() {
        return out;
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out += "This is erased:\n\n";
    out.extend(things.found.iter().map(thing_lines));
    for (stay, why) in [
        (
            &things.with,
            "recall shows these together with what you named, under one number.",
        ),
        (&things.same, "These say the very same."),
    ] {
        if stay.is_empty() {
            continue;
        }
        out += &format!("\n{why} They stay, unless you name them too:\n\n");
        out.extend(stay.iter().take(SHOWN).map(thing_lines));
        if stay.len() > SHOWN {
            let more: Vec<i64> = stay.iter().skip(SHOWN).map(|thing| thing.id).collect();
            out += &format!("  and {}\n", numbers_text(&more));
        }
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
                What::Things(ids) => ("thing", numbers_text(ids)),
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
        What::Things(_) => {
            let whose = match found.sessions.len() {
                1 => "session",
                _ => "sessions",
            };
            format!("The rest of the {whose} stays, and what comes next there is recorded.\n")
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
        "The words can still be in crag's files: {why}.\n\
         Run `crag forget` again to finish it.\n"
    )
}

/// What crag cannot reach, and where the agents keep their own copy of a session.
fn elsewhere_text(here: &Here, what: &What, found: &Found) -> String {
    let mut out = String::from(
        "\ncrag cannot reach what is not its own: the agent's own history, backups you made, and\n\
         what the agent sent to its AI company.\n",
    );
    // Its output went to a file of crag's later, which is emptied.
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
        out += match what {
            What::Things(_) => "The agent's own history of the whole session still has it:\n",
            _ => "The agent's own history of it, which you can delete:\n",
        };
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
        Ok(true) => "forget    not finished: erased words can still be in crag's files. \
                     `crag forget` finishes it\n"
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
        let captures = here.crag_home.join("captures");
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(captures.join("x.json"), "zanzibarquokka").unwrap();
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
        assert_eq!(std::fs::read_dir(&captures).unwrap().count(), 0);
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
        assert_eq!(said.lines().count(), 9, "{said}");
        let (_, said) = bed.run(&["thing", "1"], None);
        assert!(!said.contains('\u{1b}'), "{said:?}");
        assert_eq!(said.lines().count(), 7, "{said}");
    }

    #[test]
    fn single_things_are_shown_and_go_only_after_a_yes() {
        let bed = Bed::new("things");
        bed.see(
            ONE,
            "/clients/acme",
            Kind::Message,
            "what is the zanzibarquokka",
        );
        bed.see(ONE, "/clients/acme", Kind::Tool, "a zanzibarquokka");
        bed.see(ONE, "/clients/acme", Kind::Reply, "It is a kettle.");
        bed.see(TWO, "/work", Kind::Tool, "a zanzibarquokka");
        let here = bed.here();
        let captures = here.crag_home.join("captures");
        std::fs::create_dir_all(&captures).unwrap();
        std::fs::write(captures.join("x.json"), "zanzibarquokka").unwrap();
        let copy = bed.dir.join(format!(".claude/projects/x/{ONE}.jsonl"));
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, "{}").unwrap();

        // Nobody there, a no, and only looking erase nothing.
        for (words, answer, code, says) in [
            (&["thing", "-2"][..], None, 1, "nobody is here to ask"),
            (&["thing", "2"], Some("no\n"), 1, "Nothing was erased."),
            (
                &["thing", "2", "--dry-run"],
                Some("yes\n"),
                0,
                "--dry-run only shows it",
            ),
            (
                &["thing", "2", "--dry-run", "--yes"],
                None,
                0,
                "--dry-run only shows it",
            ),
        ] {
            let (got, said) = bed.run(words, answer);
            assert_eq!(got, code, "{said}");
            let lines: Vec<&str> = said.lines().collect();
            assert_eq!(lines[0], "This is erased:");
            assert!(lines[2].starts_with("  -2         20"), "{said}");
            assert!(
                lines[2].ends_with("  Claude Code            /clients/acme"),
                "{said}"
            );
            assert_eq!(lines[3], "             Bash: a zanzibarquokka");
            let same = "These say the very same. They stay, unless you name them too:";
            assert!(said.contains(same) && said.contains("  -4  "), "{said}");
            assert!(said.contains(says), "{said}");
            assert_eq!((bed.count(), captures.join("x.json").exists()), (4, true));
        }

        let (code, said) = bed.run(&["thing", "-2,", "4", "1"], Some("yes\n"));
        assert_eq!(code, 0);
        assert!(!said.contains("the very same"), "{said}");
        let together = "recall shows these together with what you named, under one number.";
        assert!(said.contains(together), "{said}");
        assert!(
            said.contains("             the agent: It is a kettle."),
            "{said}"
        );
        assert!(
            said.contains("             a prompt: what is the zanz"),
            "{said}"
        );
        let done =
            "\nErased. Nothing of -1, -2 and -4 is in the ledger or in its files any more.\n\
                    The rest of the sessions stays, and what comes next there is recorded.\n";
        assert!(said.contains(done), "{said}");
        let own = "history of the whole session still has it:\n";
        assert!(
            said.ends_with(&format!("{own}  Claude Code: {}\n", slash(&copy))),
            "{said}"
        );
        assert_eq!(bed.count(), 1);
        assert!(!captures.join("x.json").exists());
        let m = Moment {
            session: Some(ONE),
            ..Moment::default()
        };
        assert!(
            keep::may(&here.crag_home, &m).is_ok(),
            "the session goes on"
        );

        let gone = "-2 is gone. Nothing of it is on record any more.\n";
        assert_eq!(bed.run(&["thing", "2"], None), (0, gone.into()));
        let (code, said) = bed.run(&["thing", "1", "2", "3", "--yes"], None);
        let gone =
            "-1 and -2 are gone. Nothing of them is on record any more.\n\nThis is erased:\n";
        assert!(code == 0 && said.starts_with(gone), "{said}");
        assert!(
            said.contains("\nThe rest of the session stays, and"),
            "{said}"
        );
        assert_eq!((bed.count(), status(&bed.conn())), (0, String::new()));
    }

    /// Killed after the change and before its end. What is beside the ledger is a part of
    /// what the next one does.
    #[test]
    fn a_forget_that_was_cut_off_is_finished_beside_the_ledger_too() {
        let bed = Bed::new("cut-off");
        bed.see(ONE, "/work", Kind::Message, "the zanzibarquokka");
        bed.see(ONE, "/work", Kind::Reply, "Yes.");
        assert_eq!(bed.run(&["thing", "1", "--yes"], None).0, 0);
        let home = bed.here().crag_home;
        let (capture, log) = (home.join("captures/x.json"), home.join("logs/daemon.log"));
        let cut_off = || {
            std::fs::create_dir_all(home.join("captures")).unwrap();
            std::fs::write(&capture, "zanzibarquokka").unwrap();
            std::fs::write(&log, "zanzibarquokka").unwrap();
            let owes = "INSERT INTO jobs_done (name, done_at)
                        VALUES ('the ledger is written anew after a forget', 't')";
            bed.conn().execute(owes, []).unwrap();
            assert!(status(&bed.conn()).contains("not finished"));
        };
        cut_off();
        let (_, said) = bed.run(&["thing", "1"], None);
        let done = "An earlier forget was not finished. It is now.\n\n-1 is gone.";
        assert!(said.starts_with(done), "{said}");
        assert!(!capture.exists());
        assert_eq!(std::fs::read(&log).unwrap(), b"");
        assert_eq!(status(&bed.conn()), "");

        // One that cannot be erased is said, and is still owed.
        cut_off();
        std::fs::remove_file(&capture).unwrap();
        std::fs::create_dir(&capture).unwrap();
        let (_, said) = bed.run(&["thing", "1"], None);
        assert!(
            said.starts_with("The words can still be in crag's files: ")
                && said.contains("captures/x.json cannot be erased: "),
            "{said}"
        );
        assert!(status(&bed.conn()).contains("not finished"));
        let log = std::fs::metadata(home.join("engine.db-wal")).map_or(0, |log| log.len());
        assert_eq!(log, 0, "the ledger itself was seen to");
        std::fs::remove_dir(&capture).unwrap();
        assert!(bed.run(&["thing", "1"], None).1.starts_with(done));
    }

    #[test]
    fn many_things_are_named_in_a_file() {
        let bed = Bed::new("file");
        for n in 0..15 {
            bed.see(ONE, "/work", Kind::Tool, &format!("line {n}"));
        }
        let put = |text: &str| std::fs::write(bed.dir.join("numbers.txt"), text).unwrap();
        let from = ["thing", "--file", "numbers.txt", "--yes"];
        for (text, why) in [
            ("", "there is no number in "),
            ("-1\nx\n", "line 2 of "),
            ("-1\n\n#3", "line 3 of "),
            ("-1\n16", "nothing that was seen ever had the number -16"),
            ("0", "line 1 of "),
        ] {
            put(text);
            assert!(bed.why(&from).contains(why), "{text:?}: {}", bed.why(&from));
        }
        assert_eq!(bed.count(), 15);
        put("\u{feff}-1\r\n2\r\n\r\n -3 \r\n");
        let (code, said) = bed.run(&["thing", "15", "--file", "numbers.txt", "--yes"], None);
        assert!(
            code == 0 && said.contains("Nothing of -1, -2, -3 and -15 is in"),
            "{said}"
        );
        assert_eq!(bed.count(), 11);
        put(&(1..=15).map(|n| format!("-{n}\n")).collect::<String>());
        let (_, said) = bed.run(&from, None);
        assert!(said.contains("Nothing of -4, -5, -6, -7, -8, -9, -10, -11, -12, -13 and 1 more"));
        assert_eq!(
            said.matches("Bash: line").count(),
            11,
            "each is shown: {said}"
        );
        assert_eq!(bed.count(), 0);

        let note = bed.why(&["thing", "#12"]);
        assert!(note.contains("crag forget note 12"), "{note}");
        assert!(bed.why(&["thing", "12", "--notes"]).contains("Notes stay"));
        for wrong in [
            &["thing"][..],
            &["thing", "--file"],
            &["last", "--file", "x"],
        ] {
            assert!(bed.why(wrong).contains("USAGE"), "{wrong:?}");
        }
        assert!(bed
            .why(&["thing", "--file", "none.txt"])
            .contains("reading "));
    }

    #[test]
    fn every_form_can_only_show() {
        let bed = Bed::new("dry");
        bed.see(ONE, "/work", Kind::Message, "one");
        for words in [&["last"][..], &["session", "9f1c"], &["folder", "/work"]] {
            let words = [words, &["--dry-run", "--yes"]].concat();
            let (code, said) = bed.run(&words, None);
            assert!(
                code == 0 && said.ends_with("--dry-run only shows it.\n"),
                "{said}"
            );
            assert!(said.contains("1 thing you typed"), "{said}");
        }
        assert_eq!(bed.count(), 1);
        assert!(!bed.here().crag_home.join("privacy.toml").exists());
    }
}
