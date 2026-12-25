//! The pages of the projects people work in, kept so that a prompt finds the one it is
//! about: `docs/`, rules, notes, and what an agent keeps for a project outside it.
//! Which files those are is in [`which`], and how one is found in `crag_find::pages`.
//!
//! **Nothing is read before somebody works there.** A prompt writes down where it was
//! given ([`stood`]). `crag tidy` then looks at the files, reads each with two networks,
//! and puts what came of it on a shelf ([`step`]). Until that is done a prompt gets no
//! page. The files are looked at again when an agent wrote a page, when a prompt found
//! one that is not as it was, and otherwise after [`AGAIN`].
//!
//! **A text is read once**, however many worktrees have it: what the networks made of it
//! goes by its name and its words ([`key_of`]). Each worktree has a list of its files and
//! a shelf; two with the same pages share one. A new worktree uses the shelf of another
//! one of its repository until it has its own.
//!
//! **What is said is never older than the file.** The page that is quoted is read again
//! at the prompt, and one that is gone is passed over. What is damaged or was made by
//! another version is silence, and is made again.
//!
//! **A fault on one page costs that page.** Every page is read, put on the shelf and
//! quoted behind [`without_fault`].
//!
//! **What crag leaves alone** ([`crate::keep`]) is asked about each page, when it is read
//! and when it is handed over. The words of a page are kept without secrets
//! ([`crate::read::redact`]), and none of it leaves this computer: no entry of the record
//! and no core knows of these tables.

mod find;
mod ignored;
#[cfg(test)]
mod tests;
mod tidy;
mod which;

/// What an agent is handed is made there.
pub use crag_find::pages::{Read, Readers};
pub use crag_find::passages;
pub use find::{find, Asks, Found};
pub use tidy::{step, sweep, Work};
pub use which::LARGEST;

use crate::read::redact;
use crate::store::{stamp, together};
use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The most pages of one project, and the most bytes of them together. Above either
/// those that changed longest ago are left out.
pub const MOST: usize = if cfg!(test) { 12 } else { 2_000 };
pub const MOST_TEXT: u64 = 4 << 20;

/// After how many seconds of work in a folder its files are looked at again.
const AGAIN: i64 = 20 * 60;

/// How long what was read of a text stays when no folder has it any more, in seconds: a
/// branch that is changed back to has it again.
const GONE: i64 = 7 * 86_400;

pub(crate) fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS page_place (
             id        INTEGER PRIMARY KEY,
             folder    TEXT    NOT NULL UNIQUE,
             project   TEXT    NOT NULL,
             used_at   INTEGER NOT NULL,
             looked_at INTEGER NOT NULL DEFAULT 0,
             stale     INTEGER NOT NULL DEFAULT 1,
             made_by   TEXT    NOT NULL DEFAULT '',
             left_out  INTEGER NOT NULL DEFAULT 0,
             folders   TEXT    NOT NULL DEFAULT '[]',
             shelf     INTEGER
         );
         CREATE INDEX IF NOT EXISTS idx_page_place_project ON page_place (project);
         CREATE TABLE IF NOT EXISTS page_file (
             place   INTEGER NOT NULL,
             path    TEXT    NOT NULL,
             text    INTEGER NOT NULL,
             size    INTEGER NOT NULL,
             written INTEGER NOT NULL,
             changed INTEGER NOT NULL,
             PRIMARY KEY (place, path)
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_page_file_text ON page_file (text, place);
         CREATE TABLE IF NOT EXISTS page_text (
             id          INTEGER PRIMARY KEY,
             key         BLOB    NOT NULL UNIQUE,
             version     INTEGER NOT NULL DEFAULT 0,
             gone_at     INTEGER,
             name        TEXT    NOT NULL,
             title       TEXT    NOT NULL,
             description TEXT    NOT NULL,
             status      TEXT    NOT NULL,
             entry       BLOB
         );
         CREATE TABLE IF NOT EXISTS page_shelf (
             id    INTEGER PRIMARY KEY,
             key   BLOB    NOT NULL UNIQUE,
             shelf BLOB    NOT NULL
         );",
    )?;
    Ok(())
}

// --- The switch

/// The setting in `config.toml` of crag's folder that turns pages off.
const SETTING: &str = "pages";

/// Whether a person turned pages off on this computer. A file that cannot be read says
/// nothing.
pub fn are_off(crag_home: &Path) -> bool {
    let text = std::fs::read_to_string(crag_home.join("config.toml"));
    let set = text.ok().and_then(|text| text.parse::<toml::Value>().ok());
    set.and_then(|set| set.get(SETTING)?.as_bool()) == Some(false)
}

