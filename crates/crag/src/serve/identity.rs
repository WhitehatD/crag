//! Who is asking, when it is more than a token: a person whose computers are known
//! to be theirs, a job, an agent. Each signs in with a proof (crag-principal), and is
//! then a member like any other, with who vouches for it beside the label.
//!
//! It also keeps which account is behind a member, for an account service.

// Goes with the last body here that is not there yet.
#![allow(dead_code)]

use super::{not_built, refuse, Answer, Caller, Did, Server, Setup, Told};
use crate::wire::{public_log, team};
use anyhow::Result;
use axum::http::StatusCode;
use axum::Router;
use crag_core::store::stamp;
use crag_principal::{Action, PrincipalChain};
use rusqlite::{params, Connection, Transaction};

/// What checks the proofs, while the server runs.
#[derive(Default)]
pub(super) struct Identity;

impl Identity {
    pub(super) fn open(_setup: &Setup) -> Result<Identity> {
        Ok(Identity)
    }
}

/// What somebody was granted who signed in with a proof.
pub(super) struct Acting {
    /// Who it is, from whom it is done for down to whoever does it. This server
    /// checked every link that has an issuer.
    pub(super) chain: PrincipalChain,
    pub(super) rights: Vec<Action>,
    /// The rules that allowed it, for the audit log.
    pub(super) policies: Vec<String>,
}

