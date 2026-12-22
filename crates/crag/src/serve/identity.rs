//! Who is asking, when it is more than a token: a person whose computers are known
//! to be theirs, a job, an agent. Each signs in with a proof (crag-principal), and is
//! then a member like any other, with who vouches for it beside the label.
//!
//! A computer signs in with the key it registered when it joined: joining is what
//! enrolls it. This server then says whose it is, on the word of the account service
//! that sent it here or of the company's login, and signs that for this core and this
//! key ([`crag_core::record::identity::vouch`]). The computer signs it as its identity,
//! sealed, and the others check it. What this server signs is about members it has: it
//! can lie about whose a computer is, and it cannot write as one.
//!
//! It also keeps which account is behind a member, for the account service.
//!
//! None of it works without `CRAG_SERVE_URL`: a login is signed for one address.

use super::{account, audit, begin, company, id_of, is_fresh, log, new_token, refuse, wire};
use super::{Answer, Caller, CoreRef, Did, Member, Refusal, Server, Setup, Told, Who};
use crate::wire::identity::{self as say, SignIn, SignedIn};
use crate::wire::{public_log, team};
use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use crag_aws::Http;
use crag_core::record::identity::{self as said, Claim};
use crag_core::store::stamp;
use crag_core::words::clip;
use crag_crypto::ed25519::{SigningKey, VerifyingKey};
use crag_crypto::encoding::hex;
use crag_crypto::PublicKey;
use crag_principal::server::{
    Core, Device, DeviceStore, Error, Grant, JoinGrant, Organisation, Person, Policies, Scope,
    StoreError, Target, Verifier,
};
use crag_principal::{Action, Kind, PrincipalChain, Vouch};
use crag_record::Id;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// What checks the proofs, while the server runs. `None` when nobody can sign in.
#[derive(Default)]
pub(super) struct Identity(Option<Arc<SigningIn>>);

struct SigningIn {
    verifier: Verifier,
    aws: Http,
    /// Whom the operator trusts besides the members' own keys.
    trust: Organisation,
    rules: Policies,
    passes: VerifyingKey,
    /// Signs whose a computer is, and nothing else.
    people: SigningKey,
}

impl Identity {
    pub(super) fn open(setup: &Setup) -> Result<Identity> {
        let read = |name: &str| -> Result<String> {
            let Some(path) = setup.setting(name) else {
                return Ok(String::new());
            };
            std::fs::read_to_string(&path).with_context(|| format!("reading {path} ({name})"))
        };
        let (trust, rules) = (read("CRAG_SERVE_TRUST")?, read("CRAG_SERVE_RULES")?);
        Identity::with(setup, &trust, &rules)
    }

