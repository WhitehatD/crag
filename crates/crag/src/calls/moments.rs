//! The moments of a session: what a hook reads and records at each.

use super::asks::{self, Told};
use super::Caller;
use anyhow::Result;
use crag_core::observe::author;
use crag_core::read::tool_log::{Touch, Touched};
use crag_core::record::{self, Install, Scope};
use crag_core::store::{stamp, together, DeviceRoots};
use crag_core::Deadline;
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

/// The oldest handoff a first prompt still hands over, in days.
pub(crate) const HANDOFF_MAX_AGE_DAYS: i64 = 14;

/// How much of the last session's handoff a first prompt carries.
const HANDOFF_CHARS: usize = 600;

/// A session's first prompt: the session is recorded, with the conversation it
/// resumes when its payload says so. Writes.
pub(crate) fn begun(
    conn: &Connection,
    by: &Caller,
    first: &crate::arrival::FirstPrompt,
) -> Result<()> {
    together(conn, |conn| {
        crate::arrival::first_prompt(conn, by, first)?;
        crag_core::usage::session_started(conn)
    })
}

/// Where the last session left off: the newest session record of `projects`.
/// Reads.
pub(crate) fn handoff(
    conn: &Connection,
    projects: &[String],
) -> Result<Option<crate::say::Handoff>> {
    let last = crag_core::recall::latest_handoff(conn, projects)?;
    let now = stamp::now().as_secs() as i64;
    // One older than this is history, not where the last session left off: it is
    // found by asking, never handed over.
    let recent = last.filter(|(_, _, created, _)| {
        let at = crag_core::clock::unix_seconds(created);
        at.is_some_and(|at| now - at <= HANDOFF_MAX_AGE_DAYS * 86_400)
    });
    Ok(recent.map(|(id, _, created, content)| crate::say::Handoff {
        id,
        saved: Some(crag_core::clock::date(&created).to_string()),
        opens: crate::say::excerpt(&content, HANDOFF_CHARS).to_string(),
    }))
}

/// What one tool call left behind: the call in the session's tool log, each
/// file it touched in the working set. Writes.
pub(crate) fn touch(conn: &Connection, touch: &Touch) -> Result<()> {
    crag_core::read::tool_log::record_touch(conn, touch)
}

/// One thing seen, added to the record. Its number, or none when there was
/// nothing to keep. Writes.
pub(crate) fn observe(
    conn: &Connection,
    seen: &crag_core::observe::Observation,
) -> Result<Option<i64>> {
    crag_core::observe::record(conn, seen)
}

/// A note about a file a tool is about to act on, with a reason to say so before it does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct About {
    pub(crate) note: i64,
    /// What it says, where somebody asked to be asked first about it.
    pub(crate) headline: Option<String>,
    /// Who did ([`crag_core::text::ask_lines`]).
    pub(crate) ask_first: Value,
    /// What git did to the file since the note was saved.
    pub(crate) since: Option<String>,
}

/// The most notes one pre-tool answer names.
const BEFORE_NOTES: usize = 2;

/// The most files one call is asked about.
const BEFORE_FILES: usize = 8;

/// A tool is about to act on `paths`: each live note that declared one of those
/// files, when git says the file changed since. One that somebody asked to be asked first
/// about is said whatever git says, and before the others, unless `told` has it, which is
/// given what is said now. Matched by path, exactly; nothing is read from any note's
/// words. Reads, until `until`.
pub(crate) fn before(
    conn: &Connection,
    roots: &DeviceRoots,
    paths: &[String],
    told: &mut Vec<Told>,
    until: Deadline,
) -> Result<Vec<About>> {
    use crag_core::paths::slash;
    let (mut asked, mut out): (Vec<About>, Vec<About>) = Default::default();
    for path in paths.iter().take(BEFORE_FILES) {
        let abs = std::path::Path::new(path);
        for (note, ask_first) in asks::on_file(conn, roots, abs, told)? {
            let headline = "SELECT headline FROM insights WHERE id = ?1";
            let declared = crag_core::files::of_note(conn, note)?;
            let mut declared = declared.iter().take_while(|_| !until.passed());
            asked.push(About {
                note,
                headline: conn.query_row(headline, [note], |r| r.get(0))?,
                ask_first,
                since: declared.find_map(crag_core::files::since),
            });
        }
        // Nearly every file is one no note is about: git is not asked then.
        if !crag_core::files::may_be_declared(conn, abs)? {
            continue;
        }
        let named = crag_core::observe::anchored(&slash(abs));
        let named = slash(named.map(|a| a.path()).unwrap_or_default());
        for note in crag_core::files::notes_declaring(conn, abs, BEFORE_NOTES)? {
            if out.len() == BEFORE_NOTES || until.passed() {
                break;
            }
            let declared = crag_core::files::of_note(conn, note)?;
            let same = declared.iter().filter(|f| {
                let at = f.repo.as_ref().zip(f.rel.as_ref());
                at.is_some_and(|(repo, rel)| slash(repo.join(rel)).eq_ignore_ascii_case(&named))
            });
            let since = same.filter_map(crag_core::files::since).next();
            if since.is_some() && asked.iter().all(|a| a.note != note) {
                out.push(About {
                    note,
                    since,
                    ..Default::default()
                });
            }
        }
    }
    asked.extend(out);
    Ok(asked)
}

