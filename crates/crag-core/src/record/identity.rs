//! Who the key of this ledger says it is in a core, and who else says so.
//!
//! A key is one computer's. That two computers are one person's is said in what
//! each signs as its identity, in one of two ways that every copy of the core can
//! check for itself:
//!
//! - **Each names the other.** The identity of one has a link `device` with a key of
//!   the other's seat, and the other way round. One side alone counts for nothing, so
//!   nobody can make themselves somebody else, and no server can.
//! - **The server the core is shared through vouches for it**, on the word of the
//!   account service or of the company's login ([`vouch`]). The link then has a proof:
//!   a signature of the server over the core, the key and what it says. This ledger
//!   keeps the key it saw that server sign with first ([`signed_in`]), and believes no
//!   other. A server can lie here, and what it says is shown as its word.
//!
//! Whatever else an identity has is its writer's own word.
//!
//! An owner's identity can have two more links. `shows`, with the name `people` or
//! `agents`, is what agents are told of who wrote a note ([`shows_people`]). `out` takes
//! the computer that made the core out ([`leave_out`]): no removal can name that one's
//! seat, and computers are lost. What it signs from then on does not count
//! ([`super::accept`]).
//!
//! crag-principal has the chain a server grants. Nothing of its types is named here:
//! the record has a form of its own for a chain, [`Link`], and whoever signs in
//! writes the one as the other.

use super::write::{branches, writer};
use super::{core_id, core_name, who, within, Install};
use crate::cores;
use crate::store::stamp;
use anyhow::{Context, Result};
use crag_crypto::ed25519::{SigningKey, VerifyingKey};
use crag_crypto::encoding::{hex, unhex};
use crag_crypto::{Domain, PublicKey};
use crag_record::json::{self, Object, Value};
use crag_record::{Id, Leaving, LetIn, Link, Out, Payload, Place, Role, Vouched};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Migration 71.
pub(crate) fn tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "-- The last sign-in of this ledger to the server of a core. `server_key` is the
         -- first key that server vouched with, and stays; `key` is the key of this ledger
         -- it was for. `links` are what the server vouches for, as JSON, and `next_at` is
         -- when to ask again. `why` says what went wrong the last time.
         CREATE TABLE IF NOT EXISTS core_sign_ins (
             core       INTEGER NOT NULL,
             url        TEXT    NOT NULL,
             server_key BLOB,
             key        BLOB,
             links      TEXT    NOT NULL DEFAULT '[]',
             next_at    TEXT    NOT NULL,
             why        TEXT,
             PRIMARY KEY (core, url)
         );
         -- What this ledger says of itself in a core besides whose it is and which
         -- machine: the links `device`, `shows` and `out`. With an empty `core_id` it is
         -- for every core: the name of its person.
         CREATE TABLE IF NOT EXISTS core_said (
             core_id BLOB NOT NULL,
             kind    TEXT NOT NULL,
             name    TEXT NOT NULL,
             PRIMARY KEY (core_id, kind, name)
         ) WITHOUT ROWID;",
    )?;
    Ok(())
}

/// Migration 73.
pub(crate) fn outs_table(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "-- The identities in which an owner takes the computer that made the core out, and
         -- the last entry of that one which each keeps. An entry that comes later can be it.
         CREATE TABLE IF NOT EXISTS record_outs (
             n    INTEGER PRIMARY KEY,
             core INTEGER NOT NULL,
             seat INTEGER NOT NULL,
             last BLOB    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS record_outs_last ON record_outs (last);
         -- What a person should know of the last sync of a shared core.
         CREATE TABLE IF NOT EXISTS core_trouble (
             core INTEGER PRIMARY KEY,
             why  TEXT    NOT NULL
         );",
    )?;
    let sql = "SELECT n FROM record_entries WHERE kind = 6 AND state IN (0, 3)";
    let all = conn
        .prepare(sql)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    for n in all {
        keep_out(conn, n)?;
    }
    Ok(())
}

/// Another computer of the same person, by a key of its seat.
const DEVICE: &str = "device";
/// What agents are told of who wrote a note.
const SHOWS: &str = "shows";
/// That the computer which made the core is off its team.
const OUT: &str = "out";
const PERSON: &str = "person";
const MACHINE: &str = "machine";

/// The core of what is said in every core.
const EVERY: &[u8] = b"";

/// Who this ledger is in a core, from whom it works for down to the machine. The
/// writer signs it as the identity of its key before anything else, and again when
/// it is another. Empty when nobody is known, and then it signs none.
pub(super) fn links(conn: &Connection, install: &Install, core: i64) -> Result<Vec<Link>> {
    let mut links = vouched_for(conn, core)?;
    let own = |kind: &str, name: String| Link {
        kind: kind.into(),
        name,
        vouched: None,
    };
    let is_said = |name: &String| {
        let mut said = links.iter().filter(|link| link.kind == PERSON);
        said.any(|link| link.name == *name)
    };
    let person = person(conn, install)?.filter(|name| !is_said(name));
    links.extend(person.map(|name| own(PERSON, name)));
    let id = core_id(conn, core)?;
    if let Some(id) = &id {
        let devices = said(conn, &id.0, DEVICE)?.into_iter();
        links.extend(devices.map(|name| own(DEVICE, name)));
    }
    links.extend(install.machine.clone().map(|name| own(MACHINE, name)));
    if let Some(id) = &id {
        for kind in [SHOWS, OUT] {
            let names = said(conn, &id.0, kind)?.into_iter();
            links.extend(names.map(|name| own(kind, name)));
        }
    }
    Ok(links)
}

