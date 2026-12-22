//! Writing to a core: the place this ledger writes at, and the one function
//! that signs.

use super::accept::{hands_over, put, Came};
use super::key::{Install, Key};
use super::{core_id, header_of, note_of, number, rest_of};
use crate::store::stamp;
use anyhow::{ensure, Context, Result};
use crag_record::{json, sign, Draft, Genesis, Header, Id, Late, LetIn, Link, Payload, Place};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;

/// The place this ledger writes at in a core, with the key it signs with.
///
/// It is good for the transaction it was asked for in. After a rollback the
/// entries it counted are gone, and another one has to be asked for.
pub struct Writer {
    core: i64,
    id: Id,
    key: Key,
    next: Spot,
    /// This call started the core again, because the key it was made with is
    /// lost. Whoever asked says so, once.
    pub started_again: bool,
}

/// Where a key goes on in a core.
struct Spot {
    /// The number of its next entry.
    seq: u32,
    /// The place of the entry that one comes after.
    prev: Place,
    /// Its seat was removed.
    cut: bool,
    /// It signed two entries with one number, or one this ledger did not write.
    twice: bool,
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
    let Some(id) = core_id(conn, core)? else {
        return first(conn, install, core, keys, false);
    };
    let mut found = None;
    for (at, key) in keys.iter().enumerate() {
        if let Some(next) = spot(conn, core, &key.public)? {
            found = Some((at, next));
            break;
        }
    }
    let Some((mut at, next)) = found else {
        ensure!(
            is_only_here(conn, core)?,
            "this ledger may not write to {}: its key is not in it. Ask an owner for an invite \
             and join again",
            name(conn, core)?
        );
        return first(conn, install, core, keys, true);
    };
    ensure!(
        !next.cut,
        "this machine was removed from {}: what it saves there would not count",
        name(conn, core)?
    );
    if at == 0 && next.twice {
        install.make(&mut keys)?;
        at = 1;
    }
    let mut writer = Writer {
        core,
        id,
        key: keys.remove(at),
        next,
        started_again: false,
    };
    if at > 0 {
        writer.hand_over(conn, keys.remove(0))?;
    }
    writer.ready(conn, install)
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
        name: name(conn, core)?,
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
        started_again: again,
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
        }
    }
}

impl Writer {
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

    /// Signs what comes before anything else.
    fn ready(mut self, conn: &Connection, install: &Install) -> Result<Writer> {
        self.say_who(conn, install)?;
        self.delete_owed(conn)?;
        Ok(self)
    }

    /// Says who this ledger is when its key has not, or has said something
    /// else. An identity that was erased is not said again.
    fn say_who(&mut self, conn: &Connection, install: &Install) -> Result<()> {
        let known = [("person", &install.person), ("machine", &install.machine)];
        let link = |(kind, name): (&str, &Option<String>)| {
            Some(Link {
                kind: kind.into(),
                name: name.clone()?,
                vouched: None,
            })
        };
        let chain: Vec<Link> = known.into_iter().filter_map(link).collect();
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
            let mut deletion = Next::now(&Payload::Deletion);
            deletion.parents.push(Id(id));
            self.write(conn, deletion)?;
            conn.execute(
                "UPDATE note_origin SET deletion_owed = NULL WHERE note_id = ?1",
                [note],
            )?;
        }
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

fn name(conn: &Connection, core: i64) -> Result<String> {
    Ok(conn.query_row("SELECT name FROM cores WHERE n = ?1", [core], |r| r.get(0))?)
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
    let Some((w, let_in, mut tip, mut twice)) = row else {
        return Ok(None);
    };
    if tip.is_none() && signed_elsewhere(conn, w)? {
        twice = true;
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
                twice,
            })
        })?;
    Ok(Some(spot))
}

/// Whether entries of a key of this ledger are here although this ledger never
/// wrote with it in this core. It was restored from before its first one, or
/// the key is in use somewhere else.
fn signed_elsewhere(conn: &Connection, w: i64) -> Result<bool> {
    let marked = conn.execute(
        "UPDATE record_writers
            SET elsewhere = (SELECT MIN(seq) FROM record_entries WHERE writer = ?1)
          WHERE w = ?1 AND EXISTS (SELECT 1 FROM record_entries WHERE writer = ?1)",
        [w],
    )?;
    Ok(marked > 0)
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

/// Drops the entries of a core whose key is lost, and leaves its notes unsigned
/// as they were before: each keeps its number, its words, and the notes it was
/// saved over.
fn start_again(conn: &Connection, core: i64) -> Result<()> {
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
fn held(conn: &Connection, header: &Header) -> Result<BTreeSet<i64>> {
    let mut held = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut next = header.parents.clone();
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
