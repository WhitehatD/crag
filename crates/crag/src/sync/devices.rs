//! The computers of one person, in every shared core at once: letting another one in,
//! saying that two are one person's, taking out one that is lost.
//!
//! Each computer has a key and a seat of its own, and none ever sees the key of another.
//! What makes them one person's is that each says so of the other, signed, where every
//! copy of the core can check it ([`crag_core::record::identity`]). In the cores this one
//! owns the other is an owner too, so that losing one of them locks nobody out.

use super::{floor_of, public_log, Invite, Joined, Remote};
use super::{identity as server, keep_key, keys_of, owned, raise_floor, random, remotes, secret};
use crate::wire::as_hex;
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::cores;
use crag_core::record::{self, identity, Install};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::{base64url, hex, unbase64url};
use crag_record::Id;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What lets another computer of the same person in: an invite to each core.
#[derive(Serialize, Deserialize)]
struct Line {
    /// What the person is called on the computer that made this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    person: Option<String>,
    cores: Vec<OneCore>,
}

#[derive(Serialize, Deserialize)]
struct OneCore {
    invite: String,
    /// The key of the computer that made this, for the other to say whose it is.
    #[serde(with = "as_hex")]
    key: [u8; 32],
    /// What an owner has of every member: the secret the core's next key is wrapped with
    /// for them. An owner without it would lock them out by changing the key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    members: BTreeMap<String, String>,
}

const PREFIX: &str = "crag-device:";

/// What of a command worked in which core, and what did not, with the reason.
pub type Each<T> = Vec<(String, Result<T>)>;

/// A line to pass on.
pub struct Added {
    pub line: String,
    pub expires_at: String,
    /// The cores it lets the other computer into.
    pub cores: Vec<String>,
    /// Those it does not, each with the reason.
    pub not: Vec<(String, String)>,
}

fn ready(conn: &Connection) -> Result<Vec<Remote>> {
    let ready: Vec<Remote> = remotes(conn)?
        .into_iter()
        .filter(Remote::is_ready)
        .collect();
    ensure!(
        !ready.is_empty(),
        "this computer shares no core yet: `crag core share <owner/name>` shares one"
    );
    Ok(ready)
}

/// Opens every core this computer owns to another one of the same person, called
/// `label`. Run again it goes on where it was cut short.
pub fn add(conn: &Connection, install: &Install, label: &str) -> Result<Added> {
    let label = cores::label(label)?;
    let mut line = Line {
        person: identity::person(conn, install)?,
        cores: Vec::new(),
    };
    let mut added = Added {
        line: String::new(),
        expires_at: String::new(),
        cores: Vec::new(),
        not: Vec::new(),
    };
    for r in ready(conn)? {
        if !r.is_owner {
            let why = format!(
                "somebody else owns it. Ask them to invite {label}. Then run `crag device same \
                 {label}` here, and `crag device same {}` there",
                r.label
            );
            added.not.push((r.name, why));
            continue;
        }
        match open(conn, install, &r, &label) {
            Ok((core, expires_at)) => {
                line.cores.push(core);
                added.cores.push(r.name);
                added.expires_at = expires_at;
            }
            Err(why) => added.not.push((r.name, format!("{why:#}"))),
        }
    }
    if line.cores.is_empty() {
        let why = added.not.iter().map(|(name, why)| format!("{name}: {why}"));
        bail!(why.collect::<Vec<_>>().join("\n"));
    }
    let text = serde_json::to_vec(&line)?;
    added.line = format!("{PREFIX}{}", base64url(&text));
    Ok(added)
}

