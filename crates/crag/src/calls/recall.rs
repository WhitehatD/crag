//! `recall`: what is known about a question, one note whole, or one session's
//! record.

use super::unasked::{self, Unasked};
use super::{asks, past, refuse, Caller, Ledger};
use anyhow::Result;
use crag_core::observe::Depth;
use crag_core::session::given::Seen;
use crag_core::store::open;
use crag_core::subject::{Slot, Slots};
use crag_core::{clock, files, later, record, source, text, Deadline, Hit, Origin, Scope};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Instant;

/// What `recall` is given: one of `query`, `source_id` and `session`.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Recall {
    /// What to search for.
    #[serde(default)]
    pub(crate) query: Option<String>,
    /// The query with the agent's last reply after it, when it answers one
    /// ("yes, do it"): what the prompt hook sends beside the prompt.
    #[serde(default)]
    pub(crate) with_reply: Option<String>,
    /// What the session has been doing: the files its agent touched last and
    /// the searches it ran.
    #[serde(default)]
    pub(crate) record: Option<String>,
    /// Return the ranked notes as they are, without answering an older note
    /// of a subject by its newest: what plain search would return, for a
    /// comparison.
    #[serde(default)]
    pub(crate) as_ranked: bool,
    /// How many of the hits are shown whole, with their fragment and what is
    /// said under them; the rest carry their headline and subject only, and one
    /// that has no headline its fragment. Absent, every hit.
    #[serde(default)]
    pub(crate) full: Option<usize>,
    /// Notes only, without what was seen: the prompt hook delivers notes.
    #[serde(default)]
    pub(crate) notes_only: bool,
    /// How many passages of what was said come back beside the notes, at most
    /// [`super::past::PASSAGES_MAX`]. Absent, [`super::past::PASSAGES`], or none
    /// for a caller asking for notes only.
    #[serde(default)]
    pub(crate) said: Option<usize>,
    /// One note whole, instead of searching; or, below zero, one thing seen: what
    /// a recall numbers it by.
    #[serde(default)]
    pub(crate) source_id: Option<i64>,
    /// One session's record whole, instead of searching: what was said in it,
    /// by whom its harness recorded, what it last did, and where it left its work.
    /// With a query, what was seen in that session about it. The start of an id is
    /// enough where one session has it.
    #[serde(default)]
    pub(crate) session: Option<String>,
    /// One project to search in. Absent, the project of the repository the
    /// caller stands in; blank or unknown, every project.
    #[serde(default)]
    pub(crate) project: Option<String>,
    /// Several projects to search in at once, one ranking across them: what
    /// the prompt hook sends for the chain the agent stands in and the
    /// projects its conversation touched. Takes precedence over `project`.
    #[serde(default)]
    pub(crate) projects: Vec<String>,
    /// How many notes, and how many things seen; when nothing is said, 5, and
    /// [`MORE`] notes in a line each. Who asks for [`text::WHOLE_FROM`] or more is
    /// given their words whole.
    #[serde(default)]
    pub(crate) limit: Option<usize>,
    /// The caller shows only some hits and says which itself
    /// ([`super::moments::delivered`]; the prompt hook), so this recall names none
    /// as shown.
    #[serde(default)]
    pub(crate) reports_shown: bool,
    /// Nobody asked: the notes are for a prompt, which is given only what is likely
    /// enough to help. Only the prompt hook says so, and no call can.
    #[serde(skip)]
    pub(crate) unasked: Option<Unasked>,
}

impl Recall {
    pub(crate) fn limit(&self) -> usize {
        self.limit.unwrap_or(5)
    }

    /// How many notes after those are given a line each: none to a caller that
    /// says how many it wants.
    pub(crate) fn more(&self) -> usize {
        self.limit.map_or(MORE, |_| 0)
    }

    /// Whether what is found is given whole: an agent that asks for so much wants to
    /// read it all, and not to open one after another. A hook shows what it chooses.
    pub(crate) fn whole(&self) -> bool {
        self.limit() >= text::WHOLE_FROM && !self.reports_shown && !self.notes_only
    }
}

/// How many notes a search gives in a line each after the ones it gives in full.
/// On 109 real searches the note the agent then used is among the first five for
/// 59% and among the first eight for 66%, for some 30 tokens a line.
pub(crate) const MORE: usize = 3;