fn said(conn: &Connection, core: &[u8], kind: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT name FROM core_said WHERE core_id = ?1 AND kind = ?2 ORDER BY name",
    )?;
    let names = stmt.query_map(params![core, kind], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

fn say(conn: &Connection, core: &[u8], kind: &str, name: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO core_said (core_id, kind, name) VALUES (?1, ?2, ?3)",
        params![core, kind, name],
    )?;
    Ok(())
}

/// Says one thing of this kind and takes back what was said before.
fn say_only(conn: &Connection, core: &[u8], kind: &str, name: Option<&str>) -> Result<()> {
    let sql = "DELETE FROM core_said WHERE core_id = ?1 AND kind = ?2";
    conn.execute(sql, params![core, kind])?;
    name.map_or(Ok(()), |name| say(conn, core, kind, name))
}

// --- The person

/// What the person of this ledger is called: the name they gave, else the login of
/// the linked account.
pub fn person(conn: &Connection, install: &Install) -> Result<Option<String>> {
    let given = said(conn, EVERY, PERSON)?.pop();
    Ok(given.or_else(|| install.person.clone()))
}

/// Gives the person of this ledger a name, or takes it back.
pub fn call_me(conn: &Connection, name: Option<&str>) -> Result<()> {
    let name = name.map(cores::label).transpose()?;
    within(conn, |conn| say_only(conn, EVERY, PERSON, name.as_deref()))
}

// --- Their computers

/// Says in a core that whoever has this key there is another computer of the same
/// person. It counts once that one says the same of this ledger. Written with the
/// next entry of this ledger.
pub fn same_person(conn: &Connection, core: &Id, key: &[u8; 32]) -> Result<()> {
    say(conn, &core.0, DEVICE, &key_text(key))
}

/// The same for the seat an owner gave this label, by the key it began with. `false`
/// when there is no such seat, or it is this ledger's own.
pub fn same_person_as(
    conn: &Connection,
    install: &Install,
    core: i64,
    label: &str,
) -> Result<bool> {
    let seats = who::seats(conn, core)?;
    let mut named = seats.iter().filter(|seat| seat.label == label);
    let Some(seat) = named.find(|seat| !seat.is_removed) else {
        return Ok(false);
    };
    let own = install.keys(conn)?;
    let keys = who::keys_of(conn, core, seat.n)?;
    let is_own = |key: &who::Key| own.iter().any(|own| own.public == key.key);
    let (Some(first), false) = (keys.first(), keys.iter().any(is_own)) else {
        return Ok(false);
    };
    let id = core_id(conn, core)?.context("nothing in the core is signed yet")?;
    same_person(conn, &id, &first.key)?;
    Ok(true)
}

/// The text of a key, as everything but the record writes it.
fn key_text(key: &[u8; 32]) -> String {
    format!("ed25519:{}", hex(key))
}

fn key_in(text: &str) -> Option<[u8; 32]> {
    let key: PublicKey = text.parse().ok()?;
    key.as_bytes().try_into().ok()
}

/// The key of this ledger with this public half, to prove with that it is the one a
/// server let in. Nothing is made or signed for it.
pub fn signer(
    conn: &Connection,
    install: &Install,
    key: &[u8; 32],
) -> Result<Option<Arc<SigningKey>>> {
    let mut keys = install.keys(conn)?.into_iter();
    let own = keys.find(|own| own.public == *key);
    Ok(own.map(|own| Arc::new(own.signing)))
}

/// Lets a key in as one more owner of a core: another computer of the person who made
/// it. Losing the first then locks nobody out. A key that is in already stays as it is.
pub fn let_in_owner(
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
            role: Role::Owner,
            label: cores::label(label)?,
        });
        writer(conn, install, core)?.write(conn, super::Next::now(&payload))?;
        Ok(())
    })
}

/// Whether a key has an owner's seat that nobody ended.
pub fn is_owners(conn: &Connection, core: i64, key: &[u8; 32]) -> Result<bool> {
    let seat = who::seat_with(conn, core, key)?;
    Ok(seat.is_some_and(|seat| seat.is_owner && !seat.is_removed))
}

// --- The computer that made a core

/// Every link of one kind that this seat ever signed in an identity that passes rules 1 to
/// 7, with the number of the entry it is in. Whether the seat has ended since is not asked:
/// that follows from this.
fn ever_said(conn: &Connection, core: i64, seat: i64, kind: &str) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT n, payload FROM record_entries
          WHERE kind = 6 AND state IN (0, 3) AND payload IS NOT NULL AND seat = ?2
            AND writer IN (SELECT w FROM record_writers WHERE core = ?1)
          ORDER BY n",
    )?;
    let mut rows = stmt.query([core, seat])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let (n, words): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
        let own = who::links_in(&words)?.into_iter();
        let own = own.filter(|link| link.kind == kind && link.vouched.is_none());
        found.extend(own.map(|link| (n, link.name)));
    }
    Ok(found)
}

