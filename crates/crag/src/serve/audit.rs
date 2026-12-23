//! Who did what in a core and when, in a form a company's security tools read, and
//! what a legal hold keeps from being destroyed (crag-audit). Never the words of a
//! note: this server has none.
//!
//! `GET /v1/audit?core=&org=&cursor=&limit=` is the feed: one event a line, oldest
//! first, in the Open Cybersecurity Schema Framework, at most 1,000. The `Link` header
//! says where to read on, also when there is nothing new. A core's owner reads that
//! core, and the admin the whole server, one core or one organization. An event says
//! from which of the core's computers it came, and whose that is by the name the account
//! service has for them. This server keeps no network addresses.
//!
//! It is the one log there is. What `GET /v2/events` gives a core's owner is made from it, so
//! what is deleted here is gone from there as well.
//!
//! A legal hold is placed by the admin: `POST /v1/admin/holds { core, on, reason, by }`,
//! `GET /v1/admin/holds?core=`, `POST /v1/admin/holds/release { id, by }`. While one is
//! on a core nothing it may be about is destroyed here, whoever asks.

use super::{
    account, bad, begin, failed, id_of, log, refuse, wire, Answer, By, Caller, CoreRef, Did,
    Member, Server, Told, Who,
};
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use crag_audit::{page, Action, Actor, Cursor, Entry, Event, Hold, Policy, Reader, Refused, Scope};
use crag_core::store::stamp;
use crag_crypto::encoding::hex;
use crag_crypto::PublicKey;
use crag_principal::{server::Grant, Kind, Vouch};
use crag_record::{signed_by, Id};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// The feed.
pub(super) const FEED: &str = "/v1/audit";
/// The most events in one answer.
const EVENTS_MAX: usize = 1000;
/// What an event takes in an answer, for the memory of it.
const EVENT: usize = 1500;
/// The most refusals of one caller that are written down in a minute. All callers that
/// this server does not know are one.
const REFUSALS_MAX: u32 = 10;
const MINUTE: Duration = Duration::from_secs(60);
/// How long an event is kept.
const KEPT: u64 = 2 * 365 * 86_400_000;
const DAY: Duration = Duration::from_secs(86_400);

/// What was refused and is not written down yet. Whoever is refused does not wait for
/// the database.
#[derive(Default)]
pub(super) struct Audit {
    refusals: Mutex<Refusals>,
    came: Notify,
    /// Who was last told that a hold keeps something, by the hash of their token: when,
    /// and how many entries they asked for.
    held: Mutex<HashMap<[u8; 32], (Instant, usize)>>,
}

#[derive(Default)]
struct Refusals {
    since: Option<Instant>,
    /// By the hash of each token. `None` is everybody this server does not know.
    counted: HashMap<Option<[u8; 32]>, u32>,
    waiting: Vec<Refusal>,
}

struct Refusal {
    at: u64,
    /// The member who asked, or an actor when it was none.
    by: std::result::Result<Member, Actor>,
    what: Action,
    why: String,
}

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "-- `event` is a crag_audit::Event as JSON, `at` its time in milliseconds,
         -- `core_id` the id of its core in hex and `org` whose that is: NULL for what is
         -- about none. A core's rows outlive it.
         CREATE TABLE IF NOT EXISTS audit (
             id      INTEGER PRIMARY KEY AUTOINCREMENT,
             at      INTEGER NOT NULL,
             core_id TEXT,
             org     TEXT,
             event   TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_audit_core ON audit (core_id, id);
         CREATE INDEX IF NOT EXISTS idx_audit_org ON audit (org, id);
         -- `hold` is a crag_audit::Hold as JSON.
         CREATE TABLE IF NOT EXISTS holds (
             id      INTEGER PRIMARY KEY AUTOINCREMENT,
             core_id TEXT NOT NULL,
             hold    TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_holds_core ON holds (core_id);
         -- What an owner reads was a log of its own once, which nothing ever deleted.
         DROP TABLE IF EXISTS events;",
    )
}

/// The calls of this part.
pub(super) fn routes() -> Router<Server> {
    Router::new()
        .route(FEED, get(feed))
        .route("/v1/admin/holds", post(place_hold).get(list_holds))
        .route("/v1/admin/holds/release", post(release_hold))
}

fn now() -> u64 {
    stamp::now_micros() / 1000
}

// --- Writing an event

/// Who did it, as the feed names them.
pub(super) fn actor(by: By) -> Actor {
    match by {
        By::Admin(_) => Actor::Admin,
        By::Member(member) => match &member.acting {
            Some(acting) => Actor::Granted {
                label: Some(member.label.clone()),
                chain: acting.chain.clone(),
            },
            None => Actor::Member {
                label: member.label.clone(),
                key: None,
                account: None,
                login: None,
            },
        },
    }
}

/// The same with what this server knows of a member besides its label: the key it signs
/// with, and the account behind it.
fn known(db: &Connection, by: By) -> Answer<Actor> {
    let mut actor = actor(by);
    if let (Actor::Member { key, account, .. }, By::Member(member)) = (&mut actor, by) {
        let sql = "SELECT key FROM member_keys WHERE token_hash = ?1
                    ORDER BY added_at DESC, k DESC LIMIT 1";
        let of: Option<[u8; 32]> = db
            .prepare_cached(sql)?
            .query_row([member.who.token], |r| r.get(0))
            .optional()?;
        *key = of.and_then(|key| PublicKey::from_bytes(&key).ok());
        *account = account::of(db, &member.who.token)?;
    }
    Ok(actor)
}

/// Writes one event. What it says happened in the same transaction, or did not happen.
pub(super) fn write(
    db: &Connection,
    core: Option<CoreRef>,
    org: Option<&str>,
    by: Actor,
    what: Action,
    refused: Option<Refused>,
) -> Answer<()> {
    record(db, core, org, now(), by, vec![], what, refused)
}

#[allow(clippy::too_many_arguments)] // The columns of one row.
fn record(
    db: &Connection,
    core: Option<CoreRef>,
    org: Option<&str>,
    at: u64,
    by: Actor,
    policies: Vec<String>,
    what: Action,
    refused: Option<Refused>,
) -> Answer<()> {
    let event = Event {
        at,
        core: core.map(|core| core.name.into()),
        by,
        from: None,
        what,
        policies,
        refused,
    };
    db.prepare_cached("INSERT INTO audit (at, core_id, org, event) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![
            at as i64,
            core.map(|core| hex(core.id)),
            org,
            serde_json::to_string(&event).map_err(failed)?
        ])?;
    Ok(())
}