/// What a recall found.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    /// The answer in JSON: [`crag_core::text`] puts it in words
    /// for an agent, and [`crate::say::Hit`] and [`crate::say::Said`] read it.
    pub(crate) reply: Value,
    /// The notes it puts in front of the agent, for [`super::moments::shown`].
    /// Empty when the caller shows only some of them (`reports_shown`).
    pub(crate) shown: Vec<i64>,
}

/// Answer `ask`. Reads. What git did to the files a note declares is asked until
/// `until`; a note whose turn did not come is given without it.
pub(crate) fn recall(on: Ledger, by: &Caller, ask: &Recall, until: Deadline) -> Result<Answer> {
    let mut answer = match (ask.query.as_deref(), ask.source_id, ask.session.as_deref()) {
        (Some(query), None, None) => search(on, by, ask, query, until)?,
        (None, Some(id), None) if id < 0 => moment(on.conn, -id)?,
        (None, Some(id), None) => whole(on.conn, id, until)?,
        (Some(query), None, Some(session)) => within(on.conn, ask, query, session, until)?,
        (None, None, Some(session)) => record_of(on.conn, session, until)?,
        (None, None, None) => {
            return refuse(
                "a search needs a query; or give a source_id for one note whole, or a session \
                 for one session's record",
            )
        }
        _ => return refuse("give one of query, source_id or session, not several"),
    };
    if ask.reports_shown {
        answer.shown.clear();
    }
    Ok(answer)
}

/// The longest git is asked about one note that is not searched for.
pub(crate) const RECALL_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The notes that answer `query`, and what was seen and said about it.
///
/// Every folder is searched: what one project needs was often learnt in another
/// (30% of real prompts needed a note from another project). The projects the
/// caller stands in only rank higher. An older note of a subject is answered by
/// the newest, in its place, and said under it.
fn search(on: Ledger, by: &Caller, ask: &Recall, query: &str, until: Deadline) -> Result<Answer> {
    let started = Instant::now();
    let conn = on.conn;
    let scope = match ask.projects.is_empty() {
        true => Scope::project(on.project(ask.project.as_deref(), by).as_deref()),
        false => Scope::within(&ask.projects),
    };
    // The notes of a shared core have the name everybody uses for this repository
    // there, which need not be what its folder is called here.
    let mut here = scope.projects().to_vec();
    if ask.project.as_deref().is_none_or(|p| p.trim().is_empty()) {
        let shared = on.project_in_core(by, None);
        here.extend(shared.filter(|project| !here.contains(project)));
    }
    let here = &here[..];
    // Only an agent's own search is read for the days it names. In a prompt they
    // are mostly beside the point: "fix what broke yesterday".
    let during = match ask.reports_shown {
        true => Vec::new(),
        false => clock::during(query),
    };
    let question = crag_core::Ask {
        prompt: query,
        with_reply: ask.with_reply.as_deref(),
        record: ask.record.as_deref(),
        here,
        as_ranked: ask.as_ranked,
        during: &during,
        ..Default::default()
    };

    // A caller asking for notes only gets what was said when it names how much.
    let said = match ask.said {
        None if ask.notes_only => 0,
        n => n.unwrap_or(past::PASSAGES).min(past::PASSAGES_MAX),
    };
    let named = !ask.reports_shown && ask.project.as_deref().is_some_and(|p| !p.trim().is_empty());
    let of_the_past = past::Ask {
        // The query, and the reply it answers.
        asked: ask.with_reply.as_deref().unwrap_or(query),
        // Who names a project asks about that one, and not about where it stands.
        folder: by.folder.as_deref().filter(|_| !named),
        here,
        named,
        // A hook puts it in front of a session, which has its own words already.
        but: by.session.as_deref().filter(|_| ask.reports_shown),
        only: None,
        seen: if ask.notes_only { 0 } else { ask.limit() },
        said,
        during: &during,
        whole: ask.whole(),
    };
    // It takes longer than the notes do, so a second thread looks for it
    // meanwhile, where there is a processor for one.
    let wanted = of_the_past.seen + of_the_past.said > 0;
    let two = wanted && crag_core::processors::count() > 1;
    let other = two.then(|| open::beside(conn)).flatten();
    let ((hits, more), past) = std::thread::scope(|threads| -> Result<_> {
        let in_the_past = other.and_then(|other| {
            let thread = std::thread::Builder::new().stack_size(1 << 20);
            let ask = &of_the_past;
            thread
                .spawn_scoped(threads, move || past::find(&other, ask))
                .ok()
        });
        let hits = notes(on, &question, by, ask, until)?;
        let past = in_the_past.and_then(|t| t.join().ok());
        Ok((hits, past.unwrap_or_else(|| past::find(conn, &of_the_past))))
    })?;

    // A hit and every note its later line names are put in front of the agent.
    let named = |hit: &Value| -> Vec<i64> {
        // And every answer its open line names.
        let named = [&hit["later"], &hit["open_on_subject"]["notes"]];
        let named = named.into_iter().filter_map(Value::as_array).flatten();
        let ids = std::iter::once(hit).chain(named);
        ids.filter_map(|n| n["id"].as_i64()).collect()
    };
    let shown = hits.iter().chain(&more).flat_map(named).collect();
    let project = match scope.projects() {
        [one] => Some(one),
        _ => None,
    };
    let reply = json!({
        "ok": true,
        "query": query,
        "project": project,
        "said": past.said,
        "projects": here,
        "checked": clock::now_minute(),
        "elapsed_ms": started.elapsed().as_millis(),
        "hits": hits,
        // The notes that rank after them, a line each.
        "more": more,
        "seen": past.seen,
        "whole": ask.whole(),
    });
    Ok(Answer { reply, shown })
}

