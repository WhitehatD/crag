//! The observation stream: everything a session saw, appended the moment it
//! happens and never edited.
//!
//! An observation is the operator's prompt or a tool's result, kept as it
//! was seen, in the folder it was seen from. It is not a memory an agent
//! chose to keep: it is the record memories are made from and checked
//! against, so a session that is closed mid-task, crashes or is compacted
//! loses nothing it saw up to its last tool call.
//!
//! The folder is the key. A project is only a label on it, so a folder no
//! project claims is still recorded. A session id is a label too, never a
//! boundary: nothing here waits for a session to end, because sessions are
//! closed, not ended.
//!
//! Unlike the tool log, nothing here is ever pruned. A row is written to
//! `observations`; once there are many it is packed, and then read and searched
//! where it is ([`crate::index::seen`]).

pub mod author;
pub mod backfill;
pub mod call;
mod left;
pub mod records;
pub mod rows;

pub use left::{left_off, session, sessions_beginning, Depth, LeftOff, Open, Place};

use crate::index::seen::{self, newest, Row, Which};
use crate::keep::{self, Moment, Said, Why};
use crate::read::redact::black_out;
use crate::store::stamp::utcnow_iso;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The most characters of one observation's text that are kept. A tool
/// result past it, a whole file read or a long build log, keeps its head and
/// says how much was cut.
pub const TEXT_CAP: usize = 12_000;

/// The most characters [`scrub_lines`] adds to a text it cut.
const CUT_MARK: usize = 40;

/// The most characters of an observation's subject that are kept.
pub const SUBJECT_CAP: usize = 600;

/// Where an observation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Seen {
    /// The operator said it: a prompt.
    Message,
    /// A tool returned it.
    Tool,
    /// The agent answered it, at the end of its turn.
    Reply,
}

impl Seen {
    pub fn as_str(self) -> &'static str {
        match self {
            Seen::Message => "message",
            Seen::Tool => "tool",
            Seen::Reply => "reply",
        }
    }
}

/// One observation as a hook hands it over. The time is the writer's, set
/// when it is recorded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Observation {
    /// The folder it was seen from, forward-slash.
    pub folder: String,
    /// The project that folder belongs to, when one does.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub seen: Seen,
    /// The tool, for a tool result.
    #[serde(default)]
    pub tool: Option<String>,
    /// What the call was about: its command, its file, or its arguments.
    #[serde(default)]
    pub subject: Option<String>,
    /// What was seen, unscrubbed: [`record`] scrubs and caps it.
    #[serde(default)]
    pub text: String,
    /// Who said a message, as the harness's own record of the turn says:
    /// [`OPERATOR`] for what a person typed, else the harness's name for its
    /// own turn (`task-notification`, `peer`, `compact-summary`). `None`
    /// where the harness records no author: crag never works one out from
    /// the text.
    #[serde(default)]
    pub said_by: Option<String>,
}

/// [`Observation::said_by`] for a message a person typed.
pub const OPERATOR: &str = "operator";

/// Words in a message, by where they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub message: i64,
    /// In bytes of its text.
    pub at: std::ops::Range<usize>,
}

/// What is asked of the messages of a person: whether they want to be asked first about
/// note `note`, or no longer.
#[derive(Debug, Clone, Copy)]
pub struct Asking<'a> {
    pub note: i64,
    pub first: bool,
    /// The sentence an agent took for that, in whatever words the person has. Without one
    /// it takes the words of [`crate::words::ask_words`].
    pub quote: Option<&'a str>,
}

/// Whether the person wrote that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskedMeFirst {
    /// With these words.
    Yes(Words),
    /// Somebody did, and the harness has not said yet who.
    Unclear(Words),
    /// They wrote it, and it was for this other note.
    Used(i64),
    No,
    /// crag was given no message of theirs at all, so nobody knows.
    Unseen,
}

/// How many of the last messages of a person are looked at.
const LAST_TYPED: usize = 2;

/// How many are looked at for a sentence the agent gives. It says which one it means, and
/// agents save what was decided when the work is done.
const LAST_QUOTED: usize = 20;

/// How many messages from before the last day are read before it is taken that no more of
/// that day follow.
const OLDER: usize = 100;

