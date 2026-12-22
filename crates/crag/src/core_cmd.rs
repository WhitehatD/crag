//! `crag core`: the memory cores on this machine, and which one a repository
//! uses. See [`crag_core::cores`].

use anyhow::{bail, Context, Result};
use crag_core::cores;
use crag_core::store::{open as ledger, together};
use std::path::Path;

pub const USAGE: &str = "\
crag core: named memories, each one shared as a unit

USAGE:
    crag core list Every core on this machine and its notes
    crag core new <name> Make a core: `name` or `owner/name`
    crag core use <name> This repository saves to that core: writes
                                   .crag/core at its top, to commit
    crag core which The core this folder saves to, and why
    crag core move <core> <#id>... Put existing notes in a core
    crag core export <name> [<file>]
                                   Every entry of a core as one file (to
                                   standard output without a file)
    crag core import <file> [--into <name>]
                                   Merge an export into the core it names;
                                   importing twice adds nothing
    crag core delete-note <#id>    Remove a note's words from its core, here
                                   now and from every copy at its next merge

Sharing a core between machines and people, through a `crag serve` server:
    crag core share <owner/name> [--server <url> --admin-token <t>]
                                   Make the core on crag.sh (needs `crag
                                   login`), or on your own `crag serve`, and
                                   send its notes, sealed with a key the
                                   server never sees
    crag core invite <owner/name> --label <who>
                                   One line for another machine or teammate;
                                   it holds the core's key, pass it privately
    crag core join <invite> Add a shared core here and pull it
    crag core sync [<owner/name>]  Pull and push now (every session also does)
    crag core log <owner/name>     Who made, invited, removed, changed the
                                   key and deleted entries, and when (owner)
    crag core delete <owner/name>  Delete the core on its server (owner);
                                   the notes stay on this machine
    crag core remove-member <owner/name> <label>
                                   That member's token stops working and
                                   the core gets a new key they never see

Without .crag/core a note goes to the core `personal`.
";

pub fn command(args: &[String], db: &Path) -> Result<()> {
    let done = run(args, db);
    // An import or a join writes a lot, and nobody else is there to put it in
    // its place.
    let there = db.exists().then(|| ledger::open(db, ledger::Who::Hook));
    if let Some(Ok(o)) = there {
        ledger::empty_log(&o.conn, db, ledger::Who::Hook);
        if o.ready && o.keeps && crate::tidy::due(&o.conn).unwrap_or(false) {
            let _ = crate::tidy::start(db);
        }
    }
    done
}

