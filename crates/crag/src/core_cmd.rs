//! `crag core`: the memory cores on this machine, and which one a repository
//! uses. See [`crag_core::cores`].

use anyhow::{bail, Context, Result};
use crag_core::cores;
use std::path::Path;

pub const USAGE: &str = "\
crag core: named memories, and which one a repository uses

USAGE:
    crag core list                 Every core on this machine and its notes
    crag core new <name>           Make a core: `name` or `owner/name`
    crag core use <name>           This repository saves to that core: writes
                                   .crag/core at its top, to commit
    crag core which                The core this folder saves to, and why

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
    crag_core::private_file::new_database(db)
        .with_context(|| format!("creating the ledger at {}", db.display()))?;
    let conn = rusqlite::Connection::open(db)
        .with_context(|| format!("opening the ledger at {}", db.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    crag_core::store::schema::ensure(&conn)?;
    Ok(conn)
}
