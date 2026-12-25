//! *Ask me first*: a person marks what a note says, and whoever is about to change
//! that is told to ask them.

use super::Caller;
use crate::harness::Harness;
use anyhow::Result;
use crag_core::observe::author::Turn;
use crag_core::observe::{asked_me_first, AskedMeFirst};
use crag_core::record::{self, Install, Scope};
use crag_core::store::DeviceRoots;
use crag_core::text::{ask_reply, AskReply};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::Path;

/// A mark a session was told of: the note, and who asked.
pub(crate) type Told = (i64, String);

/// The harness, when it shows who typed a message.
fn shows_who(harness: Option<&str>) -> Option<Harness> {
    let harness = harness.and_then(Harness::of_client);
    harness.filter(|harness| harness.ask_first() == "say")
}

/// Marks note `id` as one the person wants to be asked about first, or takes that back,
/// and says what came of it. Writes.
///
/// An agent sets the field, and an agent's word is not a person's. It counts together
/// with what the person typed: one of their last messages has to say so, in the words for
/// this and not for the other, and no message is good for two notes unless it names them.
/// Only the hook knows which session this is ([`settle`]), so where the client does not
/// say it, any session of that tool is looked at here and the very one there. A tool that
/// does not show who typed gets the same answer whoever did: the mark waits for the person.
pub(crate) fn ask_first(
    conn: &Connection,
    install: &Install,
    by: &Caller,
    id: i64,
    first: bool,
) -> Result<String> {
    let client = by.harness.as_deref();
    let said_in = by.session.as_deref();
    let shows_who = shows_who(client);
    let is_said = match shows_who {
        Some(harness) => asked_me_first(conn, harness.name(), said_in, id, first)?,
        None => AskedMeFirst::Unclear,
    };
    let message = match is_said {
        AskedMeFirst::Yes(message) => Some(message),
        AskedMeFirst::Unclear => None,
        AskedMeFirst::Used(other) => return Ok(ask_reply(id, first, AskReply::Used(other))),
        AskedMeFirst::No => return Ok(ask_reply(id, first, AskReply::NotSaid)),
    };
    let harness = client.and_then(Harness::of_client);
    let new = record::NewAsk {
        note: id,
        first,
        how: message.map(|_| "said"),
        harness: harness.map(Harness::name).or(client),
        session: said_in,
        message,
    };
    let done = record::ask(conn, install, &new)?;
    let reply = match (&done, shows_who) {
        (record::AskDone::Waits, Some(_)) => AskReply::Unclear,
        (record::AskDone::Waits, None) => {
            let tool = harness.map(|harness| harness.dialect().display);
            AskReply::Unseen(tool.or(client).unwrap_or("this tool"))
        }
        _ => AskReply::Done(&done),
    };
    Ok(ask_reply(id, first, reply))
}

/// The ask on `note` that waits for its session has it now: `session`, whose messages
/// have the writers `turns` say. What is left to say of it: that nobody typed it there.
/// Writes.
pub(crate) fn settle(
    conn: &Connection,
    note: i64,
    session: &str,
    turns: &[Turn],
) -> Result<Option<String>> {
    let Some(waits) = record::unheard(conn, note)? else {
        return Ok(None);
    };
    crag_core::store::together(conn, |conn| {
        // The person may have typed it a moment ago.
        if let (Some(harness), false) = (shows_who(waits.harness.as_deref()), turns.is_empty()) {
            crag_core::observe::backfill::of_session(conn, harness.name(), session, turns)?;
        }
        heard_in(conn, &waits, session, false)
    })
}

/// A turn of `session` ended, so its messages say who wrote them: what was asked for in
/// it holds from now on, or is dropped. Writes.
pub(crate) fn settle_turn(
    conn: &Connection,
    install: &Install,
    harness: &str,
    session: &str,
) -> Result<()> {
    record::change(conn, |conn| {
        for waits in record::unclear(conn, harness, session)? {
            heard_in(conn, &waits, session, true)?;
            // What cannot be signed now is signed later.
            let sign = || record::enter(conn, install, Scope::Note(waits.note), 1);
            if let Err(e) = record::attempt(conn, sign) {
                eprintln!("crag: note {} is not signed yet: {e:#}", waits.note);
            }
        }
        Ok(())
    })
}

