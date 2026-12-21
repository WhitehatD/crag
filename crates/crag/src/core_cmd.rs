//! `crag core`: the memory cores on this machine, and which one a repository
//! uses. See [`crag_core::cores`].

use anyhow::{bail, Context, Result};
use crag_core::cores;
use std::path::Path;

pub const USAGE: &str = "\
crag core: named memories, each one shared as a unit

USAGE:
    crag core list                 Every core on this machine and its notes
    crag core new <name>           Make a core: `name` or `owner/name`
    crag core use <name>           This repository saves to that core: writes
                                   .crag/core at its top, to commit
    crag core which                The core this folder saves to, and why
    crag core move <core> <#id>... Put existing notes in a core
    crag core export <name> [<file>]
                                   Every entry of a core as one file (to
                                   standard output without a file)
    crag core import <file> [--into <name>]
                                   Merge an export into the core it names;
                                   importing twice adds nothing
    crag core delete-note <#id>    Remove a note's words from its core, here
                                   now and from every copy at its next merge

Without .crag/core a note goes to the core `personal`.
";

pub fn command(args: &[String], db: &Path) -> Result<()> {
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
            let conn = open(db)?;
            let tx = conn.unchecked_transaction()?;
            let mut moved = 0;
            for raw in ids {
                let id: i64 = raw
                    .trim_start_matches('#')
                    .parse()
                    .with_context(|| format!("{raw:?} is not a note number"))?;
                cores::put(&tx, id, name)?;
                moved += 1;
            }
            tx.commit()?;
            println!("{moved} notes are now in {}.", cores::normalise(name)?);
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
            let raw = one(args, "delete-note <#id>")?;
            let id: i64 = raw
                .trim_start_matches('#')
                .parse()
                .with_context(|| format!("{raw:?} is not a note number"))?;
            let conn = open(db)?;
            let tx = conn.unchecked_transaction()?;
            let key = crag_core::entries::delete(&tx, id)?;
            tx.commit()?;
            println!(
                "#{id} ({key}) is deleted: its words are gone here, and go from every copy of its core at the next merge."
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

/// The ledger, writable, waiting for the daemon's writer when it holds the
/// lock, and brought to the shape this binary reads.
fn open(db: &Path) -> Result<rusqlite::Connection> {
    let conn = rusqlite::Connection::open(db)
        .with_context(|| format!("opening the ledger at {}", db.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    crag_core::store::schema::ensure(&conn)?;
    Ok(conn)
}
