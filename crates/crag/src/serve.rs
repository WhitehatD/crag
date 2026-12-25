//! `crag serve`: the server copies of a core sync through.
//!
//! It stores, per core, sealed entries it cannot read ([`crag_record::seal`]),
//! and hands back the ones a copy has not seen, in the order they arrived. It
//! runs no model and searches nothing. crag.sh runs this program; a company runs
//! the same program on its own machine. What it is asked and what it answers is
//! in [`crate::wire`].
//!
//! Who may do what is a token per member, made by the member and known here only
//! by its SHA-256. Every request looks its token up before anything else of it is
//! read. Making a core needs either the server's admin token
//! (`CRAG_SERVE_ADMIN_TOKEN`, else written beside its data on first start), or a
//! grant signed by the account service (`CRAG_SERVE_GRANT_KEY`, its Ed25519
//! public key): crag.sh signs one for an account allowed to make that core, with
//! the core's storage quota. `--open` (anyone may make a core) is refused on any
//! address but loopback. The member that made a core is its owner: it invites
//! members, lets them into the core's team and takes them off it, each time with a
//! new key for the core ([`team`]), reads its audit log and deletes it. It can also let
//! in a member that only reads, for a check that runs where nobody writes: that one has a
//! token from the start, is never on the team, and nothing it sends is taken.
//!
//! Nobody registers what they do not hold. Core ids and public keys are no
//! secret, so a core comes with a proof by the key that made it, and a key with
//! a proof of its own. The first names this server's address, so that it is no
//! use on another server: `CRAG_SERVE_URL` has that checked.
//!
//! The server sees that a member sealed these exact bytes, and not whether what
//! is in them counts. That needs the record, which only members can read.
//!
//! Every action that changes who may reach a core, or the core itself, is
//! written to the core's audit log with the member that did it. Each token is
//! rate limited; each core holds at most its quota of sealed bytes.
//!
//! The process runs in 64 MB. So it is known who is asking, and that they may,
//! before a body is read; and what bodies and pages take in memory is shared out,
//! so that no member and no account can take all of it ([`Memory`]). Before that
//! somebody only has a connection, and there are so many of those, each with so
//! much room and so much time to say what it wants ([`answer_on`]).
//!
//! What reaches past passing entries on is in a module of its own, a part: the
//! public list ([`public_log`]), who signs in ([`identity`]), the team's keys
//! ([`team`]), a company's own key ([`company`]), the audit feed ([`audit`]) and the
//! account service ([`account`]). This file calls each at fixed places and knows
//! nothing of what it does. A part has tables and calls of its own, hears what
//! happened to a core in the transaction it happens in ([`tell`]), and does what takes
//! long in a task of its own, woken when something changed ([`Parts`]).

mod account;
mod audit;
mod company;
mod identity;
mod public_log;
mod team;
mod unread;

use crate::load::Gate;
use crate::wire::new_token;
use crate::wire::{self, ForMember, Mark, Page, Pushed, Wrapped};
use anyhow::{bail, Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use company::{Lock, ToStore};
use crag_core::cores;
use crag_core::private_file;
use crag_core::store::{self, stamp};
use crag_crypto::ed25519::{SigningKey, VerifyingKey};
use crag_crypto::encoding::{hex, unbase64, unbase64url, unhex};
use crag_crypto::Message;
use crag_record::seal::{check_key, check_share, Envelope, Form};
use crag_record::Id;
use futures_util::StreamExt;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use rusqlite::{Transaction, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

/// Requests a token may make in a minute, and all callers together that name
/// none this server knows.
const PER_TOKEN_MINUTE: u32 = 1200;
const ANONYMOUS_MINUTE: u32 = 120;
/// The same for reading the public list, which anybody may copy. Whoever does that takes
/// nothing from those who make a core or sign in.
const LIST_MINUTE: u32 = 600;
/// How long a grant from the account service may live, at most.
const GRANT_MAX_SECS: i64 = 600;
/// How long an invite is good for.
const INVITE: Duration = Duration::from_secs(7 * 86_400);
/// The most keys one member registers.
const KEYS_MAX: i64 = 16;
/// The size of a wrapped epoch key.
const WRAPPED: usize = 60;
/// The most invites to one core that are open at once.
const INVITES_MAX: i64 = 100;
/// How far past its quota a core may still change its key: an owner can always
/// remove somebody.
const ROTATE_ROOM: i64 = 1 << 20;
/// What all bodies and pages in flight may take in memory. Every byte of one
/// counts twice: as it comes or goes, and as what it is read into or made from.
const MEMORY: usize = 40 << 20;
/// The bytes in a second below which a body comes too slowly.
const SLOWEST: usize = 32 << 10;
/// How much of a page is handed to the connection at a time.
const PART: usize = 64 << 10;
/// The most connections that are open at once. Whoever comes then is turned away.
const CONNECTIONS: usize = 200;
/// How many more there can be from this machine itself.
const OWN_CONNECTIONS: usize = 8;
/// The most bytes in the head of a request, and what is read of a body at a time.
const HEAD_MAX: usize = 16 << 10;
/// How long a program that reads the database is waited for when something was
/// dropped.
const LOG_WAIT: Duration = Duration::from_secs(1);

/// Work that has the database longer than this is named in the log.
const SLOW: Duration = Duration::from_secs(2);

/// How long this server waits for others.
#[derive(Clone, Copy)]
struct Patience {
    /// Somebody who opened a connection, to send the head of a request.
    head: Duration,
    /// A request for its turn to take memory.
    turn: Duration,
    /// What a body may take besides what it needs at [`SLOWEST`].
    body: Duration,
    /// Somebody who was sent a page, to read it.
    page: Duration,
    /// A request for its turn with the database.
    db: Duration,
    /// What that turn may take. What has begun goes on, and only its answer does
    /// not come: whoever asked is told, and asks again.
    work: Duration,
}

const PATIENCE: Patience = Patience {
    head: Duration::from_secs(10),
    turn: Duration::from_secs(5),
    body: Duration::from_secs(10),
    page: Duration::from_secs(120),
    // Together less than a copy of a core waits for an answer.
    db: Duration::from_secs(15),
    work: Duration::from_secs(40),
};

#[derive(Clone)]
struct Server {
    /// Taken on a blocking thread, by whoever has the turn.
    db: Arc<Mutex<Connection>>,
    /// The queue for `db`, waited in without a thread.
    turns: Arc<Gate>,
    /// `None` when anyone may make a core.
    admin: Option<String>,
    /// The account service's Ed25519 public key, for grants.
    grant_key: Option<VerifyingKey>,
    /// Where this server is reached, as [`wire::address`] writes it.
    url: Option<String>,
    memory: Memory,
    patience: Patience,
    window: Arc<Mutex<Window>>,
    /// Whether the write-ahead log can still hold what was dropped.
    in_log: Arc<AtomicBool>,
    parts: Arc<Parts>,
}

/// What the parts keep while the server runs. By default each is off: a core then
/// works as it does without it.
#[derive(Default)]
struct Parts {
    /// Counts the changes to the database. A part that has work after one waits for
    /// the next number, and misses none that comes while it is busy.
    changed: watch::Sender<u64>,
    account: account::Accounts,
    company: company::Company,
    identity: identity::Identity,
    public_log: public_log::PublicLog,
    audit: audit::Audit,
}

/// What a part is made from when the server starts.
struct Setup<'a> {
    /// The folder the database is in. A part keeps its files there too.
    data: &'a Path,
    /// Where this server is reached ([`Server::url`]).
    url: Option<&'a str>,
    /// The admin token. `None` when anyone may make a core.
    admin: Option<&'a str>,
}

/// A setting that is not blank, from the environment.
fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

impl Setup<'_> {
    fn setting(&self, name: &str) -> Option<String> {
        setting(name).map(|v| v.trim().to_string())
    }

    /// The key this server signs with for one purpose, made the first time and kept
    /// in `<name>.key` beside the database. A key that is there and cannot be read is
    /// never replaced: somebody holds what it signed.
    fn key(&self, name: &str) -> Result<SigningKey> {
        let path = self.data.join(format!("{name}.key"));
        match private_file::read(&path) {
            Ok(kept) => {
                let seed = unhex(kept.text.trim()).ok();
                let seed = seed.and_then(|seed| <[u8; 32]>::try_from(seed).ok());
                let seed = seed.with_context(|| format!("{} holds no key", path.display()))?;
                Ok(SigningKey::from_seed(&seed)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = SigningKey::generate()?;
                private_file::write(&path, &format!("{}\n", hex(key.expose_seed())))
                    .with_context(|| format!("writing {}", path.display()))?;
                Ok(key)
            }
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }
}

impl Parts {
    fn open(setup: &Setup) -> Result<Parts> {
        Ok(Parts {
            changed: watch::Sender::default(),
            account: account::Accounts::open(setup)?,
            company: company::Company::open(setup)?,
            identity: identity::Identity::open(setup)?,
            public_log: public_log::PublicLog::open(setup)?,
            audit: audit::Audit::default(),
        })
    }
}

/// Starts what the parts do beside answering requests.
fn keep_up(server: &Server) {
    tokio::spawn(account::keep_up(server.clone()));
    tokio::spawn(audit::keep_up(server.clone()));
    tokio::spawn(company::keep_up(server.clone()));
    tokio::spawn(public_log::keep_up(server.clone()));
}

/// What bodies and pages take in memory, shared out. A caller has one of them at
/// a time, and an account, with all members of all its cores, at most half of
/// everything.
#[derive(Clone)]
struct Memory {
    /// In KiB, like the share of each account.
    all: Arc<Semaphore>,
    shares: Arc<Mutex<HashMap<Share, Arc<Semaphore>>>>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Share {
    Caller([u8; 32]),
    Account(String),
}

/// Who a body or a page is for.
#[derive(Clone)]
struct Who {
    /// The hash of the token, or what stands for it.
    token: [u8; 32],
    /// The account that made the core, or the core where there is none.
    account: String,
}

/// Memory that is taken until this is dropped.
struct Held {
    _turn: OwnedSemaphorePermit,
    taken: [OwnedSemaphorePermit; 2],
}

/// What `bytes` of a body or a page take, in KiB.
fn takes(bytes: usize) -> u32 {
    u32::try_from((2 * bytes).div_ceil(1 << 10)).unwrap_or(u32::MAX)
}

impl Who {
    /// Whoever has the admin token, or asks a server that is open.
    fn the_operator() -> Who {
        Who {
            token: [0; 32],
            account: String::new(),
        }
    }
}

impl Memory {
    fn new() -> Memory {
        Memory {
            all: Arc::new(Semaphore::new(MEMORY >> 10)),
            shares: Default::default(),
        }
    }

    /// The share of one caller or account. One that nobody uses is forgotten.
    fn share(&self, whose: Share, size: usize) -> Arc<Semaphore> {
        let mut shares = self.shares.lock().unwrap_or_else(|e| e.into_inner());
        shares.retain(|_, share| Arc::strong_count(share) > 1);
        let new = || Arc::new(Semaphore::new(size));
        shares.entry(whose).or_insert_with(new).clone()
    }

    /// Takes what a body or a page of `bytes` needs, once it is free. A caller
    /// waits for its own requests first, so what it holds up is its own.
    async fn take(&self, who: &Who, bytes: usize, patience: Duration) -> Answer<Held> {
        let until = tokio::time::Instant::now() + patience;
        let take = |from: Arc<Semaphore>, n: u32, status, why: &'static str| async move {
            match tokio::time::timeout_at(until, from.acquire_many_owned(n)).await {
                Ok(taken) => taken.map_err(failed),
                Err(_) => refuse(status, why),
            }
        };
        let (mine, busy) = (
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::SERVICE_UNAVAILABLE,
        );
        let own = self.share(Share::Caller(who.token), 1);
        let why = "another request with this token is not done yet: send one at a time";
        let _turn = take(own, 1, mine, why).await?;
        let n = takes(bytes);
        let theirs = self.share(Share::Account(who.account.clone()), MEMORY >> 11);
        let why = "too many large requests for the cores of this account: try again in a minute";
        let theirs = take(theirs, n, mine, why).await?;
        let all = take(self.all.clone(), n, busy, BUSY).await?;
        Ok(Held {
            _turn,
            taken: [theirs, all],
        })
    }
}

impl Held {
    /// Gives back all but what `bytes` need.
    fn keep(&mut self, bytes: usize) {
        for taken in &mut self.taken {
            let more = taken.num_permits().saturating_sub(takes(bytes) as usize);
            drop(taken.split(more));
        }
    }
}

/// The requests of one minute.
struct Window {
    since: Instant,
    /// By the hash of each token this server knows.
    tokens: HashMap<[u8; 32], u32>,
    anonymous: u32,
    /// Of `anonymous`, those that read the public list, which are counted here alone.
    list: u32,
}

impl Default for Window {
    fn default() -> Window {
        Window {
            since: Instant::now(),
            tokens: HashMap::new(),
            anonymous: 0,
            list: 0,
        }
    }
}

pub fn run(data: PathBuf, port: u16, bind: &str, open: bool) -> Result<()> {
    let addr: std::net::SocketAddr = format!("{bind}:{port}")
        .parse()
        .with_context(|| format!("{bind}:{port} is not an address"))?;
    if open && !addr.ip().is_loopback() {
        bail!(
            "--open lets anyone make a core: it is only allowed on a loopback address, not {bind}"
        );
    }
    std::fs::create_dir_all(&data).with_context(|| format!("creating {}", data.display()))?;
    let db = data.join("cores.db");
    private_file::new_database(&db).with_context(|| format!("creating {}", db.display()))?;
    let conn = open_db(&db)?;
    let admin = if open {
        None
    } else {
        Some(admin_token(&data)?)
    };
    let grant_key = match setting("CRAG_SERVE_GRANT_KEY") {
        Some(key) => {
            let key = unbase64(key.trim()).context("CRAG_SERVE_GRANT_KEY")?;
            let key = <[u8; 32]>::try_from(key).ok();
            let key = key.context("CRAG_SERVE_GRANT_KEY is not 32 bytes, as an Ed25519 key is")?;
            Some(VerifyingKey::from_bytes(&key).context("CRAG_SERVE_GRANT_KEY")?)
        }
        None => None,
    };
    let url = setting("CRAG_SERVE_URL").map(|url| wire::address(&url));
    if url.is_none() {
        log(json!({
            "event": "warning",
            "why": "CRAG_SERVE_URL is not set: this server cannot tell whether a core was meant \
                    to be shared here or on another server",
        }));
    }
    let parts = Parts::open(&Setup {
        data: &data,
        url: url.as_deref(),
        admin: admin.as_deref(),
    })?;
    let server = Server {
        parts: Arc::new(parts),
        ..Server::new(conn, admin, grant_key, url)
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let listener = TcpListener::bind(addr).await?;
        log(json!({
            "event": "listening", "addr": addr.to_string(),
            "data": data.display().to_string(), "open": open,
            "grants": server.grant_key.is_some(), "url": server.url,
        }));
        keep_up(&server);
        answer_on(listener, server, CONNECTIONS, async {
            shutdown_signal().await;
            log(json!({ "event": "stopping" }));
        })
        .await;
        Ok(())
    })
}

/// Answers what comes to `listener` until `stop`, and then finishes what it began.
///
/// Until the head of a request was read nobody is known, so what somebody can
/// take up by then has an end of its own: `most` connections at once, and for each
/// [`HEAD_MAX`] bytes and [`Patience::head`]. A connection is closed after one
/// answer. One that is kept open for a next request would keep others out, and
/// closing it later could cut off that request.
///
/// Whatever would restart this server asks from the same machine whether it runs,
/// and is answered when everybody else is turned away: somebody who takes all the
/// connections must not cause that as well.
async fn answer_on(
    listener: TcpListener,
    server: Server,
    most: usize,
    stop: impl std::future::Future<Output = ()>,
) {
    let [places, own] = [most, OWN_CONNECTIONS].map(|n| Arc::new(Semaphore::new(n)));
    let mut said_full: Option<Instant> = None;
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(server.patience.head)
        .max_buf_size(HEAD_MAX)
        .keep_alive(false);
    let service = TowerToHyperService::new(router(server));
    let open = GracefulShutdown::new();
    let mut stop = std::pin::pin!(stop);
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            () = &mut stop => break,
        };
        let (client, from) = match accepted {
            Ok(accepted) => accepted,
            // Whoever it was is gone.
            Err(why) if is_the_clients(&why) => continue,
            // This process has too many files open, or the machine has no memory.
            // Some connection is closed soon.
            Err(why) => {
                log(json!({ "event": "failed", "why": format!("accepting: {why}") }));
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let mut place = places.clone().try_acquire_owned();
        if place.is_err() && from.ip().to_canonical().is_loopback() {
            place = own.clone().try_acquire_owned();
        }
        let Ok(place) = place else {
            let minute = Duration::from_secs(60);
            if said_full.is_none_or(|at| at.elapsed() > minute) {
                log(json!({
                    "event": "full",
                    "why": format!("{most} connections are open, and others are turned away"),
                }));
                said_full = Some(Instant::now());
            }
            continue;
        };
        let answered = http.serve_connection(TokioIo::new(client), service.clone());
        let answered = open.watch(answered);
        tokio::spawn(async move {
            // What goes wrong here is that the client left or was too slow.
            let _ = answered.await;
            drop(place);
        });
    }
    drop(listener);
    open.shutdown().await;
}

/// Whether a connection could not be taken because of the one who made it.
fn is_the_clients(why: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    matches!(
        why.kind(),
        ConnectionAborted | ConnectionRefused | ConnectionReset
    )
}

/// SIGTERM (what Docker sends) or Ctrl-C: stop taking requests and let the
/// ones in flight finish.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}

/// One line of this server's log, as JSON, with the time first.
fn log(what: Value) {
    let mut line = json!({ "at": stamp::utcnow_iso() });
    if let (Value::Object(line), Value::Object(what)) = (&mut line, what) {
        line.extend(what);
    }
    eprintln!("{line}");
}

fn router(server: Server) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v2/cores", post(create))
        .route("/v2/cores/delete", post(delete_core))
        .route("/v2/members", post(invite))
        .route("/v2/join", post(join))
        .route("/v2/writers", post(add_writer))
        .route("/v2/rotate", post(rotate))
        .route("/v2/keys", get(keys))
        .route("/v2/push", post(push))
        .route("/v2/pull", get(pull))
        .route("/v2/forget", post(forget))
        .route("/v2/forgotten", get(forgotten))
        .route("/v2/restore", post(restore))
        .route("/v2/events", get(events))
        // The account service calls this one.
        .route("/v1/admin/delete-account", post(delete_account))
        .merge(account::routes())
        .merge(audit::routes())
        .merge(company::routes())
        .merge(identity::routes())
        .merge(public_log::routes())
        .merge(team::routes())
        .layer(axum::middleware::from_fn_with_state(server.clone(), admit))
        .with_state(server)
}

// --- What a request is refused with

const BUSY: &str = "this server is busy: try again in a minute";

struct Refusal(StatusCode, String);

type Answer<T> = std::result::Result<T, Refusal>;

fn refuse<T>(status: StatusCode, why: impl Into<String>) -> Answer<T> {
    Err(Refusal(status, why.into()))
}

/// The answer to a request that is wrong in itself.
fn bad(why: impl std::fmt::Display) -> Refusal {
    Refusal(StatusCode::BAD_REQUEST, why.to_string())
}

/// The answer when this server fails. The reason is for its operator.
fn failed(why: impl std::fmt::Display) -> Refusal {
    log(json!({ "event": "failed", "why": why.to_string() }));
    Refusal(
        StatusCode::INTERNAL_SERVER_ERROR,
        "the server failed: try again later".into(),
    )
}

impl From<rusqlite::Error> for Refusal {
    fn from(e: rusqlite::Error) -> Refusal {
        failed(e)
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let Refusal(status, why) = self;
        (status, Json(json!({ "ok": false, "error": why }))).into_response()
    }
}

// --- Who is asking

/// Who a request comes from, as its token says.
#[derive(Clone)]
enum Caller {
    /// It names no token.
    Nobody,
    Admin,
    Member(Member),
    /// It has the token of an invite, which is good for joining and nothing else.
    Invited(Member),
}

