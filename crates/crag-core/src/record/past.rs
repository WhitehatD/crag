//! A core as it was at a time. Nothing keeps what stood on each day: it is worked out from
//! the entries there were by then, which are read into a ledger in memory by the rules every
//! copy of a core is read by.

use super::*;
use crate::store::{schema, stamp};
use anyhow::ensure;
use crag_record::{id_of, line};
use std::collections::HashSet;
use std::io::Cursor;

/// The notes of a core that stood at a time, in a ledger of their own.
pub struct Past {
    pub conn: Connection,
    /// The number of the core there.
    pub core: i64,
}

/// Core `core` as it was at `until`, in microseconds since the epoch, by the date each note
/// was saved and the clocks of the computers that signed the rest.
///
/// Two clocks can differ, so an entry of then can link to one that says it is from later.
/// Without that one nothing could count that rests on it. It is there, and when it is a note
/// it has no words, so it does not stand.
pub fn as_of(conn: &Connection, core: i64, until: u64) -> Result<Past> {
    let _one_moment = one_moment(conn)?;
    let id = core_id(conn, core)?;
    let id = id.with_context(|| format!("nothing in {} is signed yet", core_label(conn, core)))?;
    let mut stmt = conn.prepare(
        "SELECT e.n, e.header, i.created_at FROM record_entries e
           LEFT JOIN note_origin o ON o.entry = e.n LEFT JOIN insights i ON i.id = o.note_id
          WHERE e.core = ?1 ORDER BY e.height DESC, e.id DESC",
    )?;
    let mut rows = stmt.query([core])?;
    let mut linked: HashSet<Id> = HashSet::new();
    let mut lines = Vec::new();
    let mut is_empty = true;
    // From the last on, so that whatever links to an entry comes before it.
    while let Some(row) = rows.next()? {
        let bytes: Vec<u8> = row.get(1)?;
        let saved: Option<String> = row.get(2)?;
        let header = Header::from_bytes(&bytes)?;
        let at = saved.and_then(|at| stamp::parse_iso_micros(&at));
        let was_there = at.unwrap_or(header.created_at) <= until;
        if !was_there && !linked.contains(&id_of(&bytes)) {
            continue;
        }
        is_empty &= !was_there;
        linked.insert(header.prev);
        linked.extend(&header.parents);
        let mut entry = entry_of(conn, row.get(0)?)?;
        if !was_there && header.known() == Some(Kind::Note) {
            entry.body = None;
        }
        lines.push([&line::write(&entry)[..], b"\n"].concat());
    }
    ensure!(
        !is_empty,
        "nothing in {} is from then or before",
        core_label(conn, core)
    );
    lines.push(format!("{}\n", line::write_head(&id)).into_bytes());
    lines.reverse();
    let past = Connection::open_in_memory()?;
    schema::ensure(&past)?;
    // The first core of any ledger is called `personal`, and so may this one be.
    let meant = Meant {
        id: Some(id),
        named: None,
    };
    let core = import(&past, Cursor::new(lines.concat()), meant)?.n;
    Ok(Past { conn: past, core })
}

fn core_label(conn: &Connection, core: i64) -> String {
    core_name(conn, core).unwrap_or_else(|_| format!("core {core}"))
}

/// The projects and subjects of a core on which a note stands, in the order of their names.
/// A note of no project has an empty one.
pub fn subjects(conn: &Connection, core: i64) -> Result<Vec<(String, String)>> {
    let sql = "SELECT DISTINCT COALESCE(i.project, ''), i.subject
                 FROM insights i JOIN note_origin o ON o.note_id = i.id
                WHERE o.core = ?1 AND i.subject IS NOT NULL ORDER BY 2, 1";
    let mut stmt = conn.prepare(sql)?;
    let all = stmt.query_map([core], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut found = Vec::new();
    for named in all {
        let (project, subject): (String, String) = named?;
        if !heads(conn, core, Some(&project), &subject)?.is_empty() {
            found.push((project, subject));
        }
    }
    Ok(found)
}

/// How many live notes of a core are on no subject.
pub fn without_subject(conn: &Connection, core: i64) -> Result<usize> {
    let sql = "SELECT COUNT(*) FROM insights i JOIN note_origin o ON o.note_id = i.id
                WHERE o.core = ?1 AND i.subject IS NULL AND i.status = 'active'";
    Ok(conn.query_row(sql, [core], |r| r.get(0))?)
}