/// The notes that answer `question`, each as [`hit_json`] has it, and the first of
/// them as [`detail_hit`] does; and those that rank after them, as [`line_json`].
fn notes(
    on: Ledger,
    question: &crag_core::Ask,
    by: &Caller,
    ask: &Recall,
    until: Deadline,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let conn = on.conn;
    let asked = question.with_reply.unwrap_or(question.prompt);
    let folded = ask.unasked.as_ref().map_or(0, |how| how.folded);
    let seen = by.session.as_deref();
    let seen = seen.map(|session| Seen::since(conn, session, folded));
    let seen = seen.transpose()?.unwrap_or_default();
    let (mut found, named) = match &ask.unasked {
        Some(how) => unasked::notes(on, question, ask, how, &seen)?,
        None => {
            let most = ask.limit() + ask.more();
            (crag_core::recall(conn, question, most)?, Vec::new())
        }
    };
    let after = found.split_off(found.len().min(ask.limit()));
    let more = after.iter().map(|h| line_json(h, conn, asked)).collect();
    let mut slots = Slots::new(conn)?;
    let mut hits: Vec<Value> = Vec::with_capacity(found.len());
    for h in &found {
        let mut hit = hit_json(h, conn, &mut slots);
        if seen.has(h.id) && !named.contains(&h.id) {
            hit["shown"] = json!(true);
        }
        // A prompt passes over what its session was shown, and with it the line
        // that says the subject is open. So an answer the session has not seen,
        // the newest of them, speaks for the subject instead.
        if ask.reports_shown && hit["shown"] == true {
            let answers = hit["open_on_subject"]["notes"].as_array();
            let answers = answers
                .into_iter()
                .flatten()
                .filter_map(|n| n["id"].as_i64());
            for id in answers.collect::<Vec<_>>() {
                if seen.has(id) {
                    continue;
                }
                if let Some(other) = crag_core::recall::by_id(conn, id)? {
                    hit = hit_json(&other, conn, &mut slots);
                }
                break;
            }
        }
        if hits.iter().all(|before| before["id"] != hit["id"]) {
            hits.push(hit);
        }
    }
    drop(slots);
    // The first `full` hits a caller can still show: one this session was
    // shown, or that a newer note replaced, is passed over and not counted.
    let showable = |hit: &&mut Value| {
        hit["shown"] != true && hit["historical"].is_null() && hit["superseded_by_newer"].is_null()
    };
    let full = ask.full.unwrap_or(ask.limit());
    let chars = if ask.whole() { usize::MAX } else { STORY_CHARS };
    for (i, hit) in hits.iter_mut().filter(showable).enumerate() {
        if i < full {
            detail_hit(hit, conn, asked, chars, until);
        } else if hit["headline"].as_str().is_none_or(|h| h.trim().is_empty()) {
            tell(hit, conn, asked, STORY_CHARS);
        }
    }
    asks::say_who(conn, &mut hits);
    Ok((hits, more))
}

