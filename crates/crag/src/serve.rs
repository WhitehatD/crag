//! `crag serve`: the server copies of a core sync through.
//!
//! It stores, per core, sealed entries it cannot read, each under the name
//! the machines gave it, and hands back the ones a copy has not seen, in the
//! order they arrived. It runs no model and searches nothing. crag.sh runs
//! this program; a company runs the same program on its own machine.
//!
//! Who may do what is a token per member, stored only as its SHA-256. Making a
//! core needs either the server's admin token (`CRAG_SERVE_ADMIN_TOKEN`, else
//! written beside its data on first start), or a grant signed by the account
//! service (`CRAG_SERVE_GRANT_KEY`, its Ed25519 public key): crag.sh signs one
//! for an account allowed to make that core, with the core's storage quota.
//! `--open` (anyone may make a core) is refused on any address but loopback.
//! The member that made a core is its owner: it invites members, removes
//! them, changes the core's key, reads its audit log and deletes it.
//!
//! Every action that changes who may reach a core, or the core itself, is
//! written to the core's audit log with the member that did it. Each token is
//! rate limited; each core holds at most its quota of sealed bytes.

use anyhow::{bail, Context, Result};
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The most entries one pull returns.
const PULL_MAX: i64 = 1000;
/// The largest sealed entry accepted, in bytes.
const ENTRY_MAX: usize = 1 << 20;
/// The most entries one push carries.
const PUSH_MAX: usize = 1000;
/// Requests a member token may make in a minute, and requests a minute from
/// callers without one (making a core, a wrong token).
const PER_TOKEN_MINUTE: u32 = 1200;
const ANONYMOUS_MINUTE: u32 = 120;
/// How long a grant from the account service may live, at most.
const GRANT_MAX_SECS: i64 = 600;

#[derive(Clone)]
struct Server {
    db: Arc<Mutex<Connection>>,
    admin: Option<String>,
    /// The account service's Ed25519 public key, for grants.
    grant_key: Option<Vec<u8>>,
    /// Requests counted per caller in the current minute.
    window: Arc<Mutex<std::collections::HashMap<String, (std::time::Instant, u32)>>>,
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
    let conn = open_db(&data.join("cores.db"))?;
    let admin = if open {
        None
    } else {
        Some(admin_token(&data)?)
    };
    let grant_key = match std::env::var("CRAG_SERVE_GRANT_KEY") {
        Ok(k) if !k.trim().is_empty() => {
            let key = base64::engine::general_purpose::STANDARD
                .decode(k.trim())
                .context("CRAG_SERVE_GRANT_KEY is not base64")?;
            if key.len() != 32 {
                bail!("CRAG_SERVE_GRANT_KEY is not an Ed25519 public key (32 bytes)");
            }
            Some(key)
        }
        _ => None,
    };
    let server = Server {
        db: Arc::new(Mutex::new(conn)),
        admin,
        grant_key: grant_key.clone(),
        window: Default::default(),
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        eprintln!(
            "{}",
            json!({
                "at": now(), "event": "listening", "addr": addr.to_string(),
                "data": data.display().to_string(), "open": open,
                "grants": grant_key.is_some(),
            })
        );
        axum::serve(listener, router(server))
            .with_graceful_shutdown(async {
                shutdown_signal().await;
                eprintln!("{}", json!({ "at": now(), "event": "stopping" }));
            })
            .await?;
        Ok(())
    })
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

/// One JSON line per request: method, path, status, time. Never a token, a
/// body or an address.
async fn log_request(State(s): State<Server>, req: Request, next: Next) -> Response {
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    let caller = bearer(req.headers())
        .map(|t| format!("t:{}", &hash(t)[..16]))
        .unwrap_or_else(|| "anonymous".into());
    if !allowed(&s, &caller) {
        return refuse(
            StatusCode::TOO_MANY_REQUESTS,
            "too many requests: wait a minute",
        );
    }
    let started = std::time::Instant::now();
    let resp = next.run(req).await;
    eprintln!(
        "{}",
        json!({
            "at": now(), "method": method, "path": path,
            "status": resp.status().as_u16(), "ms": started.elapsed().as_millis() as u64,
        })
    );
    resp
}

