//! *Ask me first*: a person marks what a note says, and whoever is about to change
//! that is told to ask them.

use super::Caller;
use crate::harness::Harness;
use anyhow::Result;
use crag_core::observe::author::Turn;
use crag_core::observe::{asked_me_first, AskedMeFirst, Asking};
use crag_core::record::{self, Install, Scope};
use crag_core::store::DeviceRoots;
use crag_core::text::{ask_reply, AskReply};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::Path;

/// A mark a session was told of: the note, and who asked.
pub(crate) type Told = (i64, String);

/// Whether the person said it to an agent in `harness`. crag has seen no message of a tool
/// it does not know.
fn said_to(
    conn: &Connection,
    harness: Option<Harness>,
    session: Option<&str>,
    asking: &Asking,
) -> Result<AskedMeFirst> {
    let Some(harness) = harness else {
        return Ok(AskedMeFirst::Unseen);
    };
    let says_who = harness.says_who_typed();
    asked_me_first(conn, harness.name(), session, says_who, asking)
}

/// Marks note `id` as one the person wants to be asked about first, or takes that back,
/// and says what came of it. Writes.
///
/// An agent sets the field, and an agent's word is not a person's. It counts together
/// with what the person typed: one of their last messages has to say so, in the words for
/// this and not for the other, and none is good for two notes unless it names them. Where
/// crag does not know the words, it is the agent that understood them.
/// Only the hook knows which session this is ([`settle`]), so where the client does not
/// say it, any session of that tool is looked at here and the very one there. It is the same
/// in every tool. Where no hook of crag's runs, no message was seen, and the mark waits for
/// the person to type `crag ask-first`.
pub(crate) fn ask_first(
    conn: &Connection,
    install: &Install,
    by: &Caller,
    asking: &Asking,
) -> Result<String> {
    let (id, first) = (asking.note, asking.first);
    let is_unknown = asking
        .quote
        .is_some_and(|quote| crag_core::words::asks_in(quote).is_empty());
    if is_unknown && first {
        let askers = record::asked_first(conn, &[id])?.remove(&id);
        if askers.is_some_and(|askers| askers.iter().any(|asker| asker.own)) {
            return Ok(ask_reply(id, first, AskReply::Already));
        }
    }
    let client = by.harness.as_deref();
    let said_in = by.session.as_deref();
    let harness = client.and_then(Harness::of_client);
    let is_said = said_to(conn, harness, said_in, asking)?;
    let (how, words) = match &is_said {
        AskedMeFirst::Yes(words) => (Some("said"), Some(words)),
        AskedMeFirst::Unclear(words) => (None, Some(words)),
        AskedMeFirst::Unseen => (None, None),
        AskedMeFirst::Used(other) => return Ok(ask_reply(id, first, AskReply::Used(*other))),
        AskedMeFirst::No => {
            let says = match asking.quote {
                Some(_) => AskReply::NotQuoted,
                None => AskReply::NotSaid,
            };
            return Ok(ask_reply(id, first, says));
        }
    };
    let new = record::NewAsk {
        note: id,
        first,
        how,
        harness: harness.map(Harness::name).or(client),
        session: said_in,
        words,
    };
    let done = record::ask(conn, install, &new)?;
    let reply = match (&done, is_said) {
        (record::AskDone::Waits, AskedMeFirst::Unseen) => AskReply::Unseen(called(client)),
        (record::AskDone::Waits, _) => AskReply::Unclear,
        _ if is_unknown => AskReply::Understood(&done),
        _ => AskReply::Done(&done),
    };
    Ok(ask_reply(id, first, reply))
}