/// Whether the holder of one seat ever said that the other is a computer of theirs too.
fn ever_named(conn: &Connection, core: i64, seat: i64, other: i64) -> Result<bool> {
    let keys = who::keys_of(conn, core, other)?;
    let said = ever_said(conn, core, seat, DEVICE)?;
    let mut said = said.iter();
    Ok(said.any(|(_, said)| keys.iter().any(|key| key_text(&key.key) == *said)))
}

/// Takes the computer that made a core out, from another one of the same person: core key
/// number `epoch` and the later ones are not for it, and what it signs after what is here
/// of it does not count. Says whether that is done.
///
/// No removal can name the seat of whoever made a core (section 3.2 of the format). The
/// word of an owner is enough for this when the computer itself had said that the owner's
/// is the same person's (section 3.3). Nobody else can say it.
pub(super) fn leave_out(
    conn: &Connection,
    install: &Install,
    core: i64,
    epoch: u32,
) -> Result<bool> {
    within(conn, |conn| {
        let Some(maker) = who::seats(conn, core)?.into_iter().next() else {
            return Ok(false);
        };
        let mut is_theirs = false;
        for key in install.keys(conn)? {
            let seat = who::seat_with(conn, core, &key.public)?;
            if let Some(seat) = seat.filter(|seat| seat.is_owner && !seat.is_removed) {
                is_theirs |= seat.n != maker.n && ever_named(conn, core, maker.n, seat.n)?;
            }
        }
        let first = who::keys_of(conn, core, maker.n)?.into_iter().next();
        let last = branches(conn, core, maker.n)?.into_iter().next();
        let (true, Some(first), Some(last)) = (is_theirs, first, last) else {
            return Ok(false);
        };
        let out = Out {
            key: first.key,
            until: epoch,
            last,
        };
        let id = core_id(conn, core)?.context("nothing in the core is signed yet")?;
        say_only(conn, &id.0, OUT, Some(&out.text()))?;
        // The writer signs its identity before anything else.
        writer(conn, install, core)?;
        Ok(true)
    })
}

/// An identity that takes the computer that made the core out, as far as rules 1 to 7 and
/// what that computer said allow it. Whether it is kept follows from all of them
/// ([`crag_record::cuts`]).
pub(super) struct SaidOut {
    /// The entry it is in, the seat that signed it, and that of the computer.
    pub n: i64,
    pub seat: i64,
    pub maker: i64,
    /// The number of the first core key that one does not get.
    pub until: u32,
    pub leaving: Leaving,
}

/// Every one of them in a core, the first of each seat.
pub(super) fn said_out(conn: &Connection, core: i64) -> Result<Vec<SaidOut>> {
    type Row = (i64, i64, u32, [u8; 32], u32, [u8; 32]);
    let mut stmt = conn.prepare_cached(
        "SELECT o.n, o.seat, e.height, e.id, m.height, m.id
           FROM record_outs o JOIN record_entries e ON e.n = o.n
           JOIN record_entries m ON m.n = o.seat
          WHERE o.core = ?1 ORDER BY e.height, e.id",
    )?;
    let rows = stmt.query_map([core], |r| {
        Ok((
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
        ))
    })?;
    let rows = rows.collect::<rusqlite::Result<Vec<Row>>>()?;
    let mut found: Vec<SaidOut> = Vec::new();
    let Some(id) = core_id(conn, core)?.filter(|_| !rows.is_empty()) else {
        return Ok(found);
    };
    let Some(maker) = super::number(conn, &id)? else {
        return Ok(found);
    };
    let key = super::header_of(conn, maker)?.writer;
    for (n, seat, height, id, made, seat_id) in rows {
        if found.iter().any(|said| said.seat == seat) {
            continue;
        }
        let words = "SELECT payload FROM record_entries WHERE n = ?1";
        let words: Option<Vec<u8>> = conn.prepare_cached(words)?.query_row([n], |r| r.get(0))?;
        let links = words.map(|words| who::links_in(&words)).transpose()?;
        let own = links.iter().flatten().filter(|link| link.vouched.is_none());
        let mut outs = own
            .filter(|link| link.kind == OUT)
            .filter_map(|link| Out::read(&link.name));
        let Some(out) = outs.find(|out| out.key == key) else {
            continue;
        };
        let its = "SELECT 1 FROM record_entries WHERE id = ?1 AND core = ?2 AND seat = ?3";
        let is_here = conn
            .prepare_cached(its)?
            .exists(params![out.last.0, core, maker])?;
        if !is_here || !ever_named(conn, core, maker, seat)? {
            continue;
        }
        let place = |height, id| Place { height, id: Id(id) };
        found.push(SaidOut {
            n,
            seat,
            maker,
            until: out.until,
            leaving: Leaving {
                place: place(height, id),
                rank: place(made, seat_id),
                last: out.last,
            },
        });
    }
    Ok(found)
}

