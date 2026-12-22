//! Rows of any table as bytes, and back, every value as it was.
//!
//! They are laid down column by column, since what a column holds is alike and
//! packs well: how many columns, their names, how many rows; then for the row
//! numbers and for each column the kind of every value, its number or length,
//! and its bytes. A whole number is laid down as its distance from the one
//! before it.

use anyhow::{bail, Context, Result};
use rusqlite::types::{ToSqlOutput, ValueRef};
use rusqlite::{params_from_iter, Connection};

const NULL: u8 = 0;
const WHOLE: u8 = 1;
const REAL: u8 = 2;
const TEXT: u8 = 3;
const BLOB: u8 = 4;

/// Some rows of a table, from its first.
#[derive(Debug, PartialEq, Eq)]
pub struct Batch {
    pub rows: usize,
    /// The number of the last of them.
    pub last: i64,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
struct Column {
    kinds: Vec<u8>,
    numbers: Vec<u8>,
    bytes: Vec<u8>,
    last: i64,
}

impl Column {
    fn add(&mut self, value: ValueRef) {
        let mut words = |kind, b: &[u8]| {
            number(&mut self.numbers, b.len() as u64);
            self.bytes.extend_from_slice(b);
            kind
        };
        let kind = match value {
            ValueRef::Null => NULL,
            ValueRef::Text(b) => words(TEXT, b),
            ValueRef::Blob(b) => words(BLOB, b),
            ValueRef::Integer(n) => {
                let apart = n.wrapping_sub(self.last);
                self.last = n;
                number(&mut self.numbers, ((apart << 1) ^ (apart >> 63)) as u64);
                WHOLE
            }
            ValueRef::Real(f) => {
                self.bytes.extend_from_slice(&f.to_bits().to_le_bytes());
                REAL
            }
        };
        self.kinds.push(kind);
    }

    fn len(&self) -> usize {
        self.kinds.len() + self.numbers.len() + self.bytes.len()
    }
}

/// A number, seven bits to a byte, the lowest first.
fn number(out: &mut Vec<u8>, mut n: u64) {
    while n > 0x7f {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// The first rows of `table`, in order of their number, until they come to
/// `most` bytes, or to the row numbered `end`.
pub fn first(
    conn: &Connection,
    table: &str,
    columns: &[&str],
    end: Option<i64>,
    most: usize,
) -> Result<Batch> {
    let mut sql = "SELECT rowid".to_string();
    for c in columns {
        sql.push_str(&format!(", \"{c}\""));
    }
    let mut stmt = conn.prepare(&format!(
        "{sql} FROM \"{table}\" WHERE rowid <= ?1 ORDER BY rowid"
    ))?;
    let mut laid: Vec<Column> = Vec::new();
    laid.resize_with(columns.len() + 1, Column::default);
    let (mut rows, mut last, mut size) = (0, 0, 0);
    let mut found = stmt.query([end.unwrap_or(i64::MAX)])?;
    while size < most {
        let Some(row) = found.next()? else { break };
        for (i, column) in laid.iter_mut().enumerate() {
            column.add(row.get_ref(i)?);
        }
        last = row.get(0)?;
        rows += 1;
        size = laid.iter().map(Column::len).sum();
    }
    let mut bytes = Vec::with_capacity(size + 64 * laid.len());
    number(&mut bytes, columns.len() as u64);
    for c in columns {
        number(&mut bytes, c.len() as u64);
        bytes.extend_from_slice(c.as_bytes());
    }
    number(&mut bytes, rows as u64);
    for column in laid {
        for part in [column.kinds, column.numbers, column.bytes] {
            number(&mut bytes, part.len() as u64);
            bytes.extend_from_slice(&part);
        }
    }
    Ok(Batch { rows, last, bytes })
}

/// Bytes being read.
struct Reading<'a>(&'a [u8]);

impl<'a> Reading<'a> {
    fn take(&mut self, n: u64) -> Result<&'a [u8]> {
        let n = usize::try_from(n)?;
        let (taken, left) = self.0.split_at_checked(n).context("rows cut short")?;
        self.0 = left;
        Ok(taken)
    }

    fn number(&mut self) -> Result<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let b = self.take(1)?[0];
            n |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Ok(n);
            }
        }
        bail!("a number that does not end")
    }

    fn part(&mut self) -> Result<Reading<'a>> {
        let n = self.number()?;
        Ok(Reading(self.take(n)?))
    }
}

/// A column being read.
struct Values<'a> {
    kinds: Reading<'a>,
    numbers: Reading<'a>,
    bytes: Reading<'a>,
    last: i64,
}

