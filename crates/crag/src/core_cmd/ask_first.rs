//! `crag ask-first`: what a person wants to be asked about before anybody changes it.
//!
//! An agent can mark a note where its tool shows crag that the person said so. Where it
//! does not, the person says yes here. So this wants a terminal on both sides, and the
//! word typed out.

use super::Here;
use anyhow::{bail, ensure, Context, Result};
use crag_core::record::{self, Install, NewAsk, OwnAsk};
use crag_core::store::stamp::iso_of_micros;
use crag_core::text::{ask_reply, AskReply};
use crag_core::words::{clip, many, printable};
use rusqlite::{Connection, OptionalExtension};
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;

pub const USAGE: &str = "\
crag ask-first: what you want to be asked about before anybody changes it

USAGE:
    crag ask-first [--db <path>]        The notes you marked, and those an agent
                                        asked you to mark, each for your yes
    crag ask-first <#id>                Ask me first before this changes
    crag ask-first --stop <#id>         No longer

You can also say \"ask me first\" to your agent about something, and \"stop asking me
first\" to end it, where its tool shows crag that you typed it. A sentence is good
for one note, or for those it names, as in #12. Every agent on the team is told to ask you. In a
repository with `crag check`, a pull request that changes a file it is about waits
until you approve it.
";

/// Runs the command. It needs somebody at a terminal for anything but the list.
pub fn command(args: &[String], db: &Path, install: &Install) -> Result<i32> {
    let here = Here {
        folder: std::env::current_dir().context("reading the current folder")?,
        home: crate::home_dir(),
        db,
        install,
    };
    let given = Given::read(args)?;
    let conn = here.open_to_sign()?;
    let (input, output) = (std::io::stdin(), std::io::stdout());
    let is_there = input.is_terminal() && output.is_terminal();
    let mut input = input.lock();
    let person: Option<&mut dyn BufRead> = if is_there { Some(&mut input) } else { None };
    given.run(&conn, install, person, &mut output.lock())?;
    Ok(0)
}

/// What was typed after the command.
#[derive(Debug, PartialEq, Eq)]
enum Given {
    List,
    One { note: i64, first: bool },
}

impl Given {
    fn read(args: &[String]) -> Result<Given> {
        let (mut first, mut note) = (true, None);
        for arg in args {
            match arg.as_str() {
                "--stop" => first = false,
                word if word.starts_with('-') || note.is_some() => {
                    bail!("unknown argument {word:?}\n\n{USAGE}")
                }
                word => note = Some(super::number(word)?),
            }
        }
        match note {
            Some(note) => Ok(Given::One { note, first }),
            None if first => Ok(Given::List),
            None => bail!("--stop needs the number of a note\n\n{USAGE}"),
        }
    }

    fn run(
        &self,
        conn: &Connection,
        install: &Install,
        mut person: Option<&mut dyn BufRead>,
        out: &mut dyn Write,
    ) -> Result<()> {
        match *self {
            Given::One { note, first } => {
                let Some(person) = person else {
                    bail!(
                        "only you can say this, so crag asks you in a terminal: open one and run \
                         crag ask-first{} {note}",
                        if first { "" } else { " --stop" }
                    );
                };
                writeln!(out, "{}", line(conn, note)?)?;
                match answer(first, person, out)? {
                    Answer::Yes => writeln!(out, "{}", done(conn, install, note, first)?)?,
                    _ => writeln!(out, "Nothing changed.")?,
                }
            }
            Given::List => {
                let own = record::own_asks(conn)?;
                if own.marked.is_empty() && own.waiting.is_empty() {
                    writeln!(out, "You have not asked to be asked first about anything.")?;
                    return Ok(());
                }
                if !own.marked.is_empty() {
                    let count = many(own.marked.len(), "note");
                    writeln!(out, "You want to be asked first about {count}.\n")?;
                    for own in &own.marked {
                        writeln!(out, "{}", marked(conn, own)?)?;
                    }
                }
                for waits in &own.waiting {
                    let tool = waits.harness.as_deref().map(|name| {
                        let known = crate::harness::Harness::of_client(name);
                        known.map_or(name.to_string(), |known| known.dialect().display.into())
                    });
                    let tool = tool.map(|tool| format!(" in {}", printable(&tool)));
                    writeln!(
                        out,
                        "\nAn agent{} says you {}.\n{}",
                        tool.unwrap_or_default(),
                        match waits.first {
                            true => "want to be asked first about this",
                            false => "no longer want to be asked first about this",
                        },
                        line(conn, waits.note)?
                    )?;
                    let Some(person) = person.as_deref_mut() else {
                        writeln!(out, "Run crag ask-first in a terminal to say yes.")?;
                        continue;
                    };
                    match answer(waits.first, person, out)? {
                        Answer::Yes => {
                            let says = done(conn, install, waits.note, waits.first)?;
                            writeln!(out, "{says}")?;
                        }
                        Answer::No => {
                            record::heard(conn, waits.note, "", record::Heard::NotSaid)?;
                            writeln!(out, "Nothing changed.")?;
                        }
                        Answer::Neither => writeln!(out, "It waits for your yes, for a week.")?,
                    }
                }
            }
        }
        Ok(())
    }
}

