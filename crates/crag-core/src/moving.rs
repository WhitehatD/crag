//! A ledger of an older crag, moved to this one, and back.
//!
//! Moving goes in small steps that may stop anywhere. Nothing is dropped: what
//! can be made again from the notes and the record is made again, and what only
//! a retired engine read is packed whole into `attic`, with how its table was
//! made. A row leaves its table in the transaction that puts it down packed, once
//! what is packed has been unpacked again and is the same.
//!
//! How far a ledger has come is not written down: its tables show it. So one
//! whose old tables an older crag has made again is moved again.

mod room;
mod rows;

use crate::deadline::Deadline;
use crate::index::notes;
#[cfg(not(test))]
use crate::index::seen;
use crate::store::{open, pack, schema, together};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension};
use std::path::{Path, PathBuf};
use std::time::Duration;
/// Until what was seen can be packed, the tests bring their own way to do it.
#[cfg(test)]
use tests::seen;

/// `attic` holds the rows of a retired table, many to a row,
/// packed ([`rows`]). A row of it that counts no rows says how the table was
/// made: its SQL, and that of its indexes and triggers.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS attic (
             name TEXT    NOT NULL,
             part INTEGER NOT NULL,
             rows INTEGER NOT NULL,
             data BLOB    NOT NULL,
             PRIMARY KEY (name, part)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

/// What is made again from the notes and the record: the word indexes at once,
/// the vectors by an older crag with its model. They go, and only how they were
/// made is kept.
pub const MADE_AGAIN: &[&str] = &[
    "note_sentences",
    "source_embeddings",
    "insights_fts",
    "passages_fts",
    "observations_fts",
];

/// What nobody reads any more and nobody could make again: packed into `attic`,
/// then gone. Of these the hooks still read `tool_calls`, until they read
/// [`crate::session`].
pub const PACKED_AWAY: &[&str] = &[
    "passages",
    "check_results",
    "statement_reasons",
    "line_reasons",
    "checks",
    "check_lanes",
    "check_sites",
    "extractions",
    "corroborations",
    "fact_deliveries",
    "fact_cache",
    "git_watermarks",
    "sessions_answered",
    "note_near",
    "tool_calls",
];

/// The one column left out of what is packed: a passage's vector, which an older
/// crag makes again as it does the others.
const LEFT_OUT: (&str, &str) = ("passages", "vector");

/// How many bytes of rows are packed as one.
const PART: usize = 1 << 20;

/// With fewer than so many bytes left in a table, they are packed and the table
/// is dropped in one transaction.
const REST: usize = 64 << 10;

/// How many rows are deleted in one transaction where nothing is packed.
const AT_ONCE: usize = 512;

/// How far a ledger has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// It has the new tables, and its notes are found by their own words.
    Added,
    /// The encoder has read every note.
    Read,
    /// What was seen is in blocks, and the retired tables are in `attic`.
    Packed,
    /// The file has given its free pages back.
    Small,
}

/// How far the ledger has come, as its tables show it.
pub fn stage(conn: &Connection) -> Result<Stage> {
    Ok(if left(conn)?.is_empty() {
        match spare(conn)? {
            Some(_) => Stage::Packed,
            None => Stage::Small,
        }
    } else if notes::waits(conn)? || notes::unread_count(conn)? > 0 {
        Stage::Added
    } else {
        Stage::Read
    })
}

/// Move the ledger on by one bounded piece, whatever comes next for it. Whether
/// there is more to do. The caller holds the lock that lets one run at a time,
/// and has made sure that no daemon of an older crag has the ledger open.
///
/// The writer's place is taken for a moment at a time, but for the last piece,
/// which gives the free pages back: that one waits until nobody has written for
/// a while, and is left for another time when `until` is near.
pub fn step(conn: &Connection, until: Deadline) -> Result<bool> {
    // No crag declared a foreign key. Should a ledger have one, a row that is
    // packed must not take rows of another table with it.
    conn.execute_batch("PRAGMA foreign_keys = OFF")?;
    let more = match left(conn)?.first() {
        Some(table) => put_away(conn, table)?,
        None => {
            give_back(conn, until)?;
            false
        }
    };
    if let Some(path) = conn.path().filter(|p| !p.is_empty()) {
        open::empty_log(conn, Path::new(path), open::Who::Bridge);
    }
    Ok(more)
}

/// The retired tables that are still there, in the order they go.
fn left(conn: &Connection) -> Result<Vec<&'static str>> {
    let mut out = Vec::new();
    for table in MADE_AGAIN.iter().chain(PACKED_AWAY) {
        if schema::has_table(conn, table)? {
            out.push(*table);
        }
    }
    Ok(out)
}