/// Remembers an identity that passed rules 1 to 7 when it takes the computer that made the
/// core out. Says whether it does.
pub(super) fn keep_out(conn: &Connection, n: i64) -> Result<bool> {
    let row: Option<(i64, i64, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT e.core, e.seat, e.payload FROM record_entries e
               JOIN record_seats s ON s.n = e.seat
              WHERE e.n = ?1 AND e.payload IS NOT NULL AND s.owner = 1",
        )?
        .query_row([n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((core, seat, words)) = row else {
        return Ok(false);
    };
    let links = who::links_in(&words)?;
    let mut own = links.iter().filter(|link| link.vouched.is_none());
    let out = own.find_map(|link| Out::read(&link.name).filter(|_| link.kind == OUT));
    if let Some(out) = &out {
        conn.execute(
            "INSERT OR REPLACE INTO record_outs (n, core, seat, last) VALUES (?1, ?2, ?3, ?4)",
            params![n, core, seat, out.last.0],
        )?;
    }
    Ok(out.is_some())
}

fn has_own(words: &[u8], kinds: &[&str]) -> bool {
    let links = who::links_in(words).unwrap_or_default();
    let mut own = links.iter().filter(|link| link.vouched.is_none());
    own.any(|link| kinds.contains(&link.kind.as_str()))
}

/// Whether the words of an identity take the computer that made the core out, whoever says
/// so.
pub(super) fn is_out(words: &[u8]) -> bool {
    has_own(words, &[OUT])
}

/// Whether an identity is one that nobody erases ([`crag_record::Linked::stays`]).
pub(super) fn stays(words: &[u8]) -> bool {
    has_own(words, &[OUT, DEVICE])
}

/// Whether this entry is what an identity that takes a computer out waits for, or can make
/// one count: the computer said whose it is.
pub(super) fn is_awaited(conn: &Connection, core: i64, id: &Id) -> Result<bool> {
    let sql = "SELECT 1 FROM record_outs WHERE last = ?1 AND core = ?2";
    Ok(conn.prepare_cached(sql)?.exists(params![id.0, core])?)
}

/// Whether anybody took the computer that made a core out, or tried to.
pub(super) fn has_outs(conn: &Connection, core: i64) -> Result<bool> {
    let sql = "SELECT 1 FROM record_outs WHERE core = ?1";
    Ok(conn.prepare_cached(sql)?.exists([core])?)
}

/// What came of giving this ledger a new key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewKey {
    /// The start of the new one.
    pub key: String,
    /// The cores in which the old key gave its seat to it.
    pub cores: Vec<String>,
    /// Those where it could not, each with the reason.
    pub not: Vec<(String, String)>,
}

/// Makes a new key for this ledger, and has the old one give its seat to it in every
/// core. Whatever the old one signed stays signed by it. The old key stays in the key
/// file: a core that is not here now can need it once more.
pub fn new_key(conn: &Connection, install: &Install) -> Result<NewKey> {
    within(conn, |conn| {
        let mut keys = install.keys(conn)?;
        let old: Vec<[u8; 32]> = keys.iter().map(|key| key.public).collect();
        install.make(&mut keys)?;
        let mut done = NewKey {
            key: hex(&keys[0].public[..4]),
            cores: Vec::new(),
            not: Vec::new(),
        };
        let mut stmt = conn.prepare("SELECT n FROM cores WHERE id IS NOT NULL ORDER BY name")?;
        let cores = stmt.query_map([], |r| r.get(0))?;
        for core in cores.collect::<rusqlite::Result<Vec<i64>>>()? {
            let mut in_it = conn.prepare_cached(
                "SELECT 1 FROM record_writers WHERE core = ?1 AND key = ?2 AND let_in IS NOT NULL",
            )?;
            let mut was_in = false;
            for key in &old {
                was_in |= in_it.exists(params![core, key])?;
            }
            if !was_in {
                continue;
            }
            let name = core_name(conn, core)?;
            match super::attempt(conn, || writer(conn, install, core)) {
                Ok(_) => done.cores.push(name),
                Err(e) if super::write::is_failure(&e) => return Err(e),
                Err(why) => done.not.push((name, format!("{why:#}"))),
            }
        }
        Ok(done)
    })
}

// --- What a server vouches for

/// What the server of a core says of a key in it. Everything is a part of its own, so
/// nothing of one can be read as another.
const SAYS: Domain = Domain::new("crag-record/says/v1");

/// What somebody says of the key of another in a core.
pub struct Claim<'a> {
    pub kind: &'a str,
    pub name: &'a str,
    /// Who vouches, as a person reads it: the address of the server.
    pub issuer: &'a str,
    /// How that one knows it.
    pub how: &'a str,
    /// What it says besides the name.
    pub said: &'a BTreeMap<String, String>,
    /// Finds what it knows it from, in an audit store.
    pub digest: [u8; 32],
}