    fn with(setup: &Setup, trust: &str, rules: &str) -> Result<Identity> {
        let Some(url) = setup.url else {
            anyhow::ensure!(
                trust.is_empty() && rules.is_empty(),
                "CRAG_SERVE_TRUST and CRAG_SERVE_RULES need CRAG_SERVE_URL: whoever signs in \
                 signs for that address"
            );
            return Ok(Identity(None));
        };
        Ok(Identity(Some(Arc::new(SigningIn {
            verifier: Verifier::new(url, Http::new()),
            aws: Http::new(),
            trust: Organisation::from_toml(trust).context("CRAG_SERVE_TRUST")?,
            rules: Policies::from_cedar(rules).context("CRAG_SERVE_RULES")?,
            passes: setup.key("passes")?.verifying_key(),
            people: setup.key("people")?,
        }))))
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
        "-- The account behind a member, where an account service said so, and what people
         -- call it when the service said that too.
         CREATE TABLE IF NOT EXISTS member_accounts (
             token_hash BLOB    PRIMARY KEY,
             core       INTEGER NOT NULL,
             account    TEXT    NOT NULL,
             since      TEXT    NOT NULL,
             login      TEXT
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS idx_member_accounts ON member_accounts (account, core);
         -- What was granted for a proof, by the hash of the token that stands for it.
         -- `granted` is JSON, `expires_at` in seconds since the epoch. `member` is the
         -- hash of the member's own token when it was a member's computer: with the
         -- member this ends too.
         CREATE TABLE IF NOT EXISTS sessions (
             token_hash BLOB    PRIMARY KEY,
             core       INTEGER NOT NULL,
             member     BLOB,
             granted    TEXT    NOT NULL,
             expires_at INTEGER NOT NULL
         ) WITHOUT ROWID;
         -- The open invites that make their member one more owner.
         CREATE TABLE IF NOT EXISTS co_owners (
             core  INTEGER NOT NULL,
             label TEXT    NOT NULL,
             PRIMARY KEY (core, label)
         ) WITHOUT ROWID;",
    )
}

/// The calls of this part ([`crate::wire::identity`]).
pub(super) fn routes() -> Router<Server> {
    Router::new()
        .route(say::CHALLENGE, get(challenge))
        .route(say::TOKEN, post(token))
        .route(say::OWNERS, post(co_owner))
}

/// Whether anybody may make this call: whoever signs in has no token yet.
pub(super) fn is_open(path: &str) -> bool {
    [say::CHALLENGE, say::TOKEN].contains(&path)
}

/// Who a token belongs to that is neither a member's nor an invite's: somebody who
/// signed in. A computer is the member it is, for as long as that is one.
pub(super) fn known(db: &Connection, token: &[u8; 32]) -> Answer<Option<Caller>> {
    type Row = (Member, String, Option<[u8; 32]>, Option<(String, bool)>);
    let row: Option<Row> = db
        .prepare_cached(
            "SELECT c.n, c.id, c.name, COALESCE(c.account, hex(c.id)), s.granted, s.member,
                    m.label, m.owner
               FROM sessions s JOIN cores c ON c.n = s.core
               LEFT JOIN members m ON m.token_hash = s.member AND m.revoked_at IS NULL
              WHERE s.token_hash = ?1 AND s.expires_at > ?2",
        )?
        .query_row(params![token, seconds(SystemTime::now())], |r| {
            let member: Option<[u8; 32]> = r.get(5)?;
            let who = Who {
                token: member.unwrap_or(*token),
                account: r.get(3)?,
            };
            let caller = Member {
                core: r.get(0)?,
                id: r.get(1)?,
                name: r.get(2)?,
                label: String::new(),
                is_owner: false,
                acting: None,
                who,
            };
            let label: Option<String> = r.get(6)?;
            let own = label.zip(r.get::<_, Option<bool>>(7)?);
            Ok((caller, r.get(4)?, member, own))
        })
        .optional()?;
    let Some((mut caller, granted, member, own)) = row else {
        return Ok(None);
    };
    let granted: Granted = serde_json::from_str(&granted).map_err(super::failed)?;
    let owns = granted.rights.contains(&Action::Admin);
    (caller.label, caller.is_owner) = match (member, own) {
        (Some(_), None) => return Ok(None),
        (_, Some((label, is_owner))) => (label, is_owner && owns),
        (None, None) => (granted.label, owns),
    };
    caller.acting = Some(Arc::new(Acting {
        chain: granted.chain,
        rights: granted.rights,
        policies: granted.policies,
    }));
    Ok(Some(Caller::Member(caller)))
}

/// What a session keeps.
#[derive(Serialize, Deserialize)]
struct Granted {
    /// What the log calls whoever is no member.
    label: String,
    chain: PrincipalChain,
    rights: Vec<Action>,
    policies: Vec<String>,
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
        | say::OWNERS
        | team::KEY_PACKAGE
        | team::POST
        | team::OUT
        | audit::FEED
        | company::DESTROYED => Action::Admin,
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
        None if is_open(path) => Ok(()),
        None => refuse(
            StatusCode::FORBIDDEN,
            "this call takes the token of a member",
        ),
    }
}

// --- Signing in

/// Who bodies and work are counted for until it is known who signs in.
fn somebody() -> Who {
    Who {
        token: wire::token_hash("somebody who signs in"),
        account: "somebody who signs in".into(),
    }
}

fn signing_in(s: &Server) -> Answer<Arc<SigningIn>> {
    match &s.parts.identity.0 {
        Some(signing_in) => Ok(signing_in.clone()),
        None => refuse(StatusCode::NOT_FOUND, "nobody signs in to this server"),
    }
}

/// `GET /v2/challenge`: the time and a random number, for a login with a key.
async fn challenge(State(s): State<Server>) -> Answer<Json<say::Challenge>> {
    let challenge = signing_in(&s)?.verifier.challenge(SystemTime::now());
    Ok(Json(say::Challenge {
        challenge: challenge.map_err(refusal)?,
    }))
}