#[derive(Clone)]
struct Member {
    /// The core, by its number here, its id and its name.
    core: i64,
    id: [u8; 32],
    name: String,
    label: String,
    is_owner: bool,
    /// Who it is and what it was granted, when it signed in with a proof. `None` for a
    /// member's own token.
    acting: Option<Arc<identity::Acting>>,
    only_reads: bool,
    who: Who,
}

fn not_a_member<T>() -> Answer<T> {
    refuse(StatusCode::UNAUTHORIZED, "not a member of this core")
}

impl Caller {
    /// The member who asks, of whichever core its token is for. A call that names
    /// its core in the body asks this before it reads that.
    fn someone(&self) -> Answer<&Member> {
        match self {
            Caller::Member(member) => Ok(member),
            Caller::Invited(_) => refuse(
                StatusCode::UNAUTHORIZED,
                "this is the token of an invite: join with it first",
            ),
            _ => not_a_member(),
        }
    }

    /// [`Caller::someone`], when that may change what the core holds.
    fn some_writer(&self) -> Answer<&Member> {
        let member = self.someone()?;
        if member.only_reads {
            let why = "this key can read the core and nothing else";
            return refuse(StatusCode::FORBIDDEN, why);
        }
        Ok(member)
    }

    /// [`Caller::someone`], when that is the owner of its core.
    fn some_owner(&self) -> Answer<&Member> {
        let member = self.someone()?;
        if !member.is_owner {
            return refuse(StatusCode::FORBIDDEN, "only the core's owner may do this");
        }
        Ok(member)
    }

    fn member(&self, core: &[u8; 32]) -> Answer<&Member> {
        self.someone()?.of(core)
    }

    fn owner(&self, core: &[u8; 32]) -> Answer<&Member> {
        self.member(core)?;
        self.some_owner()
    }
}

impl Member {
    fn of(&self, core: &[u8; 32]) -> Answer<&Member> {
        if self.id != *core {
            return not_a_member();
        }
        Ok(self)
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let given = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    given.strip_prefix("Bearer ").map(str::trim)
}

impl Server {
    fn new(
        db: Connection,
        admin: Option<String>,
        grant_key: Option<VerifyingKey>,
        url: Option<String>,
    ) -> Server {
        Server {
            db: Arc::new(Mutex::new(db)),
            // A connection has one request, which waits for one thing at a time.
            turns: Gate::new(1, CONNECTIONS + OWN_CONNECTIONS),
            admin,
            grant_key,
            url,
            memory: Memory::new(),
            patience: PATIENCE,
            window: Default::default(),
            in_log: Default::default(),
            parts: Default::default(),
        }
    }

    /// Whether a proof that names this address is for this server, as far as it knows its
    /// own. One that was made for another is worth nothing here.
    fn is_at(&self, address: &str) -> Answer<()> {
        match &self.url {
            Some(url) if *url != wire::address(address) => refuse(
                StatusCode::FORBIDDEN,
                format!("this server is {url}, and the proof is for {address}"),
            ),
            _ => Ok(()),
        }
    }

    /// The body of a request as JSON, with the memory it takes until it is
    /// answered. Whether the caller may ask is known by then.
    async fn said<T: DeserializeOwned>(&self, who: &Who, req: Request) -> Answer<(T, Held)> {
        let (body, held) = self.read(who, req, wire::JSON_MAX).await?;
        let said = serde_json::from_slice(&body);
        let said =
            said.map_err(|why| bad(format!("the body is not what this call takes: {why}")))?;
        Ok((said, held))
    }

    /// The body of a request, when it has at most `most` bytes and does not come
    /// too slowly: whoever sends it holds memory that others wait for.
    async fn read(&self, who: &Who, req: Request, most: usize) -> Answer<(Vec<u8>, Held)> {
        let too_long = || {
            refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("this call takes at most {most} bytes"),
            )
        };
        let length = req.headers().get(header::CONTENT_LENGTH);
        let length = length.and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        if length.is_some_and(|length| length > most as u64) {
            return too_long();
        }
        let length = length.map_or(most, |length| length as usize);
        let held = self.memory.take(who, length, self.patience.turn).await?;
        let mut body = Vec::new();
        let mut parts = req.into_body().into_data_stream();
        let start = tokio::time::Instant::now() + self.patience.body;
        loop {
            let needs = Duration::from_millis((body.len() * 1000 / SLOWEST) as u64);
            match tokio::time::timeout_at(start + needs, parts.next()).await {
                Ok(None) => return Ok((body, held)),
                Ok(Some(Ok(part))) if body.len() + part.len() > most => return too_long(),
                Ok(Some(Ok(part))) => body.extend_from_slice(&part),
                Ok(Some(Err(why))) => return Err(bad(format!("the body broke off: {why}"))),
                Err(_) => return refuse(StatusCode::REQUEST_TIMEOUT, "the body comes too slowly"),
            }
        }
    }

    /// Runs `f` with the database, off the threads that answer requests, once it
    /// has the turn. Whoever does not get it in time is told so, and nothing was
    /// done.
    async fn on_db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Answer<T> + Send + 'static,
    ) -> Answer<T> {
        let busy = || Refusal(StatusCode::SERVICE_UNAVAILABLE, BUSY.into());
        let until = tokio::time::Instant::now() + self.patience.db;
        let turn = self.turns.enter(until).await.map_err(|_| busy())?;
        let (db, in_log, parts) = (self.db.clone(), self.in_log.clone(), self.parts.clone());
        let work = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let started = Instant::now();
            let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
            let was_in_log = in_log.load(Ordering::Relaxed);
            let before = db.total_changes();
            let done = f(&mut db);
            if db.total_changes() != before {
                parts.changed.send_modify(|n| *n += 1);
            }
            // The log keeps what was dropped until it is written into the file.
            // Only a program that copies the database can stand in the way of
            // that, and then the next request tries again.
            if in_log.load(Ordering::Relaxed) {
                let wait = if was_in_log { Duration::ZERO } else { LOG_WAIT };
                match store::empty_log(&db, wait) {
                    Ok(is_empty) => in_log.store(!is_empty, Ordering::Relaxed),
                    Err(why) => log(json!({ "event": "failed", "why": format!("{why:#}") })),
                }
            }
            if started.elapsed() > SLOW {
                let ms = started.elapsed().as_millis() as u64;
                log(json!({ "event": "slow", "what": "the database", "ms": ms }));
            }
            done
        });
        match tokio::time::timeout(self.patience.work, work).await {
            Ok(done) => done.map_err(failed)?,
            Err(_) => Err(busy()),
        }
    }

    /// Who a token belongs to. `None` when this server does not know it.
    async fn who(&self, token: &str) -> Answer<Option<Caller>> {
        if let Some(admin) = &self.admin {
            if crag_crypto::ct_eq(admin.as_bytes(), token.as_bytes()) {
                return Ok(Some(Caller::Admin));
            }
        }
        let token = wire::token_hash(token);
        self.on_db(move |db| {
            let read = |sql: &str| {
                db.prepare_cached(sql)?
                    .query_row([token], |r| {
                        Ok(Member {
                            core: r.get(0)?,
                            id: r.get(1)?,
                            name: r.get(2)?,
                            label: r.get(3)?,
                            is_owner: r.get(4)?,
                            acting: None,
                            only_reads: r.get(5)?,
                            who: Who {
                                token,
                                account: r.get(6)?,
                            },
                        })
                    })
                    .optional()
            };
            let member = read(
                "SELECT c.n, c.id, c.name, m.label, m.owner, m.reads,
                        COALESCE(c.account, hex(c.id))
                   FROM members m JOIN cores c ON c.n = m.core
                  WHERE m.token_hash = ?1 AND m.revoked_at IS NULL",
            )?;
            if let Some(member) = member {
                return Ok(Some(Caller::Member(member)));
            }
            let invited = read(
                "SELECT c.n, c.id, c.name, i.label, 0, 0, COALESCE(c.account, hex(c.id))
                   FROM invites i JOIN cores c ON c.n = i.core WHERE i.token_hash = ?1",
            )?;
            match invited {
                Some(invited) => Ok(Some(Caller::Invited(invited))),
                None => identity::known(db, &token),
            }
        })
        .await
    }

    /// Whether one more request may be made this minute by the holder of this
    /// token, or by all those together who have none. Tokens nobody knows are
    /// counted with the latter, so making them up gains nothing and leaves
    /// nothing here.
    fn allows(&self, token: Option<[u8; 32]>, path: &str) -> bool {
        let mut window = self.window.lock().unwrap_or_else(|e| e.into_inner());
        if window.since.elapsed() >= Duration::from_secs(60) {
            *window = Window::default();
        }
        let (made, most) = match token {
            Some(token) => (window.tokens.entry(token).or_insert(0), PER_TOKEN_MINUTE),
            None if public_log::is_open(path) => (&mut window.list, LIST_MINUTE),
            None => (&mut window.anonymous, ANONYMOUS_MINUTE),
        };
        *made = made.saturating_add(1);
        *made <= most
    }
}

/// Whether anybody may make this call, with a token or without. A core is made with a grant,
/// or with nothing at all on an open server.
fn is_open(path: &str) -> bool {
    path == "/v2/cores" || public_log::is_open(path) || identity::is_open(path)
}

/// Lets a request in once it is known who is asking, before anything of its body
/// is read, and logs it: method, path, status, time. Never a token, a body or an
/// address.
async fn admit(State(s): State<Server>, req: Request, next: Next) -> Response {
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    let started = Instant::now();
    let mut asked = None;
    let unread = unread::Unread::default();
    let req = req.map(|body| unread.lend(body));
    let resp = match admitted(&s, req, next, &mut asked).await {
        Ok(resp) => resp,
        Err(refusal) => refusal.into_response(),
    };
    if !resp.status().is_success() {
        audit::refused(&s, asked.as_ref(), &path, resp.status());
    }
    log(json!({
        "method": method, "path": path, "status": resp.status().as_u16(),
        "ms": started.elapsed().as_millis() as u64,
    }));
    unread.follows(resp)
}

/// `asked` is who it came from, once that is known.
async fn admitted(
    s: &Server,
    mut req: Request,
    next: Next,
    asked: &mut Option<Caller>,
) -> Answer<Response> {
    // Whether this runs is asked by whatever would restart it. Someone who uses
    // up the allowance of callers without a token must not cause that.
    if req.uri().path() == "/health" {
        return Ok(next.run(req).await);
    }
    let caller = match bearer(req.headers()) {
        Some(token) => s.who(token).await?,
        None => Some(Caller::Nobody),
    };
    asked.clone_from(&caller);
    let token = match &caller {
        Some(Caller::Member(member) | Caller::Invited(member)) => Some(member.who.token),
        // No token has this hash.
        Some(Caller::Admin) => Some([0; 32]),
        Some(Caller::Nobody) | None => None,
    };
    if !s.allows(token, req.uri().path()) {
        return refuse(
            StatusCode::TOO_MANY_REQUESTS,
            "too many requests: wait a minute",
        );
    }
    let Some(caller) = caller else {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "this server does not know that token",
        );
    };
    let path = req.uri().path();
    if matches!(caller, Caller::Nobody) && !is_open(path) {
        return refuse(StatusCode::UNAUTHORIZED, "this call needs a token");
    }
    identity::allows(&caller, path)?;
    req.extensions_mut().insert(caller);
    Ok(next.run(req).await)
}

// --- Reading what is asked

/// What the calls without a body of JSON are asked with.
#[derive(Deserialize)]
struct Asked {
    core: String,
    after: Option<String>,
    sealer: Option<String>,
}

fn id_of(text: &str) -> Answer<[u8; 32]> {
    text.parse::<Id>().map(|id| id.0).map_err(bad)
}

impl Asked {
    fn core(&self) -> Answer<[u8; 32]> {
        id_of(&self.core)
    }

    /// The position to go on after; the start when none is given.
    fn after(&self) -> Answer<i64> {
        let after = self.after.as_deref().unwrap_or("0");
        after
            .parse()
            .map_err(|_| bad(format!("{after:?} is not a position")))
    }
}

/// That this server runs. It asks nobody, so it answers whatever the database is
/// doing: a restart in the middle of that would help nobody.
async fn health() -> Json<Value> {
    Json(json!({ "ok": true }))
}

// --- The database

const SCHEMA: &str = "
-- `n` is never used again: the audit log keeps it. `bytes` is what the entries
-- of the core and the keys left for its members take now.
CREATE TABLE cores (
    n           INTEGER PRIMARY KEY AUTOINCREMENT,
    id          BLOB NOT NULL UNIQUE,
    name        TEXT NOT NULL UNIQUE,
    created_at  TEXT NOT NULL,
    epoch       INTEGER NOT NULL DEFAULT 0,
    account     TEXT,
    quota_bytes INTEGER NOT NULL DEFAULT 0,
    bytes       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_cores_account ON cores (account);
-- `reads` is 1 for a member that can read and nothing else.
CREATE TABLE members (
    token_hash BLOB PRIMARY KEY,
    core       INTEGER NOT NULL,
    label      TEXT NOT NULL,
    owner      INTEGER NOT NULL DEFAULT 0,
    reads      INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    revoked_at TEXT
);
CREATE INDEX idx_members_core ON members (core, label);
-- `used_by` is the hash of the member's own token, once the invite was used.
CREATE TABLE invites (
    token_hash BLOB PRIMARY KEY,
    core       INTEGER NOT NULL,
    label      TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    used_by    BLOB
);
CREATE INDEX idx_invites_core ON invites (core, label);
-- The writer keys a member seals with. A row stays when its member is gone: it
-- says who sealed what is here.
CREATE TABLE member_keys (
    k          INTEGER PRIMARY KEY,
    core       INTEGER NOT NULL,
    key        BLOB NOT NULL,
    token_hash BLOB NOT NULL,
    added_at   TEXT NOT NULL,
    UNIQUE (core, key)
);
CREATE INDEX idx_member_keys_token ON member_keys (token_hash);
CREATE TABLE key_envelopes (
    core  INTEGER NOT NULL,
    label TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    blob  BLOB NOT NULL,
    PRIMARY KEY (core, label, epoch)
);
-- `sealer` is member_keys.k and `signature` the entry's own. `payload` is the
-- payload part without its key, NULL when there was none and once it is dropped.
-- `payload_hash` is of the whole part, and stays.
CREATE TABLE entries (
    seq              INTEGER PRIMARY KEY AUTOINCREMENT,
    core             INTEGER NOT NULL,
    id               BLOB NOT NULL,
    sealer           INTEGER NOT NULL,
    epoch            INTEGER NOT NULL,
    signature        BLOB NOT NULL,
    sealer_signature BLOB NOT NULL,
    header           BLOB NOT NULL,
    payload_len      INTEGER NOT NULL,
    payload          BLOB,
    payload_hash     BLOB,
    at               TEXT NOT NULL,
    UNIQUE (core, id, sealer)
);
CREATE INDEX idx_entries_core ON entries (core, seq);
-- The start of a payload part, its algorithm and its salt or wrapped key,
-- without which nobody opens the rest. It is apart so that an operator can leave
-- it out of a backup that is kept for years: what is dropped here can then not be
-- read from there either.
CREATE TABLE entry_keys (seq INTEGER PRIMARY KEY, key BLOB NOT NULL);
-- The entries whose words a member asked to drop.
CREATE TABLE forgotten (
    core INTEGER NOT NULL,
    id   BLOB NOT NULL,
    PRIMARY KEY (core, id)
) WITHOUT ROWID;
PRAGMA user_version = 2;
";

/// Every change of a core that its members rely on later ([`Mark`]). The database writes them
/// itself for the entries, so that none is ever without one. One of the team has it from
/// [`changed`].
const MARKS: &str = "
CREATE TABLE marks (
    n    INTEGER PRIMARY KEY AUTOINCREMENT,
    core INTEGER NOT NULL,
    mark BLOB    NOT NULL
);
CREATE INDEX marks_core ON marks (core);
INSERT INTO marks (core, mark) SELECT core, randomblob(16) FROM entries GROUP BY core;
CREATE TRIGGER IF NOT EXISTS entries_come AFTER INSERT ON entries BEGIN
    INSERT INTO marks (core, mark) VALUES (NEW.core, randomblob(16));
END;
CREATE TRIGGER IF NOT EXISTS entries_lose_words AFTER UPDATE OF payload ON entries
WHEN OLD.payload IS NOT NULL AND NEW.payload IS NULL BEGIN
    INSERT INTO marks (core, mark) VALUES (NEW.core, randomblob(16));
END;
";

const VERSION: i64 = 2;
/// The tables of the format before this one, whose files have no version.
const V1_TABLES: [&str; 5] = ["cores", "events", "key_envelopes", "members", "entries"];

/// Raise this process's open-file limit to its hard limit: every connection is one,
/// and so is every file of the public list.
#[cfg(unix)]
fn raise_open_files() {
    // SAFETY: getrlimit/setrlimit read and write a plain struct we own.
    unsafe {
        let mut r = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) == 0 && r.rlim_cur < r.rlim_max {
            r.rlim_cur = r.rlim_max;
            let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &r);
        }
    }
}

#[cfg(not(unix))]
fn raise_open_files() {}

fn open_db(path: &Path) -> Result<Connection> {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(raise_open_files);
    let is_old = match path.metadata() {
        Ok(file) => file.len() > 0 && holds_v1(path)?,
        Err(_) => false,
    };
    let opening = || format!("opening {}", path.display());
    let mut conn = Connection::open(path).with_context(opening)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // What is dropped is overwritten in the file and not only unlinked.
    conn.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match version {
        0 => {
            if is_old {
                for table in V1_TABLES {
                    tx.execute_batch(&format!("DROP TABLE IF EXISTS {table};"))?;
                }
            }
            tx.execute_batch(SCHEMA).with_context(opening)?;
        }
        VERSION => {}
        later => bail!(
            "{} is of version {later}, which a newer crag serve made: this one reads version \
             {VERSION}",
            path.display()
        ),
    }
    let has_reads = "SELECT 1 FROM pragma_table_info('members') WHERE name = 'reads'";
    if !tx.prepare(has_reads)?.exists([])? {
        tx.execute_batch("ALTER TABLE members ADD COLUMN reads INTEGER NOT NULL DEFAULT 0")?;
    }
    let has_others = "SELECT 1 FROM pragma_table_info('cores') WHERE name = 'others'";
    if !tx.prepare(has_others)?.exists([])? {
        tx.execute_batch(
            "ALTER TABLE cores ADD COLUMN others BLOB;
             ALTER TABLE cores ADD COLUMN others_epoch INTEGER;",
        )?;
    }
    let has_marks = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'marks'";
    if !tx.prepare(has_marks)?.exists([])? {
        tx.execute_batch(MARKS)?;
    }
    // Each makes what is not there yet, in a file from before it as well.
    for tables in [
        account::tables,
        audit::tables,
        company::tables,
        identity::tables,
        public_log::tables,
        team::tables,
    ] {
        tables(&tx).with_context(opening)?;
    }
    tx.commit()?;
    // What was dropped right before this server last stopped.
    store::empty_log(&conn, LOG_WAIT)?;
    Ok(conn)
}

/// Whether the file has the tables of the format before this one. An error when
/// they hold a core, which this server cannot read. The file is opened to be
/// read here, so that nothing in it is changed then.
fn holds_v1(path: &Path) -> Result<bool> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .with_context(|| format!("opening {}", path.display()))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let has_cores = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'cores'";
    if version != 0 || !conn.prepare(has_cores)?.exists([])? {
        return Ok(false);
    }
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM cores", [], |r| r.get(0))?;
    if count > 0 {
        bail!(
            "{} holds {} in the format before {VERSION}, which this crag serve does not read. \
             Move the file away to start empty; nothing in it was changed.",
            path.display(),
            crag_core::words::plural(usize::try_from(count)?, "core")
        );
    }
    Ok(true)
}

/// The admin token: `CRAG_SERVE_ADMIN_TOKEN`, else the one written beside
/// the data on first start, readable by its owner only.
fn admin_token(data: &Path) -> Result<String> {
    if let Ok(t) = std::env::var("CRAG_SERVE_ADMIN_TOKEN") {
        if t.trim().len() >= 32 {
            return Ok(t.trim().to_string());
        }
        bail!("CRAG_SERVE_ADMIN_TOKEN is shorter than 32 characters");
    }
    let path = data.join("admin.token");
    match private_file::read(&path) {
        Ok(kept) if !kept.text.trim().is_empty() => return Ok(kept.text.trim().to_string()),
        // One that is there and cannot be read is not replaced.
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("reading {}", path.display()))
        }
        _ => {}
    }
    let t = new_token()?;
    private_file::write(&path, &t).with_context(|| format!("writing {}", path.display()))?;
    Ok(t)
}