/// A tool call touched files: the newest note another session saved after
/// editing one of them, never shown to `session`; the newest note of its subject
/// when it has a newer one. Matched by project and path, exactly; no search. The
/// note is one hit of a recall ([`crate::say::Hit`]). Reads.
pub(crate) fn after(
    conn: &Connection,
    session: &str,
    root: Option<&Path>,
    touched: &[Touched],
) -> Result<Option<Value>> {
    let mut slots = crag_core::subject::Slots::new(conn)?;
    for t in touched {
        let Some(project) = t.project.as_deref() else {
            continue;
        };
        let Some(id) = crag_core::files::note_about(conn, project, root, &t.path, session)? else {
            continue;
        };
        let Some(id) = crag_core::subject::current(conn, id)? else {
            continue;
        };
        if let Some(hit) = whole(conn, id, &t.path, &mut slots)? {
            return Ok(Some(hit));
        }
    }
    Ok(None)
}

/// The same for a note that somebody asked to be asked first about, by the absolute
/// `paths` of the files, whoever saved it. What is told by that is added to `told`. Reads.
pub(crate) fn asked_after(
    conn: &Connection,
    roots: &DeviceRoots,
    paths: &[String],
    told: &mut Vec<Told>,
) -> Result<Option<Value>> {
    for path in paths.iter().take(BEFORE_FILES) {
        for (id, _) in asks::on_file(conn, roots, Path::new(path), told)? {
            let mut slots = crag_core::subject::Slots::new(conn)?;
            if let Some(hit) = whole(conn, id, path, &mut slots)? {
                return Ok(Some(hit));
            }
        }
    }
    Ok(None)
}

fn whole(
    conn: &Connection,
    id: i64,
    asked: &str,
    slots: &mut crag_core::subject::Slots,
) -> Result<Option<Value>> {
    let Some(h) = crag_core::recall::by_id(conn, id)? else {
        return Ok(None);
    };
    let mut hit = super::recall::hit_json(&h, conn, slots);
    let until = Deadline::within(super::recall::RECALL_WAIT);
    super::recall::detail_hit(&mut hit, conn, asked, super::recall::STORY_CHARS, until);
    asks::say_who(conn, [&mut hit]);
    Ok(Some(hit))
}

/// `session` saved `note`. That is said in what is signed, so the note is signed
/// now: the hook says which session it was, and the save, made through the
/// bridge, does not know. A note that was signed before this keeps what it says.
/// The files the session edited before are what the note is about. An ask on it is looked
/// at with the session it was made in ([`asks::settle`]). How many files.
/// Writes.
pub(crate) fn edited(
    conn: &Connection,
    install: &Install,
    session: &str,
    note: i64,
) -> Result<usize> {
    let files = record::change(conn, |conn| {
        asks::settle(conn, note, session, &[])?;
        crag_core::origin::record_session(conn, note, session)?;
        // What cannot be signed now is signed later, and is no reason to forget
        // the session or the files.
        let entered = record::attempt(conn, || record::enter(conn, install, Scope::Note(note), 1));
        let unsigned = match entered {
            Ok(entered) => entered.why,
            Err(e) => Some(format!("{e:#}")),
        };
        if let Some(why) = unsigned {
            eprintln!("crag: note {note} is not signed yet: {why}");
        }
        crag_core::files::record_edits(conn, note, session)
    })?;
    Ok(files)
}

/// What a hook put in front of a session.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Delivered {
    pub(crate) session_id: String,
    /// The notes shown.
    #[serde(default)]
    pub(crate) notes: Vec<i64>,
    /// What else it was given ([`crag_core::session::given::key`]).
    #[serde(default)]
    pub(crate) else_given: Vec<i64>,
    /// `prompt` when a prompt's block showed them: counted as a prompt that
    /// carried memory ([`crag_core::usage`]).
    #[serde(default)]
    pub(crate) moment: Option<String>,
    /// The session's first prompt, which opened with memory (a handoff, where
    /// work stopped, or notes): counted as a session with memory.
    #[serde(default)]
    pub(crate) first_with_memory: bool,
}

