//! Who this machine is to the server of a core: whose computer it is, and who says
//! so (crag-principal).
//!
//! The machine proves that it holds the key it registered when it joined. What the server
//! answers is whose it is, on the word of the account service or of a company's login,
//! signed for this core and this key, and the writer signs that as its identity. Nobody
//! has to do anything for it, and nothing waits for it: a server that signs nobody in, or
//! is too busy to, leaves the machine with what it says of itself.

use super::{post, Remote};
use crate::account;
use crate::wire::identity::{Challenge, SignIn, SignedIn, CHALLENGE, TOKEN};
use anyhow::{ensure, Context, Result};
use crag_core::record::{identity, Install, Link, Sealer};
use crag_core::store::stamp;
use crag_core::words::printable;
use crag_crypto::ed25519::SigningKey;
use crag_crypto::PublicKey;
use crag_principal::{Action, DeviceLogin, Proof, TokenRequest};
use rusqlite::Connection;
use std::time::Duration;

/// How long what a server said is good before it is asked again: whose a computer is
/// changes when somebody runs `crag login`.
const GOOD_FOR: Duration = Duration::from_secs(3600);
/// How long a server that signs nobody in is left alone.
const LEFT_ALONE: Duration = Duration::from_secs(24 * 3600);

/// Signs in when this machine has something to sign in with and what it was given is
/// used up, and keeps what the server vouches for. The writer signs that as the
/// identity of its key when it writes next. Called before anything is signed for a
/// sync, outside a transaction.
///
/// It asks for the right to read and gives the token back unused: what the machine does
/// it does as the member it is. An error is only one of this ledger.
pub fn sign_in(conn: &Connection, install: &Install, r: &Remote) -> Result<()> {
    // The server knows a key once it is registered, which the first sync does.
    let Some(key) = r.key else {
        return Ok(());
    };
    let last = identity::sign_in_of(conn, r.core, &r.url)?;
    if last.is_some_and(|last| !last.is_due(&key)) {
        return Ok(());
    }
    let Some(signer) = identity::signer(conn, install, &key)? else {
        return Ok(());
    };
    let after = |wait: Duration| {
        let until = stamp::now_micros() + wait.as_micros() as u64;
        stamp::iso_of_micros(until)
    };
    let why = match ask(r, &signer) {
        Ok(reply) => {
            let next_at = after(GOOD_FOR);
            let kept = kept(&reply, &key).and_then(|links| {
                let server_key = reply.server_key.as_bytes().try_into();
                let signed_in = identity::SignedIn {
                    url: &r.url,
                    key,
                    server_key: server_key
                        .context("the server signs with a key of another kind")?,
                    links,
                    next_at: &next_at,
                };
                identity::signed_in(conn, r.core, signed_in)
            });
            match kept {
                Ok(()) => return Ok(()),
                Err(why) => why,
            }
        }
        // This server signs nobody in, or is of before that was possible.
        Err(e) if super::status(&e) == Some(404) => {
            let next_at = after(LEFT_ALONE);
            return identity::not_signed_in(conn, r.core, &r.url, &key, None, &next_at);
        }
        Err(why) => why,
    };
    let why = printable(&format!("{why:#}"));
    let next_at = after(GOOD_FOR);
    identity::not_signed_in(conn, r.core, &r.url, &key, Some(&why), &next_at)
}

fn ask(r: &Remote, signer: &SigningKey) -> Result<SignedIn> {
    if let Some(token) = company_token()?.filter(|token| is_for(token, &r.url)) {
        match ask_with(r, signer, Some(token)) {
            // A token that was used before, or is over, takes nothing from the machine.
            Err(e) if super::status(&e) == Some(403) => {}
            done => return done,
        }
    }
    ask_with(r, signer, None)
}