/// Turns them on or off. Every other line of the file stays as it was. Says whether that
/// changed anything.
pub fn turn(crag_home: &Path, on: bool) -> Result<bool> {
    if are_off(crag_home) != on {
        return Ok(false);
    }
    let file = crag_home.join("config.toml");
    let had = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
    };
    let is_another = |line: &&str| {
        let name = line.split_once('=').map(|(name, _)| name.trim());
        name != Some(SETTING)
    };
    let mut lines: Vec<&str> = had.lines().filter(is_another).collect();
    // Above the first table, or it would be a part of that.
    if !on {
        lines.insert(0, "pages = false");
    }
    std::fs::create_dir_all(crag_home)?;
    std::fs::write(&file, lines.join("\n") + "\n")
        .with_context(|| format!("writing {}", file.display()))?;
    Ok(true)
}

// --- Where somebody works

/// Where somebody works: the top of a repository, of one of its worktrees, or of a
/// folder that is a project without git.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    top: PathBuf,
}

impl Place {
    pub fn at(top: &Path) -> Place {
        Place { top: top.into() }
    }

    fn folder(&self) -> String {
        folder(&self.top)
    }

    /// What all worktrees of a repository have in common: where its main one is.
    fn project(&self) -> String {
        let main = crate::identity::main_worktree(&self.top);
        folder(main.as_deref().unwrap_or(&self.top))
    }
}

/// Whether a path is on another computer, or says so by accident with two slashes in
/// front. Asking for one can take seconds, so crag looks for no pages there.
pub fn is_far(path: &Path) -> bool {
    crate::paths::slash(path).starts_with("//")
}

fn folder(at: &Path) -> String {
    crate::observe::folder_key(&at.to_string_lossy())
}

fn now() -> i64 {
    stamp::now().as_secs() as i64
}

/// Writes down that somebody works at `place`, so that `crag tidy` sees to its pages;
/// with `look` its files are looked at again whenever that was last done. Most prompts
/// change nothing here.
pub fn stood(conn: &Connection, place: &Place, look: bool) -> Result<()> {
    if is_far(&place.top) {
        return Ok(());
    }
    let (folder, now) = (place.folder(), now());
    let known: Option<(i64, i64)> = conn
        .prepare_cached("SELECT used_at, looked_at FROM page_place WHERE folder = ?1")?
        .query_row([&folder], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((used, looked)) = known else {
        conn.execute(
            "INSERT INTO page_place (folder, project, used_at) VALUES (?1, ?2, ?3)",
            params![folder, place.project(), now],
        )?;
        return Ok(());
    };
    // A clock that was set back makes it time as well.
    let is_time = look || (now - looked).abs() > AGAIN;
    if is_time && looked > 0 {
        conn.execute(
            "UPDATE page_place SET used_at = ?2, looked_at = 0 WHERE folder = ?1",
            params![folder, now],
        )?;
    } else if (now - used).abs() > 3600 {
        conn.execute(
            "UPDATE page_place SET used_at = ?2 WHERE folder = ?1",
            params![folder, now],
        )?;
    }
    Ok(())
}

/// An agent wrote `file`. Whoever has it among their pages, or would have it, has their
/// files looked at again.
pub fn wrote(conn: &Connection, file: &Path) -> Result<()> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    if !which::is_page(&name) {
        return Ok(());
    }
    // A project is known by its folder with every link followed, and an agent names the file
    // the way it came there.
    let real = crate::identity::resolved(file);
    let at = [file, &real].map(|f| crate::observe::folder_key(&f.to_string_lossy()).to_lowercase());
    let is_above = |folder: &str| {
        let folder = folder.to_lowercase();
        at.iter()
            .filter_map(|at| at.strip_prefix(&folder))
            .any(|rest| rest.starts_with('/'))
    };
    let mut stmt =
        conn.prepare_cached("SELECT id, folder, folders FROM page_place WHERE looked_at > 0")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for (id, top, folders) in rows.collect::<rusqlite::Result<Vec<_>>>()? {
        let folders: Vec<String> = serde_json::from_str(&folders).unwrap_or_default();
        // Those in the project are below its top.
        let mut outside = folders.iter().filter(|f| Path::new(f).is_absolute());
        if is_above(&top) || outside.any(|f| is_above(f)) {
            conn.execute("UPDATE page_place SET looked_at = 0 WHERE id = ?1", [id])?;
        }
    }
    Ok(())
}

