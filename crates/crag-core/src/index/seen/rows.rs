//! A row as it is packed, what is known of a packed row without unpacking it,
//! and the one way rows are read wherever they are.
//!
//! A block is rows one after another: how much larger its number is than the one
//! before, then each column, `0` for none, else its length plus one and its
//! bytes. A part has [`FACTS`] bytes of each of its rows: enough to say which
//! ones a question of [`Which`] is about, so that only their blocks are opened.

use super::{at_one_moment, Row};
use crate::observe::Seen;
use crate::store::pack::{pack, unpack};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The columns [`row`] reads, in its order.
pub(super) const COLUMNS: &str =
    "id, seen_at, folder, project, harness, session_id, seen, tool, subject, text, said_by";

/// How much text one block holds before it is packed: enough of the like together
/// to pack well, little enough to open for one row.
pub(super) const BLOCK: usize = 128 << 10;

pub(super) fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        seen_at: r.get(1)?,
        folder: r.get(2)?,
        project: r.get(3)?,
        harness: r.get(4)?,
        session_id: r.get(5)?,
        seen: r.get(6)?,
        tool: r.get(7)?,
        subject: r.get(8)?,
        text: r.get(9)?,
        said_by: r.get(10)?,
    })
}

/// A whole number, seven bits a byte, the low ones first.
pub(super) fn put(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub(super) fn get(b: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let c = *b.get(*at)?;
        *at += 1;
        v |= u64::from(c & 0x7f) << shift;
        if c < 0x80 {
            return Some(v);
        }
    }
    None
}

impl Row {
    fn columns(&self) -> [Option<&str>; 10] {
        [
            Some(&self.seen_at),
            Some(&self.folder),
            self.project.as_deref(),
            self.harness.as_deref(),
            self.session_id.as_deref(),
            Some(&self.seen),
            self.tool.as_deref(),
            self.subject.as_deref(),
            Some(&self.text),
            self.said_by.as_deref(),
        ]
    }

    /// About how many bytes it is before packing.
    pub(super) fn size(&self) -> usize {
        self.columns().iter().flatten().map(|c| c.len() + 2).sum()
    }
}

/// `rows`, in order of number, as one block.
pub(super) fn to_block(rows: &[Row]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(rows.iter().map(Row::size).sum::<usize>() + 16);
    let mut last = 0;
    for r in rows {
        put(&mut out, (r.id - last) as u64);
        last = r.id;
        for c in r.columns() {
            match c {
                None => out.push(0),
                Some(c) => {
                    put(&mut out, c.len() as u64 + 1);
                    out.extend_from_slice(c.as_bytes());
                }
            }
        }
    }
    pack(&out)
}

/// The rows of a block. One that is damaged is an error, never fewer rows.
pub(super) fn from_block(block: &[u8]) -> Result<Vec<Row>> {
    let b = unpack(block)?;
    let (mut out, mut at, mut last) = (Vec::new(), 0, 0i64);
    let short = "a packed block that ends within a row";
    while at < b.len() {
        last += get(&b, &mut at).context(short)? as i64;
        let mut columns: [Option<String>; 10] = Default::default();
        for c in &mut columns {
            let Some(n) = (get(&b, &mut at).context(short)? as usize).checked_sub(1) else {
                continue;
            };
            let bytes = at.checked_add(n).and_then(|end| b.get(at..end));
            *c = Some(std::str::from_utf8(bytes.context(short)?)?.to_string());
            at += n;
        }
        let [seen_at, folder, project, harness, session_id, seen, tool, subject, text, said_by] =
            columns;
        let empty = "a packed row without what every row has";
        out.push(Row {
            id: last,
            seen_at: seen_at.context(empty)?,
            folder: folder.context(empty)?,
            project,
            harness,
            session_id,
            seen: seen.context(empty)?,
            tool,
            subject,
            text: text.context(empty)?,
            said_by,
        });
    }
    Ok(out)
}

