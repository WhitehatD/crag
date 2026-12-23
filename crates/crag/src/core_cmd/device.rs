//! `crag device`: the computers of one person. What it does is in
//! [`crate::sync::devices`]; here are its words.

use super::Here;
use crate::sync::{self, devices, devices::Each};
use anyhow::{bail, ensure, Result};
use crag_core::clock::local_minute;
use crag_core::record::{self, identity, Install};
use crag_core::words::printable;
use std::path::Path;

pub const USAGE: &str = "\
crag device: your computers, in every core they share

USAGE:
    crag device list             This computer, and which others are yours
    crag device add <name>       One line that lets another computer of yours into
                                 every core this one owns, once, within 7 days
    crag device join <line>      On the other computer: use that line
    crag device same <name>      Say that a computer that is in a core already is
                                 yours too. It counts once both have said it
    crag device remove <name>    A computer is lost or sold: take it out of every
                                 core this one owns, and give each a new key
    crag device new-key          Give this computer a new key, for example when
                                 somebody may have copied the old one
    crag device me [<name>]      What you are called in the notes of your agents.
                                 Without it that is the login of `crag login`

Every computer has a key of its own, which never leaves it.
";

/// Runs one command, and returns the exit code: 1 when something of it did not work.
pub fn command(args: &[String], db: &Path, install: &Install) -> Result<i32> {
    let here = Here {
        folder: std::env::current_dir()?,
        home: crate::home_dir(),
        db,
        install,
    };
    let (text, code) = here.device(args)?;
    print!("{text}");
    Ok(code)
}