fn policies(by: By) -> Vec<String> {
    match by {
        By::Member(Member {
            acting: Some(acting),
            ..
        }) => acting.policies.clone(),
        _ => vec![],
    }
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    let label = |label: &str| label.to_string();
    let what = match &told.did {
        Did::Made { grant, .. } => Action::CoreCreate {
            account: grant.map(|grant| grant.account.clone()),
        },
        Did::Invited { label: member } => Action::MemberAdd {
            member: label(member),
            reads: false,
        },
        Did::ReadKey { label: member } => Action::MemberAdd {
            member: label(member),
            reads: true,
        },
        Did::Owns { label: member } => Action::MemberOwner {
            member: label(member),
        },
        Did::Joined { .. } => Action::SignIn {
            with: "invite".into(),
        },
        Did::KeyAdded { key } => Action::WriterAdd {
            key: PublicKey::from_bytes(*key).map_err(failed)?,
        },
        Did::Removed { label: member } => Action::MemberRemove {
            member: label(member),
            why: match told.by {
                By::Admin(why) => Some(why.into()),
                By::Member(_) => None,
            },
        },
        Did::KeyChanged { epoch } => Action::KeyChange {
            epoch: u64::from(*epoch),
        },
        Did::Stored { entries: [], .. } => return Ok(()),
        Did::Stored { entries, restores } => {
            let size = |e: &&crag_record::seal::Envelope| {
                171 + e.header.len() as u64 + u64::from(e.payload_len)
            };
            let (count, bytes) = (entries.len() as u64, entries.iter().map(size).sum());
            match restores {
                true => Action::EntriesRestore {
                    entries: count,
                    bytes,
                },
                false => Action::Push {
                    entries: count,
                    bytes,
                },
            }
        }
        Did::Dropped { ids } => Action::EntriesDelete {
            entries: ids.len() as u64,
        },
        Did::Deleted => Action::CoreDelete,
    };
    // While a core is made nobody has written down yet whose it is.
    let org = match &told.did {
        Did::Made { grant, .. } => grant.and_then(|grant| grant.org.clone()),
        _ => account::org_of(tx, told.core.n)?,
    };
    let by = known(tx, told.by)?;
    let rules = policies(told.by);
    record(
        tx,
        Some(told.core),
        org.as_deref(),
        now(),
        by,
        rules,
        what,
        None,
    )
}

/// Somebody showed who they are and was granted rights in a core. `label` is what the
/// core's owner calls their computer, when it is a member's.
pub(super) fn signed_in(
    tx: &Transaction,
    core: CoreRef,
    label: Option<String>,
    grant: &Grant,
) -> Answer<()> {
    let shown = grant.chain.links().iter().find_map(|link| {
        let is_who = ![Kind::Organisation, Kind::Device].contains(&link.kind);
        match &link.vouch {
            Vouch::Issuer { method, .. } if is_who => serde_json::to_value(method).ok(),
            _ => None,
        }
    });
    let with = match shown {
        Some(Value::String(with)) => with,
        _ => "key".into(),
    };
    let by = Actor::Granted {
        label,
        chain: grant.chain.clone(),
    };
    let org = account::org_of(tx, core.n)?;
    let (org, rules) = (org.as_deref(), grant.policies.clone());
    let what = Action::SignIn { with };
    record(tx, Some(core), org, now(), by, rules, what, None)
}

/// A member was given entries of a core. It is written down before they go out: what
/// nobody would know of is not given.
pub(super) async fn read(s: &Server, member: &Member, entries: usize) -> Answer<()> {
    if entries == 0 {
        return Ok(());
    }
    let member = member.clone();
    s.on_db(move |db| {
        let org = account::org_of(db, member.core)?;
        let by = By::Member(&member);
        record(
            db,
            Some(member.core()),
            org.as_deref(),
            now(),
            known(db, by)?,
            policies(by),
            Action::Pull {
                entries: entries as u64,
            },
            None,
        )
    })
    .await
}

// --- What was refused

/// What a call would have done, when nothing more is known of it than its path.
fn asked_for(path: &str) -> Action {
    match path {
        "/v2/push" => Action::Push {
            entries: 0,
            bytes: 0,
        },
        "/v2/pull" => Action::Pull { entries: 0 },
        "/v2/forget" => Action::EntriesDelete { entries: 0 },
        "/v2/restore" => Action::EntriesRestore {
            entries: 0,
            bytes: 0,
        },
        "/v2/cores/delete" => Action::CoreDelete,
        "/v2/join" => Action::SignIn {
            with: "invite".into(),
        },
        wire::identity::TOKEN => Action::SignIn {
            with: "proof".into(),
        },
        _ => Action::Call {
            path: path.chars().take(100).collect(),
        },
    }
}

/// A call that was refused: who asked, when this server knows them, for what, and with
/// which status. Most are no attack: a device that syncs again is told 409. It has to
/// return at once, and anybody can cause it as often as they like.
pub(super) fn refused(s: &Server, asked: Option<&Caller>, path: &str, status: StatusCode) {
    let why = match status {
        StatusCode::UNAUTHORIZED => "this server does not know them as a member",
        StatusCode::FORBIDDEN => "they may not do that",
        StatusCode::GONE => "the invite is used, too old or taken back",
        StatusCode::PAYLOAD_TOO_LARGE => "it is more than the core or the call may take",
        StatusCode::TOO_MANY_REQUESTS => "too many requests",
        _ => return,
    };
    let by = match asked {
        Some(Caller::Member(member) | Caller::Invited(member)) => Ok(member.clone()),
        Some(Caller::Admin) => Err(Actor::Admin),
        Some(Caller::Nobody) | None => Err(Actor::Unknown),
    };
    s.parts.audit.note(by, asked_for(path), why);
}

/// The same for something this server knows more of.
pub(super) fn refused_for(s: &Server, member: &Member, what: Action, why: &str) {
    s.parts.audit.note(Ok(member.clone()), what, why);
}

impl Audit {
    fn note(&self, by: std::result::Result<Member, Actor>, what: Action, why: &str) {
        let mut refusals = self.refusals.lock().unwrap_or_else(PoisonError::into_inner);
        if refusals.since.is_none_or(|at| at.elapsed() >= MINUTE) {
            refusals.since = Some(Instant::now());
            refusals.counted.clear();
        }
        let who = by.as_ref().ok().map(|member| member.who.token);
        let count = refusals.counted.entry(who).or_insert(0);
        *count += 1;
        if *count > REFUSALS_MAX {
            return;
        }
        refusals.waiting.push(Refusal {
            at: now(),
            by,
            what,
            why: why.into(),
        });
        drop(refusals);
        self.came.notify_one();
    }

    /// Whether it is a day since this member asked to destroy as much and a hold kept it.
    pub(super) fn is_first_today(&self, member: &Member, entries: usize) -> bool {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        held.retain(|_, (at, _)| at.elapsed() < DAY);
        let last = held.insert(member.who.token, (Instant::now(), entries));
        match last {
            Some((at, before)) if before == entries => {
                held.insert(member.who.token, (at, entries));
                false
            }
            _ => true,
        }
    }

