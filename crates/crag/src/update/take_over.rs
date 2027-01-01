//! What a new crag does to take the place of the one that fetched it.
//!
//! The old one checks where the new one comes from, and hands over. All the rest is done
//! by the new one, for what an old program does wrong here nobody can put right later. It
//! is started twice:
//!
//! 1. [`try_out`] touches nothing that is in use. It saves and finds a note in a ledger
//!    made for that, answers a prompt as an agent's hook, reads the real one, and if that has to be brought up to date, copies
//!    it and does so with the copy.
//! 2. [`take_over`] puts it in place, and puts the old one back if it then does not run.
//!
//! What is running goes on: a session keeps the program it began with until it ends, on
//! the ledger the new one has brought up to date. So no release may change a ledger in a
//! way the release before it cannot go on with.

use super::kept::{self, State, Updated};
use super::{place, run_program, Here};
use crate::harness::{self, Harness};
use anyhow::{ensure, Context, Result};
use crag_core::store::open::{self, Who};
use crag_core::store::{schema, stamp, Store};
use crag_core::{paths, private_file, record};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a copy of the ledger from before a release is kept.
const KEPT: Duration = Duration::from_secs(14 * 24 * 3600);
/// What has to be free beside twice the size of the ledger.
const SPARE: u64 = 64 << 20;

/// Whether this program works on this computer and with its ledger. Nothing that is in use
/// is changed.
pub fn try_out(here: &Here) -> Result<()> {
    let folder = kept::folder(&here.crag_home).join(format!("try-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder)?;
    let tried = saves_and_finds(&folder)
        .context("it does not save and find a note here")
        .and_then(|()| answers_a_prompt(&folder).context("its hook does not answer here"));
    let _ = std::fs::remove_dir_all(&folder);
    tried?;
    if here.db.exists() {
        with_the_ledger(here).context("it cannot go on with the ledger here")?;
    }
    Ok(())
}

fn saves_and_finds(folder: &Path) -> Result<()> {
    let db = folder.join("engine.db");
    let install = record::Install {
        key_file: Some(record::file_of(&db)),
        given: None,
        person: None,
        machine: None,
    };
    crate::mcp::try_itself(&db, install, folder)
}

/// The hook of an agent, as the agent starts it, on that ledger and in a home of its own. All
/// that crag does by itself begins with one, the look for a newer crag too.
///
/// In a test this program is the tests: there `.github/e2e/update.py` sees to it.
#[cfg_attr(test, allow(unreachable_code, unused_variables))]
fn answers_a_prompt(folder: &Path) -> Result<()> {
    #[cfg(test)]
    return Ok(());
    let db = folder.join("engine.db");
    // A run in the background was just now: none is started here that would outlive this.
    std::fs::write(folder.join("engine.db-tidy"), "")?;
    let mut hook = crag_core::start::program(std::env::current_exe()?);
    hook.args(["hook", "prompt", "--harness", "claude-code", "--db"]);
    hook.arg(&db).current_dir(folder);
    hook.env("HOME", folder).env("USERPROFILE", folder);
    let asks = serde_json::json!({
        "session_id": "try", "cwd": folder, "prompt": "which colour has the kettle",
    });
    let most = Duration::from_secs(60);
    let said = super::run(&mut hook, asks.to_string().as_bytes(), most)?;
    // A hook that fails says so, and still lets the agent go on.
    ensure!(!said.contains("hook failed"), "{}", said.trim());
    Ok(())
}

fn with_the_ledger(here: &Here) -> Result<()> {
    let store = Store::open_readonly(&here.db)?;
    let conn = store.conn();
    let notes = count(conn)?;
    if schema::is_current(conn)? {
        return Ok(());
    }
    // A copy from before, which stays, and is not left changed by what is tried on it.
    forget_copies(&here.crag_home, Duration::ZERO);
    let folder = kept::folder(&here.crag_home);
    let size = std::fs::metadata(&here.db)?.len();
    let need = size.saturating_mul(2).saturating_add(SPARE);
    if let Some(room) = place::room(&folder) {
        ensure!(
            room >= need,
            "a copy of it is needed first, and there is no room for that: {} MB are free, {} MB \
             are needed",
            room >> 20,
            need >> 20
        );
    }
    let name = crag_core::forget::COPY_BEFORE;
    let copy = folder.join(format!("{name}{}.db", super::version()));
    let done = copied(conn, &copy).and_then(|()| {
        let conn = Connection::open(&copy)?;
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let tried = brought_up(&conn, notes);
        conn.execute_batch("ROLLBACK")?;
        tried
    });
    if done.is_err() {
        forget_copies(&here.crag_home, Duration::ZERO);
    }
    done
}

fn copied(conn: &Connection, to: &Path) -> Result<()> {
    private_file::new_database(to)?;
    let named = paths::slash(to);
    conn.execute("VACUUM INTO ?1", params![named])
        .with_context(|| format!("copying it to {named}"))?;
    Ok(())
}

/// Brings the ledger up to date, and looks whether it still is one with these notes.
fn brought_up(conn: &Connection, notes: i64) -> Result<()> {
    schema::ensure(conn)?;
    ensure!(schema::is_current(conn)?, "it is not up to date afterwards");
    let left = count(conn)?;
    ensure!(left >= notes, "of {notes} notes {left} are left");
    let said: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    ensure!(said == "ok", "it is damaged afterwards: {said}");
    Ok(())
}

fn count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM insights", [], |r| r.get(0))?)
}

/// Erases the copies of the ledger that are older than that.
pub fn forget_copies(crag_home: &Path, older: Duration) {
    for copy in crag_core::forget::copies_before(crag_home) {
        let age = std::fs::metadata(&copy)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok());
        if older.is_zero() || age.is_some_and(|age| age >= older) {
            let _ = std::fs::remove_file(copy);
        }
    }
}