/// `POST /v2/token`: a proof of who somebody is, exchanged for rights in one core.
async fn token(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<SignedIn>> {
    let signing = signing_in(&s)?;
    let who = match &caller {
        Caller::Member(member) | Caller::Invited(member) => member.who.clone(),
        _ => somebody(),
    };
    let (body, _held) = s.read(&who, req, say::SIGN_IN_MAX).await?;
    // The reason could quote a token.
    let said: SignIn = serde_json::from_slice(&body)
        .map_err(|_| super::bad("the body is not a request to sign in"))?;
    let core = id_of(&said.request.audience)?;
    let seat = said.account.as_deref();
    let seat = seat.map(|seat| Seat::read(&s, seat, &core)).transpose()?;
    let asked = s.on_db(move |db| asked_for(db, &core, seat)).await?;
    let Some(asked) = asked else {
        return Err(refusal(Error::NotEnrolled));
    };

    let checks = signing.clone();
    let work = tokio::task::spawn_blocking(move || {
        let target = Target {
            core: &asked.core,
            organisation: &checks.trust,
            policies: &checks.rules,
            devices: &asked.devices,
            aws: &checks.aws,
            passes: &checks.passes,
        };
        let now = SystemTime::now();
        let grant = checks.verifier.exchange(&target, &said.request, now);
        (grant, asked)
    });
    let (grant, asked) = work.await.map_err(super::failed)?;
    let grant = grant.map_err(refusal)?;
    let device = grant.chain.enrolled_key();
    let is_about = |seat: &Seat| Some(seat.key) == device;
    if !asked.devices.seat.as_ref().is_none_or(is_about) {
        return refuse(StatusCode::FORBIDDEN, ANOTHER_KEY);
    }
    let device = device.and_then(|key| <[u8; 32]>::try_from(key.as_bytes()).ok());
    let vouched = match &device {
        Some(key) => vouched(&signing.people, &core, key, &grant.chain)?,
        None => Vec::new(),
    };
    let token = new_token().map_err(super::failed)?;
    let hash = wire::token_hash(&token);
    let expires_at = seconds(grant.expires_at);
    let scope: Vec<&str> = grant.rights.iter().map(|right| right.as_str()).collect();
    let reply = SignedIn {
        access_token: token,
        issued_token_type: say::ACCESS_TOKEN.into(),
        token_type: "Bearer".into(),
        expires_in: (expires_at - seconds(SystemTime::now())).max(0) as u64,
        scope: scope.join(" "),
        chain: grant.chain.clone(),
        vouched,
        server_key: PublicKey::Ed25519(signing.people.verifying_key()),
    };
    s.on_db(move |db| keep(db, &asked, device, grant, &hash, expires_at))
        .await?;
    Ok(Json(reply))
}

/// The links that say whose a device is, each signed for this core and its key. Its
/// organisation and its key say nothing the record does not have.
fn vouched(
    people: &SigningKey,
    core: &[u8; 32],
    key: &[u8; 32],
    chain: &PrincipalChain,
) -> Answer<Vec<[String; 5]>> {
    let mut links = Vec::new();
    for link in chain.links() {
        let Vouch::Issuer {
            iss,
            method,
            evidence_digest,
        } = &link.vouch
        else {
            continue;
        };
        if [Kind::Organisation, Kind::Device].contains(&link.kind) {
            continue;
        }
        let claim = Claim {
            kind: &word(&link.kind),
            name: &link.subject,
            issuer: iss,
            how: &word(method),
            said: &link.attributes,
            digest: *evidence_digest,
        };
        let link = said::vouch(&Id(*core), key, &claim, people).map_err(super::failed)?;
        links.push(said::as_texts(&link));
    }
    Ok(links)
}

/// The word a kind or a method has in JSON.
fn word(of: &impl Serialize) -> String {
    let word = serde_json::to_value(of).expect("enums always serialise");
    word.as_str().unwrap_or_default().into()
}

/// Keeps what was granted, and which account the member turned out to be.
fn keep(
    db: &mut Connection,
    asked: &Asked,
    device: Option<[u8; 32]>,
    grant: Grant,
    token: &[u8; 32],
    expires_at: i64,
) -> Answer<()> {
    let tx = begin(db)?;
    let now = seconds(SystemTime::now());
    tx.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now])?;
    let held = device.and_then(|key| asked.devices.by_key.get(&key));
    if let Some(seat) = &asked.devices.seat {
        account::is_welcome(&tx, asked.n, &asked.core.name, seat)?;
        if let Some(held) = held {
            belongs(&tx, asked.n, &held.token, seat)?;
        }
    }
    let core = CoreRef {
        n: asked.n,
        id: &id_of(&asked.core.id)?,
        name: &asked.core.name,
    };
    let label = held.map(|held| held.label.clone());
    audit::signed_in(&tx, core, label, &grant)?;
    let last = grant.chain.links().last();
    let label = last.map(|link| format!("{} {}", word(&link.kind), link.subject));
    let granted = Granted {
        label: clip(&label.unwrap_or_default(), 64),
        chain: grant.chain,
        rights: grant.rights,
        policies: grant.policies,
    };
    let granted = serde_json::to_string(&granted).map_err(super::failed)?;
    // The core can be gone since it was looked up, and the member removed. Whoever
    // asks with this token is asked again whether they are still there.
    tx.execute(
        "INSERT INTO sessions (token_hash, core, member, granted, expires_at)
         SELECT ?1, n, ?3, ?4, ?5 FROM cores WHERE n = ?2",
        params![
            token,
            asked.n,
            held.map(|held| held.token),
            granted,
            expires_at
        ],
    )?;
    tx.commit()?;
    Ok(())
}