/// Whether there is something for `crag tidy` to do.
pub fn waits(conn: &Connection) -> Result<bool> {
    let sql = "SELECT 1 FROM page_place WHERE looked_at <= 0 OR stale LIMIT 1";
    Ok(conn.prepare_cached(sql)?.exists([])?)
}

// --- A page

/// The text of a page without its secrets, every line where it was. None for a file that
/// cannot be read or has grown too large.
fn read(file: &Path) -> Option<String> {
    let is_small = std::fs::metadata(file).is_ok_and(|m| m.len() <= LARGEST);
    let bytes = is_small.then(|| std::fs::read(file).ok()).flatten()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(redact::black_out_in_place(&text))
}

/// What the text of a page is told from every other by: what it is called and what it
/// says, since both are read.
fn key_of(name: &str, text: &str) -> [u8; 32] {
    let whole = [name.as_bytes(), &[0], text.as_bytes()].concat();
    hash(&whole)
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    crag_crypto::sha256(crag_crypto::Message::external(bytes))
}

/// Makes a page that says so fail at `when`, for a test of what that costs.
fn trip(text: &str, when: &str) {
    if cfg!(test) {
        assert!(!text.contains(&format!("fails when {when}")), "as asked");
    }
}

/// What `f` makes of one page, or None where that page makes it panic: the others are
/// not to suffer for it.
fn without_fault<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

/// What is known of a file.
struct Had {
    text: i64,
    size: u64,
    written: u64,
    changed: u64,
}