/// Looks for it in the last messages a person typed: in `session` of `harness`, or in any
/// of its sessions of the last day. A harness that `says_who` wrote a message is taken at
/// its word, and only what a person typed counts: a notice and a message from another
/// agent can hold the words as well. In one that does not, what it gives to its prompt
/// hook is what the person sent. What a file or a tool says is never a message.
///
/// A sentence the agent gives is for the notes it says: "you don't have to ask me about any
/// of these" is about several, and it is the agent that knows which. Without one, words are
/// good for the notes their sentence names, or for one when it names none. What they said
/// last about note `note` is what counts for it.
pub fn asked_me_first(
    conn: &Connection,
    harness: &str,
    session: Option<&str>,
    says_who: bool,
    asking: &Asking,
) -> Result<AskedMeFirst> {
    let Asking { note, first, .. } = *asking;
    // As a message is kept.
    let quote = asking.quote.map(|quote| scrub_lines(quote, TEXT_CAP));
    // What ends it was said just now. Nobody goes back for that.
    let is_far = first && quote.is_some();
    let last = if is_far { LAST_QUOTED } else { LAST_TYPED };
    let since = crate::store::stamp::utc_iso_days_ago(1);
    let which = seen::Which {
        session,
        harness: Some(harness),
        seen: Some(Seen::Message),
        imported: Some(false),
        ..Default::default()
    };
    let mut typed: std::collections::HashMap<String, usize> = Default::default();
    let mut found = AskedMeFirst::Unseen;
    let mut older = 0;
    seen::newest(conn, &which, |row| {
        let Some(id) = row.session_id else {
            return Ok(true);
        };
        if session.is_none() && row.seen_at < since {
            // They come newest first, but for a clock that was set back.
            older += 1;
            return Ok(older < OLDER);
        }
        if found == AskedMeFirst::Unseen {
            found = AskedMeFirst::No;
        }
        if row.said_by.as_deref().is_some_and(|by| by != OPERATOR) {
            return Ok(true);
        }
        let count = typed.entry(id).or_default();
        if *count == last {
            return Ok(session.is_none());
        }
        let is_recent = *count < LAST_TYPED;
        let is_typed = row.said_by.is_some() || !says_who;
        *count += usize::from(is_typed);
        let quoted = quote.as_deref();
        let quoted = quoted.and_then(|quote| crate::words::quoted_in(&row.text, quote, first));
        let known = crate::words::asks_in(&row.text);
        if quoted.is_none() && known.is_empty() {
            return Ok(true);
        }
        let served = served_by(conn, row.id)?;
        let is_over = |said: &crate::words::AskWords| {
            said.first != first && (said.about.is_empty() || said.about.contains(&note))
        };
        if served.iter().any(|s| s.note == note && s.first != first)
            || !is_recent && known.iter().any(is_over)
        {
            // What was said before that about this note is over.
            return Ok(false);
        }
        let is_meant = quoted.is_some() || quote.is_none();
        // What the agent points at comes first: the other words are left for another note.
        let known = known.into_iter();
        let known = known.filter(|said| said.first == first && is_recent);
        let said: Vec<_> = quoted.clone().into_iter().chain(known).collect();
        let is_named = |note: &i64| said.iter().any(|said| said.about.contains(note));
        let taken_by = |said: &crate::words::AskWords| {
            let others = served.iter().filter(|s| s.first == first && s.note != note);
            let mut others = others.filter(|s| !is_named(&s.note));
            others.find(|s| s.has(&said.at)).map(|s| s.note)
        };
        let points_at = quoted.as_ref().map(|said| said.at.clone());
        let is_free = |said: &&crate::words::AskWords| {
            said.about.contains(&note)
                || said.about.is_empty()
                    && (points_at.as_ref() == Some(&said.at) || taken_by(said).is_none())
        };
        if let Some(said) = said.iter().find(is_free) {
            let words = Words {
                message: row.id,
                at: said.at.clone(),
            };
            if is_typed {
                found = AskedMeFirst::Yes(words);
                return Ok(false);
            }
            found = AskedMeFirst::Unclear(words);
        } else if found == AskedMeFirst::No && is_meant {
            let named = || said.iter().find_map(|said| said.about.first().copied());
            let other = said.iter().find_map(taken_by).or_else(named);
            found = other.map_or(AskedMeFirst::No, AskedMeFirst::Used);
        }
        Ok(true)
    })?;
    Ok(found)
}

/// Words that were taken to be about a note, and whether they set the mark.
struct Served {
    note: i64,
    first: bool,
    /// Where they are in the message. A program from before that was kept took the whole
    /// message.
    at: Option<std::ops::Range<usize>>,
}

impl Served {
    fn has(&self, at: &std::ops::Range<usize>) -> bool {
        self.at
            .as_ref()
            .is_none_or(|own| crate::words::overlap(own, at))
    }
}

fn served_by(conn: &Connection, message: i64) -> Result<Vec<Served>> {
    let mut stmt = conn
        .prepare_cached("SELECT note_id, first, starts, ends FROM asks_said WHERE message = ?1")?;
    let served = stmt.query_map([message], |row| {
        let (starts, ends): (Option<usize>, Option<usize>) = (row.get(2)?, row.get(3)?);
        Ok(Served {
            note: row.get(0)?,
            first: row.get(1)?,
            at: starts.zip(ends).map(|(starts, ends)| starts..ends),
        })
    })?;
    Ok(served.collect::<rusqlite::Result<_>>()?)
}

/// The words at that place, while the message is there.
pub fn words_at(conn: &Connection, words: &Words) -> Result<Option<String>> {
    let row = seen::by_id(conn, words.message)?;
    Ok(row.and_then(|row| row.text.get(words.at.clone()).map(str::to_string)))
}

impl Observation {
    /// Whether there is nothing to keep: no text and no subject.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.subject.as_deref().is_none_or(|s| s.trim().is_empty())
    }
}

/// How many characters after what is kept of a text are looked at for a secret.
const BEHIND: usize = 4_000;