    fn take(&self) -> Vec<Refusal> {
        let mut refusals = self.refusals.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut refusals.waiting)
    }
}

/// Writes down what was refused.
async fn write_refusals(s: &Server) -> Answer<()> {
    let refusals = s.parts.audit.take();
    if refusals.is_empty() {
        return Ok(());
    }
    s.on_db(move |db| {
        let tx = begin(db)?;
        for Refusal { at, by, what, why } in refusals {
            let why = Some(Refused::Because(why));
            match by {
                Ok(member) => {
                    let org = account::org_of(&tx, member.core)?;
                    let by = By::Member(&member);
                    let (actor, rules) = (known(&tx, by)?, policies(by));
                    let core = Some(member.core());
                    record(&tx, core, org.as_deref(), at, actor, rules, what, why)?;
                }
                Err(actor) => record(&tx, None, None, at, actor, vec![], what, why)?,
            }
        }
        Ok(tx.commit()?)
    })
    .await
}

/// Writes down what was refused, and lets go of what is older than two years, for as
/// long as the server runs.
pub(super) async fn keep_up(s: Server) {
    let mut next = tokio::time::Instant::now();
    loop {
        if let Err(why) = write_refusals(&s).await {
            log(json!({ "event": "failed", "why": why.1 }));
        }
        if tokio::time::Instant::now() >= next {
            next = tokio::time::Instant::now() + DAY;
            let before = now().saturating_sub(KEPT);
            if let Err(why) = s.on_db(move |db| shorten(db, before)).await {
                log(json!({ "event": "failed", "why": why.1 }));
            }
        }
        tokio::select! {
            () = s.parts.audit.came.notified() => {}
            () = tokio::time::sleep_until(next) => {}
        }
    }
}

/// Deletes the events from before then. The last one stays, so that a collector that
/// stands at it reads on.
fn shorten(db: &Connection, before: u64) -> Answer<()> {
    db.execute(
        "DELETE FROM audit WHERE at < ?1 AND id < (SELECT MAX(id) FROM audit)",
        [before as i64],
    )?;
    Ok(())
}

/// Takes an account that is deleted out of the feed: every event of a core that was its own
/// and no organization's, also of one it deleted before, and what people called it wherever
/// it did something. Its id stays, which says nobody's name.
pub(super) fn forget_account(tx: &Transaction, account: &str) -> Answer<()> {
    // The last event stays, so that a collector that stands at it reads on.
    tx.execute(
        "DELETE FROM audit WHERE org IS NULL AND id < (SELECT MAX(id) FROM audit) AND core_id IN
            (SELECT core_id FROM audit
              WHERE org IS NULL AND json_extract(event, '$.what.kind') = 'core.create'
                AND json_extract(event, '$.what.account') = ?1)",
        [account],
    )?;
    let sql = "UPDATE member_accounts SET login = NULL WHERE account = ?1";
    tx.execute(sql, [account])?;
    let rows: Vec<(i64, String)> = tx
        .prepare("SELECT id, event FROM audit WHERE instr(event, ?1) > 0")?
        .query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, event) in rows {
        let mut event: Value = serde_json::from_str(&event).map_err(failed)?;
        if no_names(&mut event["by"], account) {
            let event = event.to_string();
            tx.execute(
                "UPDATE audit SET event = ?2 WHERE id = ?1",
                params![id, event],
            )?;
        }
    }
    Ok(())
}

/// Drops what is said of this account besides its id, in the chain of whoever signed in.
/// Says whether there was anything.
fn no_names(of: &mut Value, account: &str) -> bool {
    match of {
        Value::Array(all) => {
            let gone = all.iter_mut().map(|one| no_names(one, account));
            gone.fold(false, |any, one| any | one)
        }
        Value::Object(all) => {
            let is_it = all.get("subject").and_then(Value::as_str) == Some(account);
            let own = is_it && all.remove("attributes").is_some();
            let more = all.values_mut().map(|one| no_names(one, account));
            more.fold(own, |any, one| any | one)
        }
        _ => false,
    }
}

// --- The log of a core

