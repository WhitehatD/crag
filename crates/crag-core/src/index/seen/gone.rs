//! Rows taken out again: of an import that is undone, and of what a person has
//! crag forget.
//!
//! Nothing of them stays: not the row, not its words in a list, not a passage it
//! is part of. The turns of a passage that are left are cut into passages again.

use super::parts::Of;
use super::rows::{self, get, put};
use super::{talk, Row};
use crate::store::together;
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use std::collections::HashSet;

/// Take out every row from number `first` to `last` that `is_gone` says it of, one
/// block or part at a time, so that others get their turn to write between them.
/// Stopped anywhere, it is asked again, and does what is left. Returns the rows
/// that were taken out.
pub fn take_out(
    conn: &Connection,
    (first, last): (i64, i64),
    is_gone: impl Fn(&Row) -> bool,
) -> Result<Vec<Row>> {
    let gone = which(conn, first, last, &is_gone)?;
    if gone.is_empty() {
        return Ok(gone);
    }
    let ids: HashSet<i64> = gone.iter().map(|r| r.id).collect();
    // What a row is found by goes first: while the row is there, the next call
    // finds it again.
    talk::take_out(conn, &ids)?;
    from_parts(conn, &ids)?;
    from_blocks(conn, first, last, &ids)?;
    overwriting(conn, |conn| {
        for id in &ids {
            conn.prepare_cached("DELETE FROM observations WHERE id = ?1")?
                .execute([id])?;
        }
        unused_folders(conn)
    })?;
    Ok(gone)
}

/// The names of folders nothing is left of go as well.
fn unused_folders(conn: &Connection) -> Result<()> {
    let mut used: HashSet<u32> = HashSet::new();
    for part in parts(conn, Of::Rows)? {
        let facts = facts_of(conn, part)?.unwrap_or_default();
        used.extend(rows::facts(&facts).map(|fact| fact.place));
    }
    // A row that waits is in no part yet, and what was said in it can have the number.
    let mut waits = conn.prepare_cached(
        "SELECT 1 FROM observations WHERE folder = ?1 AND COALESCE(project, '') = ?2
            AND COALESCE(harness, '') = ?3 LIMIT 1",
    )?;
    for place in rows::places(conn)? {
        if !used.contains(&place.id)
            && !waits.exists([&place.folder, &place.project, &place.harness])?
        {
            conn.prepare_cached("DELETE FROM seen_folder WHERE id = ?1")?
                .execute([place.id])?;
        }
    }
    Ok(())
}

/// The rows there are from `first` to `last` that `is_gone` says it of.
fn which(
    conn: &Connection,
    first: i64,
    last: i64,
    is_gone: &impl Fn(&Row) -> bool,
) -> Result<Vec<Row>> {
    let mut gone = Vec::new();
    let mut take = |row: Row| {
        if (first..=last).contains(&row.id) && is_gone(&row) {
            gone.push(row);
        }
    };
    let mut stmt = conn.prepare(
        "SELECT data FROM seen_block WHERE first <= ?2 AND first >=
           COALESCE((SELECT MAX(first) FROM seen_block WHERE first <= ?1), 0)",
    )?;
    let mut blocks = stmt.query([first, last])?;
    while let Some(b) = blocks.next()? {
        rows::from_block(b.get_ref(0)?.as_blob()?)?
            .into_iter()
            .for_each(&mut take);
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM observations WHERE id BETWEEN ?1 AND ?2",
        rows::COLUMNS
    ))?;
    let mut waiting = stmt.query([first, last])?;
    while let Some(r) = waiting.next()? {
        take(rows::row(r)?);
    }
    Ok(gone)
}

/// Run `f` in a transaction in which what is deleted is overwritten in the file.
pub(super) fn overwriting<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    let set = |to: i64| conn.query_row(&format!("PRAGMA secure_delete = {to}"), [], |_| Ok(()));
    let was = conn.query_row("PRAGMA secure_delete", [], |r| r.get(0))?;
    set(1)?;
    let done = together(conn, f);
    set(was)?;
    done
}