/// Signs a claim about the key `of` in a core, as a link of the identity which the
/// holder of that key signs. The proof is canonical JSON:
///
/// ```json
/// {"by": "ed25519:...", "digest": "<hex>", "of": "ed25519:...", "said": [["login", "emily"]],
///  "signature": "<hex>"}
/// ```
///
/// `by` made the signature, over the core's id, the kind, the name, the issuer, how it
/// is known, and this JSON without `signature`. What is said besides the name is a list
/// of pairs because the record's JSON has no object in an object.
pub fn vouch(core: &Id, of: &[u8; 32], claim: &Claim, by: &SigningKey) -> Result<Link> {
    let text = |text: &str| Value::Str(text.into());
    let mut proof = Object::new();
    proof.insert("by".into(), text(&key_text(by.verifying_key().as_bytes())));
    proof.insert("digest".into(), text(&hex(&claim.digest)));
    proof.insert("of".into(), text(&key_text(of)));
    if !claim.said.is_empty() {
        let said = claim.said.iter();
        let said = said.map(|(name, value)| Value::List(vec![text(name), text(value)]));
        proof.insert("said".into(), Value::List(said.collect()));
    }
    let unsigned = json::encode(&proof)?;
    let Claim {
        kind,
        name,
        issuer,
        how,
        ..
    } = claim;
    let [k, n, i, h] = [kind, name, issuer, how].map(|text| text.as_bytes());
    let signature = by.sign(SAYS.over(&[&core.0, k, n, i, h, &unsigned]));
    proof.insert("signature".into(), text(&hex(&signature)));
    Ok(Link {
        kind: (*kind).into(),
        name: (*name).into(),
        vouched: Some(Vouched {
            issuer: (*issuer).into(),
            proof_kind: (*how).into(),
            proof: String::from_utf8(json::encode(&proof)?)?,
        }),
    })
}

/// What a proof shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub by: [u8; 32],
    pub of: [u8; 32],
    pub said: BTreeMap<String, String>,
}

/// What the proof of a link shows about a key in this core. `None` when it has none, or
/// one that does not hold.
pub fn shown(core: &Id, link: &Link) -> Option<Shown> {
    let vouched = link.vouched.as_ref()?;
    let mut proof = json::decode(vouched.proof.as_bytes()).ok()?;
    let Value::Str(signature) = proof.remove("signature")? else {
        return None;
    };
    let unsigned = json::encode(&proof).ok()?;
    let key = |name: &str| match proof.get(name)? {
        Value::Str(text) => key_in(text),
        _ => None,
    };
    let (by, of) = (key("by")?, key("of")?);
    let parts = [&link.kind, &link.name, &vouched.issuer, &vouched.proof_kind];
    let [k, n, i, h] = parts.map(|text| text.as_bytes());
    let parts: [&[u8]; 6] = [&core.0, k, n, i, h, &unsigned];
    let signer = VerifyingKey::from_bytes(&by).ok()?;
    let signature = unhex(&signature).ok()?;
    signer.verify(SAYS.over(&parts), &signature).ok()?;
    let said = match proof.get("said") {
        None => BTreeMap::new(),
        Some(Value::List(said)) => {
            let pair = |pair: &Value| match pair {
                Value::List(pair) => match &pair[..] {
                    [Value::Str(name), Value::Str(value)] => Some((name.clone(), value.clone())),
                    _ => None,
                },
                _ => None,
            };
            said.iter().map(pair).collect::<Option<_>>()?
        }
        Some(_) => return None,
    };
    Some(Shown { by, of, said })
}

/// Whether two links say the same, whenever and with whatever proof each was made.
fn says_the_same(core: &Id, one: &Link, other: &Link) -> bool {
    let claim = |link: &Link| {
        let vouched = link.vouched.as_ref()?;
        let shown = shown(core, link)?;
        let how = (vouched.issuer.clone(), vouched.proof_kind.clone());
        Some((link.kind.clone(), link.name.clone(), how, shown.said))
    };
    claim(one).is_some_and(|one| claim(other) == Some(one))
}

/// How a server knows an account: the word of the service that keeps them.
pub const ACCOUNT: &str = "account";

/// What a server answered when this ledger signed in.
pub struct SignedIn<'a> {
    pub url: &'a str,
    /// The key of this ledger it was for.
    pub key: [u8; 32],
    /// The key the server vouches with.
    pub server_key: [u8; 32],
    pub links: Vec<Link>,
    /// When to ask again.
    pub next_at: &'a str,
}

/// Keeps what a server vouches for, for the writer to sign. What it said before in the
/// same words stays, with the proof it had: this ledger would sign its identity again at
/// every sign-in otherwise. An error when it is not about this ledger's key, does not
/// verify, or is by another key than this server had when this ledger first saw it.
pub fn signed_in(conn: &Connection, core: i64, reply: SignedIn) -> Result<()> {
    let id = core_id(conn, core)?.context("the core has no id yet")?;
    let before = sign_in_of(conn, core, reply.url)?;
    let pinned = before.as_ref().and_then(|before| before.server_key);
    anyhow::ensure!(
        pinned.is_none_or(|pinned| pinned == reply.server_key),
        "{} vouches with another key than before, and is not believed: the first was {}. \
         `crag core take-list` takes the new one, once whoever runs that server has said why",
        reply.url,
        hex(&pinned.unwrap_or_default()[..4])
    );
    for link in &reply.links {
        let holds = shown(&id, link)
            .is_some_and(|shown| shown.by == reply.server_key && shown.of == reply.key);
        anyhow::ensure!(holds, "what {} vouches for does not verify", reply.url);
    }
    let kept = before.map(|before| before.links).unwrap_or_default();
    let mut links: Vec<Link> = Vec::new();
    for new in reply.links {
        let same = kept.iter().find(|old| says_the_same(&id, old, &new));
        links.push(same.cloned().unwrap_or(new));
    }
    // A company's login is shown once and says no less of this key later. An account
    // can be another tomorrow, or none.
    for old in kept {
        let how = old.vouched.as_ref().map(|by| by.proof_kind.as_str());
        if how != Some(ACCOUNT) && !links.iter().any(|new| new.kind == old.kind) {
            links.push(old);
        }
    }
    conn.execute(
        "INSERT INTO core_sign_ins (core, url, server_key, key, links, next_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (core, url) DO UPDATE
            SET server_key = excluded.server_key, key = excluded.key, links = excluded.links,
                next_at = excluded.next_at, why = NULL",
        params![
            core,
            reply.url,
            reply.server_key,
            reply.key,
            serde_json::to_string(&links.iter().map(as_texts).collect::<Vec<_>>())?,
            reply.next_at,
        ],
    )?;
    Ok(())
}

