//! What `crag tidy` does for the pages, in small pieces: the files of one folder looked
//! at, one shelf made, or a few pages read. Every piece is whole or was not done, so it
//! can be ended at any moment and goes on from there, and nothing slow happens while it
//! holds the writer's place.

use super::{
    files_of, forget_places, hash, key_of, let_go, now, overwriting, places, read, take_out, trip,
    which, without_fault, Had, MOST, MOST_TEXT,
};
use crate::keep::Rules;
use anyhow::Result;
use crag_find::pages::{self as finder, Page, Reader, Shelf, Text};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// How long the pages of a folder nobody works in are kept, in seconds.
const UNUSED: i64 = 30 * 86_400;

/// Folders whose pages are kept, those used last.
const PLACES: usize = 64;

/// Who looked at the files of a folder: another version of crag may know more secrets,
/// or take other files for pages, and looks at all of them anew.
const MADE_BY: &str = env!("CARGO_PKG_VERSION");

/// How many bytes of pages one hand reads before what came of it is written down: half a
/// second of a processor. It is a page at least.
const AT_ONCE: u64 = 2 << 10;

/// What the work on pages needs to know of this computer.
pub struct Work<'a> {
    /// The rules as they are at this moment.
    pub rules: &'a dyn Fn() -> Rules,
    /// The folders agents keep for the project with this top, outside it.
    pub outside: &'a dyn Fn(&Path) -> Vec<PathBuf>,
    /// The folders in a project that tools keep pages in.
    pub in_project: &'a [&'a str],
    /// On how many threads pages are read.
    pub hands: usize,
    pub reader: &'a (dyn Fn() -> Reader + Sync),
}

/// One small piece of the work. Whether there is more.
pub fn step(conn: &Connection, work: &Work) -> Result<bool> {
    let due = "SELECT id, folder, project, made_by FROM page_place WHERE looked_at <= 0
                ORDER BY used_at DESC LIMIT 1";
    let due = conn.prepare_cached(due)?.query_row([], |r| {
        Ok(Due {
            id: r.get(0)?,
            top: PathBuf::from(r.get::<_, String>(1)?),
            project: r.get(2)?,
            made_by: r.get(3)?,
        })
    });
    if let Some(due) = due.optional()? {
        if let Err(e) = look(conn, work, &due) {
            // It is not tried again before its time.
            conn.execute(
                "UPDATE page_place SET looked_at = ?2, stale = 0 WHERE id = ?1",
                params![due.id, now()],
            )?;
            return Err(e.context(format!("looking at the pages in {}", due.top.display())));
        }
        return Ok(true);
    }
    let whole = "SELECT id FROM page_place p WHERE stale AND NOT EXISTS (
                     SELECT 1 FROM page_file f JOIN page_text t ON t.id = f.text
                      WHERE f.place = p.id AND t.version != ?1)
                  ORDER BY used_at DESC LIMIT 1";
    let whole: Option<i64> = conn
        .prepare_cached(whole)?
        .query_row([finder::VERSION], |r| r.get(0))
        .optional()?;
    if let Some(place) = whole {
        put_on_shelf(conn, place)?;
        return Ok(true);
    }
    read_some(conn, work)
}

/// Takes out what may not be kept any more: folders that are gone, that crag is kept out
/// of now or that nobody used for long, and pages in a part of a project that is left
/// alone. For once in a while. Whether that left something to do.
pub fn sweep(conn: &Connection, rules: &Rules) -> Result<bool> {
    let may = rules.places();
    let mut gone = Vec::new();
    for (n, (id, folder, _, used)) in places(conn)?.into_iter().enumerate() {
        let is_used = n < PLACES && now() - used < UNUSED;
        if !is_used || !Path::new(&folder).is_dir() {
            gone.push(id);
        }
    }
    if !gone.is_empty() {
        overwriting(conn, |conn| forget_places(conn, &gone))?;
    }
    take_out(conn, &|folder| !may.may(Path::new(folder)))
}

// --- The files of a folder