/// `text` with every secret in it blacked out ([`black_out`]), then cut to `cap`
/// characters.
///
/// Only the secret goes: a file read with one key in it is still a record of
/// everything else the agent saw in that file, the line it stood on among it.
pub fn scrub_lines(text: &str, cap: usize) -> String {
    let text = text.trim();
    // Of a long one only what can stay is looked at, and as much after it as a secret
    // that begins in it can have.
    let end = text.char_indices().nth(cap.saturating_add(BEHIND));
    let (kept, rest) = text.split_at(end.map_or(text.len(), |(at, _)| at));
    let scrubbed = black_out(kept).replace("\r\n", "\n");
    let count = scrubbed.chars().count();
    let more = count.saturating_sub(cap) + rest.chars().count();
    if more > 0 {
        let head: String = scrubbed.chars().take(cap).collect();
        format!("{head}… (+{more} chars)")
    } else {
        scrubbed
    }
}

/// Append one observation, in one transaction; from then on it is found.
/// Returns its id, or `None` for an observation with nothing to keep.
pub fn record(conn: &Connection, o: &Observation) -> Result<Option<i64>> {
    record_at(conn, o, &utcnow_iso())
}

/// [`record`], stamped `seen_at` instead of now: how a transcript written
/// before crag was attached is brought into the stream at the time it was
/// seen.
pub fn record_at(conn: &Connection, o: &Observation, seen_at: &str) -> Result<Option<i64>> {
    crate::store::together(conn, |conn| insert(conn, o, seen_at, None))
}

/// [`record`] where a hook hands something over: only if crag may keep it
/// ([`crate::keep::writing`]). That is asked about the words as they are stored, and
/// once nobody else can write. `parent` is the session this one works for, and
/// `seen_at` when it was handed over, which can be a while ago.
pub fn record_seen(
    conn: &Connection,
    crag_home: &Path,
    o: &Observation,
    parent: Option<&str>,
    seen_at: &str,
) -> Result<std::result::Result<Option<i64>, Why>> {
    let places = [PathBuf::from(&o.folder)];
    let family: Vec<String> = parent.map(String::from).into_iter().collect();
    let subject = o.subject.as_deref().unwrap_or_default();
    let values = crate::forget::arguments(subject);
    let text = scrub_lines(&o.text, TEXT_CAP);
    let said = Said {
        command: if values.is_some() { "" } else { subject },
        values: values.as_deref().unwrap_or_default(),
        text: &text,
    };
    let tool = o.tool.as_deref().unwrap_or_default();
    let is_notice = o.seen == Seen::Message && keep::is_notice(&o.text);
    let m = Moment {
        agent: o.harness.as_deref(),
        session: o.session_id.as_deref(),
        family: &family,
        places: &places,
        relayed: is_notice || keep::is_fetched(tool, &said),
        said,
        ..Moment::default()
    };
    keep::writing(conn, crag_home, &m, |conn| {
        if let (Some(session), Some(parent)) = (&o.session_id, parent) {
            crate::forget::record_parent(conn, session, parent)?;
        }
        insert(conn, o, seen_at, None)
    })
}

