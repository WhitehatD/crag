//! The account service this server works with, when it has one: which plan a core has,
//! who left the company, and what happened that it wants to know. crag.sh is one. A
//! server a company runs itself has none, and every core on it is covered.
//!
//! Without the first call below, and `POST /v1/machine/core-seat`, which each computer asks
//! ([`identity::Seat`]), an account service cannot work with this server: nothing passes
//! without the one, and without the other nobody knows whose a computer is. What each says is
//! fixed here and in [`identity`], and `whole.rs` of `sync` has a service that answers as they
//! say. The other calls are in `src/api/cores.ts` and `src/core/cores.ts` of crag.sh.
//!
//! - `GET /v1/cores/covered/<core id>` of the account service, before entries are taken
//!   or given and before somebody joins: `{ "covered": true }`, or `false` with the
//!   `error` a person is shown. Entries go nowhere without a yes. The last one stands for
//!   a day when nobody answers, so that those who pay do not stop because of a fault that
//!   is not theirs. With `"seats": true` the service says that it signs whose a computer
//!   is ([`identity::Seat`]), and then nobody joins a company's core without that. Nor does
//!   anybody while it does not answer: they may have left. It signs that for nobody who is
//!   not in the company: this server takes its word.
//! - `POST /v1/cores/events` of the account service, for each core of an organization:
//!   who made it, invited, removed and deleted. It is sent until it is taken.
//! - `POST /v1/admin/revoke-account { account, org, before }` of this server: somebody
//!   left an organization. The tokens they got in its cores before then stop working at
//!   once, and so does a grant from before then.

use super::identity::{self, Seat};
use super::{
    audit, bad, begin, end_member, failed, log, refuse, Answer, By, Caller, CoreRef, Did, Grant,
    Member, Server, Setup, Told, Who,
};
use crate::warm::Warm;
use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Extension, Json, Router};
use crag_audit::{Action, Actor};
use crag_core::store::stamp;
use crag_crypto::encoding::hex;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read as _;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The most bytes in an answer of the account service.
const ANSWER_MAX: u64 = 4 << 20;
/// How long an answer about a plan stands before it is asked for again. Whoever starts
/// one waits no longer than that.
#[derive(Clone, Copy)]
struct Stands {
    yes: Duration,
    no: Duration,
    /// How long the account service is left alone after it did not answer.
    silent: Duration,
    /// The first wait before what it did not take is sent again. Each is twice as long
    /// as the one before.
    again: Duration,
}

const STANDS: Stands = Stands {
    yes: Duration::from_secs(60),
    no: Duration::from_secs(10),
    silent: Duration::from_secs(10),
    again: Duration::from_secs(5),
};
/// How long a core goes on when the account service does not answer, from its last yes.
const GRACE: Duration = Duration::from_secs(86_400);
/// How often the last yes is written down while it is given again and again.
const WRITTEN: Duration = Duration::from_secs(3600);
/// The longest wait before what it did not take is sent again.
const WAIT: Duration = Duration::from_secs(600);

/// The account service, while the server runs.
#[derive(Default)]
pub(super) struct Accounts(Option<Service>);

struct Service {
    url: String,
    /// Both know it: it is this server's admin token.
    token: String,
    agent: Warm,
    /// What it last said of each core.
    plans: Mutex<HashMap<[u8; 32], Plan>>,
    /// Since when it does not answer.
    silent: Mutex<Option<Instant>>,
    stands: Stands,
}

#[derive(Clone)]
struct Plan {
    asked: Instant,
    /// What a person is shown when it is a no.
    no: Option<String>,
    /// When the yes was last written down.
    written: Option<Instant>,
    seats: bool,
}

/// What it says of a core that has a plan.
#[derive(Clone, Copy)]
pub(super) struct Yes {
    /// It has `POST /v1/machine/core-seat`, so every computer that is linked to an account
    /// can show whose it is.
    pub(super) seats: bool,
    /// It is the last yes there was, because nobody answers now.
    pub(super) is_old: bool,
}

impl Accounts {
    /// `CRAG_SERVE_ACCOUNTS_URL` turns it on. The address is the operator's own, and
    /// may be one inside their network, without TLS.
    pub(super) fn open(setup: &Setup) -> Result<Accounts> {
        let Some(url) = setup.setting("CRAG_SERVE_ACCOUNTS_URL") else {
            return Ok(Accounts(None));
        };
        let token = setup
            .admin
            .context("CRAG_SERVE_ACCOUNTS_URL needs an admin token, which --open has not")?;
        Ok(Accounts::at(&url, token, STANDS))
    }

    fn at(url: &str, token: &str, stands: Stands) -> Accounts {
        let agent = Warm::new(|| {
            ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(5))
                .timeout(Duration::from_secs(10))
                .redirects(0)
                .build()
        });
        Accounts(Some(Service {
            url: url.trim_end_matches('/').into(),
            token: token.into(),
            agent,
            plans: Mutex::default(),
            silent: Mutex::default(),
            stands,
        }))
    }

    /// Asks the account service, and gives the status and the body of its answer,
    /// whatever the status is. `None` when there is no such service. It blocks for ten
    /// seconds at most: call it where that may be, and never with the database.
    pub(super) fn ask(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<Option<(u16, Vec<u8>)>> {
        let Some(service) = &self.0 else {
            return Ok(None);
        };
        let req = service
            .agent
            .agent()
            .request(method, &format!("{}{path}", service.url))
            .set("authorization", &format!("Bearer {}", service.token));
        let reply = match body {
            Some(body) => req
                .set("content-type", "application/json")
                .send_bytes(&serde_json::to_vec(body)?),
            None => req.call(),
        };
        let reply = match reply {
            Ok(reply) | Err(ureq::Error::Status(_, reply)) => reply,
            Err(why) => return Err(why).context("the account service did not answer"),
        };
        let status = reply.status();
        let mut said = Vec::new();
        let read = reply.into_reader().take(ANSWER_MAX).read_to_end(&mut said);
        read.context("the answer of the account service broke off")?;
        Ok(Some((status, said)))
    }
}

impl Service {
    /// What it said of a core, while that stands.
    fn said(&self, core: &[u8; 32]) -> Option<Plan> {
        let plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        let plan = plans.get(core)?;
        let stands = match plan.no {
            Some(_) => self.stands.no,
            None => self.stands.yes,
        };
        (plan.asked.elapsed() < stands).then(|| plan.clone())
    }