/// A folder whose files have to be looked at.
struct Due {
    id: i64,
    top: PathBuf,
    project: String,
    made_by: String,
}

impl Due {
    /// Whether it is there and crag may look into it.
    fn may_be(&self, rules: &Rules) -> bool {
        let may = rules.places();
        self.top.is_dir() && may.may(&self.top) && may.may(Path::new(&self.project))
    }
}

/// A page as it is in a folder now.
struct Now {
    path: String,
    folder: PathBuf,
    size: u64,
    written: u64,
    /// In seconds. None until it is known.
    changed: Option<u64>,
    text: What,
}

enum What {
    /// It was looked at before, and is as it was.
    Known(i64),
    New(New),
}

struct New {
    key: [u8; 32],
    name: String,
    title: String,
    description: String,
    status: String,
}

/// Which pages a folder has, and which of them wait to be read.
fn look(conn: &Connection, work: &Work, due: &Due) -> Result<()> {
    // Whoever has a page looked at again from now on is seen at the end.
    let begun = "UPDATE page_place SET looked_at = -1 WHERE id = ?1";
    conn.execute(begun, [due.id])?;
    let rules = (work.rules)();
    if !due.may_be(&rules) {
        return overwriting(conn, |conn| forget_places(conn, &[due.id]));
    }
    let top = due.top.as_path();
    let outside = (work.outside)(top);
    let at = which::Where {
        top,
        outside: &outside,
        rules: work.in_project,
    };
    let had = files_of(conn, due.id)?;
    let known = |file: &which::File| -> Option<&Had> {
        let had = had.get(&file.path)?;
        let is_same = had.size == file.size && had.written == file.written;
        (is_same && due.made_by == MADE_BY).then_some(had)
    };
    let mut all: Vec<Now> = Vec::new();
    for file in which::files(&at, &rules.places()) {
        let (changed, text) = match known(&file) {
            Some(had) => (Some(had.changed), What::Known(had.text)),
            None => match without_fault(|| new(&file)).flatten() {
                Some((changed, new)) => (changed, What::New(new)),
                None => continue,
            },
        };
        all.push(Now {
            folder: file.at.parent().unwrap_or(top).to_path_buf(),
            path: file.path,
            size: file.size,
            written: file.written,
            changed,
            text,
        });
    }
    when_changed(conn, due, &mut all)?;
    all.sort_by_cached_key(|page| (std::cmp::Reverse(page.changed), page.path.clone()));
    let mut size = 0;
    let fits = |page: &&Now| {
        size += page.size;
        size <= MOST_TEXT
    };
    let kept = all.iter().take(MOST).take_while(fits).count();
    let left_out = all.split_off(kept).len();
    let folders = serde_json::to_string(&folders_of(&all, &outside))?;

    overwriting(conn, |conn| {
        // Asked once more now that nobody else can write: what is being forgotten at this
        // moment is either not written here, or is erased with the rest.
        let rules = (work.rules)();
        let there = "SELECT 1 FROM page_place WHERE id = ?1";
        if !conn.prepare_cached(there)?.exists([due.id])? || !due.may_be(&rules) {
            return forget_places(conn, &[due.id]);
        }
        let may = rules.places();
        all.retain(|page| {
            let above = page.folder.starts_with(top).then_some(top);
            may.may(&page.folder) && !rules.was_forgotten(&page.folder, above, page.written)
        });
        let mut is_new = false;
        for page in &all {
            let text = match &page.text {
                What::Known(id) => *id,
                What::New(new) => new.put(conn)?,
            };
            let changed = page.changed.unwrap_or_default();
            let before = had.get(&page.path);
            is_new |= before.is_none_or(|had| had.text != text || had.changed != changed);
            conn.prepare_cached(
                "INSERT OR REPLACE INTO page_file (place, path, text, size, written, changed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                due.id,
                page.path,
                text,
                page.size as i64,
                page.written as i64,
                changed as i64
            ])?;
        }
        let there: HashSet<&str> = all.iter().map(|page| page.path.as_str()).collect();
        for gone in had.keys().filter(|path| !there.contains(path.as_str())) {
            is_new = true;
            conn.prepare_cached("DELETE FROM page_file WHERE place = ?1 AND path = ?2")?
                .execute(params![due.id, gone])?;
        }
        let is_stale = is_new || is_damaged(conn, due.id)?;
        conn.execute(
            "UPDATE page_place SET folders = ?2, left_out = ?3, made_by = ?4,
                    stale = (stale OR ?5),
                    looked_at = CASE looked_at WHEN -1 THEN ?6 ELSE looked_at END
              WHERE id = ?1",
            params![due.id, folders, left_out as i64, MADE_BY, is_stale, now()],
        )?;
        let_go(conn)
    })
}