/// Each block with one of `gone`, packed again without them.
fn from_blocks(conn: &Connection, first: i64, last: i64, gone: &HashSet<i64>) -> Result<()> {
    let blocks: Vec<i64> = conn
        .prepare(
            "SELECT first FROM seen_block WHERE first <= ?2 AND first >=
               COALESCE((SELECT MAX(first) FROM seen_block WHERE first <= ?1), 0)",
        )?
        .query_map([first, last], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for block in blocks {
        overwriting(conn, |conn| {
            let data: Vec<u8> = conn
                .prepare_cached("SELECT data FROM seen_block WHERE first = ?1")?
                .query_row([block], |r| r.get(0))?;
            let all = rows::from_block(&data)?;
            let left: Vec<Row> = all
                .iter()
                .filter(|r| !gone.contains(&r.id))
                .cloned()
                .collect();
            if left.len() == all.len() {
                return Ok(());
            }
            conn.execute("DELETE FROM seen_block WHERE first = ?1", [block])?;
            if let Some(new) = left.first() {
                let data = rows::to_block(&left)?;
                ensure!(
                    rows::from_block(&data)? == left,
                    "a block packed again differs"
                );
                conn.execute(
                    "INSERT INTO seen_block (first, rows, data) VALUES (?1, ?2, ?3)",
                    params![new.id, left.len() as i64, data],
                )?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Each part of rows with one of `gone`, without them. One that somebody is making of
/// others has their words already, so it goes, and is made another time.
fn from_parts(conn: &Connection, gone: &HashSet<i64>) -> Result<()> {
    overwriting(conn, super::parts::sweep)?;
    for part in parts(conn, Of::Rows)? {
        overwriting(conn, |conn| {
            let facts: Option<Vec<u8>> = facts_of(conn, part)?;
            let Some(facts) = facts else { return Ok(()) };
            let all: Vec<rows::Fact> = rows::facts(&facts).collect();
            let stays: Vec<bool> = all.iter().map(|f| !gone.contains(&f.id.into())).collect();
            if stays.iter().all(|s| *s) {
                return Ok(());
            }
            let (mut left, mut words) = (Vec::new(), 0u64);
            for (fact, stays) in all.iter().zip(&stays) {
                match stays {
                    true => fact.put(&mut left),
                    false => words += u64::from(fact.words),
                }
            }
            shrink(conn, part, &stays, false)?;
            conn.execute(
                "UPDATE seen_part SET rows = ?2, words = MAX(0, words - ?3), facts = ?4 WHERE id = ?1",
                params![
                    part,
                    stays.iter().filter(|s| **s).count() as i64,
                    words as i64,
                    left
                ],
            )?;
            // One with no rows is one that is being made, which nobody is doing here.
            conn.execute("DELETE FROM seen_part WHERE id = ?1 AND rows = 0", [part])?;
            Ok(())
        })?;
    }
    Ok(())
}

/// The parts of rows, or of what was said.
pub(super) fn parts(conn: &Connection, of: Of) -> Result<Vec<i64>> {
    let mut stmt =
        conn.prepare_cached("SELECT id FROM seen_part WHERE said = ?1 AND rows > 0 ORDER BY id")?;
    let ids = stmt.query_map([of as i64], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn facts_of(conn: &Connection, part: i64) -> Result<Option<Vec<u8>>> {
    use rusqlite::OptionalExtension;
    let facts = conn
        .prepare_cached("SELECT facts FROM seen_part WHERE id = ?1")?
        .query_row([part], |r| r.get(0))
        .optional()?;
    Ok(facts)
}

/// Every list of a part without the places that do not stay, the others moved up.
pub(super) fn shrink(conn: &Connection, part: i64, stays: &[bool], weighed: bool) -> Result<()> {
    let mut to = Vec::with_capacity(stays.len());
    let mut next = 0u64;
    for stays in stays {
        to.push(stays.then_some(next));
        next += u64::from(*stays);
    }
    let lists: Vec<(i64, Vec<u8>)> = conn
        .prepare_cached("SELECT term, rows FROM seen_list WHERE part = ?1")?
        .query_map([part], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (term, list) in lists {
        let left = moved_up(&list, &to, weighed);
        if left.is_empty() {
            conn.prepare_cached("DELETE FROM seen_list WHERE part = ?1 AND term = ?2")?
                .execute([part, term])?;
        } else if left != list {
            conn.prepare_cached("UPDATE seen_list SET rows = ?3 WHERE part = ?1 AND term = ?2")?
                .execute(params![part, term, left])?;
        }
    }
    Ok(())
}

/// `list` with each place where `to` says it is now, and without those it has none
/// for. One that is `weighed` has a byte after each.
fn moved_up(list: &[u8], to: &[Option<u64>], weighed: bool) -> Vec<u8> {
    let (mut out, mut last) = (Vec::with_capacity(list.len()), 0);
    let (mut at, mut place) = (0, 0u64);
    while let Some(step) = get(list, &mut at) {
        place += step;
        let weight = list.get(at).filter(|_| weighed);
        at += usize::from(weighed);
        if let Some(Some(now)) = to.get(place as usize) {
            put(&mut out, now - last);
            last = *now;
            out.extend(weight);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_keeps_who_stays_where_they_are_now() {
        let mut list = Vec::new();
        for (step, weight) in [(0, 7), (2, 8), (1, 9), (200, 10)] {
            put(&mut list, step);
            list.push(weight);
        }
        // Places 0, 2, 3 and 203 of 204; 2 goes, and so does 100, which is in no list.
        let mut to: Vec<Option<u64>> = (0..204).map(Some).collect();
        to[2] = None;
        let mut next = 0;
        for (place, to) in to.iter_mut().enumerate() {
            *to = (place != 2 && place != 100).then(|| {
                next += 1;
                next - 1
            });
        }
        let left = moved_up(&list, &to, true);
        let mut places = Vec::new();
        crag_find::lists::each(&left, |place, weight| places.push((place, weight)));
        assert_eq!(places, [(0, 7), (2, 9), (201, 10)]);
        assert!(moved_up(&list, &[None; 204], true).is_empty());
    }
}