/// What a tool has not written down yet it has by the end of the turn, when it `is_over`.
fn heard_in(
    conn: &Connection,
    waits: &record::Unheard,
    session: &str,
    is_over: bool,
) -> Result<Option<String>> {
    let Some(harness) = shows_who(waits.harness.as_deref()) else {
        return Ok(None);
    };
    let (note, first) = (waits.note, waits.first);
    let is_said = asked_me_first(conn, harness.name(), Some(session), note, first)?;
    let (heard, says) = match is_said {
        AskedMeFirst::Yes(message) => (record::Heard::Said(Some(message)), None),
        AskedMeFirst::Unclear if !is_over => (record::Heard::Unclear, None),
        AskedMeFirst::Used(other) => (record::Heard::NotSaid, Some(AskReply::Used(other))),
        _ => (record::Heard::NotSaid, Some(AskReply::NotSaid)),
    };
    record::heard(conn, note, session, heard)?;
    Ok(says.map(|says| ask_reply(note, first, says)))
}

/// Puts who asked to be asked first beside each of these hits, for
/// [`crag_core::text::ask_lines`]. Reads.
pub(crate) fn say_who<'a>(conn: &Connection, hits: impl IntoIterator<Item = &'a mut Value>) {
    let hits: Vec<&mut Value> = hits.into_iter().collect();
    let ids: Vec<i64> = hits.iter().filter_map(|hit| hit["id"].as_i64()).collect();
    match record::asked_first(conn, &ids) {
        Ok(found) => {
            for hit in hits {
                let askers = hit["id"].as_i64().and_then(|id| found.get(&id));
                if let Some(askers) = askers {
                    hit["ask_first"] = askers.iter().map(asker_json).collect();
                }
            }
        }
        Err(e) => eprintln!("crag: who asked to be asked first cannot be read: {e:#}"),
    }
}

fn asker_json(asker: &record::Asker) -> Value {
    let at = crag_core::store::stamp::iso_of_micros(asker.at);
    json!({ "name": asker.shown(), "own": asker.own, "at": at })
}

/// The notes to say for the marks on the file at `path` that are not among `told`, each
/// with everybody who asked, as [`crag_core::text::ask_lines`] reads them. What is told by
/// that is added to `told`. Reads.
///
/// A teammate's note does not say where its repository is here, so the file is looked for
/// by its core, its project and its path from the top. Asking git where that is costs a
/// few processes, and is only done where anybody marked anything.
pub(crate) fn on_file(
    conn: &Connection,
    roots: &DeviceRoots,
    path: &Path,
    told: &mut Vec<Told>,
) -> Result<Vec<(i64, Value)>> {
    if !record::has_asks(conn)? {
        return Ok(Vec::new());
    }
    let Some(file) = crag_core::observe::anchored(&crag_core::paths::slash(path)) else {
        return Ok(Vec::new());
    };
    let folder = path.parent();
    let named = folder.and_then(crag_core::cores::for_folder);
    let core = match &named {
        Some(named) => crag_core::cores::resolve(conn, named)?,
        None => None,
    };
    let project = folder.and_then(|folder| crate::standing::project_at(folder, conn, roots));
    let project = crag_core::cores::project_for(conn, folder, project)?;
    let personal = 1;
    let core = core.unwrap_or(personal);
    let mut notes: Vec<i64> = Vec::new();
    for asked in record::asked_about(conn, core, project.as_deref(), &file.rel)? {
        let mark = (asked.marked, asked.asker.name);
        if told.contains(&mark) {
            continue;
        }
        told.push(mark);
        for note in asked.current {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
    }
    let mut askers = record::asked_first(conn, &notes)?;
    let with = |note: i64| {
        let askers = askers.remove(&note).unwrap_or_default();
        (note, askers.iter().map(asker_json).collect())
    };
    Ok(notes.into_iter().map(with).collect())
}

#[cfg(test)]
mod tests;