/// One observation, inside the caller's transaction, brought in by `import` when
/// it is history ([`crate::import::ledger`]).
pub(crate) fn insert(
    conn: &Connection,
    o: &Observation,
    seen_at: &str,
    import: Option<i64>,
) -> Result<Option<i64>> {
    if o.is_empty() || o.folder.trim().is_empty() {
        return Ok(None);
    }
    // What the reading of the first notes shows and hands back is old sessions
    // again: recorded here it would outlive them.
    if crate::first::reads::is_part_of_one(conn, o, seen_at)? {
        return Ok(None);
    }
    // An imported text was cut to the cap where it was read
    // ([`crate::import::Entry::trimmed`]) and says how much is missing: it is
    // scrubbed again here, and cut only when it was not cut there.
    let cap = match import {
        Some(_) if o.text.chars().count() <= TEXT_CAP + CUT_MARK => usize::MAX,
        _ => TEXT_CAP,
    };
    let text = scrub_lines(&o.text, cap);
    let subject = o
        .subject
        .as_deref()
        .map(|s| scrub_lines(s, SUBJECT_CAP))
        .filter(|s| !s.is_empty());
    conn.prepare_cached(
        "INSERT INTO observations
             (seen_at, folder, project, harness, session_id, seen, tool, subject, text, said_by)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?
    .execute(params![
        seen_at,
        folder_key(&o.folder),
        o.project,
        o.harness,
        o.session_id,
        o.seen.as_str(),
        o.tool,
        subject,
        text,
        o.said_by,
    ])?;
    let id = conn.last_insert_rowid();
    if let Some(import) = import {
        seen::came_with(conn, import, id)?;
    }
    if o.seen != Seen::Tool {
        seen::heard(conn, import.is_none())?;
    }
    Ok(Some(id))
}

/// The newest `limit` rows that are wanted, newest first.
///
/// What crag records live is recorded as it is seen, so the last ones recorded are
/// the last ones seen. What an import brought in has high numbers and happened
/// before: it is asked for by itself, and put where it belongs by its time.
fn some(conn: &Connection, which: &Which, limit: usize) -> Result<Vec<Row>> {
    let read = |which: &Which| -> Result<Vec<Row>> {
        let mut out = Vec::new();
        if limit > 0 {
            newest(conn, which, |r| {
                out.push(r);
                Ok(out.len() < limit)
            })?;
        }
        Ok(out)
    };
    if !seen::has_imported(conn)? {
        return read(which);
    }
    let of = |imported| Which {
        imported: Some(imported),
        ..*which
    };
    let mut out = read(&of(false))?;
    out.extend(read(&of(true))?);
    out.sort_by(|a, b| (&b.seen_at, b.id).cmp(&(&a.seen_at, a.id)));
    out.truncate(limit);
    Ok(out)
}

/// The newest `limit` observations seen from `folder` or below it, newest
/// first: where work in that folder stands, whichever session or harness
/// saw it.
pub fn recent(conn: &Connection, folder: &str, limit: usize) -> Result<Vec<Row>> {
    let folder = folder_key(folder);
    let which = Which {
        under: Some(&folder),
        ..Default::default()
    };
    some(conn, &which, limit)
}

/// The last thing of its kind that was seen in `session`.
fn last(conn: &Connection, session: &str, seen: Seen) -> Result<Option<Row>> {
    let which = Which {
        session: Some(session),
        seen: Some(seen),
        ..Default::default()
    };
    Ok(some(conn, &which, 1)?.pop())
}

/// What the agent of `session` last replied, when it has.
pub fn last_reply(conn: &Connection, session: &str) -> Result<Option<String>> {
    Ok(last(conn, session, Seen::Reply)?.map(|r| r.text))
}

/// When `session` was last given a prompt, when it has been.
pub fn last_prompt_at(conn: &Connection, session: &str) -> Result<Option<String>> {
    Ok(last(conn, session, Seen::Message)?.map(|r| r.seen_at))
}

/// The folders `harness` was seen in since `since`, the last first, at most
/// `most`.
pub fn folders_of(
    conn: &Connection,
    harness: &str,
    since: &str,
    most: usize,
) -> Result<Vec<String>> {
    let seconds = |at: &str| crate::clock::unix_seconds(at).unwrap_or(0);
    let from = u32::try_from(seconds(since)).unwrap_or(0);
    let mut last: HashMap<String, i64> = seen::last_in_folders(conn, harness, from)?
        .into_iter()
        .map(|(folder, at)| (folder, i64::from(at)))
        .collect();
    let mut stmt = conn.prepare_cached(
        "SELECT folder, MAX(seen_at) FROM observations
          WHERE harness = ?1 AND seen_at > ?2 GROUP BY folder",
    )?;
    let mut waiting = stmt.query([harness, since])?;
    while let Some(r) = waiting.next()? {
        let at = seconds(&r.get::<_, String>(1)?);
        let known = last.entry(r.get(0)?).or_insert(at);
        *known = at.max(*known);
    }
    let mut out: Vec<(String, i64)> = last.into_iter().collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out.truncate(most);
    Ok(out.into_iter().map(|f| f.0).collect())
}

/// `text` on one line, cut to `max` characters.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        let head: String = flat.chars().take(max).collect();
        format!("{head}…")
    } else {
        flat
    }
}

/// The one spelling of a folder: forward slashes, no trailing slash. A hook
/// sends `D:/w/crag`, the MCP bridge `D:\w\crag`; both are the same folder.
pub fn folder_key(folder: &str) -> String {
    folder.replace('\\', "/").trim_end_matches('/').to_string()
}

/// Whether a file is one meant to last. A scratch file, a
/// temporary directory, a worktree, a harness's own transcripts and caches
/// are gone in days by design, and a note resting on one would read as
/// changed for no reason but cleanup.
pub fn durable(path: &str) -> bool {
    const PASSING: [&str; 11] = [
        "/temp/",
        "/tmp/",
        "/scratchpad/",
        "/appdata/local/temp/",
        "/.claude/projects/",
        "/.claude/worktrees/",
        "/worktrees/",
        "/node_modules/",
        "/target/",
        "/.git/",
        "/__pycache__/",
    ];
    let p = format!("/{}", folder_key(path).to_lowercase());
    if PASSING.iter().any(|s| p.contains(s)) {
        return false;
    }
    // Wherever this system keeps temporary files (macOS: /var/folders/../T).
    let temp = format!(
        "/{}/",
        folder_key(&std::env::temp_dir().to_string_lossy()).to_lowercase()
    );
    !p.starts_with(&temp) && !p.starts_with(&format!("/private{temp}"))
}

/// Where a file read through any checkout of a repository lasts: the
/// repository's main checkout and the path inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchored {
    /// The main checkout, also when the file was read in a worktree, so
    /// deleting a worktree after its branch is merged moves nothing.
    pub root: std::path::PathBuf,
    /// Repository-relative, forward slashes.
    pub rel: String,
}

impl Anchored {
    pub fn path(&self) -> std::path::PathBuf {
        self.root.join(&self.rel)
    }
}

