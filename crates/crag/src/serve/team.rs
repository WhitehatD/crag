//! The team of a core: this server passes on what its devices say to each other
//! about the core's keys (crag-mls), and can read none of it. Who is on the team is
//! what those messages say, and a member whose seat an owner ended with one is out here
//! from the same moment.
//!
//! `cores.epoch` stays the number of the key a core's entries are sealed with. A team
//! counts from 0, and `team_cores.first` says which of the core's keys was its first.
//!
//! Whoever is not on the team gets the core's keys wrapped: an open invite and a member no
//! owner has let in yet. An owner leaves them for itself as well, wherever it is: it makes
//! the keys, and when it is the only one it could not get one back from anybody.

use super::{
    bad, begin, begin_as, drop_keys, end_member, epoch, failed, refuse, registered, within_quota,
    Answer, Asked, By, Caller, CoreRef, Did, Member, Refusal, Server, Told, ROTATE_ROOM,
};
use crate::wire::team::{self as said, Again, Fetched, Out, Package, Stand, Without};
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use crag_core::store::stamp;
use crag_crypto::encoding::hex;
use crag_crypto::PublicKey;
use crag_mls::server::{self as mls, Session};
use crag_mls::{AuthenticationService, Commit, Member as Device, Op, Posted};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{json, Value};

/// How long after a member said that it cannot go on an owner hears it again. Each time
/// costs the team two keys. What is said sooner is kept until then.
const LOST_AGAIN: i64 = 86_400;

fn seconds() -> i64 {
    (stamp::now_micros() / 1_000_000) as i64
}

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    mls::create_tables(tx)?;
    tx.execute_batch(
        "-- `before` holds the keys the core had before this team, sealed under its first.
         CREATE TABLE IF NOT EXISTS team_cores (
             core   INTEGER PRIMARY KEY,
             first  INTEGER NOT NULL,
             before BLOB
         );
         -- Whose token ended, until an owner gave the core a key they have not got.
         CREATE TABLE IF NOT EXISTS team_out (
             core  INTEGER NOT NULL,
             label TEXT    NOT NULL,
             key   BLOB    NOT NULL,
             PRIMARY KEY (core, label, key)
         ) WITHOUT ROWID;
         -- Who said that their device cannot go on with the team, and at what time an
         -- owner was last to hear of it, in seconds since the epoch. `open` is 1 while an
         -- owner has still to take it out, 0 when that is done, and 2 when it was said
         -- again since.
         CREATE TABLE IF NOT EXISTS team_lost (
             core INTEGER NOT NULL,
             key  BLOB    NOT NULL,
             open INTEGER NOT NULL,
             at   INTEGER NOT NULL,
             PRIMARY KEY (core, key)
         ) WITHOUT ROWID;",
    )
}

/// The calls of this part ([`crate::wire::team`]).
pub(super) fn routes() -> Router<Server> {
    Router::new()
        .route(said::START, post(start))
        .route(said::FETCH, post(fetch))
        .route(said::PUBLISH, post(publish))
        .route(said::KEY_PACKAGE, post(key_package))
        .route(said::POST, post(commit))
        .route(said::OUT, get(out))
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    let core = told.core;
    match told.did {
        Did::Removed { label } => ended(tx, core, label),
        Did::Deleted => {
            mls::delete_core(tx, &hex(core.id))?;
            for table in ["team_cores", "team_out", "team_lost"] {
                tx.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [core.n])?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Remembers whose token has ended, and drops what they left to be let in with.
fn ended(tx: &Transaction, core: CoreRef, label: &str) -> Answer<()> {
    let mut stmt = tx.prepare_cached(
        "SELECT k.key FROM member_keys k JOIN members m ON m.token_hash = k.token_hash
          WHERE k.core = ?1 AND m.label = ?2 AND m.revoked_at IS NOT NULL",
    )?;
    let keys = stmt.query_map(params![core.n, label], |r| r.get(0))?;
    let keys = keys.collect::<rusqlite::Result<Vec<[u8; 32]>>>()?;
    let has_team = first(tx, core.n)?.is_some();
    for key in keys {
        mls::forget(
            tx,
            &hex(core.id),
            &PublicKey::from_bytes(&key).map_err(failed)?,
        )?;
        if has_team {
            tx.execute(
                "INSERT OR IGNORE INTO team_out (core, label, key) VALUES (?1, ?2, ?3)",
                params![core.n, label, key],
            )?;
        }
    }
    Ok(())
}

// --- Whose a key is

/// Whose a key is and who may change a core's team, as this server knows it: by the
/// tokens. The devices ask the record again.
struct Registered<'a> {
    db: &'a Connection,
    core: i64,
}

impl Registered<'_> {
    fn has(&self, sql: &str, token: &[u8; 32]) -> rusqlite::Result<bool> {
        self.db.prepare_cached(sql)?.exists([token])
    }
}

impl AuthenticationService for Registered<'_> {
    /// The hash of the token a key was registered with.
    type Principal = [u8; 32];

    fn validate(&self, _core: &str, device: &Device) -> Result<[u8; 32], String> {
        let sql = "SELECT k.token_hash FROM member_keys k JOIN members m
                       ON m.token_hash = k.token_hash
                    WHERE k.core = ?1 AND k.key = ?2 AND m.label = ?3";
        let whose = params![self.core, device.key.as_bytes(), device.name];
        let found = self.db.prepare_cached(sql).and_then(|mut stmt| {
            let found = stmt.query_row(whose, |r| r.get(0));
            found.optional()
        });
        let found = found.map_err(|why| why.to_string())?;
        found.ok_or_else(|| format!("{} has not registered that key", device.name))
    }

    /// Owners do, and whom they let in has a token that is good: one who was removed
    /// while the message was on its way stays out.
    fn may(&self, core: &str, _epoch: u64, by: &[u8; 32], op: &Op) -> bool {
        let owns = "SELECT 1 FROM members WHERE token_hash = ?1 AND owner AND revoked_at IS NULL";
        let lives = "SELECT 1 FROM members WHERE token_hash = ?1 AND revoked_at IS NULL";
        let is_known = match op {
            Op::Add(device) => match self.validate(core, device) {
                Ok(token) => self.has(lives, &token).unwrap_or(false),
                Err(_) => false,
            },
            Op::Remove(_) | Op::Renew(_) => true,
        };
        is_known && self.has(owns, by).unwrap_or(false)
    }

    fn reached(&self, _core: &str) -> u64 {
        0
    }
}