fn files_of(conn: &Connection, place: i64) -> Result<HashMap<String, Had>> {
    let sql = "SELECT path, text, size, written, changed FROM page_file WHERE place = ?1";
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map([place], |r| {
        let number = |i| Ok::<_, rusqlite::Error>(r.get::<_, i64>(i)? as u64);
        let had = Had {
            text: r.get(1)?,
            size: number(2)?,
            written: number(3)?,
            changed: number(4)?,
        };
        Ok((r.get(0)?, had))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Every place: its number, its folder, its project and when it was used, the last one
/// first.
fn places(conn: &Connection) -> Result<Vec<(i64, String, String, i64)>> {
    let sql = "SELECT id, folder, project, used_at FROM page_place ORDER BY used_at DESC, id";
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// --- Taking out

/// `f` in one transaction, with what it deletes overwritten in the file. Everything that
/// writes words of a page does it here: a row that grows is moved, and a copy left where it
/// was would outlive the page.
fn overwriting<T>(conn: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let set = |to: i64| conn.query_row(&format!("PRAGMA secure_delete = {to}"), [], |_| Ok(()));
    let was = conn.query_row("PRAGMA secure_delete", [], |r| r.get(0))?;
    set(1)?;
    let done = together(conn, f);
    set(was)?;
    done
}

/// Takes out what no place has any more: shelves at once, and what was read of a text
/// after [`GONE`].
fn let_go(conn: &Connection) -> Result<()> {
    let now = now();
    conn.execute(
        "DELETE FROM page_shelf WHERE id NOT IN
             (SELECT shelf FROM page_place WHERE shelf IS NOT NULL)",
        [],
    )?;
    conn.execute(
        "UPDATE page_text SET gone_at = ?1 WHERE gone_at IS NULL
            AND NOT EXISTS (SELECT 1 FROM page_file f WHERE f.text = page_text.id)",
        [now],
    )?;
    conn.execute(
        "DELETE FROM page_text WHERE gone_at < ?1 OR gone_at > ?2",
        [now - GONE, now + GONE],
    )?;
    Ok(())
}

/// Takes places out with their pages, and at once every text no other place has. Nobody
/// can say any more where one of those was, so none stays when something is to go.
fn forget_places(conn: &Connection, places: &[i64]) -> Result<()> {
    for place in places {
        conn.execute("DELETE FROM page_file WHERE place = ?1", [place])?;
        conn.execute("DELETE FROM page_place WHERE id = ?1", [place])?;
    }
    conn.execute(
        "DELETE FROM page_text WHERE NOT EXISTS
             (SELECT 1 FROM page_file f WHERE f.text = page_text.id)",
        [],
    )?;
    let_go(conn)
}

/// What lies in folders that are left alone: whole places, and single pages of others,
/// each with its place.
struct Inside {
    places: Vec<i64>,
    pages: Vec<(i64, String)>,
}

fn inside(conn: &Connection, is_out: &dyn Fn(&str) -> bool) -> Result<Inside> {
    let mut out = Inside {
        places: Vec::new(),
        pages: Vec::new(),
    };
    let mut known: HashMap<String, bool> = HashMap::new();
    for (place, top, project, _) in places(conn)? {
        if is_out(&top) || is_out(&project) {
            out.places.push(place);
            continue;
        }
        for path in files_of(conn, place)?.into_keys() {
            let at = crate::paths::slash(Path::new(&top).join(&path));
            let above = at.rsplit_once('/').map_or("", |(above, _)| above);
            let is_out = match known.get(above) {
                Some(is_out) => *is_out,
                None => *known.entry(above.into()).or_insert(is_out(above)),
            };
            if is_out {
                out.pages.push((place, path));
            }
        }
    }
    Ok(out)
}

/// How many pages crag has read in folders that are `out`, those of a project once.
pub fn count_in(conn: &Connection, is_out: &dyn Fn(&str) -> bool) -> Result<usize> {
    let there = inside(conn, is_out)?;
    let mut all: HashSet<String> = there.pages.into_iter().map(|(_, path)| path).collect();
    for place in there.places {
        all.extend(files_of(conn, place)?.into_keys());
    }
    Ok(all.len())
}

/// Takes out everything about folders that are `out`: the pages in them, every page of a
/// project whose top is one, and the shelves that held any of it. Whether there was any.
pub fn take_out(conn: &Connection, is_out: &dyn Fn(&str) -> bool) -> Result<bool> {
    let there = inside(conn, is_out)?;
    if there.places.is_empty() && there.pages.is_empty() {
        return Ok(false);
    }
    overwriting(conn, |conn| {
        for (place, path) in &there.pages {
            conn.prepare_cached("DELETE FROM page_file WHERE place = ?1 AND path = ?2")?
                .execute(params![place, path])?;
            conn.prepare_cached("UPDATE page_place SET shelf = NULL, stale = 1 WHERE id = ?1")?
                .execute([place])?;
        }
        forget_places(conn, &there.places)
    })?;
    Ok(true)
}

/// Takes out the places at folders that are `gone`, where nothing is left that says that
/// somebody worked there, with their pages. A worktree of such a repository stays, and so
/// does a project with such a folder in it.
pub(crate) fn leave(conn: &Connection, gone: &dyn Fn(&str) -> bool) -> Result<()> {
    let mut all = places(conn)?;
    all.retain(|(_, top, ..)| gone(top));
    if all.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = all.into_iter().map(|(place, ..)| place).collect();
    overwriting(conn, |conn| forget_places(conn, &ids))
}

/// Takes out all of it: pages were turned off.
pub fn clear(conn: &Connection) -> Result<()> {
    let sql = "SELECT 1 FROM page_place UNION ALL SELECT 1 FROM page_text LIMIT 1";
    if !conn.prepare(sql)?.exists([])? {
        return Ok(());
    }
    overwriting(conn, |conn| {
        for table in ["page_shelf", "page_file", "page_text", "page_place"] {
            conn.execute(&format!("DELETE FROM {table}"), [])?;
        }
        Ok(())
    })
}

// --- What there is

/// What `crag status` says of pages.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Each page of a project once, however many worktrees have it.
    pub pages: usize,
    pub projects: usize,
    /// Texts that were not read yet.
    pub waiting: usize,
    /// Pages above [`MOST`] or [`MOST_TEXT`].
    pub left_out: usize,
}

pub fn counts(conn: &Connection) -> Result<Counts> {
    let one = |sql: &str| -> Result<usize> {
        let n: i64 = conn.query_row(sql, [], |r| r.get(0))?;
        Ok(n as usize)
    };
    let all = "(SELECT DISTINCT p.project, f.path FROM page_file f JOIN page_place p
                    ON p.id = f.place)";
    Ok(Counts {
        pages: one(&format!("SELECT COUNT(*) FROM {all}"))?,
        projects: one(&format!("SELECT COUNT(DISTINCT project) FROM {all}"))?,
        waiting: one(&format!(
            "SELECT COUNT(*) FROM page_text t WHERE version != {}
                AND EXISTS (SELECT 1 FROM page_file f WHERE f.text = t.id)",
            crag_find::pages::VERSION
        ))?,
        left_out: one("SELECT COALESCE(SUM(n), 0) FROM
                           (SELECT MAX(left_out) AS n FROM page_place GROUP BY project)")?,
    })
}