/// The lasting identity of `path`, or `None` when it has none: not inside a
/// git repository, or a file the repository never committed and ignores
/// (scratch output, build artefacts). A note resting on such a file would
/// read as changed for no reason but cleanup, so it is given no check.
pub fn anchored(path: &str) -> Option<Anchored> {
    use crate::read::git::stdout;
    let file = std::path::Path::new(path);
    let dir = file.parent().filter(|d| d.is_dir())?;
    // git is not asked in the file's own folder: that can be made to look like another
    // repository, which then says what git does ([`crate::read::git::bare_above`]).
    let top = crate::identity::git_toplevel(dir)?;
    let rel = crate::identity::relative_in_repo(file, Some(&top))?;
    let committed = stdout(&["log", "-1", "--format=%H", "--", &rel], &top)
        .is_some_and(|h| !h.trim().is_empty());
    let ignored = stdout(&["check-ignore", "-q", "--", &rel], &top).is_some();
    if !committed && (ignored || !file.is_file()) {
        return None;
    }
    let root = crate::identity::main_worktree(&top).unwrap_or(top);
    Some(Anchored { root, rel })
}

#[cfg(test)]
mod tests {
    use super::left::action;
    use super::*;

    /// Only what a person typed, only lately, and only where they are asked about.
    #[test]
    fn ask_me_first_counts_in_the_last_two_messages_a_person_typed() {
        use AskedMeFirst::*;
        const ASK: &str = "Prices include tax. Ask me first before anyone changes this.";
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let says = |session: &str, text: &str, by: Option<&str>| {
            let said = Observation {
                folder: "D:/w".into(),
                project: None,
                harness: Some("codex".into()),
                session_id: Some(session.into()),
                seen: Seen::Message,
                tool: None,
                subject: None,
                text: text.into(),
                said_by: by.map(str::to_string),
            };
            record(&conn, &said).unwrap();
        };
        const ASKING: &Asking = &Asking {
            note: 1,
            first: true,
            quote: None,
        };
        let found = |session| asked_me_first(&conn, "codex", session, true, ASKING).unwrap();
        let is_yes = |session| matches!(found(session), Yes(_));
        let is_unclear = |session| matches!(found(session), Unclear(_));
        assert_eq!(found(None), Unseen);
        // A notice, a file, and another agent can all hold the words.
        says("s1", ASK, Some("task-notification"));
        says("s1", ASK, Some("peer"));
        assert_eq!((found(None), found(Some("s1"))), (No, No));
        says("s2", ASK, None);
        assert!(is_unclear(None));
        says("s1", ASK, Some(OPERATOR));
        assert!(is_yes(None) && is_yes(Some("s1")));
        assert!(is_unclear(Some("s2")));
        assert_eq!(found(Some("s3")), Unseen);
        let elsewhere = asked_me_first(&conn, "claude-code", None, true, ASKING).unwrap();
        assert_eq!(elsewhere, Unseen);
        // Where a tool never says who wrote a message, the person did.
        let never = asked_me_first(&conn, "codex", Some("s2"), false, ASKING).unwrap();
        assert!(matches!(never, Yes(_)));
        // One more message of theirs does not take it away, and two do.
        says("s1", "and use whole cents", Some(OPERATOR));
        says("s1", ASK, Some("task-notification"));
        assert!(is_yes(Some("s1")));
        says("s1", "thanks", Some(OPERATOR));
        assert_eq!(found(Some("s1")), No);
        // Somewhere it was said more than a day ago.
        says("s4", ASK, Some(OPERATOR));
        let old = "UPDATE observations SET seen_at = '2026-01-01T00:00:00.000000+00:00'
                    WHERE session_id = 's4'";
        conn.execute(old, []).unwrap();
        assert!(is_unclear(None) && is_yes(Some("s4")));
    }

    /// One session of one person, and an agent that says which note a sentence is for.
    struct Talk(Connection);

    impl Talk {
        fn new() -> Talk {
            let conn = Connection::open_in_memory().unwrap();
            crate::store::schema::ensure(&conn).unwrap();
            Talk(conn)
        }

        fn says(&self, text: &str) {
            self.hears(text, OPERATOR);
        }

        fn hears(&self, text: &str, by: &str) {
            let said = Observation {
                folder: "D:/w".into(),
                project: None,
                harness: Some("codex".into()),
                session_id: Some("s1".into()),
                seen: Seen::Message,
                tool: None,
                subject: None,
                text: text.into(),
                said_by: Some(by.into()),
            };
            record(&self.0, &said).unwrap();
        }

        fn found(&self, note: i64, first: bool, quote: Option<&str>) -> AskedMeFirst {
            let asking = Asking { note, first, quote };
            asked_me_first(&self.0, "codex", Some("s1"), true, &asking).unwrap()
        }

        /// What a save does once it takes a sentence for a note.
        fn takes(&self, note: i64, first: bool, quote: Option<&str>) -> bool {
            let AskedMeFirst::Yes(words) = self.found(note, first, quote) else {
                return false;
            };
            let (from, to) = (words.at.start, words.at.end);
            self.0
                .execute(
                    "INSERT OR REPLACE INTO asks_said (message, note_id, first, starts, ends)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![words.message, note, first, from, to],
                )
                .unwrap();
            true
        }
    }