/// The core somebody asks for, with the computers that may sign in to it.
struct Asked {
    n: i64,
    core: Core,
    devices: Devices,
}

/// The members of one core, by the key each registered last. An earlier one signs in no
/// more: a computer gets a new key because somebody else can have the old one.
struct Devices {
    by_key: HashMap<[u8; 32], Held>,
    scope: Scope,
    seat: Option<Seat>,
}

struct Held {
    token: [u8; 32],
    label: String,
    is_owner: bool,
    person: Option<Person>,
}

fn asked_for(db: &Connection, id: &[u8; 32], seat: Option<Seat>) -> Answer<Option<Asked>> {
    let row: Option<(i64, String, Option<String>)> = db
        .prepare_cached("SELECT n, name, account FROM cores WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((n, name, account)) = row else {
        return Ok(None);
    };
    let org = account::org_of(db, n)?;
    let owner = name.split('/').next().unwrap_or_default().to_string();
    let core = Core {
        id: hex(id),
        // One person's when an account made it for itself.
        personal: org.is_none() && account.is_some(),
        organisation: org.or(account).unwrap_or(owner),
        name,
    };
    let mut stmt = db.prepare_cached(
        "SELECT k.key, m.token_hash, m.label, m.owner, a.account, a.login
           FROM member_keys k JOIN members m ON m.token_hash = k.token_hash
           LEFT JOIN member_accounts a ON a.token_hash = m.token_hash
          WHERE k.core = ?1 AND m.revoked_at IS NULL ORDER BY k.added_at, k.k",
    )?;
    let mut rows = stmt.query([n])?;
    let mut last: HashMap<[u8; 32], [u8; 32]> = HashMap::new();
    let mut by_key = HashMap::new();
    while let Some(r) = rows.next()? {
        let (key, token): ([u8; 32], [u8; 32]) = (r.get(0)?, r.get(1)?);
        if let Some(before) = last.insert(token, key) {
            by_key.remove(&before);
        }
        let (account, login) = (r.get::<_, Option<String>>(4)?, r.get(5)?);
        let held = Held {
            token,
            label: r.get(2)?,
            is_owner: r.get(3)?,
            person: account.map(|account| Person { account, login }),
        };
        by_key.insert(key, held);
    }
    let scope = Scope {
        organisation: core.organisation.clone(),
        core: core.id.clone(),
        role: String::new(),
    };
    Ok(Some(Asked {
        n,
        core,
        devices: Devices {
            by_key,
            scope,
            seat,
        },
    }))
}

impl DeviceStore for Devices {
    /// Joining enrolls a computer here, and nothing else does.
    fn grant(&self, _: &[u8; 32]) -> Result<Option<JoinGrant>, StoreError> {
        Ok(None)
    }

