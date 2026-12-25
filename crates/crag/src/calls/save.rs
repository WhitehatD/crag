//! `save`: a new note, or what an agent declares about one that exists.

use super::{asks, refuse, Caller, Ledger, Refused};
use anyhow::Result;
use crag_core::files::{self, Declared};
use crag_core::observe::Asking;
use crag_core::record::{self, Install, NewNote};
use crag_core::refs::{self, Attempt, Logged, Ref, Relation};
use crag_core::{cores, source, subject, Deadline, Origin};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

/// What `save` is given.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Save {
    /// The story of a new note. Required when `source_id` is absent.
    #[serde(default)]
    pub(crate) story: Option<String>,
    /// What the note says, in one line the saving agent writes: what was
    /// decided, approved or found. Delivered first, and every sentence of the
    /// note is read in its light. Required with `refs`.
    #[serde(default)]
    pub(crate) headline: Option<String>,
    /// What the note is about, as a short key the saving agent names
    /// ([`crag_core::subject`]). Required with `refs`.
    #[serde(default)]
    pub(crate) subject: Option<String>,
    /// An existing note to be told of, instead of writing a new one.
    #[serde(default)]
    pub(crate) source_id: Option<i64>,
    #[serde(default)]
    pub(crate) project: Option<String>,
    /// What kind of note it is; a decision when nothing is said.
    #[serde(default)]
    pub(crate) r#type: Option<String>,
    #[serde(default)]
    pub(crate) tags: Option<String>,
    #[serde(default)]
    pub(crate) supersedes: Option<i64>,
    /// The note's relations as a field, `[{note, rel}]` ([`crag_core::refs::structured`]):
    /// given, the story is never read for a refs line.
    #[serde(default)]
    pub(crate) refs: Option<serde_json::Value>,
    /// The files the note is about, the way git names them ([`crag_core::files::declare`]).
    #[serde(default)]
    pub(crate) files: Option<Vec<String>>,
    /// An existing note to declare `refs` on, instead of writing a new one.
    #[serde(default)]
    pub(crate) note: Option<i64>,
    /// The person wants to be asked before anybody changes what this is about, or does
    /// no longer ([`asks::ask_first`]).
    #[serde(default)]
    pub(crate) ask_first: Option<AskFirst>,
}

/// The sentence behind [`crag_core::text::STOP`], where an agent says it ends it.
fn stopped(words: &str) -> Option<&str> {
    let stop = words.get(..crag_core::text::STOP.len())?;
    let is_so = stop.eq_ignore_ascii_case(crag_core::text::STOP);
    is_so.then(|| words[stop.len()..].trim())
}

/// How an agent says that somebody wants to be asked first: with the sentence they typed.
/// One that read an older list of the tools, and a script, say yes or no.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum AskFirst {
    Flag(bool),
    Words(String),
}

impl Save {
    /// What it says of being asked first about note `note`.
    fn asking(&self, note: i64) -> Option<Asking<'_>> {
        let (first, quote) = match self.ask_first.as_ref()? {
            AskFirst::Flag(first) => (*first, None),
            AskFirst::Words(words) => match words.trim() {
                "" => return None,
                "true" => (true, None),
                "false" => (false, None),
                words => match stopped(words) {
                    Some(words) => (false, Some(words).filter(|words| !words.is_empty())),
                    None => (!crag_core::words::ends_asking(words), Some(words)),
                },
            },
        };
        Some(Asking { note, first, quote })
    }

    /// The one note it names beside what it says of being asked first, where it is no note
    /// of its own.
    fn asks_about(&self) -> Option<i64> {
        let is_new = self.story.is_some() || self.source_id.is_some();
        self.ask_first.as_ref().filter(|_| !is_new)?;
        match &refs::structured(self.refs.as_ref()?).ok()?[..] {
            [one] => Some(one.id),
            _ => None,
        }
    }

    /// Whether the note says to ask somebody, and the field for that is empty.
    fn says_to_ask(&self) -> bool {
        self.ask_first.is_none()
            && self
                .headline
                .as_deref()
                .is_some_and(crag_core::words::is_about_asking)
    }

    fn empties(&self) -> bool {
        matches!(&self.ask_first, Some(AskFirst::Words(words)) if words.trim().is_empty())
    }

    fn note_type(&self) -> &str {
        self.r#type.as_deref().unwrap_or("decision")
    }

    /// Whether what the note is about is given in fields. A caller whose tool
    /// list is older than the fields says it in the story's refs line.
    fn in_fields(&self) -> bool {
        self.refs.is_some() || self.headline.is_some() || self.subject.is_some()
    }
}