impl Here<'_> {
    pub(super) fn device(&self, args: &[String]) -> Result<(String, i32)> {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let done = match words[..] {
            [] | ["list"] => (self.list_devices()?, 0),
            ["add", name] => (self.add_device(name)?, 0),
            ["join", line] => self.join_device(line)?,
            ["same", name] => self.same_device(name)?,
            ["remove", name] => self.remove_device(name)?,
            ["new-key"] => self.new_key()?,
            ["me"] => (self.me(None)?, 0),
            ["me", ..] => (self.me(Some(&words[1..].join(" ")))?, 0),
            _ => bail!("crag device {} is no command\n\n{USAGE}", words.join(" ")),
        };
        Ok(done)
    }

    fn list_devices(&self) -> Result<String> {
        let conn = self.open()?;
        let key = self.install.seen(&conn)?;
        let mut out = String::from("This computer\n");
        let key = key.map_or(
            "none yet: it gets one when it first signs a note".into(),
            |seen| seen.key,
        );
        out.push_str(&format!("  key      {key}\n"));
        out.push_str(&match identity::person(&conn, self.install)? {
            Some(person) => format!("  person   {}\n", printable(&person)),
            None => "  person   no name: `crag device me <name>` gives one\n".into(),
        });
        for r in sync::remotes(&conn)?.iter().filter(|r| r.is_ready()) {
            let seats = record::writers(&conn, r.core)?.seats;
            let is_in = |label: &str| {
                let mut called = seats.iter().filter(|seat| seat.label == label);
                called.any(|seat| !seat.is_removed && !seat.is_out)
            };
            let role = if r.is_owner { "owner" } else { "writer" };
            out.push_str(&format!(
                "{}, as {}, {role}\n",
                printable(&r.name),
                printable(&r.label)
            ));
            let mut own = seats.iter().filter(|seat| seat.label == r.label);
            let own = own.find(|seat| !seat.is_removed && !seat.is_out);
            for label in own.iter().flat_map(|seat| &seat.person.also) {
                let removed = if is_in(label) {
                    ""
                } else {
                    ", which was removed"
                };
                out.push_str(&format!("  yours too: {}{removed}\n", printable(label)));
            }
            for label in own.iter().flat_map(|seat| &seat.person.also_says_server) {
                let label = printable(label);
                out.push_str(&format!(
                    "  yours too, as its server says: {label}. `crag device same {label}` on both \
                     makes it sure\n"
                ));
            }
            if let Some(by) = own.and_then(|seat| seat.person.known_by.as_ref()) {
                out.push_str(&format!("  {} knows whose it is\n", printable(by)));
            }
            if let Some(why) = devices::trouble(&conn, r)? {
                out.push_str(&format!("  its server could not say whose it is: {why}\n"));
            }
        }
        Ok(out)
    }

    fn add_device(&self, name: &str) -> Result<String> {
        let conn = self.open_to_sign()?;
        let added = devices::add(&conn, self.install, name)?;
        for (core, why) in &added.not {
            eprintln!("Not into {}: {why}.", printable(core));
        }
        eprintln!(
            "This lets one computer of yours into {} as {name}, until {}. Whoever uses it first is \
             the one, so pass it on privately. There: crag device join <this line>\n",
            added.cores.join(", "),
            local_minute(&added.expires_at)
        );
        Ok(added.line + "\n")
    }

    fn join_device(&self, line: &str) -> Result<(String, i32)> {
        let conn = self.open_to_sign()?;
        self.keep_private("the cores")?;
        let each = devices::join(&conn, self.install, line)?;
        Ok(said(each, |_, joined| super::joined_text(&joined)))
    }

    fn same_device(&self, name: &str) -> Result<(String, i32)> {
        let conn = self.open_to_sign()?;
        let each = devices::same(&conn, self.install, name)?;
        let core_of = |core: i64| record::writers(&conn, core);
        Ok(said(each, |core, ()| {
            let mutual = || -> Result<bool> {
                let core = crag_core::cores::find(&conn, core)?;
                let seats = core.map(core_of).transpose()?.map(|all| all.seats);
                let mut also = seats.iter().flatten().flat_map(|seat| &seat.person.also);
                Ok(also.any(|label| label == name))
            };
            match mutual() {
                Ok(true) => format!("{core}: {name} and this computer are yours.\n"),
                _ => format!(
                    "{core}: said that {name} is yours. It counts once {name} says so of this \
                     one: run `crag device same` there too.\n"
                ),
            }
        }))
    }

    fn remove_device(&self, name: &str) -> Result<(String, i32)> {
        let conn = self.open_to_sign()?;
        let each = devices::remove(&conn, self.install, name)?;
        let is_out = each.iter().any(|(_, done)| done.is_ok());
        let (mut out, code) = said(each, |core, others: Vec<String>| {
            let mut out = format!(
                "{name} is out of {core}. It gets no note from now on, and the core has a new \
                 key that it does not have.\n"
            );
            if !others.is_empty() {
                out.push_str(&format!(
                    "This computer had no secret to give the new key to {}: invite them again.\n",
                    others.join(", ")
                ));
            }
            out
        });
        if is_out {
            out.push_str(&format!(
                "What {name} has already stays on it. If it was linked to crag.sh, disconnect it \
                 on your account page too.\n"
            ));
        }
        Ok((out, code))
    }

    fn new_key(&self) -> Result<(String, i32)> {
        let conn = self.open_to_sign()?;
        let (done, told) = devices::new_key(&conn, self.install)?;
        let mut out = format!("This computer signs with key {} from now on", done.key);
        out.push_str(&match &done.cores[..] {
            [] => ".\n".to_string(),
            cores => format!(", in {}.\n", cores.join(", ")),
        });
        out.push_str("What it signed before stays signed by the old key.\n");
        let mut code = 0;
        for (core, why) in &done.not {
            code = 1;
            out.push_str(&format!("Not in {core}: {why}.\n"));
        }
        for (core, told) in told {
            if let Err(why) = told {
                code = 1;
                out.push_str(&format!(
                    "The server of {core} does not know yet, and will at the next sync: {why:#}\n"
                ));
            }
        }
        Ok((out, code))
    }

    fn me(&self, name: Option<&str>) -> Result<String> {
        let conn = self.open()?;
        if let Some(name) = name {
            let name = name.trim();
            ensure!(!name.is_empty(), "crag device me <name>\n\n{USAGE}");
            identity::call_me(&conn, Some(name))?;
        }
        Ok(match identity::person(&conn, self.install)? {
            Some(person) => format!("You are {}.\n", printable(&person)),
            None => "You have no name here: `crag device me <name>` gives you one.\n".into(),
        })
    }
}