/// What a file says of itself, and when it says it was changed. None when it is no page
/// after all.
fn new(file: &which::File) -> Option<(Option<u64>, New)> {
    let text = read(&file.at).filter(|text| which::says_something(text))?;
    trip(&text, "looked at");
    let of = Text::of(&text);
    let new = New {
        key: key_of(&file.name, &text),
        name: file.name.clone(),
        title: of.title,
        description: of.description,
        status: of.status,
    };
    Some((which::own_date(&text), new))
}

impl New {
    /// The number of this text, which may have been read for another worktree.
    fn put(&self, conn: &Connection) -> Result<i64> {
        let sql = "INSERT INTO page_text (key, name, title, description, status)
                   VALUES (?1, ?2, ?3, ?4, ?5)
                   ON CONFLICT (key) DO UPDATE SET gone_at = NULL RETURNING id";
        let New {
            key,
            name,
            title,
            description,
            status,
        } = self;
        let mut stmt = conn.prepare_cached(sql)?;
        let given = params![key, name, title, description, status];
        Ok(stmt.query_row(given, |r| r.get(0))?)
    }
}

/// Finds out when each page changed that does not say so itself: another worktree with the
/// same text knows, or git does. Only where neither does it is when the file was written,
/// which after a fresh checkout is the same for all.
fn when_changed(conn: &Connection, due: &Due, all: &mut [Now]) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT f.changed FROM page_text t JOIN page_file f ON f.text = t.id
           JOIN page_place p ON p.id = f.place
          WHERE t.key = ?1 AND f.path = ?2 AND p.project = ?3 LIMIT 1",
    )?;
    for page in all.iter_mut().filter(|page| page.changed.is_none()) {
        if let What::New(new) = &page.text {
            let there = stmt.query_row(params![new.key, page.path, due.project], |r| {
                r.get::<_, i64>(0)
            });
            page.changed = there.optional()?.map(|at| at as u64);
        }
    }
    let left = all.iter().filter(|page| page.changed.is_none());
    let left: HashSet<&str> = left.map(|page| page.path.as_str()).collect();
    let committed = which::committed(&due.top, &left);
    for page in all.iter_mut().filter(|page| page.changed.is_none()) {
        let at = committed.get(&page.path).copied();
        page.changed = Some(at.unwrap_or(page.written / 1_000_000));
    }
    Ok(())
}

/// The folders these pages lie in, as an agent is told where the others are: the one that
/// holds all of the project's own, and each of those `outside` that has any.
fn folders_of(all: &[Now], outside: &[PathBuf]) -> Vec<String> {
    let mut own: Option<Vec<&str>> = None;
    let mut others: BTreeSet<String> = BTreeSet::new();
    for page in all {
        let of = outside.iter().find(|top| page.folder.starts_with(top));
        if let Some(top) = of.filter(|_| Path::new(&page.path).is_absolute()) {
            others.insert(crate::paths::slash(top));
            continue;
        }
        let above = page.path.rsplit_once('/').map_or("", |(above, _)| above);
        let parts: Vec<&str> = above.split('/').filter(|part| !part.is_empty()).collect();
        own = Some(match own {
            None => parts,
            Some(mut own) => {
                own.truncate(own.iter().zip(&parts).take_while(|(a, b)| a == b).count());
                own
            }
        });
    }
    let own = own.map(|own| own.join("/"));
    own.into_iter().chain(others).collect()
}