fn done(conn: &Connection, install: &Install, note: i64, first: bool) -> Result<String> {
    let new = NewAsk {
        note,
        first,
        how: Some("typed"),
        harness: None,
        session: None,
        message: None,
    };
    let done = record::ask(conn, install, &new)?;
    for line in super::started_again(conn) {
        eprintln!("{line}");
    }
    Ok(ask_reply(note, first, AskReply::Done(&done)))
}

/// One mark in the list: what it is about, since when, and what a person has to know to
/// do something about it.
fn marked(conn: &Connection, own: &OwnAsk) -> Result<String> {
    let iso = iso_of_micros(own.at);
    let since = crag_core::clock::date(&iso);
    let mut said = format!("{}\n  since {since}", line(conn, own.note)?);
    if let Some(who) = &own.deleted_by {
        let files: Vec<String> = own.files.iter().map(|file| printable(file)).collect();
        let still = match files.is_empty() {
            true => "It named no file, so no pull request waits for it".into(),
            false => {
                let files = clip(&files.join(", "), 200);
                format!("A pull request that changes {files} still waits for you")
            }
        };
        said.push_str(&format!(
            "\n  {} deleted it. {still}\n  crag ask-first --stop {} ends that",
            printable(who),
            own.note
        ));
    } else if !own.is_shared {
        said.push_str(&format!(
            "\n  only on this computer, so no pull request waits for it\n  crag core move \
             <owner/name> {} puts it in the core your team shares",
            own.note
        ));
    }
    Ok(said)
}

enum Answer {
    Yes,
    No,
    Neither,
}

fn answer(first: bool, person: &mut dyn BufRead, out: &mut dyn Write) -> Result<Answer> {
    let asks = match first {
        true => "Ask you first before anybody changes this? Type yes: ",
        false => "Stop asking you first about this? Type yes: ",
    };
    write!(out, "{asks}")?;
    out.flush()?;
    let mut typed = String::new();
    person.read_line(&mut typed)?;
    Ok(match typed.trim().to_lowercase().as_str() {
        "yes" => Answer::Yes,
        "no" => Answer::No,
        _ => Answer::Neither,
    })
}