/// One piece of putting `table` away. What was seen comes before any of them:
/// its rows are found by the old indexes until they are in blocks.
fn put_away(conn: &Connection, table: &str) -> Result<bool> {
    if seen::fold(conn, seen::WAITING)? {
        return Ok(true);
    }
    if !take_down(conn, table)? {
        if MADE_AGAIN.contains(&table) {
            clear(conn, table)?;
        } else {
            pack_part(conn, table)?;
        }
    }
    Ok(true)
}

/// Put down how `table` was made, and take away its indexes and every trigger
/// that writes to it. Whether there was anything to do: an older crag may have
/// made them again.
fn take_down(conn: &Connection, table: &str) -> Result<bool> {
    let made: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |r| r.get(0),
    )?;
    let hung: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
              WHERE type IN ('index', 'trigger') AND sql IS NOT NULL
                AND (tbl_name = ?1 OR instr(sql, 'INTO ' || ?1 || '(') > 0)
              ORDER BY rowid",
        )?
        .query_map([table], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let known: Option<Vec<u8>> = conn
        .query_row(
            "SELECT data FROM attic WHERE name = ?1 AND rows = 0 ORDER BY part DESC LIMIT 1",
            [table],
            |r| r.get(0),
        )
        .optional()?;
    let known = known.map(|k| how_made(&k)).transpose()?;
    if hung.is_empty() && known.is_some_and(|k| k.first() == Some(&made)) {
        return Ok(false);
    }
    let mut sql = vec![&made];
    sql.extend(hung.iter().map(|h| &h.2));
    let sql = pack::pack(&serde_json::to_vec(&sql)?)?;
    together(conn, |conn| {
        put(conn, table, 0, &sql)?;
        for (kind, name, _) in &hung {
            conn.execute_batch(&format!("DROP {kind} \"{name}\""))?;
        }
        Ok(true)
    })
}

/// The SQL [`take_down`] put down: the table's own first.
fn how_made(packed: &[u8]) -> Result<Vec<String>> {
    Ok(serde_json::from_slice(&pack::unpack(packed)?)?)
}

/// Add a part to what `attic` has of `table`.
fn put(conn: &Connection, table: &str, rows: usize, data: &[u8]) -> Result<()> {
    conn.execute(
        "INSERT INTO attic (name, part, rows, data)
         SELECT ?1, COALESCE(MAX(part) + 1, 0), ?2, ?3 FROM attic WHERE name = ?1",
        params![table, rows as i64, data],
    )?;
    Ok(())
}

