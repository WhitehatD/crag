//! Writing to a core: saving a note, the place this ledger writes at, the one
//! function that signs, and what is said about notes that are there: how they
//! relate, and that one is deleted. Also who may write there, and what a server
//! that passes the core on is shown and given.

use super::accept::{hands_over, left_out, put, words, Came};
use super::enter::{enter, Entered, Scope, PARENTS};
use super::key::{Install, Key};
use super::{core_id, core_name, header_of, heads_to_save_over, note_of, number, place, rest_of};
use super::{identity, view, within};
use crate::cores::{self, Named, Shut};
use crate::files::Declared;
use crate::refs::{Ref, Relation};
use crate::store::stamp;
use anyhow::{bail, ensure, Context, Result};
use crag_crypto::ed25519::SigningKey;
use crag_record::seal::{self, Envelope};
use crag_record::{json, sign, Draft, Entry, Genesis, Header, Id, Late, LetIn, Payload};
use crag_record::{Place, Removed, Role};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;
use std::sync::Arc;

// --- Saving

/// A note to save, with everything that is known of it.
#[derive(Debug, Clone, Default)]
pub struct NewNote<'a> {
    pub story: &'a str,
    pub headline: Option<&'a str>,
    /// As [`crate::subject::normalise`] gives it.
    pub subject: Option<&'a str>,
    pub project: Option<&'a str>,
    pub note_type: &'a str,
    pub tags: Option<&'a str>,
    /// Ones that [`crate::refs::refusal`] has nothing against.
    pub refs: &'a [Ref],
    pub files: &'a [Declared],
    pub harness: Option<&'a str>,
    pub session: Option<&'a str>,
    /// What `.crag/core` says where the note is saved
    /// ([`crate::cores::for_folder`]).
    pub named: Option<&'a Named>,
    /// The session is not known here, and a hook is about to say which it is.
    /// The note then waits for that before it is signed.
    pub session_follows: bool,
}

/// What came of saving a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub id: i64,
    /// The name of the core it is in.
    pub core: String,
    /// The core its repository names, and why it is not in that one: what
    /// follows the name in a sentence.
    pub wanted: Option<(String, String)>,
    /// The heads its subject had, the newest first, when there were two or more.
    pub was_open: Vec<i64>,
    /// Whether it was saved over all of them, so that nothing but this note stands
    /// for the subject now. One note has room for so many links.
    pub closes: bool,
    /// Why it could not be signed yet, unless it only waits for its session.
    pub unsigned: Option<String>,
    /// What looked like a key or a password in it and was replaced, by kind.
    pub hidden: Vec<&'static str>,
}

/// Saves a note, and signs it unless its session is still to come. What looks like a key or
/// a password in it is replaced first ([`crate::read::redact::hide`]): a signed note goes to
/// everybody who has its core, and no word of it can be changed.
///
/// A save never fails because of the record. When the note cannot be signed it is
/// kept with the notes it was saved over, and is signed at that place later. When
/// not even its place can be read, its date gives it one.
pub fn save(conn: &Connection, install: &Install, new: &NewNote) -> Result<Saved> {
    let mut hidden = Vec::new();
    let mut hide = |text: &str| {
        let (text, found) = crate::read::redact::hide(text);
        for kind in found {
            if !hidden.contains(&kind) {
                hidden.push(kind);
            }
        }
        text
    };
    let headline = new.headline.map(&mut hide);
    let tags = new.tags.map(&mut hide);
    // A subject is a key others name the note by. One with a secret in it is none.
    let subject = new.subject.filter(|subject| hide(subject) == *subject);
    // The same with the project, which goes out with the note as they do.
    let project = new.project.filter(|project| hide(project) == *project);
    let note_type = hide(new.note_type);
    // It is read under both: a password alone is one under a headline that says so.
    let above = [headline.as_deref(), new.subject].map(Option::unwrap_or_default);
    let (story, found) = crate::read::redact::hide_under(&above, new.story);
    hidden.splice(0..0, found);
    let mut seen = std::collections::HashSet::new();
    hidden.retain(|kind| seen.insert(*kind));
    let new = &NewNote {
        story: &story,
        headline: headline.as_deref(),
        tags: tags.as_deref(),
        subject,
        project,
        note_type: &note_type,
        ..new.clone()
    };
    within(conn, |conn| {
        // `personal` is where a note goes when its file names no other core.
        let named = new.named.filter(|named| named.name != cores::PERSONAL);
        let (core, shut) = match named.map(|named| cores::open_to(conn, named)).transpose()? {
            None => (1, None),
            Some(Ok(core)) => (core, None),
            Some(Err(shut)) => (1, Some(shut)),
        };
        // The heads are taken before anything is written.
        let heads = match new.subject {
            Some(subject) => heads_to_save_over(conn, core, new.project, subject),
            None => Ok(Default::default()),
        };

        let id = crate::recall::save_note(conn, new)?;
        crate::files::record(conn, id, new.files)?;
        let held = heads
            .as_ref()
            .ok()
            .map(|[over, _]| serde_json::to_string(over));
        let held = held.transpose()?;
        conn.prepare_cached("UPDATE note_origin SET core = ?2, held = ?3 WHERE note_id = ?1")?
            .execute(params![id, core, held])?;
        let mut wanted = None;
        if let (Some(named), Some(shut)) = (named, shut) {
            cores::want(conn, id, named)?;
            let mut why = shut.why(&named.name);
            if shut == Shut::Missing {
                why.push_str(": the note is in personal until crag core join adds it");
            }
            wanted = Some((named.name.clone(), why));
        }
        for Ref { relation, id: to } in new.refs {
            view::declared(conn, id, *to, *relation)?;
        }

        let waits = new.session.is_none() && new.session_follows;
        let unsigned = match &heads {
            Err(why) => Some(format!("{why:#}")),
            Ok(_) if waits => None,
            Ok(_) => sign_saved(conn, install, id)?,
        };
        let [over, was_open] = heads.unwrap_or_default();
        // What it relates to is linked to first.
        let links = over.iter().chain(new.refs.iter().map(|Ref { id, .. }| id));
        let links: BTreeSet<&i64> = links.collect();
        Ok(Saved {
            id,
            core: core_name(conn, core)?,
            wanted,
            closes: links.len() <= PARENTS,
            was_open: if was_open.len() > 1 {
                was_open
            } else {
                Vec::new()
            },
            unsigned,
            hidden,
        })
    })
}