/// A text for each core where it worked, and why it did not for the others.
fn said<T>(each: Each<T>, text: impl Fn(&str, T) -> String) -> (String, i32) {
    let mut out = String::new();
    let mut code = 0;
    for (core, done) in each {
        match done {
            Ok(done) => out.push_str(&text(&core, done)),
            Err(why) => {
                code = 1;
                out.push_str(&format!("{}: {why:#}\n", printable(&core)));
            }
        }
    }
    (out, code)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{args, Bed};

    /// Each command as a person gives it, with what it prints.
    #[test]
    fn a_persons_computers_are_added_named_and_taken_out_by_commands() {
        let laptop = Bed::new("device-laptop", "emily-laptop");
        let desktop = Bed::new("device-desktop", "emily-desktop");
        let run = |bed: &Bed, words: &str| bed.here().device(&args(words));
        let said = |bed: &Bed, words: &str| {
            let (text, code) = run(bed, words).unwrap();
            assert_eq!(code, 0, "{text}");
            text
        };
        let why = |bed: &Bed, words: &str| format!("{:#}", run(bed, words).unwrap_err());

        assert_eq!(
            said(&laptop, "list"),
            "This computer\n  key      none yet: it gets one when it first signs a note\n  \
             person   ana\n"
        );
        assert!(why(&laptop, "add emily-desktop").starts_with("this computer shares no core yet"));
        assert!(why(&laptop, "remove").contains("USAGE"));
        assert_eq!(said(&laptop, "me Emily Carter"), "You are Emily Carter.\n");
        assert_eq!(said(&laptop, "me"), "You are Emily Carter.\n");

        // What a note shows: which agent, for whom, and whose computer signed it.
        let conn = laptop.here().open().unwrap();
        let new = crag_core::record::NewNote {
            story: "prices include tax",
            note_type: "decision",
            harness: Some("claude-code"),
            session: Some("s1"),
            ..Default::default()
        };
        let install = laptop.here().install;
        let saved = crag_core::record::save(&conn, install, &new).unwrap();
        let note = laptop.here().note(&args(&saved.id.to_string())).unwrap();
        let lines: Vec<&str> = note.lines().skip(3).take(3).collect();
        assert_eq!(
            lines[0],
            "  agent    claude-code, session s1 (its own word)"
        );
        assert_eq!(lines[1], "  for      Emily Carter (its own word)");
        assert!(
            lines[2].starts_with("  by       emily-laptop, owner, key "),
            "{note}"
        );
        drop(conn);

        let url = crate::serve::for_test(&laptop.dir.join("cores.db"));
        laptop.here().make(&args("acme/backend")).unwrap();
        let share = format!("acme/backend --server {url} --admin-token");
        let mut share = args(&share);
        share.push(crate::serve::ADMIN.into());
        laptop.here().share(&share).unwrap();
        let line = said(&laptop, "add emily-desktop");
        assert!(line.starts_with("crag-device:") && line.lines().count() == 1);
        let joined = said(&desktop, &format!("join {line}"));
        assert!(joined.starts_with("This machine is in acme/backend as emily-desktop: "));

        laptop.here().sync(&[]).unwrap();
        let list = said(&laptop, "list");
        let lines: Vec<&str> = list.lines().skip(2).collect();
        assert_eq!(
            lines,
            [
                "  person   Emily Carter",
                "acme/backend, as emily-laptop, owner",
                "  yours too: emily-desktop",
            ]
        );
        let writers = laptop.here().writers(&args("acme/backend")).unwrap();
        let hers = "one person with emily-desktop: each says so of the other\n";
        assert!(writers.contains(hers), "{writers}");
        assert!(writers.contains("says it is person Emily Carter, machine emily-laptop"));

        // Whoever reads a note in a shared core has to know whom to ask. The owner can
        // have it otherwise.
        let authors = |words: &str| laptop.here().authors(&args(words));
        let named =
            "Agents are told which agent wrote a note in acme/backend, for whom, and on which \
                    computer.\n";
        let silent =
            "Agents are told which agent wrote a note in acme/backend, and not for whom.\n";
        assert_eq!(authors("acme/backend").unwrap(), named);
        assert!(authors("acme/backend agents").unwrap().starts_with(silent));
        assert_eq!(authors("acme/backend").unwrap(), silent);
        assert!(authors("acme/backend people").unwrap().starts_with(named));
        assert!(authors("acme/backend everybody").is_err());

        let new = said(&laptop, "new-key");
        assert!(new.starts_with("This computer signs with key "), "{new}");
        assert!(new.contains(" from now on, in acme/backend"), "{new}");

        // The laptop is lost.
        desktop.here().sync(&[]).unwrap();
        let out = said(&desktop, "remove emily-laptop");
        assert!(
            out.starts_with("emily-laptop is out of acme/backend. "),
            "{out}"
        );
        assert!(
            out.contains("disconnect it on your account page too"),
            "{out}"
        );
        let (text, code) = laptop.here().sync(&[]).unwrap();
        assert_eq!(code, 1);
        assert!(
            text.contains("is not a member of acme/backend any more"),
            "{text}"
        );
        let (text, code) = run(&desktop, "remove emily-desktop").unwrap();
        assert_eq!(code, 1);
        assert!(text.contains("emily-desktop is this computer"), "{text}");
        assert!(!text.contains("has already stays on it"), "{text}");
    }
}