/// One session's record ([`crag_core::observe::session`]): what was said in it,
/// by whom, what it last did and answered, and where it left its work.
fn record_of(conn: &Connection, session: &str, until: Deadline) -> Result<Answer> {
    let session = whole_id(conn, session)?;
    let Some(left) = crate::left_off::begin(conn, &session, None, Depth::WHOLE, until)? else {
        return refuse(format!("no session {session:?} in the record"));
    };
    let left = left.wait();
    let reply = json!({
        "ok": true,
        "session": left.session_id,
        "harness": left.harness,
        "last_seen_at": left.last_seen_at,
        "said": left.said,
        "unattributed": left.unattributed,
        "did": left.did,
        "left_off": text::left_off(&left, None, text::ANSWER_WHOLE),
    });
    Ok(Answer {
        reply,
        ..Default::default()
    })
}

/// One thing seen, whole.
fn moment(conn: &Connection, id: i64) -> Result<Answer> {
    let Some(moment) = past::whole(conn, id)? else {
        return refuse(format!("nothing seen has the number -{id}"));
    };
    Ok(Answer {
        reply: json!({ "ok": true, "moment": moment }),
        ..Default::default()
    })
}

/// What was seen in one session about `query`; its record, where nothing of it has
/// a word of that.
fn within(
    conn: &Connection,
    ask: &Recall,
    query: &str,
    session: &str,
    until: Deadline,
) -> Result<Answer> {
    let session = whole_id(conn, session)?;
    let during = clock::during(query);
    let of_it = past::Ask {
        asked: query,
        folder: None,
        here: &[],
        named: false,
        but: None,
        only: Some(&session),
        seen: ask.limit(),
        said: 0,
        during: &during,
        whole: ask.whole(),
    };
    let past = past::find(conn, &of_it);
    if past.seen.is_empty() {
        return record_of(conn, &session, until);
    }
    Ok(Answer {
        reply: json!({ "ok": true, "query": query, "within": session, "seen": past.seen,
            "whole": ask.whole() }),
        ..Default::default()
    })
}

/// The most sessions named where the start of an id is that of several.
const LIKE_IT: usize = 5;

/// The id that `given` is, or is the start of: an agent is shown the first part of
/// one, and often gives back no more of a whole one.
fn whole_id(conn: &Connection, given: &str) -> Result<String> {
    // It may be copied with the marks around it.
    let given = given.trim().trim_matches(['"', '\'', '`', '.', '…']);
    if given.is_empty() {
        return refuse("no session was named");
    }
    let mut like = crag_core::observe::sessions_beginning(conn, given, LIKE_IT)?;
    if like.len() > 1 && !like.iter().any(|id| id == given) {
        return refuse(format!(
            "more than one session begins with {given:?}: {}",
            like.join(", ")
        ));
    }
    match like.pop() {
        Some(one) if like.is_empty() => Ok(one),
        // The id itself, or one only the record knows.
        _ => Ok(given.to_string()),
    }
}

/// The most notes one note whole names under it in each direction.
const RELATIONS_WHOLE: usize = 5;

/// One note whole: its story, what it stands as, and what was declared about it;
/// or, for an instruction file, its path and never the file.
fn whole(conn: &Connection, id: i64, until: Deadline) -> Result<Answer> {
    let Some(source) = source::head(conn, id)? else {
        return refuse(format!("no note or file with id {id}"));
    };
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<String>,
    );
    let (tags, created, updated, replaced_by, headline): Row = conn.query_row(
        "SELECT tags, created_at, updated_at, superseded_by, headline FROM insights WHERE id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let mut reply = json!({
        "ok": true,
        "id": source.id,
        "origin": source.origin.as_str(),
        "project": source.project,
        "type": source.note_type,
        "saved": created.as_deref().map(clock::date),
        "updated": updated.as_deref().map(clock::date),
        "checked": clock::now_minute(),
    });
    if source.origin == Origin::Repo {
        reply["path"] = json!(source.path);
        return Ok(Answer {
            reply,
            ..Default::default()
        });
    }

    let mut shown = vec![id];
    reply["outside"] = json!(record::outside(conn, id)?);
    let mut slots = Slots::new(conn)?;
    if let Some(slot) = slot_of(id, 0, &mut slots) {
        reply["subject"] = json!(slot.subject);
        if let Some(open) = slot.open {
            shown.extend(open.notes.iter().map(|note| note.id));
            reply["open_on_subject"] = json!(open);
        }
    }
    drop(slots);
    reply["by"] = json!(told(conn, id));
    say_afterwards(conn, id, &source.note_type, &mut reply);
    if is_changed(conn, id) {
        reply["story"] = json!(record::CHANGED);
    } else {
        reply["story"] = json!(source.text);
        reply["headline"] = json!(headline);
    }
    let since = files_since(conn, id, until);
    if !since.is_empty() {
        reply["files_since"] = json!(since);
    }
    let later = later::later(conn, id, RELATIONS_WHOLE).unwrap_or_default();
    if !later.is_empty() {
        shown.extend(later.iter().map(|l| l.id));
        reply["later"] = json!(later);
    }
    let earlier =
        later::earlier(conn, id, RELATIONS_WHOLE, EARLIER_CHARS, None).unwrap_or_default();
    if !earlier.is_empty() {
        shown.extend(earlier.iter().map(|e| e.id));
        reply["earlier"] = json!(earlier);
    }
    reply["tags"] = json!(tags);
    if replaced_by.is_some() {
        reply["historical"] = json!("replaced by a newer note");
    } else if crag_core::recall::retired_tool_named(&source.text).is_some() {
        reply["historical"] = json!(NAMES_RETIRED_TOOLS);
    }
    asks::say_who(conn, [&mut reply]);
    Ok(Answer { reply, shown })
}

