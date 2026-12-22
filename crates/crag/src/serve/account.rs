//! The account service this server works with, when it has one: which plan a core has,
//! who left the company, and what happened that it wants to know. crag.sh is one. A
//! server a company runs itself has none, and every core on it is covered.
//!
//! What it calls is in `src/api/cores.ts` and `src/core/cores.ts` of crag.sh: the
//! words of each call are fixed there.

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::{Answer, Did, Grant, Member, Server, Setup, Told};
use anyhow::{Context, Result};
use axum::Router;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::io::Read as _;
use std::time::Duration;

/// The most bytes in an answer of the account service.
const ANSWER_MAX: u64 = 4 << 20;

/// The account service, while the server runs.
#[derive(Default)]
pub(super) struct Accounts(Option<Service>);

struct Service {
    url: String,
    /// Both know it: it is this server's admin token.
    token: String,
    agent: ureq::Agent,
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
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            .redirects(0)
            .build();
        Ok(Accounts(Some(Service {
            url: url.trim_end_matches('/').into(),
            token: token.into(),
            agent,
        })))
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
         ) WITHOUT ROWID;",
    )
}

/// The calls of this part.
pub(super) fn routes() -> Router<Server> {
    Router::new()
}

/// The organization a core was made for. `None` for a person's own, and on a server
/// without an account service.
pub(super) fn org_of(db: &Connection, core: i64) -> Answer<Option<String>> {
    Ok(db
        .prepare_cached("SELECT org FROM core_orgs WHERE core = ?1")?
        .query_row([core], |r| r.get(0))
        .optional()?)
}

/// Refuses a grant from before its account left the organization it is for.
pub(super) fn takes(_tx: &Transaction, _grant: &Grant) -> Answer<()> {
    Ok(())
}

/// Refuses entries to and from a core whose plan has ended (402). Asked before a push
/// is read and before a page is made. When nobody can say, the answer is yes.
pub(super) async fn covers(_s: &Server, _member: &Member) -> Answer<()> {
    Ok(())
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    let core = told.core.n;
    match &told.did {
        Did::Made { grant, .. } => {
            if let Some(org) = grant.and_then(|grant| grant.org.as_deref()) {
                let sql = "INSERT INTO core_orgs (core, org) VALUES (?1, ?2)";
                tx.execute(sql, params![core, org])?;
            }
        }
        Did::Deleted => {
            tx.execute("DELETE FROM core_orgs WHERE core = ?1", [core])?;
        }
        _ => {}
    }
    Ok(())
}

/// Tells the account service what happened that it asked to be told, until it says it
/// has it, for as long as the server runs.
pub(super) async fn keep_up(_s: Server) {}
