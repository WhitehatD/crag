//! The rows of a session as [`crate::first`] reads them, wherever the ledger has them.

use super::{Seen, OPERATOR};
use crate::index::seen::{self, Which};
use crate::store::stamp::parse_iso_micros;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashSet;

/// One row of a session. The text of a tool's result is left out: it is never needed
/// there, and it can be long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: i64,
    /// Microseconds since the epoch.
    pub at: u64,
    pub harness: String,
    pub session: String,
    pub folder: String,
    pub project: Option<String>,
    pub seen: Seen,
    pub tool: Option<String>,
    pub subject: Option<String>,
    pub text: String,
    pub said_by: Option<String>,
}

fn as_row(r: seen::Row) -> Row {
    let seen = match r.seen.as_str() {
        "message" => Seen::Message,
        "reply" => Seen::Reply,
        _ => Seen::Tool,
    };
    Row {
        id: r.id,
        at: parse_iso_micros(&r.seen_at).unwrap_or(0),
        harness: r.harness.unwrap_or_default(),
        session: r.session_id.unwrap_or_default(),
        folder: r.folder,
        project: r.project,
        seen,
        tool: r.tool,
        subject: r.subject,
        text: match seen {
            Seen::Tool => String::new(),
            Seen::Message | Seen::Reply => r.text,
        },
        said_by: r.said_by,
    }
}

/// The sessions of `harness` in which a person typed something since `since`, the one
/// last seen first, at most `n`.
pub fn sessions_since(
    conn: &Connection,
    harness: &str,
    since: &str,
    n: usize,
) -> Result<Vec<String>> {
    let which = Which {
        harness: Some(harness),
        seen: Some(Seen::Message),
        ..Default::default()
    };
    let mut last: Vec<(String, String)> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    // What an import brought in has high numbers and happened before.
    seen::newest(conn, &which, |row| {
        let is_typed = row.said_by.as_deref() == Some(OPERATOR) && row.seen_at.as_str() >= since;
        if let Some(id) = row.session_id.filter(|_| is_typed) {
            match known.insert(id.clone()) {
                true => last.push((row.seen_at, id)),
                false => {
                    let there = last.iter_mut().find(|(_, there)| *there == id);
                    if let Some((at, _)) = there {
                        *at = row.seen_at.max(std::mem::take(at));
                    }
                }
            }
        }
        Ok(true)
    })?;
    last.sort_by(|a, b| b.cmp(a));
    Ok(last.into_iter().take(n).map(|(_, id)| id).collect())
}

/// Every row of one session of `harness`, in the order it was seen.
pub fn rows_of(conn: &Connection, harness: &str, session: &str) -> Result<Vec<Row>> {
    let which = Which {
        harness: Some(harness),
        session: Some(session),
        ..Default::default()
    };
    let mut out = Vec::new();
    seen::newest(conn, &which, |row| {
        out.push((row.seen_at.clone(), as_row(row)));
        Ok(true)
    })?;
    out.sort_by(|a, b| (&a.0, a.1.id).cmp(&(&b.0, b.1.id)));
    Ok(out.into_iter().map(|(_, row)| row).collect())
}

/// The row with this id. `None` when it is gone: its session was forgotten, or the
/// import it came with was taken back.
pub fn row_by_id(conn: &Connection, id: i64) -> Result<Option<Row>> {
    Ok(seen::by_id(conn, id)?.map(as_row))
}

/// When a person typed last in this session of `harness`, before `at`.
pub fn typed_before(
    conn: &Connection,
    harness: &str,
    session: &str,
    at: &str,
) -> Result<Option<String>> {
    let which = Which {
        harness: Some(harness),
        session: Some(session),
        seen: Some(Seen::Message),
        ..Default::default()
    };
    let mut last: Option<String> = None;
    seen::newest(conn, &which, |row| {
        let by_person = row.said_by.as_deref().is_none_or(|by| by == OPERATOR);
        if by_person && row.seen_at.as_str() <= at {
            last = last.take().max(Some(row.seen_at));
        }
        Ok(true)
    })?;
    Ok(last)
}