/// Signs a note that was just saved. Returns why it could not be; then nothing
/// that was tried is left.
fn sign_saved(conn: &Connection, install: &Install, id: i64) -> Result<Option<String>> {
    match attempt(conn, || enter(conn, install, Scope::Note(id), 1)) {
        Err(why) => Ok(Some(format!("{why:#}"))),
        Ok(Entered { why: Some(why), .. }) => Ok(Some(why)),
        Ok(_) => Ok(conn
            .prepare_cached("SELECT unsigned_why FROM note_origin WHERE note_id = ?1")?
            .query_row([id], |r| r.get(0))?),
    }
}

// --- The place this ledger writes at

/// The place this ledger writes at in a core, with the key it signs with.
///
/// It is good for the transaction it was asked for in. After a rollback the
/// entries it counted are gone, and another one has to be asked for.
pub struct Writer {
    core: i64,
    id: Id,
    key: Key,
    next: Spot,
}

/// Where a key goes on in a core.
#[derive(Clone, Copy)]
struct Spot {
    /// The number of its next entry.
    seq: u32,
    /// The place of the entry that one comes after.
    prev: Place,
    /// Its seat was removed.
    cut: bool,
    /// It signed two entries with one number, or one this ledger did not write.
    twice: bool,
    /// This ledger never wrote with it here, and found that only now.
    unmarked: bool,
}

/// What a writer signs next. Its place in the core follows from the writer and
/// from the links given here.
pub struct Next<'a> {
    pub payload: &'a Payload,
    /// In the order its kind has them.
    pub parents: Vec<Id>,
    /// The one of `parents` this note is behind.
    pub behind: Option<Id>,
    /// Microseconds since the Unix epoch.
    pub created_at: u64,
    /// The note this entry signs, when it has its row already.
    pub note: Option<i64>,
}

impl<'a> Next<'a> {
    /// Words that link to nothing but their writer's last entry, said now.
    pub fn now(payload: &'a Payload) -> Next<'a> {
        Next {
            payload,
            parents: Vec::new(),
            behind: None,
            created_at: stamp::now_micros(),
            note: None,
        }
    }
}

/// The place this ledger writes at in core `core`, and the only way to get one.
/// The caller is in a transaction of [`super::begin`].
///
/// What has to come first is signed here: the first entry of a core that has
/// none, the handing over from an older key or from one that was used somewhere
/// else, who this ledger says it is, and the deletions it owes.
pub fn writer(conn: &Connection, install: &Install, core: i64) -> Result<Writer> {
    ensure!(
        !conn.is_autocommit(),
        "the record is only written in a transaction"
    );
    let mut keys = install.keys(conn)?;
    let (id, mut at, next) = match stand(conn, core, &keys)? {
        Stand::First { again } => return first(conn, install, core, keys, again),
        Stand::After { id, key, spot } => (id, key, spot),
    };
    if next.unmarked {
        conn.execute(
            "UPDATE record_writers
                SET elsewhere = (SELECT MIN(seq) FROM record_entries WHERE writer = w)
              WHERE core = ?1 AND key = ?2",
            params![core, keys[at].public],
        )?;
    }
    if at == 0 && next.twice {
        install.make(&mut keys)?;
        at = 1;
    }
    let mut writer = Writer {
        core,
        id,
        key: keys.remove(at),
        next,
    };
    if at > 0 {
        writer.hand_over(conn, keys.remove(0))?;
    }
    writer.ready(conn, install)
}

/// Why this ledger can sign nothing in core `core`, as an error. Changes
/// nothing, so a person can be told before anything is tried.
pub fn may_write(conn: &Connection, install: &Install, core: i64) -> Result<()> {
    let keys = install.keys(conn)?;
    let needs_a_key = match stand(conn, core, &keys)? {
        Stand::First { .. } => keys.is_empty(),
        Stand::After { key, spot, .. } => key == 0 && spot.twice,
    };
    if needs_a_key {
        install.can_make()?;
    }
    Ok(())
}

/// Where this ledger stands in a core.
enum Stand {
    /// It has no first entry, or has to start `again` with one.
    First { again: bool },
    /// The newest of its keys that is in the core, by its number in the list.
    After { id: Id, key: usize, spot: Spot },
}

/// Where a ledger with these keys goes on in a core, or why it may not write
/// there.
fn stand(conn: &Connection, core: i64, keys: &[Key]) -> Result<Stand> {
    let Some(id) = core_id(conn, core)? else {
        return Ok(Stand::First { again: false });
    };
    for (key, public) in keys.iter().map(|key| key.public).enumerate() {
        if let Some(spot) = spot(conn, core, &public)? {
            ensure!(
                !spot.cut,
                "this machine was removed from {}: what it saves there would not count",
                core_name(conn, core)?
            );
            return Ok(Stand::After { id, key, spot });
        }
    }
    ensure!(
        is_only_here(conn, core)?,
        "this ledger may not write to {}: its key is not in it. Ask an owner for an invite \
         and join again",
        core_name(conn, core)?
    );
    Ok(Stand::First { again: true })
}

/// Signs the first entry of a core, after dropping what the ledger holds of it
/// when it has to start `again`.
fn first(
    conn: &Connection,
    install: &Install,
    core: i64,
    mut keys: Vec<Key>,
    again: bool,
) -> Result<Writer> {
    // Without a key the core stays as it is.
    if keys.is_empty() {
        install.make(&mut keys)?;
    }
    if again {
        start_again(conn, core)?;
    }
    let key = keys.remove(0);
    let payload = Payload::Genesis(Genesis {
        name: core_name(conn, core)?,
        label: install.machine.clone().unwrap_or_else(|| "owner".into()),
    });
    let draft = Draft {
        core: None,
        seq: 0,
        height: 0,
        created_at: stamp::now_micros(),
        prev: Id::NONE,
        parents: Vec::new(),
        behind: None,
        payload: &payload,
    };
    let (_, id) = commit(conn, core, &key, &draft, None)?;
    conn.execute("UPDATE cores SET id = ?2 WHERE n = ?1", params![core, id.0])?;
    let writer = Writer {
        core,
        id,
        key,
        next: Spot::after(0, Place { height: 0, id }),
    };
    writer.ready(conn, install)
}

impl Spot {
    /// After an entry this ledger just wrote.
    fn after(seq: u32, prev: Place) -> Spot {
        Spot {
            seq: seq + 1,
            prev,
            cut: false,
            twice: false,
            unmarked: false,
        }
    }
}

/// Runs `f`, and undoes what it did when it fails. The transaction it is in
/// goes on either way.
pub fn attempt<T>(conn: &Connection, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let run = |sql: &str| conn.prepare_cached(sql)?.execute([]);
    run("SAVEPOINT attempt")?;
    let done = f();
    if done.is_err() {
        run("ROLLBACK TO attempt")?;
    }
    run("RELEASE attempt")?;
    done
}

/// Whether something failed because of the database or the machine, and not
/// because of what was asked.
pub(super) fn is_failure(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        let database = cause.downcast_ref::<rusqlite::Error>();
        let format = cause.downcast_ref::<crag_record::Error>();
        matches!(database, Some(rusqlite::Error::SqliteFailure(..)))
            || matches!(format, Some(crag_record::Error::Crypto(_)))
            || cause.is::<crag_crypto::Error>()
    })
}

