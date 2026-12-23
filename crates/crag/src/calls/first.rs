//! What `crag first-notes` does with the ledger ([`crate::first`]).

use crate::harness::Harness;
use anyhow::{anyhow, Result};
use crag_core::first::ledger::{self, Reading};
use crag_core::first::{may_read, measure, outside::Files, part, Rules};
use crag_core::keep;
use crag_core::record::{self, Install};
use rusqlite::Connection;
use serde_json::{json, Value};

/// Who reads, whose sessions, how it calls crag, and where its folder for them goes.
#[derive(Clone, Copy)]
pub(crate) struct Ask<'a> {
    pub(crate) of: Harness,
    pub(crate) reader: Harness,
    pub(crate) crag: &'a str,
    pub(crate) temp: &'a str,
    /// What crag leaves alone now.
    pub(crate) rules: &'a keep::Rules,
}

/// The current part of a reading and the folder for its notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) text: String,
    pub(crate) folder: String,
}

fn part(conn: &Connection, r: &Reading, ask: &Ask, whole: bool) -> Result<Part> {
    let folder = format!("{}/{}", ask.temp.trim_end_matches('/'), r.folder_name());
    let said = part::Ask {
        crag: ask.crag,
        reader: &r.reader,
        sessions: (r.reader != r.harness).then_some(r.harness.as_str()),
        folder: &folder,
    };
    let text = ledger::shown(conn, r, &said, whole, &may_read(ask.rules))?;
    Ok(Part { text, folder })
}

/// The part of a reading that is to be read now: of one that is chosen here, or where
/// one that was broken off stands. `None` when there is too little to read. `agreed` is
/// when and by whom, and `files` what the sessions' own files show of them. Writes.
pub(crate) fn begin(
    conn: &Connection,
    ask: &Ask,
    agreed: (&str, &str),
    files: &Files,
) -> Result<Option<Part>> {
    let of = ask.of.name();
    if let Some(r) = ledger::reading_of(conn, of)? {
        return Ok(Some(part(conn, &r, ask, true)?));
    }
    // All of this is read before the writer's place is asked for.
    let said = part::Ask {
        crag: ask.crag,
        reader: ask.reader.name(),
        sessions: None,
        folder: ask.temp,
    };
    let taken = ledger::taken(conn, of)?;
    let may = may_read(ask.rules);
    let rules = Rules {
        taken: &taken,
        files,
        may: &may,
    };
    let m = measure(
        &ledger::sessions(conn, of)?,
        &rules,
        crag_core::store::stamp::now_micros(),
        ask.reader.dialect().part_bytes,
        &said,
    );
    if !m.is_enough() {
        return Ok(None);
    }
    let agreed = ledger::Agreed {
        harness: of,
        reader: ask.reader.name(),
        at: agreed.0,
        by: agreed.1,
    };
    let r = record::change(conn, |conn| ledger::begin(conn, agreed, &m, files))?;
    Ok(Some(part(conn, &r, ask, true)?))
}

/// The notes of part `nth`, and with them the next part. One transaction, so a part is
/// saved and left behind, or neither. Writes.
pub(crate) fn save(
    conn: &Connection,
    install: &Install,
    ask: &Ask,
    nth: usize,
    notes: &[Value],
) -> Result<Value> {
    let of = ask.of.name();
    let there = || ledger::reading_of(conn, of)?.ok_or_else(|| anyhow!("no reading has begun"));
    let named = |name: &str| {
        let known = Harness::parse(name).map(|h| h.dialect().display.to_string());
        known.unwrap_or(name.to_string())
    };
    let may = may_read(ask.rules);
    let (got, r) = record::change(conn, |conn| {
        let got = ledger::save(conn, install, &there()?, nth, notes, &named, &may)?;
        // Found from this moment on.
        crag_core::index::settle(conn)?;
        Ok((got, there()?))
    })?;
    crate::core_cmd::say_started_again(conn);
    let mut out = match r.is_finished() {
        true => json!({ "notes": ledger::notes(conn)?.len() }),
        false => {
            let next = part(conn, &r, ask, false)?;
            json!({ "text": next.text, "folder": next.folder })
        }
    };
    let saved = got.notes.iter();
    out["saved"] = saved
        .map(|(id, headline)| json!({ "id": id, "headline": headline }))
        .collect();
    let refused = got.refused.iter();
    out["refused"] = refused
        .map(|(nth, subject, why)| json!({ "nth": nth, "subject": subject, "why": why }))
        .collect();
    out["without"] = json!(got.without);
    out["replaced"] = json!(got.replaced);
    out["again"] = json!(got.again);
    out["finished"] = json!(r.is_finished());
    Ok(out)
}

/// Takes first notes back: those in `notes`, or all of them. How many went. Writes.
pub(crate) fn undo(conn: &Connection, install: &Install, notes: &[i64]) -> Result<usize> {
    record::change(conn, |conn| {
        let gone = ledger::undo(conn, install, notes)?;
        crag_core::index::settle(conn)?;
        Ok(gone)
    })
}

#[cfg(test)]
mod tests;