/// Keeps why this ledger could not sign in, and when it tries again. What was vouched
/// for before stays.
pub fn not_signed_in(
    conn: &Connection,
    core: i64,
    url: &str,
    key: &[u8; 32],
    why: Option<&str>,
    next_at: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO core_sign_ins (core, url, key, next_at, why) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (core, url) DO UPDATE
            SET key = excluded.key, next_at = excluded.next_at, why = excluded.why",
        params![core, url, key, next_at, why],
    )?;
    Ok(())
}

/// Has the next sync ask every server again whose this computer is: that can have changed
/// just now.
pub fn ask_again(conn: &Connection) -> Result<()> {
    conn.execute("UPDATE core_sign_ins SET next_at = ''", [])?;
    Ok(())
}

/// Believes whichever key the server of a core vouches with next, in place of the first one
/// this ledger saw. A person asks for that who was told why it is another one: a server
/// that was put back from a backup without its keys, say. What the one before vouched for is
/// not believed any more, and the server says it again.
pub fn take_server_key(conn: &Connection, core: i64, url: &str) -> Result<()> {
    let sql = "UPDATE core_sign_ins SET server_key = NULL, links = '[]', next_at = '', why = NULL
                WHERE core = ?1 AND url = ?2";
    conn.execute(sql, params![core, url])?;
    Ok(())
}

/// What is kept of the last sign-in to the server of a core.
pub struct LastSignIn {
    pub server_key: Option<[u8; 32]>,
    pub key: Option<[u8; 32]>,
    pub links: Vec<Link>,
    pub next_at: String,
    pub why: Option<String>,
}

impl LastSignIn {
    /// Whether it is time to sign in again, or with this key for the first time. A time
    /// further off than anybody waits was set by a clock that was ahead then.
    pub fn is_due(&self, key: &[u8; 32]) -> bool {
        const LONGEST: u64 = 25 * 3600 * 1_000_000;
        let now = stamp::now_micros();
        self.key.as_ref() != Some(key)
            || self.next_at <= stamp::iso_of_micros(now)
            || self.next_at > stamp::iso_of_micros(now + LONGEST)
    }
}