    /// Keeps what it said, and says whether that is to be written down.
    fn keep(&self, core: [u8; 32], no: Option<String>, seats: bool) -> bool {
        let mut plans = self.plans.lock().unwrap_or_else(PoisonError::into_inner);
        plans.retain(|_, plan| plan.asked.elapsed() < WRITTEN);
        let before = plans.remove(&core);
        let written = before.as_ref().and_then(|plan| plan.written);
        let writes = match &no {
            Some(_) => before.is_none_or(|plan| plan.no.is_none()),
            None => written.is_none_or(|at| at.elapsed() >= WRITTEN),
        };
        let asked = Instant::now();
        let written = if writes { Some(asked) } else { written };
        let written = written.filter(|_| no.is_none());
        let plan = Plan {
            asked,
            no,
            written,
            seats,
        };
        plans.insert(core, plan);
        writes
    }

    fn is_silent(&self) -> bool {
        let silent = self.silent.lock().unwrap_or_else(PoisonError::into_inner);
        silent.is_some_and(|since| since.elapsed() < self.stands.silent)
    }

    fn fell_silent(&self) {
        let mut silent = self.silent.lock().unwrap_or_else(PoisonError::into_inner);
        *silent = Some(Instant::now());
    }
}

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "-- The organization a core was made for, by the grant that made it.
         CREATE TABLE IF NOT EXISTS core_orgs (
             core INTEGER PRIMARY KEY,
             org  TEXT    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_core_orgs ON core_orgs (org);
         -- Who left an organization, and when: a grant from before that is no good.
         CREATE TABLE IF NOT EXISTS account_ends (
             account TEXT NOT NULL,
             org     TEXT NOT NULL,
             before  TEXT NOT NULL,
             PRIMARY KEY (account, org)
         ) WITHOUT ROWID;
         -- When the account service last said that a core has a plan.
         CREATE TABLE IF NOT EXISTS core_plans (
             core INTEGER PRIMARY KEY,
             at   TEXT    NOT NULL
         );
         -- What the account service is still to be told, as it takes it.
         CREATE TABLE IF NOT EXISTS account_news (
             id   INTEGER PRIMARY KEY AUTOINCREMENT,
             said TEXT    NOT NULL
         );",
    )
}

/// The calls of this part.
pub(super) fn routes() -> Router<Server> {
    Router::new().route("/v1/admin/revoke-account", post(revoke_account))
}

/// Refuses whoever has not the admin token.
pub(super) fn admin(caller: &Caller) -> Answer<()> {
    match caller {
        Caller::Admin => Ok(()),
        _ => refuse(StatusCode::UNAUTHORIZED, "the admin token is required"),
    }
}

/// The organization a core was made for. `None` for a person's own, and on a server
/// without an account service.
pub(super) fn org_of(db: &Connection, core: i64) -> Answer<Option<String>> {
    Ok(db
        .prepare_cached("SELECT org FROM core_orgs WHERE core = ?1")?
        .query_row([core], |r| r.get(0))
        .optional()?)
}

/// The account behind a member, by the hash of its token.
pub(super) fn of(db: &Connection, token: &[u8; 32]) -> Answer<Option<String>> {
    Ok(db
        .prepare_cached("SELECT account FROM member_accounts WHERE token_hash = ?1")?
        .query_row([token], |r| r.get(0))
        .optional()?)
}

// --- Who left

/// Whether an account left an organization after this was signed for it. `signed` is in
/// seconds since the epoch, as in every token. One that does not say when it was signed
/// is from before.
pub(super) fn has_left(
    db: &Connection,
    account: &str,
    org: &str,
    signed: Option<i64>,
) -> Answer<bool> {
    let sql = "SELECT before FROM account_ends WHERE account = ?1 AND org = ?2";
    let before: Option<String> = db
        .prepare_cached(sql)?
        .query_row([account, org], |r| r.get(0))
        .optional()?;
    let Some(before) = before else {
        return Ok(false);
    };
    let before = stamp::parse_iso_micros(&before).unwrap_or(u64::MAX);
    let signed = signed.and_then(|at| u64::try_from(at).ok()?.checked_mul(1_000_000));
    Ok(signed.is_none_or(|signed| signed < before))
}

fn has_gone<T>(core: &str) -> Answer<T> {
    refuse(
        StatusCode::FORBIDDEN,
        format!(
            "you left the team that {core} is for since this was allowed. If you are back, try \
             again"
        ),
    )
}

/// Refuses a grant from before its account left the organization it is for.
pub(super) fn takes(tx: &Transaction, grant: &Grant) -> Answer<()> {
    match &grant.org {
        Some(org) if has_left(tx, &grant.account, org, grant.iat)? => has_gone(&grant.core),
        _ => Ok(()),
    }
}

/// Refuses what was said of a computer before its account left the organization of a core.
pub(super) fn is_welcome(tx: &Transaction, core: i64, name: &str, seat: &Seat) -> Answer<()> {
    match org_of(tx, core)? {
        Some(org) if has_left(tx, &seat.account, &org, seat.iat)? => has_gone(name),
        _ => Ok(()),
    }
}