/// The length of a row's facts.
pub(super) const FACTS: usize = 19;

/// What a part knows of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fact {
    pub(super) id: u32,
    /// When it was seen, in seconds since 1970.
    pub(super) at: u32,
    pub(super) session: u32,
    /// The number of its folder, project and harness in `seen_folder`.
    pub(super) place: u32,
    /// How many words it has.
    pub(super) words: u16,
    pub(super) seen: u8,
}

impl Fact {
    pub(super) fn put(&self, out: &mut Vec<u8>) {
        for n in [self.id, self.at, self.session, self.place] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.extend_from_slice(&self.words.to_le_bytes());
        out.push(self.seen);
    }

    fn of(b: &[u8; FACTS]) -> Fact {
        let n = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Fact {
            id: n(0),
            at: n(4),
            session: n(8),
            place: n(12),
            words: u16::from_le_bytes([b[16], b[17]]),
            seen: b[18],
        }
    }
}

/// The rows of a part, in order of number.
pub(super) fn facts(b: &[u8]) -> impl DoubleEndedIterator<Item = Fact> + '_ {
    b.as_chunks().0.iter().map(Fact::of)
}

/// What kind of thing was seen, in a byte: its place here, ...
const KINDS: [Seen; 3] = [Seen::Tool, Seen::Message, Seen::Reply];
/// ... but for a message no one had signed when it was packed. It stays that way
/// once it is signed: its block is then opened for nothing.
const UNSIGNED: u8 = 3;

fn kind_of(seen: Seen) -> u8 {
    KINDS
        .iter()
        .position(|k| *k == seen)
        .map_or(u8::MAX, |i| i as u8)
}

pub(super) fn kind(r: &Row) -> u8 {
    match KINDS.iter().position(|k| k.as_str() == r.seen) {
        Some(1) if r.said_by.is_none() => UNSIGNED,
        at => at.map_or(u8::MAX, |i| i as u8),
    }
}

/// A name as a number: enough to pass over almost every row of another session.
/// Two may share one, so a row that is found is asked its name again.
pub(super) fn number(name: &str) -> u32 {
    let h = name.bytes().fold(0x811c_9dc5u32, |h, c| {
        (h ^ u32::from(c)).wrapping_mul(0x0100_0193)
    });
    h.max(1)
}

/// The number the folder, project and harness of `r` go by, given on first sight.
pub(super) fn place(conn: &Connection, r: &Row) -> Result<u32> {
    let of = [
        r.folder.as_str(),
        r.project.as_deref().unwrap_or_default(),
        r.harness.as_deref().unwrap_or_default(),
    ];
    let known = |conn: &Connection| {
        conn.prepare_cached(
            "SELECT id FROM seen_folder WHERE name = ?1 AND project = ?2 AND harness = ?3",
        )?
        .query_row(of, |r| r.get(0))
        .optional()
    };
    if let Some(id) = known(conn)? {
        return Ok(id);
    }
    conn.prepare_cached("INSERT INTO seen_folder (name, project, harness) VALUES (?1, ?2, ?3)")?
        .execute(of)?;
    Ok(u32::try_from(conn.last_insert_rowid())?)
}

/// A folder with whose it is.
pub(super) struct Place {
    pub(super) id: u32,
    pub(super) folder: String,
    pub(super) project: String,
    pub(super) harness: String,
}