fn begin(db: &mut Connection) -> Answer<Transaction<'_>> {
    Ok(db.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

/// [`begin`] for what a member changes, who has to be one still: the rest of a request can
/// take a minute to come, and its sender can have been removed meanwhile. Whoever signed
/// in without a seat in the core changes nothing in it, but where the server's own rules
/// say that they manage it.
fn begin_as<'a>(db: &'a mut Connection, member: &Member) -> Answer<Transaction<'a>> {
    let tx = begin(db)?;
    let seat = "SELECT 1 FROM members WHERE token_hash = ?1 AND core = ?2 AND revoked_at IS NULL
                   AND (owner OR NOT ?3)";
    let seat = (
        seat,
        params![member.who.token, member.core, member.is_owner],
    );
    let session = "SELECT 1 FROM sessions WHERE token_hash = ?1 AND core = ?2 AND member IS NULL";
    let session = (session, params![member.who.token, member.core]);
    let has = |(sql, of): (&str, &[&dyn rusqlite::ToSql])| tx.prepare_cached(sql)?.exists(of);
    let manages = member.acting.is_some() && member.is_owner;
    if !has(seat)? && !(manages && has(session)?) {
        return match member.acting.is_some() && !member.is_owner {
            true => refuse(
                StatusCode::FORBIDDEN,
                "only a member of this core may change what it holds",
            ),
            false => not_a_member(),
        };
    }
    Ok(tx)
}

/// A core, as its row has it.
#[derive(Clone, Copy)]
struct CoreRef<'a> {
    /// Its number here, which no other core gets later.
    n: i64,
    id: &'a [u8; 32],
    name: &'a str,
}

/// Who did something to a core.
#[derive(Clone, Copy)]
enum By<'a> {
    Member(&'a Member),
    /// Whoever has the admin token, and what the log says in place of a label.
    Admin(&'a str),
}

/// Something that happened to a core.
struct Told<'a> {
    core: CoreRef<'a>,
    by: By<'a>,
    did: Did<'a>,
}

enum Did<'a> {
    /// The core was put here. `token` is the hash of its owner's.
    Made {
        token: &'a [u8; 32],
        grant: Option<&'a Grant>,
    },
    Invited {
        label: &'a str,
    },
    /// Whoever has this label now can read the core and do nothing else.
    ReadKey {
        label: &'a str,
    },
    /// Whoever takes the open invite with this label owns the core too.
    Owns {
        label: &'a str,
    },
    /// An invite was used. `token` is the hash of the new member's own, and `seat` says
    /// whose it is, when an account service did.
    Joined {
        token: &'a [u8; 32],
        seat: Option<&'a identity::Seat>,
    },
    /// The member registered a key it seals with.
    KeyAdded {
        key: &'a [u8; 32],
    },
    /// The token of a member or an invite ended.
    Removed {
        label: &'a str,
    },
    /// The core has key number `epoch` now.
    KeyChanged {
        epoch: u32,
    },
    /// These were stored. With `restores` they were here before, without their words.
    Stored {
        entries: &'a [&'a Envelope],
        restores: bool,
    },
    /// The words of these entries were dropped.
    Dropped {
        ids: &'a [Id],
    },
    /// Everything the core had is about to go.
    Deleted,
}

/// Says what happened to a core to every part, in the transaction it happens in: what each
/// keeps of it is kept with it, or none of it is.
fn tell(tx: &Transaction, told: &Told) -> Answer<()> {
    // The feed and the account service name the account behind whoever did it. So they hear
    // of a new member once it is known whose that is, and of the end of a core before that
    // is forgotten. The feed also asks whose the core is, which the account part forgets.
    let is_over = matches!(told.did, Did::Deleted);
    if !is_over {
        identity::heard(tx, told)?;
    }
    audit::heard(tx, told)?;
    account::heard(tx, told)?;
    if is_over {
        identity::heard(tx, told)?;
    }
    company::heard(tx, told)?;
    public_log::heard(tx, told)?;
    team::heard(tx, told)
}

impl Member {
    fn core(&self) -> CoreRef<'_> {
        CoreRef {
            n: self.core,
            id: &self.id,
            name: &self.name,
        }
    }

    /// Tells everybody what this member did ([`tell`]).
    fn did(&self, tx: &Transaction, did: Did) -> Answer<()> {
        let (core, by) = (self.core(), By::Member(self));
        tell(tx, &Told { core, by, did })
    }
}

// --- Making a core

/// What a grant from the account service says: this account may make this
/// core, holding at most this many bytes, until then.
#[derive(Deserialize)]
struct Grant {
    aud: String,
    core: String,
    account: String,
    /// The organization the core is for, when it is not the account's own.
    org: Option<String>,
    #[serde(default)]
    quota_bytes: i64,
    /// When it was signed.
    iat: Option<i64>,
    exp: i64,
    /// What people call the account, when the service says so.
    login: Option<String>,
    /// The same key signs who joins a core ([`identity::Seat`]), which makes none.
    #[serde(default)]
    seat: bool,
}

impl Server {
    /// What the account service said in `<payload>.<signature>`, both base64url, when
    /// its Ed25519 signature over the payload's bytes verifies.
    fn of_the_accounts(&self, said: &str) -> std::result::Result<Vec<u8>, &'static str> {
        let key = self.grant_key.as_ref();
        let key = key.ok_or("this server takes no grants")?;
        let (payload, sig) = said
            .trim()
            .split_once('.')
            .ok_or("a grant is payload.signature")?;
        let payload = unbase64url(payload).map_err(|_| "the grant is not base64url")?;
        let sig = unbase64url(sig).map_err(|_| "the grant's signature is not base64url")?;
        key.verify(Message::external(&payload), &sig)
            .map_err(|_| "the grant's signature does not verify")?;
        Ok(payload)
    }

    /// The grant in `Authorization: Grant ...`, when it verifies and has not expired.
    /// Which core it is for is still to be compared.
    fn grant(&self, headers: &HeaderMap) -> std::result::Result<Grant, String> {
        if self.grant_key.is_none() {
            return Err("this server takes no grants".into());
        }
        let raw = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Grant "))
            .ok_or("no grant")?;
        let payload = self.of_the_accounts(raw)?;
        let g: Grant = serde_json::from_slice(&payload)
            .map_err(|_| "the grant is not one this server reads")?;
        if g.aud != "crag-cores" || g.seat {
            return Err("the grant is for another service".into());
        }
        if !is_fresh(g.exp) {
            return Err("the grant has expired or lives too long".into());
        }
        Ok(g)
    }
}

/// Whether what the account service signed until then is good now.
fn is_fresh(exp: i64) -> bool {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    (now..=now + GRANT_MAX_SECS).contains(&exp)
}