/// Whether a note `saver` saved, delivered to `reader`, crossed between
/// agents. MCP clients name themselves loosely (`codex-mcp-client` for
/// Codex), so names are compared by their first word.
pub(crate) fn crossed(saver: &str, reader: &str) -> bool {
    let word = |s: &str| {
        s.split(['-', '_', ' '])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    !saver.is_empty() && !reader.is_empty() && word(saver) != word(reader)
}

/// `notes` were put in front of the agent that works in `by.folder`. Writes.
pub(crate) fn shown(conn: &Connection, by: &Caller, notes: &[i64]) -> Result<()> {
    match by.folder.as_deref() {
        Some(folder) if !notes.is_empty() => crag_core::refs::mark_shown(conn, folder, notes),
        _ => Ok(()),
    }
}

/// A hook's block was put in front of a session: recorded, so that nothing is
/// shown to it twice, and counted. Writes.
pub(crate) fn delivered(conn: &Connection, by: &Caller, block: &Delivered) -> Result<()> {
    together(conn, |conn| {
        shown(conn, by, &block.notes)?;
        let now = stamp::utcnow_iso();
        for note in block.notes.iter().chain(&block.else_given) {
            conn.prepare_cached(
                "INSERT OR IGNORE INTO notes_shown (session_id, note_id, shown_at) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![block.session_id, note, now])?;
        }
        if block.moment.as_deref() == Some("prompt") && !block.notes.is_empty() {
            crag_core::usage::prompt_with_memory(conn)?;
        }
        if block.first_with_memory {
            crag_core::usage::session_with_memory(conn)?;
        }
        // Notes another agent saved, now in front of this one.
        if let Some(reader) = by.harness.as_deref() {
            let mut saver = conn.prepare_cached(
                "SELECT harness FROM save_attempts
                  WHERE note_id = ?1 AND harness IS NOT NULL ORDER BY at LIMIT 1",
            )?;
            let from_another = |note: &&i64| {
                let saver = saver.query_row([**note], |r| r.get::<_, String>(0));
                saver.is_ok_and(|s| crossed(&s, reader))
            };
            let n = block.notes.iter().filter(from_another).count();
            if n > 0 {
                crag_core::usage::notes_crossed(conn, n as i64)?;
            }
        }
        Ok(())
    })
}

/// What a turn's end asks about who wrote the session's messages.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Authors {
    pub(crate) harness: String,
    pub(crate) session_id: String,
    pub(crate) transcript_path: String,
}

impl Authors {
    /// The turns the transcript records with their authors: the slow part,
    /// which needs no ledger.
    pub(crate) fn read(&self, record: &author::Record) -> Vec<author::Turn> {
        let path = std::path::Path::new(&self.transcript_path);
        author::recent_turns(path, record, &self.session_id)
    }

    /// Give the session's messages that have no author yet the one `turns` say.
    /// Writes.
    pub(crate) fn keep(&self, conn: &Connection, turns: &[author::Turn]) -> Result<()> {
        if !turns.is_empty() {
            crag_core::observe::backfill::of_session(conn, &self.harness, &self.session_id, turns)?;
        }
        Ok(())
    }
}

/// One hook run, told when it ends.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Sighting {
    pub(crate) harness: String,
    pub(crate) event: String,
    /// `understood`, `not_understood` or `subjectless`; `None` when the
    /// payload never parsed.
    #[serde(default)]
    pub(crate) reading: Option<String>,
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    #[serde(default)]
    pub(crate) session: Option<String>,
    #[serde(default)]
    pub(crate) failed: bool,
    /// Why it failed, one of [`crag_core::usage::FAIL_REASONS`].
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) elapsed_ms: Option<i64>,
}

/// Count one hook run. Writes.
pub(crate) fn sighting(conn: &Connection, run: &Sighting) -> Result<()> {
    use crag_core::harness::{self, Reading};
    let reading = match run.reading.as_deref() {
        Some("understood") => Some(Reading::Understood),
        Some("subjectless") => Some(Reading::Subjectless),
        Some("not_understood") => Some(Reading::NotUnderstood),
        _ => None,
    };
    let now = stamp::utcnow_iso();
    let (h, event) = (run.harness.as_str(), run.event.as_str());
    together(conn, |conn| {
        if let Some(r) = reading {
            let (cwd, session) = (run.cwd.as_deref(), run.session.as_deref());
            harness::record(conn, h, event, r, cwd, session, &now)?;
        }
        if run.failed {
            harness::record_error(conn, h, event, reading.is_none(), &now)?;
        }
        if let Some(ms) = run.elapsed_ms {
            harness::record_elapsed(conn, h, event, ms)?;
        }
        let why = run.reason.as_deref().unwrap_or("other");
        crag_core::usage::hook_run(conn, h, event, run.failed.then_some(why), run.elapsed_ms)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests;