/// Whether `caller` may make one more request this minute.
fn allowed(s: &Server, caller: &str) -> bool {
    let limit = if caller == "anonymous" {
        ANONYMOUS_MINUTE
    } else {
        PER_TOKEN_MINUTE
    };
    let mut w = s.window.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    if w.len() > 100_000 {
        w.retain(|_, (at, _)| now.duration_since(*at).as_secs() < 60);
    }
    let slot = w.entry(caller.to_string()).or_insert((now, 0));
    if now.duration_since(slot.0).as_secs() >= 60 {
        *slot = (now, 0);
    }
    slot.1 += 1;
    slot.1 <= limit
}

async fn health(State(s): State<Server>) -> Response {
    let ok =
        s.db.lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .is_ok();
    if ok {
        Json(json!({ "ok": true })).into_response()
    } else {
        refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "the database does not answer",
        )
    }
}

fn router(server: Server) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/v1/events", get(events))
        .route("/v1/cores/delete", post(delete_core))
        .route("/v1/admin/delete-account", post(delete_account))
        .route("/v1/cores", post(create))
        .route("/v1/members", post(invite))
        .route("/v1/revoke", post(revoke))
        .route("/v1/push", post(push))
        .route("/v1/pull", get(pull))
        .route("/v1/forget", post(forget))
        .route("/v1/rotate", post(rotate))
        .route("/v1/keys", get(keys))
        .layer(DefaultBodyLimit::max(64 << 20))
        .layer(axum::middleware::from_fn_with_state(
            server.clone(),
            log_request,
        ))
        .with_state(server)
}

pub(crate) fn open_db(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS cores (
             core        TEXT PRIMARY KEY,
             created_at  TEXT NOT NULL,
             epoch       INTEGER NOT NULL DEFAULT 0,
             account     TEXT,
             quota_bytes INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS idx_cores_account ON cores (account);
         CREATE TABLE IF NOT EXISTS events (
             id     INTEGER PRIMARY KEY AUTOINCREMENT,
             core   TEXT NOT NULL,
             at     TEXT NOT NULL,
             actor  TEXT NOT NULL,
             action TEXT NOT NULL,
             detail TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_events_core ON events (core, id);
         CREATE TABLE IF NOT EXISTS key_envelopes (
             core  TEXT NOT NULL,
             label TEXT NOT NULL,
             epoch INTEGER NOT NULL,
             blob  BLOB NOT NULL,
             PRIMARY KEY (core, label, epoch)
         );
         CREATE TABLE IF NOT EXISTS members (
             token_hash TEXT PRIMARY KEY,
             core       TEXT NOT NULL,
             label      TEXT NOT NULL,
             owner      INTEGER NOT NULL DEFAULT 0,
             created_at TEXT NOT NULL,
             revoked_at TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_members_core ON members (core, label);
         CREATE TABLE IF NOT EXISTS entries (
             seq      INTEGER PRIMARY KEY AUTOINCREMENT,
             core     TEXT NOT NULL,
             entry_id TEXT NOT NULL,
             blob     BLOB NOT NULL,
             at       TEXT NOT NULL,
             UNIQUE (core, entry_id)
         );
         CREATE INDEX IF NOT EXISTS idx_entries_core ON entries (core, seq);",
    )?;
    Ok(conn)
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
    if let Ok(t) = std::fs::read_to_string(&path) {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    let t = new_token()?;
    std::fs::write(&path, &t)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(t)
}

/// Equal in time independent of where two strings first differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn is_admin(s: &Server, headers: &HeaderMap) -> bool {
    match (&s.admin, bearer(headers)) {
        (Some(admin), Some(given)) => same(admin, given),
        _ => false,
    }
}

/// What a grant from the account service says: this account may make this
/// core, holding at most this many bytes, until then.
#[derive(Deserialize)]
struct Grant {
    aud: String,
    core: String,
    account: String,
    #[serde(default)]
    quota_bytes: i64,
    exp: i64,
}

/// The grant in `Authorization: Grant <payload>.<signature>` (both base64url,
/// the signature Ed25519 over the payload's bytes), when it verifies, is for
/// `core`, and has not expired.
fn grant(s: &Server, headers: &HeaderMap, core: &str) -> std::result::Result<Grant, String> {
    let key = s.grant_key.as_ref().ok_or("this server takes no grants")?;
    let raw = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Grant "))
        .ok_or("no grant")?;
    let (payload, sig) = raw
        .trim()
        .split_once('.')
        .ok_or("a grant is payload.signature")?;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let payload = b64
        .decode(payload)
        .map_err(|_| "the grant is not base64url")?;
    let sig = b64
        .decode(sig)
        .map_err(|_| "the grant's signature is not base64url")?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(&payload, &sig)
        .map_err(|_| "the grant's signature does not verify")?;
    let g: Grant =
        serde_json::from_slice(&payload).map_err(|_| "the grant is not one this server reads")?;
    let now = crag_core::store::stamp::system().as_secs() as i64;
    if g.aud != "crag-cores" {
        return Err("the grant is for another service".into());
    }
    if g.exp < now || g.exp > now + GRANT_MAX_SECS {
        return Err("the grant has expired or lives too long".into());
    }
    if g.core != core {
        return Err("the grant is for another core".into());
    }
    Ok(g)
}

/// Write one line to core `core`'s audit log.
fn event(conn: &Connection, core: &str, actor: &str, action: &str, detail: Option<&str>) {
    let _ = conn.execute(
        "INSERT INTO events (core, at, actor, action, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![core, now(), actor, action, detail],
    );
}

pub(crate) fn new_token() -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no randomness for a token: {e}"))?;
    Ok(crag_core::identity::author::hex(&b))
}

fn hash(token: &str) -> String {
    crag_core::identity::author::hex(&crag_core::identity::author::sha256(token.as_bytes()))
}

fn now() -> String {
    crag_core::store::stamp::utcnow_iso()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

fn refuse(status: StatusCode, why: impl std::fmt::Display) -> Response {
    (
        status,
        Json(json!({ "ok": false, "error": why.to_string() })),
    )
        .into_response()
}

/// The member a token belongs to, in `core`: (label, owner).
fn member(conn: &Connection, core: &str, headers: &HeaderMap) -> Option<(String, bool)> {
    let token = bearer(headers)?;
    conn.query_row(
        "SELECT label, owner FROM members WHERE token_hash = ?1 AND core = ?2 AND revoked_at IS NULL",
        params![hash(token), core],
        |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)),
    )
    .optional()
    .ok()
    .flatten()
}