/// Delete some of `table`, or drop it once it is empty: a large table dropped
/// at once would keep every other writer waiting. A word index is dropped whole,
/// since half of one is a damaged one.
fn clear(conn: &Connection, table: &str) -> Result<()> {
    let is_index = schema::has_table(conn, &format!("{table}_data"))?;
    let gone = if is_index {
        0
    } else {
        conn.execute(
            &format!(
                "DELETE FROM \"{table}\"
                  WHERE rowid IN (SELECT rowid FROM \"{table}\" LIMIT {AT_ONCE})"
            ),
            [],
        )?
    };
    if gone == 0 {
        together(conn, |conn| drop_table(conn, table))?;
    }
    Ok(())
}

/// Pack the first rows of `table`, or drop it once it has none.
fn pack_part(conn: &Connection, table: &str) -> Result<()> {
    let columns = columns_of(conn, table)?;
    let columns: Vec<&str> = columns
        .iter()
        .map(String::as_str)
        .filter(|c| (table, *c) != LEFT_OUT)
        .collect();
    let batch = rows::first(conn, table, &columns, None, PART)?;
    if batch.bytes.len() < REST {
        // At one go, or somebody still writing here would never let it end.
        return together(conn, |conn| loop {
            let batch = rows::first(conn, table, &columns, None, PART)?;
            if batch.rows == 0 {
                return drop_table(conn, table);
            }
            put(conn, table, batch.rows, &packed(table, &batch)?)?;
            take_out(conn, table, &batch)?;
        });
    }
    // All that takes long is done before the writer's place is asked for.
    let packed = packed(table, &batch)?;
    together(conn, |conn| {
        let still = rows::first(conn, table, &columns, Some(batch.last), PART)?;
        if still == batch {
            put(conn, table, batch.rows, &packed)?;
            take_out(conn, table, &batch)?;
        }
        Ok(())
    })
}

fn columns_of(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names = stmt.query_map([table], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

/// Rows of `table`, packed, and seen to come back the same.
fn packed(table: &str, batch: &rows::Batch) -> Result<Vec<u8>> {
    let packed = pack::pack(&batch.bytes)?;
    ensure!(
        pack::unpack(&packed)? == batch.bytes,
        "{table}: what was packed did not come back the same"
    );
    Ok(packed)
}

/// Delete from `table` the rows in `batch`, which are its first.
fn take_out(conn: &Connection, table: &str, batch: &rows::Batch) -> Result<()> {
    let gone = conn.execute(
        &format!("DELETE FROM \"{table}\" WHERE rowid <= ?1"),
        [batch.last],
    )?;
    ensure!(
        gone == batch.rows,
        "{table}: {} rows were packed and {gone} would have gone",
        batch.rows
    );
    Ok(())
}

/// Take the rows `goes` says it of out of a retired table, wherever they are: in the
/// table, or packed in `attic`. It is given the values of `columns` as text, which a
/// row without one has empty.
pub(crate) fn purge(
    conn: &Connection,
    table: &str,
    columns: &[&str],
    goes: &mut dyn FnMut(&[String]) -> bool,
) -> Result<()> {
    if schema::has_table(conn, table)? {
        let asked: String = columns
            .iter()
            .map(|c| format!(", COALESCE(CAST(\"{c}\" AS TEXT), '')"))
            .collect();
        let mut gone: Vec<i64> = Vec::new();
        let mut stmt = conn.prepare(&format!("SELECT rowid{asked} FROM \"{table}\""))?;
        let mut found = stmt.query([])?;
        while let Some(row) = found.next()? {
            let of: Vec<String> = (1..=columns.len())
                .map(|i| row.get(i))
                .collect::<rusqlite::Result<_>>()?;
            if goes(&of) {
                gone.push(row.get(0)?);
            }
        }
        let mut row = conn.prepare(&format!("DELETE FROM \"{table}\" WHERE rowid = ?1"))?;
        for id in gone {
            row.execute([id])?;
        }
    }
    let parts: Vec<i64> = conn
        .prepare("SELECT part FROM attic WHERE name = ?1 AND rows > 0")?
        .query_map([table], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for part in parts {
        let data: Vec<u8> = conn.query_row(
            "SELECT data FROM attic WHERE name = ?1 AND part = ?2",
            params![table, part],
            |r| r.get(0),
        )?;
        let (rows, left) = match rows::without(&pack::unpack(&data)?, columns, goes)? {
            Some(left) => left,
            None => continue,
        };
        if rows == 0 {
            conn.execute(
                "DELETE FROM attic WHERE name = ?1 AND part = ?2",
                params![table, part],
            )?;
        } else {
            conn.execute(
                "UPDATE attic SET rows = ?3, data = ?4 WHERE name = ?1 AND part = ?2",
                params![table, part, rows as i64, pack::pack(&left)?],
            )?;
        }
    }
    Ok(())
}

/// Drop `table`, and keep the last number it gave a row: one that is made again
/// goes on from there, so no number stands for two rows.
fn drop_table(conn: &Connection, table: &str) -> Result<()> {
    let number: Option<i64> = conn
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = ?1",
            [table],
            |r| r.get(0),
        )
        .optional()?;
    conn.execute_batch(&format!("DROP TABLE \"{table}\""))?;
    if let Some(number) = number {
        conn.execute(
            "INSERT INTO sqlite_sequence (name, seq) VALUES (?1, ?2)",
            params![table, number],
        )?;
    }
    Ok(())
}

/// The bytes the ledger uses, when so much more of its file is free that it is
/// worth writing anew: a fifth of it, and 4 MB.
fn spare(conn: &Connection) -> Result<Option<u64>> {
    let ask = |what: &str| -> Result<u64> {
        let n: i64 = conn.query_row(&format!("PRAGMA {what}"), [], |r| r.get(0))?;
        Ok(n.unsigned_abs())
    };
    let (free, all, size) = (
        ask("freelist_count")?,
        ask("page_count")?,
        ask("page_size")?,
    );
    let worth = free * size >= 4 << 20 && free * 5 >= all;
    Ok(worth.then_some((all - free) * size))
}

/// How long nobody may have written before the file is written anew, and how
/// often that is looked for.
const QUIET: Duration = Duration::from_millis(1000);
const LOOKS: usize = 20;

/// How much time has to be left for it.
const ENOUGH: Duration = Duration::from_secs(120);

/// Write the file anew without its free pages. It is written beside itself and
/// then through the log, so there has to be room for it twice. While it lasts
/// everybody still reads, and who wants to write waits. Where it cannot be done,
/// the file stays as large as it is and its free pages are used first.
fn give_back(conn: &Connection, until: Deadline) -> Result<()> {
    let Some(used) = spare(conn)? else {
        return Ok(());
    };
    let Some(path) = conn.path().filter(|p| !p.is_empty()) else {
        return Ok(());
    };
    let dir = folder_of(Path::new(path));
    if room::left(&dir).is_some_and(|left| left < used * 2 + (16 << 20)) {
        return Ok(());
    }
    if until.left() < ENOUGH || !quiet(conn)? {
        return Ok(());
    }
    files_in(conn, &dir)?;
    let done = conn.execute_batch("VACUUM");
    conn.execute_batch("PRAGMA temp_store = MEMORY")?;
    match done {
        Err(rusqlite::Error::SqliteFailure(e, _))
            if matches!(
                e.code,
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::DiskFull
            ) =>
        {
            Ok(())
        }
        done => Ok(done?),
    }
}

/// Whether nobody else has written for a moment.
fn quiet(conn: &Connection) -> Result<bool> {
    let version = || conn.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0));
    for _ in 0..LOOKS {
        let before = version()?;
        std::thread::sleep(QUIET);
        if version()? == before {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Have SQLite put what it writes for a while into files in `dir`: a temp folder
/// may be small, or be memory.
fn files_in(conn: &Connection, dir: &Path) -> Result<()> {
    conn.execute_batch("PRAGMA temp_store = FILE")?;
    let dir = dir.to_string_lossy().replace('\'', "''");
    // Where it may not be named, SQLite chooses one.
    let _ = conn.execute_batch(&format!("PRAGMA temp_store_directory = '{dir}'"));
    Ok(())
}

fn folder_of(file: &Path) -> PathBuf {
    match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Write the ledger at `from` to the new file `to` as an older crag reads it:
/// every row of every table it had. `from` is only read.
///
/// The word indexes are made again here. The vectors are not: an older crag
/// makes each again with its model, as it does for a note that has none.
pub fn unpack(from: &Path, to: &Path) -> Result<()> {
    ensure!(!to.exists(), "{} is there already", to.display());
    // Under another name until it is whole.
    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let _ = std::fs::remove_file(&part);
    let done = copy(from, &part).and_then(|()| as_it_was(&part));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done?;
    let whole = std::fs::File::options().write(true).open(&part)?;
    whole.sync_all()?;
    drop(whole);
    std::fs::rename(&part, to).with_context(|| format!("naming {}", to.display()))
}

/// The ledger at `from` as it is at one moment, whoever is writing to it.
fn copy(from: &Path, to: &Path) -> Result<()> {
    let named = || format!("copying the ledger at {}", from.display());
    let ledger =
        Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY).with_context(named)?;
    ledger.busy_timeout(Duration::from_secs(10))?;
    ensure!(
        schema::is_established(&ledger),
        "{} is not a ledger",
        from.display()
    );
    let to = to.to_str().context("a path that is not text")?;
    ledger.execute("VACUUM INTO ?1", [to]).with_context(named)?;
    Ok(())
}

/// Bring the copy at `path` back to the format of an older crag.
fn as_it_was(path: &Path) -> Result<()> {
    let conn = Connection::open(path)?;
    // Nobody else has it, and one that is cut short is thrown away.
    conn.execute_batch(
        "PRAGMA synchronous = OFF; PRAGMA cache_size = -4096; PRAGMA foreign_keys = OFF;",
    )?;
    conn.query_row("PRAGMA journal_mode = OFF", [], |_| Ok(()))?;
    files_in(&conn, &folder_of(path))?;
    let later = if schema::has_table(&conn, "attic")? {
        bring_down(&conn)?
    } else {
        Vec::new()
    };
    if schema::has_table(&conn, "seen_block")? {
        lay_out(&conn)?;
    }
    drop_what_is_new(&conn)?;
    for sql in later {
        conn.execute_batch(&sql)?;
    }
    schema::is_older(&conn)?;
    conn.close().map_err(|(_, e)| e)?;
    Ok(())
}

/// Make each table in `attic` again, with its rows. Returns the SQL to run once
/// every row is back: it fills the word indexes, then makes the other indexes
/// and the triggers.
fn bring_down(conn: &Connection) -> Result<Vec<String>> {
    let parts: Vec<(String, i64, i64)> = conn
        .prepare("SELECT name, part, rows FROM attic ORDER BY name, part")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let (mut fill, mut hang): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for (table, part, rows) in parts {
        let data: Vec<u8> = conn.query_row(
            "SELECT data FROM attic WHERE name = ?1 AND part = ?2",
            params![table, part],
            |r| r.get(0),
        )?;
        if rows > 0 {
            let back = rows::put(conn, &table, &pack::unpack(&data)?)?;
            ensure!(
                i64::try_from(back)? == rows,
                "{table}: part {part} says {rows} rows and holds {back}"
            );
            continue;
        }
        let mut sql = how_made(&data)?.into_iter();
        let made = sql.next().context("a table with no SQL")?;
        hang.extend(sql);
        if part > 0 {
            // An older crag had made it again. The first is the whole one.
            continue;
        }
        let now: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [&table],
                |r| r.get(0),
            )
            .optional()?;
        if now.as_ref() == Some(&made) {
            // Still being put away: the rest of its rows are in it.
            continue;
        }
        let mut rest = None;
        if let Some(now) = now {
            if !now.contains("USING fts5") {
                let columns = columns_of(conn, &table)?;
                let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
                rest = Some(rows::first(conn, &table, &columns, None, usize::MAX)?);
            }
            conn.execute_batch(&format!("DROP TABLE \"{table}\""))?;
        }
        conn.execute_batch(&made)?;
        if let Some(rest) = rest {
            rows::put(conn, &table, &rest.bytes)?;
        }
        if made.contains("USING fts5") {
            fill.push(format!(
                "INSERT INTO \"{table}\" (\"{table}\") VALUES ('rebuild')"
            ));
        }
    }
    // Of two of one name the first is the one it had.
    for sql in hang {
        let made = sql.replacen("CREATE INDEX", "CREATE INDEX IF NOT EXISTS", 1);
        let made = made.replacen(
            "CREATE UNIQUE INDEX",
            "CREATE UNIQUE INDEX IF NOT EXISTS",
            1,
        );
        fill.push(made.replacen("CREATE TRIGGER", "CREATE TRIGGER IF NOT EXISTS", 1));
    }
    Ok(fill)
}

/// Every row that was seen back in `observations`, where an older crag reads
/// them.
fn lay_out(conn: &Connection) -> Result<()> {
    let mut after = 0;
    loop {
        // Read some, then write them: no table is read while it is written to.
        let (mut some, mut size, mut full) = (Vec::new(), 0, false);
        let read = seen::each(conn, after, |row| {
            size += row.text.len();
            some.push(row);
            full = size >= PART;
            ensure!(!full, "enough for now");
            Ok(())
        });
        if !full {
            read?;
        }
        let Some(last) = some.last().map(|r: &crate::index::seen::Row| r.id) else {
            return Ok(());
        };
        after = last;
        together(conn, |conn| {
            let mut put = conn.prepare_cached(
                "INSERT OR IGNORE INTO observations (id, seen_at, folder, project, harness,
                     session_id, seen, tool, subject, text, said_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for r in &some {
                put.execute(params![
                    r.id,
                    r.seen_at,
                    r.folder,
                    r.project,
                    r.harness,
                    r.session_id,
                    r.seen,
                    r.tool,
                    r.subject,
                    r.text,
                    r.said_by
                ])?;
            }
            Ok(())
        })?;
    }
}

/// Drop whatever this crag has in its ledger and an older one has not. It is overwritten as
/// it goes: the file is for a crag that does not know what was in it, what the pages of a project
/// say and what the notes mean, and could not take it out.
fn drop_what_is_new(conn: &Connection) -> Result<()> {
    conn.query_row("PRAGMA secure_delete = 1", [], |_| Ok(()))?;
    let all = |conn: &Connection| -> Result<Vec<(String, String)>> {
        let mut stmt = conn.prepare(
            "SELECT type, name FROM sqlite_master
              WHERE sql IS NOT NULL ORDER BY type = 'table', name",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let (now, older) = (Connection::open_in_memory()?, Connection::open_in_memory()?);
    schema::ensure(&now)?;
    schema::ensure_older(&older)?;
    let had = all(&older)?;
    for (kind, name) in all(&now)?.iter().filter(|n| !had.contains(n)) {
        conn.execute_batch(&format!("DROP {kind} IF EXISTS \"{name}\""))?;
    }
    // A table it has as well may have got a column since.
    let columns = |conn: &Connection, table: &str| -> Result<Vec<String>> {
        let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
        let names = stmt.query_map([table], |r| r.get(0))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    };
    for (_, table) in had.iter().filter(|(kind, _)| kind == "table") {
        let (had, here) = (columns(&older, table)?, columns(conn, table)?);
        for column in columns(&now, table)? {
            if here.contains(&column) && !had.contains(&column) {
                conn.execute_batch(&format!("ALTER TABLE \"{table}\" DROP COLUMN \"{column}\""))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