/// What git did, since note `id` was saved, to the files it declares: as many of
/// them as were asked about by `until`.
fn files_since(conn: &Connection, id: i64, until: Deadline) -> Vec<String> {
    let declared = files::of_note(conn, id).unwrap_or_default();
    let in_time = declared.iter().take_while(|_| !until.passed());
    in_time.filter_map(files::since).collect()
}

const NAMES_RETIRED_TOOLS: &str = "names tools that no longer exist";

/// Why a note is historical: it names a tool that no longer exists, or a newer
/// handoff of its project replaced it.
pub(super) fn historical_of(h: &Hit) -> Option<&'static str> {
    if h.superseded_by_newer.is_some() {
        return Some("a newer handoff is current");
    }
    crag_core::recall::retired_tool_named(&h.content).map(|_| NAMES_RETIRED_TOOLS)
}

/// How much of an earlier note a later one carries: the window of it the
/// query is most in, never the whole note, which `recall(source_id=N)`
/// returns.
const EARLIER_CHARS: usize = 240;

/// The most notes a recall hit names under it in each direction. A relation
/// that says something about a fact (`replaces`, `builds on`) is named before
/// one that only says the subject is shared (`see`), so a hit's own words are
/// not buried under its neighbours.
const RELATIONS_PER_HIT: usize = 2;

/// One recall hit without its words: what it is called, when it was saved, and
/// its place on its subject. [`detail_hit`] adds what it says.
pub(crate) fn hit_json(h: &Hit, conn: &Connection, slots: &mut Slots) -> Value {
    let slot = slot_of(h.id, 3, slots);
    let mut hit = json!({
        "subject": slot.as_ref().map(|s| s.subject.clone()),
        "current_on_subject": slot.as_ref().and_then(|s| s.current.clone()),
        "earlier_on_subject": slot.as_ref().map(|s| s.earlier.clone()).unwrap_or_default(),
        "headline": headline(conn, h.id),
        "id": h.id,
        "project": h.project,
        "type": h.note_type,
        "saved": h.created_at.as_deref().map(clock::date),
        "story": "",
        "chars": h.content.chars().count(),
        "whole": format!("recall(source_id={})", h.id),
        "relevance": { "score": h.score },
    });
    if let Some(by) = told(conn, h.id) {
        hit["by"] = json!(by);
    }
    say_afterwards(conn, h.id, &h.note_type, &mut hit);
    if let Some(open) = slot.and_then(|s| s.open) {
        hit["open_on_subject"] = json!(open);
    }
    if let Some(old) = h.stood_in_for {
        hit["stood_in_for"] = json!(old);
    }
    if let Some(why) = historical_of(h) {
        hit["historical"] = json!(why);
    }
    if let Some(current) = h.superseded_by_newer {
        hit["superseded_by_newer"] = json!(current);
    }
    hit
}

/// Says in `out` which session a note was written from afterwards, `a Codex session of
/// 2026-11-03`, and when. Both are the person's own days, as the note itself has them.
/// Nothing for a note its own session saved.
fn say_afterwards(conn: &Connection, id: i64, note_type: &str, out: &mut Value) {
    if note_type != crag_core::first::NOTE_TYPE {
        return;
    }
    let Ok(Some(from)) = crag_core::first::ledger::written_from(conn, id) else {
        return;
    };
    let tool = crate::harness::Harness::parse(&from.harness);
    let shown = tool.map_or(from.harness, |h| h.dialect().display.into());
    let of = crag_core::words::a(&shown);
    out["afterwards"] = format!("{of} session of {}", from.happened_on).into();
    out["saved"] = from.written_on.into();
}