pub(super) fn places(conn: &Connection) -> Result<Vec<Place>> {
    let mut stmt = conn.prepare_cached("SELECT id, name, project, harness FROM seen_folder")?;
    let rows = stmt.query_map([], |r| {
        Ok(Place {
            id: r.get(0)?,
            folder: r.get(1)?,
            project: r.get(2)?,
            harness: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Whether `folder` is `base` or below it. As SQLite's `LIKE` has it, a letter is
/// the same letter in either case.
pub(super) fn under(folder: &str, base: &str) -> bool {
    let (f, b) = (folder.as_bytes(), base.as_bytes());
    folder == base
        || (f.len() > b.len() && f[b.len()] == b'/' && f[..b.len()].eq_ignore_ascii_case(b))
}

/// Rows by their numbers, wherever they are. The last block opened stays open:
/// rows wanted together are mostly in one.
pub(super) struct Rows<'a> {
    conn: &'a Connection,
    open: Vec<Row>,
}

impl<'a> Rows<'a> {
    pub(super) fn new(conn: &'a Connection) -> Self {
        Rows {
            conn,
            open: Vec::new(),
        }
    }

    pub(super) fn get(&mut self, id: i64) -> Result<Option<Row>> {
        let waiting = self
            .conn
            .prepare_cached(&format!("SELECT {COLUMNS} FROM observations WHERE id = ?1"))?
            .query_row([id], row)
            .optional()?;
        match waiting {
            Some(r) => Ok(Some(r)),
            None => self.packed(id),
        }
    }

    /// The same, for a row that is known to be packed.
    pub(super) fn packed(&mut self, id: i64) -> Result<Option<Row>> {
        let at = |rows: &[Row]| rows.binary_search_by_key(&id, |r| r.id).ok();
        if at(&self.open).is_none() {
            let block: Option<Vec<u8>> = self
                .conn
                .prepare_cached(
                    "SELECT data FROM seen_block WHERE first <= ?1 ORDER BY first DESC LIMIT 1",
                )?
                .query_row([id], |r| r.get(0))
                .optional()?;
            match block {
                Some(b) => self.open = from_block(&b)?,
                None => return Ok(None),
            }
        }
        Ok(at(&self.open).map(|i| self.open[i].clone()))
    }
}

/// The row with this number, waiting or packed.
pub(crate) fn by_id(conn: &Connection, id: i64) -> Result<Option<Row>> {
    at_one_moment(conn, |conn| Rows::new(conn).get(id))
}

/// The rows with these numbers that are there, in order.
pub(crate) fn by_ids(conn: &Connection, ids: &BTreeSet<i64>) -> Result<Vec<Row>> {
    at_one_moment(conn, |conn| {
        let mut rows = Rows::new(conn);
        let found = ids.iter().filter_map(|id| rows.get(*id).transpose());
        found.collect()
    })
}

/// Which rows are wanted. What is left empty is not asked.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Which<'a> {
    pub(crate) session: Option<&'a str>,
    /// Of any of these.
    pub(crate) sessions: Option<&'a BTreeSet<&'a str>>,
    /// Of any session that has a name, except this one.
    pub(crate) not_session: Option<&'a str>,
    /// Seen from this folder or below it.
    pub(crate) under: Option<&'a str>,
    pub(crate) harness: Option<&'a str>,
    pub(crate) seen: Option<Seen>,
    /// Only messages of which nobody said who wrote them.
    pub(crate) unsigned: bool,
    /// Only what an import brought in, or only what it did not.
    pub(crate) imported: Option<bool>,
    /// Seen in one of these stretches of time, in microseconds since the epoch.
    pub(crate) during: Option<&'a [(u64, u64)]>,
}

impl Which<'_> {
    fn sql(&self) -> (String, Vec<String>) {
        let (mut sql, mut args) = (String::from("1"), Vec::new());
        let mut and = |test: &str, with: &[&str]| {
            sql.push_str(" AND ");
            sql.push_str(test);
            args.extend(with.iter().map(|w| w.to_string()));
        };
        if let Some(s) = self.session {
            and("session_id = ?", &[s]);
        }
        if let Some(s) = self.not_session {
            and("session_id != ?", &[s]);
        }
        if let Some(f) = self.under {
            let below = f.replace('\\', "\\\\").replace('%', "\\%");
            let below = format!("{}/%", below.replace('_', "\\_"));
            and("(folder = ? OR folder LIKE ? ESCAPE '\\')", &[f, &below]);
        }
        if let Some(h) = self.harness {
            and("harness = ?", &[h]);
        }
        if let Some(k) = self.seen {
            and("seen = ?", &[k.as_str()]);
        }
        if self.unsigned {
            and("seen = 'message' AND said_by IS NULL", &[]);
        }
        (sql, args)
    }

    fn is(&self, r: &Row) -> bool {
        let same = |a: Option<&str>, b: &Option<String>| a.is_none_or(|a| b.as_deref() == Some(a));
        same(self.session, &r.session_id)
            && self.is_among(r)
            && same(self.harness, &r.harness)
            && self
                .not_session
                .is_none_or(|s| r.session_id.as_deref().is_some_and(|t| t != s))
            && self.under.is_none_or(|f| under(&r.folder, f))
            && self.seen.is_none_or(|k| k.as_str() == r.seen)
            && (!self.unsigned || kind(r) == UNSIGNED)
            && self.is_during(r)
    }

    fn is_among(&self, r: &Row) -> bool {
        let session = r.session_id.as_deref();
        self.sessions
            .is_none_or(|all| session.is_some_and(|session| all.contains(session)))
    }

    fn is_during(&self, r: &Row) -> bool {
        self.during.is_none_or(|all| {
            let at = crate::store::stamp::parse_iso_micros(&r.seen_at);
            at.is_some_and(|at| all.iter().any(|(from, to)| (*from..=*to).contains(&at)))
        })
    }

    /// Whether a row with this number came from where it is wanted from.
    fn is_from(&self, conn: &Connection) -> Result<impl Fn(i64) -> bool> {
        let imported = match self.imported {
            Some(is) => Some((is, super::Imported::of(conn)?)),
            None => None,
        };
        Ok(move |id| imported.as_ref().is_none_or(|(is, all)| all.has(id) == *is))
    }

    /// Whether a packed row may be one, by what its part knows of it.
    fn may_be_packed(&self, conn: &Connection) -> Result<impl Fn(&Fact) -> bool + '_> {
        let here = places(conn)?.into_iter().filter(|p| {
            self.under.is_none_or(|f| under(&p.folder, f))
                && self.harness.is_none_or(|h| h == p.harness)
        });
        let here: HashSet<u32> = here.map(|p| p.id).collect();
        let session = self.session.map(number);
        let sessions = self.sessions.map(|all| {
            let numbers = all.iter().map(|session| number(session));
            numbers.collect::<HashSet<u32>>()
        });
        Ok(move |r: &Fact| {
            session.is_none_or(|s| s == r.session)
                && sessions.as_ref().is_none_or(|all| all.contains(&r.session))
                && self.may_be(r.seen)
                && self.may_be_during(r.at)
                && here.contains(&r.place)
        })
    }

    /// Whether a packed row may be one, by the second it was seen in.
    fn may_be_during(&self, at: u32) -> bool {
        let second = |micros: u64| micros / 1_000_000;
        self.during.is_none_or(|all| {
            let mut all = all.iter();
            all.any(|(from, to)| (second(*from)..=second(*to)).contains(&u64::from(at)))
        })
    }

    /// Whether a packed row may be one, by what kind of thing it is.
    fn may_be(&self, seen: u8) -> bool {
        match self.seen {
            _ if self.unsigned => seen == UNSIGNED,
            None => true,
            Some(k) => {
                let same = KINDS.get(usize::from(seen)) == Some(&k);
                same || k == Seen::Message && seen == UNSIGNED
            }
        }
    }
}

/// The wanted rows that are not packed yet, the newest first, until `f` says that is
/// enough. Whether it never did.
fn waiting(
    conn: &Connection,
    which: &Which,
    is_from: &dyn Fn(i64) -> bool,
    f: &mut dyn FnMut(Row) -> Result<bool>,
) -> Result<bool> {
    let (tests, args) = which.sql();
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM observations WHERE {tests} ORDER BY id DESC"
    ))?;
    let mut waiting = stmt.query(rusqlite::params_from_iter(args))?;
    while let Some(r) = waiting.next()? {
        let r = row(r)?;
        if is_from(r.id) && which.is_among(&r) && which.is_during(&r) && !f(r)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// When the first and the last of the wanted rows were seen, in microseconds since the
/// epoch. What a part knows of its rows says it to the second, so that of a session of
/// any length only two rows are unpacked.
pub(crate) fn span(conn: &Connection, which: &Which) -> Result<Option<(u64, u64)>> {
    let at = |r: &Row| crate::store::stamp::parse_iso_micros(&r.seen_at);
    at_one_moment(conn, |conn| {
        let is_from = which.is_from(conn)?;
        let mut ends = Vec::new();
        waiting(conn, which, &is_from, &mut |r| {
            ends.extend(at(&r));
            Ok(true)
        })?;
        let may_be = which.may_be_packed(conn)?;
        let mut some = Vec::new();
        let mut parts =
            conn.prepare_cached("SELECT facts FROM seen_part WHERE said = 0 AND rows > 0")?;
        let mut parts = parts.query([])?;
        while let Some(p) = parts.next()? {
            let facts = facts(p.get_ref(0)?.as_blob()?);
            some.extend(facts.filter(|r| may_be(r) && is_from(i64::from(r.id))));
        }
        some.sort_unstable_by_key(|r| (r.at, r.id));
        let mut rows = Rows::new(conn);
        let mut first = |some: &mut dyn Iterator<Item = &Fact>| -> Result<Option<u64>> {
            for r in some {
                let found = rows.packed(i64::from(r.id))?.filter(|r| which.is(r));
                if let Some(at) = found.as_ref().and_then(at) {
                    return Ok(Some(at));
                }
            }
            Ok(None)
        };
        ends.extend(first(&mut some.iter())?);
        ends.extend(first(&mut some.iter().rev())?);
        Ok(ends.iter().min().copied().zip(ends.iter().max().copied()))
    })
}

/// Every row that is wanted, the newest first, until `f` says that is enough.
pub(crate) fn newest(
    conn: &Connection,
    which: &Which,
    mut f: impl FnMut(Row) -> Result<bool>,
) -> Result<()> {
    at_one_moment(conn, |conn| {
        let is_from = which.is_from(conn)?;
        if !waiting(conn, which, &is_from, &mut f)? {
            return Ok(());
        }
        let may_be = which.may_be_packed(conn)?;
        let mut rows = Rows::new(conn);
        let mut parts = conn.prepare_cached(
            "SELECT facts FROM seen_part WHERE said = 0 AND rows > 0 ORDER BY first DESC",
        )?;
        let mut parts = parts.query([])?;
        while let Some(p) = parts.next()? {
            let some = facts(p.get_ref(0)?.as_blob()?).rev();
            let some = some.filter(|r| may_be(r) && is_from(i64::from(r.id)));
            for r in some {
                let found = rows.packed(i64::from(r.id))?.filter(|r| which.is(r));
                if let Some(r) = found {
                    if !f(r)? {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    })
}

/// Whether anything was said in the session of `row` after row `after` and before it. What
/// came without a session is asked about by its folder.
pub(super) fn said_between(conn: &Connection, after: i64, row: &Row) -> Result<bool> {
    let (is_theirs, whose) = match &row.session_id {
        Some(session) => ("session_id = ?3", session),
        None => ("session_id IS NULL AND folder = ?3", &row.folder),
    };
    let waits = conn
        .prepare_cached(&format!(
            "SELECT 1 FROM observations WHERE id > ?1 AND id < ?2 AND {is_theirs}
                AND seen IN ('message', 'reply') LIMIT 1"
        ))?
        .exists(rusqlite::params![after, row.id, whose])?;
    // The oldest are packed first: with one that old here, nothing after it is packed.
    let mut one_as_old =
        conn.prepare_cached("SELECT 1 FROM observations WHERE id <= ?1 LIMIT 1")?;
    if waits || one_as_old.exists([after])? {
        return Ok(waits);
    }
    let session = row.session_id.as_deref().map_or(0, number);
    let here: Option<HashSet<u32>> = match &row.session_id {
        Some(_) => None,
        None => {
            let places = places(conn)?.into_iter();
            let here = places.filter(|p| p.folder == row.folder).map(|p| p.id);
            Some(here.collect())
        }
    };
    let mut parts = conn.prepare_cached(
        "SELECT facts FROM seen_part WHERE said = 0 AND rows > 0 ORDER BY first DESC",
    )?;
    let mut parts = parts.query([])?;
    while let Some(p) = parts.next()? {
        let of = p.get_ref(0)?.as_blob()?;
        let mut since = facts(of).rev().take_while(|f| i64::from(f.id) > after);
        if since.any(|f| {
            let is_said =
                [kind_of(Seen::Message), kind_of(Seen::Reply), UNSIGNED].contains(&f.seen);
            is_said
                && f.session == session
                && here.as_ref().is_none_or(|here| here.contains(&f.place))
                && i64::from(f.id) < row.id
        }) {
            return Ok(true);
        }
        if facts(of).next().is_some_and(|f| i64::from(f.id) <= after) {
            break;
        }
    }
    Ok(false)
}

/// When each folder `harness` worked in was last seen, in seconds since 1970, for
/// those packed that were seen after `since`.
pub(crate) fn last_in_folders(
    conn: &Connection,
    harness: &str,
    since: u32,
) -> Result<HashMap<String, u32>> {
    let of: HashMap<u32, String> = places(conn)?
        .into_iter()
        .filter(|p| p.harness == harness)
        .map(|p| (p.id, p.folder))
        .collect();
    let mut out = HashMap::new();
    let mut parts =
        conn.prepare_cached("SELECT facts FROM seen_part WHERE said = 0 AND rows > 0")?;
    let mut parts = parts.query([])?;
    while let Some(p) = parts.next()? {
        for r in facts(p.get_ref(0)?.as_blob()?).filter(|r| r.at > since) {
            if let Some(folder) = of.get(&r.place) {
                let at = out.entry(folder.clone()).or_insert(r.at);
                *at = r.at.max(*at);
            }
        }
    }
    Ok(out)
}

/// Say who wrote each of these messages, by number. Writes; a packed one is
/// unpacked, signed and packed again.
pub(crate) fn sign(conn: &Connection, by: &[(i64, String)]) -> Result<()> {
    crate::store::together(conn, |conn| {
        let mut packed: std::collections::BTreeMap<i64, Vec<&(i64, String)>> = Default::default();
        for one in by {
            let waiting = conn
                .prepare_cached("UPDATE observations SET said_by = ?2 WHERE id = ?1")?
                .execute(rusqlite::params![one.0, one.1])?;
            if waiting == 0 {
                let block = conn
                    .prepare_cached("SELECT MAX(first) FROM seen_block WHERE first <= ?1")?
                    .query_row([one.0], |r| r.get::<_, Option<i64>>(0))?;
                if let Some(first) = block {
                    packed.entry(first).or_default().push(one);
                }
            }
        }
        for (first, by) in packed {
            let data: Vec<u8> = conn
                .prepare_cached("SELECT data FROM seen_block WHERE first = ?1")?
                .query_row([first], |r| r.get(0))?;
            let mut rows = from_block(&data)?;
            for (id, name) in by {
                if let Ok(i) = rows.binary_search_by_key(id, |r| r.id) {
                    rows[i].said_by = Some(name.clone());
                }
            }
            let data = to_block(&rows)?;
            anyhow::ensure!(from_block(&data)? == rows, "a block packed again differs");
            conn.prepare_cached("UPDATE seen_block SET data = ?2 WHERE first = ?1")?
                .execute(rusqlite::params![first, data])?;
        }
        Ok(())
    })
}