impl<'a> Values<'a> {
    fn next(&mut self) -> Result<ValueRef<'a>> {
        Ok(match self.kinds.take(1)?[0] {
            NULL => ValueRef::Null,
            WHOLE => {
                let n = self.numbers.number()?;
                let apart = (n >> 1) as i64 ^ -((n & 1) as i64);
                self.last = self.last.wrapping_add(apart);
                ValueRef::Integer(self.last)
            }
            REAL => {
                let bits = self.bytes.take(8)?.try_into()?;
                ValueRef::Real(f64::from_bits(u64::from_le_bytes(bits)))
            }
            TEXT => ValueRef::Text(self.words()?),
            BLOB => ValueRef::Blob(self.words()?),
            kind => bail!("a value of kind {kind}"),
        })
    }

    fn words(&mut self) -> Result<&'a [u8]> {
        let n = self.numbers.number()?;
        self.bytes.take(n)
    }
}

/// Put rows laid down by [`first`] back into `table`. Of two rows with one key
/// the later stays. Returns how many there were.
pub fn put(conn: &Connection, table: &str, bytes: &[u8]) -> Result<usize> {
    let mut bytes = Reading(bytes);
    let mut names = "rowid".to_string();
    let columns = bytes.number()?;
    for _ in 0..columns {
        let name = std::str::from_utf8(bytes.part()?.0)?;
        names.push_str(&format!(", \"{name}\""));
    }
    let rows = bytes.number()?;
    let mut laid = Vec::new();
    for _ in 0..=columns {
        laid.push(Values {
            kinds: bytes.part()?,
            numbers: bytes.part()?,
            bytes: bytes.part()?,
            last: 0,
        });
    }
    let marks = vec!["?"; laid.len()].join(", ");
    crate::store::together(conn, |conn| {
        let mut insert = conn.prepare(&format!(
            "INSERT OR REPLACE INTO \"{table}\" ({names}) VALUES ({marks})"
        ))?;
        for _ in 0..rows {
            let row = laid.iter_mut().map(Values::next);
            let row: Vec<ValueRef> = row.collect::<Result<_>>()?;
            insert.execute(params_from_iter(row.into_iter().map(ToSqlOutput::Borrowed)))?;
        }
        Ok(())
    })?;
    Ok(usize::try_from(rows)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MADE: &str = "CREATE TABLE t (a, \"b c\" TEXT, n INTEGER, r REAL);";
    const COLUMNS: [&str; 4] = ["a", "b c", "n", "r"];

    fn ledger(sql: &str) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MADE).unwrap();
        conn.execute_batch(sql).unwrap();
        conn
    }

    /// Every value with its kind and all its bytes.
    fn all(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT rowid, * FROM t ORDER BY rowid")
            .unwrap();
        let rows = stmt.query_map([], |r| {
            let values = (0..5).map(|i| Ok(format!("{:?}", r.get_ref(i)?)));
            values.collect::<rusqlite::Result<String>>()
        });
        rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn every_kind_of_value_comes_back_as_it_was() {
        let from = ledger(
            "INSERT INTO t VALUES (NULL, 'kettle', 9223372036854775807, 0.1);
             INSERT INTO t VALUES (x'00ff', '', -9223372036854775808, -0.0);
             INSERT INTO t VALUES (3, NULL, 0, 1e300);
             INSERT INTO t VALUES ('3', 'na\u{ef}ve \u{2615}', 0, 5);
             INSERT INTO t (rowid, a, n) VALUES (900, CAST(x'ff00fe' AS TEXT), 'word');",
        );
        let before = all(&from);
        let whole = first(&from, "t", &COLUMNS, None, usize::MAX).unwrap();
        assert_eq!((whole.rows, whole.last), (5, 900));
        let to = ledger("");
        assert_eq!(put(&to, "t", &whole.bytes).unwrap(), 5);
        assert_eq!(all(&to), before);
        // And one at a time.
        let to = ledger("");
        for left in (0..=5).rev() {
            let one = first(&from, "t", &COLUMNS, None, 1).unwrap();
            assert_eq!(one.rows, left.min(1));
            put(&to, "t", &one.bytes).unwrap();
            from.execute("DELETE FROM t WHERE rowid <= ?1", [one.last])
                .unwrap();
        }
        assert_eq!(all(&to), before);
    }

    #[test]
    fn bytes_that_are_cut_short_are_refused() {
        let conn = ledger("INSERT INTO t (a) VALUES ('kettle'), (7);");
        let batch = first(&conn, "t", &["a"], None, usize::MAX).unwrap();
        for end in 0..batch.bytes.len() {
            assert!(put(&conn, "t", &batch.bytes[..end]).is_err(), "{end}");
        }
        assert_eq!(put(&conn, "t", &batch.bytes).unwrap(), 2);
    }
}