/// The copy from before the last release that changed the ledger, if it is still there.
pub fn copy_of_before(crag_home: &Path) -> Option<PathBuf> {
    let mut all = crag_core::forget::copies_before(crag_home).into_iter();
    all.find(|c| c.extension().is_some_and(|x| x == "db"))
}

/// What the daily look does beside looking.
pub fn tidy(crag_home: &Path) {
    forget_copies(crag_home, KEPT);
}

/// Puts this program, which [`try_out`] tried, in the place of `from`.
pub fn take_over(here: &Here, from: &str) -> Result<()> {
    let _turn = kept::turn(&here.crag_home, "placing")?
        .context("another crag is taking this place at the moment")?;
    let new = std::env::current_exe()?;
    let at = here.place();
    ensure!(
        is_same_folder(&new, &at),
        "this program is not where it was fetched to"
    );
    // Somebody may have installed another one meanwhile, which is theirs to decide.
    let is_there = said_version(&at)?;
    ensure!(
        is_there == from,
        "crag {is_there} was installed meanwhile, in the place of {from}"
    );
    let old = place::swap(&new, &at, &old_name(&at, from))
        .with_context(|| format!("putting it at {}", at.display()))?;
    let runs = said_version(&at).and_then(|said| {
        ensure!(said == super::version(), "it says it is {said}");
        bring_up(&here.db)
    });
    if let Err(why) = runs {
        let failed = at.with_file_name(format!("crag.failed{}", std::env::consts::EXE_SUFFIX));
        let failed = place::swap(&old, &at, &failed).context("putting the one before back")?;
        let _ = std::fs::remove_file(failed);
        return Err(why.context(format!("{from} is back in its place")));
    }
    clean(&at, &old);
    // From here on it is done, whatever else goes wrong.
    let mut state = State::load(&here.crag_home);
    state.updated = Some(Updated {
        from: from.into(),
        to: super::version().into(),
        at: stamp::utcnow_iso(),
    });
    state.failed = None;
    state.said = None;
    state.save(&here.crag_home)?;
    for why in renew(here, &at) {
        eprintln!("crag: {why}");
    }
    Ok(())
}

/// What the program at `at` says its version is.
pub fn said_version(at: &Path) -> Result<String> {
    let said = run_program(at, &["--version"], Duration::from_secs(120))?;
    let version = said.trim().strip_prefix("crag ").map(str::to_string);
    version.with_context(|| format!("{} does not say which crag it is", at.display()))
}

fn is_same_folder(a: &Path, b: &Path) -> bool {
    match (a.parent(), b.parent()) {
        (Some(a), Some(b)) => crate::standing::same_dir(a, b),
        _ => false,
    }
}