/// Run at every start, on a file from before as well.
pub(super) fn tables(tx: &Transaction) -> rusqlite::Result<()> {
    tx.execute_batch(
        "-- The account behind a member, where an account service said so.
         CREATE TABLE IF NOT EXISTS member_accounts (
             token_hash BLOB    PRIMARY KEY,
             core       INTEGER NOT NULL,
             account    TEXT    NOT NULL,
             since      TEXT    NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_member_accounts ON member_accounts (account, core);
         -- What was granted for a proof, by the hash of the token that stands for it.
         -- `granted` is JSON, `expires_at` in seconds since the epoch.
         CREATE TABLE IF NOT EXISTS sessions (
             token_hash BLOB    PRIMARY KEY,
             core       INTEGER NOT NULL,
             granted    TEXT    NOT NULL,
             expires_at INTEGER NOT NULL
         ) WITHOUT ROWID;",
    )
}

/// The calls of this part ([`crate::wire::identity`]).
pub(super) fn routes() -> Router<Server> {
    Router::new()
}

/// Whether anybody may make this call: whoever signs in has no token yet.
pub(super) fn is_open(_path: &str) -> bool {
    false
}

/// Who a token belongs to that is neither a member's nor an invite's.
pub(super) fn known(_db: &Connection, _token: &[u8; 32]) -> Answer<Option<Caller>> {
    Ok(None)
}

/// What a call does to a core. One that is not here is for a member's own token
/// alone.
fn needs(path: &str) -> Option<Action> {
    Some(match path {
        "/v2/keys" | "/v2/pull" | public_log::PROOFS | team::FETCH | team::PUBLISH => Action::Read,
        "/v2/push" | "/v2/forget" | "/v2/writers" => Action::Append,
        "/v2/members"
        | "/v2/rotate"
        | "/v2/restore"
        | "/v2/forgotten"
        | "/v2/events"
        | "/v2/cores/delete"
        | team::START
        | team::KEY_PACKAGE
        | team::POST
        | team::OUT => Action::Admin,
        _ => return None,
    })
}

/// Refuses a call that whoever signed in with a proof was not granted, before any of
/// it is read. A member's own token is asked nothing here: what that may do is in
/// each call.
pub(super) fn allows(caller: &Caller, path: &str) -> Answer<()> {
    let Caller::Member(member) = caller else {
        return Ok(());
    };
    let Some(acting) = &member.acting else {
        return Ok(());
    };
    match needs(path) {
        Some(action) if acting.rights.contains(&action) => Ok(()),
        Some(action) => refuse(
            StatusCode::FORBIDDEN,
            format!("what you signed in for does not allow {action}"),
        ),
        None => refuse(
            StatusCode::FORBIDDEN,
            "this call takes the token of a member",
        ),
    }
}

/// The account an account service says is behind whoever joins a core, from what the
/// invited machine brought of it ([`crate::wire::Join::account`]).
pub(super) fn account_of(
    _s: &Server,
    said: Option<&str>,
    _core: &[u8; 32],
) -> Answer<Option<String>> {
    match said {
        None => Ok(None),
        Some(_) => Err(not_built("reading whose account joins a core")),
    }
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    let core = told.core.n;
    match &told.did {
        Did::Made {
            token,
            grant: Some(grant),
            ..
        } => belongs(tx, core, token, &grant.account)?,
        Did::Joined {
            token,
            account: Some(account),
        } => belongs(tx, core, token, account)?,
        Did::Deleted => {
            for table in ["member_accounts", "sessions"] {
                tx.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [core])?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn belongs(tx: &Transaction, core: i64, token: &[u8; 32], account: &str) -> Answer<()> {
    tx.execute(
        "INSERT OR REPLACE INTO member_accounts (token_hash, core, account, since)
         VALUES (?1, ?2, ?3, ?4)",
        params![token, core, account, stamp::utcnow_iso()],
    )?;
    Ok(())
}

/// The members of a core that an account got before `before`, in microseconds since the
/// epoch, by the hash of the token and the label.
pub(super) fn members_of(
    tx: &Transaction,
    core: i64,
    account: &str,
    before: u64,
) -> Answer<Vec<([u8; 32], String)>> {
    let mut stmt = tx.prepare_cached(
        "SELECT m.token_hash, m.label
           FROM member_accounts a JOIN members m ON m.token_hash = a.token_hash
          WHERE a.account = ?1 AND a.core = ?2 AND a.since < ?3 AND m.revoked_at IS NULL
          ORDER BY m.label",
    )?;
    let before = stamp::iso_of_micros(before);
    let found = stmt.query_map(params![account, core, before], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })?;
    Ok(found.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::super::{Member, Who};
    use super::*;
    use crag_principal::{ChainLink, Kind};
    use std::sync::Arc;

    fn acting(rights: &[Action]) -> Caller {
        let link = ChainLink::self_asserted(Kind::Person, "sarah");
        Caller::Member(Member {
            core: 1,
            id: [7; 32],
            name: "acme/backend".into(),
            label: "laptop".into(),
            is_owner: true,
            acting: Some(Arc::new(Acting {
                chain: PrincipalChain::new(vec![link]).unwrap(),
                rights: rights.to_vec(),
                policies: vec![],
            })),
            who: Who {
                token: [1; 32],
                account: String::new(),
            },
        })
    }

    /// Somebody can have been taken back since they left: what they got after that
    /// stands.
    #[test]
    fn an_accounts_members_are_found_by_when_it_got_them() {
        let mut db = super::super::open_db(std::path::Path::new(":memory:")).unwrap();
        let tx = db.transaction().unwrap();
        let start = stamp::now_micros();
        for (core, label, token) in [(1, "laptop", [1; 32]), (2, "desktop", [2; 32])] {
            tx.execute(
                "INSERT INTO members (token_hash, core, label, created_at) VALUES (?1, ?2, ?3, '')",
                params![token, core, label],
            )
            .unwrap();
            assert!(belongs(&tx, core, &token, "josh").is_ok());
        }
        let later = stamp::now_micros() + 1;
        let found = |core, account: &str, before| {
            let found = members_of(&tx, core, account, before);
            found.unwrap_or_else(|why| panic!("{}", why.1))
        };
        assert_eq!(found(1, "josh", later), [([1; 32], "laptop".into())]);
        assert_eq!(found(1, "josh", start), []);
        assert_eq!(found(1, "sarah", later), []);
        tx.execute("UPDATE members SET revoked_at = ''", [])
            .unwrap();
        assert_eq!(found(2, "josh", later), []);
    }

    #[test]
    fn whoever_signed_in_may_do_what_was_granted_and_no_more() {
        let may = |caller: &Caller, path: &str| allows(caller, path).map_err(|why| why.0);
        let reads = acting(&[Action::Read]);
        assert_eq!(may(&reads, "/v2/pull"), Ok(()));
        for path in ["/v2/push", "/v2/cores/delete", "/v2/anything"] {
            assert_eq!(may(&reads, path), Err(StatusCode::FORBIDDEN), "{path}");
        }
        let owns = acting(&[Action::Read, Action::Append, Action::Admin]);
        assert_eq!(may(&owns, "/v2/rotate"), Ok(()));
        // A token of its own is asked by each call.
        assert_eq!(may(&Caller::Admin, "/v2/push"), Ok(()));
    }
}