#[derive(Deserialize)]
struct CreateIn {
    core: String,
    #[serde(default)]
    label: Option<String>,
}

async fn create(State(s): State<Server>, headers: HeaderMap, Json(b): Json<CreateIn>) -> Response {
    let core = match crag_core::cores::normalise(&b.core) {
        Ok(c) if c.contains('/') => c,
        Ok(c) => {
            return refuse(
                StatusCode::BAD_REQUEST,
                format!("a shared core is named owner/name, not {c}"),
            )
        }
        Err(e) => return refuse(StatusCode::BAD_REQUEST, e),
    };
    // The admin may make any core; anyone else needs a grant for this one.
    let (account, quota) = if s.admin.is_none() || is_admin(&s, &headers) {
        (None, 0)
    } else {
        match grant(&s, &headers, &core) {
            Ok(g) => (Some(g.account), g.quota_bytes.max(0)),
            Err(why) => {
                return refuse(
                    StatusCode::UNAUTHORIZED,
                    format!("making a core here needs the admin token or a grant: {why}"),
                )
            }
        }
    };
    let token = match new_token() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let made = conn.execute(
        "INSERT OR IGNORE INTO cores (core, created_at, account, quota_bytes) VALUES (?1, ?2, ?3, ?4)",
        params![core, now(), account, quota],
    );
    match made {
        Ok(0) => refuse(StatusCode::CONFLICT, format!("{core} already exists here")),
        Ok(_) => {
            let label: String = b
                .label
                .unwrap_or_else(|| "owner".into())
                .trim()
                .chars()
                .take(64)
                .collect();
            match conn.execute(
                "INSERT INTO members (token_hash, core, label, owner, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
                params![hash(&token), core, label, now()],
            ) {
                Ok(_) => {
                    event(&conn, &core, &label, "created", account.as_deref());
                    Json(json!({ "ok": true, "core": core, "token": token })).into_response()
                }
                Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
            }
        }
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct MemberIn {
    core: String,
    label: String,
}

async fn invite(State(s): State<Server>, headers: HeaderMap, Json(b): Json<MemberIn>) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let owner_label = match member(&conn, &b.core, &headers) {
        Some((l, true)) => l,
        Some(_) => return refuse(StatusCode::FORBIDDEN, "only the core's owner invites"),
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    };
    let label = b.label.trim();
    if label.is_empty() || label.len() > 64 {
        return refuse(
            StatusCode::BAD_REQUEST,
            "a member's label is 1 to 64 characters",
        );
    }
    // A label names one member: the key that member is handed after a
    // removal is sealed for that label alone.
    let taken = conn
        .query_row(
            "SELECT 1 FROM members WHERE core = ?1 AND label = ?2 AND revoked_at IS NULL",
            params![b.core, label],
            |_| Ok(()),
        )
        .optional();
    match taken {
        Ok(Some(())) => {
            return refuse(
                StatusCode::CONFLICT,
                format!(
                    "{label} is already a member of {}: give another label",
                    b.core
                ),
            )
        }
        Ok(None) => {}
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
    let token = match new_token() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    match conn.execute(
        "INSERT INTO members (token_hash, core, label, owner, created_at) VALUES (?1, ?2, ?3, 0, ?4)",
        params![hash(&token), b.core, label, now()],
    ) {
        Ok(_) => {
            event(&conn, &b.core, &owner_label, "invited", Some(label));
            Json(json!({ "ok": true, "token": token })).into_response()
        }
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn revoke(State(s): State<Server>, headers: HeaderMap, Json(b): Json<MemberIn>) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let owner_label = match member(&conn, &b.core, &headers) {
        Some((l, true)) => l,
        Some(_) => {
            return refuse(
                StatusCode::FORBIDDEN,
                "only the core's owner removes members",
            )
        }
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    };
    let removed = conn.execute(
        "UPDATE members SET revoked_at = ?3 WHERE core = ?1 AND label = ?2 AND owner = 0 AND revoked_at IS NULL",
        params![b.core, b.label, now()],
    );
    let dropped = conn.execute(
        "DELETE FROM key_envelopes WHERE core = ?1 AND label = ?2",
        params![b.core, b.label],
    );
    match (removed, dropped) {
        (Ok(n), Ok(_)) => {
            event(&conn, &b.core, &owner_label, "removed", Some(&b.label));
            Json(json!({ "ok": true, "removed": n })).into_response()
        }
        (Err(e), _) | (_, Err(e)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct Envelope {
    label: String,
    blob: String,
}

#[derive(Deserialize)]
struct RotateIn {
    core: String,
    epoch: i64,
    envelopes: Vec<Envelope>,
}

/// The owner made the core's next key: from now on entries sealed with an
/// older one are refused, and each member who stays finds the new key here,
/// sealed with that member's own secret. The server cannot open any of it.
async fn rotate(State(s): State<Server>, headers: HeaderMap, Json(b): Json<RotateIn>) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let owner_label = match member(&conn, &b.core, &headers) {
        Some((l, true)) => l,
        Some(_) => {
            return refuse(
                StatusCode::FORBIDDEN,
                "only the core's owner changes its key",
            )
        }
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    };
    let current = epoch(&conn, &b.core);
    if b.epoch != current + 1 {
        return refuse(
            StatusCode::CONFLICT,
            format!(
                "the core's key is number {current}; the next is {}",
                current + 1
            ),
        );
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let tx = match conn.unchecked_transaction() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    for e in &b.envelopes {
        let Ok(blob) = b64.decode(&e.blob) else {
            return refuse(StatusCode::BAD_REQUEST, "an envelope is not base64");
        };
        if let Err(err) = tx.execute(
            "INSERT OR REPLACE INTO key_envelopes (core, label, epoch, blob) VALUES (?1, ?2, ?3, ?4)",
            params![b.core, e.label, b.epoch, blob],
        ) {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, err);
        }
    }
    if let Err(e) = tx.execute(
        "UPDATE cores SET epoch = ?2 WHERE core = ?1",
        params![b.core, b.epoch],
    ) {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    match tx.commit() {
        Ok(()) => {
            event(
                &conn,
                &b.core,
                &owner_label,
                "key changed",
                Some(&b.epoch.to_string()),
            );
            Json(json!({ "ok": true, "epoch": b.epoch })).into_response()
        }
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct KeysIn {
    core: String,
}

/// The keys left for the calling member, still sealed, and the core's current
/// key number.
async fn keys(State(s): State<Server>, headers: HeaderMap, Query(q): Query<KeysIn>) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let Some((label, _)) = member(&conn, &q.core, &headers) else {
        return refuse(StatusCode::UNAUTHORIZED, "not a member of this core");
    };
    let b64 = base64::engine::general_purpose::STANDARD;
    let rows: rusqlite::Result<Vec<(i64, Vec<u8>)>> = conn
        .prepare_cached(
            "SELECT epoch, blob FROM key_envelopes WHERE core = ?1 AND label = ?2 ORDER BY epoch",
        )
        .and_then(|mut st| {
            st.query_map(params![q.core, label], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        });
    match rows {
        Ok(rows) => Json(json!({
            "ok": true,
            "label": label,
            "epoch": epoch(&conn, &q.core),
            "envelopes": rows.iter().map(|(e, b)| json!({ "epoch": e, "blob": b64.encode(b) })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// The number of core `core`'s current key.
fn epoch(conn: &Connection, core: &str) -> i64 {
    conn.query_row("SELECT epoch FROM cores WHERE core = ?1", [core], |r| {
        r.get(0)
    })
    .unwrap_or(0)
}

#[derive(Deserialize)]
struct PushEntry {
    id: String,
    blob: String,
}

#[derive(Deserialize)]
struct PushIn {
    core: String,
    entries: Vec<PushEntry>,
}

async fn push(State(s): State<Server>, headers: HeaderMap, Json(b): Json<PushIn>) -> Response {
    if b.entries.len() > PUSH_MAX {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("at most {PUSH_MAX} entries a push"),
        );
    }
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    if member(&conn, &b.core, &headers).is_none() {
        return refuse(StatusCode::UNAUTHORIZED, "not a member of this core");
    }
    // A core with a quota holds at most that many sealed bytes.
    let (quota, used): (i64, i64) = conn
        .query_row(
            "SELECT c.quota_bytes, COALESCE((SELECT SUM(length(blob)) FROM entries WHERE core = c.core), 0)
               FROM cores c WHERE c.core = ?1",
            [&b.core],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0));
    let incoming: i64 = b
        .entries
        .iter()
        .map(|e| (e.blob.len() as i64) * 3 / 4)
        .sum();
    if quota > 0 && used + incoming > quota {
        return refuse(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "{} holds {used} of its {quota} bytes; this push would pass the quota",
                b.core
            ),
        );
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let current = epoch(&conn, &b.core);
    let tx = match conn.unchecked_transaction() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let mut added = 0;
    for e in &b.entries {
        let ok_id = e.id.len() == 32 && e.id.bytes().all(|c| c.is_ascii_hexdigit());
        let Ok(blob) = b64.decode(&e.blob) else {
            return refuse(StatusCode::BAD_REQUEST, "an entry is not base64");
        };
        if !ok_id || blob.len() > ENTRY_MAX {
            return refuse(
                StatusCode::BAD_REQUEST,
                "an entry's name or size is not one this server keeps",
            );
        }
        // Sealed with an older key: a machine that has not yet received the
        // new one. It syncs again and seals with the new key.
        if crag_core::seal::epoch_of(&blob).map(i64::from) != Some(current) {
            return refuse(
                StatusCode::CONFLICT,
                format!(
                    "{}'s key changed to number {current}: sync again to receive it",
                    b.core
                ),
            );
        }
        match tx.execute(
            "INSERT OR IGNORE INTO entries (core, entry_id, blob, at) VALUES (?1, ?2, ?3, ?4)",
            params![b.core, e.id, blob, now()],
        ) {
            Ok(n) => added += n,
            Err(err) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, err),
        }
    }
    if let Err(e) = tx.commit() {
        return refuse(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    let last: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM entries WHERE core = ?1",
            [&b.core],
            |r| r.get(0),
        )
        .unwrap_or(0);
    Json(json!({ "ok": true, "added": added, "last": last })).into_response()
}

#[derive(Deserialize)]
struct PullIn {
    core: String,
    #[serde(default)]
    after: i64,
}

async fn pull(State(s): State<Server>, headers: HeaderMap, Query(q): Query<PullIn>) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    if member(&conn, &q.core, &headers).is_none() {
        return refuse(StatusCode::UNAUTHORIZED, "not a member of this core");
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let rows: rusqlite::Result<Vec<(i64, Vec<u8>)>> = conn
        .prepare_cached(
            "SELECT seq, blob FROM entries WHERE core = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
        )
        .and_then(|mut st| {
            st.query_map(params![q.core, q.after, PULL_MAX], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect()
        });
    match rows {
        Ok(rows) => {
            let last = rows.last().map_or(q.after, |r| r.0);
            let more = rows.len() as i64 == PULL_MAX;
            let entries: Vec<_> = rows
                .iter()
                .map(|(seq, blob)| json!({ "seq": seq, "blob": b64.encode(blob) }))
                .collect();
            Json(json!({ "ok": true, "entries": entries, "last": last, "more": more }))
                .into_response()
        }
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct ForgetIn {
    core: String,
    ids: Vec<String>,
}

/// Drop entries by name: what a copy asks for the entry of a note that was
/// deleted, so a copy that joins later never receives its words at all.
async fn forget(State(s): State<Server>, headers: HeaderMap, Json(b): Json<ForgetIn>) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let Some((actor, _)) = member(&conn, &b.core, &headers) else {
        return refuse(StatusCode::UNAUTHORIZED, "not a member of this core");
    };
    let mut dropped = 0;
    for id in &b.ids {
        match conn.execute(
            "DELETE FROM entries WHERE core = ?1 AND entry_id = ?2",
            params![b.core, id],
        ) {
            Ok(n) => dropped += n,
            Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
        }
    }
    if dropped > 0 {
        event(
            &conn,
            &b.core,
            &actor,
            "deleted entries",
            Some(&dropped.to_string()),
        );
    }
    Json(json!({ "ok": true, "dropped": dropped })).into_response()
}

#[derive(Deserialize)]
struct EventsIn {
    core: String,
    #[serde(default)]
    after: i64,
}

/// Core `core`'s audit log, for its owner: who made it, invited, removed,
/// changed its key and deleted entries, and when.
async fn events(
    State(s): State<Server>,
    headers: HeaderMap,
    Query(q): Query<EventsIn>,
) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    match member(&conn, &q.core, &headers) {
        Some((_, true)) => {}
        Some(_) => return refuse(StatusCode::FORBIDDEN, "only the core's owner reads its log"),
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    }
    let rows: rusqlite::Result<Vec<serde_json::Value>> = conn
        .prepare_cached(
            "SELECT id, at, actor, action, detail FROM events
              WHERE core = ?1 AND id > ?2 ORDER BY id LIMIT 1000",
        )
        .and_then(|mut st| {
            st.query_map(params![q.core, q.after], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?, "at": r.get::<_, String>(1)?,
                    "actor": r.get::<_, String>(2)?, "action": r.get::<_, String>(3)?,
                    "detail": r.get::<_, Option<String>>(4)?,
                }))
            })?
            .collect()
        });
    match rows {
        Ok(rows) => Json(json!({ "ok": true, "events": rows })).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Everything core `core` holds, gone: entries, members, keys left for
/// members. The audit log keeps one line saying who deleted it.
fn erase_core(conn: &Connection, core: &str, actor: &str) -> rusqlite::Result<()> {
    let tx = conn.unchecked_transaction()?;
    for table in ["entries", "members", "key_envelopes", "cores"] {
        tx.execute(&format!("DELETE FROM {table} WHERE core = ?1"), [core])?;
    }
    tx.execute("DELETE FROM events WHERE core = ?1", [core])?;
    tx.execute(
        "INSERT INTO events (core, at, actor, action) VALUES (?1, ?2, ?3, 'deleted the core')",
        params![core, now(), actor],
    )?;
    tx.commit()
}

#[derive(Deserialize)]
struct CoreIn {
    core: String,
}

async fn delete_core(
    State(s): State<Server>,
    headers: HeaderMap,
    Json(b): Json<CoreIn>,
) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let actor = match member(&conn, &b.core, &headers) {
        Some((l, true)) => l,
        Some(_) => return refuse(StatusCode::FORBIDDEN, "only the core's owner deletes it"),
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    };
    match erase_core(&conn, &b.core, &actor) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct AccountIn {
    account: String,
}

/// Every core an account made, gone: what the account service calls when the
/// account is deleted. Admin token only.
async fn delete_account(
    State(s): State<Server>,
    headers: HeaderMap,
    Json(b): Json<AccountIn>,
) -> Response {
    if !is_admin(&s, &headers) {
        return refuse(StatusCode::UNAUTHORIZED, "the admin token is required");
    }
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let cores: rusqlite::Result<Vec<String>> = conn
        .prepare("SELECT core FROM cores WHERE account = ?1")
        .and_then(|mut st| st.query_map([&b.account], |r| r.get(0))?.collect());
    let cores = match cores {
        Ok(c) => c,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    for core in &cores {
        if let Err(e) = erase_core(&conn, core, "account deleted") {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
    }
    Json(json!({ "ok": true, "deleted": cores })).into_response()
}

/// A server on a free loopback port for tests, with `admin` as its admin
/// token and its data in memory. Returns its URL.
#[cfg(test)]
pub(crate) fn for_test(admin: &str) -> String {
    for_test_with(admin, None)
}

/// [`for_test`] taking grants signed with the key whose public half is given.
#[cfg(test)]
pub(crate) fn for_test_with(admin: &str, grant_key: Option<Vec<u8>>) -> String {
    let server = Server {
        db: Arc::new(Mutex::new(open_db(Path::new(":memory:")).unwrap())),
        admin: Some(admin.to_string()),
        grant_key,
        window: Default::default(),
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(l, router(server)).await.unwrap();
        });
    });
    format!("http://{addr}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    fn keypair() -> ring::signature::Ed25519KeyPair {
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    fn sign(k: &ring::signature::Ed25519KeyPair, payload: serde_json::Value) -> String {
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let bytes = serde_json::to_vec(&payload).unwrap();
        format!(
            "{}.{}",
            b64.encode(&bytes),
            b64.encode(k.sign(&bytes).as_ref())
        )
    }

    fn post(
        url: &str,
        path: &str,
        auth: &str,
        body: serde_json::Value,
    ) -> (u16, serde_json::Value) {
        match ureq::post(&format!("{url}{path}"))
            .set("authorization", auth)
            .send_json(body)
        {
            Ok(r) => (r.status(), r.into_json().unwrap()),
            Err(ureq::Error::Status(code, r)) => (code, r.into_json().unwrap_or_default()),
            Err(e) => panic!("{e}"),
        }
    }

    fn get(url: &str, path: &str, auth: &str) -> (u16, serde_json::Value) {
        match ureq::get(&format!("{url}{path}"))
            .set("authorization", auth)
            .call()
        {
            Ok(r) => (r.status(), r.into_json().unwrap()),
            Err(ureq::Error::Status(code, r)) => (code, r.into_json().unwrap_or_default()),
            Err(e) => panic!("{e}"),
        }
    }

    fn now_s() -> i64 {
        time::OffsetDateTime::now_utc().unix_timestamp()
    }

    #[test]
    fn a_core_is_made_only_with_a_valid_grant_for_it_or_the_admin_token() {
        let k = keypair();
        let url = for_test_with(
            "a".repeat(40).as_str(),
            Some(k.public_key().as_ref().to_vec()),
        );
        let grant = |core: &str, exp: i64| {
            format!(
                "Grant {}",
                sign(
                    &k,
                    json!({"aud":"crag-cores","core":core,"account":"acct-1","quota_bytes":4096,"exp":exp})
                )
            )
        };
        let body = json!({"core": "alex/crag", "label": "laptop"});
        assert_eq!(post(&url, "/v1/cores", "Bearer nope", body.clone()).0, 401);
        assert_eq!(
            post(
                &url,
                "/v1/cores",
                &grant("alex/other", now_s() + 60),
                body.clone()
            )
            .0,
            401
        );
        assert_eq!(
            post(
                &url,
                "/v1/cores",
                &grant("alex/crag", now_s() - 1),
                body.clone()
            )
            .0,
            401
        );
        assert_eq!(
            post(
                &url,
                "/v1/cores",
                &grant("alex/crag", now_s() + 3600),
                body.clone()
            )
            .0,
            401
        );
        let other = keypair();
        let forged = format!(
            "Grant {}",
            sign(
                &other,
                json!({"aud":"crag-cores","core":"alex/crag","account":"x","exp":now_s()+60})
            )
        );
        assert_eq!(post(&url, "/v1/cores", &forged, body.clone()).0, 401);
        let (code, made) = post(
            &url,
            "/v1/cores",
            &grant("alex/crag", now_s() + 60),
            body.clone(),
        );
        assert_eq!(code, 200, "{made}");
        let owner = format!("Bearer {}", made["token"].as_str().unwrap());

        // The quota from the grant holds: 4096 sealed bytes.
        let b64 = base64::engine::general_purpose::STANDARD;
        let blob = |n: usize| {
            b64.encode(
                [0u8, 0, 0, 0]
                    .iter()
                    .copied()
                    .chain(std::iter::repeat_n(7, n))
                    .collect::<Vec<u8>>(),
            )
        };
        let push = |id: &str, n: usize| {
            post(
                &url,
                "/v1/push",
                &owner,
                json!({"core":"alex/crag","entries":[{"id": id, "blob": blob(n)}]}),
            )
            .0
        };
        assert_eq!(push(&"1".repeat(32), 3000), 200);
        assert_eq!(push(&"2".repeat(32), 3000), 413);

        // The audit log names who did what; only the owner reads it.
        let (_, inv) = post(
            &url,
            "/v1/members",
            &owner,
            json!({"core":"alex/crag","label":"desktop"}),
        );
        let member = format!("Bearer {}", inv["token"].as_str().unwrap());
        post(
            &url,
            "/v1/revoke",
            &owner,
            json!({"core":"alex/crag","label":"desktop"}),
        );
        let (code, log) = get(&url, "/v1/events?core=alex/crag", &owner);
        assert_eq!(code, 200);
        let actions: Vec<&str> = log["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["action"].as_str().unwrap())
            .collect();
        assert_eq!(actions, ["created", "invited", "removed"]);
        assert_eq!(get(&url, "/v1/events?core=alex/crag", &member).0, 401);

        // Deleting the account deletes its cores; the admin token alone may.
        assert_eq!(
            post(
                &url,
                "/v1/admin/delete-account",
                &owner,
                json!({"account":"acct-1"})
            )
            .0,
            401
        );
        let admin = format!("Bearer {}", "a".repeat(40));
        let (code, gone) = post(
            &url,
            "/v1/admin/delete-account",
            &admin,
            json!({"account":"acct-1"}),
        );
        assert_eq!(
            (code, gone["deleted"][0].as_str()),
            (200, Some("alex/crag"))
        );
        assert_eq!(
            push(&"3".repeat(32), 10),
            401,
            "its members are gone with it"
        );
    }

    #[test]
    fn a_push_of_too_many_entries_is_refused_whole() {
        let url = for_test("admin-token-admin-token-admin-token");
        let (_, made) = post(
            &url,
            "/v1/cores",
            "Bearer admin-token-admin-token-admin-token",
            json!({"core":"a/b"}),
        );
        let owner = format!("Bearer {}", made["token"].as_str().unwrap());
        let entries: Vec<_> = (0..=PUSH_MAX)
            .map(|i| json!({"id": format!("{i:032x}"), "blob": "AAAAAAAA"}))
            .collect();
        assert_eq!(
            post(
                &url,
                "/v1/push",
                &owner,
                json!({"core":"a/b","entries":entries})
            )
            .0,
            413
        );
    }

    #[test]
    fn open_is_refused_off_loopback_and_admin_tokens_compare_whole() {
        let dir = std::env::temp_dir().join(format!("crag-serve-open-{}", std::process::id()));
        let err = run(dir, 0, "0.0.0.0", true).unwrap_err().to_string();
        assert!(err.contains("loopback"), "{err}");
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
    }
}