/// Brings the real ledger up to date. Each step is whole or not there, so one that fails
/// leaves a ledger the program before can go on with.
fn bring_up(db: &Path) -> Result<()> {
    if db.exists() {
        let opened = open::open(db, Who::Bridge)?;
        ensure!(
            opened.ready || !opened.keeps,
            "the ledger is not up to date"
        );
    }
    Ok(())
}

/// The name a program gets that had its place at `at`. The installers give one like it.
pub fn old_name(at: &Path, version: &str) -> PathBuf {
    let mut name = at.as_os_str().to_owned();
    name.push(format!(".old-{version}"));
    name.into()
}

/// The programs that had their place at `at` before, in no order.
pub fn old_ones(at: &Path) -> Vec<PathBuf> {
    let start = old_name(at, "");
    beside(at, &start.file_name().unwrap_or_default().to_string_lossy())
}

/// The files beside `at` whose names begin like this.
fn beside(at: &Path, start: &str) -> Vec<PathBuf> {
    let all = at.parent().and_then(|f| std::fs::read_dir(f).ok());
    let all = all.into_iter().flatten().flatten();
    all.filter(|f| f.file_name().to_string_lossy().starts_with(start))
        .map(|f| f.path())
        .collect()
}

/// Removes every earlier program but the last, and what an update that was cut off left. One
/// that still runs on Windows cannot be removed: the next update does.
fn clean(at: &Path, last: &Path) {
    let old = old_ones(at).into_iter().filter(|old| old != last);
    for file in old.chain(beside(at, super::NEW)) {
        let _ = std::fs::remove_file(file);
    }
}

/// Writes anew what crag wrote into the agents, where this crag writes something else, and
/// says what could not be. Only what is there and starts this very program: what somebody took
/// out stays out, nothing is asked, and no agent is added.
fn renew(here: &Here, at: &Path) -> Vec<String> {
    let home = &here.home;
    harness::look_around(home);
    let exe = at.canonicalize().unwrap_or_else(|_| at.to_path_buf());
    let exe = crag_core::identity::strip_verbatim(&exe.to_string_lossy()).to_string();
    let rules = crag_core::keep::load(&here.crag_home);
    // Where crag cannot tell whom it was taken out of, it writes into none.
    let Ok(removed) = rules.kept().map(|kept| kept.uninstalled().to_vec()) else {
        return Vec::new();
    };
    if removed.iter().any(|a| a == crag_core::keep::EVERY_AGENT) {
        return Vec::new();
    }
    let connected = crate::edit::connected(home);
    let named = |names: &[String], h: &Harness| names.iter().any(|n| n == h.name());
    let mut wrong = Vec::new();
    harness::with_folders(crate::status::known_folders(home), || {
        for h in Harness::ALL {
            if !named(&connected, &h) || named(&removed, &h) || !h.is_present(home) {
                continue;
            }
            let mut done = |what: &str, done: Result<()>| {
                if let Err(e) = done {
                    wrong.push(format!("{}: {what} could not be renewed: {e:#}", h.name()));
                }
            };
            if starts(&h.config_path(home), &exe, "hook") {
                // Codex runs only what a person trusted. That is carried over, never given.
                let is_trusted = h == Harness::Codex && crate::gates::codex_trusts_crag(home);
                done("the hooks", harness::install(h, home, &exe).map(drop));
                if is_trusted {
                    done("its trust", crate::gates::codex_trust(home).map(drop));
                }
            }
            let tools = h.mcp_config_path(home);
            if tools.is_some_and(|file| starts(&file, &exe, "\"mcp\"")) {
                done("the tools", harness::register_mcp(h, home, &exe).map(drop));
            }
            if crate::instructions::is_in(h, home) {
                let written = crate::instructions::install(h, home);
                done("the instructions", written.map(drop));
            }
        }
    });
    wrong
}

/// Whether the file at `path` starts the program at `exe` with this.
fn starts(path: &Path, exe: &str, with: &str) -> bool {
    // A path in JSON or TOML has every backslash twice, and some agents are given slashes.
    let plain = |text: &str| {
        let text = text.replace("\\\\", "/").replace('\\', "/");
        match cfg!(windows) {
            true => text.to_lowercase(),
            false => text,
        }
    };
    std::fs::read_to_string(path)
        .is_ok_and(|text| text.contains(with) && plain(&text).contains(&plain(exe)))
}

#[cfg(test)]
mod tests;