/// What a person calls the tool of this client.
fn called(client: Option<&str>) -> &str {
    let known = client.and_then(Harness::of_client);
    let known = known.map(|harness| harness.dialect().display);
    known.or(client).unwrap_or("this tool")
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
        let harness = waits.harness.as_deref().and_then(Harness::of_client);
        if let (Some(harness), false) = (harness, turns.is_empty()) {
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
    let (note, first) = (waits.note, waits.first);
    let client = waits.harness.as_deref();
    let harness = client.and_then(Harness::of_client);
    let asking = Asking {
        note,
        first,
        quote: waits.said.as_deref(),
    };
    let mut is_said = said_to(conn, harness, Some(session), &asking)?;
    // crag is given what people type in this tool, and nobody typed here.
    if is_said == AskedMeFirst::Unseen
        && said_to(conn, harness, None, &asking)? != AskedMeFirst::Unseen
    {
        is_said = AskedMeFirst::No;
    }
    let (heard, says) = match &is_said {
        AskedMeFirst::Yes(words) => (record::Heard::Said(Some(words)), None),
        AskedMeFirst::Unclear(words) if !is_over => (record::Heard::Unclear(Some(words)), None),
        AskedMeFirst::Unseen => (
            record::Heard::Unclear(None),
            Some(AskReply::Unseen(called(client))),
        ),
        AskedMeFirst::Used(other) => (record::Heard::NotSaid, Some(AskReply::Used(*other))),
        _ => (record::Heard::NotSaid, Some(AskReply::NotSaid)),
    };
    record::heard(conn, note, session, heard)?;
    Ok(says.map(|says| ask_reply(note, first, says)))
}

/// Everything this person marked, for an agent that is asked what they want to be asked
/// about. `None` where they marked nothing. Reads.
pub(crate) fn listed(conn: &Connection) -> Result<Option<String>> {
    let own = record::own_asks(conn)?.marked;
    if own.is_empty() {
        return Ok(None);
    }
    let mut said = vec![format!(
        "They want to be asked first about {}. To end one, save with its number as note and \
         ask_first \"{} \" and their sentence.",
        crag_core::words::many(own.len(), "note"),
        crag_core::text::STOP
    )];
    for own in own.iter().take(LISTED) {
        said.push(crate::core_cmd::ask_first::line(conn, own.note)?);
    }
    if own.len() > LISTED {
        said.push(format!("{} more, with crag ask-first", own.len() - LISTED));
    }
    Ok(Some(said.join("\n")))
}

/// How many marks a search lists.
const LISTED: usize = 30;

/// What a prompt says of notes by itself ([`in_prompt`]).
#[derive(Debug, Default)]
pub(crate) struct InPrompt {
    /// The notes it is about, each with whether to ask first.
    pub(crate) about: Vec<(i64, bool)>,
    /// What the agent is told of it.
    pub(crate) says: String,
}

/// How many marked notes an agent is shown to choose from.
const TO_CHOOSE: usize = 3;

/// What `typed` says of being asked first that no agent has to understand: "ask me first
/// about #12" is done by the hook ([`from_prompt`]). Who no longer wants to be asked about
/// "that" has their marks shown to the agent, which knows what was talked about, the ones
/// this session was `told` of first. One that is named by its number is said whatever they
/// say of it: "#12 no longer needs my OK" are words crag does not know. `by` is who the
/// harness says wrote it. Reads.
pub(crate) fn in_prompt(
    conn: &Connection,
    harness: Harness,
    typed: &str,
    by: Option<&str>,
    told: &[Told],
) -> Result<InPrompt> {
    use crag_core::words::{asks_about, asks_in, notes_named};
    let (said, named) = (asks_in(typed), notes_named(typed));
    let is_theirs = by.is_none_or(|by| by == crag_core::observe::OPERATOR);
    if said.is_empty() && named.is_empty() || !is_theirs {
        return Ok(InPrompt::default());
    }
    let own = record::own_asks(conn)?.marked;
    let headline = |note: i64| crate::core_cmd::ask_first::line(conn, note);
    let mut found = InPrompt::default();
    let mut lines = Vec::new();
    for (note, first) in asks_about(typed) {
        // The number of something else.
        let Ok(line) = headline(note) else { continue };
        if !first && !own.iter().any(|own| own.note == note) {
            continue;
        }
        let is_known = by.is_some() || !harness.says_who_typed();
        lines.push(match (is_known, first) {
            (true, true) => format!("Marked ask me first: {line}"),
            (true, false) => format!("No longer marked ask me first: {line}"),
            (false, _) => ask_reply(note, first, AskReply::Unclear),
        });
        found.about.push((note, first));
    }
    for note in &named {
        let is_done = found.about.iter().any(|(about, _)| about == note);
        if !is_done && own.iter().any(|own| own.note == *note) {
            lines.push(crag_core::text::ask_holds(*note));
        }
    }
    if lines.is_empty() && said.iter().any(|said| !said.first) && !own.is_empty() {
        let is_told = |note: i64| told.iter().any(|(told, _)| *told == note);
        let mut own: Vec<i64> = own.iter().map(|own| own.note).collect();
        own.sort_by_key(|note| !is_told(*note));
        let own = own.into_iter().take(TO_CHOOSE);
        let own: Vec<String> = own.filter_map(|note| headline(note).ok()).collect();
        lines.push(format!(
            "They may mean one they marked ask me first. If so, save with its number as note \
             and their sentence as ask_first.\n{}",
            own.join("\n")
        ));
    }
    found.says = lines.join("\n");
    Ok(found)
}

/// Does what [`in_prompt`] found, once the message is kept. What it cannot do is said to
/// nobody but the log: the person sees their marks with `crag ask-first`. Writes.
pub(crate) fn from_prompt(
    conn: &Connection,
    install: &Install,
    by: &Caller,
    about: &[(i64, bool)],
) {
    for (note, first) in about {
        let asking = Asking {
            note: *note,
            first: *first,
            quote: None,
        };
        if let Err(e) = record::change(conn, |conn| ask_first(conn, install, by, &asking)) {
            eprintln!("crag: what was typed about note {note} is not kept: {e:#}");
        }
    }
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