/// Refuses an invite to a core of an organization that somebody uses who has left it, or
/// of whom nobody says who they are although the account service would ([`Yes::seats`]):
/// an invite they never opened is as good after they left as before. While that service does
/// not answer nobody can say it. Then a core that is shared goes on, and nobody new comes in.
pub(super) fn lets_in(
    tx: &Transaction,
    invited: &Member,
    seat: Option<&Seat>,
    yes: Yes,
) -> Answer<()> {
    if let Some(seat) = seat {
        return is_welcome(tx, invited.core, &invited.name, seat);
    }
    let is_a_companys = org_of(tx, invited.core)?.is_some();
    if yes.is_old && is_a_companys {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "{} belongs to a company, and nobody can say now whose this computer is. Try \
                 again in a few minutes. The invite is as good as before",
                invited.name
            ),
        );
    }
    if yes.seats && is_a_companys {
        return refuse(
            StatusCode::FORBIDDEN,
            format!(
                "{} belongs to a company, so a computer joins it with an account: run `crag login` \
                 first",
                invited.name
            ),
        );
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revoke {
    account: String,
    org: String,
    before: String,
}

/// Somebody left an organization: what they got in its cores before then ends, in one
/// step. Their other cores are their own and stay. Asked again it does nothing more.
///
/// A computer can have joined without anybody saying whose it is. Then this server
/// cannot say that they are out, and does not (409, with the labels in `unknown`): an
/// owner has to look, and the account service goes on asking until then.
///
/// The same goes for a server that has no core of the organization and some of which it
/// cannot say whose they are, because they were made with its admin token: theirs can be
/// among them (409, with the names in `unknown_cores`).
///
/// `without_owner` names the cores that have no owner any more: nobody can invite there
/// or give it a new key, so somebody has to share it anew.
async fn revoke_account(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<(StatusCode, Json<Value>)> {
    admin(&caller)?;
    let (b, _held) = s.said::<Revoke>(&Who::the_operator(), req).await?;
    let Some(before) = stamp::parse_iso_micros(&b.before) else {
        return Err(bad(format!("{:?} is not a time", b.before)));
    };
    if b.account.trim().is_empty() || b.org.trim().is_empty() {
        return Err(bad("it takes an account and an organization"));
    }
    s.on_db(move |db| {
        let tx = begin(db)?;
        // Who left twice left the last time.
        tx.execute(
            "INSERT INTO account_ends (account, org, before) VALUES (?1, ?2, ?3)
             ON CONFLICT (account, org) DO UPDATE SET before = MAX(before, excluded.before)",
            params![b.account, b.org, stamp::iso_of_micros(before)],
        )?;
        let sql = "SELECT c.n, c.id, c.name FROM cores c JOIN core_orgs o ON o.core = c.n
                    WHERE o.org = ?1 ORDER BY c.n";
        let cores: Vec<(i64, [u8; 32], String)> = tx
            .prepare(sql)?
            .query_map([&b.org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let (mut removed, mut ownerless, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
        for (n, id, name) in &cores {
            let core = CoreRef { n: *n, id, name };
            let theirs = identity::members_of(&tx, *n, &b.account, before)?;
            for (token, label) in &theirs {
                end_member(&tx, core, By::Admin("left the company"), token, label)?;
                removed.push(json!({ "core": name, "label": label }));
            }
            let owned = "SELECT 1 FROM members WHERE core = ?1 AND owner AND revoked_at IS NULL";
            if !theirs.is_empty() && !tx.prepare_cached(owned)?.exists([n])? {
                ownerless.push(name.clone());
            }
            let sql = "SELECT m.label FROM members m LEFT JOIN member_accounts a USING (token_hash)
                        WHERE m.core = ?1 AND m.revoked_at IS NULL AND a.account IS NULL
                          AND m.created_at < ?2 ORDER BY m.label";
            let mut stmt = tx.prepare_cached(sql)?;
            let given = params![n, stamp::iso_of_micros(before)];
            for label in stmt.query_map(given, |r| r.get::<_, String>(0))? {
                unknown.push(json!({ "core": name, "label": label? }));
            }
        }
        if !removed.is_empty() {
            let what = Action::AccountRevoke {
                account: b.account.clone(),
                org: b.org.clone(),
                members: removed.len() as u64,
            };
            audit::write(&tx, None, Some(&b.org), Actor::Admin, what, None)?;
        }
        let nobodys = "SELECT c.name FROM cores c LEFT JOIN core_orgs o ON o.core = c.n
                        WHERE o.core IS NULL AND c.account IS NULL ORDER BY c.n LIMIT 100";
        let nobodys: Vec<String> = match cores.is_empty() {
            true => tx
                .prepare(nobodys)?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            false => Vec::new(),
        };
        tx.commit()?;
        let is_done = unknown.is_empty() && nobodys.is_empty();
        let mut said = json!({
            "ok": is_done, "removed": removed, "without_owner": ownerless, "unknown": unknown,
        });
        if is_done {
            return Ok((StatusCode::OK, Json(said)));
        }
        if !nobodys.is_empty() {
            said["error"] = "this server has no core of that organization, and does not know \
                             whose some are, because they were made with its admin token. \
                             Somebody has to look whether they are theirs. A core that is \
                             shared with `crag login` says whose it is"
                .into();
            said["unknown_cores"] = nobodys.into();
            return Ok((StatusCode::CONFLICT, Json(said)));
        }
        said["error"] = "this server does not know whose some computers are, and they can be \
                         theirs. An owner can look with `crag core writers`, and remove one with \
                         `crag core remove-member`"
            .into();
        Ok((StatusCode::CONFLICT, Json(said)))
    })
    .await
}

// --- Which plan a core has

#[derive(Deserialize)]
struct Covered {
    covered: bool,
    error: Option<String>,
    #[serde(default)]
    seats: bool,
}

/// What a person is shown when the account service says no and not why.
fn ended(name: &str) -> String {
    format!(
        "the plan that kept {name} the same on every computer has ended. The notes are still on \
         each of them"
    )
}

fn no_plan<T>(no: String) -> Answer<T> {
    refuse(StatusCode::PAYMENT_REQUIRED, no)
}

/// Refuses entries to and from a core whose plan has ended (402). Asked before a push
/// is read and before a page is made. Without an account service every core is covered.
/// With one, nothing passes without its yes: when it does not answer, the last yes
/// stands for a day, and after that nothing passes until it does.
pub(super) async fn covers(s: &Server, member: &Member) -> Answer<Yes> {
    let said_now = |seats| Yes {
        seats,
        is_old: false,
    };
    let Some(service) = &s.parts.account.0 else {
        return Ok(said_now(false));
    };
    match service.said(&member.id) {
        Some(Plan {
            no: None, seats, ..
        }) => return Ok(said_now(seats)),
        Some(Plan { no: Some(no), .. }) => return no_plan(no),
        None => {}
    }
    let said = match service.is_silent() {
        true => Err("it did not answer a moment ago".into()),
        false => ask_of(s, member).await?,
    };
    let core = member.core;
    match said {
        Ok(Covered {
            covered: true,
            seats,
            ..
        }) => {
            if service.keep(member.id, None, seats) {
                let now = stamp::utcnow_iso();
                let sql = "INSERT OR REPLACE INTO core_plans (core, at) VALUES (?1, ?2)";
                s.on_db(move |db| Ok(db.execute(sql, params![core, now])?))
                    .await?;
            }
            Ok(said_now(seats))
        }
        Ok(Covered { error, .. }) => {
            let no = error.filter(|no| !no.trim().is_empty());
            let no = no.unwrap_or_else(|| ended(&member.name));
            if service.keep(member.id, Some(no.clone()), false) {
                let sql = "DELETE FROM core_plans WHERE core = ?1";
                s.on_db(move |db| Ok(db.execute(sql, [core])?)).await?;
            }
            no_plan(no)
        }
        Err(why) => {
            log(json!({ "event": "account service", "core": hex(&member.id), "why": why }));
            let since = stamp::now_micros().saturating_sub(GRACE.as_micros() as u64);
            let since = stamp::iso_of_micros(since);
            let sql = "SELECT 1 FROM core_plans WHERE core = ?1 AND at > ?2";
            let had = move |db: &mut Connection| {
                Ok(db.prepare_cached(sql)?.exists(params![core, since])?)
            };
            if s.on_db(had).await? {
                return Ok(Yes {
                    seats: false,
                    is_old: true,
                });
            }
            refuse(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "whether {} has a plan cannot be checked right now, so nothing was sent or \
                     received. Try again in a few minutes. The notes on this computer are all \
                     there",
                    member.name
                ),
            )
        }
    }
}

/// Asks the account service about a core. The inner error says why there is no answer.
async fn ask_of(s: &Server, member: &Member) -> Answer<std::result::Result<Covered, String>> {
    let path = format!("/v1/cores/covered/{}", hex(&member.id));
    let parts = s.parts.clone();
    let asked = tokio::task::spawn_blocking(move || parts.account.ask("GET", &path, None));
    Ok(match asked.await.map_err(failed)? {
        Ok(Some((200, said))) => serde_json::from_slice(&said)
            .map_err(|why| format!("its answer about a plan cannot be read: {why}")),
        Ok(Some((404, _))) => {
            Err("it has no GET /v1/cores/covered/<core id>, which this server asks".into())
        }
        Ok(answer) => {
            let status = answer.map_or(0, |(status, _)| status);
            Err(format!("it answered {status} about a plan"))
        }
        Err(why) => {
            if let Some(service) = &s.parts.account.0 {
                service.fell_silent();
            }
            Err(format!("{why:#}"))
        }
    })
}

// --- What it is told

/// What `POST /v1/cores/events` takes of this, if it is one of the four.
fn news(tx: &Transaction, told: &Told, org: &str) -> Answer<Option<Value>> {
    let (action, member) = match &told.did {
        Did::Made { .. } => ("created", None),
        Did::Invited { label } => ("invited", Some(*label)),
        Did::Removed { label } => ("removed", Some(*label)),
        Did::Deleted => ("deleted", None),
        _ => return Ok(None),
    };
    let (by, account) = match (&told.by, &told.did) {
        (By::Member(member), Did::Made { grant, .. }) => {
            let account = grant.map(|grant| grant.account.clone());
            (member.label.as_str(), account)
        }
        (By::Member(member), _) => (member.label.as_str(), of(tx, &member.who.token)?),
        (By::Admin(why), _) => (*why, None),
    };
    let mut said = json!({
        // Sent again, it is known by this.
        "id": hex(crag_crypto::random::<16>().map_err(failed)?.expose()),
        "org": org,
        "at": stamp::utcnow_iso(),
        "core": told.core.name,
        "action": action,
        "by": by,
    });
    if let Some(account) = account {
        said["account"] = account.into();
    }
    if let Some(member) = member {
        said["member"] = member.into();
    }
    Ok(Some(said))
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    let core = told.core.n;
    if let Did::Made {
        grant: Some(Grant { org: Some(org), .. }),
        ..
    } = &told.did
    {
        let sql = "INSERT INTO core_orgs (core, org) VALUES (?1, ?2)";
        tx.execute(sql, params![core, org])?;
    }
    if let Some(org) = org_of(tx, core)? {
        if let Some(said) = news(tx, told, &org)? {
            let sql = "INSERT INTO account_news (said) VALUES (?1)";
            tx.execute(sql, [said.to_string()])?;
        }
    }
    if let Did::Deleted = told.did {
        for table in ["core_orgs", "core_plans"] {
            tx.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [core])?;
        }
    }
    Ok(())
}

/// Tells the account service what happened that it asked to be told, until it says it
/// has it, for as long as the server runs.
pub(super) async fn keep_up(s: Server) {
    let Some(service) = &s.parts.account.0 else {
        return;
    };
    let mut changed = s.parts.changed.subscribe();
    let first = service.stands.again;
    let mut wait = first;
    loop {
        match send_news(&s).await {
            Ok(()) => {
                wait = first;
                if changed.changed().await.is_err() {
                    return;
                }
            }
            Err(why) => {
                log(json!({ "event": "account service", "why": why }));
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(WAIT);
            }
        }
    }
}

/// Sends what waits, the oldest first, until there is none or it is not taken.
async fn send_news(s: &Server) -> std::result::Result<(), String> {
    loop {
        let next = |db: &mut Connection| {
            let sql = "SELECT id, said FROM account_news ORDER BY id LIMIT 1";
            let next = db.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?)));
            Ok(next.optional()?)
        };
        let next: Option<(i64, String)> = s.on_db(next).await.map_err(|why| why.1)?;
        let Some((id, said)) = next else {
            return Ok(());
        };
        let body: Value = serde_json::from_str(&said).map_err(|why| why.to_string())?;
        let parts = s.parts.clone();
        let sent = tokio::task::spawn_blocking(move || {
            parts.account.ask("POST", "/v1/cores/events", Some(&body))
        });
        let status = match sent.await.map_err(|why| why.to_string())? {
            Ok(answer) => answer.map_or(0, |(status, _)| status),
            Err(why) => return Err(format!("{why:#}")),
        };
        match status {
            200..=299 => {}
            // It has no such organization, or will never take it in this form. The rest
            // must not wait for that. This server's own log has it.
            400 | 404 | 413 | 422 => log(json!({
                "event": "account service",
                "why": format!("it does not take an event ({status}), which is left out: {said}"),
            })),
            _ => {
                return Err(format!(
                    "it answered {status} to an event: it is sent again"
                ))
            }
        }
        let gone = move |db: &mut Connection| {
            Ok(db.execute("DELETE FROM account_news WHERE id = ?1", [id])?)
        };
        s.on_db(gone).await.map_err(|why| why.1)?;
    }
}