fn ask_with(r: &Remote, signer: &SigningKey, token: Option<String>) -> Result<SignedIn> {
    let Challenge { challenge } = r.get_json(CHALLENGE, &[])?;
    // The address is the one this machine was given. A server that passes the login on
    // to another one gets nowhere with it.
    let login = DeviceLogin::new(&r.url, &challenge, signer)?;
    let (core, login) = (r.id.to_string(), Proof::Device(login));
    let request = match token {
        Some(token) => {
            let person = Proof::Token(token);
            TokenRequest::new(&core, &[Action::Read], &person, Some(&login))
        }
        None => TokenRequest::new(&core, &[Action::Read], &login, None),
    };
    let key = PublicKey::Ed25519(signer.verifying_key());
    let sign_in = SignIn {
        request,
        // Who is refused one signs in as the member this machine is already.
        account: account::seat(&r.url, &core, &key.to_string()).unwrap_or_default(),
    };
    r.post(TOKEN, &sign_in)
}

/// A token of the company's login, for a server that trusts it (`CRAG_SERVE_TRUST`):
/// `CRAG_ID_TOKEN`, or the file `CRAG_ID_TOKEN_FILE` names. A token is for one server and
/// soon over, so whatever makes one has to give a new one.
fn company_token() -> Result<Option<String>> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let token = match (set("CRAG_ID_TOKEN"), set("CRAG_ID_TOKEN_FILE")) {
        (Some(token), _) => Some(token),
        (None, Some(file)) => {
            let read = std::fs::read_to_string(file.trim());
            Some(read.with_context(|| format!("reading {file} (CRAG_ID_TOKEN_FILE)"))?)
        }
        (None, None) => None,
    };
    Ok(token.map(|token| token.trim().to_string()))
}

/// Whether a token says itself that it is for the server at this address. A server that is
/// shown one of another could sign in there with it.
fn is_for(token: &str, url: &str) -> bool {
    let claims = token.split('.').nth(1);
    let claims = claims.and_then(|part| crag_crypto::encoding::unbase64url(part).ok());
    let claims: Option<serde_json::Value> =
        claims.and_then(|text| serde_json::from_slice(&text).ok());
    let names = |one: &serde_json::Value| one.as_str().map(super::address).as_deref() == Some(url);
    match claims.as_ref().map(|claims| &claims["aud"]) {
        Some(serde_json::Value::Array(all)) => all.iter().any(names),
        Some(one) => names(one),
        None => false,
    }
}

/// What a server says of this machine, when it is about this machine.
fn kept(reply: &SignedIn, key: &[u8; 32]) -> Result<Vec<Link>> {
    let enrolled = reply.chain.enrolled_key();
    ensure!(
        enrolled.is_some_and(|enrolled| enrolled.as_bytes() == key),
        "the server speaks of another machine"
    );
    let links = reply.vouched.iter().cloned();
    Ok(links.map(identity::of_texts).collect())
}

/// What an account service says about whose machine this is, for joining a core with this
/// key. `None` when this machine is linked to no account, or its server is not one of
/// that service: an account service is told nothing of what goes on elsewhere. Where it
/// refuses, that is why this machine cannot join, and nobody needs to log in again.
pub fn account(r: &Remote, sealer: &Sealer) -> Result<Option<String>> {
    let key = PublicKey::Ed25519(sealer.signer().verifying_key());
    account::seat(&r.url, &r.id.to_string(), &key.to_string())
}

/// Asks the server of a core that whoever takes the open invite with this label is one
/// more owner of it.
pub(super) fn co_owner(r: &Remote, label: &str) -> Result<()> {
    let body = crate::wire::identity::CoOwner {
        core: r.id.0,
        label: label.into(),
    };
    r.post::<serde_json::Value>(crate::wire::identity::OWNERS, &body)?;
    Ok(())
}

/// Asks the account service at `api` for what [`crate::account::seat`] gives.
pub(crate) fn ask_for_seat(
    api: &str,
    token: &str,
    core: &str,
    key: &str,
) -> Result<Option<String>> {
    let body = serde_json::json!({ "core": core, "key": key });
    let bearer = format!("Bearer {token}");
    match post::<serde_json::Value>(api, "/v1/machine/core-seat", &bearer, &body) {
        Ok(reply) => Ok(reply["seat"].as_str().map(String::from)),
        Err(why) if super::status(&why) == Some(403) => Err(why),
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
pub(super) mod tests;