    /// In whatever words, in whatever language: the agent understands them, and the person
    /// wrote them.
    #[test]
    fn the_sentence_an_agent_gives_counts_when_the_person_wrote_it() {
        use AskedMeFirst::*;
        let talk = Talk::new();
        let ask = "Intreaba-ma inainte sa schimbi asta";
        let quote = Some("Întreabă-mă înainte să schimbi asta.");
        talk.says(&format!("Testele nu ruleaza pe baza live. {ask}!"));
        assert_eq!(
            talk.found(1, true, None),
            No,
            "crag does not know the words"
        );
        let Yes(words) = talk.found(1, true, quote) else {
            panic!("they wrote it");
        };
        assert_eq!(words_at(&talk.0, &words).unwrap().as_deref(), Some(ask));
        assert_eq!(
            talk.found(1, true, Some("Ask me first")),
            No,
            "nobody wrote that"
        );
        // The agent knows which notes it is about.
        assert!(talk.takes(1, true, quote) && talk.takes(2, true, quote));
        assert_eq!(
            talk.found(1, false, quote),
            No,
            "what set it does not end it"
        );
        talk.says("Never change the prices without my OK. Same for the texts, run them by me.");
        assert!(talk.takes(2, true, Some("Never change the prices without my OK")));
        assert!(talk.takes(3, true, Some("same for the texts, run them by me")));
        // One that names a note is about no other.
        talk.says("Run #8 by me before you change it.");
        let names = Some("run #8 by me before you change it");
        assert_eq!(talk.found(4, true, names), Used(8));
        assert!(talk.takes(8, true, names));
        // The words crag knows are left for what the agent did not point at.
        talk.says("Run the logo by me. And ask me first about the colors.");
        assert!(talk.takes(5, true, Some("Run the logo by me")) && talk.takes(6, true, None));
        // A notice can hold the sentence as well, and the person did not write it.
        talk.hears("The report says: run the fonts by me", "task-notification");
        assert_eq!(talk.found(7, true, Some("run the fonts by me")), No);
    }

    /// It ends in any words too, and only with one that was typed just now.
    #[test]
    fn the_sentence_that_ends_it_was_typed_just_now() {
        use AskedMeFirst::*;
        let talk = Talk::new();
        talk.says("Ask me first about the tax.");
        assert!(talk.takes(1, true, None));
        let quote = Some("nu mai trebuie să mă întrebi de taxe");
        assert_eq!(talk.found(1, false, quote), No);
        talk.says("Nu mai trebuie sa ma intrebi de taxe, e ok.");
        assert_eq!(
            talk.found(1, false, None),
            No,
            "crag does not know the words"
        );
        talk.says("go on");
        assert!(matches!(talk.found(1, false, quote), Yes(_)));
        talk.says("and on");
        assert_eq!(talk.found(1, false, quote), No);
        talk.hears("nu mai trebuie sa ma intrebi de taxe", "task-notification");
        assert_eq!(talk.found(1, false, quote), No);
    }

    /// An agent saves when the work is done, some messages later. Whoever took it back in
    /// the meantime is not asked for it again.
    #[test]
    fn a_sentence_is_found_some_messages_later_unless_it_was_taken_back() {
        use AskedMeFirst::*;
        let talk = Talk::new();
        let quote = Some("run it by me before you change the refunds");
        talk.says("Run it by me before you change the refunds.");
        for _ in 1..LAST_QUOTED {
            talk.says("go on");
        }
        assert!(matches!(talk.found(1, true, quote), Yes(_)));
        talk.says("and on");
        assert_eq!(talk.found(1, true, quote), No);

        talk.says("Run it by me before you change the refunds.");
        talk.says("Oh, you don't have to ask me about that.");
        for text in ["go on", "and on"] {
            talk.says(text);
        }
        assert_eq!(talk.found(1, true, quote), No);
    }

    /// An agent says which note a sentence was for. So it is good for one, or for those it
    /// names, and what was said last about a note is what counts for it.
    #[test]
    fn a_sentence_is_good_for_one_note_and_for_what_it_says() {
        use AskedMeFirst::*;
        let talk = Talk::new();
        let says = |text: &str| talk.says(text);
        let found = |note, first| talk.found(note, first, None);
        let takes = |note, first| talk.takes(note, first, None);
        says("Prices include tax. Ask me first before anyone changes this.");
        assert_eq!(found(1, false), No, "it ends nothing");
        assert!(takes(1, true) && takes(1, true), "one note, however often");
        assert_eq!(found(2, true), Used(1));
        // Another sentence is another note, and one that names some is good for those.
        says("Ask me first about #2 and #3. Also ask me first about the cart.");
        assert!(takes(2, true) && takes(3, true) && takes(4, true));
        assert_eq!(found(5, true), Used(4));
        // She takes one back. The sentence from before does not set it again.
        says("OK, stop asking me first about #2");
        assert!(takes(2, false));
        assert_eq!((found(2, true), found(3, false)), (No, Used(2)));
        says("No, do ask me first about #2");
        assert!(takes(2, true));
        assert_eq!(found(2, false), No);
    }

