//! Parts of the index: made small, and joined as they gather.
//!
//! A part is one row of `seen_part` and, for each of its words or word pieces,
//! one row of `seen_list`: which of its rows have it, each as how many places it
//! stands after the one before, and for passages then what the term weighs there,
//! as [`crag_find::lists`] has it. Four parts of about one size become one, so
//! there are few to look in and no row is moved more than a few times.
//!
//! Parts are joined a few lists at a time, so that nobody waits long for the
//! writer's place and little memory is needed. The new part counts for nothing
//! until it is whole. One left unfinished is thrown away by whoever joins next.

use super::rows::{get, put};
use crate::store::together;
use anyhow::Result;
use rusqlite::{params, Connection};

/// How many parts of about one size wait before they are joined.
pub(super) const TOGETHER: usize = 4;

/// How many lists of each part are joined in one transaction.
const LISTS: usize = 512;

/// What a part is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Of {
    Rows = 0,
    Said = 1,
}

/// A part to be put down.
#[derive(Default)]
pub(super) struct Part {
    /// The lowest number in it.
    pub(super) first: i64,
    pub(super) rows: usize,
    pub(super) words: u64,
    pub(super) facts: Vec<u8>,
    /// Of passages: whose each is, and the turns joined to it.
    pub(super) who: Vec<u8>,
    pub(super) lists: Vec<(u32, Vec<u8>)>,
}

/// A term as it is stored: the same bits, in the four bytes SQLite keeps a small
/// number in.
pub(super) fn stored(term: u32) -> i32 {
    term as i32
}

impl Part {
    /// Put it down, in the caller's transaction.
    pub(super) fn put(&self, conn: &Connection, of: Of) -> Result<()> {
        conn.prepare_cached(
            "INSERT INTO seen_part (said, first, rows, words, facts, who)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![
            of as i64,
            self.first,
            self.rows as i64,
            self.words as i64,
            self.facts,
            self.who
        ])?;
        let id = conn.last_insert_rowid();
        let mut add =
            conn.prepare_cached("INSERT INTO seen_list (part, term, rows) VALUES (?1, ?2, ?3)")?;
        for (term, list) in &self.lists {
            add.execute(params![id, stored(*term), list])?;
        }
        Ok(())
    }
}