/// Write a note, or declare `refs`, a headline or a subject on the one `note`
/// names. The answer is JSON, which
/// [`crag_core::text::saved`] puts in words. Writes.
///
/// The files it names are asked of git first, by `until`. Then the note, its
/// relations and its own words in the index are written in one transaction,
/// synced to disk before this returns, and it is signed there too, unless a hook
/// is about to say which session saved it ([`super::moments::edited`]). The encoder is not run here: whoever
/// calls has it read the note after the reply ([`crag_core::index::read_some`]).
pub(crate) fn save(
    on: Ledger,
    install: &Install,
    by: &Caller,
    ask: &Save,
    until: Deadline,
) -> Result<Value> {
    if let Some(id) = ask.note.or_else(|| ask.asks_about()) {
        let mut asking = ask.asking(id);
        if asking.is_none() && ask.empties() && !record::own_marks_over(on.conn, id)?.is_empty() {
            // An agent that clears the field means to end it, and hears what that takes.
            asking = Some(Asking {
                note: id,
                first: false,
                quote: None,
            });
        }
        let said = declare(on.conn, install, id, ask);
        let Some(asking) = asking else {
            return said;
        };
        // What a person wants does not wait for the rest of the form to be right.
        let (mut said, left_out) = match said {
            Ok(said) => (said, None),
            Err(e) if e.is::<Refused>() => {
                let said = json!({
                    "ok": true, "source_id": id, "created": false, "only_ask_first": true,
                });
                (said, Some(e))
            }
            Err(e) => return Err(e),
        };
        let mut says = asks::ask_first(on.conn, install, by, &asking).map_err(its_own_fault)?;
        if let Some(why) = left_out {
            says.push_str(&format!(" Nothing else was changed: {why:#}"));
        }
        said["ask_first"] = json!(says);
        return Ok(said);
    }
    let mut said = match (ask.source_id, ask.story.as_deref()) {
        (Some(_), Some(_)) => {
            refuse("give a story for a new note or a source_id to name one that exists, not both")
        }
        (None, None) => refuse("a new note needs a story"),
        (Some(id), None) => existing(on.conn, id),
        (None, Some(story)) => new_note(on, install, by, ask, story, until),
    }?;
    let asking = said["source_id"].as_i64().and_then(|id| ask.asking(id));
    if let Some(asking) = asking {
        // The note is kept by now, whatever comes of this.
        let says = asks::ask_first(on.conn, install, by, &asking);
        said["ask_first"] = json!(says.unwrap_or_else(|e| format!("Not marked. {e:#}")));
    } else if let Some(id) = said["source_id"].as_i64() {
        // A newer note ends no mark, and what cannot be read costs the answer nothing.
        let marks = record::own_marks_over(on.conn, id).unwrap_or_default();
        let says: Vec<String> = marks.into_iter().map(crag_core::text::ask_holds).collect();
        let forgot = says.is_empty() && ask.says_to_ask();
        if forgot {
            said["ask_first"] = json!(crag_core::text::ask_forgotten(id));
        } else if !says.is_empty() {
            said["ask_first"] = json!(says.join(" "));
        }
    }
    Ok(said)
}

/// What a save wrote, or the note it was told of.
#[derive(Default)]
struct Written {
    id: i64,
    project: Option<String>,
    created: bool,
    refs: Vec<Ref>,
    files: Vec<Declared>,
    /// Notes this agent was shown, when it says its note relates to none: it may
    /// have missed a relation. crag does not judge which.
    unreferenced: Vec<i64>,
    /// Notes it names and was never shown where it works: perhaps numbers
    /// misremembered. Said back, never refused, since the notes exist.
    unshown: Vec<i64>,
    /// What the record says of it.
    saved: Option<record::Saved>,
    subject: Option<String>,
}