fn open(
    conn: &Connection,
    install: &Install,
    r: &Remote,
    label: &str,
) -> Result<(OneCore, String)> {
    let key = r.key.context("the core was not shared to the end")?;
    let invite = begun(conn, r, label)?;
    let theirs = *SigningKey::from_seed(&invite.seed)?
        .verifying_key()
        .as_bytes();
    // Said before the seat is made, and sent with it.
    identity::same_person(conn, &r.id, &theirs)?;
    identity::let_in_owner(conn, install, r.core, &theirs, label)?;
    // Unless `crag core invite` began with this one and gave it a writer's.
    ensure!(
        identity::is_owners(conn, r.core, &theirs)?,
        "an invite for {label} was cut short: give another name, or run `crag core invite {}          --label {label}` again",
        r.name
    );
    let invited = super::invite(conn, install, r.core, label)?;
    server::co_owner(r, label)?;
    let mut stmt =
        conn.prepare("SELECT label, secret FROM core_members WHERE core = ?1 AND label != ?2")?;
    let members = stmt.query_map(params![r.core, label], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut members: BTreeMap<String, String> = members.collect::<rusqlite::Result<_>>()?;
    members.insert(r.label.clone(), hex(&r.member));
    let core = OneCore {
        invite: invited.line,
        key,
        members,
    };
    Ok((core, invited.expires_at))
}

/// The invite that is about to be given out. It is stored first, as [`super::invite`]
/// does, which then goes on with this one: its key has to have an owner's seat before
/// anybody gives it a writer's.
fn begun(conn: &Connection, r: &Remote, label: &str) -> Result<Invite> {
    let line: Option<Option<String>> = conn
        .query_row(
            "SELECT invite FROM core_members WHERE core = ?1 AND label = ?2",
            params![r.core, label],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(line) = line.flatten() {
        return Invite::read(&line);
    }
    ensure!(
        !has_seat(conn, r.core, label)?,
        "{label} is in it already: give another name, or run `crag device remove {label}` first"
    );
    let last = keys_of(conn, r.core)?.keys().last().copied();
    let invite = Invite {
        url: r.url.clone(),
        core: r.name.clone(),
        id: r.id.0,
        token: crate::auth::new_token()?,
        label: label.into(),
        member: random()?,
        seed: random()?,
        epoch: last.unwrap_or(0),
        list: public_log::about(conn, r)?,
    };
    conn.execute(
        "INSERT INTO core_members (core, label, secret, invite) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (core, label) DO UPDATE SET secret = excluded.secret, invite = excluded.invite",
        params![r.core, label, hex(&invite.member), invite.to_line()?],
    )?;
    Ok(invite)
}

/// Refuses to go on with an invite that [`add`] began as one for somebody else. It has an
/// owner's seat, which is for another computer of the owner alone.
pub fn not_begun(conn: &Connection, core: i64, label: &str) -> Result<()> {
    let line: Option<Option<String>> = conn
        .query_row(
            "SELECT invite FROM core_members WHERE core = ?1 AND label = ?2",
            params![core, cores::label(label)?],
            |r| r.get(0),
        )
        .optional()?;
    let Some(line) = line.flatten() else {
        return Ok(());
    };
    let key = SigningKey::from_seed(&Invite::read(&line)?.seed)?;
    ensure!(
        !identity::is_owners(conn, core, key.verifying_key().as_bytes())?,
        "`crag device add {label}` was cut short, and {label} would own the core: run it again,          or give another label"
    );
    Ok(())
}

/// Whether somebody called this has a seat in a core that was not ended.
fn has_seat(conn: &Connection, core: i64, label: &str) -> Result<bool> {
    let sql = "SELECT 1 FROM record_seats WHERE core = ?1 AND label = ?2 AND cut = 0";
    Ok(conn.prepare(sql)?.exists(params![core, label])?)
}

/// Whether that is whoever made the core. Nobody can take their seat.
fn made_it(conn: &Connection, core: i64, label: &str) -> Result<bool> {
    let sql = "SELECT 1 FROM record_seats s JOIN record_entries e ON e.n = s.n
                WHERE s.core = ?1 AND s.label = ?2 AND s.cut = 0 AND e.kind = 0";
    Ok(conn.prepare(sql)?.exists(params![core, label])?)
}

/// Joins every core a line names, as another computer of the person who made it. Run
/// again with the same line it goes on where it was cut short.
pub fn join(conn: &Connection, install: &Install, line: &str) -> Result<Each<Joined>> {
    let text = line.trim().strip_prefix(PREFIX);
    let text = text.context("that is not a line of `crag device add`")?;
    // What is wrong with it is not said: it is made of secrets.
    let text = unbase64url(text).ok();
    let line = text.and_then(|text| serde_json::from_slice::<Line>(&text).ok());
    let line = line.context("the line is damaged: copy all of it")?;
    if let (Some(name), None) = (&line.person, identity::person(conn, install)?) {
        identity::call_me(conn, Some(name))?;
    }
    let mut each = Vec::new();
    for core in &line.cores {
        let invite = Invite::read(&core.invite)?;
        each.push((invite.core.clone(), join_one(conn, install, core, &invite)));
    }
    Ok(each)
}

fn join_one(
    conn: &Connection,
    install: &Install,
    core: &OneCore,
    invite: &Invite,
) -> Result<Joined> {
    let id = Id(invite.id);
    // Said before the seat is taken: it is in the first thing this computer signs there.
    identity::same_person(conn, &id, &core.key)?;
    let owner = |conn: &Connection, is_owner: bool| {
        let sql = "UPDATE core_remotes SET owner = ?2
                    WHERE core = (SELECT n FROM cores WHERE id = ?1) AND owner != ?2";
        conn.execute(sql, params![id.0, is_owner])
    };
    // One that was taken out was an owner, and does not come back as one by itself.
    let n = cores::with_id(conn, &id)?;
    let is_maker = n.is_some_and(|n| record::maker(conn, install, n).is_ok());
    let was_owner = !is_maker && owner(conn, false)? > 0;
    let joined = match super::join(conn, install, &core.invite) {
        Ok(joined) => joined,
        Err(why) => {
            if was_owner {
                owner(conn, true)?;
            }
            return Err(why);
        }
    };
    let change = record::begin(conn)?;
    owner(&change, true)?;
    for (label, member) in &core.members {
        secret(member)?;
        change.execute(
            "INSERT OR IGNORE INTO core_members (core, label, secret)
             SELECT n, ?2, ?3 FROM cores WHERE id = ?1",
            params![id.0, label, member],
        )?;
    }
    change.commit()?;
    Ok(joined)
}

/// Says in every shared core that the computer called `label` there is another one of
/// the same person. It counts once that one says the same of this one. Gives the cores
/// where somebody has that name.
pub fn same(conn: &Connection, install: &Install, label: &str) -> Result<Each<()>> {
    let label = cores::label(label)?;
    let mut each = Vec::new();
    for r in ready(conn)? {
        // The other one can have joined since this one last heard of the core.
        let heard = super::sync(conn, install, r.core);
        if identity::same_person_as(conn, install, r.core, &label)? {
            let said = heard.and_then(|_| super::sync(conn, install, r.core));
            each.push((r.name, said.map(drop)));
        }
    }
    ensure!(
        !each.is_empty(),
        "no other computer is called {label} in a core of this one: `crag device list` shows them"
    );
    Ok(each)
}

/// Takes the computer called `label` out of every core this one owns. Each gets a new
/// key that it does not receive, and its server knows it no more. Gives for each whoever
/// else that ended, as [`super::remove_member`] does.
pub fn remove(conn: &Connection, install: &Install, label: &str) -> Result<Each<Vec<String>>> {
    let label = cores::label(label)?;
    let mut each = Vec::new();
    for r in ready(conn)? {
        if r.label == label {
            let why = format!("{label} is this computer: do that on another one of yours");
            each.push((r.name, Err(anyhow!(why))));
            continue;
        }
        if !has_seat(conn, r.core, &label)? {
            continue;
        }
        let done = match r.is_owner {
            true if made_it(conn, r.core, &label)? => turn_out(conn, install, r.core, &label),
            true => super::remove_member(conn, install, r.core, &label, &[]),
            false => Err(anyhow!("somebody else owns it: ask them to remove {label}")),
        };
        each.push((r.name, done));
    }
    ensure!(
        !each.is_empty(),
        "no computer is called {label} in a core of this one: `crag device list` shows them"
    );
    Ok(each)
}

/// Turns the computer out that made a core. Nobody can end its seat in the record, so
/// what it signs still counts for whoever gets it. Nobody does: the server does not know
/// it any more, and everything from now on is under a key it never had.
fn turn_out(conn: &Connection, install: &Install, core: i64, label: &str) -> Result<Vec<String>> {
    let r = owned(conn, core)?;
    super::sync(conn, install, core)?;
    let change = record::begin(conn)?;
    let newest = keys_of(&change, core)?.keys().last().copied().unwrap_or(0);
    let next = newest.max(floor_of(&change, core)?).checked_add(1);
    let next = next.context("the core has had every key it can have")?;
    change.execute(
        "DELETE FROM core_members WHERE core = ?1 AND label = ?2",
        params![core, label],
    )?;
    keep_key(&change, core, next, &random()?)?;
    raise_floor(&change, core, next)?;
    change.commit()?;
    let done = super::sync(conn, install, core);
    let mut done = done.with_context(|| {
        format!(
            "{} does not know yet that {label} is out: sync again",
            r.url
        )
    })?;
    done.ended.retain(|ended| ended != label);
    Ok(done.ended)
}

/// Gives this ledger a new key in every core, and tells the servers. What failed is what
/// a server was not told yet: the next sync does.
pub fn new_key(conn: &Connection, install: &Install) -> Result<(identity::NewKey, Each<()>)> {
    let done = identity::new_key(conn, install)?;
    let ready = remotes(conn)?.into_iter().filter(Remote::is_ready);
    let told = ready.map(|r| {
        let told = super::sync(conn, install, r.core).map(drop);
        (r.name, told)
    });
    Ok((done, told.collect()))
}

/// What the server of a core made of this computer the last time, when it could not say
/// whose it is.
pub fn trouble(conn: &Connection, r: &Remote) -> Result<Option<String>> {
    let last = identity::sign_in_of(conn, r.core, &r.url)?;
    Ok(last.and_then(|last| last.why))
}

#[cfg(test)]
mod tests;