impl Writer {
    /// [`attempt`], after which this writer goes on from where it is then.
    pub(super) fn attempt<T>(
        &mut self,
        conn: &Connection,
        f: impl FnOnce(&mut Writer) -> Result<T>,
    ) -> Result<T> {
        let before = self.next;
        let done = attempt(conn, || f(self));
        if done.is_err() {
            self.next = before;
        }
        done
    }

    /// Signs and stores one entry. Returns its number and its id.
    pub fn write(&mut self, conn: &Connection, next: Next) -> Result<(i64, Id)> {
        let mut height = self.next.prev.height;
        for link in &next.parents {
            height = height.max(height_of(conn, self.core, link)?);
        }
        let height = height.checked_add(1).context("the core is full")?;
        let draft = Draft {
            core: Some(self.id),
            seq: self.next.seq,
            height,
            created_at: next.created_at,
            prev: self.next.prev.id,
            parents: next.parents,
            behind: next.behind,
            payload: next.payload,
        };
        let (n, id) = commit(conn, self.core, &self.key, &draft, next.note)?;
        self.next = Spot::after(draft.seq, Place { height, id });
        Ok((n, id))
    }

    /// Gives the seat to another key of this ledger, and goes on with that.
    fn hand_over(&mut self, conn: &Connection, to: Key) -> Result<()> {
        let payload = Payload::Writer(LetIn::Continues { key: to.public });
        self.write(conn, Next::now(&payload))?;
        // Before the key has signed anything: a process that is started without
        // CRAG_WRITER_KEY must not take it for one that is lost.
        conn.execute(
            "UPDATE record_writers SET given = ?3 WHERE core = ?1 AND key = ?2",
            params![self.core, to.public, to.given],
        )?;
        self.next.seq = 0;
        self.key = to;
        Ok(())
    }

    /// The key it signs with, to seal entries for a server. Unlike the place it
    /// writes at, that stays good after the transaction.
    pub fn sealer(self) -> Sealer {
        Sealer {
            core: self.id,
            key: Arc::new(self.key.signing),
        }
    }

    /// Signs what comes before anything else.
    fn ready(mut self, conn: &Connection, install: &Install) -> Result<Writer> {
        self.say_who(conn, install)?;
        self.delete_owed(conn)?;
        Ok(self)
    }

    /// Says who this ledger is when its key has not, or has said something
    /// else. An identity that was erased is not said again.
    fn say_who(&mut self, conn: &Connection, install: &Install) -> Result<()> {
        let chain = identity::links(conn, install, self.core)?;
        if chain.is_empty() {
            return Ok(());
        }
        let payload = Payload::Identity(chain);
        // The partial index on kind 6 finds it without reading the notes the
        // key has signed since.
        let said: Option<Option<Vec<u8>>> = conn
            .prepare_cached(
                "SELECT payload FROM record_entries
                  WHERE writer = (SELECT w FROM record_writers WHERE core = ?1 AND key = ?2)
                    AND kind = 6
                  ORDER BY seq DESC LIMIT 1",
            )?
            .query_row(params![self.core, self.key.public], |r| r.get(0))
            .optional()?;
        let same = match said {
            None => false,
            Some(None) => true,
            Some(Some(said)) => said == json::encode(&payload.to_object())?,
        };
        if !same {
            self.write(conn, Next::now(&payload))?;
        }
        Ok(())
    }