/// Whether the shelf of a place is gone or cannot be read.
fn is_damaged(conn: &Connection, place: i64) -> Result<bool> {
    let sql = "SELECT s.shelf FROM page_place p JOIN page_shelf s ON s.id = p.shelf
                WHERE p.id = ?1";
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([place])?;
    Ok(match rows.next()? {
        Some(row) => !is_whole(row.get_ref(0)?),
        None => true,
    })
}

fn is_whole(shelf: rusqlite::types::ValueRef) -> bool {
    shelf.as_blob().is_ok_and(|b| Shelf::open(b).is_some())
}

// --- Reading

/// A page that waits to be read.
struct Waits {
    text: i64,
    key: Vec<u8>,
    name: String,
    place: i64,
    at: PathBuf,
}

/// Has the networks read a few pages, first those of the folder that was used last.
fn read_some(conn: &Connection, work: &Work) -> Result<bool> {
    let hands = work.hands.max(1);
    let waits = waiting(conn, hands)?;
    if waits.is_empty() {
        return Ok(false);
    }
    let rules = (work.rules)();
    let may = rules.places();
    // One that may not be read any more, or is not what it was, is looked at again.
    let (mut pages, mut other) = (Vec::new(), Vec::new());
    for w in waits {
        let is_ours = w.at.parent().is_some_and(|folder| may.may(folder));
        let text = is_ours.then(|| without_fault(|| read(&w.at)));
        let text = text.flatten().flatten();
        match text.filter(|text| key_of(&w.name, text)[..] == w.key[..]) {
            Some(text) => pages.push((w, text)),
            None => other.push(w.place),
        }
    }
    let next = AtomicUsize::new(0);
    let hand = || {
        let reader = (work.reader)();
        let one = || {
            let (w, text) = pages.get(next.fetch_add(1, Ordering::Relaxed))?;
            // One that the networks cannot take stays without an entry, and is not tried
            // again.
            let entry = without_fault(|| {
                trip(text, "read");
                reader.entry(&Page {
                    // It is given its own as it goes on a shelf.
                    number: 1,
                    path: &w.name,
                    text: &Text::of(text),
                    changed: 0,
                })
            });
            Some((w.text, entry.unwrap_or_default()))
        };
        std::iter::from_fn(one).collect::<Vec<_>>()
    };
    let entries: Vec<(i64, Vec<u8>)> = std::thread::scope(|threads| {
        let hands: Vec<_> = (0..hands.min(pages.len()))
            .map(|_| threads.spawn(hand))
            .collect();
        let done = hands.into_iter().map(|hand| hand.join());
        done.flatten().flatten().collect()
    });
    overwriting(conn, |conn| {
        for (text, entry) in &entries {
            conn.prepare_cached("UPDATE page_text SET entry = ?2, version = ?3 WHERE id = ?1")?
                .execute(params![text, entry, finder::VERSION])?;
        }
        for place in &other {
            conn.prepare_cached("UPDATE page_place SET looked_at = 0 WHERE id = ?1")?
                .execute([place])?;
        }
        Ok(true)
    })
}

/// As many as `hands` read at once: one each, and more of short ones.
fn waiting(conn: &Connection, hands: usize) -> Result<Vec<Waits>> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.id, t.key, t.name, p.id, p.folder, f.path, f.size
           FROM page_place p JOIN page_file f ON f.place = p.id JOIN page_text t ON t.id = f.text
          WHERE p.stale AND t.version != ?1
          ORDER BY p.used_at DESC, f.changed DESC, f.path LIMIT ?2",
    )?;
    let mut rows = stmt.query(params![finder::VERSION, (hands * 8) as i64])?;
    let mut waits: Vec<Waits> = Vec::new();
    let mut size = 0;
    while let Some(row) = rows.next()? {
        let text: i64 = row.get(0)?;
        if waits.iter().any(|w| w.text == text) {
            continue;
        }
        waits.push(Waits {
            text,
            key: row.get(1)?,
            name: row.get(2)?,
            place: row.get(3)?,
            at: Path::new(row.get_ref(4)?.as_str()?).join(row.get_ref(5)?.as_str()?),
        });
        size += row.get::<_, i64>(6)? as u64;
        if waits.len() >= hands && size >= AT_ONCE * hands as u64 {
            break;
        }
    }
    Ok(waits)
}