    fn enroll(&self, _: &[u8; 32], _: &Device) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn device(&self, key: &PublicKey) -> Result<Option<Device>, StoreError> {
        let held = <&[u8; 32]>::try_from(key.as_bytes()).ok();
        let Some(held) = held.and_then(|key| self.by_key.get(key)) else {
            return Ok(None);
        };
        let seat = match &self.seat {
            Some(seat) if seat.key == *key => Some(Person {
                account: seat.account.clone(),
                login: seat.login.clone(),
            }),
            _ => None,
        };
        Ok(Some(Device {
            key: *key,
            name: held.label.clone(),
            scope: Scope {
                role: if held.is_owner { "owner" } else { "writer" }.into(),
                ..self.scope.clone()
            },
            approved: true,
            person: seat.or_else(|| held.person.clone()),
        }))
    }
}

/// What a client is told. It never has any of the proof in it, and what names an address
/// or quotes a rule is for this server's log.
fn refusal(error: Error) -> Refusal {
    let logged = |status, why: &str| {
        log(json!({ "event": "failed", "why": format!("signing in: {error}") }));
        Refusal(status, why.into())
    };
    match &error {
        Error::Keys(_) | Error::Aws(_) | Error::Store(_) | Error::Busy | Error::Crypto(_) => {
            logged(
                StatusCode::SERVICE_UNAVAILABLE,
                "nobody can be checked now: try again in a minute",
            )
        }
        Error::Policy(_) | Error::Settings(_) => logged(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the rules of this server cannot be used",
        ),
        // The same for a core that is not here: nobody learns which are.
        Error::NotEnrolled | Error::Core => Refusal(
            StatusCode::FORBIDDEN,
            "nobody signs in to that core with this proof".into(),
        ),
        Error::Request(_) | Error::Malformed(_) => super::bad(error),
        _ => Refusal(StatusCode::FORBIDDEN, error.to_string()),
    }
}

fn seconds(time: SystemTime) -> i64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
}

// --- Whose a member is

/// What an account service signs about a computer that joins a core or signs in to one:
///
/// ```json
/// {"aud": "crag-cores", "seat": true, "core": "<id>", "key": "ed25519:<hex>",
///  "account": "<id>", "login": "emily", "iat": 1, "exp": 2}
/// ```
///
/// It comes as a grant does, `<payload>.<signature>` by the same key. It is for one core
/// and one key, so whoever sees it can do nothing with it.
#[derive(Deserialize)]
pub(super) struct Seat {
    aud: String,
    seat: bool,
    core: String,
    key: PublicKey,
    pub(super) account: String,
    login: Option<String>,
    /// When it was signed.
    pub(super) iat: Option<i64>,
    exp: i64,
}

impl Seat {
    fn read(s: &Server, said: &str, core: &[u8; 32]) -> Answer<Seat> {
        let bad = |why: &str| {
            let why = format!("what the account service says is not taken: {why}");
            Refusal(StatusCode::FORBIDDEN, why)
        };
        let payload = s.of_the_accounts(said).map_err(bad)?;
        let seat: Seat = serde_json::from_slice(&payload)
            .map_err(|_| bad("it is not about somebody who joins"))?;
        if seat.aud != "crag-cores" || !seat.seat || seat.account.is_empty() {
            return Err(bad("it is not about somebody who joins"));
        }
        if seat.core != hex(core) {
            return Err(bad("it is for another core"));
        }
        if !is_fresh(seat.exp) {
            return Err(bad("it has expired or lives too long"));
        }
        Ok(seat)
    }
}

const ANOTHER_KEY: &str = "what the account service says is about another key";

/// What an account service says of whoever joins a core with this key, from what the
/// invited machine brought of it ([`crate::wire::Join::account`]).
pub(super) fn seat_of(
    s: &Server,
    said: Option<&str>,
    core: &[u8; 32],
    key: &[u8; 32],
) -> Answer<Option<Seat>> {
    let Some(said) = said else {
        return Ok(None);
    };
    let seat = Seat::read(s, said, core)?;
    if seat.key.as_bytes() != key {
        return refuse(StatusCode::FORBIDDEN, ANOTHER_KEY);
    }
    Ok(Some(seat))
}