/// Join what has gathered, until fewer than [`TOGETHER`] of one size are left.
pub(super) fn gather(conn: &Connection, of: Of) -> Result<()> {
    loop {
        let mut stmt = conn.prepare_cached(
            "SELECT id, rows FROM seen_part WHERE said = ?1 AND rows > 0 ORDER BY id DESC",
        )?;
        let all: Vec<(i64, i64)> = stmt
            .query_map([of as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // From the last one back, while they are of its size.
        let size = all.first().map_or(0, |p| p.1) * TOGETHER as i64 / 2;
        let mut run: Vec<i64> = all
            .iter()
            .take_while(|p| p.1 < size.max(1))
            .map(|p| p.0)
            .collect();
        if run.len() < TOGETHER {
            return Ok(());
        }
        run.reverse();
        if !join(conn, of, &run)? {
            return Ok(());
        }
    }
}

/// `parts`, in this order, as one. False when they changed meanwhile, and then
/// nothing has.
fn join(conn: &Connection, of: Of, parts: &[i64]) -> Result<bool> {
    sweep(conn)?;
    let marks = vec!["?"; parts.len()].join(",");
    let mut new = Part::default();
    // Where each part's rows begin in the new one.
    let mut from = Vec::new();
    for id in parts {
        let (first, rows, words, facts, who): (i64, i64, i64, Vec<u8>, Vec<u8>) = conn
            .prepare_cached("SELECT first, rows, words, facts, who FROM seen_part WHERE id = ?1")?
            .query_row([id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?;
        new.first = if from.is_empty() {
            first
        } else {
            new.first.min(first)
        };
        from.push(new.rows as u64);
        new.rows += rows as usize;
        new.words += words as u64;
        new.facts.extend(facts);
        new.who.extend(who);
    }
    let id = together(conn, |conn| {
        // Its place is taken, and with no rows it is not yet a part.
        conn.execute(
            "INSERT INTO seen_part (said, first, rows, words, facts, who)
             VALUES (?1, ?2, 0, 0, x'', x'')",
            params![of as i64, new.first],
        )?;
        Ok(conn.last_insert_rowid())
    })?;
    let (mut after, mut made) = (i64::MIN, 0);
    loop {
        // The next lists of each part. A term is joined once every part that may
        // have it has shown its lists that far.
        let (mut all, mut upto) = (Vec::new(), i64::MAX);
        for (part, from) in parts.iter().zip(&from) {
            let mut stmt = conn.prepare_cached(
                "SELECT term, rows FROM seen_list WHERE part = ?1 AND term > ?2
                  ORDER BY term LIMIT ?3",
            )?;
            let lists = stmt.query_map(params![part, after, LISTS as i64], |r| {
                Ok((r.get::<_, i64>(0)?, *from, r.get::<_, Vec<u8>>(1)?))
            })?;
            let lists = lists.collect::<rusqlite::Result<Vec<_>>>()?;
            if lists.len() == LISTS {
                upto = upto.min(lists[LISTS - 1].0);
            }
            all.extend(lists);
        }
        all.retain(|l| l.0 <= upto);
        if all.is_empty() {
            break;
        }
        all.sort_by_key(|l| (l.0, l.1));
        let is_mine = together(conn, |conn| {
            // Whoever takes rows out throws it away meanwhile.
            let is_mine = conn
                .prepare_cached("SELECT 1 FROM seen_part WHERE id = ?1 AND rows = 0")?
                .exists([id])?;
            let mut add = conn
                .prepare_cached("INSERT INTO seen_list (part, term, rows) VALUES (?1, ?2, ?3)")?;
            for same in all.chunk_by(|a, b| a.0 == b.0).filter(|_| is_mine) {
                let lists = same.iter().map(|l| (l.1, l.2.as_slice()));
                add.execute(params![id, same[0].0, one_list(lists, of == Of::Said)])?;
                made += 1;
            }
            Ok(is_mine)
        })?;
        if !is_mine {
            return Ok(false);
        }
        after = upto;
        if upto == i64::MAX {
            break;
        }
    }
    let whole = together(conn, |conn| {
        // One that a row was taken out of has fewer of them, each at another place.
        let (there, rows): (i64, i64) = conn.query_row(
            &format!(
                "SELECT COUNT(*), COALESCE(SUM(rows), 0) FROM seen_part
                  WHERE rows > 0 AND id IN ({marks})"
            ),
            rusqlite::params_from_iter(parts),
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let lists: i64 = conn.query_row(
            "SELECT COUNT(*) FROM seen_list WHERE part = ?1",
            [id],
            |r| r.get(0),
        )?;
        if there as usize != parts.len() || rows as usize != new.rows || lists != made {
            return Ok(false);
        }
        let took = conn.execute(
            "UPDATE seen_part SET rows = ?2, words = ?3, facts = ?4, who = ?5
              WHERE id = ?1 AND rows = 0",
            params![id, new.rows as i64, new.words as i64, new.facts, new.who],
        )?;
        if took == 1 {
            conn.execute(
                &format!("DELETE FROM seen_part WHERE id IN ({marks})"),
                rusqlite::params_from_iter(parts),
            )?;
        }
        Ok(took == 1)
    })?;
    sweep(conn)?;
    Ok(whole)
}

/// One list out of several, each with the place its part begins at.
fn one_list<'a>(lists: impl Iterator<Item = (u64, &'a [u8])>, weighed: bool) -> Vec<u8> {
    let (mut out, mut last) = (Vec::new(), 0);
    for (from, list) in lists {
        let (mut at, mut place) = (0, from);
        while let Some(step) = get(list, &mut at) {
            place += step;
            put(&mut out, place - last);
            last = place;
            if weighed {
                out.extend(list.get(at));
                at += 1;
            }
        }
    }
    out
}

/// Throw away the lists of parts that are no more, and of those left unfinished.
pub(super) fn sweep(conn: &Connection) -> Result<()> {
    together(conn, |conn| {
        conn.execute("DELETE FROM seen_part WHERE rows = 0", [])?;
        Ok(())
    })?;
    let mut last = i64::MIN;
    loop {
        let part: Option<i64> = conn
            .prepare_cached("SELECT MIN(part) FROM seen_list WHERE part > ?1")?
            .query_row([last], |r| r.get(0))?;
        let Some(part) = part else { return Ok(()) };
        last = part;
        let there = conn
            .prepare_cached("SELECT 1 FROM seen_part WHERE id = ?1")?
            .exists([part])?;
        let mut gone = if there { 0 } else { 1 };
        while gone > 0 {
            gone = together(conn, |conn| {
                Ok(conn
                    .prepare_cached(
                        "DELETE FROM seen_list WHERE part = ?1 AND term <= (SELECT MAX(term) FROM
                           (SELECT term FROM seen_list WHERE part = ?1 ORDER BY term LIMIT 4096))",
                    )?
                    .execute([part])?)
            })?;
        }
    }
}
