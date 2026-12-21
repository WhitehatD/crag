//! `crag serve`: the server copies of a core sync through.
//!
//! It stores, per core, sealed entries it cannot read, each under the name
//! the machines gave it, and hands back the ones a copy has not seen, in the
//! order they arrived. It runs no model and searches nothing. crag.sh runs
//! this program; a company runs the same program on its own machine.
//!
//! Who may do what is a token per member, stored only as its SHA-256. Making a
//! core needs the server's admin token (written beside its data on first
//! start), or nothing when the server was started `--open`. The member that
//! made a core is its owner: it invites members and removes them.

use anyhow::{Context, Result};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{HeaderMap, StatusCode};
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

#[derive(Clone)]
struct Server {
    db: Arc<Mutex<Connection>>,
    admin: Option<String>,
}

pub fn run(data: PathBuf, port: u16, bind: &str, open: bool) -> Result<()> {
    std::fs::create_dir_all(&data).with_context(|| format!("creating {}", data.display()))?;
    let conn = open_db(&data.join("cores.db"))?;
    let admin = if open {
        None
    } else {
        Some(admin_token(&data)?)
    };
    let server = Server {
        db: Arc::new(Mutex::new(conn)),
        admin,
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let addr: std::net::SocketAddr = format!("{bind}:{port}").parse()?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        eprintln!(
            "crag serve: cores on {addr}, data in {}{}",
            data.display(),
            if open {
                ", anyone may make a core".to_string()
            } else {
                format!(", admin token in {}", data.join("admin.token").display())
            }
        );
        axum::serve(listener, router(server)).await?;
        Ok(())
    })
}

fn router(server: Server) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/v1/cores", post(create))
        .route("/v1/members", post(invite))
        .route("/v1/revoke", post(revoke))
        .route("/v1/push", post(push))
        .route("/v1/pull", get(pull))
        .route("/v1/forget", post(forget))
        .route("/v1/rotate", post(rotate))
        .route("/v1/keys", get(keys))
        .layer(DefaultBodyLimit::max(64 << 20))
        .with_state(server)
}

pub(crate) fn open_db(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS cores (
             core       TEXT PRIMARY KEY,
             created_at TEXT NOT NULL,
             epoch      INTEGER NOT NULL DEFAULT 0
         );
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

fn admin_token(data: &Path) -> Result<String> {
    let path = data.join("admin.token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    let t = new_token()?;
    std::fs::write(&path, &t)?;
    Ok(t)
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
    if let Some(admin) = &s.admin {
        if bearer(&headers) != Some(admin.as_str()) {
            return refuse(
                StatusCode::UNAUTHORIZED,
                "making a core here needs the server's admin token",
            );
        }
    }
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
    let token = match new_token() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let made = conn.execute(
        "INSERT OR IGNORE INTO cores (core, created_at) VALUES (?1, ?2)",
        params![core, now()],
    );
    match made {
        Ok(0) => refuse(StatusCode::CONFLICT, format!("{core} already exists here")),
        Ok(_) => {
            let label = b.label.unwrap_or_else(|| "owner".into());
            match conn.execute(
                "INSERT INTO members (token_hash, core, label, owner, created_at) VALUES (?1, ?2, ?3, 1, ?4)",
                params![hash(&token), core, label, now()],
            ) {
                Ok(_) => Json(json!({ "ok": true, "core": core, "token": token })).into_response(),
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
    match member(&conn, &b.core, &headers) {
        Some((_, true)) => {}
        Some(_) => return refuse(StatusCode::FORBIDDEN, "only the core's owner invites"),
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    }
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
        Ok(_) => Json(json!({ "ok": true, "token": token })).into_response(),
        Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn revoke(State(s): State<Server>, headers: HeaderMap, Json(b): Json<MemberIn>) -> Response {
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    match member(&conn, &b.core, &headers) {
        Some((_, true)) => {}
        Some(_) => {
            return refuse(
                StatusCode::FORBIDDEN,
                "only the core's owner removes members",
            )
        }
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    }
    let removed = conn.execute(
        "UPDATE members SET revoked_at = ?3 WHERE core = ?1 AND label = ?2 AND owner = 0 AND revoked_at IS NULL",
        params![b.core, b.label, now()],
    );
    let dropped = conn.execute(
        "DELETE FROM key_envelopes WHERE core = ?1 AND label = ?2",
        params![b.core, b.label],
    );
    match (removed, dropped) {
        (Ok(n), Ok(_)) => Json(json!({ "ok": true, "removed": n })).into_response(),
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
    match member(&conn, &b.core, &headers) {
        Some((_, true)) => {}
        Some(_) => {
            return refuse(
                StatusCode::FORBIDDEN,
                "only the core's owner changes its key",
            )
        }
        None => return refuse(StatusCode::UNAUTHORIZED, "not a member of this core"),
    }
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
        Ok(()) => Json(json!({ "ok": true, "epoch": b.epoch })).into_response(),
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
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    if member(&conn, &b.core, &headers).is_none() {
        return refuse(StatusCode::UNAUTHORIZED, "not a member of this core");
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
    if member(&conn, &b.core, &headers).is_none() {
        return refuse(StatusCode::UNAUTHORIZED, "not a member of this core");
    }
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
    Json(json!({ "ok": true, "dropped": dropped })).into_response()
}

/// A server on a free loopback port for tests, with `admin` as its admin
/// token and its data in memory. Returns its URL.
#[cfg(test)]
pub(crate) fn for_test(admin: &str) -> String {
    let server = Server {
        db: Arc::new(Mutex::new(open_db(Path::new(":memory:")).unwrap())),
        admin: Some(admin.to_string()),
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