/// `POST /v2/owners`: the invite that is open under this label is for another computer of
/// the owner, who then loses nothing with this one.
async fn co_owner(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<serde_json::Value>> {
    let owner = caller.some_owner()?.clone();
    let (b, _held) = s.said::<say::CoOwner>(&owner.who, req).await?;
    owner.of(&b.core)?;
    s.on_db(move |db| {
        let tx = begin(db)?;
        let open = "SELECT 1 FROM invites WHERE core = ?1 AND label = ?2 AND used_by IS NULL";
        if !tx.prepare(open)?.exists(params![owner.core, b.label])? {
            return refuse(
                StatusCode::CONFLICT,
                format!("{} has no open invite for {}", owner.name, b.label),
            );
        }
        let sql = "INSERT OR IGNORE INTO co_owners (core, label) VALUES (?1, ?2)";
        if tx.execute(sql, params![owner.core, b.label])? > 0 {
            owner.did(&tx, Did::Owns { label: &b.label })?;
        }
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

/// In the transaction in which something happened to a core.
pub(super) fn heard(tx: &Transaction, told: &Told) -> Answer<()> {
    let core = told.core.n;
    let no_owner = |label: &str| {
        let sql = "DELETE FROM co_owners WHERE core = ?1 AND label = ?2";
        tx.execute(sql, params![core, label])
    };
    match &told.did {
        Did::Made {
            token,
            grant: Some(grant),
            ..
        } => belongs_to(tx, core, token, &grant.account, grant.login.as_deref())?,
        // A new invite makes no owner until it is said again.
        Did::Invited { label } => {
            no_owner(label)?;
        }
        Did::Joined { token, seat } => {
            if let Some(seat) = seat {
                belongs(tx, core, token, seat)?;
            }
            if let super::By::Member(member) = told.by {
                if no_owner(&member.label)? > 0 {
                    let sql = "UPDATE members SET owner = 1 WHERE token_hash = ?1";
                    tx.execute(sql, [token])?;
                }
            }
        }
        Did::Removed { label } => {
            no_owner(label)?;
            tx.execute(
                "DELETE FROM sessions WHERE core = ?1 AND member IN
                    (SELECT token_hash FROM members WHERE core = ?1 AND revoked_at IS NOT NULL)",
                [core],
            )?;
        }
        Did::Deleted => {
            for table in ["member_accounts", "sessions", "co_owners"] {
                tx.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [core])?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Keeps which account an account service says is behind a member.
fn belongs(tx: &Transaction, core: i64, token: &[u8; 32], seat: &Seat) -> Answer<()> {
    belongs_to(tx, core, token, &seat.account, seat.login.as_deref())
}

/// The same for an account. When it was known before it stays the time at which it was.
fn belongs_to(
    tx: &Transaction,
    core: i64,
    token: &[u8; 32],
    account: &str,
    login: Option<&str>,
) -> Answer<()> {
    tx.execute(
        "INSERT INTO member_accounts (token_hash, core, account, since, login)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (token_hash) DO UPDATE
            SET since = CASE WHEN account = excluded.account THEN since ELSE excluded.since END,
                login = COALESCE(excluded.login,
                                 CASE WHEN account = excluded.account THEN login END),
                account = excluded.account",
        params![token, core, account, stamp::utcnow_iso(), login],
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

/// A server on a free loopback port that signs people in, with its data in the file `db`
/// and its keys beside it. Returns its URL.
#[cfg(test)]
pub(crate) fn for_test(
    db: &std::path::Path,
    accounts: Option<VerifyingKey>,
    trust: &str,
    rules: &str,
) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let setup = Setup {
        data: db.parent().unwrap(),
        url: Some(&url),
        admin: Some(super::ADMIN),
    };
    let parts = super::Parts {
        identity: Identity::with(&setup, trust, rules).unwrap(),
        ..super::Parts::default()
    };
    let conn = super::open_db(db).unwrap();
    let admin = Some(super::ADMIN.to_string());
    let server = Server {
        parts: Arc::new(parts),
        ..Server::new(conn, admin, accounts, Some(url.clone()))
    };
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(listener).unwrap();
            super::answer_on(l, server, super::CONNECTIONS, std::future::pending()).await;
        });
    });
    url
}

#[cfg(test)]
mod tests;