/// Whether the words of a note are not the ones that were signed
/// ([`record::is_changed`]). When it cannot be told, the note is shown as it is and
/// the log says why.
fn is_changed(conn: &Connection, id: i64) -> bool {
    record::is_changed(conn, id).unwrap_or_else(|e| {
        eprintln!("crag: whether note {id} was changed cannot be read: {e:#}");
        false
    })
}

/// Who wrote a note, as an agent is told it ([`record::told`]).
fn told(conn: &Connection, id: i64) -> Option<String> {
    record::told(conn, id).unwrap_or_else(|e| {
        eprintln!("crag: who wrote note {id} cannot be read: {e:#}");
        None
    })
}

/// The place of note `id` on its subject ([`crag_core::subject::slot`]). A ledger
/// whose links cannot be read still delivers its notes, and the log says why
/// this one is shown without its subject.
fn slot_of(id: i64, n: usize, slots: &mut Slots) -> Option<Slot> {
    crag_core::subject::slot(id, n, slots).unwrap_or_else(|e| {
        eprintln!("crag: the subject of note {id} cannot be read: {e:#}");
        None
    })
}

/// Fill in the fragment of a hit that answers `query`, at most `chars` of it, unless
/// its words are not the ones that were signed: then its headline says so.
fn tell(hit: &mut Value, conn: &Connection, query: &str, chars: usize) {
    if hit["id"].as_i64().is_some_and(|id| is_changed(conn, id)) {
        hit["chars"] = json!(0);
        return;
    }
    let content = conn.query_row(
        "SELECT content FROM insights WHERE id = ?1",
        [hit["id"].as_i64()],
        |r| r.get::<_, String>(0),
    );
    if let Ok(content) = content {
        let story = crag_core::recall::sentences::answering(&content, query, chars);
        hit["story"] = json!(story);
    }
}

/// A note given one line: its number, its day and its headline, or, when it has
/// none, the part of it the query is about.
pub(crate) fn line_json(h: &Hit, conn: &Connection, query: &str) -> Value {
    let mut hit = json!({
        "id": h.id,
        "project": h.project,
        "saved": h.created_at.as_deref().map(clock::date),
        "headline": headline(conn, h.id),
        "superseded_by_newer": h.superseded_by_newer,
    });
    if hit["headline"].is_null() {
        let line = text::LINE_CHARS;
        let story = crag_core::recall::sentences::answering(&h.content, query, line);
        hit["story"] = json!(story);
    }
    hit
}

/// The line the saving agent wrote for note `id`, when it wrote one; or that the note
/// is not as it was signed.
fn headline(conn: &Connection, id: i64) -> Option<String> {
    if is_changed(conn, id) {
        return Some(record::CHANGED.to_string());
    }
    let read = conn.query_row("SELECT headline FROM insights WHERE id = ?1", [id], |r| {
        r.get(0)
    });
    read.ok().flatten()
}

/// Fill in what a hit shows in full: its fragment, what was declared about
/// it since, what it named, and what git did to its declared files, asked until
/// `until`. Only for the hits a reply shows whole; the rest go by headline and
/// subject. Of its story at most `chars`.
pub(crate) fn detail_hit(
    hit: &mut Value,
    conn: &Connection,
    query: &str,
    chars: usize,
    until: Deadline,
) {
    let Some(id) = hit["id"].as_i64() else {
        return;
    };
    tell(hit, conn, query, chars);
    // What was saved after this note about the same things: said with the
    // note, never as a verdict on it.
    if let Ok(later) = later::later(conn, id, RELATIONS_PER_HIT) {
        if !later.is_empty() {
            hit["later"] = json!(later);
        }
    }
    // What this note named in its refs line, in those notes' own words: a
    // replaced note is not searched, so its old value travels here.
    if let Ok(earlier) = later::earlier(conn, id, RELATIONS_PER_HIT, EARLIER_CHARS, Some(query)) {
        if !earlier.is_empty() {
            hit["earlier"] = json!(earlier);
        }
    }
    let since = files_since(conn, id, until);
    if !since.is_empty() {
        hit["files_since"] = json!(since);
    }
}

/// How much of a note's story a recall hit carries: the fragment around
/// the query's words.
pub(crate) const STORY_CHARS: usize = 320;

#[cfg(test)]
mod tests;