/// `#12 acme/backend: Prices include tax`, so that a person sees what they say yes to.
fn line(conn: &Connection, note: i64) -> Result<String> {
    type Row = (Option<String>, String, Option<String>, Option<String>);
    let row: Option<Row> = conn
        .query_row(
            "SELECT headline, content, project, status FROM insights
              WHERE id = ?1 AND origin = 'ledger'",
            [note],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    ensure!(row.is_some(), "there is no note #{note}");
    let (headline, story, project, status) = row.unwrap_or_default();
    let says = match headline.filter(|headline| !headline.trim().is_empty()) {
        Some(headline) => headline,
        None if status.as_deref() == Some("deleted") => "a note whose words are gone".into(),
        None => story,
    };
    let project = project
        .map(|project| printable(&project))
        .unwrap_or_default();
    let project = if project.is_empty() {
        project
    } else {
        format!(" {project}")
    };
    Ok(format!(
        "#{note}{project}: {}",
        clip(&printable(&says), 200)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_core::record::NewNote;
    use crag_core::store::schema;

    struct Desk {
        conn: Connection,
        install: Install,
    }

    fn desk() -> Desk {
        let conn = Connection::open_in_memory().unwrap();
        schema::ensure(&conn).unwrap();
        let install = Install {
            key_file: None,
            given: Some("01".repeat(32)),
            person: None,
            machine: Some("laptop".into()),
        };
        Desk { conn, install }
    }

    impl Desk {
        fn save(&self, headline: &str) -> i64 {
            let new = NewNote {
                story: "One price everywhere.",
                headline: Some(headline),
                project: Some("acme"),
                note_type: "decision",
                ..NewNote::default()
            };
            record::save(&self.conn, &self.install, &new).unwrap().id
        }

        /// What an agent asks for in a tool that does not show who typed.
        fn agent_asks(&self, note: i64, first: bool) {
            let new = NewAsk {
                note,
                first,
                how: None,
                harness: Some("cursor"),
                session: Some("s1"),
                message: None,
            };
            record::ask(&self.conn, &self.install, &new).unwrap();
        }

        /// Runs the command with these lines typed, or with nobody there.
        fn run(&self, words: &[&str], typed: Option<&str>) -> Result<String> {
            let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
            let mut typed = typed.map(|typed| std::io::Cursor::new(typed.to_string()));
            let person = typed.as_mut().map(|typed| typed as &mut dyn BufRead);
            let mut out = Vec::new();
            Given::read(&words)?.run(&self.conn, &self.install, person, &mut out)?;
            Ok(String::from_utf8(out)?)
        }

        fn marked(&self) -> Vec<i64> {
            let own = record::own_asks(&self.conn).unwrap().marked;
            own.into_iter().map(|own| own.note).collect()
        }
    }

    /// Anything can run a command. Only somebody at a terminal says yes.
    #[test]
    fn nothing_is_marked_without_somebody_who_types_yes() {
        let desk = desk();
        let note = desk.save("Prices include tax");
        let id = note.to_string();
        let why = desk.run(&[&id], None).unwrap_err().to_string();
        assert!(why.starts_with("only you can say this"), "{why}");
        for typed in ["", "\n", "y\n", "no\n", "yes please\n"] {
            let said = desk.run(&[&id], Some(typed)).unwrap();
            assert!(said.ends_with("Nothing changed.\n"), "{typed:?} {said}");
            assert_eq!(desk.marked(), [] as [i64; 0]);
        }
        let said = desk.run(&["#1"], Some("Yes\n")).unwrap();
        assert_eq!(
            said,
            "#1 acme: Prices include tax\n\
             Ask you first before anybody changes this? Type yes: Marked #1 ask me first. #1 \
             names no file, so no pull request will wait for it.\n"
        );
        assert_eq!(desk.marked(), [note]);
        let list = desk.run(&[], None).unwrap();
        assert!(list.starts_with("You want to be asked first about 1 note.\n\n#1 acme: Prices"));
        let here = "\n  only on this computer, so no pull request waits for it\n  crag core move \
                    <owner/name> 1 puts it in the core your team shares\n";
        assert!(list.ends_with(here), "{list}");
        let said = desk.run(&["--stop", "1"], Some("yes\n")).unwrap();
        assert!(
            said.ends_with("Type yes: Took ask me first off #1.\n"),
            "{said}"
        );
        assert_eq!(desk.marked(), [] as [i64; 0]);
        let none = desk.run(&[], None).unwrap();
        assert_eq!(
            none,
            "You have not asked to be asked first about anything.\n"
        );
    }

    /// It holds up pull requests all the same. So it is there to be found and ended.
    #[test]
    fn a_marked_note_that_somebody_deleted_is_in_the_list() {
        let desk = desk();
        let own = OwnAsk {
            note: desk.save("Prices include tax"),
            at: 0,
            is_shared: true,
            deleted_by: Some("josh".into()),
            project: "acme".into(),
            files: vec!["src/total.ts".into(), "src/cart.ts".into()],
        };
        let said = marked(&desk.conn, &own).unwrap();
        let says = "\n  josh deleted it. A pull request that changes src/total.ts, src/cart.ts \
                    still waits for you\n  crag ask-first --stop 1 ends that";
        assert!(said.ends_with(says), "{said}");
    }

    #[test]
    fn what_agents_asked_for_is_shown_one_after_the_other() {
        let desk = desk();
        let all = [
            "Prices include tax",
            "Totals are cents",
            "Use the blue button",
        ];
        let [tax, cents, blue] = all.map(|headline| desk.save(headline));
        for note in [tax, cents, blue] {
            desk.agent_asks(note, true);
        }
        let nobody = desk.run(&[], None).unwrap();
        assert!(nobody.contains(&format!(
            "An agent in {} says you want to be asked first about this.",
            crate::harness::Harness::parse("cursor")
                .unwrap()
                .dialect()
                .display
        )));
        assert!(nobody.contains("#1 acme: Prices include tax\nRun crag ask-first in a terminal"));
        assert_eq!(desk.marked(), [] as [i64; 0]);
        // The newest comes first.
        let said = desk.run(&[], Some("yes\nno\n\n")).unwrap();
        assert!(
            said.contains("It waits for your yes, for a week."),
            "{said}"
        );
        assert_eq!(desk.marked(), [blue]);
        let left = record::own_asks(&desk.conn).unwrap().waiting;
        assert_eq!(left.iter().map(|w| w.note).collect::<Vec<_>>(), [tax]);
    }

    #[test]
    fn a_word_it_does_not_know_stops_it() {
        let desk = desk();
        for (words, why) in [
            (&["--force"][..], "unknown argument \"--force\""),
            (&["1", "2"], "unknown argument \"2\""),
            (&["--stop"], "--stop needs the number"),
            (&["tax"], "\"tax\" is not a note number"),
            (&["7"], "there is no note #7"),
        ] {
            let said = desk.run(words, Some("yes\n")).unwrap_err().to_string();
            assert!(said.starts_with(why), "{said}");
        }
    }
}