pub fn sign_in_of(conn: &Connection, core: i64, url: &str) -> Result<Option<LastSignIn>> {
    type Row = (
        Option<[u8; 32]>,
        Option<[u8; 32]>,
        String,
        String,
        Option<String>,
    );
    let row: Option<Row> = conn
        .prepare_cached(
            "SELECT server_key, key, links, next_at, why FROM core_sign_ins
              WHERE core = ?1 AND url = ?2",
        )?
        .query_row(params![core, url], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    let Some((server_key, key, links, next_at, why)) = row else {
        return Ok(None);
    };
    let links: Vec<[String; 5]> = serde_json::from_str(&links)?;
    Ok(Some(LastSignIn {
        server_key,
        key,
        links: links.into_iter().map(of_texts).collect(),
        next_at,
        why,
    }))
}

/// A link somebody vouches for as the five texts it has in a payload.
pub fn as_texts(link: &Link) -> [String; 5] {
    let by = link.vouched.clone().unwrap_or(Vouched {
        issuer: String::new(),
        proof_kind: String::new(),
        proof: String::new(),
    });
    let Vouched {
        issuer,
        proof_kind,
        proof,
    } = by;
    let (kind, name) = (link.kind.clone(), link.name.clone());
    [kind, name, issuer, proof_kind, proof]
}

pub fn of_texts([kind, name, issuer, proof_kind, proof]: [String; 5]) -> Link {
    Link {
        kind,
        name,
        vouched: Some(Vouched {
            issuer,
            proof_kind,
            proof,
        }),
    }
}

/// What the server a core is shared through now vouches for, as far as it is about a
/// seat this ledger still has: it can have been removed since, and let in again.
fn vouched_for(conn: &Connection, core: i64) -> Result<Vec<Link>> {
    let url: Option<String> = conn
        .prepare_cached("SELECT url FROM core_remotes WHERE core = ?1")?
        .query_row([core], |r| r.get(0))
        .optional()?;
    let last = url.map(|url| sign_in_of(conn, core, &url)).transpose()?;
    let links = last.flatten().map(|last| last.links).unwrap_or_default();
    let mut good = Vec::new();
    let Some(id) = core_id(conn, core)?.filter(|_| !links.is_empty()) else {
        return Ok(good);
    };
    for link in links {
        let of = shown(&id, &link).map(|shown| shown.of);
        let seat = of.map(|of| who::seat_with(conn, core, &of)).transpose()?;
        if seat.flatten().is_some_and(|seat| !seat.is_removed) {
            good.push(link);
        }
    }
    Ok(good)
}

/// The name of a computer that the newest identity of a key gives, and the one before it
/// gave, when they are not the same: `(label of the seat, before, now)`. A computer is given
/// another name now and then. Or somebody copied its ledger and its key to another one, and
/// signs with them there.
pub fn renamed(
    conn: &Connection,
    core: i64,
    entry: &Id,
) -> Result<Option<(String, String, String)>> {
    let row: Option<(i64, u32, i64, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT writer, seq, seat, payload FROM record_entries
              WHERE id = ?1 AND core = ?2 AND kind = 6 AND state = 0 AND payload IS NOT NULL",
        )?
        .query_row(params![entry.0, core], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()?;
    let Some((writer, seq, seat, words)) = row else {
        return Ok(None);
    };
    let before: Option<Vec<u8>> = conn
        .prepare_cached(
            "SELECT payload FROM record_entries
              WHERE writer = ?1 AND kind = 6 AND state = 0 AND payload IS NOT NULL AND seq < ?2
              ORDER BY seq DESC LIMIT 1",
        )?
        .query_row(params![writer, seq], |r| r.get(0))
        .optional()?;
    let machine = |words: &[u8]| -> Result<Option<String>> {
        let mut links = who::links_in(words)?.into_iter();
        let own = links.find(|link| link.kind == MACHINE && link.vouched.is_none());
        Ok(own.map(|link| link.name))
    };
    let (Some(before), Some(now)) = (
        before.map(|words| machine(&words)).transpose()?.flatten(),
        machine(&words)?,
    ) else {
        return Ok(None);
    };
    let label = "SELECT label FROM record_seats WHERE n = ?1";
    let label = conn
        .prepare_cached(label)?
        .query_row([seat], |r| r.get(0))?;
    Ok((before != now).then_some((label, before, now)))
}

/// The keys this ledger believes when they vouch for somebody in a core, each with the
/// address of its server.
pub(super) fn believed(conn: &Connection, core: i64) -> Result<Vec<([u8; 32], String)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT server_key, url FROM core_sign_ins WHERE core = ?1 AND server_key IS NOT NULL",
    )?;
    let keys = stmt.query_map([core], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(keys.collect::<rusqlite::Result<_>>()?)
}

// --- What the identity of somebody says

/// An identity, taken apart by who says what.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Identity {
    /// What its writer alone says: the person, the machine, whatever a later version
    /// adds.
    pub own: Vec<Link>,
    /// What a server this ledger believes says of a key of this seat, with its address.
    pub vouched: Vec<(Link, BTreeMap<String, String>, String)>,
    /// What it says that somebody vouches for, and nothing here shows.
    pub unproven: Vec<Link>,
    /// The keys it says are the same person's.
    pub devices: Vec<[u8; 32]>,
    /// What it says agents are told.
    pub shows: Option<String>,
}

impl Identity {
    /// `keys` are those of the seat that signed it.
    pub(super) fn of(
        conn: &Connection,
        core: i64,
        keys: &[[u8; 32]],
        links: Vec<Link>,
    ) -> Result<Identity> {
        let mut read = Identity::default();
        let is_vouched = links.iter().any(|link| link.vouched.is_some());
        let (id, believed) = match is_vouched {
            true => (core_id(conn, core)?, believed(conn, core)?),
            false => (None, Vec::new()),
        };
        for link in links {
            if link.vouched.is_some() {
                let shown = id.as_ref().and_then(|id| shown(id, &link));
                let shown = shown.filter(|shown| keys.contains(&shown.of));
                let by = shown.and_then(|shown| {
                    let by = believed.iter().find(|(key, _)| *key == shown.by)?;
                    Some((shown.said, by.1.clone()))
                });
                match by {
                    Some((said, server)) => read.vouched.push((link, said, server)),
                    None => read.unproven.push(link),
                }
                continue;
            }
            match link.kind.as_str() {
                DEVICE => read.devices.extend(key_in(&link.name)),
                SHOWS => read.shows = Some(link.name),
                // It is about another computer, and is shown with that.
                OUT => {}
                _ => read.own.push(link),
            }
        }
        Ok(read)
    }

    /// The account or the login of a person, for whoever has the same one: who says so,
    /// how, and the name that one has for them.
    pub(super) fn account(&self) -> Option<(&str, &str, &str)> {
        let mut vouched = self.vouched.iter();
        let (link, _, server) = vouched.find(|(link, ..)| link.kind == PERSON)?;
        let how = link.vouched.as_ref()?.proof_kind.as_str();
        Some((server.as_str(), how, link.name.as_str()))
    }

    /// The login of the account a server knows them by, when its account service says it.
    pub(super) fn login(&self) -> Option<String> {
        let is_account = |link: &Link| {
            let by = link.vouched.as_ref();
            link.kind == PERSON && by.is_some_and(|by| by.proof_kind == ACCOUNT)
        };
        let (_, said, _) = self.vouched.iter().find(|(link, ..)| is_account(link))?;
        said.get("login").cloned()
    }