fn run(args: &[String], db: &Path) -> Result<()> {
    let cwd = std::env::current_dir().context("reading the current folder")?;
    match args.first().map(String::as_str) {
        Some("list") | None => {
            let conn = open(db)?;
            let here = cores::for_folder(&cwd).map(|(n, _)| n);
            let here = here.as_deref().unwrap_or(cores::PERSONAL);
            for c in cores::list(&conn)? {
                let mark = if c.name == here { "*" } else { " " };
                let newest = c
                    .newest
                    .as_deref()
                    .map(|t| format!(", newest {}", crag_core::clock::local_minute(t)))
                    .unwrap_or_default();
                println!("{mark} {:<32} {} notes{newest}", c.name, c.notes);
            }
            println!("\n* the core this folder saves to");
            Ok(())
        }
        Some("new") => {
            let name = one(args, "new <name>")?;
            let conn = open(db)?;
            let name = cores::ensure(&conn, name)?;
            println!("Core {name} is on this machine. `crag core use {name}` makes a repository save to it.");
            Ok(())
        }
        Some("use") => {
            let name = one(args, "use <name>")?;
            let conn = open(db)?;
            let name = cores::ensure(&conn, name)?;
            let file = cores::use_in(&cwd, &name)?;
            println!(
                "{} names {name}. Commit it: every agent in this repository, on every \
                 machine, saves to {name}.",
                crag_core::paths::slash(&file)
            );
            Ok(())
        }
        Some("which") => {
            match cores::for_folder(&cwd) {
                Some((name, file)) => {
                    println!("{name}, named by {}", crag_core::paths::slash(&file))
                }
                None => println!("{}, since no .crag/core names another", cores::PERSONAL),
            }
            Ok(())
        }
        Some("move") => {
            let (Some(name), ids) = (args.get(1), &args[2.min(args.len())..]) else {
                bail!("crag core move <core> <#id>...\n\n{USAGE}");
            };
            if ids.is_empty() {
                bail!("name the notes to move: crag core move {name} #12 #34");
            }
            let ids = ids
                .iter()
                .map(|raw| note_number(raw))
                .collect::<Result<Vec<_>>>()?;
            let conn = open(db)?;
            together(&conn, |conn| {
                for id in &ids {
                    cores::put(conn, *id, name)?;
                }
                Ok(())
            })?;
            println!(
                "{} notes are now in {}.",
                ids.len(),
                cores::normalise(name)?
            );
            Ok(())
        }
        Some("export") => {
            let Some(name) = args.get(1) else {
                bail!(
                    "crag core export <name> [<file>]

{USAGE}"
                );
            };
            let conn = open(db)?;
            match args.get(2) {
                Some(file) => {
                    let mut out = std::io::BufWriter::new(
                        std::fs::File::create(file).with_context(|| format!("creating {file}"))?,
                    );
                    let n = crag_core::entries::export(&conn, name, &mut out)?;
                    std::io::Write::flush(&mut out)?;
                    eprintln!(
                        "{n} entries of {} written to {file}.",
                        cores::normalise(name)?
                    );
                }
                None => {
                    crag_core::entries::export(&conn, name, &mut std::io::stdout().lock())?;
                }
            }
            Ok(())
        }
        Some("import") => {
            let Some(file) = args.get(1) else {
                bail!(
                    "crag core import <file> [--into <name>]

{USAGE}"
                );
            };
            let into = crate::flag(&args[1..], "--into");
            let conn = open(db)?;
            let input = std::io::BufReader::new(
                std::fs::File::open(file).with_context(|| format!("opening {file}"))?,
            );
            let (core, m) = crag_core::entries::import(&conn, input, into.as_deref())?;
            println!(
                "Merged into {core}: {} new notes, {} moved in from personal, {} relations, {} deletions; {} already here{}{}.",
                m.notes,
                m.moved_in,
                m.relations,
                m.deletions,
                m.known,
                if m.elsewhere > 0 {
                    format!("; {} notes stay in another core this copy keeps them in", m.elsewhere)
                } else {
                    String::new()
                },
                if m.waiting > 0 {
                    format!(
                        "; {} relations point to notes this copy does not have, and wait for them",
                        m.waiting
                    )
                } else {
                    String::new()
                }
            );
            Ok(())
        }
        Some("delete-note") => {
            let id = note_number(one(args, "delete-note <#id>")?)?;
            let conn = open(db)?;
            let key = together(&conn, |conn| {
                let key = crag_core::entries::delete(conn, id)?;
                // Its words leave the index in the same moment.
                crag_core::index::settle(conn)?;
                Ok(key)
            })?;
            println!(
                "#{id} ({key}) is deleted: its words are gone here, and go from every copy of its core at the next merge."
            );
            Ok(())
        }
        Some("share") => {
            let Some(name) = args.get(1) else {
                bail!(
                    "crag core share <owner/name> [--server <url> --admin-token <t>]

{USAGE}"
                );
            };
            let server = crate::flag(&args[1..], "--server");
            let admin = crate::flag(&args[1..], "--admin-token")
                .or_else(|| std::env::var("CRAG_SERVE_ADMIN_TOKEN").ok());
            let conn = open(db)?;
            let s = crate::sync::share(&conn, name, server.as_deref(), admin.as_deref())?;
            let name = cores::normalise(name)?;
            let at = crate::sync::remote(&conn, &name)?
                .map(|r| r.url)
                .unwrap_or_default();
            println!(
                "{name} is shared through {at}: {} entries sent, sealed with a key the server never sees. `crag core invite {name} --label <who>` lets another machine or person join.",
                s.pushed
            );
            Ok(())
        }
        Some("invite") => {
            let Some(name) = args.get(1) else {
                bail!(
                    "crag core invite <owner/name> --label <who>

{USAGE}"
                );
            };
            let label = crate::flag(&args[1..], "--label").unwrap_or_else(|| "member".into());
            let conn = open(db)?;
            let line = crate::sync::invite(&conn, name, &label)?;
            eprintln!(
                "Invite for {label}. It carries the core's key: anyone holding it can read the core, so send it privately. On the other machine: crag core join <invite>
"
            );
            println!("{line}");
            Ok(())
        }
        Some("join") => {
            let invite = one(args, "join <invite>")?;
            let conn = open(db)?;
            let s = crate::sync::join(&conn, invite)?;
            println!(
                "Joined: {} entries pulled, {} new notes, {} this machine already had. `crag core use <name>` in a repository makes its agents save there.",
                s.pulled,
                s.merged.notes,
                s.merged.moved_in + s.merged.known
            );
            Ok(())
        }
        Some("sync") => {
            let conn = open(db)?;
            let results = match args.get(1) {
                Some(name) => {
                    let name = cores::normalise(name)?;
                    vec![(name.clone(), crate::sync::sync(&conn, &name))]
                }
                None => crate::sync::sync_all(&conn),
            };
            if results.is_empty() {
                println!("No core on this machine is shared.");
            }
            let mut failed = false;
            for (core, r) in results {
                match r {
                    Ok(s) => println!(
                        "{core}: {} pulled ({} new notes, {} deletions), {} pushed{}{}",
                        s.pulled,
                        s.merged.notes,
                        s.merged.deletions,
                        s.pushed,
                        if s.new_keys > 0 {
                            ", the core's new key received (a member was removed)".to_string()
                        } else {
                            String::new()
                        },
                        if s.forgotten > 0 {
                            format!(", {} deleted entries dropped from the server", s.forgotten)
                        } else {
                            String::new()
                        }
                    ),
                    Err(e) => {
                        failed = true;
                        println!("{core}: {e:#}")
                    }
                }
            }
            if failed {
                std::process::exit(1);
            }
            Ok(())
        }
        Some("log") => {
            let name = one(args, "log <owner/name>")?;
            let conn = open(db)?;
            for e in crate::sync::log(&conn, name)? {
                println!(
                    "{}  {:<20} {}{}",
                    e["at"].as_str().unwrap_or_default(),
                    e["actor"].as_str().unwrap_or_default(),
                    e["action"].as_str().unwrap_or_default(),
                    e["detail"]
                        .as_str()
                        .map(|d| format!(" {d}"))
                        .unwrap_or_default()
                );
            }
            Ok(())
        }
        Some("delete") => {
            let name = one(args, "delete <owner/name>")?;
            let conn = open(db)?;
            crate::sync::delete_remote(&conn, name)?;
            println!(
                "{} is deleted on its server: every member's copy stops syncing. Its notes stay on this machine.",
                cores::normalise(name)?
            );
            Ok(())
        }
        Some("remove-member") => {
            let (Some(name), Some(label)) = (args.get(1), args.get(2)) else {
                bail!(
                    "crag core remove-member <owner/name> <label>

{USAGE}"
                );
            };
            let conn = open(db)?;
            let n = crate::sync::remove_member(&conn, name, label)?;
            println!(
                "{n} member token{} for {label} stopped working, and the core has a new key only the members who stay receive. What {label} already pulled stays on their machine; nothing written from now on opens with what they hold.",
                if n == 1 { "" } else { "s" }
            );
            Ok(())
        }
        Some("-h") | Some("--help") => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => bail!("unknown core command {other:?}\n\n{USAGE}"),
    }
}

fn one<'a>(args: &'a [String], shape: &str) -> Result<&'a str> {
    match args.get(1..) {
        Some([name]) => Ok(name),
        _ => bail!("crag core {shape}\n\n{USAGE}"),
    }
}

fn note_number(raw: &str) -> Result<i64> {
    let digits = raw.trim_start_matches('#');
    digits
        .parse()
        .with_context(|| format!("{raw:?} is not a note number"))
}

/// The ledger, brought to the shape this binary reads. A command waits for
/// others to have written, and says so when it cannot write itself.
fn open(db: &Path) -> Result<rusqlite::Connection> {
    use crag_core::store::open::{open, Who};
    let ledger = open(db, Who::Bridge)?;
    if !ledger.keeps {
        eprintln!("crag: {} can only be read", db.display());
    }
    Ok(ledger.conn)
}