/// What an owner reads of a core since it was last put here, after event `after`, the oldest
/// first: what happened to its members, its keys and its words. That a computer synced is
/// for the feed.
pub(super) fn log_of(db: &Connection, core: CoreRef, after: i64) -> Answer<Vec<wire::Event>> {
    let mut stmt = db.prepare_cached(
        "SELECT id, event FROM audit
          WHERE core_id = ?1 AND json_extract(event, '$.refused') IS NULL
            AND id > MAX(?2, COALESCE((SELECT MAX(id) FROM audit
                      WHERE core_id = ?1 AND json_extract(event, '$.refused') IS NULL
                        AND json_extract(event, '$.what.kind') = 'core.delete'), 0))
            AND (json_extract(event, '$.what.kind') NOT IN ('core.push', 'core.pull', 'sign_in')
                 OR json_extract(event, '$.what.with') = 'invite')
          ORDER BY id LIMIT 1000",
    )?;
    let rows = stmt.query_map(params![hex(core.id), after], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut log = Vec::new();
    for row in rows {
        let (id, event): (i64, String) = row?;
        let event: Event = serde_json::from_str(&event).map_err(failed)?;
        log.push(line(id, event));
    }
    Ok(log)
}

fn line(id: i64, event: Event) -> wire::Event {
    let counted = |n: u64| crag_core::words::many(usize::try_from(n).unwrap_or(usize::MAX), "note");
    let mut actor = match event.by {
        Actor::Member { label, .. } => label,
        Actor::Granted { label, .. } => label.unwrap_or_else(|| "somebody who signed in".into()),
        Actor::Admin => "admin".into(),
        Actor::Service(name) => name,
        Actor::Unknown | Actor::Other(_) => "unknown".into(),
    };
    let (action, detail) = match event.what {
        Action::CoreCreate { account } => ("created".into(), account),
        Action::MemberAdd {
            member,
            reads: true,
        } => ("read key made".into(), Some(member)),
        Action::MemberAdd { member, .. } => ("invited".into(), Some(member)),
        Action::MemberOwner { member } => ("made an owner".into(), Some(member)),
        Action::SignIn { .. } => ("joined".into(), None),
        Action::WriterAdd { key } => {
            let key = key.as_bytes().get(..4).map(hex);
            ("writer key added".into(), key)
        }
        Action::MemberRemove { member, why } => {
            actor = why.unwrap_or(actor);
            ("removed".into(), Some(member))
        }
        Action::KeyChange { epoch } => ("key changed".into(), Some(epoch.to_string())),
        Action::EntriesRestore { entries, .. } => ("words restored".into(), Some(counted(entries))),
        Action::EntriesDelete { entries } => ("words dropped".into(), Some(counted(entries))),
        what => {
            let what = serde_json::to_value(what).unwrap_or_default();
            (what["kind"].as_str().unwrap_or("unknown").to_string(), None)
        }
    };
    wire::Event {
        id,
        at: stamp::iso_of_micros(event.at.saturating_mul(1000)),
        actor,
        action,
        detail,
    }
}

/// Puts what people call an account beside its id in some events, as the account service
/// said it last. It is not kept with the event: a name can change, and has to be forgotten
/// when the account is.
fn with_logins(db: &Connection, rows: &mut [(i64, String)]) -> Answer<()> {
    let mut known: HashMap<String, Option<String>> = HashMap::new();
    let sql = "SELECT login FROM member_accounts WHERE account = ?1 AND login IS NOT NULL LIMIT 1";
    let mut find = db.prepare_cached(sql)?;
    for (_, event) in rows {
        let Ok(mut said) = serde_json::from_str::<Value>(event) else {
            continue;
        };
        let Some(member) = said.pointer_mut("/by/member") else {
            continue;
        };
        let Some(account) = member["account"].as_str().map(String::from) else {
            continue;
        };
        let login = match known.get(&account) {
            Some(login) => login.clone(),
            None => {
                let login = find.query_row([&account], |r| r.get(0)).optional()?;
                known.insert(account, login.clone());
                login
            }
        };
        if let Some(login) = login {
            member["login"] = login.into();
            *event = said.to_string();
        }
    }
    Ok(())
}

// --- The feed

#[derive(Deserialize)]
struct Wanted {
    core: Option<String>,
    org: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

async fn feed(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Wanted>,
) -> Answer<(HeaderMap, String)> {
    let limit = q.limit.unwrap_or(EVENTS_MAX);
    if !(1..=EVENTS_MAX).contains(&limit) {
        return Err(bad(format!("limit is 1 to {EVENTS_MAX}")));
    }
    let core = q.core.as_deref().map(id_of).transpose()?;
    let (core, reader, who) = match &caller {
        Caller::Admin => (core, Reader::Admin, Who::the_operator()),
        _ => {
            let owner = caller.some_owner()?;
            let core = core.unwrap_or(owner.id);
            owner.of(&core)?;
            if q.org.is_some() {
                return refuse(
                    StatusCode::FORBIDDEN,
                    "the events of an organization are for the admin of this server",
                );
            }
            (Some(core), Reader::Owner, owner.who.clone())
        }
    };
    if core.is_some() && q.org.is_some() {
        return Err(bad("ask for a core or for an organization, not for both"));
    }
    let after = q
        .cursor
        .as_deref()
        .map_or(Ok(Cursor::default()), str::parse);
    let after = after.map_err(|why: crag_audit::Error| bad(why))?;
    let _held = s.memory.take(&who, limit * EVENT, s.patience.turn).await?;
    let core = core.map(|id| hex(&id));
    let mut link = format!("{}/v1/audit?", s.url.as_deref().unwrap_or_default());
    if let Some(core) = &core {
        let _ = write!(link, "core={core}&");
    }
    if let Some(org) = &q.org {
        if !org
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        {
            return Err(bad("that is not the id of an organization"));
        }
        let _ = write!(link, "org={org}&");
    }
    let page = s
        .on_db(move |db| {
            // With the one the cursor stands at, which is not given again.
            let most = limit + usize::from(after != Cursor::default());
            let mut stmt = db.prepare_cached(match (&core, &q.org) {
                (None, None) => {
                    "SELECT id, event FROM audit WHERE id >= ?1 AND ?2 IS NULL
                                  ORDER BY id LIMIT ?3"
                }
                (Some(_), _) => {
                    "SELECT id, event FROM audit WHERE id >= ?1 AND core_id = ?2
                                  ORDER BY id LIMIT ?3"
                }
                (None, Some(_)) => {
                    "SELECT id, event FROM audit WHERE id >= ?1 AND org = ?2
                                     ORDER BY id LIMIT ?3"
                }
            })?;
            let given = params![after.id(), core.or(q.org), most as i64];
            let rows = stmt.query_map(given, |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut rows: Vec<(i64, String)> = rows.collect::<rusqlite::Result<_>>()?;
            with_logins(db, &mut rows)?;
            page(after, rows, reader).map_err(|why| match why {
                crag_audit::Error::Cursor => bad(format!(
                    "{why}. To read all of it again, ask without a cursor"
                )),
                why => failed(why),
            })
        })
        .await?;
    let _ = write!(link, "cursor={}&limit={limit}", page.next);
    let mut about = HeaderMap::new();
    let link = format!("<{link}>; rel=\"next\"");
    for (name, value) in [
        (header::CONTENT_TYPE, "application/x-ndjson"),
        (header::CACHE_CONTROL, "no-store"),
        (header::LINK, &link),
    ] {
        about.insert(name, value.parse().map_err(failed)?);
    }
    Ok((about, page.lines))
}

// --- Legal holds

/// The holds on a core. One that cannot be read is from a later version: then nothing
/// here is destroyed until somebody has looked at it.
fn holds(db: &Connection, core: &[u8; 32]) -> Answer<Vec<(i64, Hold)>> {
    let mut stmt =
        db.prepare_cached("SELECT id, hold FROM holds WHERE core_id = ?1 ORDER BY id")?;
    let rows = stmt.query_map([hex(core)], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
    let rows: Vec<(i64, String)> = rows.collect::<rusqlite::Result<_>>()?;
    let read = |(id, hold): (i64, String)| {
        let hold = serde_json::from_str(&hold);
        Ok((
            id,
            hold.map_err(|why| failed(format!("legal hold {id}: {why}")))?,
        ))
    };
    rows.into_iter().map(read).collect()
}

/// The keys that were ever registered for a core, each with the label of whose it is.
fn writers(db: &Connection, core: i64) -> Answer<Vec<([u8; 32], Option<String>)>> {
    let mut stmt = db.prepare_cached(
        "SELECT k.key, m.label FROM member_keys k LEFT JOIN members m ON m.token_hash = k.token_hash
          WHERE k.core = ?1",
    )?;
    let writers = stmt.query_map([core], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(writers.collect::<rusqlite::Result<_>>()?)
}

/// What holds keep: `None` for the whole core, which any hold on it keeps.
fn held(db: &Connection, core: CoreRef, ids: Option<&[Id]>) -> Answer<Option<Refused>> {
    let holds: Vec<Hold> = holds(db, core.id)?
        .into_iter()
        .map(|(_, hold)| hold)
        .collect();
    if holds.is_empty() {
        return Ok(None);
    }
    let policy = Policy {
        keep_days: None,
        holds,
    };
    let Some(ids) = ids else {
        let any = Entry::default();
        return Ok(Some(Refused::held(&policy.holding(&any))));
    };
    let writers = writers(db, core.n)?;
    let mut stmt = db.prepare_cached(
        "SELECT signature FROM entries WHERE core = ?1 AND id = ?2 AND payload IS NOT NULL LIMIT 1",
    )?;
    for id in ids {
        let signature: Option<[u8; 64]> = stmt
            .query_row(params![core.n, id.0], |r| r.get(0))
            .optional()?;
        // It is not here, or has no words: there is nothing to destroy.
        let Some(signature) = signature else { continue };
        let writer = writers
            .iter()
            .find(|(key, _)| signed_by(id, &signature, key));
        // What this server cannot tell of a sealed entry, a hold keeps.
        let entry = Entry {
            received_at: None,
            subject: None,
            writer_key: writer.and_then(|(key, _)| PublicKey::from_bytes(key).ok()),
            writer_label: writer.and_then(|(_, label)| label.as_deref()),
            person: None,
        };
        let holding = policy.holding(&entry);
        if !holding.is_empty() {
            return Ok(Some(Refused::held(&holding)));
        }
    }
    Ok(None)
}

/// Refuses to destroy what a legal hold keeps: the words of these entries, or the
/// whole core when none is named. Asked in the transaction that destroys them.
pub(super) fn may_destroy(tx: &Transaction, core: CoreRef, ids: Option<&[Id]>) -> Answer<()> {
    match held(tx, core, ids)? {
        None => Ok(()),
        // On what, by whom and why is for the admin alone: it can be about whoever asks.
        Some(_) => refuse(
            StatusCode::LOCKED,
            format!(
                "a legal hold keeps the notes of {}, so nothing was deleted on this server",
                core.name
            ),
        ),
    }
}

/// Writes down that somebody was refused by [`may_destroy`], once the transaction it was
/// asked in is undone.
pub(super) fn was_held(
    db: &mut Connection,
    core: CoreRef,
    by: By,
    ids: Option<&[Id]>,
) -> Answer<()> {
    let tx = begin(db)?;
    let Some(refused) = held(&tx, core, ids)? else {
        return Ok(());
    };
    let what = match ids {
        Some(ids) => Action::EntriesDelete {
            entries: ids.len() as u64,
        },
        None => Action::CoreDelete,
    };
    let org = account::org_of(&tx, core.n)?;
    let by = known(&tx, by)?;
    write(&tx, Some(core), org.as_deref(), by, what, Some(refused))?;
    Ok(tx.commit()?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    core: String,
    on: Scope,
    reason: String,
    by: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    id: i64,
    by: String,
}

#[derive(Deserialize)]
struct WhichCore {
    core: String,
}

/// The number and the name of a core, by its id.
fn core_of(db: &Connection, id: &[u8; 32]) -> Answer<(i64, String)> {
    let sql = "SELECT n, name FROM cores WHERE id = ?1";
    let core = db.query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?)));
    match core.optional()? {
        Some(core) => Ok(core),
        None => refuse(
            StatusCode::NOT_FOUND,
            "this server has no core with that id",
        ),
    }
}

/// Places a hold. One on a key or a label that nobody has here would keep nothing, and
/// is refused.
async fn place_hold(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    account::admin(&caller)?;
    let (b, _held) = s.said::<Place>(&Who::the_operator(), req).await?;
    let id = id_of(&b.core)?;
    let hold = Hold::new(b.on, &b.reason, &b.by, now()).map_err(bad)?;
    s.on_db(move |db| {
        let tx = begin(db)?;
        let (n, name) = core_of(&tx, &id)?;
        let core = CoreRef {
            n,
            id: &id,
            name: &name,
        };
        let known = writers(&tx, n)?;
        let keeps = match &hold.on {
            Scope::Core => "every note of the core",
            // Sealed, or known to nobody here.
            Scope::Subject(_) => {
                "every note of the core: this server cannot tell what a note is about"
            }
            Scope::Person(_) => {
                "every note of the core: this server cannot tell which person a note is from"
            }
            Scope::WriterKey(key) if known.iter().any(|(of, _)| key.as_bytes() == of) => {
                "what that key signed, and what this server cannot tell the writer of"
            }
            Scope::WriterLabel(label)
                if known.iter().any(|(_, of)| {
                    let of = of.as_deref().unwrap_or_default();
                    of.trim().to_lowercase() == label.trim().to_lowercase()
                }) =>
            {
                "what that member wrote, and what this server cannot tell the writer of"
            }
            _ => {
                return refuse(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("nobody in {name} has that key or label, so it would keep nothing"),
                )
            }
        };
        tx.execute(
            "INSERT INTO holds (core_id, hold) VALUES (?1, ?2)",
            params![hex(&id), serde_json::to_string(&hold).map_err(failed)?],
        )?;
        let number = tx.last_insert_rowid();
        let what = Action::HoldPlace {
            on: hold.on,
            reason: hold.reason,
        };
        let org = account::org_of(&tx, n)?;
        write(&tx, Some(core), org.as_deref(), Actor::Admin, what, None)?;
        tx.commit()?;
        Ok(Json(json!({ "id": number, "keeps": keeps })))
    })
    .await
}

async fn list_holds(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<WhichCore>,
) -> Answer<Json<Value>> {
    account::admin(&caller)?;
    let id = id_of(&q.core)?;
    s.on_db(move |db| {
        let shown = |(id, hold): (i64, Hold)| {
            let mut shown = Map::from_iter([("id".to_string(), json!(id))]);
            if let Ok(Value::Object(hold)) = serde_json::to_value(hold) {
                shown.extend(hold);
            }
            Value::Object(shown)
        };
        let holds: Vec<Value> = holds(db, &id)?.into_iter().map(shown).collect();
        Ok(Json(json!({ "holds": holds })))
    })
    .await
}

async fn release_hold(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    account::admin(&caller)?;
    let (b, _held) = s.said::<Release>(&Who::the_operator(), req).await?;
    if b.by.trim().is_empty() {
        return Err(bad("releasing a legal hold needs who released it"));
    }
    s.on_db(move |db| {
        let tx = begin(db)?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT core_id, hold FROM holds WHERE id = ?1",
                [b.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((core, hold)) = row else {
            return refuse(
                StatusCode::NOT_FOUND,
                "there is no legal hold with that number",
            );
        };
        let hold: Hold = serde_json::from_str(&hold).map_err(failed)?;
        let id = id_of(&core)?;
        let (n, name) = core_of(&tx, &id)?;
        tx.execute("DELETE FROM holds WHERE id = ?1", [b.id])?;
        let core = CoreRef {
            n,
            id: &id,
            name: &name,
        };
        let what = Action::HoldRelease {
            on: hold.on,
            reason: format!("{} (released by {})", hold.reason, b.by.trim()),
        };
        let org = account::org_of(&tx, n)?;
        write(&tx, Some(core), org.as_deref(), Actor::Admin, what, None)?;
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::company::tests::{until, why, Office};
    use super::super::tests::{Ledger, OWNER};
    use super::super::{Setup, ADMIN};
    use super::*;
    use crate::wire;
    use crag_crypto::ed25519::SigningKey;
    use crag_crypto::encoding::base64url;
    use crag_crypto::Domain;
    use crag_record::seal::{Envelope, Form};

    /// One answer of the feed: its events, and the address to read on at.
    pub(crate) struct Fed {
        pub(crate) status: u16,
        pub(crate) events: Vec<Value>,
        pub(crate) next: String,
        pub(crate) text: String,
    }

    /// Asks for the feed with this query, or at the address an answer gave.
    pub(in crate::serve) fn feed(office: &Office, token: &str, query: &str) -> Fed {
        let path = match query.strip_prefix("</") {
            Some(link) => format!("/{}", link.split_once('>').unwrap().0),
            None => format!("/v1/audit?{query}"),
        };
        let req = ureq::get(&format!("{}{path}", office.bed.url));
        let req = req.set("authorization", &format!("Bearer {token}"));
        let reply = match req.call() {
            Ok(reply) | Err(ureq::Error::Status(_, reply)) => reply,
            Err(why) => panic!("{why}"),
        };
        let (status, next) = (reply.status(), reply.header("link").unwrap_or_default());
        let next = next.to_string();
        if status == 200 {
            assert_eq!(reply.header("content-type"), Some("application/x-ndjson"));
            assert!(next.ends_with(">; rel=\"next\""), "{next}");
        }
        let text = reply.into_string().unwrap();
        let events = text.lines().map(|line| serde_json::from_str(line).unwrap());
        Fed {
            status,
            events: events.collect(),
            next,
            text,
        }
    }

    impl Fed {
        pub(crate) fn codes(&self) -> Vec<&str> {
            let codes = self
                .events
                .iter()
                .map(|event| &event["metadata"]["event_code"]);
            codes.map(|code| code.as_str().unwrap()).collect()
        }

        fn of(&self, code: &str) -> Vec<&Value> {
            let of = |event: &&Value| event["metadata"]["event_code"] == code;
            self.events.iter().filter(of).collect()
        }
    }

    fn delete_core(office: &Office, token: &str) -> (u16, Value) {
        let body = wire::Delete {
            core: office.bed.ana.id.0,
        };
        office.bed.post("/v2/cores/delete", token, &body)
    }

    /// Everything the page for companies shows of the feed that happens here: who, what,
    /// in which core, how many, from which computer. The words are in none of it.
    #[test]
    fn every_step_is_in_the_feed_and_no_word_of_a_note() {
        let office = Office::new("feed");
        let bed = &office.bed;
        bed.member("josh", 2);
        let sealed = office.says("Prices include tax.");
        assert_eq!(office.all("josh").len(), 1);
        assert_eq!(bed.get("/v2/pull", "josh", &[("after", "1")]).0, 200);
        assert_eq!(office.forgets("josh", &sealed).0, 200);
        let restore = bed.send("/v2/restore", OWNER, &bed.ana.sealer(), &sealed.to_bytes());
        assert_eq!(restore.0, 200);
        assert_eq!(bed.rotate(OWNER, 1, &["laptop"]).0, 200);
        assert_eq!(delete_core(&office, OWNER).0, 200);

        let fed = feed(&office, ADMIN, "");
        assert_eq!(
            fed.codes(),
            [
                "core.create",
                "core.writer.add",
                "core.member.add",
                "sign_in",
                "core.writer.add",
                "core.push",
                "core.pull",
                "core.entries.delete",
                "core.entries.restore",
                "core.member.remove",
                "core.key.change",
                "core.delete",
            ],
            "asking when there is nothing new is no event"
        );
        assert!(!fed.text.contains("Prices") && !fed.text.contains("tax"));

        let [made] = fed.of("core.create")[..] else {
            panic!()
        };
        assert_eq!(made["unmapped"]["account"], "sarah");
        let [joined] = fed.of("sign_in")[..] else {
            panic!()
        };
        assert_eq!(
            (&joined["class_name"], &joined["activity_name"]),
            (&json!("Authentication"), &json!("Logon"))
        );
        assert_eq!(joined["user"]["name"], "josh");
        let [read] = fed.of("core.pull")[..] else {
            panic!()
        };
        let josh = PublicKey::from_bytes(&bed.key(2).key())
            .unwrap()
            .to_string();
        assert_eq!(
            (&read["class_name"], &read["activity_name"], &read["status"]),
            (&json!("API Activity"), &json!("Read"), &json!("Success"))
        );
        assert_eq!(read["actor"]["user"]["name"], "josh");
        assert_eq!(read["actor"]["user"]["uid"], josh);
        assert_eq!(read["resources"][0]["name"], "acme/backend");
        assert_eq!(read["unmapped"]["entries"], 1);
        assert_eq!(
            read["src_endpoint"],
            json!({ "name": "josh", "uid": josh, "type_id": 99, "type": "crag machine" })
        );
        let since = now() - read["time"].as_u64().unwrap();
        assert!(since < 60_000);
        let [saved] = fed.of("core.push")[..] else {
            panic!()
        };
        assert_eq!(
            (&saved["activity_name"], &saved["unmapped"]["entries"]),
            (&json!("Create"), &json!(1))
        );
        // The account behind her is known from the grant her core was made with.
        assert_eq!(saved["unmapped"]["actor_account"], "sarah");

        // An account service reads all of one organization, also of a core that is gone.
        let theirs = feed(&office, ADMIN, "org=acme");
        assert_eq!(theirs.codes(), fed.codes());
        assert_eq!(feed(&office, ADMIN, "org=initech").events.len(), 0);
        let core = format!("core={}", bed.ana.id);
        assert_eq!(feed(&office, ADMIN, &core).codes(), fed.codes());
    }

    #[test]
    fn a_collector_goes_on_from_where_it_stopped() {
        let office = Office::new("collector");
        for n in 0..5 {
            office.says(&format!("note {n}"));
        }
        let all = feed(&office, OWNER, "");
        assert_eq!(all.events.len(), 7);
        let (mut seen, mut next) = (Vec::new(), String::from("limit=3"));
        loop {
            let page = feed(&office, OWNER, &next);
            // An answer that got lost is asked for again, and is the same.
            assert_eq!(feed(&office, OWNER, &next).text, page.text);
            assert!(page.events.len() <= 3);
            next = page.next;
            if page.events.is_empty() {
                break;
            }
            seen.extend(page.events);
        }
        assert_eq!(seen, all.events);
        office.says("one more");
        let more = feed(&office, OWNER, &next);
        assert_eq!(more.codes(), ["core.push"]);

        for (query, says) in [
            ("limit=0", "limit is 1 to 1000"),
            ("limit=1001", "limit is 1 to 1000"),
            ("cursor=9000", "no event where that cursor stands"),
            (
                &format!("cursor={}", base64url(b"e:3:5")),
                "ask without a cursor",
            ),
        ] {
            let refused = feed(&office, OWNER, query);
            assert_eq!(refused.status, 400, "{query}");
            assert!(refused.text.contains(says), "{}", refused.text);
        }
    }

    #[test]
    fn an_owner_reads_their_core_and_nobody_reads_anothers() {
        let office = Office::new("readers");
        office.bed.member("josh", 2);
        let theirs = Ledger::new(7, "initech/notes");
        let token = "the token emily made";
        let made = office.make(&theirs, token, "emily", Some("initech"), 0);
        assert_eq!(made.0, 200);
        let (own, other) = (theirs.id.to_string(), office.bed.ana.id.to_string());
        assert_eq!(feed(&office, token, "").codes(), ["core.create"]);
        assert_eq!(feed(&office, token, &format!("core={own}")).status, 200);
        for (token, query, status) in [
            (token, format!("core={other}"), 401),
            ("josh", String::new(), 403),
            ("nobody", String::new(), 401),
            (OWNER, "org=acme".into(), 403),
            (ADMIN, format!("core={own}&org=initech"), 400),
        ] {
            assert_eq!(feed(&office, token, &query).status, status, "{query}");
        }
    }

    /// Anybody can be refused as often as they like. That it happened is in the feed,
    /// and they cannot fill the disk with it.
    #[test]
    fn what_is_refused_is_in_the_feed_and_not_without_end() {
        let office = Office::new("refused");
        office.bed.member("josh", 2);
        for _ in 0..15 {
            assert_eq!(delete_core(&office, "josh").0, 403);
            assert_eq!(office.pulls("a token somebody made up").0, 401);
        }
        // A machine that has not got the new key yet is told so, which is no attack.
        assert_eq!(office.bed.rotate(OWNER, 1, &["laptop", "josh"]).0, 200);
        let old = office.bed.ana.sealed(0, 0);
        assert_eq!(
            office.bed.push(OWNER, &office.bed.ana.sealer(), &old).0,
            409
        );
        let refused = |token: &str| {
            let fed = feed(&office, token, "");
            let failed = |event: &&Value| event["status"] == "Failure";
            fed.events
                .iter()
                .filter(failed)
                .cloned()
                .collect::<Vec<_>>()
        };
        until("they are written down", || refused(ADMIN).len() == 20);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(refused(ADMIN).len(), 20);
        // The owner reads what a member tried, and not what strangers did.
        let josh = refused(OWNER);
        assert_eq!(josh.len(), 10);
        assert_eq!(josh[0]["metadata"]["event_code"], "core.delete");
        assert_eq!(josh[0]["actor"]["user"]["name"], "josh");
        assert_eq!(josh[0]["status_detail"], "they may not do that");
        let stranger = refused(ADMIN);
        let stranger = stranger
            .iter()
            .find(|event| event["actor"]["user"]["type"] == "Unknown");
        assert_eq!(stranger.unwrap()["metadata"]["event_code"], "core.pull");
        assert!(
            !feed(&office, ADMIN, "").text.contains("made up"),
            "never a token"
        );
    }

    // --- Legal holds

    fn place(office: &Office, on: Value) -> (u16, Value) {
        let body = json!({
            "core": office.bed.ana.id.to_string(), "on": on,
            "reason": "Acme v. Initech", "by": "Sarah Lopez",
        });
        office.bed.post("/v1/admin/holds", ADMIN, &body)
    }

    #[test]
    fn a_legal_hold_keeps_the_notes_whoever_asks() {
        let office = Office::new("hold");
        let bed = &office.bed;
        bed.member("josh", 2);
        let sealed = office.says("Prices include tax.");
        let (status, placed) = place(&office, json!({ "type": "core" }));
        assert_eq!(
            (status, &placed["keeps"]),
            (200, &json!("every note of the core"))
        );

        let account = json!({ "account": "sarah" });
        let delete = || bed.post("/v1/admin/delete-account", ADMIN, &account);
        for refused in [
            office.forgets("josh", &sealed),
            office.forgets(OWNER, &sealed),
            delete_core(&office, OWNER),
            delete(),
        ] {
            assert_eq!(refused.0, 423, "{refused:?}");
            let said = "a legal hold keeps the notes of acme/backend, so nothing was deleted on \
                        this server";
            assert_eq!(
                why(&refused),
                said,
                "not for whom or why: it can be about them"
            );
        }
        assert_eq!(office.all("josh"), std::slice::from_ref(&sealed));

        // The owner reads that there is one, and the admin what it is for.
        let held = |token: &str| {
            let fed = feed(&office, token, "");
            assert_eq!(fed.of("core.hold.place").len(), 1);
            assert_eq!(fed.of("core.entries.delete").len(), 2);
            assert_eq!(fed.of("core.delete").len(), 2);
            fed.text
        };
        let owners = held(OWNER);
        assert!(owners.contains("a legal hold is in the way"));
        assert!(!owners.contains("Initech") && !owners.contains("Lopez"));
        assert!(held(ADMIN).contains("legal hold by Sarah Lopez: Acme v. Initech"));

        let listed = bed.get("/v1/admin/holds", ADMIN, &[]);
        assert_eq!(listed.1["holds"][0]["reason"], "Acme v. Initech");
        let release = |token: &str, by: &str| {
            let body = json!({ "id": placed["id"], "by": by });
            bed.post("/v1/admin/holds/release", token, &body).0
        };
        assert_eq!((release(OWNER, "Josh"), release(ADMIN, " ")), (401, 400));
        assert_eq!(bed.get("/v1/admin/holds", OWNER, &[]).0, 401);
        assert_eq!(release(ADMIN, "Sarah Lopez"), 200);
        assert_eq!(release(ADMIN, "Sarah Lopez"), 404);
        assert_eq!(office.forgets("josh", &sealed).0, 200);
        assert_eq!(delete().0, 200);
    }

    /// The server cannot open an entry, and finds out who wrote it by trying the keys it
    /// knows. What it cannot find out is kept.
    #[test]
    fn a_hold_on_one_writer_keeps_theirs_and_what_nobody_can_tell() {
        let office = Office::new("one-writer");
        let bed = &office.bed;
        bed.member("josh", 2);
        let of_ana = office.says("Prices include tax.");
        // Members also send what others wrote: as if the key of this seed had signed it.
        let written_by = |seed: u8, story: &str| -> Envelope {
            let sealed = office.says(story);
            let signs = Domain::new("crag-record/signature/v2");
            let key = SigningKey::from_seed(&[seed; 32]).unwrap();
            let signature = key.sign(signs.over(&[&sealed.id.0]));
            let sql = "UPDATE entries SET signature = ?1 WHERE id = ?2";
            let done = bed.db.execute(sql, params![signature, sealed.id.0]);
            assert_eq!(done.unwrap(), 1);
            sealed
        };
        let of_josh = written_by(2, "Refunds go to store credit after 30 days.");
        let of_nobody = written_by(5, "Sign-in links expire after 15 minutes.");

        for (on, says) in [
            (
                json!({ "type": "writer_label", "name": "ashley" }),
                "nobody in acme/backend",
            ),
            (
                json!({ "type": "writer_key", "name": format!("ed25519:{}", "4f".repeat(32)) }),
                "nobody in acme/backend",
            ),
        ] {
            let refused = place(&office, on);
            assert_eq!(refused.0, 422);
            assert!(why(&refused).contains(says));
        }
        let (status, placed) = place(&office, json!({ "type": "writer_label", "name": "JOSH" }));
        assert_eq!(status, 200);
        assert!(placed["keeps"]
            .as_str()
            .unwrap()
            .starts_with("what that member wrote"));
        assert_eq!(office.forgets(OWNER, &of_josh).0, 423);
        assert_eq!(office.forgets("josh", &of_josh).0, 423);
        assert_eq!(office.forgets(OWNER, &of_nobody).0, 423);
        assert_eq!(office.forgets(OWNER, &of_ana).0, 200);
        // One of several is held: nothing of the request is done.
        let both = wire::Forget {
            core: bed.ana.id.0,
            ids: [&of_ana, &of_josh]
                .map(|sealed| wire::EntryId(sealed.id.0))
                .into(),
        };
        assert_eq!(bed.post("/v2/forget", OWNER, &both).0, 423);

        let forms: Vec<Form> = office.all(OWNER).iter().map(|sealed| sealed.form).collect();
        assert_eq!(forms, [Form::Dropped, Form::Whole, Form::Whole]);
    }

    /// The server can tell neither the subject of a note nor which person it is from. A
    /// hold on one keeps everything, and whoever places it is told.
    #[test]
    fn a_hold_on_a_subject_or_a_person_keeps_every_note() {
        for on in ["subject", "person"] {
            let office = Office::new(&format!("hold-{on}"));
            let sealed = office.says("Prices include tax.");
            let placed = place(&office, json!({ "type": on, "name": "payroll" }));
            assert_eq!(placed.0, 200);
            let keeps = placed.1["keeps"].as_str().unwrap();
            assert!(keeps.starts_with("every note of the core: this server cannot tell"));
            assert_eq!(office.forgets(OWNER, &sealed).0, 423, "{on}");
        }
    }

    /// It may be from a later version. Somebody has to look at it first.
    #[test]
    fn a_hold_that_cannot_be_read_keeps_everything() {
        let office = Office::new("odd-hold");
        let sealed = office.says("Prices include tax.");
        let odd = "INSERT INTO holds (core_id, hold) SELECT lower(hex(id)), '{}' FROM cores";
        office.bed.db.execute(odd, []).unwrap();
        assert_eq!(office.forgets(OWNER, &sealed).0, 500);
        assert_eq!(delete_core(&office, OWNER).0, 500);
        assert_eq!(office.all(OWNER), [sealed]);
    }

    // --- How long it stays

    /// "Your name goes at once, the rest after two years." The privacy page says so of
    /// an account that is deleted.
    #[test]
    fn an_account_that_is_deleted_leaves_that_and_its_companys_log() {
        let office = Office::new("gone");
        let own = Ledger::new(7, "sarah/notes");
        assert_eq!(office.make(&own, "her own token", "sarah", None, 0).0, 200);
        let called = "UPDATE member_accounts SET login = 'sarah-lopez' WHERE account = 'sarah'";
        assert!(office.bed.db.execute(called, []).unwrap() > 0);
        let everything = || feed(&office, ADMIN, "").text;
        assert!(everything().contains("sarah-lopez"));
        let account = json!({ "account": "sarah" });
        let done = office.bed.post("/v1/admin/delete-account", ADMIN, &account);
        assert_eq!(done.1["deleted"], json!(["acme/backend", "sarah/notes"]));
        let of = |core: &crag_record::Id| {
            let fed = feed(&office, ADMIN, &format!("core={core}"));
            fed.codes()
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(of(&own.id), ["core.delete"]);
        assert_eq!(
            of(&office.bed.ana.id),
            ["core.create", "core.writer.add", "core.delete"]
        );
        let fed = feed(&office, ADMIN, "");
        let [gone] = fed.of("account.delete")[..] else {
            panic!()
        };
        assert_eq!(
            (&gone["user"]["uid"], &gone["unmapped"]["cores"]),
            (&json!("sarah"), &json!(2))
        );
        assert!(!everything().contains("sarah-lopez"));
    }

    #[test]
    fn events_go_after_two_years_and_the_last_one_stays() {
        let office = Office::new("two-years");
        office.says("one");
        let next = feed(&office, OWNER, "").next;
        let ids = || office.bed.one("SELECT COUNT(*) FROM audit");
        let shorten = |before: u64| assert!(super::shorten(&office.bed.db, before).is_ok());
        shorten(now() - KEPT);
        assert_eq!(ids(), 3);
        shorten(now() + 1000);
        assert_eq!(ids(), 1);
        assert_eq!(
            feed(&office, OWNER, &next).status,
            200,
            "a collector reads on"
        );
    }

    /// A server that keeps no company's key has the feed too, and one whose own key file
    /// is new starts.
    #[test]
    fn the_part_needs_nothing_to_be_set_up() {
        let bed = super::super::tests::Bed::new("no-setup");
        let setup = Setup {
            data: &bed.dir,
            url: None,
            admin: None,
        };
        assert!(super::super::Parts::open(&setup).is_ok());
        bed.ana.note("one");
        let sent = bed.push(OWNER, &bed.ana.sealer(), &bed.ana.sealed(0, 0));
        assert_eq!(sent.0, 200);
        let reply = ureq::get(&format!("{}/v1/audit", bed.url));
        let reply = reply
            .set("authorization", &format!("Bearer {OWNER}"))
            .call();
        let text = reply.unwrap().into_string().unwrap();
        assert_eq!(text.lines().count(), 3, "{text}");
    }
}
