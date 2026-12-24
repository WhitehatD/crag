//! Which of what was seen an import brought in ([`crate::import::ledger`]).
//!
//! A row does not say it. The rows of one import stand in runs, since each batch
//! is recorded in one transaction, and the runs are kept beside them. So a row is
//! packed as any other is, and an import that was undone leaves nothing behind.

use crate::store::schema::has_table;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

/// The table of the runs. A ledger that said it in a column of each row, as one
/// under development did, has them worked out from that.
pub fn imported_rows(conn: &Connection) -> Result<()> {
    table(conn)?;
    let in_a_column = conn
        .prepare("SELECT 1 FROM pragma_table_info('observations') WHERE name = 'import_id'")?
        .exists([])?;
    if in_a_column {
        let mut rows = conn.prepare(
            "SELECT id, import_id FROM observations WHERE import_id IS NOT NULL ORDER BY id",
        )?;
        let mut rows = rows.query([])?;
        while let Some(r) = rows.next()? {
            came_with(conn, r.get(1)?, r.get(0)?)?;
        }
    }
    Ok(())
}

/// The table alone. The index of what was seen asks it while it is made, which is
/// before [`imported_rows`].
pub(super) fn table(conn: &Connection) -> Result<()> {
    Ok(conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS import_rows (
             first     INTEGER PRIMARY KEY,
             last      INTEGER NOT NULL,
             import_id INTEGER NOT NULL
         );",
    )?)
}

/// Row `id`, the newest there is, came with `import`.
pub(crate) fn came_with(conn: &Connection, import: i64, id: i64) -> Result<()> {
    let goes_on = conn
        .prepare_cached(
            "UPDATE import_rows SET last = ?1
              WHERE first = (SELECT MAX(first) FROM import_rows)
                AND last = ?1 - 1 AND import_id = ?2",
        )?
        .execute([id, import])?;
    if goes_on == 0 {
        conn.prepare_cached(
            "INSERT INTO import_rows (first, last, import_id) VALUES (?1, ?1, ?2)",
        )?
        .execute([id, import])?;
    }
    Ok(())
}

/// Whether an import brought in anything that is still there.
pub(crate) fn has_imported(conn: &Connection) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM import_rows LIMIT 1")?
        .exists([])?)
}

/// The import row `id` came with.
pub(crate) fn import_of(conn: &Connection, id: i64) -> Result<Option<i64>> {
    let run: Option<(i64, i64)> = conn
        .prepare_cached(
            "SELECT last, import_id FROM import_rows WHERE first <= ?1 ORDER BY first DESC LIMIT 1",
        )?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(run.filter(|(last, _)| id <= *last).map(|run| run.1))
}

/// The runs of all imports, to ask about many rows.
#[derive(Debug, Default)]
pub(crate) struct Imported(Vec<(i64, i64)>);

impl Imported {
    pub(crate) fn of(conn: &Connection) -> Result<Imported> {
        let mut stmt = conn.prepare_cached("SELECT first, last FROM import_rows ORDER BY first")?;
        let runs = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(Imported(runs.collect::<rusqlite::Result<_>>()?))
    }

    pub(crate) fn has(&self, id: i64) -> bool {
        let after = self.0.partition_point(|run| run.0 <= id);
        after > 0 && id <= self.0[after - 1].1
    }
}

/// The runs of rows `import` brought in.
pub fn spans(conn: &Connection, import: i64) -> Result<Vec<(i64, i64)>> {
    let mut stmt =
        conn.prepare("SELECT first, last FROM import_rows WHERE import_id = ?1 ORDER BY first")?;
    let runs = stmt.query_map([import], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(runs.collect::<rusqlite::Result<_>>()?)
}

/// How many entries of `import` there are. Some can have been erased since.
pub fn entries(conn: &Connection, import: i64) -> Result<i64> {
    if !has_table(conn, "import_rows")? {
        return Ok(0);
    }
    let runs = spans(conn, import)?;
    let mut waiting =
        conn.prepare_cached("SELECT COUNT(*) FROM observations WHERE id BETWEEN ?1 AND ?2")?;
    let mut count = 0;
    for (first, last) in &runs {
        count += waiting.query_row([first, last], |r| r.get::<_, i64>(0))?;
    }
    if !has_table(conn, "seen_part")? {
        return Ok(count);
    }
    let is_of_it = |id: i64| {
        let after = runs.partition_point(|run| run.0 <= id);
        after > 0 && id <= runs[after - 1].1
    };
    let mut parts = conn.prepare("SELECT facts FROM seen_part WHERE said = 0 AND rows > 0")?;
    let mut parts = parts.query([])?;
    while let Some(part) = parts.next()? {
        let facts = super::rows::facts(part.get_ref(0)?.as_blob()?);
        count += facts.filter(|fact| is_of_it(fact.id.into())).count() as i64;
    }
    Ok(count)
}

/// The run that begins at `first` is gone.
pub fn forget_import(conn: &Connection, first: i64) -> Result<()> {
    conn.execute("DELETE FROM import_rows WHERE first = ?1", params![first])?;
    Ok(())
}