/// An account service at this address, whose answers are asked for each time.
#[cfg(test)]
pub(super) fn for_test(url: &str) -> Accounts {
    let stands = Stands {
        yes: Duration::ZERO,
        no: Duration::ZERO,
        silent: Duration::ZERO,
        again: Duration::from_millis(10),
    };
    Accounts::at(url, super::ADMIN, stands)
}

#[cfg(test)]
mod tests {
    use super::super::audit::tests::feed;
    use super::super::company::tests::{until, why, How, Office, USUAL};
    use super::super::tests::{Ledger, OWNER};
    use super::super::ADMIN;
    use super::*;
    use axum::body::Bytes;
    use axum::http::{header, HeaderMap, Method, Uri};
    use crag_core::record::Sealer;
    use crag_crypto::encoding::base64url;
    use crag_crypto::{Message, PublicKey};
    use crag_record::seal::Envelope;
    use std::sync::Arc;

    /// crag.sh in memory: what it says of plans, and what it was told. It takes an event
    /// in the form of `src/api/audit.ts` and no other.
    #[derive(Clone, Default)]
    struct Crag {
        plan: Arc<Mutex<(u16, String)>>,
        /// What it answers to the next events, before it takes them.
        refuses: Arc<Mutex<Vec<u16>>>,
        told: Arc<Mutex<Vec<Value>>>,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Crag {
        /// Starts it and gives its address.
        fn start(&self) -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            listener.set_nonblocking(true).unwrap();
            let crag = self.clone();
            std::thread::spawn(move || {
                let mut rt = tokio::runtime::Builder::new_current_thread();
                rt.enable_all().build().unwrap().block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    let service = Router::new().fallback(Crag::answer).with_state(crag);
                    axum::serve(listener, service).await.unwrap();
                });
            });
            url
        }

        async fn answer(
            State(crag): State<Crag>,
            method: Method,
            uri: Uri,
            headers: HeaderMap,
            body: Bytes,
        ) -> (StatusCode, String) {
            let say = |status: u16, body: String| (StatusCode::from_u16(status).unwrap(), body);
            let given = headers.get(header::AUTHORIZATION).unwrap();
            assert_eq!(given.to_str().unwrap(), format!("Bearer {ADMIN}"));
            let path = uri.path().to_string();
            crag.asked.lock().unwrap().push(format!("{method} {path}"));
            if path.starts_with("/v1/cores/covered/") {
                let (status, said) = crag.plan.lock().unwrap().clone();
                return say(status, said);
            }
            assert_eq!(
                (method.as_str(), path.as_str()),
                ("POST", "/v1/cores/events")
            );
            let refuses = crag.refuses.lock().unwrap().pop();
            let event: Value = serde_json::from_slice(&body).unwrap();
            crag.told.lock().unwrap().push(event.clone());
            if let Some(status) = refuses {
                return say(status, "{}".into());
            }
            let known = [
                "id", "org", "at", "core", "action", "by", "account", "member",
            ];
            let event = event.as_object().unwrap();
            assert!(
                event.keys().all(|key| known.contains(&key.as_str())),
                "{event:?}"
            );
            let text = |key: &str| event[key].as_str().unwrap();
            assert!(["created", "invited", "removed", "deleted"].contains(&text("action")));
            let has_member = ["invited", "removed"].contains(&text("action"));
            assert_eq!(event.contains_key("member"), has_member);
            assert!(stamp::parse_iso_micros(text("at")).is_some());
            assert!((1..=100).contains(&text("id").len()) && (1..=64).contains(&text("by").len()));
            say(200, json!({ "ok": true }).to_string())
        }

        fn says(&self, status: u16, said: &str) {
            *self.plan.lock().unwrap() = (status, said.into());
        }

        /// What it was told so far, each in a few words.
        fn heard(&self) -> Vec<String> {
            let told = self.told.lock().unwrap();
            let words = |event: &Value| {
                let text = |key: &str| event[key].as_str().unwrap_or("-").to_string();
                ["core", "action", "member", "by", "account"]
                    .map(text)
                    .join(" ")
            };
            told.iter().map(words).collect()
        }
    }

    const YES: &str = r#"{"covered":true}"#;

    fn office(name: &str, crag: &Crag) -> Office {
        let url = crag.start();
        let how = How {
            accounts: Some(&url),
            ..USUAL
        };
        Office::with(name, how)
    }

    fn push(office: &Office, sealed: &Envelope) -> (u16, Value) {
        let ana = office.bed.ana.sealer();
        office.bed.push(OWNER, &ana, std::slice::from_ref(sealed))
    }

    // --- Plans

    /// "They stop syncing. Every computer keeps its own copy." And it starts again by
    /// itself.
    #[test]
    fn entries_go_nowhere_once_the_plan_has_ended() {
        let crag = Crag::default();
        crag.says(200, YES);
        let office = office("plan", &crag);
        let sealed = office.says("Prices include tax.");
        assert_eq!(office.pulls(OWNER).0, 200);
        let asked = format!("GET /v1/cores/covered/{}", office.bed.ana.id);
        assert!(crag.asked.lock().unwrap().contains(&asked));

        for (said, shown) in [
            (
                r#"{"covered":false,"error":"To sync again, start a plan at https://crag.sh"}"#,
                "To sync again, start a plan at https://crag.sh",
            ),
            (
                r#"{"covered":false}"#,
                "the plan that kept acme/backend the same on every computer has ended. The notes \
                 are still on each of them",
            ),
        ] {
            crag.says(200, said);
            let ana = office.bed.ana.sealer();
            let bytes = sealed.to_bytes();
            for refused in [
                office.pulls(OWNER),
                push(&office, &sealed),
                office.bed.send("/v2/restore", OWNER, &ana, &bytes),
            ] {
                assert_eq!((refused.0, why(&refused)), (402, shown));
            }
        }
        // They can still delete what they have there.
        assert_eq!(office.forgets(OWNER, &sealed).0, 200);
        crag.says(200, YES);
        assert_eq!(office.pulls(OWNER).0, 200);
    }

    /// Those who pay do not stop for a fault that is not theirs, and nobody goes on for
    /// ever without a yes.
    #[test]
    fn a_yes_stands_for_a_day_when_the_account_service_does_not_answer() {
        let crag = Crag::default();
        crag.says(200, YES);
        let office = office("no-answer", &crag);
        let sealed = office.says("Prices include tax.");
        let faults = [
            (500, "{}"),
            (404, r#"{"error":"not found"}"#),
            (401, "{}"),
            (200, "<html>"),
            (200, r#"{"covered":"yes"}"#),
            (204, ""),
        ];
        for (status, said) in faults {
            crag.says(status, said);
            assert_eq!(office.pulls(OWNER).0, 200, "{status} {said}");
        }
        let day = GRACE.as_micros() as u64;
        let long_ago = stamp::iso_of_micros(stamp::now_micros() - day - 1);
        let sql = "UPDATE core_plans SET at = ?1";
        assert_eq!(office.bed.db.execute(sql, [long_ago]).unwrap(), 1);
        for (status, said) in faults {
            crag.says(status, said);
            for refused in [office.pulls(OWNER), push(&office, &sealed)] {
                assert_eq!(refused.0, 503, "{status} {said}");
                let shown = "whether acme/backend has a plan cannot be checked right now, so \
                             nothing was sent or received. Try again in a few minutes. The notes \
                             on this computer are all there";
                assert_eq!(why(&refused), shown);
            }
        }
        // A no is a no, also when the service falls silent right after it.
        let sql = "UPDATE core_plans SET at = ?1";
        let now = stamp::utcnow_iso();
        assert_eq!(office.bed.db.execute(sql, [now]).unwrap(), 1);
        for (status, said, answer) in [
            (500, "", 200),
            (200, r#"{"covered":false}"#, 402),
            (500, "", 503),
        ] {
            crag.says(status, said);
            assert_eq!(office.pulls(OWNER).0, answer);
        }
    }

    #[test]
    fn a_core_that_never_had_a_yes_waits_for_one() {
        // Nobody listens there.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let how = How {
            accounts: Some(&url),
            ..USUAL
        };
        let office = Office::with("never", how);
        assert_eq!(office.pulls(OWNER).0, 503);
        // Without an account service there is nothing to ask.
        let own = Office::new("own-server");
        assert_eq!(own.pulls(OWNER).0, 200);
    }

    /// Every computer asks every few minutes, and the account service is asked for a
    /// core once a minute at most.
    #[test]
    fn an_answer_stands_for_a_while() {
        let service = Accounts::at("http://127.0.0.1:9", "t", STANDS).0.unwrap();
        let core = [7; 32];
        assert!(service.said(&core).is_none());
        assert!(
            service.keep(core, None, false),
            "the first yes is written down"
        );
        assert!(
            !service.keep(core, None, false),
            "and not again for an hour"
        );
        assert_eq!(service.said(&core).unwrap().no, None);
        assert!(service.keep(core, Some("ended".into()), false));
        assert!(!service.keep(core, Some("ended".into()), false));
        assert_eq!(service.said(&core).unwrap().no.unwrap(), "ended");
        assert!(
            service.keep(core, None, false),
            "it is written down once more"
        );
        let mut plans = service.plans.lock().unwrap();
        let plan = plans.get_mut(&core).unwrap();
        plan.asked = plan.asked.checked_sub(STANDS.yes).unwrap();
        drop(plans);
        assert!(service.said(&core).is_none());
    }

    // --- What it is told

    #[test]
    fn the_account_service_is_told_who_can_reach_a_companys_core() {
        let crag = Crag::default();
        crag.says(200, YES);
        let office = office("news", &crag);
        let bed = &office.bed;
        until("that it was made", || crag.heard().len() == 1);
        // It is busy, and then it has an accident. Sent again it is the same event.
        *crag.refuses.lock().unwrap() = vec![500, 429];
        bed.member("josh", 2);
        until("that josh was invited", || crag.heard().len() == 4);
        let ids: Vec<Value> = {
            let told = crag.told.lock().unwrap();
            told.iter().map(|event| event["id"].clone()).collect()
        };
        assert_ne!(ids[0], ids[1]);
        assert_eq!((&ids[1], &ids[1]), (&ids[2], &ids[3]));
        crag.told.lock().unwrap().truncate(1);

        // It knows no such organization: that one is left out, and the next one goes.
        *crag.refuses.lock().unwrap() = vec![404];
        assert_eq!(bed.invite("emily", "invite emily", 1).0, 200);
        assert_eq!(bed.rotate(OWNER, 1, &["laptop"]).0, 200);
        let own = Ledger::new(7, "sarah/notes");
        assert_eq!(office.make(&own, "her own token", "sarah", None, 0).0, 200);
        let body = crate::wire::Delete { core: bed.ana.id.0 };
        assert_eq!(bed.post("/v2/cores/delete", OWNER, &body).0, 200);
        until("the rest", || crag.heard().len() == 5);
        let mut heard = crag.heard();
        heard[2..4].sort();
        assert_eq!(
            heard,
            [
                "acme/backend created - laptop sarah",
                "acme/backend invited emily laptop sarah",
                "acme/backend removed emily laptop sarah",
                "acme/backend removed josh laptop sarah",
                "acme/backend deleted - laptop sarah",
            ],
            "and nothing of a core that is her own"
        );
        until("nothing waits", || {
            bed.one("SELECT COUNT(*) FROM account_news") == 0
        });
        assert_eq!(bed.one("SELECT COUNT(*) FROM core_orgs"), 0);
    }

    // --- Who left

    /// The time it is now, as crag.sh writes it.
    fn moment() -> String {
        let now = stamp::iso_of_micros(stamp::now_micros() + 1);
        now.replace("+00:00", "Z")
    }

    fn revoke(office: &Office, token: &str, account: &str, before: &str) -> (u16, Value) {
        let body = json!({ "account": account, "org": "acme", "before": before });
        office.bed.post("/v1/admin/revoke-account", token, &body)
    }

    /// What the account service signs of whose a computer is, so many seconds ago.
    fn seat_of(office: &Office, key: &Sealer, account: &str, ago: i64) -> String {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let seat = json!({
            "aud": "crag-cores", "seat": true, "core": office.bed.ana.id.to_string(),
            "key": PublicKey::Ed25519(key.signer().verifying_key()).to_string(),
            "account": account, "login": account, "iat": now - ago, "exp": now + 300,
        });
        let seat = serde_json::to_vec(&seat).unwrap();
        let signature = office.service.sign(Message::external(&seat));
        format!("{}.{}", base64url(&seat), base64url(&signature))
    }

    /// Lets a computer in under this label, which is its token as well. The account service
    /// says whose it is.
    fn joins(office: &Office, label: &str, seed: u8, account: &str) -> Sealer {
        let (key, invite) = (office.bed.key(seed), format!("invite {label}"));
        assert_eq!(office.bed.invite(label, &invite, 1).0, 200);
        let seat = Some(seat_of(office, &key, account, 0));
        let joined = office.bed.join_as(&invite, label, &key, seat);
        assert_eq!(joined, (200, json!({})));
        key
    }

    /// "Somebody leaves: they are signed out everywhere, their computers too."
    #[test]
    fn whoever_leaves_is_out_at_once_on_every_computer() {
        let office = Office::new("leaves");
        let bed = &office.bed;
        let start = moment();
        // Whoever says whose a computer is gives the time in seconds.
        std::thread::sleep(Duration::from_millis(1100));
        let people = [
            ("josh", 2, "josh"),
            ("josh-desktop", 3, "josh"),
            ("emily", 4, "emily"),
        ];
        let sealers = people.map(|(label, seed, of)| (label, joins(&office, label, seed, of)));
        let own = Ledger::new(7, "josh/notes");
        let own_token = "his own token";
        assert_eq!(office.make(&own, own_token, "josh", None, 0).0, 200);
        let sealed = office.says("Prices include tax.");

        // Somebody was taken back since they left: what they got after that stands.
        let start = start.as_str();
        let none = revoke(&office, ADMIN, "josh", start);
        assert_eq!((none.0, &none.1["removed"]), (200, &json!([])));
        assert_eq!(office.pulls("josh").0, 200);

        let gone = revoke(&office, ADMIN, "josh", &moment());
        assert_eq!(
            gone,
            (
                200,
                json!({
                    "ok": true, "without_owner": [], "unknown": [],
                    "removed": [
                        { "core": "acme/backend", "label": "josh" },
                        { "core": "acme/backend", "label": "josh-desktop" },
                    ],
                })
            )
        );
        for (label, sealer) in &sealers[..2] {
            let push = bed.push(label, sealer, &[]);
            let forget = office.forgets(label, &sealed);
            let keys = bed.get("/v2/keys", label, &[]);
            let codes = [office.pulls(label).0, push.0, forget.0, keys.0];
            assert_eq!(codes, [401; 4], "{label}");
            // Nor by the invite they once came with.
            assert_eq!(bed.join(&format!("invite {label}"), "again", sealer).0, 401);
        }
        let left = "SELECT COUNT(*) FROM key_envelopes WHERE label LIKE 'josh%'";
        assert_eq!(
            bed.one(left),
            0,
            "the keys that were left for them are gone"
        );
        assert_eq!(office.all("emily"), [sealed]);
        // What is his own stays his.
        let url = format!("{}/v2/pull", bed.url);
        let req = ureq::get(&url).query("core", &own.id.to_string());
        let req = req.set("authorization", &format!("Bearer {own_token}"));
        assert_eq!(req.call().unwrap().status(), 200);
        // It is asked until it answers, and once more changes nothing.
        let again = revoke(&office, ADMIN, "josh", &moment());
        assert_eq!(again.1["removed"], json!([]));

        let fed = feed(&office, ADMIN, "org=acme");
        let codes = fed.codes();
        let told = ["core.member.remove", "core.member.remove", "account.revoke"];
        assert_eq!(codes[codes.len() - 4..codes.len() - 1], told);
        let shut_out = &fed.events[fed.events.len() - 2];
        assert_eq!(
            (&shut_out["class_name"], &shut_out["activity_name"]),
            (&json!("Account Change"), &json!("Disable"))
        );
        assert_eq!(shut_out["user"]["uid"], "josh");
        let log = bed.log();
        assert!(log.contains(&"left the company: removed josh-desktop".to_string()));
    }

    #[test]
    fn a_grant_from_before_somebody_left_makes_nothing() {
        let office = Office::new("old-grant");
        let left = revoke(&office, ADMIN, "josh", &moment());
        assert_eq!(left.0, 200);
        let core = Ledger::new(7, "acme/notes");
        let make =
            |org: Option<&str>, ago: i64| office.make(&core, "a token josh made", "josh", org, ago);
        let refused = make(Some("acme"), 60);
        assert_eq!(refused.0, 403);
        assert!(why(&refused).starts_with("you left the team that acme/notes is for"));
        assert_eq!(office.bed.one("SELECT COUNT(*) FROM cores"), 1);
        // For what is theirs alone, or another company's, it says nothing.
        assert_eq!(make(None, 60).0, 200);
        let other = Ledger::new(8, "initech/notes");
        let made = office.make(&other, "another token", "josh", Some("initech"), 60);
        assert_eq!(made.0, 200);
        // They are back.
        std::thread::sleep(Duration::from_millis(1100));
        let back = Ledger::new(9, "acme/more");
        assert_eq!(
            office
                .make(&back, "a third token", "josh", Some("acme"), 0)
                .0,
            200
        );

        let db = &office.bed.db;
        let has_left = |account: &str, org: &str, at: Option<i64>| {
            super::has_left(db, account, org, at).unwrap_or_else(|why| panic!("{}", why.1))
        };
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        assert!(
            has_left("josh", "acme", None),
            "it does not say when it was signed"
        );
        assert!(has_left("josh", "acme", Some(now - 60)));
        assert!(!has_left("josh", "acme", Some(now + 1)));
        assert!(!has_left("josh", "initech", None) && !has_left("sarah", "acme", None));
    }

    /// An invite names nobody. So one that somebody never opened would let them in again
    /// after they left, for as long as it is open.
    #[test]
    fn whoever_left_comes_back_with_no_invite_they_still_have() {
        let crag = Crag::default();
        crag.says(200, YES);
        let office = office("still-open", &crag);
        let bed = &office.bed;
        let invite = |label: &str| {
            let token = format!("invite {label}");
            assert_eq!(bed.invite(label, &token, 1).0, 200);
            token
        };
        let (tablet, phone) = (bed.key(2), bed.key(3));
        let said_before = seat_of(&office, &tablet, "josh", 60);
        let left = revoke(&office, ADMIN, "josh", &moment());
        assert_eq!(left.0, 200);
        let open = invite("tablet");
        let refused = bed.join_as(&open, "tablet", &tablet, Some(said_before));
        assert_eq!(refused.0, 403);
        let said = "you left the team that acme/backend is for since this was allowed.";
        assert!(why(&refused).starts_with(said), "{refused:?}");

        // While the account service says of nobody whose their computer is, they come in and
        // are named to the owner. Once it does, nobody comes into a company's core without.
        assert_eq!(bed.join(&invite("phone"), "phone", &phone).0, 200);
        crag.says(200, r#"{"covered":true,"seats":true}"#);
        let refused = bed.join(&open, "tablet", &tablet);
        assert_eq!(refused.0, 403);
        assert!(
            why(&refused).ends_with("run `crag login` first"),
            "{refused:?}"
        );
        // Nor while it does not answer, whatever it said last. Those who are in go on.
        crag.says(500, "{}");
        let refused = bed.join(&open, "tablet", &tablet);
        assert_eq!(refused.0, 503);
        assert!(
            why(&refused).contains("nobody can say now whose this computer is"),
            "{refused:?}"
        );
        assert_eq!(office.pulls(OWNER).0, 200);
        crag.says(200, r#"{"covered":true,"seats":true}"#);
        // They are back, and crag.sh says so.
        std::thread::sleep(Duration::from_millis(1100));
        let back = Some(seat_of(&office, &tablet, "josh", 0));
        assert_eq!(bed.join_as(&open, "tablet", &tablet, back).0, 200);

        // A core of one's own is nobody else's business.
        let own = Ledger::new(7, "sarah/notes");
        assert_eq!(office.make(&own, "hers", "sarah", None, 0).0, 200);
        let of = Member {
            core: 2,
            id: own.id.0,
            name: "sarah/notes".into(),
            label: "tablet".into(),
            is_owner: false,
            only_reads: false,
            acting: None,
            who: Who::the_operator(),
        };
        let mut db = Connection::open(bed.dir.join("cores.db")).unwrap();
        for (seats, is_old) in [(true, false), (false, true)] {
            let yes = Yes { seats, is_old };
            assert!(lets_in(&db.transaction().unwrap(), &of, None, yes).is_ok());
        }
    }

    /// Whoever made a core can leave as well. The others go on, and somebody has to be
    /// told that nobody can give it a new key.
    #[test]
    fn a_core_without_an_owner_is_named() {
        let office = Office::new("ownerless");
        joins(&office, "josh", 2, "josh");
        let sealed = office.says("Prices include tax.");
        let gone = revoke(&office, ADMIN, "sarah", &moment());
        assert_eq!(
            (gone.0, &gone.1["without_owner"]),
            (200, &json!(["acme/backend"]))
        );
        assert_eq!(office.pulls(OWNER).0, 401);
        assert_eq!(office.all("josh"), [sealed]);
    }

    /// crag.sh stops asking, and stops telling the owner to look, once this server says
    /// that it is done. It says so only when it knows.
    #[test]
    fn it_does_not_say_somebody_is_out_when_it_cannot_tell() {
        let office = Office::new("unknown");
        let before_him = moment();
        office.bed.member("somebody", 2);
        joins(&office, "josh", 3, "josh");
        let gone = revoke(&office, ADMIN, "josh", &moment());
        assert_eq!(gone.0, 409);
        assert!(why(&gone).contains("does not know whose some computers are"));
        let one = |label: &str| json!([{ "core": "acme/backend", "label": label }]);
        assert_eq!(
            (&gone.1["removed"], &gone.1["unknown"]),
            (&one("josh"), &one("somebody"))
        );
        assert_eq!(
            office.pulls("josh").0,
            401,
            "what it knows is done all the same"
        );
        assert_eq!(office.pulls("somebody").0, 200);
        // Whoever came after they left is not them.
        assert_eq!(revoke(&office, ADMIN, "josh", &before_him).0, 200);
        // The owner has looked.
        assert_eq!(office.bed.rotate(OWNER, 1, &["laptop"]).0, 200);
        assert_eq!(revoke(&office, ADMIN, "josh", &moment()).0, 200);
    }

    /// The two times that are compared are both of the account service's clock. A server
    /// that is ahead of it would take somebody for one who came after they had left.
    #[test]
    fn a_server_with_a_fast_clock_lets_nobody_stay() {
        let office = Office::new("fast-clock");
        let key = office.bed.key(2);
        let token = "invite josh";
        assert_eq!(office.bed.invite("josh", token, 1).0, 200);
        let seat = seat_of(&office, &key, "josh", 60);
        assert_eq!(office.bed.join_as(token, "josh", &key, Some(seat)).0, 200);
        // They left half a minute ago by crag.sh's clock, after they had joined by it, and
        // this server is a minute ahead.
        let left = stamp::iso_of_micros(stamp::now_micros() - 30_000_000);
        let gone = revoke(&office, ADMIN, "josh", &left);
        assert_eq!(
            (gone.0, &gone.1["removed"]),
            (200, &json!([{ "core": "acme/backend", "label": "josh" }]))
        );
        assert_eq!(office.pulls("josh").0, 401);
    }

    /// A core that was made with the admin token belongs to nobody this server can name.
    /// Then it does not say that somebody is out of everything.
    #[test]
    fn cores_of_nobody_known_are_named_when_somebody_leaves() {
        let office = Office::new("nobodys");
        let bed = &office.bed;
        bed.db.execute("DELETE FROM core_orgs", []).unwrap();
        bed.db
            .execute("UPDATE cores SET account = NULL", [])
            .unwrap();
        let gone = revoke(&office, ADMIN, "josh", &moment());
        assert_eq!(gone.0, 409);
        assert_eq!(gone.1["unknown_cores"], json!(["acme/backend"]));
        assert!(why(&gone).contains("made with its admin token"));
        // One whose account is known and is no organization's is theirs, and no question.
        bed.db
            .execute("UPDATE cores SET account = 'sarah'", [])
            .unwrap();
        assert_eq!(revoke(&office, ADMIN, "josh", &moment()).0, 200);
    }

    #[test]
    fn only_the_account_service_ends_an_account() {
        let office = Office::new("who-ends");
        for (token, before, status) in [
            (OWNER, moment(), 401),
            ("nobody", moment(), 401),
            (ADMIN, "yesterday".into(), 400),
        ] {
            assert_eq!(revoke(&office, token, "sarah", &before).0, status);
        }
        let blank = json!({ "account": " ", "org": "acme", "before": moment() });
        let refused = office.bed.post("/v1/admin/revoke-account", ADMIN, &blank);
        assert_eq!(refused.0, 400);
        assert_eq!(office.pulls(OWNER).0, 200);
    }
}