/// What a save answers. The note is on disk by now, so what cannot be read back
/// is left out and never costs the answer.
fn answer(conn: &Connection, w: &Written) -> Value {
    let as_json = |f: &Declared| json!({ "path": f.path, "missing": f.sha256.is_none() });
    let mut said = json!({
        "ok": true,
        "source_id": w.id,
        "project": w.project,
        "created": w.created,
        "core": cores::of(conn, w.id).ok().flatten(),
        "superseded": replaced(&w.refs).next(),
        "refs": w.refs,
        "unreferenced": w.unreferenced,
        "unshown": w.unshown,
        "subjects": subject::used(conn, w.project.as_deref(), 12).unwrap_or_default(),
        "files": w.files.iter().map(as_json).collect::<Vec<_>>(),
    });
    if let Some(saved) = &w.saved {
        said["subject"] = json!(w.subject);
        said["hidden"] = json!(saved.hidden);
        said["was_open"] = json!(saved.was_open);
        said["closes"] = json!(saved.closes);
        let wanted = saved.wanted.as_ref();
        said["wanted"] = json!(wanted.map(|(core, why)| json!({ "core": core, "why": why })));
        if let Some(why) = &saved.unsigned {
            eprintln!("crag: note {} is not signed yet: {why}", w.id);
        }
    }
    said
}

/// The notes `refs` say are replaced.
fn replaced(refs: &[Ref]) -> impl Iterator<Item = i64> + '_ {
    let replaces = |r: &&Ref| r.relation == Relation::Supersedes;
    refs.iter().filter(replaces).map(|r| r.id)
}

/// A note named by `source_id`: there is nothing to write.
fn existing(conn: &Connection, id: i64) -> Result<Value> {
    match source::head(conn, id)? {
        None => refuse(format!("source {id} does not exist")),
        Some(s) if s.origin == Origin::Repo => refuse(format!(
            "source {id} is an instruction file ({}), not a note",
            s.path.unwrap_or_default()
        )),
        Some(s) => {
            let named = Written {
                id,
                project: s.project,
                ..Default::default()
            };
            Ok(answer(conn, &named))
        }
    }
}

/// A note is its story, its headline and its subject, about itself. How it
/// relates to other notes is recorded exactly as its agent declares it; what is
/// current on a subject is worked out at delivery from its key and its time.
fn new_note(
    on: Ledger,
    install: &Install,
    by: &Caller,
    ask: &Save,
    story: &str,
    until: Deadline,
) -> Result<Value> {
    let conn = on.conn;
    // A refused save keeps nothing but that it was tried, and how it failed.
    let turned_down = |how: Attempt, why: String| {
        log_attempt(conn, by, how, Logged::default());
        refuse(why)
    };

    // All that is slow comes first: folders, files and git, while others write.
    let mut refs = match relations(ask, story) {
        Ok(refs) => refs,
        Err(why) => {
            let shown = shown_to(conn, by).unwrap_or_default();
            let said = format!("{why}.{}", shown_sentence(&shown));
            return turned_down(Attempt::of_parse_error(&why), said);
        }
    };
    if let Some(old) = ask.supersedes {
        let named: Vec<i64> = replaced(&refs).collect();
        if named.is_empty() {
            refs.retain(|r| r.id != old);
            refs.push(Ref {
                relation: Relation::Supersedes,
                id: old,
            });
        } else if !named.contains(&old) {
            let why = format!(
                "supersedes is {old} and the refs line supersedes {}: name #{old} in the refs line",
                ids(&named)
            );
            return turned_down(Attempt::BadRef, why);
        }
    }
    let files = match files_of(ask, story, by, until)? {
        Ok(files) => files,
        Err(why) => return turned_down(Attempt::BadFile, why),
    };
    let named = ask.project.as_deref().filter(|p| !p.trim().is_empty());
    if named.is_some_and(|p| !crag_core::read::redact::hide(p).1.is_empty()) {
        return refuse(
            "the project looks like a key or a password: name the repository the note is about \
             instead",
        );
    }
    let project = on.project(named, by);
    let standing = project.clone();
    let project = match named {
        Some(_) => project,
        None => on.project_in_core(by, project),
    };
    let subject = ask.subject.as_deref();
    let subject = subject.and_then(|s| subject::normalise(s).ok());
    if let Some(key) = &subject {
        // It is a key others name the note by, and cannot be left out in part.
        if !crag_core::read::redact::hide(key).1.is_empty() {
            return refuse(
                "the subject looks like a key or a password: name what the note is about instead",
            );
        }
    }
    let headline = ask.headline.as_deref().map(str::trim);
    // The repository's `.crag/core` names the core the note belongs to; without
    // one it stays personal.
    let folder = by.folder.as_deref();
    let core = folder.and_then(|f| cores::for_folder(std::path::Path::new(f)));
    let saves_apart = by.harness.as_deref();
    let session_follows = saves_apart.is_some_and(crate::harness::Harness::says_which_session);

    let written = record::change(conn, |conn| {
        if let Some(why) = refs::refusal(conn, &refs)? {
            return Ok(Err(why));
        }
        let note = NewNote {
            story,
            headline: headline.filter(|h| !h.is_empty()),
            subject: subject.as_deref(),
            project: project.as_deref(),
            note_type: ask.note_type(),
            tags: ask.tags.as_deref(),
            refs: &refs,
            files: &files,
            harness: by.harness.as_deref(),
            session: by.session.as_deref(),
            named: core.as_ref(),
            session_follows,
        };
        // Asked before the note is there: with it the project is one crag knows.
        if let (Some(folder), Some(project)) = (folder, &standing) {
            crate::standing::remember(std::path::Path::new(folder), project, conn, on.roots)?;
        }
        let saved = record::save(conn, install, &note).map_err(its_own_fault)?;
        let id = saved.id;
        if let Some(folder) = folder {
            refs::mark_shown(conn, folder, &[id])?;
        }

        let mut written = Written {
            id,
            created: true,
            saved: Some(saved),
            ..Default::default()
        };
        if refs.is_empty() {
            written.unreferenced = shown_to(conn, by)?;
            written.unreferenced.retain(|n| *n != id);
        } else if let Some(folder) = folder {
            written.unshown = refs::unshown(conn, folder, &refs)?;
        }
        let how = match refs.is_empty() {
            true => Attempt::NoneDeclared,
            false => Attempt::Refs,
        };
        let logged = Logged {
            note_id: Some(id),
            refs: refs.len(),
            unshown: written.unshown.len(),
            unreferenced: written.unreferenced.len(),
            ..Default::default()
        };
        log_attempt(conn, by, how, logged);
        // Found from this moment on, also where the caller has a transaction open.
        crag_core::index::settle(conn)?;
        Ok(Ok(written))
    })?;
    match written {
        Err(why) => turned_down(Attempt::BadRef, why),
        Ok(w) => {
            crate::core_cmd::say_started_again(conn);
            let w = Written {
                project,
                refs,
                files,
                subject,
                ..w
            };
            Ok(answer(conn, &w))
        }
    }
}