// --- The shelf

/// The texts of a place, each with when its page changed.
fn numbers(conn: &Connection, place: i64) -> Result<Vec<(i64, i64)>> {
    let sql = "SELECT text, MAX(changed) FROM page_file WHERE place = ?1
                GROUP BY text ORDER BY text";
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map([place], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The shelf that goes by `key`, when it can be read.
fn shelf_of(conn: &Connection, key: &[u8]) -> Result<Option<i64>> {
    let sql = "SELECT id, shelf FROM page_shelf WHERE key = ?1";
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([key])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    Ok(is_whole(row.get_ref(1)?).then_some(row.get(0)?))
}

/// Makes the shelf of a place out of what was read of its pages. Two places with the
/// same pages, changed on the same days, have one together.
fn put_on_shelf(conn: &Connection, place: i64) -> Result<()> {
    let pages = numbers(conn, place)?;
    let mut name = finder::VERSION.to_le_bytes().to_vec();
    for (text, changed) in &pages {
        name.extend(text.to_le_bytes());
        name.extend(changed.to_le_bytes());
    }
    let key = hash(&name);
    let shelf = match shelf_of(conn, &key)? {
        Some(_) => Vec::new(),
        None => match entries(conn, &pages)? {
            Some(entries) => shelf_out_of(entries),
            // One of them has to be read again first.
            None => return Ok(()),
        },
    };
    overwriting(conn, |conn| {
        // Somebody forgot one of them, or the files were looked at once more.
        if numbers(conn, place)? != pages {
            return Ok(());
        }
        let id = match shelf_of(conn, &key)? {
            Some(id) => id,
            None if shelf.is_empty() => return Ok(()),
            None => conn.query_row(
                "INSERT INTO page_shelf (key, shelf) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET shelf = ?2 RETURNING id",
                params![&key[..], shelf],
                |r| r.get(0),
            )?,
        };
        conn.execute(
            "UPDATE page_place SET shelf = ?2, stale = 0 WHERE id = ?1",
            params![place, id],
        )?;
        let_go(conn)
    })
}

/// What was read of these texts, each with its number and its day. None when one of them
/// is damaged, which is then read again.
fn entries(conn: &Connection, pages: &[(i64, i64)]) -> Result<Option<Vec<Vec<u8>>>> {
    let mut out = Vec::with_capacity(pages.len());
    for (text, changed) in pages {
        let sql = "SELECT entry FROM page_text WHERE id = ?1";
        let entry = conn.prepare_cached(sql)?.query_row([text], |r| r.get(0));
        let mut entry: Vec<u8> = entry.optional()?.flatten().unwrap_or_default();
        if entry.is_empty() {
            // The networks could not take it.
            continue;
        }
        let number = u32::try_from(*text).unwrap_or_default();
        if !finder::placed(&mut entry, number, *changed as u64) {
            conn.execute("UPDATE page_text SET version = 0 WHERE id = ?1", [text])?;
            return Ok(None);
        }
        out.push(entry);
    }
    Ok(Some(out))
}

/// The shelf out of `entries`. Where one of them makes that panic, out of the others.
fn shelf_out_of(entries: Vec<Vec<u8>>) -> Vec<u8> {
    let of =
        |entries: &[Vec<u8>]| without_fault(|| finder::shelf(entries.iter().map(Vec::as_slice)));
    of(&entries).unwrap_or_else(|| {
        let mut good = entries;
        good.retain(|entry| of(std::slice::from_ref(entry)).is_some());
        of(&good).unwrap_or_else(|| finder::shelf([]))
    })
}