impl From<mls::Error> for Refusal {
    fn from(why: mls::Error) -> Refusal {
        match why {
            mls::Error::Refused(why) => Refusal(StatusCode::FORBIDDEN, why),
            mls::Error::Invalid(_) => bad(why),
            mls::Error::Database(why) => failed(why),
        }
    }
}

/// The number the first key of a core's team has. `None` while it has no team.
fn first(db: &Connection, core: i64) -> Answer<Option<u32>> {
    Ok(db
        .prepare_cached("SELECT first FROM team_cores WHERE core = ?1")?
        .query_row([core], |r| r.get(0))
        .optional()?)
}

/// The name of the team a request is about, when it is the one the core has and the key
/// it comes with is the caller's.
fn about(tx: &Transaction, member: &Member, first_of: u32, device: &Device) -> Answer<String> {
    if first(tx, member.core)? != Some(first_of) {
        return refuse(
            StatusCode::CONFLICT,
            format!("the team of {} was made again: sync again", member.name),
        );
    }
    registers(tx, member, device)?;
    Ok(said::name(&member.id, first_of))
}

fn registers(tx: &Transaction, member: &Member, device: &Device) -> Answer<()> {
    let PublicKey::Ed25519(key) = &device.key else {
        return Err(bad("a member of a core signs with an Ed25519 key"));
    };
    registered(tx, member, key.as_bytes()).map(|_| ())
}

/// Does what a request asks as the device it comes from.
fn as_device<T>(
    tx: &Transaction,
    member: &Member,
    team: &str,
    device: &Device,
    ask: impl FnOnce(&Session<Registered>) -> Result<T, mls::Error>,
) -> Answer<T> {
    let registered = Registered {
        db: tx,
        core: member.core,
    };
    // It is a key of whoever asks, which was looked at. So the name is all that can be
    // wrong with it.
    let whose = registered.validate(team, device);
    let whose = whose.map_err(|why| Refusal(StatusCode::FORBIDDEN, why))?;
    Ok(ask(&Session::open(&registered, team, &whose, device)?)?)
}

// --- What the devices ask

