//! The pages a prompt is about, as an agent is handed them.

use super::{key_of, read, trip, which, without_fault, Place};
use crate::keep::Rules;
use crate::paths::slash;
use crate::session::given;
use anyhow::Result;
use crag_find::pages::{Read, Shelf, Text};
use crag_find::passages::{hand_over, Handed};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};

/// How many pages a prompt is handed, and how many more are looked up for those that
/// are gone by then or left alone.
const SHOWN: usize = 3;
const SPARE: usize = 5;

/// What a prompt is asked about pages with.
pub struct Asks<'a> {
    pub place: &'a Place,
    pub rules: &'a Rules,
    /// What was typed, and nothing else.
    pub prompt: &'a str,
    /// Whether the session was given what goes by this number ([`given::key`]).
    pub had: &'a dyn Fn(i64) -> bool,
    /// Has the network read a text faster than here, or has it from before
    /// ([`Shelf::find_with`]).
    pub read: &'a dyn Fn(&str) -> Option<Read>,
}

/// What came of it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// What the agent is handed; empty when the prompt is about no page.
    pub text: String,
    /// What the page that is quoted goes by.
    pub quoted: Option<i64>,
    /// Something was not as it was kept: the files have to be looked at again.
    pub look: bool,
}

/// The pages `ask` is about. Reads.
pub fn find(conn: &Connection, ask: &Asks) -> Result<Found> {
    let mut out = Found::default();
    if ask.prompt.trim().is_empty() {
        return Ok(out);
    }
    let Some(kept) = Kept::of(conn, ask.place)? else {
        return Ok(out);
    };
    let mut stmt = conn.prepare_cached("SELECT shelf FROM page_shelf WHERE id = ?1")?;
    let mut rows = stmt.query([kept.shelf])?;
    let bytes = match rows.next()? {
        Some(row) => row.get_ref(0)?.as_blob().unwrap_or_default(),
        None => &[],
    };
    let Some(shelf) = Shelf::open(bytes) else {
        out.look = true;
        return Ok(out);
    };
    let places = ask.rules.places();
    let mut hits = Vec::new();
    for found in shelf.find_with(ask.prompt, SHOWN + SPARE, ask.read) {
        let hit = kept.hit(conn, &ask.place.top, found.number, found.lines)?;
        let Some(hit) = hit else {
            out.look = true;
            continue;
        };
        if hit.at.parent().is_some_and(|folder| places.may(folder)) {
            hits.push(hit);
        }
        if hits.len() == SHOWN {
            break;
        }
    }
    let Some((best, others)) = hits.split_first_mut() else {
        return Ok(out);
    };
    // Of one that cannot be read now it is only said where it is.
    let text = best.read_again().unwrap_or_default();
    out.look |= text.is_empty();
    out.look |= best.is_other;
    for hit in others.iter_mut().filter(|hit| hit.is_touched) {
        hit.read_again();
        out.look |= hit.is_other;
    }
    // One that changed since it was quoted is quoted again.
    let version = crate::identity::sha256_hex(text.as_bytes());
    let quoted = given::key("page", &format!("{}\0{version}", slash(&best.at)));
    let is_again = (ask.had)(quoted);
    if is_again {
        let before = "quoted to you before";
        best.status = match best.status.as_str() {
            "" => before.into(),
            status => format!("{status}; {before}"),
        };
    } else if !text.is_empty() {
        out.quoted = Some(quoted);
    }
    let paths: Vec<String> = hits.iter().map(|hit| slash(&hit.at)).collect();
    let hand = |text: &str| {
        trip(text, "quoted");
        let handed: Vec<Handed> = hits
            .iter()
            .zip(&paths)
            .enumerate()
            .map(|(n, (hit, path))| Handed {
                path,
                title: &hit.title,
                description: &hit.description,
                status: &hit.status,
                now: if n == 0 { text } else { "" },
                near: hit.lines,
            })
            .collect();
        let folders = kept.folders_in(&ask.place.top);
        let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
        hand_over(&handed, ask.prompt, shelf.pages(), &folders)
    };
    let quote = if is_again { "" } else { text.as_str() };
    // Where it cannot be quoted it is still said where it is.
    out.text = without_fault(|| hand(quote)).unwrap_or_else(|| {
        out.quoted = None;
        hand("")
    });
    Ok(out)
}