async fn create(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    let needs = |why: &str| {
        let why = format!("making a core here needs the admin token or a grant: {why}");
        Refusal(StatusCode::UNAUTHORIZED, why)
    };
    // The admin may make any core; anyone else needs a grant for this one.
    let grant = match (&s.admin, &caller) {
        (None, _) | (_, Caller::Admin) => None,
        _ => Some(s.grant(req.headers()).map_err(|why| needs(&why))?),
    };
    let who = match &grant {
        Some(grant) => Who {
            token: wire::token_hash(&grant.account),
            account: grant.account.clone(),
        },
        None => Who::the_operator(),
    };
    let (b, _held) = s.said::<wire::Share>(&who, req).await?;
    let name = cores::normalise(&b.name).map_err(bad)?;
    if !name.contains('/') {
        return Err(bad(format!(
            "a shared core is named owner/name, not {name}"
        )));
    }
    if grant.as_ref().is_some_and(|grant| grant.core != name) {
        return Err(needs("the grant is for another core"));
    }
    s.is_at(&b.address)?;
    let proven = check_share(&b.header, &b.proof, &name, &b.address, &b.token_hash);
    let (id, _) = proven.map_err(|why| {
        let why = format!("nothing proves that you made this core: {why}");
        Refusal(StatusCode::FORBIDDEN, why)
    })?;
    let label = cores::label(&b.label).map_err(bad)?;
    s.on_db(move |db| {
        let tx = begin(db)?;
        let here: Option<(String, bool)> = tx
            .query_row(
                "SELECT name, EXISTS (SELECT 1 FROM members
                                       WHERE core = n AND token_hash = ?2 AND revoked_at IS NULL)
                   FROM cores WHERE id = ?1",
                params![id.0, b.token_hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match here {
            // The reply to the first call was lost.
            Some((known, true)) if known == name => return Ok(Json(json!({}))),
            Some((known, _)) => {
                return refuse(
                    StatusCode::CONFLICT,
                    format!("this core is shared here already, as {known}"),
                )
            }
            None => {}
        }
        let taken = "SELECT 1 FROM cores WHERE name = ?1";
        if tx.prepare(taken)?.exists([&name])? {
            return refuse(
                StatusCode::CONFLICT,
                format!("another core called {name} is here already"),
            );
        }
        must_be_new(&tx, &b.token_hash)?;
        let (account, quota) = match &grant {
            Some(grant) => {
                account::takes(&tx, grant)?;
                (Some(&grant.account), grant.quota_bytes.max(0))
            }
            None => (None, 0),
        };
        tx.execute(
            "INSERT INTO cores (id, name, created_at, account, quota_bytes)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id.0, name, stamp::utcnow_iso(), account, quota],
        )?;
        let core = tx.last_insert_rowid();
        add_member(&tx, core, &label, Role::Owner, &b.token_hash)?;
        let made = Did::Made {
            token: &b.token_hash,
            grant: grant.as_ref(),
        };
        let owner = Member {
            core,
            id: id.0,
            name,
            label,
            is_owner: true,
            only_reads: false,
            acting: None,
            who: Who {
                token: b.token_hash,
                ..who
            },
        };
        owner.did(&tx, made)?;
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

/// Refuses a token hash that stands for somebody already.
fn must_be_new(tx: &Connection, token: &[u8; 32]) -> Answer<()> {
    let known = "SELECT 1 FROM members WHERE token_hash = ?1
                  UNION ALL SELECT 1 FROM invites WHERE token_hash = ?1";
    if tx.prepare(known)?.exists([token])? {
        return refuse(StatusCode::CONFLICT, "this token is in use: make another");
    }
    Ok(())
}

/// What a member may do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Owner,
    Writer,
    Reader,
}

fn add_member(tx: &Connection, core: i64, label: &str, role: Role, token: &[u8; 32]) -> Answer<()> {
    let (is_owner, only_reads) = (role == Role::Owner, role == Role::Reader);
    tx.execute(
        "INSERT INTO members (token_hash, core, label, owner, reads, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            token,
            core,
            label,
            is_owner,
            only_reads,
            stamp::utcnow_iso()
        ],
    )?;
    Ok(())
}

// --- Members and their keys

async fn invite(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<wire::Invited>> {
    let owner = caller.some_owner()?.clone();
    let (b, _held) = s.said::<wire::Invite>(&owner.who, req).await?;
    owner.of(&b.core)?;
    let label = cores::label(&b.label).map_err(bad)?;
    s.on_db(move |db| {
        let tx = begin_as(db, &owner)?;
        let (core, now) = (owner.core, stamp::utcnow_iso());
        let known: Option<Option<String>> = tx
            .query_row(
                "SELECT expires_at FROM invites
                  WHERE token_hash = ?1 AND core = ?2 AND label = ?3 AND used_by IS NULL
                    AND expires_at > ?4 AND NOT ?5
                 UNION ALL
                 SELECT NULL FROM members
                  WHERE token_hash = ?1 AND core = ?2 AND label = ?3 AND revoked_at IS NULL
                    AND reads AND ?5",
                params![b.token_hash, core, label, now, b.reads],
                |r| r.get(0),
            )
            .optional()?;
        let expires_at = match known {
            // The reply to the first call was lost.
            Some(expires_at) => expires_at,
            None => {
                must_be_new(&tx, &b.token_hash)?;
                // A label names one member: the keys left here for it are wrapped
                // for that member alone.
                let taken = "SELECT 1 FROM members
                              WHERE core = ?1 AND label = ?2 AND revoked_at IS NULL
                             UNION ALL
                             SELECT 1 FROM invites
                              WHERE core = ?1 AND label = ?2 AND used_by IS NULL
                                AND expires_at > ?3";
                if tx.prepare(taken)?.exists(params![core, label, now])? {
                    return refuse(
                        StatusCode::CONFLICT,
                        format!(
                            "{label} is a member of {} already, or invited: give another label",
                            owner.name
                        ),
                    );
                }
                take_back(&tx, core, &label)?;
                if b.reads {
                    add_member(&tx, core, &label, Role::Reader, &b.token_hash)?;
                    owner.did(&tx, Did::ReadKey { label: &label })?;
                    None
                } else {
                    Some(open_invite(&tx, &owner, &label, &b.token_hash)?)
                }
            }
        };
        let current = epoch(&tx, core)?;
        let mut given = HashSet::new();
        for Wrapped { epoch, key } in &b.envelopes {
            if *epoch > current || !given.insert(*epoch) {
                return Err(bad(format!(
                    "{} has no key number {epoch}, or it was sent twice",
                    owner.name
                )));
            }
            leave_key(&tx, core, &label, *epoch, key)?;
        }
        if let Some(Wrapped { epoch, key }) = &b.others {
            if !given.contains(epoch) || key.len() > wire::OTHERS_MAX {
                return Err(bad(
                    "the other keys are too many, or sealed under none of these",
                ));
            }
            let sql = "UPDATE cores SET others = ?2, others_epoch = ?3 WHERE n = ?1";
            tx.execute(sql, params![core, key, epoch])?;
        }
        within_quota(&tx, core, &owner.name, 0)?;
        tx.commit()?;
        Ok(Json(wire::Invited { expires_at }))
    })
    .await
}

/// Opens an invite with this token, and says until when it is good.
fn open_invite(tx: &Transaction, owner: &Member, label: &str, token: &[u8; 32]) -> Answer<String> {
    let (core, now) = (owner.core, stamp::utcnow_iso());
    let open = "SELECT COUNT(*) FROM invites
                 WHERE core = ?1 AND used_by IS NULL AND expires_at > ?2";
    let open: i64 = tx.query_row(open, params![core, now], |r| r.get(0))?;
    if open >= INVITES_MAX {
        return refuse(
            StatusCode::CONFLICT,
            format!("{} has {open} invites that nobody used yet", owner.name),
        );
    }
    let until = stamp::now_micros() + INVITE.as_micros() as u64;
    let expires_at = stamp::iso_of_micros(until);
    tx.execute(
        "INSERT INTO invites (token_hash, core, label, expires_at) VALUES (?1, ?2, ?3, ?4)",
        params![token, core, label, expires_at],
    )?;
    owner.did(tx, Did::Invited { label })?;
    Ok(expires_at)
}

/// Takes back every invite with this label, used or not, and the keys left for
/// it.
fn take_back(tx: &Connection, core: i64, label: &str) -> Answer<()> {
    drop_keys(tx, core, label)?;
    tx.execute(
        "DELETE FROM invites WHERE core = ?1 AND label = ?2",
        params![core, label],
    )?;
    Ok(())
}

/// Drops the keys that were wrapped for a member.
fn drop_keys(tx: &Connection, core: i64, label: &str) -> Answer<()> {
    tx.execute(
        &format!(
            "UPDATE cores SET bytes = bytes -
                    (SELECT COALESCE(SUM({KEY_SIZE}), 0) FROM key_envelopes
                      WHERE core = ?1 AND label = ?2)
              WHERE n = ?1"
        ),
        params![core, label],
    )?;
    tx.execute(
        "DELETE FROM key_envelopes WHERE core = ?1 AND label = ?2",
        params![core, label],
    )?;
    Ok(())
}

/// Leaves an epoch key for a member, wrapped so that only that member opens it.
/// It counts against the quota of the core, like an entry.
fn leave_key(tx: &Connection, core: i64, label: &str, epoch: u32, key: &[u8]) -> Answer<()> {
    if key.len() != WRAPPED {
        return Err(bad(format!("a wrapped key has {WRAPPED} bytes")));
    }
    let known = "SELECT 1 FROM key_envelopes WHERE core = ?1 AND label = ?2 AND epoch = ?3";
    let is_known = tx
        .prepare_cached(known)?
        .exists(params![core, label, epoch])?;
    tx.prepare_cached(
        "INSERT OR REPLACE INTO key_envelopes (core, label, epoch, blob) VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![core, label, epoch, key])?;
    if !is_known {
        tx.prepare_cached(&format!(
            "UPDATE cores SET bytes = bytes +
                    (SELECT {KEY_SIZE} FROM key_envelopes
                      WHERE core = ?1 AND label = ?2 AND epoch = ?3)
              WHERE n = ?1"
        ))?
        .execute(params![core, label, epoch])?;
    }
    Ok(())
}

/// Refuses what took a core more than `room` bytes past its quota.
fn within_quota(tx: &Connection, core: i64, name: &str, room: i64) -> Answer<()> {
    let sql = "SELECT quota_bytes, bytes FROM cores WHERE n = ?1";
    let (quota, bytes): (i64, i64) = tx.query_row(sql, [core], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if quota > 0 && bytes > quota.saturating_add(room) {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("{name} may take {quota} bytes, and this would take it past that"),
        );
    }
    Ok(())
}

async fn join(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    let no_invite = || refuse(StatusCode::UNAUTHORIZED, "this is no invite to that core");
    let Caller::Invited(invited) = caller else {
        return no_invite();
    };
    let (b, _held) = s.said::<wire::Join>(&invited.who, req).await?;
    if invited.id != b.core {
        return no_invite();
    }
    s.is_at(&b.address)?;
    prove(&b.core, &b.key, &b.proof, &b.address, &b.token_hash)?;
    let seat = identity::seat_of(&s, b.account.as_deref(), &b.core, &b.key)?;
    let yes = account::covers(&s, &invited).await?;
    s.on_db(move |db| {
        let tx = begin(db)?;
        account::lets_in(&tx, &invited, seat.as_ref(), yes)?;
        let invite: Option<(String, Option<[u8; 32]>)> = tx
            .query_row(
                "SELECT expires_at, used_by FROM invites WHERE token_hash = ?1",
                [invited.who.token],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let gone = |why| {
            let why = format!("this invite {why}: ask the owner for another");
            refuse(StatusCode::GONE, why)
        };
        let is_new = match invite {
            // The reply to the first call was lost.
            Some((_, Some(by))) if by == b.token_hash => false,
            Some((_, Some(_))) => return gone("was used already"),
            Some((until, None)) if until > stamp::utcnow_iso() => true,
            Some((_, None)) => return gone("has expired"),
            None => return gone("was taken back"),
        };
        let mut member = invited.clone();
        member.who.token = b.token_hash;
        if is_new {
            must_be_new(&tx, &b.token_hash)?;
            add_member(&tx, member.core, &member.label, Role::Writer, &b.token_hash)?;
            tx.execute(
                "UPDATE invites SET used_by = ?2 WHERE token_hash = ?1",
                params![invited.who.token, b.token_hash],
            )?;
            let (token, seat) = (&b.token_hash, seat.as_ref());
            member.did(&tx, Did::Joined { token, seat })?;
        }
        register(&tx, &member, &b.key)?;
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

/// Checks that whoever has this token holds the private half of the key as well.
fn prove(
    core: &[u8; 32],
    key: &[u8; 32],
    proof: &[u8; 64],
    address: &str,
    token: &[u8; 32],
) -> Answer<()> {
    check_key(key, proof, &Id(*core), address, token).map_err(|why| {
        let why = format!("nothing proves that this key is yours: {why}");
        Refusal(StatusCode::FORBIDDEN, why)
    })
}

/// Lets a member seal with a key it proved to hold. A key that belonged to
/// another token of this core belongs to this one from now on.
fn register(tx: &Transaction, member: &Member, key: &[u8; 32]) -> Answer<()> {
    if key_number(tx, member, key)?.is_some() {
        return Ok(());
    }
    let count = "SELECT COUNT(*) FROM member_keys WHERE token_hash = ?1";
    let count: i64 = tx.query_row(count, [member.who.token], |r| r.get(0))?;
    if count >= KEYS_MAX {
        return refuse(
            StatusCode::CONFLICT,
            format!("a member registers at most {KEYS_MAX} keys"),
        );
    }
    tx.execute(
        "INSERT INTO member_keys (core, key, token_hash, added_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (core, key) DO UPDATE
            SET token_hash = excluded.token_hash, added_at = excluded.added_at",
        params![member.core, key, member.who.token, stamp::utcnow_iso()],
    )?;
    member.did(tx, Did::KeyAdded { key })
}

/// Ends the token of a member or an invite, with every key it registered and every key
/// left for it. What it sealed stays.
fn end_member(
    tx: &Transaction,
    core: CoreRef,
    by: By,
    token: &[u8; 32],
    label: &str,
) -> Answer<()> {
    tx.execute(
        "UPDATE members SET revoked_at = ?2 WHERE token_hash = ?1",
        params![token, stamp::utcnow_iso()],
    )?;
    // With the invite a member came by: asking a second time with that would be
    // answered like the first.
    take_back(tx, core.n, label)?;
    let did = Did::Removed { label };
    tell(tx, &Told { core, by, did })
}

/// The number of a key this member registered.
fn key_number(db: &Connection, member: &Member, key: &[u8; 32]) -> Answer<Option<i64>> {
    Ok(db
        .prepare_cached(
            "SELECT k.k FROM member_keys k JOIN members m ON m.token_hash = k.token_hash
              WHERE k.core = ?1 AND k.key = ?2 AND k.token_hash = ?3 AND m.revoked_at IS NULL",
        )?
        .query_row(params![member.core, key, member.who.token], |r| r.get(0))
        .optional()?)
}

async fn add_writer(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    let member = caller.some_writer()?.clone();
    let (b, _held) = s.said::<wire::Register>(&member.who, req).await?;
    member.of(&b.core)?;
    s.is_at(&b.address)?;
    prove(&b.core, &b.key, &b.proof, &b.address, &member.who.token)?;
    s.on_db(move |db| {
        let tx = begin_as(db, &member)?;
        register(&tx, &member, &b.key)?;
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

/// The team made new keys, and an owner passes them on to whoever is not on it, each
/// wrapped for that member alone. It names those it cannot give one to because it has no
/// secret of theirs, and who have no seat in the core either: they are out.
async fn rotate(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<wire::Rotated>> {
    let owner = caller.some_owner()?.clone();
    let (b, _held) = s.said::<wire::Rotate>(&owner.who, req).await?;
    owner.of(&b.core)?;
    s.on_db(move |db| {
        let tx = begin_as(db, &owner)?;
        let core = owner.core;
        let current = epoch(&tx, core)?;
        let holders: Vec<([u8; 32], String)> = tx
            .prepare(
                "SELECT token_hash, label FROM members
                  WHERE core = ?1 AND revoked_at IS NULL
                 UNION ALL
                 SELECT token_hash, label FROM invites WHERE core = ?1 AND used_by IS NULL",
            )?
            .query_map([core], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut removed: Vec<String> = Vec::new();
        for (token, label) in holders
            .iter()
            .filter(|(token, _)| *token != owner.who.token)
        {
            if b.end.contains(label) {
                let lacks_it = team::lacks_key(&tx, &owner, label, current)?;
                end_member(&tx, owner.core(), By::Member(&owner), token, label)?;
                // Then nobody has to wait for another one.
                if lacks_it {
                    team::is_done(&tx, core, label)?;
                }
                removed.push(label.clone());
            }
        }
        let team = team::on_it(&tx, core, &owner.id)?;
        for ForMember { label, epoch, key } in &b.envelopes {
            if *epoch > current {
                return Err(bad(format!("{} has no key number {epoch}", owner.name)));
            }
            // Another command of this owner can have let them in since it looked. An owner
            // leaves its own in any case.
            let is_on = || team.iter().any(|device| device.name == *label);
            let is_here = holders.iter().any(|(_, held)| held == label);
            let needs = is_here && (*label == owner.label || !is_on());
            if !removed.contains(label) && needs {
                leave_key(&tx, core, label, *epoch, key)?;
            }
        }
        within_quota(&tx, core, &owner.name, ROTATE_ROOM)?;
        tx.commit()?;
        Ok(Json(wire::Rotated { removed }))
    })
    .await
}

/// The keys left for the calling member, still wrapped, the number of the core's
/// current key, and which team makes them.
async fn keys(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Asked>,
) -> Answer<Json<wire::Keys>> {
    let member = caller.member(&q.core()?)?.clone();
    s.on_db(move |db| {
        let mut stmt = db.prepare_cached(
            "SELECT epoch, blob FROM key_envelopes WHERE core = ?1 AND label = ?2 ORDER BY epoch",
        )?;
        let rows = stmt.query_map(params![member.core, member.label], |r| {
            Ok(Wrapped {
                epoch: r.get(0)?,
                key: r.get(1)?,
            })
        })?;
        let others = "SELECT others_epoch, others FROM cores WHERE n = ?1 AND others NOT NULL";
        let wrapped = |r: &rusqlite::Row| {
            Ok(Wrapped {
                epoch: r.get(0)?,
                key: r.get(1)?,
            })
        };
        let others = db.prepare_cached(others)?.query_row([member.core], wrapped);
        Ok(Json(wire::Keys {
            envelopes: rows.collect::<rusqlite::Result<_>>()?,
            others: others.optional()?,
            epoch: epoch(db, member.core)?,
            team: team::stand(db, &member)?,
            label: member.label,
        }))
    })
    .await
}

/// The number of a core's current key.
fn epoch(db: &Connection, core: i64) -> Answer<u32> {
    let sql = "SELECT epoch FROM cores WHERE n = ?1";
    Ok(db.prepare_cached(sql)?.query_row([core], |r| r.get(0))?)
}

// --- Entries

/// What an entry takes of its core's quota: the size of its envelope as far as it
/// is still here.
const SIZE: &str = "171 + length(header) + CASE WHEN payload IS NULL THEN 0 ELSE payload_len END";
/// What a wrapped key takes of it.
const KEY_SIZE: &str = "20 + length(CAST(label AS BLOB)) + length(blob)";

async fn push(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Asked>,
    req: Request,
) -> Answer<Response> {
    let member = caller.some_writer()?.of(&q.core()?)?.clone();
    let (done, mark) = take_in(&s, member, &q, req, false).await?;
    Ok(marked(mark, Json(done)))
}

/// Takes back from the owner the words of entries that a member had asked to
/// drop. Nobody here can tell whether the record holds a deletion of them.
async fn restore(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Asked>,
    req: Request,
) -> Answer<Response> {
    let owner = caller.owner(&q.core()?)?.clone();
    let (done, mark) = take_in(&s, owner, &q, req, true).await?;
    Ok(marked(mark, Json(json!({ "restored": done.added }))))
}

/// Reads and stores the envelopes of one request.
async fn take_in(
    s: &Server,
    member: Member,
    q: &Asked,
    req: Request,
    restores: bool,
) -> Answer<(Pushed, Option<Mark>)> {
    let sealer = id_of(q.sealer.as_deref().unwrap_or_default())?;
    let seen = seen(req.headers())?;
    let who = member.clone();
    // Nothing of the body is read for a key the caller has not registered.
    s.on_db(move |db| registered(db, &who, &sealer)).await?;
    account::covers(s, &member).await?;
    let (body, _held) = s.read(&member.who, req, wire::PUSH_MAX).await?;
    let core = Id(member.id);
    let envelopes = tokio::task::spawn_blocking(move || checked(&body, &core, &sealer))
        .await
        .map_err(failed)??;
    let sent = company::lock(s, &member, &sealer, envelopes).await?;
    let work = move |db: &mut Connection| {
        let done = store(db, &member, &sealer, &sent, restores, seen)?;
        Ok((done, newest(db, member.core)?))
    };
    s.on_db(work).await
}

fn registered(db: &Connection, member: &Member, sealer: &[u8; 32]) -> Answer<i64> {
    match key_number(db, member, sealer)? {
        Some(k) => Ok(k),
        None => refuse(
            StatusCode::FORBIDDEN,
            format!(
                "{} has not registered the key {}",
                member.label,
                hex(&sealer[..4])
            ),
        ),
    }
}

/// The envelopes in a body, when `sealer` made every one of them for this core.
fn checked(body: &[u8], core: &Id, sealer: &[u8; 32]) -> Answer<Vec<Envelope>> {
    let envelopes = wire::read_envelopes(body).map_err(bad)?;
    for envelope in &envelopes {
        let about = |why: String| bad(format!("entry {}: {why}", envelope.id.short()));
        if envelope.form != Form::Whole {
            return Err(about("its payload part was dropped".into()));
        }
        let sealed = envelope.check(core, sealer);
        let sound = sealed.and_then(|()| envelope.key_len());
        sound.map_err(|why| about(why.to_string()))?;
    }
    Ok(envelopes)
}

fn store(
    db: &mut Connection,
    member: &Member,
    sealer: &[u8; 32],
    sent: &[ToStore],
    restores: bool,
    seen: Option<Mark>,
) -> Answer<Pushed> {
    still_has(db, member, seen)?;
    let tx = begin(db)?;
    let core = member.core;
    // Asked again: the owner can have removed this member while the body came.
    let sealer = registered(&tx, member, sealer)?;
    let (current, quota, mut bytes): (u32, i64, i64) = tx.query_row(
        "SELECT epoch, quota_bytes, bytes FROM cores WHERE n = ?1",
        [core],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    // Sealed with an older key: a machine that has not yet received the new one.
    // It syncs again and seals with that.
    if sent.iter().any(|e| e.envelope.epoch != current) {
        return refuse(
            StatusCode::CONFLICT,
            format!(
                "the key of {} is number {current} now: sync again to receive it",
                member.name
            ),
        );
    }
    let mut done = Pushed::default();
    let mut stored: Vec<&Envelope> = Vec::new();
    for ToStore {
        envelope,
        payload_hash,
        lock,
    } in sent
    {
        let id = envelope.id;
        let has_words = envelope.payload_len > 0;
        if restores {
            tx.prepare_cached("DELETE FROM forgotten WHERE core = ?1 AND id = ?2")?
                .execute(params![core, id.0])?;
        }
        let here: Option<(i64, bool, i64)> = tx
            .prepare_cached(&format!(
                "SELECT seq, payload_len > 0, {SIZE} FROM entries
                  WHERE core = ?1 AND id = ?2 AND sealer = ?3"
            ))?
            .query_row(params![core, id.0, sealer], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((seq, had_words, size)) = here {
            if !restores && (had_words || !has_words) {
                continue;
            }
            // The new one has words this one lacks. It comes after everything
            // else, so that every copy gets it.
            for table in ["entries", "entry_keys"] {
                tx.execute(&format!("DELETE FROM {table} WHERE seq = ?1"), [seq])?;
            }
            company::forget(&tx, seq)?;
            bytes -= size;
        }
        let is_forgotten = "SELECT 1 FROM forgotten WHERE core = ?1 AND id = ?2";
        let drops = has_words
            && tx
                .prepare_cached(is_forgotten)?
                .exists(params![core, id.0])?;
        let keeps = has_words && !drops;
        let (key, payload) = envelope.payload.split_at(envelope.key_len().map_err(bad)?);
        let payload = lock.as_ref().map_or(payload, |lock| &lock.text);
        let hash = || {
            let hash = payload_hash.clone();
            hash.unwrap_or_else(|| envelope.payload_hash())
        };
        tx.prepare_cached(
            "INSERT INTO entries (core, id, sealer, epoch, signature, sealer_signature, header,
                                  payload_len, payload, payload_hash, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?
        .execute(params![
            core,
            id.0,
            sealer,
            envelope.epoch,
            envelope.signature,
            envelope.sealer_signature,
            envelope.header,
            envelope.payload_len,
            keeps.then_some(payload),
            has_words.then(hash),
            stamp::utcnow_iso(),
        ])?;
        let seq = tx.last_insert_rowid();
        if keeps {
            tx.prepare_cached("INSERT INTO entry_keys (seq, key) VALUES (?1, ?2)")?
                .execute(params![seq, key])?;
            if let Some(lock) = lock {
                company::keep(&tx, seq, lock)?;
            }
        }
        bytes += tx
            .prepare_cached(&format!("SELECT {SIZE} FROM entries WHERE seq = ?1"))?
            .query_row([seq], |r| r.get::<_, i64>(0))?;
        if quota > 0 && bytes > quota {
            return refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "{} may take {quota} bytes, and this push would take it past that",
                    member.name
                ),
            );
        }
        done.added += 1;
        stored.push(envelope);
        if drops {
            done.forgotten.push(id.to_string());
        }
    }
    let sql = "UPDATE cores SET bytes = ?2 WHERE n = ?1";
    tx.execute(sql, [core, bytes])?;
    let entries = &stored;
    member.did(&tx, Did::Stored { entries, restores })?;
    let last = "SELECT COALESCE(MAX(seq), 0) FROM entries WHERE core = ?1";
    done.last = tx.query_row(last, [core], |r| r.get(0))?;
    tx.commit()?;
    Ok(done)
}

async fn pull(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Asked>,
    headers: HeaderMap,
) -> Answer<Response> {
    let member = caller.member(&q.core()?)?.clone();
    let (after, seen) = (q.after()?, seen(&headers)?);
    if after != 0 && seen.is_none() {
        return Err(went_back());
    }
    account::covers(&s, &member).await?;
    // How large the page is shows only once it is made.
    let turn = s.patience.turn;
    let mut held = s.memory.take(&member.who, wire::PAGE_MAX, turn).await?;
    let core = member.core;
    let asks = member.clone();
    let look = move |db: &mut Connection| {
        still_has(db, &asks, seen)?;
        Ok((page(db, core, after)?, newest(db, core)?))
    };
    let ((page, locked), mark) = s.on_db(look).await?;
    let page = company::unlock(&s, &member, page, locked).await?;
    audit::read(&s, &member, page.entries.len()).await?;
    let page = page.to_bytes();
    held.keep(page.len());
    let about = [
        (header::CONTENT_TYPE, wire::ENTRIES_TYPE.to_string()),
        (header::CONTENT_LENGTH, page.len().to_string()),
    ];
    let body = Body::from_stream(parts_of(page, held, s.patience.page));
    Ok(marked(mark, (about, body)))
}

/// What a request says its sender saw last of a core. `None` from somebody who has seen
/// nothing of it yet.
fn seen(headers: &HeaderMap) -> Answer<Option<Mark>> {
    let Some(given) = headers.get(wire::MARK) else {
        return Ok(None);
    };
    let bytes = given.to_str().ok().and_then(|mark| unhex(mark).ok());
    let mark = bytes.and_then(|bytes| bytes.try_into().ok());
    mark.map(Some)
        .ok_or_else(|| bad(format!("{} is not one", wire::MARK)))
}

/// Refuses whoever saw a change of the core that this file does not have. It was put back to
/// an earlier day then, and what they take to be here may be gone. What their devices left to
/// be let into the team with may have been used since, so it goes, and they leave it anew.
fn still_has(db: &mut Connection, member: &Member, seen: Option<Mark>) -> Answer<()> {
    let Some((n, mark)) = seen.as_ref().and_then(|seen| seen.split_first_chunk()) else {
        return Ok(());
    };
    let is_here = db
        .prepare_cached("SELECT 1 FROM marks WHERE n = ?1 AND core = ?2 AND mark = ?3")?
        .exists(params![i64::from_be_bytes(*n), member.core, mark])?;
    if is_here {
        return Ok(());
    }
    let tx = begin(db)?;
    team::leave_anew(&tx, member)?;
    tx.commit()?;
    Err(went_back())
}

/// Notes a change of the core's team, which its members rely on like on an entry.
fn changed(tx: &Transaction, core: i64) -> Answer<()> {
    let sql = "INSERT INTO marks (core, mark) VALUES (?1, randomblob(16))";
    tx.execute(sql, [core])?;
    Ok(())
}

fn went_back() -> Refusal {
    let why = "this server does not have what you saw here last: look at it from the start";
    Refusal(StatusCode::GONE, why.into())
}

/// The last change of a core. `None` while nothing was sent to it.
fn newest(db: &Connection, core: i64) -> Answer<Option<Mark>> {
    let sql = "SELECT n, mark FROM marks WHERE core = ?1 ORDER BY n DESC LIMIT 1";
    let last = db
        .prepare_cached(sql)?
        .query_row([core], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, [u8; 16]>(1)?))
        })
        .optional()?;
    Ok(last.map(|(n, mark)| {
        let mut all = Mark::default();
        all[..8].copy_from_slice(&n.to_be_bytes());
        all[8..].copy_from_slice(&mark);
        all
    }))
}

/// A reply that says how far the core has come.
fn marked(mark: Option<Mark>, reply: impl IntoResponse) -> Response {
    match mark {
        Some(mark) => ([(wire::MARK, hex(&mark))], reply).into_response(),
        None => reply.into_response(),
    }
}

/// A page in parts, each made when the connection has room for it. The page and
/// the memory it takes go once it is read, or after `patience`: whoever has not
/// read it by then gets an error.
fn parts_of(
    page: Vec<u8>,
    held: Held,
    patience: Duration,
) -> impl futures_util::Stream<Item = std::io::Result<Bytes>> {
    let len = page.len();
    let kept = Arc::new(Mutex::new(Some((page, held))));
    let late = Arc::downgrade(&kept);
    tokio::spawn(async move {
        tokio::time::sleep(patience).await;
        if let Some(kept) = late.upgrade() {
            kept.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
    });
    let part = move |at: usize| {
        if at >= len {
            return None;
        }
        let kept = kept.lock().unwrap_or_else(|e| e.into_inner());
        Some(match kept.as_ref() {
            Some((page, _)) => {
                let end = len.min(at + PART);
                (Ok(Bytes::copy_from_slice(&page[at..end])), end)
            }
            None => (Err(std::io::ErrorKind::TimedOut.into()), len),
        })
    };
    futures_util::stream::unfold(0, move |at| std::future::ready(part(at)))
}

/// The entries of a core after a position, as many as fit in one reply, and by their
/// place among them those that are under a company's key ([`company::unlock`]).
fn page(db: &Connection, core: i64, after: i64) -> Answer<(Page, Vec<(usize, Lock)>)> {
    let mut stmt = db.prepare_cached(
        "SELECT e.seq, m.key, e.epoch, e.id, e.signature, e.sealer_signature, e.header,
                e.payload_len, e.payload, e.payload_hash, k.key, l.version, l.wrapped_key
           FROM entries e JOIN member_keys m ON m.k = e.sealer
           LEFT JOIN entry_keys k ON k.seq = e.seq
           LEFT JOIN entry_locks l ON l.seq = e.seq
          WHERE e.core = ?1 AND e.seq > ?2 ORDER BY e.seq",
    )?;
    let mut rows = stmt.query([core, after])?;
    let mut page = Page {
        last: after,
        ..Page::default()
    };
    let mut locked = Vec::new();
    let mut size = 0;
    while let Some(r) = rows.next()? {
        if page.entries.len() == wire::ENTRIES_MAX || size > wire::ENTRIES_BYTES {
            page.more = true;
            break;
        }
        let payload_len: u32 = r.get(7)?;
        let kept: Option<Vec<u8>> = r.get(8)?;
        let hash: Option<Vec<u8>> = r.get(9)?;
        let key: Option<Vec<u8>> = r.get(10)?;
        let (form, payload) = match (key, kept, hash) {
            _ if payload_len == 0 => (Form::Whole, Vec::new()),
            (Some(key), Some(kept), _) => match r.get(11)? {
                Some(version) => {
                    size += kept.len();
                    let lock = Lock {
                        version,
                        wrapped_key: r.get(12)?,
                        text: kept,
                    };
                    locked.push((page.entries.len(), lock));
                    (Form::Whole, key)
                }
                None => (Form::Whole, [key, kept].concat()),
            },
            // It was dropped, or this file is from a backup that left the keys
            // out. Nobody can open it any more.
            (_, _, Some(hash)) => (Form::Dropped, hash),
            _ => return Err(failed("an entry has neither its payload part nor its hash")),
        };
        let envelope = Envelope {
            form,
            epoch: r.get(2)?,
            id: Id(r.get(3)?),
            signature: r.get(4)?,
            sealer_signature: r.get(5)?,
            header: r.get(6)?,
            payload_len,
            payload,
        };
        size += envelope.header.len() + envelope.payload.len() + 171;
        page.last = r.get(0)?;
        page.entries.push((r.get(1)?, envelope));
    }
    Ok((page, locked))
}

/// Drops the words of entries, which is what a copy asks for once a deletion of
/// them counts there: whoever joins later never receives them. The header part,
/// both signatures and every link stay. An entry without a payload part has
/// nothing to drop, and the entries that say who may write are such entries.
async fn forget(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Response> {
    let member = caller.some_writer()?.clone();
    let seen = seen(req.headers())?;
    let (b, _held) = s.said::<wire::Forget>(&member.who, req).await?;
    member.of(&b.core)?;
    let ids = b.ids.into_iter().map(|id| Id(id.0));
    let ids: Vec<Id> = ids.collect();
    let (in_log, parts) = (s.in_log.clone(), s.parts.clone());
    let work = move |db: &mut Connection| {
        still_has(db, &member, seen)?;
        let tx = begin_as(db, &member)?;
        let core = member.core;
        if let Err(held) = audit::may_destroy(&tx, member.core(), Some(&ids)) {
            drop(tx);
            // A device asks again at every sync for as long as the hold is on.
            if parts.audit.is_first_today(&member, ids.len()) {
                audit::was_held(db, member.core(), By::Member(&member), Some(&ids))?;
            }
            return Err(held);
        }
        let mut dropped = Vec::new();
        for id in ids {
            let rows: Vec<(i64, i64)> = tx
                .prepare_cached(
                    "SELECT seq, payload_len FROM entries
                      WHERE core = ?1 AND id = ?2 AND payload IS NOT NULL",
                )?
                .query_map(params![core, id.0], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (seq, size) in &rows {
                tx.execute("UPDATE entries SET payload = NULL WHERE seq = ?1", [seq])?;
                tx.execute("DELETE FROM entry_keys WHERE seq = ?1", [seq])?;
                company::destroy(&tx, *seq, &member.label)?;
                let sql = "UPDATE cores SET bytes = bytes - ?2 WHERE n = ?1";
                tx.execute(sql, [&core, size])?;
            }
            if !rows.is_empty() {
                let sql = "INSERT OR IGNORE INTO forgotten (core, id) VALUES (?1, ?2)";
                tx.execute(sql, params![core, id.0])?;
                dropped.push(id);
            }
        }
        if !dropped.is_empty() {
            member.did(&tx, Did::Dropped { ids: &dropped })?;
            in_log.store(true, Ordering::Relaxed);
        }
        let mark = newest(&tx, core)?;
        tx.commit()?;
        let done = wire::Dropped {
            dropped: dropped.len(),
        };
        Ok(marked(mark, Json(done)))
    };
    let done = s.on_db(work).await?;
    company::finish_destroying(&s).await;
    Ok(done)
}

/// The entries whose words were dropped on request, in the order of their ids.
async fn forgotten(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Asked>,
) -> Answer<Json<wire::Forgotten>> {
    let owner = caller.owner(&q.core()?)?.clone();
    let after = q.after.as_deref().map(id_of).transpose()?;
    s.on_db(move |db| {
        let mut stmt = db.prepare_cached(
            "SELECT id FROM forgotten WHERE core = ?1 AND (?2 IS NULL OR id > ?2)
              ORDER BY id LIMIT ?3",
        )?;
        let ids = stmt.query_map(params![owner.core, after, wire::IDS_MAX as i64], |r| {
            Ok(Id(r.get(0)?).to_string())
        })?;
        Ok(Json(wire::Forgotten {
            ids: ids.collect::<rusqlite::Result<_>>()?,
        }))
    })
    .await
}

// --- The log, and the end of a core

/// A core's log, for its owner: who made it, invited, joined, removed, changed its key and
/// dropped words, and when. It is the feed of the core without what every sync writes there
/// ([`audit::log_of`]).
async fn events(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Asked>,
) -> Answer<Json<wire::Events>> {
    let owner = caller.owner(&q.core()?)?.clone();
    let after = q.after()?;
    s.on_db(move |db| {
        let events = audit::log_of(db, owner.core(), after)?;
        Ok(Json(wire::Events { events }))
    })
    .await
}

/// Everything a core holds, gone: entries, members, invites and the keys left
/// for them. The feed keeps saying what happened to it.
fn erase_core(tx: &Transaction, core: CoreRef, by: By) -> Answer<()> {
    audit::may_destroy(tx, core, None)?;
    let did = Did::Deleted;
    tell(tx, &Told { core, by, did })?;
    let core = core.n;
    tx.execute(
        "DELETE FROM entry_keys WHERE seq IN (SELECT seq FROM entries WHERE core = ?1)",
        [core],
    )?;
    for table in [
        "entries",
        "marks",
        "forgotten",
        "members",
        "invites",
        "member_keys",
        "key_envelopes",
    ] {
        tx.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [core])?;
    }
    tx.execute("DELETE FROM cores WHERE n = ?1", [core])?;
    Ok(())
}

async fn delete_core(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    let owner = caller.some_owner()?.clone();
    let (b, _held) = s.said::<wire::Delete>(&owner.who, req).await?;
    owner.of(&b.core)?;
    let in_log = s.in_log.clone();
    s.on_db(move |db| {
        let tx = begin_as(db, &owner)?;
        let by = By::Member(&owner);
        if let Err(why) = erase_core(&tx, owner.core(), by) {
            drop(tx);
            audit::was_held(db, owner.core(), by, None)?;
            return Err(why);
        }
        in_log.store(true, Ordering::Relaxed);
        tx.commit()?;
        Ok(Json(json!({})))
    })
    .await
}

#[derive(Deserialize)]
struct AccountIn {
    account: String,
}

/// Every core an account made, gone: what the account service calls when the
/// account is deleted. Admin token only. What people called the account goes from the feed
/// too, and the names of its own cores, which begin with that.
async fn delete_account(
    State(s): State<Server>,
    Extension(caller): Extension<Caller>,
    req: Request,
) -> Answer<Json<Value>> {
    if !matches!(caller, Caller::Admin) {
        return refuse(StatusCode::UNAUTHORIZED, "the admin token is required");
    }
    let (b, _held) = s.said::<AccountIn>(&Who::the_operator(), req).await?;
    let in_log = s.in_log.clone();
    s.on_db(move |db| {
        let tx = begin(db)?;
        let cores: Vec<(i64, [u8; 32], String)> = tx
            .prepare("SELECT n, id, name FROM cores WHERE account = ?1 ORDER BY n")?
            .query_map([&b.account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let by = By::Admin("account deleted");
        for (n, id, name) in &cores {
            let is_own = account::org_of(&tx, *n)?.is_none();
            let called = if is_own { hex(id) } else { name.clone() };
            let core = CoreRef {
                n: *n,
                id,
                name: &called,
            };
            if let Err(why) = erase_core(&tx, core, by) {
                drop(tx);
                audit::was_held(db, core, by, None)?;
                return Err(why);
            }
            in_log.store(true, Ordering::Relaxed);
        }
        audit::forget_account(&tx, &b.account)?;
        let what = crag_audit::Action::AccountDelete {
            account: b.account,
            cores: cores.len() as u64,
        };
        audit::write(&tx, None, None, audit::actor(by), what, None)?;
        tx.commit()?;
        let names: Vec<String> = cores.into_iter().map(|(_, _, name)| name).collect();
        Ok(Json(json!({ "ok": true, "deleted": names })))
    })
    .await
}

/// A server on a free loopback port for a test, with its data in the file `db`
/// and [`ADMIN`] as its admin token. Returns its URL.
#[cfg(test)]
pub(crate) fn for_test(db: &Path) -> String {
    start(test_server(db))
}

/// The same, and it signs people in.
#[cfg(test)]
pub(crate) use identity::for_test as signs_in_for_test;

#[cfg(test)]
pub(crate) use company::tests::{Cloud, AWS};
#[cfg(test)]
pub(crate) use public_log::{for_test as for_test_with_list, Nearby};

#[cfg(test)]
fn test_server(db: &Path) -> Server {
    Server::new(open_db(db).unwrap(), Some(ADMIN.into()), None, None)
}

#[cfg(test)]
pub(crate) const ADMIN: &str = "the admin token of a server for tests";

/// Whoever has this label in the first core of the server at `url` leaves the company it
/// is for, and the account service has them taken out. `db` is that server's.
#[cfg(test)]
pub(crate) fn leaves(url: &str, db: &Connection, label: &str) {
    let of_all = "INSERT OR IGNORE INTO core_orgs (core, org) VALUES (1, 'acme');
                  INSERT OR IGNORE INTO member_accounts (token_hash, core, account, since)
                  SELECT token_hash, core, label, '' FROM members WHERE core = 1";
    db.execute_batch(of_all).unwrap();
    let left = json!({ "account": label, "org": "acme", "before": "2999-01-01T00:00:00Z" });
    let asked = ureq::post(&format!("{url}/v1/admin/revoke-account"))
        .set("authorization", &format!("Bearer {ADMIN}"))
        .send_json(left);
    let said: Value = asked.unwrap().into_json().unwrap();
    assert_eq!(said["removed"].as_array().map(Vec::len), Some(1), "{said}");
}

#[cfg(test)]
fn start(server: Server) -> String {
    start_with(server, CONNECTIONS)
}

/// The same with room for `most` connections.
#[cfg(test)]
fn start_with(server: Server, most: usize) -> String {
    let (listener, url) = bound();
    answers(listener, server, most, false);
    url
}

/// A free loopback port, and the address of whoever answers there. A server that is told
/// its own address has to know it before it runs.
#[cfg(test)]
fn bound() -> (std::net::TcpListener, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    (listener, url)
}

/// Answers there for as long as the tests run, and does what the parts do beside
/// answering when it `keeps_up`.
#[cfg(test)]
fn answers(listener: std::net::TcpListener, server: Server, most: usize, keeps_up: bool) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            if keeps_up {
                keep_up(&server);
            }
            let l = TcpListener::from_std(listener).unwrap();
            answer_on(l, server, most, std::future::pending()).await;
        });
    });
}

/// A server with every part on at once.
#[cfg(test)]
pub(crate) struct Whole<'a> {
    /// The folder its data is in.
    pub(crate) data: &'a Path,
    /// Where everybody reaches it.
    pub(crate) url: &'a str,
    /// Its account service, and the key that signs with.
    pub(crate) accounts: (&'a str, VerifyingKey),
    /// The witnesses of its public list, as its settings name them, and what answers for
    /// them.
    pub(crate) witnesses: &'a str,
    pub(crate) nearby: Arc<Nearby>,
    /// The cloud the companies have their keys in.
    pub(crate) cloud: Arc<Cloud>,
}

#[cfg(test)]
impl Whole<'_> {
    /// Starts it, and gives the address it listens on.
    pub(crate) fn start(self) -> String {
        let setup = Setup {
            data: self.data,
            url: Some(self.url),
            admin: Some(ADMIN),
        };
        // The parts read what is in it when they start.
        let conn = open_db(&self.data.join("cores.db")).unwrap();
        let (accounts, key) = self.accounts;
        let public_log = public_log::PublicLog::for_test(&setup, self.witnesses, self.nearby);
        let parts = Parts {
            account: account::for_test(accounts),
            company: company::tests::over(&setup, None, &self.cloud).unwrap(),
            identity: identity::Identity::with(&setup, "", "").unwrap(),
            public_log,
            ..Parts::default()
        };
        let server = Server {
            parts: Arc::new(parts),
            ..Server::new(conn, Some(ADMIN.into()), Some(key), Some(self.url.into()))
        };
        let (listener, address) = bound();
        answers(listener, server, CONNECTIONS, true);
        address
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_core::record::{self, Install, NewNote, Sealer};
    use crag_core::store::schema;
    use crag_crypto::ed25519::SigningKey;
    use crag_crypto::encoding::base64url;
    use crag_record::seal;
    use std::io::{Read as _, Write as _};

    const EPOCH_KEY: [u8; 32] = [4; 32];

    /// A ledger in memory that signs with a fixed key, and a core it made.
    pub(super) struct Ledger {
        pub(super) conn: Connection,
        pub(super) install: Install,
        pub(super) core: i64,
        pub(super) id: Id,
    }

    impl Ledger {
        pub(super) fn new(seed: u8, name: &str) -> Ledger {
            let conn = Connection::open_in_memory().unwrap();
            schema::ensure(&conn).unwrap();
            let install = Install {
                key_file: None,
                given: Some(hex(&[seed; 32])),
                person: None,
                machine: Some("laptop".into()),
            };
            let (core, id) = cores::make(&conn, &install, name).unwrap();
            Ledger {
                conn,
                install,
                core,
                id,
            }
        }

        pub(super) fn sealer(&self) -> Sealer {
            record::maker(&self.conn, &self.install, self.core)
                .unwrap()
                .sealer
        }

        pub(super) fn note(&self, story: &str) -> i64 {
            let named = cores::Named {
                name: cores::name_of(&self.conn, self.core).unwrap(),
                id: Some(self.id),
                project: None,
                file: PathBuf::new(),
            };
            let new = NewNote {
                story,
                note_type: "decision",
                named: Some(&named),
                ..NewNote::default()
            };
            let saved = record::save(&self.conn, &self.install, &new).unwrap();
            assert_eq!((saved.wanted, saved.unsigned), (None, None));
            saved.id
        }

        /// The entries of the core after number `after`.
        pub(super) fn entries(&self, after: i64) -> Vec<(i64, crag_record::Entry)> {
            let all = record::server::unsent(&self.conn, self.core, after, 1000).unwrap();
            all.into_iter()
                .map(|n| (n, record::entry_of(&self.conn, n).unwrap()))
                .collect()
        }

        pub(super) fn last(&self) -> i64 {
            self.entries(0).last().unwrap().0
        }

        /// All of them, sealed by this ledger as it stands on a server at this
        /// epoch.
        pub(super) fn sealed(&self, after: i64, epoch: u32) -> Vec<Envelope> {
            let sealer = self.sealer();
            let entries = self.entries(after).into_iter();
            entries
                .map(|(_, entry)| sealer.seal(&entry, epoch, &EPOCH_KEY).unwrap())
                .collect()
        }

        pub(super) fn share(&self, token: &str, address: &str) -> wire::Share {
            let made = record::maker(&self.conn, &self.install, self.core).unwrap();
            let name = cores::name_of(&self.conn, self.core).unwrap();
            let token_hash = wire::token_hash(token);
            wire::Share {
                proof: made.sealer.prove_share(&name, address, &token_hash),
                name,
                address: address.into(),
                header: made.header,
                label: made.label,
                token_hash,
            }
        }
    }

    /// What stands for a key that is wrapped for `label`.
    fn wrapped(label: &str, epoch: u32) -> Vec<u8> {
        let mut key = format!("{label} {epoch}").into_bytes();
        key.resize(WRAPPED, b'.');
        key
    }

    fn bytes(envelopes: &[Envelope]) -> Vec<u8> {
        envelopes.iter().flat_map(Envelope::to_bytes).collect()
    }

    fn reply(done: std::result::Result<ureq::Response, ureq::Error>) -> (u16, Value) {
        let reply = match done {
            Ok(reply) | Err(ureq::Error::Status(_, reply)) => reply,
            Err(e) => panic!("{e}"),
        };
        (reply.status(), reply.into_json().unwrap_or_default())
    }

    /// A server, its database, a ledger that shares a core there, and the
    /// owner's token.
    pub(super) struct Bed {
        pub(super) dir: PathBuf,
        pub(super) url: String,
        pub(super) db: Connection,
        pub(super) ana: Ledger,
    }

    pub(super) const OWNER: &str = "the token ana made";

    impl Bed {
        pub(super) fn new(name: &str) -> Bed {
            Bed::with(name, PATIENCE)
        }

        pub(super) fn with(name: &str, patience: Patience) -> Bed {
            let dir =
                std::env::temp_dir().join(format!("crag-serve-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let server = test_server(&dir.join("cores.db"));
            let url = start(Server { patience, ..server });
            let bed = Bed {
                db: Connection::open(dir.join("cores.db")).unwrap(),
                ana: Ledger::new(1, "acme/backend"),
                url,
                dir,
            };
            let share = bed.ana.share(OWNER, &bed.url);
            let made = bed.post("/v2/cores", ADMIN, &share);
            assert_eq!(made, (200, json!({})));
            bed.registers(OWNER, &bed.ana.sealer());
            bed
        }

        pub(super) fn post(
            &self,
            path: &str,
            token: &str,
            body: &impl serde::Serialize,
        ) -> (u16, Value) {
            let req = ureq::post(&format!("{}{path}", self.url));
            let req = req.set("authorization", &format!("Bearer {token}"));
            reply(req.send_json(serde_json::to_value(body).unwrap()))
        }

        pub(super) fn get(&self, path: &str, token: &str, more: &[(&str, &str)]) -> (u16, Value) {
            let req = ureq::get(&format!("{}{path}", self.url));
            let mut req = req.query("core", &self.ana.id.to_string());
            for (name, value) in more {
                req = req.query(name, value);
            }
            reply(req.set("authorization", &format!("Bearer {token}")).call())
        }

        pub(super) fn register(&self, token: &str, sealer: &Sealer, proves: &str) -> (u16, Value) {
            let body = wire::Register {
                core: self.ana.id.0,
                key: sealer.key(),
                address: self.url.clone(),
                proof: sealer.prove(&self.url, &wire::token_hash(proves)),
            };
            self.post("/v2/writers", token, &body)
        }

        pub(super) fn registers(&self, token: &str, sealer: &Sealer) {
            assert_eq!(self.register(token, sealer, token), (200, json!({})));
        }

        pub(super) fn send(
            &self,
            path: &str,
            token: &str,
            sealer: &Sealer,
            body: &[u8],
        ) -> (u16, Value) {
            let req = ureq::post(&format!("{}{path}", self.url))
                .query("core", &self.ana.id.to_string())
                .query("sealer", &hex(&sealer.key()))
                .set("authorization", &format!("Bearer {token}"));
            reply(req.send_bytes(body))
        }

        pub(super) fn push(
            &self,
            token: &str,
            sealer: &Sealer,
            sealed: &[Envelope],
        ) -> (u16, Value) {
            self.send("/v2/push", token, sealer, &bytes(sealed))
        }

        pub(super) fn page(&self, token: &str, after: i64) -> Page {
            let mut asked = ureq::get(&format!("{}/v2/pull", self.url))
                .query("core", &self.ana.id.to_string())
                .query("after", &after.to_string())
                .set("authorization", &format!("Bearer {token}"));
            if let Some(mark) = newest(&self.db, 1).ok().flatten() {
                asked = asked.set(wire::MARK, &hex(&mark));
            }
            let reply = asked.call().unwrap();
            assert_eq!(reply.header("content-type"), Some(wire::ENTRIES_TYPE));
            let mut body = Vec::new();
            reply.into_reader().read_to_end(&mut body).unwrap();
            Page::read(&body).unwrap()
        }

        pub(super) fn invite(&self, label: &str, token: &str, epochs: u32) -> (u16, Value) {
            let epochs: Vec<u32> = (0..epochs).collect();
            self.invite_with(label, token, &epochs)
        }

        pub(super) fn invite_with(&self, label: &str, token: &str, epochs: &[u32]) -> (u16, Value) {
            self.opens(label, token, epochs, false)
        }

        /// Makes a key that only reads, whose token this is.
        fn read_key(&self, label: &str, token: &str) -> (u16, Value) {
            self.opens(label, token, &[0], true)
        }

        fn opens(&self, label: &str, token: &str, epochs: &[u32], reads: bool) -> (u16, Value) {
            let envelope = |epoch: &u32| Wrapped {
                epoch: *epoch,
                key: wrapped(label, *epoch),
            };
            let body = wire::Invite {
                core: self.ana.id.0,
                label: label.into(),
                reads,
                token_hash: wire::token_hash(token),
                envelopes: epochs.iter().map(envelope).collect(),
                others: None,
            };
            self.post("/v2/members", OWNER, &body)
        }

        pub(super) fn join(&self, invite: &str, token: &str, sealer: &Sealer) -> (u16, Value) {
            self.join_as(invite, token, sealer, None)
        }

        /// The same with what an account service says of whose the machine is.
        pub(super) fn join_as(
            &self,
            invite: &str,
            token: &str,
            sealer: &Sealer,
            account: Option<String>,
        ) -> (u16, Value) {
            let token_hash = wire::token_hash(token);
            let body = wire::Join {
                core: self.ana.id.0,
                token_hash,
                key: sealer.key(),
                address: self.url.clone(),
                proof: sealer.prove(&self.url, &token_hash),
                account,
            };
            self.post("/v2/join", invite, &body)
        }

        /// Lets a machine in under this label, whose token is the label too.
        pub(super) fn member(&self, label: &str, seed: u8) -> Sealer {
            let sealer = self.key(seed);
            let invite = format!("invite {label}");
            assert_eq!(self.invite(label, &invite, 1).0, 200);
            assert_eq!(self.join(&invite, label, &sealer), (200, json!({})));
            sealer
        }

        /// A key for ana's core, whoever it belongs to.
        pub(super) fn key(&self, seed: u8) -> Sealer {
            let given = Some(hex(&[seed; 32]));
            let install = Install {
                given,
                ..Install::default()
            };
            let conn = Connection::open_in_memory().unwrap();
            schema::ensure(&conn).unwrap();
            let core = cores::arrive(&conn, &self.ana.id, "acme/backend").unwrap();
            record::newcomer(&conn, &install, core).unwrap()
        }

        /// Gives the core key number `epoch`, which has to be the next, as the owner's
        /// device does: it passes it on to those who stay, and everybody else is out.
        pub(super) fn rotate(&self, token: &str, epoch: u32, stay: &[&str]) -> (u16, Value) {
            let envelope = |label: &&str| ForMember {
                label: label.to_string(),
                epoch,
                key: wrapped(label, epoch),
            };
            let body = wire::Rotate {
                core: self.ana.id.0,
                envelopes: stay.iter().map(envelope).collect(),
                end: Vec::new(),
            };
            team::tests::rotate(self, token, epoch, stay, body)
        }

        pub(super) fn one(&self, sql: &str) -> i64 {
            self.db.query_row(sql, [], |r| r.get(0)).unwrap()
        }

        /// What the entries of the core take, counted again.
        pub(super) fn assert_counted(&self) {
            let counted = format!("SELECT COALESCE(SUM({SIZE}), 0) FROM entries");
            let page = self.page(OWNER, 0);
            let sent = page.entries.iter().map(|(_, envelope)| {
                let dropped = envelope.form == Form::Dropped;
                envelope.to_bytes().len() - if dropped { 32 } else { 0 }
            });
            let kept = self.one("SELECT bytes FROM cores");
            let keys = format!("SELECT COALESCE(SUM({KEY_SIZE}), 0) FROM key_envelopes");
            let team = team::size(&self.db, 1, &self.ana.id.0);
            let keys = self.one(&keys) + team.unwrap_or_else(|why| panic!("{}", why.1));
            assert_eq!(kept, self.one(&counted) + keys);
            assert_eq!(kept, sent.sum::<usize>() as i64 + keys);
        }

        /// Whether these bytes are anywhere in the files of the database, as they
        /// are while the server runs.
        pub(super) fn has_on_disk(&self, bytes: &[u8]) -> bool {
            ["cores.db", "cores.db-wal"].iter().any(|file| {
                let file = std::fs::read(self.dir.join(file)).unwrap();
                file.windows(bytes.len()).any(|at| at == bytes)
            })
        }

        /// Begins a request whose body never comes.
        pub(super) fn stalled(
            &self,
            path: &str,
            token: &str,
            length: usize,
        ) -> std::net::TcpStream {
            let addr = self.url.strip_prefix("http://").unwrap();
            let mut stream = std::net::TcpStream::connect(addr).unwrap();
            let request = format!(
                "POST {path} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {token}\r\n\
                 content-length: {length}\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).unwrap();
            stream
        }

        pub(super) fn log(&self) -> Vec<String> {
            let (status, log) = self.get("/v2/events", OWNER, &[]);
            assert_eq!(status, 200, "{log}");
            let log: wire::Events = serde_json::from_value(log).unwrap();
            let line = |e: wire::Event| {
                format!("{}: {} {}", e.actor, e.action, e.detail.unwrap_or_default())
            };
            let lines = log.events.into_iter().map(line);
            lines.map(|line| line.trim_end().to_string()).collect()
        }
    }

    impl Drop for Bed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn why(reply: &(u16, Value)) -> &str {
        reply.1["error"].as_str().unwrap_or_default()
    }

    // --- What the parts are given

    /// A part keeps its files beside the database, and its key is the same one at
    /// every start. One that cannot be read is not replaced.
    #[test]
    fn a_part_has_a_key_of_its_own_and_keeps_it() {
        let bed = Bed::new("part-key");
        let setup = Setup {
            data: &bed.dir,
            url: None,
            admin: None,
        };
        let key = |name| setup.key(name).map(|key| key.verifying_key());
        let first = key("list").unwrap();
        assert_eq!(key("list").unwrap(), first);
        assert_ne!(key("passes").unwrap(), first);
        std::fs::write(bed.dir.join("list.key"), "half of it").unwrap();
        assert!(key("list")
            .unwrap_err()
            .to_string()
            .contains("holds no key"));
        assert_eq!(
            std::fs::read(bed.dir.join("list.key")).unwrap(),
            b"half of it"
        );
    }

    /// A file from before a part had tables gets them, with everything it held.
    #[test]
    fn a_database_from_before_the_parts_goes_on() {
        let bed = Bed::new("before-parts");
        let ana = bed.ana.sealer();
        assert_eq!(bed.push(OWNER, &ana, &bed.ana.sealed(0, 0)).0, 200);
        let theirs = "SELECT name FROM sqlite_master WHERE type = 'table'
                        AND name NOT LIKE 'sqlite_%'";
        let names = |db: &Connection| -> Vec<String> {
            let mut stmt = db.prepare(theirs).unwrap();
            let names = stmt.query_map([], |r| r.get(0)).unwrap();
            names.collect::<rusqlite::Result<_>>().unwrap()
        };
        let all = names(&bed.db);
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch(SCHEMA).unwrap();
        let old = names(&old);
        let parts: Vec<&String> = all.iter().filter(|name| !old.contains(name)).collect();
        assert!(parts.len() >= 10, "{parts:?}");
        for name in &parts {
            let sql = format!("DROP TABLE {name}");
            bed.db.execute_batch(&sql).unwrap();
        }
        let again = open_db(&bed.dir.join("cores.db")).unwrap();
        assert_eq!(names(&again).len(), all.len());
        assert_eq!(
            bed.page(OWNER, 0).entries.len(),
            bed.ana.entries(0).len(),
            "nothing it held is gone"
        );
    }

    /// Whose a core is, and which account is behind its owner, is known from the grant
    /// it was made with, and gone with the core.
    #[test]
    fn the_parts_hear_what_happens_to_a_core() {
        let service = SigningKey::generate().unwrap();
        let dir = std::env::temp_dir().join(format!("crag-serve-parts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cores.db");
        let key = Some(service.verifying_key());
        let server = Server::new(open_db(&file).unwrap(), Some(ADMIN.into()), key, None);
        let mut changed = server.parts.changed.subscribe();
        let url = start(server);
        let db = Connection::open(&file).unwrap();
        let ana = Ledger::new(1, "acme/backend");
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let grant = json!({
            "aud": "crag-cores", "core": "acme/backend", "account": "sarah", "org": "acme",
            "quota_bytes": 0, "iat": now, "exp": now + 300,
        });
        let grant = serde_json::to_vec(&grant).unwrap();
        let signature = service.sign(Message::external(&grant));
        let grant = format!("{}.{}", base64url(&grant), base64url(&signature));
        let post = |path: &str, authorization: &str, body: &Value| {
            let req = ureq::post(&format!("{url}{path}")).set("authorization", authorization);
            reply(req.send_json(body))
        };
        let share = serde_json::to_value(ana.share(OWNER, &url)).unwrap();
        let made = post("/v2/cores", &format!("Grant {grant}"), &share);
        assert_eq!(made, (200, json!({})));
        assert!(changed.has_changed().unwrap(), "a part that waits is woken");
        changed.mark_unchanged();

        let one = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
        let whose = "SELECT COUNT(*) FROM member_accounts a JOIN members m USING (token_hash)
                      WHERE a.account = 'sarah' AND m.label = 'laptop'";
        let org = "SELECT COUNT(*) FROM core_orgs WHERE org = 'acme'";
        assert_eq!((one(whose), one(org)), (1, 1));

        let owner = format!("Bearer {OWNER}");
        let gone = json!({ "core": ana.id.to_string() });
        assert_eq!(post("/v2/cores/delete", &owner, &gone).0, 200);
        assert_eq!((one(whose), one(org)), (0, 0));
        assert!(changed.has_changed().unwrap());
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is under a company's key is given to nobody as if it was not, by a server
    /// that has no such key.
    #[test]
    fn a_locked_entry_never_goes_out_locked() {
        let bed = Bed::new("locked");
        let ana = bed.ana.sealer();
        bed.ana.note("Prices include tax.");
        assert_eq!(bed.push(OWNER, &ana, &bed.ana.sealed(0, 0)).0, 200);
        assert_eq!(bed.get("/v2/pull", OWNER, &[]).0, 200);
        let lock = "INSERT INTO entry_locks (seq, version, wrapped_key)
                    SELECT seq, 1, x'00' FROM entry_keys LIMIT 1";
        assert_eq!(bed.db.execute(lock, []).unwrap(), 1);
        assert_eq!(bed.get("/v2/pull", OWNER, &[]).0, 503);
        bed.db.execute("DELETE FROM entry_locks", []).unwrap();
        assert_eq!(bed.get("/v2/pull", OWNER, &[]).0, 200);
    }

    // --- Making a core

    #[test]
    fn a_core_is_made_only_with_a_valid_grant_for_it_or_the_admin_token() {
        let service = SigningKey::generate().unwrap();
        let db = open_db(Path::new(":memory:")).unwrap();
        let key = Some(service.verifying_key());
        let url = start(Server::new(db, Some(ADMIN.into()), key, None));
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let grant = |by: &SigningKey, core: &str, exp: i64| {
            let grant = json!({
                "aud": "crag-cores", "core": core, "account": "acct-1", "quota_bytes": 2500,
                "exp": exp,
            });
            let grant = serde_json::to_vec(&grant).unwrap();
            let signature = by.sign(Message::external(&grant));
            format!("Grant {}.{}", base64url(&grant), base64url(&signature))
        };
        let ana = Ledger::new(1, "alex/crag");
        let post = |path: &str, authorization: &str, body: Value| {
            let req = ureq::post(&format!("{url}{path}")).set("authorization", authorization);
            reply(req.send_json(body))
        };
        let share = serde_json::to_value(ana.share(OWNER, &url)).unwrap();
        let other = SigningKey::generate().unwrap();
        for refused in [
            "Bearer nope".to_string(),
            String::new(),
            grant(&service, "alex/other", now + 60),
            grant(&service, "alex/crag", now - 1),
            grant(&service, "alex/crag", now + 3600),
            grant(&other, "alex/crag", now + 60),
        ] {
            assert_eq!(
                post("/v2/cores", &refused, share.clone()).0,
                401,
                "{refused}"
            );
        }
        let good = grant(&service, "alex/crag", now + 60);
        assert_eq!(post("/v2/cores", &good, share).0, 200);

        // The quota from the grant holds, and what is refused leaves nothing.
        let owner = format!("Bearer {OWNER}");
        let sealer = ana.sealer();
        let register = wire::Register {
            core: ana.id.0,
            key: sealer.key(),
            address: url.to_string(),
            proof: sealer.prove(&url, &wire::token_hash(OWNER)),
        };
        let register = serde_json::to_value(register).unwrap();
        assert_eq!(post("/v2/writers", &owner, register).0, 200);
        let push = |sealed: &[Envelope]| {
            let req = ureq::post(&format!("{url}/v2/push"))
                .query("core", &ana.id.to_string())
                .query("sealer", &hex(&sealer.key()))
                .set("authorization", &owner);
            reply(req.send_bytes(&bytes(sealed)))
        };
        let first = ana.sealed(0, 0);
        let before = ana.last();
        ana.note(&"x".repeat(1000));
        let note = ana.sealed(before, 0);
        let before = ana.last();
        ana.note("one too many");
        let more = ana.sealed(before, 0);
        assert_eq!(push(&first).0, 200);
        assert_eq!(push(&note).0, 200);
        assert_eq!(push(&more).0, 413);
        assert_eq!(
            push(&note),
            (200, json!({"added": 0, "last": 3, "forgotten": []}))
        );

        // Deleting the account deletes its cores; the admin token alone may.
        let account = json!({ "account": "acct-1" });
        let delete = "/v1/admin/delete-account";
        assert_eq!(post(delete, &owner, account.clone()).0, 401);
        let gone = post(delete, &format!("Bearer {ADMIN}"), account);
        assert_eq!(gone, (200, json!({ "ok": true, "deleted": ["alex/crag"] })));
        assert_eq!(push(&more).0, 401, "its members are gone with it");
    }

    #[test]
    fn nobody_puts_a_core_on_a_server_that_they_did_not_make() {
        let db = open_db(Path::new(":memory:")).unwrap();
        let own = Some("https://cores.example".to_string());
        let url = start(Server::new(db, None, None, own));
        let share = |share: &wire::Share| {
            let body = serde_json::to_value(share).unwrap();
            reply(ureq::post(&format!("{url}/v2/cores")).send_json(body))
        };
        let ana = Ledger::new(1, "acme/backend");
        let here = "https://cores.example";
        let good = || ana.share(OWNER, here);

        // A proof for another server, one that was changed to say this one, one
        // by somebody else's key, for another name or another token, and the
        // header of an entry that is not the first.
        let elsewhere = ana.share(OWNER, "https://other.example");
        let refused = share(&elsewhere);
        assert_eq!(refused.0, 403);
        assert!(why(&refused).starts_with("this server is https://cores.example"));
        let ben = Ledger::new(2, "acme/backend");
        let header = record::entry_of(&ana.conn, ana.last()).unwrap().header;
        for wrong in [
            wire::Share {
                address: here.into(),
                ..elsewhere
            },
            wire::Share {
                header: good().header,
                ..ben.share(OWNER, here)
            },
            wire::Share {
                name: "acme/frontend".into(),
                ..good()
            },
            wire::Share {
                token_hash: [7; 32],
                ..good()
            },
            wire::Share { header, ..good() },
        ] {
            let refused = share(&wrong);
            assert_eq!(refused.0, 403, "{refused:?}");
            assert!(why(&refused).starts_with("nothing proves that you made this core"));
        }
        for (name, label) in [("backend", "laptop"), ("acme/a b", "laptop")] {
            let wrong = wire::Share {
                name: name.into(),
                label: label.into(),
                ..good()
            };
            assert_eq!(share(&wrong).0, 400, "{name}");
        }

        assert_eq!(share(&good()), (200, json!({})));
        assert_eq!(share(&good()), (200, json!({})), "the first reply was lost");
        assert_eq!(share(&ana.share("another token", here)).0, 409);
        let taken = share(&ben.share("the token ben made", here));
        assert_eq!(taken.0, 409);
        assert!(why(&taken).contains("another core called acme/backend"));
        let other = Ledger::new(2, "acme/frontend");
        assert_eq!(
            share(&other.share(OWNER, here)).0,
            409,
            "the token is ana's"
        );
        assert_eq!(share(&other.share("ben", "HTTPS://Cores.Example/")).0, 200);
    }

    // --- Who is asking

    /// Sends these bytes and no more, and gives the first line of the answer.
    fn answer(url: &str, request: &str) -> String {
        let addr = url.strip_prefix("http://").unwrap();
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut reply = [0; 512];
        let n = stream.read(&mut reply).unwrap();
        let reply = String::from_utf8_lossy(&reply[..n]).into_owned();
        reply.lines().next().unwrap_or_default().to_string()
    }

    /// Who is refused by the head of its request is still sending the rest. It has to be
    /// able to, or it reads that the connection broke off, and never why it was refused.
    #[test]
    fn whoever_is_refused_while_it_sends_can_read_the_answer() {
        let bed = Bed::new("still-sending");
        let addr = bed.url.strip_prefix("http://").unwrap();
        for (path, token, length, status) in [
            ("/v2/push", "nobody's", wire::PUSH_MAX, "401 Unauthorized"),
            ("/v2/nothing", ADMIN, 100, "404 Not Found"),
            (
                "/v2/cores",
                ADMIN,
                wire::JSON_MAX + 1,
                "413 Payload Too Large",
            ),
        ] {
            let mut client = std::net::TcpStream::connect(addr).unwrap();
            let wait = Some(Duration::from_secs(20));
            client.set_read_timeout(wait).unwrap();
            let head = format!("POST {path} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {token}\r\ncontent-length: {length}\r\n\r\n");
            client.write_all(head.as_bytes()).unwrap();
            // It is answered by now, and there is nothing it would look at that for.
            std::thread::sleep(Duration::from_millis(300));
            for part in vec![b'x'; length].chunks(64 << 10) {
                client.write_all(part).unwrap();
            }
            let mut said = String::new();
            client.read_to_string(&mut said).unwrap();
            let start = format!("HTTP/1.1 {status}\r\n");
            assert!(said.starts_with(&start), "{path}: {said}");
            assert!(
                said.ends_with("0\r\n\r\n") || length == 100,
                "{path}: {said}"
            );
        }
    }

    /// The body is announced and never sent. Whoever is answered was not waited
    /// for.
    #[test]
    fn who_may_not_ask_is_refused_before_the_body_is_read() {
        let bed = Bed::new("body");
        bed.member("ben", 2);
        assert_eq!(bed.invite("cleo", "invite cleo", 0).0, 200);
        let (core, own) = (bed.ana.id, hex(&bed.ana.sealer().key()));
        let other = hex(&bed.key(9).key());
        let push = format!("/v2/push?core={core}&sealer=");
        for (path, token, status) in [
            (format!("{push}{own}"), "made up", 401),
            (format!("{push}{other}"), OWNER, 403),
            (
                format!("/v2/restore?core={core}&sealer={other}"),
                OWNER,
                403,
            ),
            ("/v2/forget".into(), "made up", 401),
            ("/v2/cores".into(), OWNER, 401),
            ("/v1/admin/delete-account".into(), OWNER, 401),
            // One without a token at all, for every call with a body.
            ("/v2/cores".into(), "", 401),
            (format!("{push}{own}"), "", 401),
            ("/v2/members".into(), "", 401),
            ("/v2/join".into(), "", 401),
            ("/v2/writers".into(), "", 401),
            ("/v2/rotate".into(), "", 401),
            ("/v2/forget".into(), "", 401),
            ("/v2/cores/delete".into(), "", 401),
            ("/v1/admin/delete-account".into(), "", 401),
            // What only an owner may, and what only an invite may.
            ("/v2/members".into(), "ben", 403),
            ("/v2/rotate".into(), "ben", 403),
            ("/v2/cores/delete".into(), "ben", 403),
            ("/v2/join".into(), "ben", 401),
            ("/v2/forget".into(), "invite cleo", 401),
        ] {
            let who = match token {
                "" => String::new(),
                token => format!("authorization: Bearer {token}\r\n"),
            };
            let request =
                format!("POST {path} HTTP/1.1\r\nhost: x\r\n{who}content-length: 900000\r\n\r\n");
            let said = answer(&bed.url, &request);
            assert!(
                said.starts_with(&format!("HTTP/1.1 {status} ")),
                "{path}: {said}"
            );
        }
        // One that is too long is not begun either.
        for (path, length) in [
            (format!("{push}{own}"), wire::PUSH_MAX + 1),
            ("/v2/forget".into(), wire::JSON_MAX + 1),
        ] {
            let request = format!(
                "POST {path} HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {OWNER}\r\n\
                 content-length: {length}\r\n\r\n"
            );
            let said = answer(&bed.url, &request);
            assert!(said.starts_with("HTTP/1.1 413 "), "{path}: {said}");
        }
    }

    /// Nobody is known before the head of a request was read. Whoever does not send
    /// one takes a place for a while, and no more than there is for it.
    #[test]
    fn a_head_that_does_not_end_is_given_up_and_takes_no_more_than_its_place() {
        let dir = std::env::temp_dir().join(format!("crag-serve-heads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let patience = Patience {
            head: Duration::from_secs(3),
            ..PATIENCE
        };
        let server = Server {
            patience,
            ..test_server(&dir.join("cores.db"))
        };
        let url = start_with(server, 3);
        let addr = url.strip_prefix("http://").unwrap();
        let open = |sends: &str| {
            let mut stream = std::net::TcpStream::connect(addr).unwrap();
            let wait = Some(Duration::from_secs(20));
            stream.set_read_timeout(wait).unwrap();
            stream.write_all(sends.as_bytes()).unwrap();
            stream
        };
        let health = "GET /health HTTP/1.1\r\nhost: x\r\n\r\n";
        let begun = "GET /health HTTP/1.1\r\nhost: x\r\nx-long: ";
        // What a connection gives until it is closed, with a word about why or
        // without one.
        let rest = |mut stream: std::net::TcpStream| {
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
            String::from_utf8(rest).unwrap()
        };

        // Three places, all of them taken by somebody who stops in the middle.
        let start = Instant::now();
        let mut slow: Vec<_> = (0..3).map(|_| open(begun)).collect();
        // This machine is answered all the same, as long as it does not do that.
        assert_eq!(answer(&url, health), "HTTP/1.1 200 OK");
        slow.extend((0..OWN_CONNECTIONS).map(|_| open(begun)));
        std::thread::sleep(Duration::from_millis(100));
        assert!(start.elapsed() < patience.head, "{:?}", start.elapsed());
        let mut late = std::net::TcpStream::connect(addr).unwrap();
        // It can be closed before anything was sent.
        let _ = late.write_all(health.as_bytes());
        assert_eq!(rest(late), "", "it is turned away");
        // Each is given up after its time, and then there is room again.
        for stream in slow {
            assert!(!rest(stream).starts_with("HTTP/1.1 200"));
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        assert_eq!(answer(&url, health), "HTTP/1.1 200 OK");
        // One that goes on for ever is stopped at its size, long before its time.
        let start = Instant::now();
        let endless = begun.to_string() + &"x".repeat(2 * HEAD_MAX);
        let said = answer(&url, &endless);
        assert_eq!(said, "HTTP/1.1 431 Request Header Fields Too Large");
        assert!(start.elapsed() < patience.head);
        // A connection is good for one answer, so that nobody holds a place by
        // doing nothing.
        let said = rest(open(health));
        assert!(said.starts_with("HTTP/1.1 200 OK\r\n"), "{said}");
        assert!(said.contains("connection: close\r\n"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Something has the database for long: a slow disk, or a program that copies
    /// it. Whoever waits for it is told in time, and whether this server runs is
    /// answered at once.
    #[test]
    fn a_database_that_does_not_come_free_silences_nobody() {
        let dir = std::env::temp_dir().join(format!("crag-serve-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let server = Server {
            patience: Patience {
                db: Duration::from_millis(400),
                work: Duration::from_millis(1500),
                ..PATIENCE
            },
            ..test_server(&dir.join("cores.db"))
        };
        let db = server.db.clone();
        let url = start_with(server, 30);
        let health = "GET /health HTTP/1.1\r\nhost: x\r\n\r\n";
        let asks = "GET /v2/keys?core=x HTTP/1.1\r\nhost: x\r\nauthorization: Bearer t\r\n\r\n";
        assert_eq!(answer(&url, asks), "HTTP/1.1 401 Unauthorized");
        let held = db.lock().unwrap();
        // The first gets its turn and nothing comes of it. The others do not.
        let start = Instant::now();
        let asking: Vec<_> = (0..12)
            .map(|_| {
                let url = url.clone();
                std::thread::spawn(move || answer(&url, asks))
            })
            .collect();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(answer(&url, health), "HTTP/1.1 200 OK");
        assert!(start.elapsed() < Duration::from_millis(400));
        for asked in asking {
            assert_eq!(asked.join().unwrap(), "HTTP/1.1 503 Service Unavailable");
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        drop(held);
        assert_eq!(answer(&url, asks), "HTTP/1.1 401 Unauthorized");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What was asked before the server is told to stop is answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_stops_finishes_what_it_began() {
        let db = open_db(Path::new(":memory:")).unwrap();
        let server = Server::new(db, None, None, None);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let serving = tokio::spawn(answer_on(listener, server, 9, async {
            let _ = stopped.await;
        }));
        let wait = Duration::from_millis(200);
        let mut client = std::net::TcpStream::connect(addr).unwrap();
        client.write_all(b"GET /health HTTP/1.1\r\n").unwrap();
        tokio::time::sleep(wait).await;
        stop.send(()).unwrap();
        tokio::time::sleep(wait).await;
        assert!(!serving.is_finished());
        client.write_all(b"host: x\r\n\r\n").unwrap();
        let mut said = String::new();
        client.read_to_string(&mut said).unwrap();
        assert!(said.starts_with("HTTP/1.1 200 OK\r\n"), "{said}");
        serving.await.unwrap();
    }

    #[test]
    fn made_up_tokens_use_up_nothing_that_belongs_to_a_member() {
        let db = open_db(Path::new(":memory:")).unwrap();
        let server = Server::new(db, None, None, None);
        // Whoever copies the public list takes nothing from who shares a core or signs in.
        let list = wire::public_log::ABOUT;
        let allows = |token| server.allows(token, "/v2/cores");
        for _ in 0..LIST_MINUTE {
            assert!(server.allows(None, list));
        }
        assert!(!server.allows(None, list));
        for _ in 0..ANONYMOUS_MINUTE {
            assert!(allows(None));
        }
        assert!(!allows(None));
        for _ in 0..PER_TOKEN_MINUTE {
            assert!(allows(Some([1; 32])));
        }
        assert!(!allows(Some([1; 32])) && !server.allows(Some([1; 32]), list));
        assert!(allows(Some([2; 32])));
        assert_eq!(server.window.lock().unwrap().tokens.len(), 2);
        // A minute later nothing is left of it.
        let ago = Instant::now().checked_sub(Duration::from_secs(61)).unwrap();
        server.window.lock().unwrap().since = ago;
        assert!(allows(None) && allows(Some([1; 32])) && server.allows(None, list));
        assert_eq!(server.window.lock().unwrap().tokens.len(), 1);

        let bed = Bed::new("allowance");
        let mut last = 0;
        for i in 0..=ANONYMOUS_MINUTE {
            last = bed.get("/v2/keys", &format!("made up {i}"), &[]).0;
        }
        assert_eq!(last, 429);
        assert_eq!(bed.get("/v2/keys", OWNER, &[]).0, 200);
        assert_eq!(
            bed.get("/health", "made up", &[]),
            (200, json!({ "ok": true }))
        );
    }

    // --- Members

    /// Someone who sends a body slowly holds memory that others wait for. It can
    /// cost their own token and account something, and nobody else, and not for
    /// long.
    #[test]
    fn a_body_that_does_not_come_holds_up_nobody_else() {
        let bed = Bed::with(
            "stalled",
            Patience {
                turn: Duration::from_millis(300),
                body: Duration::from_secs(3),
                ..PATIENCE
            },
        );
        let (ana, ben) = (bed.ana.sealer(), bed.member("ben", 2));
        let other = Ledger::new(7, "acme/other");
        let share = other.share("theirs", &bed.url);
        assert_eq!(bed.post("/v2/cores", ADMIN, &share).0, 200);

        let path = |sealer: &Sealer| {
            let (core, sealer) = (bed.ana.id, hex(&sealer.key()));
            format!("/v2/push?core={core}&sealer={sealer}")
        };
        let mut stalled = bed.stalled(&path(&ana), OWNER, wire::PUSH_MAX);
        // Its own token waits for it, and is told so.
        let busy = loop {
            let tried = bed.push(OWNER, &ana, &[]);
            if tried.0 != 200 {
                break tried;
            }
        };
        assert_eq!(busy.0, 429);
        assert!(why(&busy).contains("one at a time"), "{busy:?}");
        // So does what is as large for the same account.
        let mut second = bed.stalled(&path(&ben), "ben", wire::PUSH_MAX);
        let mut said = [0; 64];
        let n = second.read(&mut said).unwrap();
        assert!(said[..n].starts_with(b"HTTP/1.1 429 "));
        // Small ones pass, and so does everybody else.
        assert_eq!(bed.push("ben", &ben, &[]).0, 200);
        let body = wire::Forget {
            core: other.id.0,
            ids: vec![],
        };
        assert_eq!(bed.post("/v2/forget", "theirs", &body).0, 200);

        let n = stalled.read(&mut said).unwrap();
        assert!(said[..n].starts_with(b"HTTP/1.1 408 "), "it is given up");
        assert_eq!(bed.push(OWNER, &ana, &[]).0, 200);
    }

    /// A page takes memory until it was read. Someone who does not read it keeps
    /// that for a while and no longer.
    #[tokio::test]
    async fn a_page_nobody_reads_is_let_go_of() {
        let memory = Memory::new();
        let who = Who {
            token: [1; 32],
            account: "ana".into(),
        };
        let all = memory.all.available_permits();
        let wait = Duration::from_millis(100);
        let take = |bytes| memory.take(&who, bytes, wait);
        let mut held = take(wire::PAGE_MAX).await.ok().unwrap();
        assert!(take(1).await.is_err(), "one at a time");
        let page = vec![7; 3 * PART + 1];
        held.keep(page.len());
        assert_eq!(
            memory.all.available_permits(),
            all - takes(page.len()) as usize
        );
        let read = parts_of(page.clone(), held, Duration::from_secs(60));
        let read: Vec<Bytes> = read.map(|part| part.unwrap()).collect().await;
        assert_eq!((read.len(), read.concat()), (4, page.clone()));
        assert_eq!(memory.all.available_permits(), all, "it was read");

        let held = take(page.len()).await.ok().unwrap();
        let mut unread = Box::pin(parts_of(page, held, wait));
        assert!(unread.next().await.unwrap().is_ok());
        tokio::time::sleep(wait * 5).await;
        assert_eq!(memory.all.available_permits(), all, "it is let go of");
        assert!(take(1).await.is_ok());
        assert!(unread.next().await.unwrap().is_err());
        assert!(unread.next().await.is_none());
    }

    #[test]
    fn the_keys_left_for_members_count_and_have_an_end() {
        let bed = Bed::new("wrapped");
        bed.member("ben", 2);
        bed.assert_counted();
        // Only the numbers a core has had, each once.
        for epochs in [&[1][..], &[0, 0], &[0, 7]] {
            let refused = bed.invite_with("cleo", "invite cleo", epochs);
            assert_eq!(refused.0, 400, "{epochs:?}: {refused:?}");
        }
        for size in [0, 59, 61, 1024] {
            let body = wire::Invite {
                core: bed.ana.id.0,
                label: "cleo".into(),
                reads: false,
                token_hash: wire::token_hash("invite cleo"),
                envelopes: vec![Wrapped {
                    epoch: 0,
                    key: vec![1; size],
                }],
                others: None,
            };
            let refused = bed.post("/v2/members", OWNER, &body);
            assert_eq!(refused.0, 400, "{size}");
            assert!(why(&refused).contains("has 60 bytes"), "{refused:?}");
        }
        assert_eq!(
            bed.one("SELECT COUNT(*) FROM invites WHERE used_by IS NULL"),
            0
        );
        // The same invite sent again adds nothing.
        for _ in 0..3 {
            assert_eq!(bed.invite("cleo", "invite cleo", 1).0, 200);
            bed.assert_counted();
        }

        // A core that is full takes no more members, and can still remove one. The
        // messages of its team count like everything else.
        let sql = "UPDATE cores SET quota_bytes = bytes + 10";
        bed.db.execute(sql, []).unwrap();
        let full = bed.invite("dan", "invite dan", 1);
        assert_eq!(full.0, 413);
        assert!(why(&full).contains("would take it past that"), "{full:?}");
        let done = bed.rotate(OWNER, 1, &["cleo"]);
        assert_eq!(done.1["removed"], json!(["ben"]));
        bed.assert_counted();
        let sql = "UPDATE cores SET quota_bytes = 1, bytes = bytes + ?1";
        bed.db.execute(sql, [ROTATE_ROOM]).unwrap();
        assert_eq!(bed.rotate(OWNER, 2, &["cleo"]).0, 413, "not without end");

        let sql = "UPDATE cores SET quota_bytes = 0";
        bed.db.execute(sql, []).unwrap();
        for i in 1..INVITES_MAX {
            let label = format!("member {i}");
            assert_eq!(bed.invite(&label, &label, 0).0, 200, "{label}");
        }
        let refused = bed.invite("one more", "one more", 0);
        assert_eq!(refused.0, 409);
        assert!(why(&refused).contains("100 invites that nobody used yet"));
    }

    /// Whoever has it is a machine nobody watches, so it can take from the core and
    /// do nothing to it.
    #[test]
    fn a_key_that_reads_can_do_nothing_else() {
        let bed = Bed::new("reads");
        let ana = bed.ana.sealer();
        let sealed = bed.ana.sealed(0, 0);
        assert_eq!(bed.push(OWNER, &ana, &sealed).0, 200);
        let made = (200, json!({ "expires_at": null }));
        assert_eq!(bed.read_key("github", "github"), made);
        assert_eq!(bed.read_key("github", "github"), made, "a lost reply");
        bed.assert_counted();
        // The name is taken, and so is the token.
        assert_eq!(bed.read_key("github", "another").0, 409);
        assert_eq!(bed.invite("github", "github", 1).0, 409);
        assert_eq!(bed.read_key("shop", "github").0, 409);
        assert_eq!(bed.read_key("laptop", "another").0, 409);

        let (status, keys) = bed.get("/v2/keys", "github", &[]);
        let keys: wire::Keys = serde_json::from_value(keys).unwrap();
        assert_eq!((status, keys.label.as_str()), (200, "github"));
        assert_eq!(keys.envelopes[0].key, wrapped("github", 0));
        assert_eq!(bed.page("github", 0).entries.len(), sealed.len());

        // Refused by what it is, whatever it sends, before any of that is read.
        let own = bed.key(5);
        let refused = [
            bed.register("github", &own, "github"),
            bed.push("github", &own, &[]),
            bed.push("github", &ana, &sealed),
            bed.send("/v2/restore", "github", &ana, &[]),
            bed.rotate("github", 1, &["github"]),
            bed.get("/v2/events", "github", &[]),
            bed.get("/v2/forgotten", "github", &[]),
            bed.post("/v2/forget", "github", &json!({})),
            bed.post("/v2/members", "github", &json!({})),
            bed.post("/v2/cores/delete", "github", &json!({})),
        ];
        for reply in &refused {
            assert_eq!(reply.0, 403, "{reply:?}");
        }
        let only = "this key can read the core and nothing else";
        for at in [0, 1, 2, 7] {
            assert_eq!(why(&refused[at]), only, "{at}");
        }
        assert_eq!(bed.join("github", "mine", &own).0, 401);
        assert_eq!(bed.one("SELECT COUNT(*) FROM member_keys"), 1);
        assert_eq!(bed.one("SELECT COUNT(*) FROM entries"), sealed.len() as i64);

        // It is given the next key like anybody who stays, and ends like anybody.
        assert_eq!(bed.rotate(OWNER, 1, &["github"]).1["removed"], json!([]));
        let (_, keys) = bed.get("/v2/keys", "github", &[]);
        assert_eq!(keys["epoch"], 1);
        assert_eq!(keys["envelopes"].as_array().unwrap().len(), 2);
        let removed = bed.rotate(OWNER, 2, &[]);
        assert_eq!(removed.1["removed"], json!(["github"]));
        assert_eq!(bed.get("/v2/keys", "github", &[]).0, 401);
        assert_eq!(bed.read_key("github", "a new one"), made);
        let log = bed.log();
        assert!(log.contains(&"laptop: read key made github".to_string()));
        assert!(log.contains(&"laptop: removed github".to_string()));
    }

    #[test]
    fn an_invite_is_exchanged_once_for_a_token_and_only_that_gets_the_keys() {
        let bed = Bed::new("invites");
        let ben = bed.key(2);
        assert_eq!(bed.rotate(OWNER, 1, &[]).0, 200);
        let invited = bed.invite("ben", "invite 1", 2);
        assert_eq!(invited.0, 200);
        let until = invited.1["expires_at"].as_str().unwrap();
        let days = (stamp::parse_iso_micros(until).unwrap() - stamp::now_micros()) / 1_000_000;
        assert!((7 * 86_400 - 60..=7 * 86_400).contains(&days), "{until}");
        assert_eq!(
            bed.invite("ben", "invite 1", 2),
            invited,
            "the reply was lost"
        );
        let taken = bed.invite("ben", "invite 2", 2);
        assert_eq!(taken.0, 409);
        assert!(why(&taken).contains("ben is a member of acme/backend already, or invited"));
        assert_eq!(
            bed.invite("laptop", "invite 2", 2).0,
            409,
            "that is the owner"
        );
        assert_eq!(
            bed.invite("cleo", "invite 1", 2).0,
            409,
            "that token is ben's"
        );
        assert_eq!(bed.invite("a\nb", "invite 2", 2).0, 400);

        // The invite opens nothing by itself, and a key needs its proof.
        let refused = bed.get("/v2/keys", "invite 1", &[]);
        assert_eq!(refused.0, 401);
        assert!(why(&refused).contains("the token of an invite"));
        let mut stolen = wire::Join {
            core: bed.ana.id.0,
            token_hash: wire::token_hash("ben"),
            key: bed.ana.sealer().key(),
            address: bed.url.clone(),
            proof: ben.prove(&bed.url, &wire::token_hash("ben")),
            account: None,
        };
        let refused = bed.post("/v2/join", "invite 1", &stolen);
        assert_eq!(refused.0, 403);
        assert!(why(&refused).contains("nothing proves that this key is yours"));
        stolen.key = ben.key();
        stolen.token_hash = [7; 32];
        assert_eq!(
            bed.post("/v2/join", "invite 1", &stolen).0,
            403,
            "for another token"
        );
        assert_eq!(
            bed.join("invite 1", OWNER, &ben).0,
            409,
            "that token is ana's"
        );

        assert_eq!(bed.join("invite 1", "ben", &ben), (200, json!({})));
        assert_eq!(bed.join("invite 1", "ben", &ben), (200, json!({})), "again");
        let used = bed.join("invite 1", "somebody", &bed.key(3));
        assert_eq!(used.0, 410);
        assert!(why(&used).contains("was used already"));
        let (_, keys) = bed.get("/v2/keys", "ben", &[]);
        let keys: wire::Keys = serde_json::from_value(keys).unwrap();
        assert_eq!((keys.label.as_str(), keys.epoch), ("ben", 1));
        let keys: Vec<_> = keys
            .envelopes
            .iter()
            .map(|k| (k.epoch, &k.key[..]))
            .collect();
        let sent = [wrapped("ben", 0), wrapped("ben", 1)];
        assert_eq!(keys, [(0, &sent[0][..]), (1, &sent[1][..])]);

        // One that nobody used in time is no good, and its label is free again.
        assert_eq!(bed.invite("cleo", "invite 3", 1).0, 200);
        let ago = stamp::utc_iso_seconds_ago(1);
        let sql = "UPDATE invites SET expires_at = ?1 WHERE label = 'cleo'";
        bed.db.execute(sql, [ago]).unwrap();
        let late = bed.join("invite 3", "cleo", &bed.key(3));
        assert_eq!(late.0, 410);
        assert!(why(&late).contains("has expired"));
        assert_eq!(bed.invite("cleo", "invite 4", 1).0, 200);
        assert_eq!(bed.join("invite 3", "cleo", &bed.key(3)).0, 401);
        assert_eq!(bed.join("invite 4", "cleo", &bed.key(3)).0, 200);

        // Only the owner invites, and nobody reads another core's.
        let body = wire::Invite {
            core: bed.ana.id.0,
            label: "dan".into(),
            reads: false,
            token_hash: [9; 32],
            envelopes: vec![],
            others: None,
        };
        assert_eq!(bed.post("/v2/members", "ben", &body).0, 403);
        let body = wire::Invite {
            core: [9; 32],
            ..body
        };
        assert_eq!(bed.post("/v2/members", OWNER, &body).0, 401);
        assert_eq!(
            bed.log(),
            [
                "laptop: created",
                "laptop: writer key added 8a88e3dd",
                "laptop: key changed 1",
                "laptop: invited ben",
                "ben: joined",
                "ben: writer key added 8139770e",
                "laptop: invited cleo",
                "laptop: invited cleo",
                "cleo: joined",
                "cleo: writer key added ed4928c6",
            ]
        );
        assert_eq!(bed.get("/v2/events", "ben", &[]).0, 403);
    }

    #[test]
    fn a_member_registers_keys_it_holds_and_not_without_end() {
        let bed = Bed::new("keys");
        let ben = bed.member("ben", 2);
        let refused = bed.register("ben", &bed.key(3), "another token");
        assert_eq!(refused.0, 403);
        for seed in 10..25 {
            bed.registers("ben", &bed.key(seed));
        }
        bed.registers("ben", &ben);
        assert_eq!(bed.register("ben", &bed.key(25), "ben").0, 409);
        // A key goes with the machine that has it.
        bed.member("ben again", 2);
        assert_eq!(bed.push("ben", &ben, &[]).0, 403);
        assert_eq!(bed.push("ben again", &ben, &[]).0, 200);
    }

    #[test]
    fn a_new_key_ends_everyone_who_does_not_get_it() {
        let bed = Bed::new("rotate");
        let [ben, cleo] = [("ben", 2), ("cleo", 3)].map(|(label, seed)| bed.member(label, seed));
        assert_eq!(bed.invite("dan", "invite dan", 1).0, 200);
        assert_eq!(bed.invite("eve", "invite eve", 1).0, 200);
        assert_eq!(bed.rotate("ben", 1, &["ben"]).0, 403);
        let key = |label: &str, epoch| ForMember {
            label: label.into(),
            epoch,
            key: wrapped(label, epoch),
        };
        let passes = |envelopes, end: &[&str]| {
            let body = wire::Rotate {
                core: bed.ana.id.0,
                envelopes,
                end: end.iter().map(|label| label.to_string()).collect(),
            };
            bed.post("/v2/rotate", OWNER, &body)
        };
        let refused = passes(vec![key("ben", 1)], &[]);
        assert_eq!(refused.0, 400);
        assert_eq!(why(&refused), "acme/backend has no key number 1");
        // The owner does not end itself, and gets keys like everybody else.
        let done = passes(vec![key("laptop", 0)], &["laptop", "nobody"]);
        assert_eq!(done, (200, json!({ "removed": [] })));
        let done = bed.rotate(OWNER, 1, &["ben", "dan", "nobody"]);
        assert_eq!(done, (200, json!({ "removed": ["cleo", "eve"] })));
        for (token, status) in [("ben", 200), ("cleo", 401), (OWNER, 200)] {
            assert_eq!(bed.get("/v2/keys", token, &[]).0, status, "{token}");
        }
        assert_eq!(bed.push("cleo", &cleo, &[]).0, 401);
        assert_eq!(bed.push("ben", &ben, &[]).0, 200);
        let again = bed.join("invite cleo", "cleo", &cleo);
        assert_eq!(
            again.0, 401,
            "the invite she came by does not let her back in"
        );
        assert_eq!(bed.join("invite eve", "eve", &bed.key(5)).0, 401);
        assert_eq!(bed.join("invite dan", "dan", &bed.key(4)).0, 200);
        let (_, keys) = bed.get("/v2/keys", "dan", &[]);
        let keys: wire::Keys = serde_json::from_value(keys).unwrap();
        assert_eq!(keys.epoch, 1);
        let epochs: Vec<u32> = keys.envelopes.iter().map(|key| key.epoch).collect();
        assert_eq!(epochs, [0, 1]);
        let left = "SELECT COUNT(*) FROM key_envelopes WHERE label NOT IN ('ben', 'dan', 'laptop')";
        assert_eq!(bed.one(left), 0);
        let log = bed.log();
        let end = &log[log.len() - 5..];
        assert_eq!(
            end,
            [
                "laptop: removed cleo",
                "laptop: key changed 1",
                "laptop: removed eve",
                "dan: joined",
                "dan: writer key added ca93ac17",
            ]
        );
        // The label is free for somebody else.
        assert_eq!(bed.invite("cleo", "invite 9", 2).0, 200);
    }

    // --- Entries

    #[test]
    fn what_a_member_did_not_seal_for_this_core_and_key_is_not_stored() {
        let bed = Bed::new("push");
        let ana = bed.ana.sealer();
        bed.ana.note("the words");
        let good = bed.ana.sealed(0, 0);
        let stored = || bed.one("SELECT COUNT(*) FROM entries");
        let refuses = |status: u16, token: &str, by: &Sealer, body: &[u8], say: &str| {
            let refused = bed.send("/v2/push", token, by, body);
            assert_eq!(refused.0, status, "{refused:?}");
            assert!(why(&refused).contains(say), "{refused:?}");
            assert_eq!(stored(), 0);
        };
        let stranger = bed.key(9);
        let not_registered = "laptop has not registered the key";
        refuses(403, OWNER, &stranger, &bytes(&good), not_registered);
        // Sealed by somebody else, or for another core.
        let ben = bed.member("ben", 2);
        let by_ana = "the signature does not verify";
        refuses(400, "ben", &ben, &bytes(&good), by_ana);
        let other = Ledger::new(1, "acme/other").sealed(0, 0);
        refuses(400, OWNER, &ana, &bytes(&other), by_ana);
        // Any one byte, in the part the sealer signs itself or by its hash.
        let whole = bytes(&good);
        let last = whole.len() - bytes(&good[2..]).len();
        for at in [1, 7, 40, 110, 170, last + 200, whole.len() - 1] {
            let mut changed = whole.clone();
            changed[at] ^= 1;
            refuses(400, OWNER, &ana, &changed, "");
        }
        refuses(400, OWNER, &ana, &whole[..whole.len() - 1], "cut short");
        let mut dropped = good.clone();
        dropped[2].drop_payload();
        refuses(
            400,
            OWNER,
            &ana,
            &bytes(&dropped),
            "its payload part was dropped",
        );
        let next = bed.ana.sealed(0, 1);
        refuses(
            409,
            OWNER,
            &ana,
            &bytes(&next),
            "is number 0 now: sync again",
        );
        let many = good[0].to_bytes().repeat(wire::ENTRIES_MAX + 1);
        refuses(400, OWNER, &ana, &many, "at most 1000 entries");

        let done = bed.push(OWNER, &ana, &good);
        assert_eq!(
            done,
            (200, json!({ "added": 3, "last": 3, "forgotten": [] }))
        );
        let again = bed.push(OWNER, &ana, &good);
        assert_eq!(again.1["added"], 0);
        bed.assert_counted();
        let page = bed.page("ben", 0);
        let sent: Vec<_> = good.iter().map(|e| (ana.key(), e.clone())).collect();
        assert_eq!((page.last, page.more, &page.entries), (3, false, &sent));
        assert_eq!(bed.page("ben", 2).entries, sent[2..]);
        assert_eq!(
            bed.page("ben", 3),
            Page {
                last: 3,
                ..Page::default()
            }
        );

        // What waits for the owner's new key is refused as soon as there is one.
        assert_eq!(bed.rotate(OWNER, 1, &["ben"]).0, 200);
        assert_eq!(bed.push(OWNER, &ana, &good).0, 409);
        assert_eq!(bed.push(OWNER, &ana, &bed.ana.sealed(3, 1)).0, 200);
    }

    #[test]
    fn dropped_words_stay_away_until_the_owner_sends_them_again() {
        let bed = Bed::new("forget");
        let ana = bed.ana.sealer();
        let first = bed.ana.last();
        bed.ana.note("the token is hunter2");
        bed.ana.note("another");
        let all = bed.ana.sealed(0, 0);
        assert_eq!(bed.push(OWNER, &ana, &all).0, 200);
        let ben = bed.member("ben", 2);
        let ids: Vec<Id> = all.iter().map(|e| e.id).collect();
        let forget = |token: &str, ids: &[Id]| {
            let body = wire::Forget {
                core: bed.ana.id.0,
                ids: ids.iter().map(|id| wire::EntryId(id.0)).collect(),
            };
            bed.post("/v2/forget", token, &body)
        };
        // The salt of the note, without which nobody opens it, and the rest.
        let sealed = &all[2].payload;
        assert!(bed.has_on_disk(&sealed[1..33]) && bed.has_on_disk(&sealed[60..92]));
        // The entries that say who may write have nothing to drop, and an id
        // nobody pushed is not remembered.
        let done = forget("ben", &[ids[0], ids[1], ids[2], Id([7; 32])]);
        assert_eq!(
            done.1,
            json!({ "dropped": 2 }),
            "who the key is, and the note"
        );
        // Nor is any of it left in a file, while the server goes on.
        assert!(!bed.has_on_disk(&sealed[1..33]) && !bed.has_on_disk(&sealed[60..92]));
        assert_eq!(forget("ben", &ids[..3]).1, json!({ "dropped": 0 }));
        assert_eq!(forget("made up", &ids).0, 401);
        bed.assert_counted();
        let page = bed.page("ben", 0);
        let forms: Vec<Form> = page.entries.iter().map(|(_, e)| e.form).collect();
        assert_eq!(
            forms,
            [Form::Whole, Form::Dropped, Form::Dropped, Form::Whole]
        );
        for (sealer, envelope) in &page.entries {
            assert_eq!(envelope.check(&bed.ana.id, sealer), Ok(()));
        }
        let note = &page.entries[2].1;
        let opened = seal::open(&bed.ana.id, note, &EPOCH_KEY).unwrap();
        assert_eq!(opened.header, bed.ana.entries(first)[0].1.header);
        assert_eq!(opened.body, None);
        assert_eq!(bed.one("SELECT COUNT(*) FROM entry_keys"), 1);

        // Somebody else's copy of it does not bring them back.
        let entry = &bed.ana.entries(first)[0].1;
        let copy = ben.seal(entry, 0, &EPOCH_KEY).unwrap();
        let done = bed.push("ben", &ben, std::slice::from_ref(&copy));
        assert_eq!(done.1["forgotten"], json!([ids[2].to_string()]));
        bed.assert_counted();
        let forgotten =
            |token: &str, after: &[(&str, &str)]| bed.get("/v2/forgotten", token, after);
        assert_eq!(forgotten("ben", &[]).0, 403);
        let mut gone = [ids[1].to_string(), ids[2].to_string()];
        gone.sort();
        assert_eq!(forgotten(OWNER, &[]).1, json!({ "ids": gone }));
        let after = forgotten(OWNER, &[("after", &gone[0])]);
        assert_eq!(after.1, json!({ "ids": [gone[1]] }));

        let again = ana.seal(entry, 0, &EPOCH_KEY).unwrap();
        let body = again.to_bytes();
        assert_eq!(
            bed.send("/v2/restore", "ben", &ben, &copy.to_bytes()).0,
            403
        );
        let done = bed.send("/v2/restore", OWNER, &ana, &body);
        assert_eq!(done, (200, json!({ "restored": 1 })));
        bed.assert_counted();
        let page = bed.page("ben", 5);
        assert_eq!(page.entries, [(ana.key(), again)], "after everything else");
        assert_eq!(
            forgotten(OWNER, &[]).1,
            json!({ "ids": [ids[1].to_string()] })
        );
        let log = bed.log();
        let dropped = "ben: words dropped 2 notes".to_string();
        assert!(log.contains(&dropped), "{log:?}");
        assert_eq!(log.last().unwrap(), "laptop: words restored 1 note");
    }

    #[test]
    fn words_that_came_later_take_the_place_of_an_entry_without() {
        let bed = Bed::new("late-words");
        let ana = bed.ana.sealer();
        bed.ana.note("a note");
        let (_, mut entry) = bed.ana.entries(0).pop().unwrap();
        let whole = ana.seal(&entry, 0, &EPOCH_KEY).unwrap();
        entry.body = None;
        let without = ana.seal(&entry, 0, &EPOCH_KEY).unwrap();
        let push = |e: &Envelope| bed.push(OWNER, &ana, std::slice::from_ref(e)).1["added"].clone();
        assert_eq!(push(&without), 1);
        assert_eq!(bed.page(OWNER, 0).last, 1);
        assert_eq!(push(&without), 0);
        assert_eq!(push(&whole), 1);
        assert_eq!(push(&without), 0);
        let page = bed.page(OWNER, 1);
        assert_eq!((page.last, page.entries), (2, vec![(ana.key(), whole)]));
        assert_eq!(bed.one("SELECT COUNT(*) FROM entries"), 1);
        bed.assert_counted();
    }

    #[test]
    fn a_page_ends_after_so_many_entries_or_bytes() {
        let bed = Bed::new("pages");
        let ana = bed.ana.sealer();
        for _ in 0..5 {
            bed.ana.note(&"x".repeat(1 << 20 >> 1));
        }
        for _ in 0..10 {
            bed.ana.note(&"y".repeat(1 << 20 >> 1));
        }
        let all = bed.ana.sealed(0, 0);
        for some in all.chunks(6) {
            assert_eq!(bed.push(OWNER, &ana, some).0, 200);
        }
        let mut got = Vec::new();
        let mut sizes = Vec::new();
        let mut after = 0;
        loop {
            let page = bed.page(OWNER, after);
            sizes.push(page.entries.len());
            got.extend(page.entries.into_iter().map(|(_, e)| e.id));
            after = page.last;
            if !page.more {
                break;
            }
        }
        assert_eq!(got, all.iter().map(|e| e.id).collect::<Vec<_>>());
        // Eight halves of a MiB are just over four, with what is around them.
        assert_eq!(sizes, [10, 7]);

        // A thousand small ones. The rows are made here: pushing them is slow.
        bed.db
            .execute(
                "WITH RECURSIVE i (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM i WHERE n < 1500)
                 INSERT INTO entries (core, id, sealer, epoch, signature, sealer_signature, header,
                                      payload_len, at)
                 SELECT core, randomblob(32), sealer, 0, signature, sealer_signature, header, 0, at
                   FROM entries, i WHERE seq = 1",
                [],
            )
            .unwrap();
        let page = bed.page(OWNER, after);
        assert_eq!((page.entries.len(), page.more), (1000, true));
        let page = bed.page(OWNER, page.last);
        assert_eq!((page.entries.len(), page.more), (500, false));
    }

    /// An operator leaves the table of keys out of a backup that is kept for
    /// years. Nothing in it can be read by anybody, and the record is still whole.
    #[test]
    fn a_backup_without_the_keys_of_entries_has_everything_but_the_words() {
        let bed = Bed::new("backup");
        let ana = bed.ana.sealer();
        bed.ana.note("the words");
        assert_eq!(bed.push(OWNER, &ana, &bed.ana.sealed(0, 0)).0, 200);
        bed.db.execute("DELETE FROM entry_keys", []).unwrap();
        let page = bed.page(OWNER, 0);
        assert_eq!(page.entries.len(), 3);
        for (sealer, envelope) in &page.entries {
            assert_eq!(envelope.check(&bed.ana.id, sealer), Ok(()));
            assert!(seal::open(&bed.ana.id, envelope, &EPOCH_KEY).is_ok());
        }
        assert_eq!(page.entries[2].1.form, Form::Dropped);
    }

    #[test]
    fn a_deleted_core_leaves_one_line_that_says_who_did_it() {
        let bed = Bed::new("delete");
        let ana = bed.ana.sealer();
        bed.ana.note("the words");
        let all = bed.ana.sealed(0, 0);
        assert_eq!(bed.push(OWNER, &ana, &all).0, 200);
        bed.member("ben", 2);
        let body = wire::Delete { core: bed.ana.id.0 };
        assert_eq!(bed.post("/v2/cores/delete", "ben", &body).0, 403);
        let last = &all[all.len() - 1];
        assert!(bed.has_on_disk(&last.header) && bed.has_on_disk(&last.payload[60..]));
        assert_eq!(bed.post("/v2/cores/delete", OWNER, &body).0, 200);
        assert!(!bed.has_on_disk(&last.header) && !bed.has_on_disk(&last.payload[60..]));
        for table in [
            "cores",
            "members",
            "invites",
            "member_keys",
            "key_envelopes",
            "entries",
            "marks",
            "entry_keys",
            "forgotten",
        ] {
            assert_eq!(
                bed.one(&format!("SELECT COUNT(*) FROM {table}")),
                0,
                "{table}"
            );
        }
        let last = "SELECT event FROM audit ORDER BY id DESC LIMIT 1";
        let last: String = bed.db.query_row(last, [], |r| r.get(0)).unwrap();
        let last: Value = serde_json::from_str(&last).unwrap();
        assert_eq!(last["what"]["kind"], "core.delete");
        assert_eq!(last["by"]["member"]["label"], "laptop");
        assert_eq!(last["core"], "acme/backend");
        // It can be shared again, and that log starts with nothing.
        let share = bed.ana.share(OWNER, &bed.url);
        assert_eq!(bed.post("/v2/cores", ADMIN, &share).0, 200);
        assert_eq!(bed.log(), ["laptop: created"]);
    }

    // --- The file

    /// What the server before this one made.
    const V1: &str = "
        CREATE TABLE cores (core TEXT PRIMARY KEY, created_at TEXT NOT NULL,
            epoch INTEGER NOT NULL DEFAULT 0, account TEXT, quota_bytes INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX idx_cores_account ON cores (account);
        CREATE TABLE events (id INTEGER PRIMARY KEY AUTOINCREMENT, core TEXT NOT NULL,
            at TEXT NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL, detail TEXT);
        CREATE INDEX idx_events_core ON events (core, id);
        CREATE TABLE key_envelopes (core TEXT NOT NULL, label TEXT NOT NULL,
            epoch INTEGER NOT NULL, blob BLOB NOT NULL, PRIMARY KEY (core, label, epoch));
        CREATE TABLE members (token_hash TEXT PRIMARY KEY, core TEXT NOT NULL, label TEXT NOT NULL,
            owner INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, revoked_at TEXT);
        CREATE INDEX idx_members_core ON members (core, label);
        CREATE TABLE entries (seq INTEGER PRIMARY KEY AUTOINCREMENT, core TEXT NOT NULL,
            entry_id TEXT NOT NULL, blob BLOB NOT NULL, at TEXT NOT NULL, UNIQUE (core, entry_id));
        CREATE INDEX idx_entries_core ON entries (core, seq);
        INSERT INTO events (core, at, actor, action) VALUES ('a/b', 't', 'x', 'deleted the core');";

    #[test]
    fn a_file_of_the_server_before_this_one_is_left_alone_when_it_holds_a_core() {
        let dir = std::env::temp_dir().join(format!("crag-serve-v1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cores.db");
        let make = |more: &str| {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute_batch(more).unwrap();
        };
        make(V1);
        make("INSERT INTO cores (core, created_at) VALUES ('alex/crag', 't'), ('alex/two', 't')");
        let before = std::fs::read(&path).unwrap();
        for _ in 0..2 {
            let refused = open_db(&path).unwrap_err().to_string();
            assert_eq!(
                refused,
                format!(
                    "{} holds 2 cores in the format before 2, which this crag serve does not \
                     read. Move the file away to start empty; nothing in it was changed.",
                    path.display()
                )
            );
            assert!(std::fs::read(&path).unwrap() == before);
        }
        // Without a core there is nothing to keep.
        make("DELETE FROM cores");
        let conn = open_db(&path).unwrap();
        let events = "SELECT COUNT(*) FROM sqlite_master WHERE name = 'events'";
        let events: i64 = conn.query_row(events, [], |r| r.get(0)).unwrap();
        assert_eq!(events, 0, "there is one log, and it is another one");
        drop(conn);
        assert!(open_db(&path).is_ok(), "and it opens again");
        make("PRAGMA user_version = 3");
        let refused = open_db(&path).unwrap_err().to_string();
        assert!(refused.contains("a newer crag serve made"), "{refused}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_is_refused_off_loopback() {
        let dir = std::env::temp_dir().join(format!("crag-serve-open-{}", std::process::id()));
        let err = run(dir, 0, "0.0.0.0", true).unwrap_err().to_string();
        assert!(err.contains("loopback"), "{err}");
    }
}