/// A story [`crag_core::record::save`] does not take is its agent's to put
/// right; a ledger that fails is not.
fn its_own_fault(e: anyhow::Error) -> anyhow::Error {
    match e.chain().any(|c| c.is::<rusqlite::Error>()) {
        true => e,
        false => Refused(format!("{e:#}")).into(),
    }
}

/// How the note relates to others, as its agent says: in `refs`, or for a
/// caller older than the field in the story's refs line. `Err` with what is
/// wrong with that, or with the headline or the subject beside it.
fn relations(ask: &Save, story: &str) -> std::result::Result<Vec<Ref>, String> {
    if !ask.in_fields() {
        return refs::parse(story);
    }
    if refs::has_line(story) {
        return Err(
            "the story has a refs line and refs are given as the field: give relations \
             only in refs; the story is never read for them"
                .into(),
        );
    }
    if let Some(why) = subject::headline_refusal(ask.headline.as_deref()) {
        return Err(why);
    }
    // A caller whose tool list is older than the subject saves without one.
    ask.subject.as_deref().map(subject::normalise).transpose()?;
    ask.refs.as_ref().map_or(Ok(Vec::new()), refs::structured)
}

/// The files the note is about, as they are now, each the way git names it. One
/// nothing can ever be said of is refused with the reason, never kept.
fn files_of(
    ask: &Save,
    story: &str,
    by: &Caller,
    until: Deadline,
) -> Result<std::result::Result<Vec<Declared>, String>> {
    let folder = by.folder.as_deref();
    let Some(named) = &ask.files else {
        let in_story = match ask.in_fields() {
            true => Vec::new(),
            false => refs::files(story),
        };
        let as_now = in_story.iter().map(|f| files::snapshot(f, folder));
        return Ok(Ok(as_now.collect()));
    };
    let mut out: Vec<Declared> = Vec::new();
    for (i, path) in named.iter().enumerate() {
        if until.passed() {
            return refuse(format!(
                "nothing was saved: git answered about {i} of {} files in time; save it again, \
                 or name fewer files",
                named.len()
            ));
        }
        match files::declare(path, folder) {
            Ok(d) if out.iter().any(|o| o.repo == d.repo && o.rel == d.rel) => {}
            Ok(d) => out.push(d),
            Err(why) => return Ok(Err(why)),
        }
    }
    Ok(Ok(out))
}