/// One of the files a page was found in.
struct Hit {
    at: PathBuf,
    /// Whether it was written since somebody looked at it, as far as the disk says.
    is_touched: bool,
    /// Whether it says something else than when it was read.
    is_other: bool,
    /// What its text went by when it was read, and the name it was read under.
    key: Vec<u8>,
    name: String,
    title: String,
    description: String,
    status: String,
    lines: Option<(usize, usize)>,
}

impl Hit {
    /// Its text as it is now, and what it says of itself with it. None when it cannot be
    /// read.
    fn read_again(&mut self) -> Option<String> {
        let text = without_fault(|| read(&self.at)).flatten()?;
        if key_of(&self.name, &text)[..] == self.key[..] {
            return Some(text);
        }
        self.is_other = true;
        self.lines = None;
        if let Some(now) = without_fault(|| Text::of(&text)) {
            (self.title, self.description, self.status) = (now.title, now.description, now.status);
        }
        Some(text)
    }
}

/// Where the pages for a place come from.
struct Kept {
    place: i64,
    shelf: i64,
    /// Under the top of the place, or whole.
    folders: Vec<String>,
}

impl Kept {
    /// Its own; before it has any, those of the worktree of its repository that was used
    /// last.
    fn of(conn: &Connection, place: &Place) -> Result<Option<Kept>> {
        let one = |sql: &str, given: String| -> Result<Option<(i64, i64, String)>> {
            let mut stmt = conn.prepare_cached(sql)?;
            let row = stmt.query_row([given], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
            Ok(row.optional()?)
        };
        let own = "SELECT id, shelf, folders FROM page_place
                    WHERE folder = ?1 AND shelf IS NOT NULL";
        let other = "SELECT id, shelf, folders FROM page_place
                      WHERE project = ?1 AND shelf IS NOT NULL ORDER BY used_at DESC LIMIT 1";
        let found = match one(own, place.folder())? {
            None => one(other, place.project())?,
            own => own,
        };
        Ok(found.map(|(place, shelf, folders)| Kept {
            place,
            shelf,
            folders: serde_json::from_str(&folders).unwrap_or_default(),
        }))
    }

    /// The folders the pages lie in, whole, as they are under `top`.
    fn folders_in(&self, top: &Path) -> Vec<String> {
        let whole = |folder: &String| match folder.as_str() {
            "" => slash(top),
            // One that is whole stays what it is.
            folder => slash(top.join(folder)),
        };
        self.folders.iter().map(whole).collect()
    }

    /// The page with this number on the shelf, where it is under `top`. None when it is
    /// not there any more.
    fn hit(
        &self,
        conn: &Connection,
        top: &Path,
        number: u32,
        lines: Option<(usize, usize)>,
    ) -> Result<Option<Hit>> {
        let said = "SELECT key, name, title, description, status FROM page_text WHERE id = ?1";
        let said = conn.prepare_cached(said)?.query_row([number], |r| {
            Ok(Hit {
                at: PathBuf::new(),
                is_touched: false,
                is_other: false,
                key: r.get(0)?,
                name: r.get(1)?,
                title: r.get(2)?,
                description: r.get(3)?,
                status: r.get(4)?,
                lines,
            })
        });
        let Some(mut hit) = said.optional()? else {
            return Ok(None);
        };
        for sql in [
            "SELECT path, size, written FROM page_file WHERE place = ?1 AND text = ?2
              ORDER BY path",
            // A page that was looked at since the shelf was made is in the list with its
            // new text, and goes by its name.
            "SELECT f.path, 0, 0 FROM page_file f JOIN page_text t ON t.id = f.text
              WHERE f.place = ?1 AND t.name = (SELECT name FROM page_text WHERE id = ?2)
              ORDER BY f.path",
        ] {
            let mut stmt = conn.prepare_cached(sql)?;
            let mut rows = stmt.query(params![self.place, number])?;
            while let Some(row) = rows.next()? {
                hit.at = top.join(row.get_ref(0)?.as_str()?);
                let there = std::fs::symlink_metadata(&hit.at);
                if let Some(meta) = there.ok().filter(|meta| meta.is_file()) {
                    let as_it_was = (row.get::<_, i64>(1)?, row.get::<_, i64>(2)?);
                    let now = (meta.len() as i64, which::written(&meta) as i64);
                    hit.is_touched = now != as_it_was;
                    return Ok(Some(hit));
                }
            }
        }
        Ok(None)
    }
}