async fn start(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    let owner = caller.some_owner()?.clone();
    let (b, _held) = s.said::<said::Start>(&owner.who, req).await?;
    owner.of(&b.core)?;
    s.on_db(move |db| {
        let tx = begin_as(db, &owner)?;
        registers(&tx, &owner, &b.member)?;
        let (core, team) = (owner.core, said::name(&owner.id, b.first));
        let (had, current) = (first(&tx, core)?, epoch(&tx, core)?);
        let is_new = had != Some(b.first);
        // Whoever has a key of the core from before keeps it. So nothing may be sealed
        // with one of the same number that is another.
        if is_new && (b.first < current || (had.is_some() && b.first == current)) {
            return refuse(
                StatusCode::CONFLICT,
                format!("the key of {} is number {current}", owner.name),
            );
        }
        as_device(&tx, &owner, &team, &b.member, |session| {
            session.start_with(&tx, &b.fingerprint)
        })?;
        if is_new {
            let before = size(&tx, core, &owner.id)?;
            if let Some(had) = had {
                mls::delete_group(&tx, &said::name(&owner.id, had))?;
            }
            if b.put_back {
                mls::forget_all(&tx, &team)?;
            }
            super::changed(&tx, core)?;
            tx.execute(
                "INSERT OR REPLACE INTO team_cores (core, first, before) VALUES (?1, ?2, ?3)",
                params![core, b.first, b.before],
            )?;
            tx.execute("DELETE FROM team_lost WHERE core = ?1", [core])?;
            let more = size(&tx, core, &owner.id)? - before;
            tx.execute(
                "UPDATE cores SET epoch = ?2, bytes = bytes + ?3 WHERE n = ?1",
                params![core, b.first, more],
            )?;
            if b.first != current {
                owner.did(&tx, Did::KeyChanged { epoch: b.first })?;
            }
            within_quota(&tx, core, &owner.name, ROTATE_ROOM)?;
        }
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

async fn fetch(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Fetched>> {
    let member = caller.some_writer()?.clone();
    let (b, _held) = s.said::<said::Fetch>(&member.who, req).await?;
    member.of(&b.core)?;
    s.on_db(move |db| {
        let tx = begin(db)?;
        let team = about(&tx, &member, b.first, &b.member)?;
        let news = as_device(&tx, &member, &team, &b.member, |session| {
            session.fetch(&tx, b.at)
        })?;
        let mut heard_at = None;
        if b.lost && news.epoch.is_some() {
            let now = seconds();
            let (is_open, at): (i64, i64) = tx.query_row(
                "INSERT INTO team_lost (core, key, open, at) VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT (core, key) DO UPDATE
                    SET open = CASE WHEN at <= excluded.at - ?4 THEN 1
                                    WHEN open = 0 THEN 2 ELSE open END,
                        at = CASE WHEN at <= excluded.at - ?4 THEN excluded.at ELSE at END
                 RETURNING open, at",
                params![member.core, b.member.key.as_bytes(), now, LOST_AGAIN],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            heard_at = (is_open == 2).then_some(at + LOST_AGAIN);
        }
        let before = "SELECT before FROM team_cores WHERE core = ?1 AND ?2";
        let before = tx.query_row(before, params![member.core, b.before], |r| r.get(0));
        let before = before.optional()?.flatten();
        tx.commit()?;
        Ok(Json(Fetched {
            news,
            before,
            heard_at,
        }))
    })
    .await
}

async fn publish(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    let member = caller.some_writer()?.clone();
    let (body, _held) = s.read(&member.who, req, said::PUBLISH_MAX).await?;
    let b: said::Publish = serde_json::from_slice(&body).map_err(bad)?;
    member.of(&b.core)?;
    s.on_db(move |db| {
        let tx = begin_as(db, &member)?;
        let team = about(&tx, &member, b.first, &b.member)?;
        as_device(&tx, &member, &team, &b.member, |session| {
            session.publish(&tx, &b.packages)
        })?;
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

async fn key_package(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Package>> {
    let owner = caller.some_owner()?.clone();
    let (b, _held) = s.said::<said::KeyPackage>(&owner.who, req).await?;
    owner.of(&b.core)?;
    s.on_db(move |db| {
        let tx = begin_as(db, &owner)?;
        let team = about(&tx, &owner, b.first, &b.member)?;
        let package = as_device(&tx, &owner, &team, &b.member, |session| {
            session.key_package(&tx, &b.of)
        })?;
        tx.commit()?;
        Ok(Json(Package { package }))
    })
    .await
}

async fn commit(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Posted>> {
    let owner = caller.some_owner()?.clone();
    let (b, _held) = s.said::<said::Post>(&owner.who, req).await?;
    owner.of(&b.core)?;
    s.on_db(move |db| {
        let tx = begin_as(db, &owner)?;
        let team = about(&tx, &owner, b.first, &b.member)?;
        let before = mls::epoch(&tx, &team)?;
        let posted = as_device(&tx, &owner, &team, &b.member, |session| {
            session.post(&tx, &b.commit)
        })?;
        // One it has from before changes nothing again: whoever it let in can have been
        // removed since.
        if mls::epoch(&tx, &team)? != before {
            taken(&tx, &owner, b.first, &b.commit, &b.ends)?;
            super::changed(&tx, owner.core)?;
        }
        tx.commit()?;
        Ok(Json(posted))
    })
    .await
}

/// What goes with a commit this server just took: the core has the next key, whoever was
/// let in gets no more keys wrapped, and whose seat has ended is out.
fn taken(
    tx: &Transaction,
    owner: &Member,
    first: u32,
    commit: &Commit,
    ends: &[Device],
) -> Answer<()> {
    let core = owner.core;
    let number = u32::try_from(commit.epoch).ok();
    let number = number.and_then(|epoch| first.checked_add(epoch));
    let number = number.ok_or_else(|| bad("the core has had every key it can have"))?;
    match &commit.op {
        // What another owner has here was wrapped for its invite too, until it leaves its
        // own. The one who asks lets in a key it has besides.
        Op::Add(device) if device.name != owner.label => drop_keys(tx, core, &device.name)?,
        Op::Add(_) => {}
        Op::Remove(device) => {
            let sql = "UPDATE team_lost SET open = 0, at = ?3
                        WHERE core = ?1 AND key = ?2 AND open != 0";
            tx.execute(sql, params![core, device.key.as_bytes(), seconds()])?;
        }
        Op::Renew(_) => {}
    }
    for Device { name, key } in ends {
        // Any owner may end another one, whoever made the core among them: that one can be
        // lost. Nobody ends itself.
        let live = "SELECT m.token_hash FROM members m JOIN member_keys k
                        ON k.token_hash = m.token_hash
                     WHERE k.core = ?1 AND k.key = ?2 AND m.label = ?3
                       AND m.token_hash != ?4 AND m.revoked_at IS NULL";
        let live = tx
            .prepare_cached(live)?
            .query_row(params![core, key.as_bytes(), name, owner.who.token], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(token) = live {
            end_member(tx, owner.core(), By::Member(owner), &token, name)?;
        }
        // With this commit the core has a key that whoever had this one has not got, or
        // one that takes them off the team follows.
        tx.execute(
            "DELETE FROM team_out WHERE core = ?1 AND label = ?2 AND key IN
                 (SELECT key FROM member_keys WHERE core = ?1 AND token_hash =
                      (SELECT token_hash FROM member_keys WHERE core = ?1 AND key = ?3))",
            params![core, name, key.as_bytes()],
        )?;
    }
    let more = i64::try_from(commit.commit.len() + commit.history.len()).map_err(bad)?;
    tx.execute(
        "UPDATE cores SET epoch = ?2, bytes = bytes + ?3 WHERE n = ?1",
        params![core, number, more],
    )?;
    owner.did(tx, Did::KeyChanged { epoch: number })?;
    within_quota(tx, core, &owner.name, ROTATE_ROOM)
}

/// What the team's messages take of a core's quota.
pub(super) fn size(db: &Connection, core: i64, id: &[u8; 32]) -> Answer<i64> {
    let Some(first) = first(db, core)? else {
        return Ok(0);
    };
    let before = "SELECT COALESCE(length(before), 0) FROM team_cores WHERE core = ?1";
    let before: i64 = db.query_row(before, [core], |r| r.get(0))?;
    Ok(before + mls::size(db, &said::name(id, first))?)
}

// --- What waits for an owner

async fn out(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Asked>,
) -> Answer<Json<Out>> {
    let owner = caller.owner(&q.core()?)?.clone();
    s.on_db(move |db| Ok(Json(waits(db, &owner)?))).await
}

/// What `GET /v2/keys` says to this member of the core's team.
pub(super) fn stand(db: &Connection, member: &Member) -> Answer<Option<Stand>> {
    let Some(first) = first(db, member.core)? else {
        return Ok(None);
    };
    let waits = member.is_owner && !waits(db, member)?.is_empty();
    let is_held = "SELECT 1 FROM team_out WHERE core = ?1";
    let is_owned = "SELECT 1 FROM members WHERE core = ?1 AND owner AND revoked_at IS NULL";
    let asks = |sql: &str| db.prepare_cached(sql)?.exists([member.core]);
    Ok(Some(Stand {
        first,
        waits,
        is_held: asks(is_held)?,
        has_no_owner: !asks(is_owned)?,
    }))
}

/// Whether a member has not got the key the core is at: it is not on the team, and that key
/// was not left for it.
pub(super) fn lacks_key(
    db: &Connection,
    owner: &Member,
    label: &str,
    current: u32,
) -> Answer<bool> {
    let sql = "SELECT MAX(epoch) FROM key_envelopes WHERE core = ?1 AND label = ?2";
    let has: Option<u32> = db.query_row(sql, params![owner.core, label], |r| r.get(0))?;
    let team = on_it(db, owner.core, &owner.id)?;
    Ok(has < Some(current) && !team.iter().any(|device| device.name == label))
}

/// Drops what a member's devices left to be let into the team with.
pub(super) fn leave_anew(tx: &Transaction, member: &Member) -> Answer<()> {
    let sql = "SELECT key FROM member_keys WHERE core = ?1 AND token_hash = ?2";
    let mut stmt = tx.prepare_cached(sql)?;
    let keys = stmt.query_map(params![member.core, member.who.token], |r| r.get(0))?;
    for key in keys.collect::<rusqlite::Result<Vec<[u8; 32]>>>()? {
        let key = PublicKey::from_bytes(&key).map_err(failed)?;
        mls::forget(tx, &said::name(&member.id, 0), &key)?;
    }
    Ok(())
}

/// The core has a key that whoever had this label has not got.
pub(super) fn is_done(tx: &Transaction, core: i64, label: &str) -> Answer<()> {
    let sql = "DELETE FROM team_out WHERE core = ?1 AND label = ?2";
    tx.execute(sql, params![core, label])?;
    Ok(())
}

/// The labels of those who are on the team.
pub(super) fn on_it(db: &Connection, core: i64, id: &[u8; 32]) -> Answer<Vec<Device>> {
    match first(db, core)? {
        Some(first) => Ok(mls::members(db, &said::name(id, first))?),
        None => Ok(Vec::new()),
    }
}

fn waits(db: &Connection, owner: &Member) -> Answer<Out> {
    let core = owner.core;
    let Some(first) = first(db, core)? else {
        return Ok(Out::default());
    };
    let team = said::name(&owner.id, first);
    let inside = mls::members(db, &team)?;

    let mut stmt = db.prepare_cached("SELECT label, key FROM team_out WHERE core = ?1")?;
    let members = stmt.query_map([core], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut members = members
        .collect::<rusqlite::Result<Vec<(String, [u8; 32])>>>()?
        .into_iter()
        .map(|(name, key)| {
            let key = PublicKey::from_bytes(&key).map_err(failed)?;
            Ok(Device { name, key })
        })
        .collect::<Answer<Vec<Device>>>()?;
    members.sort();

    let mut stmt =
        db.prepare_cached("SELECT key, open, at FROM team_lost WHERE core = ?1 AND open != 0")?;
    let said = stmt.query_map([core], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let said = said.collect::<rusqlite::Result<Vec<(Vec<u8>, i64, i64)>>>()?;
    let (mut lost, mut again) = (Vec::new(), Vec::new());
    for device in &inside {
        let of = said.iter().find(|(key, ..)| key == device.key.as_bytes());
        match of {
            Some((_, 2, at)) if at + LOST_AGAIN > seconds() => again.push(Again {
                label: device.name.clone(),
                at: at + LOST_AGAIN,
            }),
            Some(_) => lost.push(device.clone()),
            None => {}
        }
    }

    let mut ready = mls::waiting(db, &team)?;
    let lives = "SELECT 1 FROM member_keys k JOIN members m ON m.token_hash = k.token_hash
                  WHERE k.core = ?1 AND k.key = ?2 AND m.label = ?3 AND m.revoked_at IS NULL";
    let mut lives = db.prepare_cached(lives)?;
    let mut live = Vec::new();
    for device in ready.drain(..) {
        if lives.exists(params![core, device.key.as_bytes(), device.name])? {
            live.push(device);
        }
    }

    let mut stmt = db.prepare_cached(
        "SELECT h.label, (SELECT MAX(k.epoch) FROM key_envelopes k
                           WHERE k.core = ?1 AND k.label = h.label)
           FROM (SELECT label FROM members WHERE core = ?1 AND revoked_at IS NULL
                 UNION
                 SELECT label FROM invites
                  WHERE core = ?1 AND used_by IS NULL AND expires_at > ?2) h
          ORDER BY h.label",
    )?;
    let holders = stmt.query_map(params![core, stamp::utcnow_iso()], |r| {
        Ok(Without {
            label: r.get(0)?,
            has: r.get(1)?,
        })
    })?;
    let current = epoch(db, core)?;
    let mut without = Vec::new();
    for holder in holders {
        let holder = holder?;
        let is_on = inside.iter().any(|device| device.name == holder.label);
        if (!is_on || holder.label == owner.label) && holder.has < Some(current) {
            without.push(holder);
        }
    }
    Ok(Out {
        members,
        lost,
        again,
        ready: live,
        without,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{Bed, OWNER};
    use super::*;
    use crate::wire::{self, Rotate};
    use crag_core::record::Sealer;
    use crag_mls::{
        Client, DeliveryService, Error, GroupKeys, KeyPackages, News, OpenMls, ServerError,
    };
    use serde::{de::DeserializeOwned, Serialize};
    use std::cell::{Cell, RefCell};

    /// A device that believes everything, so that what is refused is refused by the
    /// server.
    struct Raw<'a> {
        bed: &'a Bed,
        token: &'a str,
        first: Cell<u32>,
        keys: OpenMls,
        ends: RefCell<Vec<Device>>,
        /// What the last request was refused with.
        status: Cell<u16>,
    }

    struct Anyone;

    impl AuthenticationService for Anyone {
        type Principal = ();

        fn validate(&self, _: &str, _: &Device) -> Result<(), String> {
            Ok(())
        }

        fn may(&self, _: &str, _: u64, _: &(), _: &Op) -> bool {
            true
        }

        fn reached(&self, _: &str) -> u64 {
            0
        }
    }

    impl<'a> Raw<'a> {
        fn new(bed: &'a Bed, label: &str, token: &'a str, sealer: &Sealer) -> Raw<'a> {
            let folder = bed.dir.join(format!("team of {label}"));
            Raw {
                bed,
                token,
                first: Cell::new(0),
                keys: OpenMls::open(&folder, label, sealer.signer()).unwrap(),
                ends: RefCell::default(),
                status: Cell::new(200),
            }
        }

        fn ana(bed: &'a Bed) -> Raw<'a> {
            Raw::new(bed, "laptop", OWNER, &bed.ana.sealer())
        }

        fn team(&self) -> String {
            said::name(&self.bed.ana.id.0, self.first.get())
        }

        /// Asks to be the first on a team whose keys begin at this number.
        fn starts(&self, first: u32) -> (u16, Value) {
            self.first.set(first);
            let _ = self.keys.create(&self.team());
            let print = self.keys.fingerprint(&self.team()).unwrap();
            let body = said::Start {
                core: self.bed.ana.id.0,
                first,
                member: self.keys.member(),
                fingerprint: print.try_into().unwrap(),
                before: None,
                put_back: false,
            };
            self.bed.post(said::START, self.token, &body)
        }

        fn client(&self) -> Client<'_, Raw<'a>, Anyone> {
            Client {
                keys: &self.keys,
                server: self,
                team: &Anyone,
            }
        }

        fn sync(&self) {
            self.client().sync(&self.team()).unwrap();
        }

        fn changes(&self, op: Op) -> Result<(), Error> {
            self.client().change(&self.team(), &op).map(|_| ())
        }

        /// Lets somebody in who left key packages.
        fn lets_in(&self, new: &Raw) {
            new.sync();
            self.changes(Op::Add(new.keys.member())).unwrap();
            new.sync();
        }

        fn ask<T: DeserializeOwned>(
            &self,
            path: &str,
            body: &impl Serialize,
        ) -> Result<T, ServerError> {
            let (status, said) = self.bed.post(path, self.token, body);
            self.status.set(status);
            match status {
                200 => Ok(serde_json::from_value(said)?),
                _ => Err(said["error"].as_str().unwrap_or_default().into()),
            }
        }

        fn fetches(&self, at: Option<u64>, lost: bool) -> said::Fetch {
            said::Fetch {
                core: self.bed.ana.id.0,
                first: self.first.get(),
                member: self.keys.member(),
                at,
                before: true,
                lost,
            }
        }

        fn posts(&self, commit: &Commit) -> said::Post {
            said::Post {
                core: self.bed.ana.id.0,
                first: self.first.get(),
                member: self.keys.member(),
                commit: commit.clone(),
                ends: self.ends.borrow().clone(),
            }
        }
    }

    impl DeliveryService for Raw<'_> {
        fn fetch(&self, _: &str, at: Option<u64>) -> Result<News, ServerError> {
            let fetched: Fetched = self.ask(said::FETCH, &self.fetches(at, false))?;
            Ok(fetched.news)
        }

        fn publish(&self, _: &str, packages: &KeyPackages) -> Result<(), ServerError> {
            let body = said::Publish {
                core: self.bed.ana.id.0,
                first: self.first.get(),
                member: self.keys.member(),
                packages: packages.clone(),
            };
            self.ask::<Value>(said::PUBLISH, &body).map(|_| ())
        }

        fn key_package(&self, _: &str, of: &Device) -> Result<Option<Vec<u8>>, ServerError> {
            let body = said::KeyPackage {
                core: self.bed.ana.id.0,
                first: self.first.get(),
                member: self.keys.member(),
                of: of.clone(),
            };
            Ok(self.ask::<Package>(said::KEY_PACKAGE, &body)?.package)
        }

        fn post(&self, _: &str, commit: &Commit) -> Result<Posted, ServerError> {
            self.ask(said::POST, &self.posts(commit))
        }
    }

    /// What [`Bed::rotate`] does: the core's next key, on a team that is made for the
    /// first one. `body` has what is passed on to those who stay.
    pub(in super::super) fn rotate(
        bed: &Bed,
        token: &str,
        epoch: u32,
        stay: &[&str],
        mut body: Rotate,
    ) -> (u16, Value) {
        if token != OWNER {
            return bed.post("/v2/rotate", token, &body);
        }
        let ana = Raw::ana(bed);
        if matches!(ana.keys.epoch(&ana.team()), Err(Error::NotAMember)) {
            assert_eq!(ana.starts(0), (200, json!({})));
        }
        let goes = |label: &String| !stay.contains(&label.as_str());
        let mut stmt = bed
            .db
            .prepare(
                "SELECT m.label, k.key FROM members m JOIN member_keys k USING (token_hash)
                  WHERE NOT m.owner AND m.revoked_at IS NULL ORDER BY m.label",
            )
            .unwrap();
        let members = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        let members = members.map(Result::unwrap).filter(|(label, _)| goes(label));
        let members = members.map(|(name, key): (String, [u8; 32])| Device {
            name,
            key: PublicKey::from_bytes(&key).unwrap(),
        });
        ana.ends.replace(members.collect());
        let mut removed: Vec<String> = ana.ends.borrow().iter().map(|m| m.name.clone()).collect();
        removed.dedup();

        if let Err(why) = ana.changes(Op::Renew(ana.keys.member())) {
            return (ana.status.get(), json!({ "error": why.to_string() }));
        }
        assert_eq!(bed.one("SELECT epoch FROM cores"), i64::from(epoch));
        let invites = "SELECT label FROM invites WHERE used_by IS NULL
                       UNION SELECT label FROM members WHERE reads AND revoked_at IS NULL
                       ORDER BY label";
        let mut stmt = bed.db.prepare(invites).unwrap();
        let invites = stmt.query_map([], |r| r.get(0)).unwrap();
        body.end = invites.map(Result::unwrap).filter(goes).collect();
        let (status, passed) = bed.post("/v2/rotate", OWNER, &body);
        assert_eq!(status, 200, "{passed}");
        let passed: wire::Rotated = serde_json::from_value(passed).unwrap();
        removed.extend(passed.removed);
        (200, json!({ "removed": removed }))
    }

    fn waits_for(bed: &Bed) -> Out {
        let (status, out) = bed.get(said::OUT, OWNER, &[]);
        assert_eq!(status, 200, "{out}");
        let out: Out = serde_json::from_value(out).unwrap();
        let stand = keys_of(bed, OWNER).team.unwrap();
        assert_eq!(stand.waits, !out.is_empty());
        out
    }

    fn keys_of(bed: &Bed, token: &str) -> wire::Keys {
        serde_json::from_value(bed.get("/v2/keys", token, &[]).1).unwrap()
    }

    fn without(out: &Out) -> Vec<(&str, Option<u32>)> {
        let without = out.without.iter();
        without.map(|w| (w.label.as_str(), w.has)).collect()
    }

    /// Whoever has this label leaves the company the core is for, and the account service
    /// says so.
    fn end(bed: &Bed, label: &str) {
        super::super::leaves(&bed.url, &bed.db, label);
    }

    #[test]
    fn only_the_owner_makes_the_team_and_never_with_a_number_there_was() {
        let bed = Bed::new("team-start");
        let ben = bed.member("ben", 2);
        let (ana, bens) = (Raw::ana(&bed), Raw::new(&bed, "ben", "ben", &ben));
        assert_eq!(keys_of(&bed, OWNER).team, None);
        assert_eq!(bens.starts(0).0, 403);
        bens.keys.forget(&bens.team()).unwrap();
        // With a key of somebody else, or one nobody registered.
        for sealer in [&ben, &bed.key(9)] {
            let stolen = Raw::new(&bed, "laptop with another key", OWNER, sealer);
            assert_eq!(stolen.starts(0).0, 403);
        }
        let renamed = Raw::new(&bed, "Sarah", OWNER, &bed.ana.sealer());
        assert_eq!(renamed.starts(0).0, 403, "that is not what ana is called");

        for _ in 0..2 {
            assert_eq!(
                ana.starts(0),
                (200, json!({})),
                "also when the answer is lost"
            );
        }
        let stand = |first, waits| {
            let (is_held, has_no_owner) = (false, false);
            Some(Stand {
                first,
                waits,
                is_held,
                has_no_owner,
            })
        };
        assert_eq!(keys_of(&bed, OWNER).team, stand(0, true));
        assert_eq!(keys_of(&bed, "ben").team, stand(0, false));
        ana.changes(Op::Renew(ana.keys.member())).unwrap();
        assert_eq!(keys_of(&bed, "ben").epoch, 1);
        let refused = ana.starts(1);
        assert_eq!(refused.0, 409);
        assert_eq!(
            refused.1["error"], "the key of acme/backend is number 1",
            "somebody has a key 1 that is another"
        );

        // Made again after all there were, it has everybody to let in once more. What
        // they left for that is still here.
        ana.first.set(0);
        ana.lets_in(&bens);
        assert_eq!(ana.starts(7).0, 200);
        assert_eq!(keys_of(&bed, "ben").team, stand(7, false));
        assert_eq!(keys_of(&bed, "ben").epoch, 7);
        let late = bens.client().sync(&bens.team());
        assert!(matches!(late, Err(Error::Server(_))));
        assert_eq!(bens.status.get(), 409, "he asks about the team before");
        bens.first.set(7);
        ana.changes(Op::Add(bens.keys.member())).unwrap();
        bens.sync();
        assert_eq!(bens.keys.epoch(&bens.team()).unwrap(), 1);
        assert_eq!(bed.one("SELECT epoch FROM cores"), 8);
        bed.assert_counted();
        let log = bed.log();
        assert_eq!(
            &log[log.len() - 2..],
            ["laptop: key changed 7", "laptop: key changed 8"]
        );
    }

    /// The server passes on what it cannot read, and takes entries under the newest key
    /// alone.
    #[test]
    fn whoever_is_let_in_gets_the_keys_from_the_team_and_no_more_from_the_server() {
        let bed = Bed::new("team-in");
        let [ben, cleo] = [("ben", 2), ("cleo", 3)].map(|(label, seed)| bed.member(label, seed));
        assert_eq!(bed.invite("dan", "invite dan", 1).0, 200);
        let (ana, bens) = (Raw::ana(&bed), Raw::new(&bed, "ben", "ben", &ben));
        assert_eq!(ana.starts(0).0, 200);
        assert_eq!(without(&waits_for(&bed)), [("laptop", None)]);
        assert!(matches!(
            ana.changes(Op::Add(bens.keys.member())),
            Err(Error::NoKeyPackage)
        ));
        bens.sync();
        assert_eq!(waits_for(&bed).ready, [bens.keys.member()]);
        let sealed = bed.ana.sealed(0, 0);
        assert_eq!(bed.push(OWNER, &bed.ana.sealer(), &sealed).0, 200);

        ana.lets_in(&bens);
        let out = waits_for(&bed);
        assert_eq!(out.ready, []);
        let lack = [("cleo", Some(0)), ("dan", Some(0)), ("laptop", None)];
        assert_eq!(without(&out), lack);
        assert_eq!(keys_of(&bed, "ben").envelopes.len(), 0);
        assert_eq!(keys_of(&bed, "cleo").envelopes.len(), 1);
        bed.ana.note("Prices include tax.");
        let late = bed.push(OWNER, &bed.ana.sealer(), &bed.ana.sealed(2, 0));
        assert_eq!(late.0, 409);
        let sealed = bed.ana.sealed(2, 1);
        assert_eq!(bed.push(OWNER, &bed.ana.sealer(), &sealed).0, 200);
        assert_eq!(bed.push("cleo", &cleo, &[]).0, 200);

        // Passing the key on leaves none for somebody who is on the team.
        let given = |label: &str| wire::ForMember {
            label: label.into(),
            epoch: 1,
            key: vec![1; 60],
        };
        let body = Rotate {
            core: bed.ana.id.0,
            envelopes: ["ben", "cleo", "dan", "laptop"].map(given).into(),
            end: vec![],
        };
        assert_eq!(bed.post("/v2/rotate", OWNER, &body).0, 200);
        assert_eq!(keys_of(&bed, "ben").envelopes.len(), 0);
        assert!(waits_for(&bed).is_empty());
        bed.assert_counted();

        for epoch in 0..=1 {
            let key = ana.keys.core_key(&ana.team(), epoch).unwrap();
            assert_eq!(
                bens.keys.core_key(&ana.team(), epoch).unwrap().expose(),
                key.expose()
            );
            assert!(!bed.has_on_disk(key.expose()));
        }
        bed.db
            .execute("UPDATE cores SET quota_bytes = 0", [])
            .unwrap();
        let gone = json!({ "core": bed.ana.id.to_string() });
        assert_eq!(bed.post("/v2/cores/delete", OWNER, &gone).0, 200);
        for table in [
            "mls_commits",
            "mls_key_packages",
            "team_cores",
            "team_out",
            "team_lost",
        ] {
            assert_eq!(
                bed.one(&format!("SELECT COUNT(*) FROM {table}")),
                0,
                "{table}"
            );
        }
    }

    #[test]
    fn a_member_who_is_no_owner_changes_nothing() {
        let bed = Bed::new("team-may");
        let [ben, cleo] = [("ben", 2), ("cleo", 3)].map(|(label, seed)| bed.member(label, seed));
        let bens = Raw::new(&bed, "ben", "ben", &ben);
        let cleos = Raw::new(&bed, "cleo", "cleo", &cleo);
        let ana = Raw::ana(&bed);
        assert_eq!(ana.starts(0).0, 200);
        ana.lets_in(&bens);
        cleos.sync();
        for op in [
            Op::Add(cleos.keys.member()),
            Op::Remove(ana.keys.member()),
            Op::Renew(bens.keys.member()),
        ] {
            assert!(matches!(bens.changes(op), Err(Error::Server(_))));
            assert_eq!(bens.status.get(), 403);
            let team = bens.team();
            if let Some(commit) = bens.keys.pending(&team).unwrap() {
                bens.keys.discard(&team, &commit).unwrap();
            }
        }
        assert_eq!(bed.get(said::OUT, "ben", &[]).0, 403);
        assert_eq!(bed.one("SELECT epoch FROM cores"), 1);

        // Nobody speaks for another, or in another's name.
        let theirs = said::Fetch {
            member: ana.keys.member(),
            ..bens.fetches(None, false)
        };
        assert_eq!(bed.post(said::FETCH, "ben", &theirs).0, 403);
        let renamed = Device {
            name: "laptop".into(),
            ..bens.keys.member()
        };
        let theirs = said::Fetch {
            member: renamed,
            ..bens.fetches(None, false)
        };
        assert_eq!(bed.post(said::FETCH, "ben", &theirs).0, 403);
        let elsewhere = said::Fetch {
            core: [9; 32],
            ..bens.fetches(None, false)
        };
        assert_eq!(bed.post(said::FETCH, "ben", &elsewhere).0, 401);
        for token in ["", "invite ben", "somebody"] {
            assert_eq!(
                bed.post(said::FETCH, token, &bens.fetches(None, false)).0,
                401
            );
        }
        // Whoever is not on the team is told nothing of it.
        let news = cleos.fetch("", None).unwrap();
        assert_eq!((news.epoch, news.commits.len()), (None, 0));
        let large = vec![b' '; said::PUBLISH_MAX + 1];
        assert_eq!(bed.send(said::PUBLISH, "ben", &ben, &large).0, 413);
    }

    #[test]
    fn a_seat_that_ends_with_a_change_is_out_from_that_moment() {
        let bed = Bed::new("team-out");
        let [ben, cleo] = [("ben", 2), ("cleo", 3)].map(|(label, seed)| bed.member(label, seed));
        let bens = Raw::new(&bed, "ben", "ben", &ben);
        let cleos = Raw::new(&bed, "cleo", "cleo", &cleo);
        let ana = Raw::ana(&bed);
        assert_eq!(ana.starts(0).0, 200);
        ana.lets_in(&bens);
        cleos.sync();

        // Ben's machine is let in with another key first: taking the old one out is not
        // the end of him.
        let anew = bed.key(4);
        bed.registers("ben", &anew);
        let bens_new = Raw::new(&bed, "ben again", "ben", &anew);
        assert_eq!(
            bed.post(said::FETCH, "ben", &bens_new.fetches(None, false))
                .0,
            403
        );
        ana.changes(Op::Remove(bens.keys.member())).unwrap();
        assert_eq!(bed.get("/v2/keys", "ben", &[]).0, 200);
        ana.lets_in(&bens);

        let removes = Op::Remove(bens.keys.member());
        ana.ends
            .replace(vec![bens.keys.member(), ana.keys.member()]);
        // The change is made while the answer is lost, and asked for again.
        let team = ana.team();
        let at = ana.keys.epoch(&team).unwrap();
        let commit = ana.keys.remove_member(&team, at, removes.member()).unwrap();
        for _ in 0..2 {
            assert_eq!(ana.post(&team, &commit).unwrap(), Posted::Accepted);
        }
        assert_eq!(bed.get("/v2/keys", "ben", &[]).0, 401);
        assert_eq!(
            bed.get("/v2/keys", OWNER, &[]).0,
            200,
            "never the owner itself"
        );
        assert_eq!(bed.push("ben", &ben, &[]).0, 401);
        let removed = |log: &[String]| log.iter().filter(|l| l.contains("removed ben")).count();
        assert_eq!(removed(&bed.log()), 1);
        ana.sync();
        assert_eq!(waits_for(&bed).members, []);

        // The label goes to somebody else, and the old answers change nothing for them.
        assert_eq!(bed.invite("ben", "invite 2", 4).0, 200);
        let number = bed.one("SELECT epoch FROM cores");
        assert_eq!(ana.post(&team, &commit).unwrap(), Posted::Accepted);
        assert_eq!(bed.one("SELECT epoch FROM cores"), number);
        assert_eq!(bed.join("invite 2", "ben 2", &bed.key(5)).0, 200);
        assert_eq!(keys_of(&bed, "ben 2").envelopes.len(), 4);
        let left = "SELECT COUNT(*) FROM mls_key_packages WHERE name = 'ben'";
        assert_eq!(bed.one(left), 0);
        bed.assert_counted();
    }

    /// A person's second computer owns the core too, and the one that made it is lost.
    #[test]
    fn another_owner_ends_the_one_that_made_the_core_and_never_itself() {
        let bed = Bed::new("team-owners");
        let desktop = bed.member("desktop", 2);
        let own = "UPDATE members SET owner = 1 WHERE label = 'desktop'";
        assert_eq!(bed.db.execute(own, []).unwrap(), 1);
        let desktops = Raw::new(&bed, "desktop", "desktop", &desktop);
        let ana = Raw::ana(&bed);
        assert_eq!(ana.starts(0).0, 200);
        let left = "SELECT COUNT(*) FROM key_envelopes WHERE label = 'desktop'";
        assert_eq!(bed.one(left), 1);
        ana.lets_in(&desktops);
        assert_eq!(bed.one(left), 0, "it was wrapped for an invite");

        // Each owner is asked to leave the new key for itself, and not for the other.
        let asked = |token: &str| {
            let out: Out = serde_json::from_value(bed.get(said::OUT, token, &[]).1).unwrap();
            let without = out.without.into_iter();
            without.map(|w| (w.label, w.has)).collect::<Vec<_>>()
        };
        assert_eq!(asked("desktop"), [("desktop".into(), None)]);
        assert_eq!(asked(OWNER), [("laptop".into(), None)]);

        let (laptop, itself) = (ana.keys.member(), desktops.keys.member());
        desktops.ends.replace(vec![itself, laptop.clone()]);
        desktops.changes(Op::Remove(laptop)).unwrap();
        assert_eq!(bed.get("/v2/keys", OWNER, &[]).0, 401);
        assert_eq!(bed.get("/v2/keys", "desktop", &[]).0, 200);
        assert_eq!(on_it(&bed.db, 1, &bed.ana.id.0).ok().unwrap().len(), 1);
    }

    /// The account service took somebody out of their company.
    #[test]
    fn whom_the_server_ended_is_told_to_the_owner_until_the_core_has_another_key() {
        let bed = Bed::new("team-ended");
        let [ben, cleo] = [("ben", 2), ("cleo", 3)].map(|(label, seed)| bed.member(label, seed));
        let bens = Raw::new(&bed, "ben", "ben", &ben);
        let cleos = Raw::new(&bed, "cleo", "cleo", &cleo);
        let ana = Raw::ana(&bed);
        end(&bed, "cleo");
        assert_eq!(ana.starts(0).0, 200);
        assert_eq!(waits_for(&bed).members, [], "she was never on this team");
        assert_eq!(bed.invite("cleo", "invite 2", 1).0, 200);
        assert_eq!(
            bed.join("invite 2", "cleo", &cleo).0,
            409,
            "her token has ended"
        );
        let cleos_token = "cleo is back";
        assert_eq!(bed.join("invite 2", cleos_token, &cleo).0, 200);
        let cleos = Raw {
            token: cleos_token,
            ..cleos
        };
        ana.lets_in(&bens);
        cleos.sync();

        // One is on the team, and the other was about to be let in.
        let team = ana.team();
        let package = ana
            .key_package(&team, &cleos.keys.member())
            .unwrap()
            .unwrap();
        let at = ana.keys.epoch(&team).unwrap();
        let commit = ana
            .keys
            .add_member(&team, at, &cleos.keys.member(), &package);
        let commit = commit.unwrap();
        end(&bed, "ben");
        end(&bed, "cleo");
        let out = waits_for(&bed);
        assert_eq!(out.members, [bens.keys.member(), cleos.keys.member()]);
        assert_eq!(out.ready, [], "what she left is gone");
        let late = ana.post(&team, &commit).unwrap();
        assert!(matches!(late, Posted::Refused { .. }), "{late:?}");
        ana.keys.discard(&team, &commit).unwrap();
        ana.keys.give_up(&team, &commit.op).unwrap();
        assert_eq!(bed.get("/v2/keys", "ben", &[]).0, 401);

        ana.ends.replace(vec![bens.keys.member()]);
        ana.changes(Op::Remove(bens.keys.member())).unwrap();
        assert_eq!(waits_for(&bed).members, [cleos.keys.member()]);
        ana.ends.replace(vec![cleos.keys.member()]);
        ana.changes(Op::Renew(ana.keys.member())).unwrap();
        assert_eq!(waits_for(&bed).members, []);
    }

    /// Whoever cannot go on is taken out and let in again, which costs everybody two
    /// keys. So it is heard once a day.
    #[test]
    fn who_is_lost_is_told_to_the_owner_and_not_without_end() {
        let bed = Bed::new("team-lost");
        let bens = Raw::new(&bed, "ben", "ben", &bed.member("ben", 2));
        let ana = Raw::ana(&bed);
        assert_eq!(ana.starts(0).0, 200);
        let says = || bens.ask::<Fetched>(said::FETCH, &bens.fetches(None, true));
        bens.sync();
        says().unwrap();
        assert_eq!(waits_for(&bed).lost, [], "he is not on the team");
        ana.lets_in(&bens);
        for _ in 0..2 {
            says().unwrap();
            assert_eq!(waits_for(&bed).lost, [bens.keys.member()]);
        }
        let again = || {
            ana.changes(Op::Remove(bens.keys.member())).unwrap();
            assert_eq!(waits_for(&bed).lost, []);
            assert_eq!(waits_for(&bed).ready, [bens.keys.member()]);
            ana.changes(Op::Add(bens.keys.member())).unwrap();
            assert_eq!(bed.get("/v2/keys", "ben", &[]).0, 200);
        };
        again();
        assert_eq!(waits_for(&bed).again.len(), 0);
        let heard = says().unwrap().heard_at.unwrap();
        assert_eq!(waits_for(&bed).lost, []);
        let later = waits_for(&bed).again;
        assert_eq!((later[0].label.as_str(), later[0].at), ("ben", heard));
        // It is not forgotten: once it is time the owner hears it, and nobody has to say
        // it a second time.
        let sql = "UPDATE team_lost SET at = at - ?1";
        bed.db.execute(sql, [LOST_AGAIN]).unwrap();
        assert_eq!(waits_for(&bed).lost, [bens.keys.member()]);
        says().unwrap();
        assert_eq!(waits_for(&bed).lost, [bens.keys.member()]);
        again();
    }
}