/// Declare `refs`, a headline or a subject on note `id`: what an agent that read
/// it says of it later. Its story is never touched. Each ref is an edge dated
/// now, and one that replaces does so exactly as at a save. All of it or
/// nothing.
fn declare(conn: &Connection, install: &Install, id: i64, ask: &Save) -> Result<Value> {
    if ask.story.is_some() || ask.source_id.is_some() || ask.files.is_some() {
        return refuse(
            "note takes refs, headline, subject and ask_first only: it declares them on a note \
             that exists",
        );
    }
    let hide = |text: &str| crag_core::read::redact::hide(text).0;
    let headline = ask.headline.as_deref().map(|h| hide(h.trim()));
    let headline = headline.as_deref();
    if let Some(why) = headline.and_then(|h| subject::headline_refusal(Some(h))) {
        return refuse(why);
    }
    let subject = match ask.subject.as_deref().map(subject::normalise).transpose() {
        Ok(subject) => subject,
        Err(why) => return refuse(why),
    };
    let refs = match ask.refs.as_ref().map(refs::structured).transpose() {
        Ok(Some(r)) if r.is_empty() => {
            return refuse("refs is empty: name the notes it relates to");
        }
        Ok(refs) => refs,
        Err(why) => return refuse(why),
    };
    let named = headline.is_some() || subject.is_some();
    if refs.is_none() && !named {
        if ask.ask_first.is_some() {
            return Ok(json!({
                "ok": true, "source_id": id, "created": false, "only_ask_first": true,
            }));
        }
        return refuse(
            "note needs refs, headline, subject or ask_first: [{\"note\": N, \"rel\": \
             \"replaces|builds_on|see|unrelated\"}]",
        );
    }
    let said = record::change(conn, |conn| {
        if !source::head(conn, id)?.is_some_and(|s| s.origin == Origin::Ledger) {
            return refuse(format!("there is no note #{id}"));
        }
        if let Some(why) = record::outside(conn, id)? {
            return refuse(format!("#{id} can say nothing about other notes: {why}"));
        }
        let refs = refs.as_deref().unwrap_or_default();
        if refs.iter().any(|r| r.id == id) {
            return refuse(format!("#{id} cannot relate to itself"));
        }
        if let Some(why) = refs::refusal(conn, refs)? {
            return refuse(why);
        }
        if named {
            record::label(conn, id, headline, subject.as_deref()).map_err(its_own_fault)?;
        }
        if !refs.is_empty() {
            record::declare(conn, install, id, refs).map_err(its_own_fault)?;
        }
        // It is found by its headline and its subject from now on; the encoder
        // reads it again under them.
        crag_core::index::settle(conn)?;
        let mut said = json!({ "ok": true, "source_id": id, "created": false });
        if refs.is_empty() {
            said["headline"] = json!(headline);
            said["subject"] = json!(subject);
        } else {
            said["refs"] = json!(refs);
        }
        Ok(said)
    })?;
    crate::core_cmd::say_started_again(conn);
    Ok(said)
}

/// The notes shown to the agent saving, at most five, most recent first: where
/// it works when the call says, else to its session.
fn shown_to(conn: &Connection, by: &Caller) -> Result<Vec<i64>> {
    if let Some(folder) = by.folder.as_deref() {
        return refs::shown_in(conn, folder, 5);
    }
    let Some(session) = by.session.as_deref() else {
        return Ok(Vec::new());
    };
    let mut shown = conn.prepare_cached(
        "SELECT note_id FROM notes_shown WHERE session_id = ?1 AND note_id > 0
          ORDER BY shown_at DESC, note_id DESC LIMIT 5",
    )?;
    let ids = shown.query_map([session], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// `#1, #2`.
fn ids(ids: &[i64]) -> String {
    let named: Vec<String> = ids.iter().map(|i| format!("#{i}")).collect();
    named.join(", ")
}

/// ` This session was shown #1, #2.`, or nothing.
fn shown_sentence(shown: &[i64]) -> String {
    match shown {
        [] => String::new(),
        _ => format!(" This session was shown {}.", ids(shown)),
    }
}

/// Record one save attempt ([`refs::log_attempt`]) with where it came from. A
/// failure to log never costs the save.
fn log_attempt(conn: &Connection, by: &Caller, how: Attempt, l: Logged) {
    let l = Logged {
        folder: by.folder.as_deref(),
        harness: by.harness.as_deref(),
        ..l
    };
    if let Err(e) = refs::log_attempt(conn, how, &l) {
        eprintln!("crag: logging a save attempt failed: {e:#}");
    }
}

#[cfg(test)]
mod tests;