    #[test]
    fn a_file_read_through_a_worktree_lasts_in_the_main_checkout() {
        let git = |args: &[&str], dir: &std::path::Path| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success(),
                "{args:?}"
            );
        };
        let base = std::env::temp_dir().join(format!("crag-anchor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let main = base.join("main");
        std::fs::create_dir_all(main.join("src")).unwrap();
        git(&["init", "-q"], &main);
        git(&["config", "user.email", "t@t"], &main);
        git(&["config", "user.name", "t"], &main);
        std::fs::write(main.join("src/a.rs"), "PORT = 8786").unwrap();
        std::fs::write(
            main.join(".gitignore"),
            "scratch/
",
        )
        .unwrap();
        git(&["add", "."], &main);
        git(&["commit", "-qm", "a"], &main);
        let wt = base.join("wt");
        git(&["worktree", "add", "-q", wt.to_str().unwrap()], &main);
        let got = anchored(wt.join("src/a.rs").to_str().unwrap()).unwrap();
        assert_eq!(got.rel, "src/a.rs");
        assert!(crate::paths::slash(&got.root).ends_with("/main"), "{got:?}");
        // An ignored scratch file has no lasting home.
        std::fs::create_dir_all(main.join("scratch")).unwrap();
        std::fs::write(main.join("scratch/x.py"), "PORT = 8786").unwrap();
        assert!(anchored(main.join("scratch/x.py").to_str().unwrap()).is_none());
        // Nor does a file outside any repository.
        std::fs::write(base.join("loose.txt"), "x").unwrap();
        assert!(anchored(base.join("loose.txt").to_str().unwrap()).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    use crate::store::schema;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        schema::ensure(&conn).unwrap();
        conn
    }

    fn tool(folder: &str, text: &str) -> Observation {
        Observation {
            folder: folder.into(),
            project: Some("crag".into()),
            harness: Some("claude-code".into()),
            session_id: Some("s1".into()),
            seen: Seen::Tool,
            tool: Some("Read".into()),
            subject: Some("src/a.rs".into()),
            text: text.into(),
            said_by: None,
        }
    }

    #[test]
    fn an_observation_is_kept_as_it_was_seen() {
        let conn = ledger();
        let id = record(&conn, &tool("D:/w/crag", "the deadline is 7 Dec"))
            .unwrap()
            .unwrap();
        let got = recent(&conn, "D:/w/crag", 10).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, id);
        assert_eq!(got[0].text, "the deadline is 7 Dec");
        assert_eq!(got[0].seen, "tool");
    }

    #[test]
    fn a_line_with_a_credential_is_cut_and_the_rest_kept() {
        let conn = ledger();
        record(
            &conn,
            &tool("D:/w/crag", "host=db\nAKIAIOSFODNN7EXAMPLE\nport=5432"),
        )
        .unwrap();
        let text = &recent(&conn, "D:/w/crag", 1).unwrap()[0].text;
        assert!(
            text.contains("host=db") && text.contains("port=5432"),
            "{text}"
        );
        assert!(!text.contains("AKIA"), "{text}");
        assert!(text.contains("[redacted:"), "{text}");
    }

    #[test]
    fn a_long_result_keeps_its_head_and_says_how_much_was_cut() {
        let long = "x".repeat(TEXT_CAP + 50);
        let out = scrub_lines(&long, TEXT_CAP);
        assert!(out.ends_with("(+50 chars)"), "{}", &out[out.len() - 20..]);
    }

    #[test]
    fn nothing_to_keep_is_not_recorded() {
        let conn = ledger();
        let mut o = tool("D:/w/crag", "  ");
        o.subject = None;
        assert_eq!(record(&conn, &o).unwrap(), None);
        assert!(recent(&conn, "D:/w/crag", 10).unwrap().is_empty());
    }

    #[test]
    fn the_stream_of_a_folder_includes_what_was_seen_below_it_and_nothing_beside_it() {
        let conn = ledger();
        record(&conn, &tool("D:/w/crag", "top")).unwrap();
        record(&conn, &tool("D:/w/crag/crates/core", "below")).unwrap();
        record(&conn, &tool("D:/w/crag-ops", "beside")).unwrap();
        let got: Vec<String> = recent(&conn, "D:/w/crag/", 10)
            .unwrap()
            .into_iter()
            .map(|r| r.text)
            .collect();
        assert_eq!(got, vec!["below".to_string(), "top".to_string()]);
    }

    fn said(folder: &str, session: &str, text: &str) -> Observation {
        Observation {
            folder: folder.into(),
            project: None,
            harness: Some("claude-code".into()),
            session_id: Some(session.into()),
            seen: Seen::Message,
            tool: None,
            subject: None,
            text: text.into(),
            said_by: Some(OPERATOR.into()),
        }
    }

    /// A message its harness recorded as written by `by`, or by no one.
    fn written(folder: &str, session: &str, text: &str, by: Option<&str>) -> Observation {
        Observation {
            said_by: by.map(str::to_string),
            ..said(folder, session, text)
        }
    }

    #[test]
    fn only_what_the_harness_recorded_as_typed_is_the_operators_words() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "old", "fix the recap")).unwrap();
        record(
            &conn,
            &written(
                "D:/w/crag",
                "old",
                "<agent-message>done</agent-message>",
                Some("task-notification"),
            ),
        )
        .unwrap();
        record(
            &conn,
            &written(
                "D:/w/crag",
                "old",
                "This session is being continued",
                Some("compact-summary"),
            ),
        )
        .unwrap();
        record(
            &conn,
            &written(
                "D:/w/crag",
                "old",
                "from an agent that records no author",
                None,
            ),
        )
        .unwrap();
        record(&conn, &said("D:/w/crag", "new", "hi")).unwrap();
        let got = left_off(&conn, "D:/w/crag", Some("new")).unwrap().unwrap();
        assert_eq!(got.said, vec!["fix the recap"]);
        assert_eq!(
            got.unattributed,
            vec!["from an agent that records no author"]
        );
    }

    #[test]
    fn a_sessions_record_is_opened_whole_by_its_id_wherever_it_worked() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "s", "add observations")).unwrap();
        record(&conn, &did("D:/w/crag/crates", "s", "Bash", "cargo test")).unwrap();
        record(&conn, &said("D:/w/harbor", "s", "and the brief")).unwrap();
        let got = session(&conn, "s", None, Depth::WHOLE).unwrap().unwrap();
        assert_eq!(got.said, vec!["add observations", "and the brief"]);
        assert_eq!(got.did, vec!["ran cargo test"]);
        assert_eq!(got.harness.as_deref(), Some("claude-code"));
        assert_eq!(session(&conn, "nobody", None, Depth::WHOLE).unwrap(), None);
    }

    fn did(folder: &str, session: &str, tool_: &str, subject: &str) -> Observation {
        Observation {
            session_id: Some(session.into()),
            tool: Some(tool_.into()),
            subject: Some(subject.into()),
            ..tool(folder, "output")
        }
    }

    #[test]
    fn a_new_session_is_told_where_the_last_one_stopped_though_it_never_ended() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "old", "add observations")).unwrap();
        record(&conn, &did("D:/w/crag", "old", "Edit", "src/observe.rs")).unwrap();
        record(
            &conn,
            &said("D:/w/crag", "old", "restart and then continue"),
        )
        .unwrap();
        record(&conn, &did("D:/w/crag/crates", "old", "Bash", "cargo test")).unwrap();
        // The window was closed here: nothing marks an end.
        record(&conn, &said("D:/w/crag", "new", "where were we")).unwrap();

        let got = left_off(&conn, "D:/w/crag", Some("new")).unwrap().unwrap();
        assert_eq!(got.session_id.as_deref(), Some("old"));
        assert_eq!(
            got.said,
            vec!["add observations", "restart and then continue"]
        );
        assert_eq!(got.did, vec!["edited observe.rs", "ran cargo test"]);
    }

    #[test]
    fn an_action_is_what_changed_and_a_command_is_its_first_real_step() {
        assert_eq!(
            action(Some("Edit"), Some("D:/w/crag/src/observe.rs")),
            Some("edited observe.rs".into())
        );
        assert_eq!(
            action(
                Some("Bash"),
                Some("cd D:/w/crag; cargo test -p crag 2>&1 | tail")
            ),
            Some("ran cargo test -p crag 2>&1".into())
        );
        assert_eq!(
            action(
                Some("Bash"),
                Some(
                    "python -I - <<'EOF'
print(1)
EOF"
                )
            ),
            Some("ran python -I -".into())
        );
        assert_eq!(
            action(Some("Read"), Some("src/a.rs")),
            None,
            "a read changed nothing"
        );
        assert_eq!(action(Some("Grep"), Some("fn main")), None);
    }

    #[test]
    fn a_session_already_under_way_is_not_told_again() {
        let conn = ledger();
        record(&conn, &said("D:/w/crag", "old", "first")).unwrap();
        record(&conn, &said("D:/w/crag", "new", "one")).unwrap();
        record(&conn, &said("D:/w/crag", "new", "two")).unwrap();
        assert_eq!(left_off(&conn, "D:/w/crag", Some("new")).unwrap(), None);
    }

    #[test]
    fn work_in_another_folder_is_not_where_this_one_left_off() {
        let conn = ledger();
        record(&conn, &said("D:/w/harbor", "old", "the brief")).unwrap();
        record(&conn, &said("D:/w/crag", "new", "hi")).unwrap();
        assert_eq!(left_off(&conn, "D:/w/crag", Some("new")).unwrap(), None);
    }

    #[test]
    fn a_folder_is_the_same_folder_however_its_slashes_lean() {
        let conn = ledger();
        record(&conn, &tool(r"D:\w\crag\", "seen through the bridge")).unwrap();
        assert_eq!(recent(&conn, "D:/w/crag", 5).unwrap().len(), 1);
        assert_eq!(
            recent(&conn, r"D:\w\crag", 5).unwrap()[0].folder,
            "D:/w/crag"
        );
    }

    #[test]
    fn a_folder_no_project_claims_is_still_recorded() {
        let conn = ledger();
        let mut o = tool("C:/Users/me/Downloads", "invoice total 120");
        o.project = None;
        assert!(record(&conn, &o).unwrap().is_some());
        assert_eq!(recent(&conn, "C:/Users/me/Downloads", 1).unwrap().len(), 1);
    }
}