    /// What the person is called, and who says so besides the writer.
    pub(super) fn name(&self) -> Option<(String, Option<String>)> {
        let vouched = self.vouched.iter().find(|(link, ..)| link.kind == PERSON);
        let own = || self.own.iter().find(|link| link.kind == PERSON);
        if let Some((link, said, server)) = vouched {
            // The name of an account is a number. What people call it is beside it.
            let name = ["login", "name", "email"]
                .iter()
                .find_map(|key| said.get(*key));
            let is_account = link
                .vouched
                .as_ref()
                .is_some_and(|by| by.proof_kind == ACCOUNT);
            return match (name, own()) {
                (Some(name), _) => Some((name.clone(), Some(server.clone()))),
                (None, Some(own)) if is_account => Some((own.name.clone(), None)),
                (None, _) => Some((link.name.clone(), Some(server.clone()))),
            };
        }
        own().map(|own| (own.name.clone(), None))
    }
}

// --- What agents are told

/// The id of a core, when this ledger has an owner's seat in it that nobody ended.
pub fn is_owner(conn: &Connection, install: &Install, core: i64) -> Result<Option<Id>> {
    for key in install.keys(conn)? {
        if is_owners(conn, core, &key.public)? {
            return core_id(conn, core);
        }
    }
    Ok(None)
}

/// Says as an owner what agents are told of who wrote a note in a core: the agent alone,
/// or its person and computer too. Written with the next entry of this ledger.
pub fn show_people(conn: &Connection, core: &Id, people: bool) -> Result<()> {
    let name = if people { "people" } else { "agents" };
    within(conn, |conn| say_only(conn, &core.0, SHOWS, Some(name)))
}

/// Whether the people behind the notes of a core are named to agents. They are in a shared
/// one: whoever reads a note there has to know whom to ask. An owner can say no for all of
/// them, and one no is enough. In a core nobody shares it takes an owner who asks for it.
/// No one else has a word in it.
pub fn shows_people(conn: &Connection, core: i64) -> Result<bool> {
    let shared = "SELECT 1 FROM cores WHERE n = ?1 AND shared = 1";
    let mut asked = conn.prepare_cached(shared)?.exists([core])?;
    for seat in who::seats(conn, core)? {
        if !seat.is_owner || seat.is_removed {
            continue;
        }
        match who::identity_in(conn, core, seat.n)?.shows.as_deref() {
            Some("people") => asked = true,
            Some(_) => return Ok(false),
            None => {}
        }
    }
    Ok(asked)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORE: Id = Id([7; 32]);

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_seed(&[seed; 32]).unwrap()
    }

    fn public(seed: u8) -> [u8; 32] {
        *key(seed).verifying_key().as_bytes()
    }

    fn claim(of: u8, by: u8) -> Link {
        let said = BTreeMap::from([("login".to_string(), "emily".to_string())]);
        let claim = Claim {
            kind: "person",
            name: "a7",
            issuer: "https://cores.example",
            how: ACCOUNT,
            said: &said,
            digest: [3; 32],
        };
        vouch(&CORE, &public(of), &claim, &key(by)).unwrap()
    }

    /// Others keep these proofs for good, so their form may not change.
    #[test]
    fn a_proof_has_one_form() {
        let link = claim(1, 2);
        let proof = &link.vouched.as_ref().unwrap().proof;
        let start = format!(
            "{{\"by\":\"{}\",\"digest\":\"{}\",\"of\":\"{}\",\"said\":[[\"login\",\"emily\"]],\
             \"signature\":\"",
            key_text(&public(2)),
            "03".repeat(32),
            key_text(&public(1)),
        );
        assert!(proof.starts_with(&start), "{proof}");
        assert_eq!(proof.len(), start.len() + 128 + 2);
        let shown = shown(&CORE, &link).unwrap();
        assert_eq!((shown.by, shown.of), (public(2), public(1)));
        assert_eq!(shown.said["login"], "emily");
        assert_eq!(of_texts(as_texts(&link)), link);
    }

    #[test]
    fn a_proof_is_of_one_key_in_one_core_and_of_every_word() {
        let link = claim(1, 2);
        assert!(shown(&Id([8; 32]), &link).is_none(), "another core");
        let change = |f: &dyn Fn(&mut Link, &mut Vouched)| {
            let mut link = link.clone();
            let mut by = link.vouched.take().unwrap();
            f(&mut link, &mut by);
            link.vouched = Some(by);
            shown(&CORE, &link)
        };
        assert!(change(&|_, _| {}).is_some());
        assert!(change(&|link, _| link.name = "b8".into()).is_none());
        assert!(change(&|link, _| link.kind = "job".into()).is_none());
        assert!(change(&|_, by| by.issuer = "https://other.example".into()).is_none());
        assert!(change(&|_, by| by.proof_kind = "oidc".into()).is_none());
        assert!(change(&|_, by| by.proof = by.proof.replace("emily", "sarah")).is_none());
        let (one, other) = (key_text(&public(1)), key_text(&public(3)));
        assert!(change(&|_, by| by.proof = by.proof.replace(&one, &other)).is_none());
        let (two, other) = (key_text(&public(2)), key_text(&public(3)));
        assert!(change(&|_, by| by.proof = by.proof.replace(&two, &other)).is_none());
        for proof in ["", "{}", "[]", "{\"signature\":1}", "not json"] {
            assert!(
                change(&|_, by| by.proof = proof.into()).is_none(),
                "{proof}"
            );
        }
    }
}