    /// Signs the deletions of notes whose words this ledger erased while it
    /// could not sign.
    fn delete_owed(&mut self, conn: &Connection) -> Result<()> {
        let owed: Vec<(i64, [u8; 32])> = conn
            .prepare_cached(
                "SELECT o.note_id, e.id FROM note_origin o JOIN record_entries e ON e.n = o.entry
                  WHERE o.deletion_owed IS NOT NULL AND o.core = ?1 AND e.state NOT IN (1, 2)",
            )?
            .query_map([self.core], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (note, id) in owed {
            self.delete(conn, Id(id))?;
            conn.execute(
                "UPDATE note_origin SET deletion_owed = NULL WHERE note_id = ?1",
                [note],
            )?;
        }
        // A cross join reads the few notes that left something first, and not
        // every entry of the core.
        let left: Vec<(i64, [u8; 32])> = conn
            .prepare_cached(
                "SELECT l.entry, e.id FROM note_left l CROSS JOIN record_entries e ON e.n = l.entry
                  WHERE l.deletion_owed IS NOT NULL AND e.core = ?1 AND e.state NOT IN (1, 2)",
            )?
            .query_map([self.core], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (entry, id) in left {
            self.delete(conn, Id(id))?;
            conn.execute("DELETE FROM note_left WHERE entry = ?1", [entry])?;
        }
        Ok(())
    }

    fn delete(&mut self, conn: &Connection, id: Id) -> Result<()> {
        let mut deletion = Next::now(&Payload::Deletion);
        deletion.parents.push(id);
        self.write(conn, deletion)?;
        Ok(())
    }
}

/// Signs an entry and stores it as this ledger's. One that would not count is
/// an error, which undoes it with the caller's transaction: everything this
/// ledger writes later would rest on it.
fn commit(
    conn: &Connection,
    core: i64,
    key: &Key,
    draft: &Draft,
    note: Option<i64>,
) -> Result<(i64, Id)> {
    let blinder = crag_crypto::random::<32>()?;
    let (id, entry) = sign(draft, &key.signing, *blinder.expose())?;
    let header = Header::from_bytes(&entry.header)?;
    let came = Came {
        ours: true,
        note,
        on_server: 0,
    };
    let (n, writer) = put(conn, core, &id, &header, &entry, came)?;
    let counts = conn
        .prepare_cached("SELECT 1 FROM record_entries WHERE n = ?1 AND state = 0")?
        .exists([n])?;
    ensure!(counts, "an entry signed here would not count");
    conn.prepare_cached("UPDATE record_writers SET tip = ?2, given = ?3 WHERE w = ?1")?
        .execute(params![writer, n, key.given])?;
    Ok((n, id))
}

/// The height of an entry this ledger is about to link to. Linking to one that
/// waits, or whose key was never let in, would pass that on to everything it
/// writes after.
fn height_of(conn: &Connection, core: i64, id: &Id) -> Result<u32> {
    conn.prepare_cached(
        "SELECT height FROM record_entries WHERE id = ?1 AND core = ?2 AND state NOT IN (1, 2)",
    )?
    .query_row(params![id.0, core], |r| r.get(0))
    .optional()?
    .with_context(|| format!("nothing can be written over entry {}", id.short()))
}

/// Where a key goes on in a core. `None` when it was never let in, or has
/// handed its seat over.
fn spot(conn: &Connection, core: i64, key: &[u8; 32]) -> Result<Option<Spot>> {
    type Row = (i64, Option<i64>, Option<i64>, bool);
    let row: Option<Row> = conn
        .prepare_cached(
            "SELECT w, let_in, tip, fork IS NOT NULL OR elsewhere IS NOT NULL
               FROM record_writers WHERE core = ?1 AND key = ?2",
        )?
        .query_row(params![core, key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()?;
    let Some((w, let_in, mut tip, twice)) = row else {
        return Ok(None);
    };
    // Entries of a key of this ledger are here although this ledger never wrote
    // with it in this core. It was restored from before its first one, or the
    // key is in use somewhere else.
    let unmarked = tip.is_none()
        && conn
            .prepare_cached("SELECT 1 FROM record_entries WHERE writer = ?1")?
            .exists([w])?;
    if unmarked {
        tip = last(conn, w)?;
    }
    let after = match tip {
        Some(tip) if hands_over(conn, tip)? => return Ok(None),
        Some(tip) => tip,
        None => match let_in {
            Some(let_in) => let_in,
            None => return Ok(None),
        },
    };
    // The seat of a key that was just let in is the one that entry made, or
    // else the one of the key it takes over from.
    let spot = conn
        .prepare_cached(
            "SELECT e.seq, e.height, e.id, s.cut FROM record_entries e
               JOIN record_seats s
                 ON s.n = CASE WHEN ?2 AND EXISTS (SELECT 1 FROM record_seats WHERE n = e.n)
                               THEN e.n ELSE e.seat END
              WHERE e.n = ?1",
        )?
        .query_row(params![after, tip.is_none()], |r| {
            let place = Place {
                height: r.get(1)?,
                id: Id(r.get(2)?),
            };
            let (seq, cut): (u32, bool) = (r.get(0)?, r.get(3)?);
            Ok(Spot {
                seq: if tip.is_some() { seq + 1 } else { 0 },
                prev: place,
                cut,
                twice: twice || unmarked,
                unmarked,
            })
        })?;
    Ok(Some(spot))
}

/// The last entry of a key that another one of it can follow.
fn last(conn: &Connection, w: i64) -> Result<Option<i64>> {
    let mut stmt = conn.prepare(
        "SELECT n FROM record_entries WHERE writer = ?1 AND state NOT IN (1, 2)
          ORDER BY seq DESC, height DESC, id DESC",
    )?;
    let mut rows = stmt.query([w])?;
    while let Some(row) = rows.next()? {
        let n = row.get(0)?;
        if !hands_over(conn, n)? {
            return Ok(Some(n));
        }
    }
    Ok(None)
}

/// Whether nobody else can have this core: this ledger wrote in it, never
/// shared it, and nobody was let in. No one could invite this ledger to it.
fn is_only_here(conn: &Connection, core: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT shared = 0
            AND EXISTS (SELECT 1 FROM record_writers WHERE core = ?1 AND tip IS NOT NULL)
            AND (SELECT COUNT(*) FROM record_seats WHERE core = ?1) = 1
           FROM cores WHERE n = ?1",
        [core],
        |r| r.get(0),
    )?)
}

/// What `jobs_done` says before the name of a core that was started again,
/// until somebody was told.
const STARTED_AGAIN: &str = "core started again: ";

/// The cores that were started again since this was last asked, because the key
/// they were made with is lost. Each is given once, and whoever asks says so.
pub fn started_again(conn: &Connection) -> Result<Vec<String>> {
    let names = conn
        .prepare_cached(
            "DELETE FROM jobs_done WHERE substr(name, 1, length(?1)) = ?1
             RETURNING substr(name, length(?1) + 1)",
        )?
        .query_map([STARTED_AGAIN], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

/// Drops the entries of a core whose key is lost, and leaves its notes unsigned
/// as they were before: each keeps its number, its words, and the notes it was
/// saved over.
fn start_again(conn: &Connection, core: i64) -> Result<()> {
    super::asks::keep_own(conn, core)?;
    conn.execute(
        "INSERT OR REPLACE INTO jobs_done (name, done_at) VALUES (?1, ?2)",
        [
            format!("{STARTED_AGAIN}{}", core_name(conn, core)?),
            stamp::utcnow_iso(),
        ],
    )?;
    let signed: Vec<(i64, i64, Option<Vec<u8>>)> = conn
        .prepare(
            "SELECT o.note_id, o.entry, e.payload
               FROM note_origin o JOIN record_entries e ON e.n = o.entry WHERE o.core = ?1",
        )?
        .query_map([core], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    // All of them are read before the first is changed: they name each other by
    // entry.
    let mut unsigned = Vec::new();
    for (note, n, stored) in signed {
        let Some(stored) = stored else {
            unsigned.push((note, None));
            continue;
        };
        let header = header_of(conn, n)?;
        let rest = rest_of(&stored, &header)?;
        let name = |kind: &str| {
            let link = rest.chain.iter().find(|link| link.kind == kind);
            link.map(|link| link.name.clone())
        };
        // The place of these two was worked out from dates, and is again.
        let held = match rest.entered {
            Some(Late::Migration | Late::Moved) => None,
            _ => Some(serde_json::to_string(&held(conn, &header)?)?),
        };
        unsigned.push((note, Some((held, name("agent"), name("session")))));
    }
    for (note, was) in unsigned {
        match was {
            Some((held, harness, session)) => conn.execute(
                "UPDATE note_origin SET entry = NULL, held = ?2, harness = ?3, session_id = ?4
                  WHERE note_id = ?1",
                params![note, held, harness, session],
            )?,
            // A deleted note has no words to sign again.
            None => conn.execute("DELETE FROM note_origin WHERE note_id = ?1", [note])?,
        };
    }
    for sql in [
        "UPDATE note_refs SET entry = NULL
          WHERE entry IN (SELECT n FROM record_entries WHERE core = ?1)",
        "DELETE FROM record_waiting WHERE n IN (SELECT n FROM record_entries WHERE core = ?1)",
        "DELETE FROM record_outs WHERE core = ?1",
        "DELETE FROM note_left WHERE entry IN (SELECT n FROM record_entries WHERE core = ?1)",
        "DELETE FROM record_entries WHERE core = ?1",
        "DELETE FROM record_seats WHERE core = ?1",
        "DELETE FROM record_writers WHERE core = ?1",
        "UPDATE cores SET id = NULL WHERE n = ?1",
    ] {
        conn.execute(sql, [core])?;
    }
    Ok(())
}

/// The numbers of the notes an entry was written over. One whose words are gone
/// is not signed again, so the notes that one was written over stand in for it:
/// whatever led down through it still does.
pub(super) fn held(conn: &Connection, header: &Header) -> Result<BTreeSet<i64>> {
    let mut held = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut next = header.split().0;
    while let Some(id) = next.pop() {
        if !seen.insert(id) {
            continue;
        }
        let n = number(conn, &id)?.with_context(|| format!("entry {id} is not here"))?;
        let has_words = conn
            .prepare_cached("SELECT 1 FROM record_entries WHERE n = ?1 AND payload IS NOT NULL")?
            .exists([n])?;
        match note_of(conn, n)?.filter(|_| has_words) {
            Some(note) => {
                held.insert(note);
            }
            None => next.extend(header_of(conn, n)?.split().0),
        }
    }
    Ok(held)
}

// --- Who may write, and what a server is shown

/// One key of this ledger for one core, as a server sees it. What it is asked to
/// sign is a proof or an envelope, never an entry.
pub struct Sealer {
    core: Id,
    key: Arc<SigningKey>,
}

impl Sealer {
    /// The public key.
    pub fn key(&self) -> [u8; 32] {
        *self.key.verifying_key().as_bytes()
    }

    /// The same key, for whatever else this device proves with it: that it is the
    /// one a server let in, and its place in the core's team. A device has this one
    /// key in a core. When the ledger hands over to a new one it is another device
    /// to both of them.
    pub fn signer(&self) -> Arc<SigningKey> {
        self.key.clone()
    }

    /// Proves to the server at `address` that this ledger holds the key, for the member
    /// whose token has this hash.
    pub fn prove(&self, address: &str, token_hash: &[u8; 32]) -> [u8; 64] {
        seal::prove_key(&self.key, &self.core, address, token_hash)
    }

    /// Proves to the server at `address` that this key made the core.
    pub fn prove_share(&self, name: &str, address: &str, token_hash: &[u8; 32]) -> [u8; 64] {
        seal::prove_share(&self.key, &self.core, name, address, token_hash)
    }

    /// Seals an entry with the core's key number `epoch`.
    pub fn seal(&self, entry: &Entry, epoch: u32, epoch_key: &[u8; 32]) -> Result<Envelope> {
        let salt = crag_crypto::random::<32>()?;
        let sealed = seal::seal(
            &self.core,
            entry,
            epoch,
            epoch_key,
            *salt.expose(),
            &self.key,
        )?;
        Ok(sealed)
    }
}

/// What the ledger that made a core has to share it with.
pub struct Maker {
    /// The header of its first entry.
    pub header: Vec<u8>,
    /// What that calls its maker.
    pub label: String,
    /// The key that signed it.
    pub sealer: Sealer,
}

/// The key that made core `core`. Only the ledger that has it can share the core:
/// anyone else could put the core on a server before its owner does.
pub fn maker(conn: &Connection, install: &Install, core: i64) -> Result<Maker> {
    let (header, label): (Vec<u8>, String) = conn
        .query_row(
            "SELECT e.header, s.label FROM cores c JOIN record_entries e ON e.id = c.id
               JOIN record_seats s ON s.n = e.n WHERE c.n = ?1",
            [core],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .with_context(|| format!("the first entry of core {core} is not here"))?;
    let made = Header::from_bytes(&header)?.writer;
    let keys = install.keys(conn)?;
    let key = keys.into_iter().find(|key| key.public == made);
    let Some(key) = key else {
        bail!(
            "only the ledger that made {} can share it",
            core_name(conn, core)?
        );
    };
    let core = crag_record::id_of(&header);
    Ok(Maker {
        header,
        label,
        sealer: Sealer {
            core,
            key: Arc::new(key.signing),
        },
    })
}

/// The key this ledger would take a seat in core `core` with. It is made when
/// there is none, or when the current one was in the core before: a removal ends
/// a seat for every key it had, and a key cannot start twice.
pub fn newcomer(conn: &Connection, install: &Install, core: i64) -> Result<Sealer> {
    within(conn, |conn| {
        Ok(Sealer {
            core: core_id(conn, core)?.context("the core has no id yet")?,
            key: Arc::new(unused(conn, install, core)?.signing),
        })
    })
}

fn unused(conn: &Connection, install: &Install, core: i64) -> Result<Key> {
    let mut keys = install.keys(conn)?;
    let was_in = match keys.first() {
        Some(key) => conn
            .prepare(
                "SELECT 1 FROM record_writers w WHERE core = ?1 AND key = ?2
                    AND (let_in IS NOT NULL
                         OR EXISTS (SELECT 1 FROM record_entries WHERE writer = w.w))",
            )?
            .exists(params![core, key.public])?,
        None => true,
    };
    if was_in {
        install.make(&mut keys)?;
    }
    Ok(keys.remove(0))
}

/// Lets a key in as a writer, under the label an owner gives it. A key that is in
/// already stays as it is.
pub fn let_in(
    conn: &Connection,
    install: &Install,
    core: i64,
    key: &[u8; 32],
    label: &str,
) -> Result<()> {
    within(conn, |conn| {
        if super::server::is_let_in(conn, core, key)? {
            return Ok(());
        }
        let payload = Payload::Writer(LetIn::Added {
            key: *key,
            role: Role::Writer,
            label: cores::label(label)?,
        });
        writer(conn, install, core)?.write(conn, Next::now(&payload))?;
        Ok(())
    })
}

/// Takes the seat an owner opened with an invite. The invite brings the key that
/// was let in, and that one gives its seat to a key of this ledger, so no owner
/// has to be there. An invite is good for one ledger: when its key has signed
/// something this ledger did not write, somebody else has the seat.
pub fn take_seat(
    conn: &Connection,
    install: &Install,
    core: i64,
    invite: SigningKey,
) -> Result<()> {
    within(conn, |conn| {
        let name = core_name(conn, core)?;
        let id = core_id(conn, core)?.context("the core has no id yet")?;
        let invite = Key::of(invite, false, "");
        let written = given_to(conn, core, &invite.public)?;
        if !written.is_empty() {
            let own = install.keys(conn)?;
            let is_ours = |key: &Option<[u8; 32]>| own.iter().any(|own| Some(own.public) == *key);
            ensure!(
                written.iter().any(is_ours),
                "this invite was used already, and somebody else has the seat it opened: ask \
                 the owner of {name} for another"
            );
            return Ok(());
        }
        let next = spot(conn, core, &invite.public)?.with_context(|| {
            format!(
                "{name} does not know this invite yet: its owner has to run `crag core sync \
                 {name}` first"
            )
        })?;
        ensure!(
            !next.cut,
            "the owner of {name} took this invite back: ask for another"
        );
        let own = unused(conn, install, core)?;
        let mut writer = Writer {
            core,
            id,
            key: invite,
            next,
        };
        writer.hand_over(conn, own)?;
        writer.ready(conn, install)?;
        Ok(())
    })
}

/// Gives the seat of this ledger to a new key. The one it had is in use on another
/// machine, as the core's team shows, although no entry does yet.
pub fn new_key(conn: &Connection, install: &Install, core: i64) -> Result<()> {
    within(conn, |conn| {
        let mut writer = writer(conn, install, core)?;
        let mut keys = install.keys(conn)?;
        install.make(&mut keys)?;
        writer.hand_over(conn, keys.remove(0))?;
        writer.ready(conn, install)?;
        Ok(())
    })
}

/// For every entry a key signed, the key it gave its seat to there, when it did.
fn given_to(conn: &Connection, core: i64, key: &[u8; 32]) -> Result<Vec<Option<[u8; 32]>>> {
    let mut stmt = conn.prepare(
        "SELECT n FROM record_entries
          WHERE writer = (SELECT w FROM record_writers WHERE core = ?1 AND key = ?2)",
    )?;
    let written = stmt.query_map(params![core, key], |r| r.get::<_, i64>(0))?;
    let mut given = Vec::new();
    for n in written {
        let n = n?;
        given.push(match words(conn, n, &header_of(conn, n)?)? {
            Some(Payload::Writer(LetIn::Continues { key })) => Some(key),
            _ => None,
        });
    }
    Ok(given)
}

/// The most entries a removal names.
const BRANCHES: usize = 255;

/// Ends every seat of core `core` that an owner gave this label, and says how
/// many that were. What was signed from it counts as far as this ledger holds it
/// now, or up to `last` and no further. Whatever is sealed from then on is sealed
/// with key number `epoch` or a later one.
pub fn remove(
    conn: &Connection,
    install: &Install,
    core: i64,
    label: &str,
    epoch: u32,
    last: &[Id],
) -> Result<usize> {
    within(conn, |conn| {
        let name = core_name(conn, core)?;
        let mut stmt = conn.prepare(
            "SELECT s.n, e.id, e.kind = 0 FROM record_seats s JOIN record_entries e ON e.n = s.n
              WHERE s.core = ?1 AND s.label = ?2 AND s.cut = 0 ORDER BY s.n",
        )?;
        let seats = stmt.query_map(params![core, label], |r| {
            Ok((r.get(0)?, Id(r.get(1)?), r.get(2)?))
        })?;
        let (made, seats): (Vec<_>, Vec<_>) = seats
            .collect::<rusqlite::Result<Vec<(i64, Id, bool)>>>()?
            .into_iter()
            .partition(|(.., made)| *made);
        if let ([(maker, ..)], []) = (&made[..], &seats[..]) {
            let mut out = left_out(conn, core)?.into_iter();
            if out.any(|(seat, ..)| seat == *maker) {
                return Ok(0);
            }
            ensure!(
                last.is_empty(),
                "{label} made {name}: what this computer has of it counts, and no less"
            );
            ensure!(
                identity::leave_out(conn, install, core, epoch)?,
                "{label} made {name}, and nobody can remove whoever made a core. Another \
                 computer of the same person can take it out: `crag device add` on {label} lets \
                 one in"
            );
            return Ok(1);
        }
        let mut of = Vec::new();
        for id in last {
            let seat: Option<i64> = conn
                .prepare_cached("SELECT seat FROM record_entries WHERE id = ?1 AND core = ?2")?
                .query_row(params![id.0, core], |r| r.get(0))
                .optional()?
                .flatten();
            ensure!(
                seats.iter().any(|(n, ..)| Some(*n) == seat),
                "{label} did not sign entry {}",
                id.short()
            );
            of.push((seat, *id));
        }

        for (n, id, _) in &seats {
            let of = of.iter().filter(|(seat, _)| *seat == Some(*n));
            let last_of: Vec<Id> = of.map(|(_, id)| *id).collect();
            ensure!(
                last.is_empty() || !last_of.is_empty() || branches(conn, core, *n)?.is_empty(),
                "{label} has more than one seat in {name}: name the last entry to keep of each"
            );
            end(conn, install, core, (*n, *id), epoch, last_of)?;
        }
        Ok(seats.len())
    })
}

/// Ends one seat, by the number and the id of the entry that made it. What was signed
/// from it counts up to the entries in `last`, or without any as far as it is here.
pub(super) fn end(
    conn: &Connection,
    install: &Install,
    core: i64,
    (n, id): (i64, Id),
    epoch: u32,
    last: Vec<Id>,
) -> Result<()> {
    let mut parents = match last.is_empty() {
        true => branches(conn, core, n)?,
        false => last,
    };
    if parents.is_empty() {
        parents.push(id);
    }
    parents.sort_unstable();
    parents.dedup();
    let payload = Payload::WriterRemoved(Removed { seat: id, epoch });
    let next = Next {
        parents,
        ..Next::now(&payload)
    };
    writer(conn, install, core)?.write(conn, next)?;
    Ok(())
}

/// The last entry of every branch of a seat, through every key it had.
pub(super) fn branches(conn: &Connection, core: i64, seat: i64) -> Result<Vec<Id>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM record_entries
          WHERE core = ?1 AND seat = ?2
            AND id NOT IN (SELECT substr(header, 83, 32) FROM record_entries
                            WHERE core = ?1 AND seat = ?2)
          ORDER BY height DESC, id DESC LIMIT ?3",
    )?;
    let last = stmt.query_map(params![core, seat, BRANCHES as i64], |r| Ok(Id(r.get(0)?)))?;
    Ok(last.collect::<rusqlite::Result<_>>()?)
}

// --- How notes relate

/// Declares how note `id` relates to others. Between two signed notes of one
/// core that is an entry of its own. Otherwise it is kept here until both are
/// signed, and for good when they are in two cores.
pub fn declare(conn: &Connection, install: &Install, id: i64, refs: &[Ref]) -> Result<()> {
    within(conn, |conn| {
        for Ref { relation, id: to } in refs {
            ensure!(*to != id, "#{id} cannot relate to itself");
            if view::says(conn, id, *to, *relation)? {
                continue;
            }
            if let Some(core) = common_core(conn, id, *to)? {
                let signed = attempt(conn, || {
                    let mut writer = writer(conn, install, core)?;
                    relate(conn, &mut writer, id, *to, *relation)
                });
                match signed {
                    Ok(()) => continue,
                    Err(e) if is_failure(&e) => return Err(e),
                    // Only an entry can correct what an entry says.
                    Err(e) if view::statement(conn, id, *to)?.is_some() => return Err(e),
                    Err(_) => {}
                }
            }
            view::declared(conn, id, *to, *relation)?;
        }
        Ok(())
    })
}

/// The core both notes have an entry in that another one can link to.
fn common_core(conn: &Connection, one: i64, other: i64) -> Result<Option<i64>> {
    Ok(conn
        .prepare_cached(
            "SELECT a.core FROM note_origin a JOIN record_entries ae ON ae.n = a.entry
               JOIN note_origin b ON b.core = a.core JOIN record_entries be ON be.n = b.entry
              WHERE a.note_id = ?1 AND b.note_id = ?2
                AND ae.state NOT IN (1, 2) AND be.state NOT IN (1, 2)",
        )?
        .query_row([one, other], |r| r.get(0))
        .optional()?)
}

/// Signs how note `id` relates to `to`, which are both in the writer's core,
/// unless the record says just that already.
pub(super) fn relate(
    conn: &Connection,
    writer: &mut Writer,
    id: i64,
    to: i64,
    relation: Relation,
) -> Result<()> {
    if view::says(conn, id, to, relation)? {
        return Ok(());
    }
    let mut parents = vec![entry_id(conn, id)?, entry_id(conn, to)?];
    // The current statement about two notes is the one with the highest place.
    // A correction links to what it corrects, or it could be below it.
    parents.extend(view::statement(conn, id, to)?.and_then(|said| said.correctable));
    let payload = Payload::Relation(relation.into());
    let next = Next {
        parents,
        ..Next::now(&payload)
    };
    writer.write(conn, next)?;
    Ok(())
}

/// The id of the entry a note is signed by.
fn entry_id(conn: &Connection, note: i64) -> Result<Id> {
    conn.prepare_cached(
        "SELECT e.id FROM note_origin o JOIN record_entries e ON e.n = o.entry WHERE o.note_id = ?1",
    )?
    .query_row([note], |r| r.get(0))
    .optional()?
    .map(Id)
    .with_context(|| format!("#{note} is not signed"))
}

/// Gives a note that is not signed yet a headline or a subject. A signed one
/// keeps what it has: whoever could set its subject later could put old words
/// under a new question.
pub fn label(
    conn: &Connection,
    id: i64,
    headline: Option<&str>,
    subject: Option<&str>,
) -> Result<()> {
    within(conn, |conn| {
        let (entry, was): (Option<i64>, Option<String>) = conn
            .query_row(
                "SELECT o.entry, i.subject
                   FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
                  WHERE i.id = ?1 AND i.origin = 'ledger'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .with_context(|| format!("there is no note #{id}"))?;
        ensure!(
            entry.is_none(),
            "#{id} is signed and never edited: save a new note with \
             refs [{{\"note\": {id}, \"rel\": \"replaces\"}}]"
        );
        if let Some(headline) = headline {
            let sql = "UPDATE insights SET headline = ?2 WHERE id = ?1";
            conn.execute(sql, params![id, headline])?;
        }
        let Some(subject) = subject.filter(|subject| was.as_deref() != Some(subject)) else {
            return Ok(());
        };
        // It leaves its place on the subject it was on. On the other it was
        // saved over nothing, and has the place its date gives it.
        place::pass_on(conn, id)?;
        let sql = "UPDATE insights SET subject = ?2 WHERE id = ?1";
        conn.execute(sql, params![id, subject])?;
        let sql = "UPDATE note_origin SET held = NULL WHERE note_id = ?1";
        conn.execute(sql, [id])?;
        Ok(())
    })
}

// --- Deleting

/// What came of deleting a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    /// The name of its core.
    pub core: String,
    /// Whether the note was signed, so that its header stays.
    pub signed: bool,
    /// The notes it had replaced, and that nothing replaces now.
    pub stands_again: Vec<i64>,
    /// Why the deletion could not be signed yet. Whoever else has the core keeps
    /// the words until it is.
    pub owed: Option<String>,
    /// The cores it was moved out of while this ledger could not write there, and
    /// still cannot. Whoever else has one of them keeps the words.
    pub left: Vec<String>,
}

/// Erases the words of note `id` here, at once and whatever else happens: a
/// secret must be removable on a machine whose key is lost. They go from every
/// entry the note has here, also the ones it left behind when it was moved. A
/// signed note gets a deletion, or owes one until this ledger can sign.
pub fn delete(conn: &Connection, install: &Install, id: i64) -> Result<Deleted> {
    within(conn, |conn| {
        type Row = (Option<i64>, i64, bool, bool);
        let row: Option<Row> = conn
            .query_row(
                "SELECT o.entry, COALESCE(o.core, 1), i.status IS 'deleted',
                        o.deletion_owed IS NOT NULL OR EXISTS
                            (SELECT 1 FROM note_left l CROSS JOIN record_entries e ON e.n = l.entry
                              WHERE l.note_id = i.id
                                AND (l.deletion_owed IS NOT NULL OR e.payload IS NOT NULL))
                   FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
                  WHERE i.id = ?1 AND i.origin = 'ledger'",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((entry, core, is_deleted, is_owed)) = row else {
            bail!("there is no note #{id}");
        };
        ensure!(!is_deleted || is_owed, "#{id} has no words here any more");

        view::agree(conn, Some(id))?;
        let replaced = view::replaced_below(conn, id)?;
        match entry {
            None => {
                place::pass_on(conn, id)?;
                view::erase_unsigned(conn, id)?;
            }
            Some(n) => {
                // One deletion is enough, whoever signed it.
                if !view::is_deleted(conn, n)? {
                    let sql = "UPDATE note_origin SET deletion_owed = 1 WHERE note_id = ?1";
                    conn.execute(sql, [id])?;
                }
                view::erase(conn, n)?;
                view::note_entry(conn, n)?;
            }
        }
        let left = view::erase_left(conn, id)?;
        let mut stands_again = Vec::new();
        for id in replaced {
            if view::is_live(conn, id)? {
                stands_again.push(id);
            }
        }

        // Asking for the place to write at signs what is owed there.
        let why = match entry.map(|_| attempt(conn, || writer(conn, install, core))) {
            Some(Err(e)) if is_failure(&e) => return Err(e),
            Some(Err(e)) => format!("{e:#}"),
            _ => "its entry does not count here, and nothing can be written over it".into(),
        };
        let owes = "SELECT 1 FROM note_origin WHERE note_id = ?1 AND deletion_owed IS NOT NULL";
        let owed = conn.prepare(owes)?.exists([id])?.then_some(why);
        for core in left {
            match attempt(conn, || writer(conn, install, core)) {
                Err(e) if is_failure(&e) => return Err(e),
                _ => {}
            }
        }
        Ok(Deleted {
            core: core_name(conn, core)?,
            signed: entry.is_some(),
            stands_again,
            owed,
            left: left_in(conn, id)?,
        })
    })
}

/// The names of the cores in which note `id` left an entry that owes a deletion.
fn left_in(conn: &Connection, id: i64) -> Result<Vec<String>> {
    let sql = "SELECT DISTINCT c.name FROM note_left l CROSS JOIN record_entries e ON e.n = l.entry
                 JOIN cores c ON c.n = e.core
                WHERE l.note_id = ?1 AND l.deletion_owed IS NOT NULL ORDER BY c.name";
    let mut stmt = conn.prepare(sql)?;
    let names = stmt.query_map([id], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}
