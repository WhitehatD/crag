//! The daemon — the one process that writes the ledger.
//!
//! The agent-facing calls are the five in [`CALLS`]: `save`, `recall`,
//! `propose`, `report`, `retire`. Every write goes through one connection
//! behind one mutex, which is what keeps each lane's sequence numbers
//! contiguous.
//!
//! `/health` is not a call: it is how another process asks which ledger this
//! one has open, so two engines never write to the same lane.
//!
//! `/first-prompt` is not agent-facing either: the prompt hook calls it on
//! a session's first prompt, and the daemon records the session and answers
//! the previous session's `session` checks ([`crate::arrival`]). Those
//! writes need the same mutex every report does, so a hook cannot make them
//! through a connection of its own.
//!
//! `/touch` is the post-tool hook's write path, for the same reason: it
//! appends the call to the session's tool log and records the paths it
//! touched in the working set.
//!
//! Every call that says where its caller stands (`x-crag-cwd`) also sets
//! off the daemon's own work beside it: a checkout whose HEAD moved is
//! reconciled, sessions gone quiet are answered, and checks that never read
//! anything are retired ([`crate::arrival`]).
//!
//! No handler blocks an async worker: every wait on the ledger, a lock or git
//! goes through [`crate::load`], which bounds it and ends it at a deadline.

use crate::load::{Caller, Kind, Limits, Load, ASK_WAIT};
use anyhow::Result;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use crag_core::recall::embed::{self, Semantic};
use crag_core::recall::engine::{EmbedEngine, Priority};
use crag_core::store::stamp::Session;
use crag_core::store::{DeviceRoots, Store};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::time::Instant;

pub struct Engine {
    pub(crate) db: PathBuf,
    /// The device-local roots override. Beside the ledger by default; explicit
    /// when the ledger is a copy sitting somewhere else.
    pub(crate) roots: Option<PathBuf>,
    /// This device's minted id, read from beside the ledger — so a daemon on a
    /// COPY is a genuinely different device and can never write into the live
    /// device's lanes.
    pub(crate) device: String,
    /// One writer. SQLite serialises writes anyway; holding the lock here makes
    /// the sequence allocation and the insert one indivisible step, so two
    /// concurrent reports can never be handed the same `seq` in a lane.
    ///
    /// Taken only on a blocking thread, by [`Engine::with_writer`]: an async
    /// worker that waited here would stop serving the sockets it polls.
    pub(crate) write: Mutex<rusqlite::Connection>,
    /// The queue for `write`, waited in as a future.
    pub(crate) writer: Arc<crate::load::Gate>,
    /// Which write holds `write` now, and since when.
    pub(crate) writing: Mutex<Option<(&'static str, Instant)>>,
    /// What the whole process is serving, shared by every ledger.
    pub(crate) load: Arc<Load>,
    /// Passages still without a vector, counted after each write that can
    /// change it, so `/health` never asks the ledger. Negative until counted.
    passages_pending: AtomicI64,
    /// Whether a call's arrival sets off the daemon's own work
    /// ([`crate::arrival`]): on in the daemon that serves, off in a router a
    /// test builds, so a test sees only what it asked for.
    pub(crate) maintains: bool,
    started: std::time::Instant,
    /// The embedding model and every stored vector, once loaded. Empty until
    /// then, and for good when no model can be had: recall is full-text only
    /// and says so.
    semantic: OnceLock<Arc<Semantic>>,
    /// Wakes this ledger's maintenance ([`maintain`]): something was written
    /// that still needs embedding.
    work: tokio::sync::Notify,
    /// The ledger was closed ([`Registry::close`]): its maintenance stops.
    closed: std::sync::atomic::AtomicBool,
    /// Read-only connections kept open for reuse ([`Engine::reader`]).
    readers: Mutex<Vec<Store>>,
    /// The loopback port this daemon listens on, once it is bound.
    port: OnceLock<u16>,
    /// Recalls counted for usage, held in memory so a recall never waits on
    /// the writer; written by the next hook tally ([`sighting`]).
    pub(crate) recalls: crag_core::usage::RecallTally,
}

pub(crate) type App = Arc<Engine>;

/// How many idle read connections a ledger keeps for reuse.
const READERS_KEPT: usize = 4;

impl Engine {
    /// A read-only connection to this ledger, reused when one is idle.
    ///
    /// Opening a SQLite file costs three descriptors (db, wal, shm) and a
    /// parse of the schema. Opened per call, the descriptors scale with the
    /// calls in flight across every ledger the daemon serves: 128 ledgers
    /// under load ran out of them and calls failed with "unable to open
    /// database file". Reused, each ledger holds at most [`READERS_KEPT`]
    /// idle, whatever the traffic. A reused connection sees every commit:
    /// each query starts a fresh read transaction.
    pub(crate) fn reader(&self) -> Result<Reader<'_>> {
        let kept = self.readers.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let store = match kept {
            Some(s) => s,
            None => Store::open_readonly(&self.db)?,
        };
        Ok(Reader {
            pool: &self.readers,
            store: Some(store),
        })
    }

    /// Count the passages without a vector, for `/health`: after a write that
    /// can change it, once that is committed.
    fn count_pending(&self) {
        let counted = self
            .reader()
            .and_then(|r| crag_core::observe::passages::pending_count(r.conn()));
        if let Ok(n) = counted {
            self.passages_pending.store(n, Ordering::Relaxed);
        }
    }
}

/// A read-only connection lent by [`Engine::reader`], returned on drop.
pub(crate) struct Reader<'a> {
    pool: &'a Mutex<Vec<Store>>,
    store: Option<Store>,
}

impl std::ops::Deref for Reader<'_> {
    type Target = Store;
    fn deref(&self) -> &Store {
        self.store.as_ref().expect("held until drop")
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        if let Some(store) = self.store.take() {
            // What a read set to end itself early is not the next one's.
            store.conn().progress_handler(0, None::<fn() -> bool>);
            let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
            if pool.len() < READERS_KEPT {
                pool.push(store);
            }
        }
    }
}

/// Raise this process's open-file limit to its hard limit: a daemon serving
/// many ledgers holds a writer and a few readers for each.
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

/// Every ledger one daemon serves, and the one embedding engine they share.
///
/// The unit of scale is the process, not the ledger. One model, loaded once,
/// in a fixed number of workers sized to the machine, serves every ledger
/// through one priority scheduler ([`EmbedEngine`]): a recall's query is
/// always embedded first, whichever ledger it is for. Before this, every
/// ledger was its own daemon with its own model and thread pool; on one
/// machine they competed for the cores with nothing deciding who went first,
/// and recall fell back to words whenever its query lost (76% of recalls
/// with 124 ledgers on a 256-core box).
///
/// A call names its ledger with [`LEDGER_HEADER`]; without it, the call is
/// for the daemon's own ledger (`--db`). Named ledgers live in the
/// `--ledgers` directory as `<name>.db`, opened on first use.
pub(crate) struct Registry {
    default: App,
    ledgers: Option<PathBuf>,
    /// One cell per ledger name: opening one ledger never waits for another,
    /// and callers of the same ledger share its single open.
    open: std::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::OnceCell<App>>>>,
    embed: Option<Arc<EmbedEngine>>,
}

/// The header naming which ledger a call is for.
pub const LEDGER_HEADER: &str = "x-crag-ledger";

impl Registry {
    #[cfg(test)]
    fn single(default: App) -> Arc<Registry> {
        Arc::new(Registry {
            embed: default.semantic.get().map(|s| s.engine().clone()),
            default,
            ledgers: None,
            open: Default::default(),
        })
    }

    /// The ledger called `name`, opened (and created) on first use, with its
    /// vectors loaded and its maintenance running before any call reaches it.
    async fn ledger(&self, name: &str) -> std::result::Result<App, String> {
        let valid = !name.is_empty()
            && name.len() <= 128
            && !name.starts_with('.')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid {
            return Err(format!(
                "{LEDGER_HEADER} {name:?} is not a ledger name: letters, digits, - _ . only"
            ));
        }
        let Some(dir) = self.ledgers.clone() else {
            return Err(format!("this daemon serves one ledger; start it with --ledgers DIR to name others with {LEDGER_HEADER}"));
        };
        let cell = self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(name.to_string())
            .or_default()
            .clone();
        let (db, embed) = (dir.join(format!("{name}.db")), self.embed.clone());
        let load = self.default.load.clone();
        let opened = cell
            .get_or_try_init(|| async move {
                let app = tokio::task::spawn_blocking(move || -> Result<App> {
                    let app = engine(db, None, load)?;
                    if let Some(embed) = embed {
                        attach(&app, embed)?;
                    }
                    Ok(app)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("opening ledger {name}: {e:#}"))?;
                tokio::spawn(maintain(app.clone()));
                Ok::<App, String>(app)
            })
            .await?;
        Ok(opened.clone())
    }

    /// Stop serving ledger `name`: its maintenance stops and its file is
    /// released once the calls in flight finish.
    async fn close(&self, name: &str) -> bool {
        let cell = self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
        match cell.and_then(|c| c.get().cloned()) {
            Some(app) => {
                app.closed.store(true, std::sync::atomic::Ordering::SeqCst);
                app.work.notify_one();
                true
            }
            None => false,
        }
    }
}

/// The ledger a call is for: [`LEDGER_HEADER`]'s, or the daemon's own.
pub(crate) struct Ledger(pub App);

#[axum::async_trait]
impl FromRequestParts<Arc<Registry>> for Ledger {
    type Rejection = axum::response::Response;

    async fn from_request_parts(
        parts: &mut Parts,
        reg: &Arc<Registry>,
    ) -> std::result::Result<Self, Self::Rejection> {
        match parts.headers.get(LEDGER_HEADER).map(|v| v.to_str()) {
            None => Ok(Ledger(reg.default.clone())),
            Some(Ok(name)) => reg
                .ledger(name.trim())
                .await
                .map(Ledger)
                .map_err(|e| fail(e).into_response()),
            Some(Err(_)) => Err(fail(format!("{LEDGER_HEADER} is not text")).into_response()),
        }
    }
}

/// Give `app` its vectors: a [`Semantic`] on the shared `embed` engine,
/// loaded with every vector its ledger holds. Done before the ledger serves
/// a call, so no call ever finds it without its model.
fn attach(app: &App, embed: Arc<EmbedEngine>) -> Result<()> {
    let sem = Semantic::with_engine(embed);
    let store = app.reader()?;
    sem.load(store.conn())?;
    crag_core::observe::passages::load(store.conn(), &sem)?;
    let _ = app.semantic.set(Arc::new(sem));
    Ok(())
}

/// one; `report` and `retire` serve a check of either. One list, read by
/// BOTH the router and `/health`. That is what makes the health reply a real
/// capability handshake rather than a claim: a caller that finds a name here
/// can call it, because the same array put the handler on the router.
/// Another engine answering on this port and lacking these names is a
/// different engine, and a client can say so instead of discovering it one
/// 404 at a time.
pub const CALLS: [(&str, &str); 2] = [("/save", "save"), ("/recall", "recall")];

/// Open the ledger and mount every route onto it — what [`serve`] does,
/// without binding a port and without an embedding model.
///
/// A test drives this router directly, which means what it tests is the same
/// dispatch table the daemon runs rather than a re-declaration of it.
#[cfg(test)]
pub fn build(db: PathBuf, roots: Option<PathBuf>) -> Result<Router> {
    build_limited(db, roots, Limits::default())
}

/// [`build`], taking on no more than `limits`.
#[cfg(test)]
pub fn build_limited(db: PathBuf, roots: Option<PathBuf>, limits: Limits) -> Result<Router> {
    let engine = engine(db, roots, Load::new(limits))?;
    Ok(router(Registry::single(engine)))
}

/// A daemon serving many ledgers from `dir` on one shared engine running
/// `embedder`, as `crag daemon --ledgers DIR` does.
#[cfg(test)]
pub fn build_many(
    db: PathBuf,
    dir: PathBuf,
    embedder: Box<dyn embed::TextEmbedder>,
) -> Result<Router> {
    let engine = engine(db, None, Load::new(Limits::default()))?;
    let embed = EmbedEngine::new(vec![embedder])?;
    attach(&engine, embed.clone())?;
    std::fs::create_dir_all(&dir)?;
    Ok(router(Arc::new(Registry {
        default: engine,
        ledgers: Some(dir),
        open: Default::default(),
        embed: Some(embed),
    })))
}

/// [`build`], with `semantic` already loaded — recall fuses meaning from the
/// first request.
#[cfg(test)]
pub fn build_with(db: PathBuf, roots: Option<PathBuf>, semantic: Semantic) -> Result<Router> {
    let engine = engine(db, roots, Load::new(Limits::default()))?;
    {
        let store = Store::open_readonly(&engine.db)?;
        semantic.load(store.conn())?;
    }
    let _ = engine.semantic.set(Arc::new(semantic));
    Ok(router(Registry::single(engine)))
}

pub(crate) fn engine(db: PathBuf, roots: Option<PathBuf>, load: Arc<Load>) -> Result<App> {
    let conn = rusqlite::Connection::open(&db)?;
    // Bringing the schema up may wait for a program that has the ledger open.
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // The daemon may be the first thing to ever open this path. Bringing the
    // schema up here means `crag daemon` alone is a complete install, and that
    // a ledger restored from a backup taken before a table existed still boots.
    crag_core::store::schema::ensure(&conn)?;
    conn.busy_timeout(crate::load::WRITER_BUSY)?;
    let pending = crag_core::observe::passages::pending_count(&conn).unwrap_or(-1);
    let roots = roots.or_else(|| roots_file(&db));
    let device = crag_core::identity::device_id(&db);
    let engine = Arc::new(Engine {
        db,
        roots,
        device,
        write: Mutex::new(conn),
        writer: load.writer(),
        writing: Mutex::new(None),
        load,
        passages_pending: AtomicI64::new(pending),
        maintains: false,
        started: std::time::Instant::now(),
        semantic: OnceLock::new(),
        work: tokio::sync::Notify::new(),
        closed: std::sync::atomic::AtomicBool::new(false),
        readers: Mutex::new(Vec::new()),
        port: OnceLock::new(),
        recalls: Default::default(),
    });
    Ok(engine)
}

fn router(registry: Arc<Registry>) -> Router {
    let router = CALLS
        .iter()
        .fold(
            Router::new().route("/health", get(health)),
            |r, (path, _)| match *path {
                "/save" => r.route(path, post(save)),
                "/recall" => r.route(path, post(recall)),
                other => unreachable!("no handler for declared call {other}"),
            },
        )
        // Harness-internal, not one of the five: see the module doc.
        .route("/first-prompt", post(first_prompt))
        .route("/touch", post(touch))
        .route("/observe", post(observe))
        .route("/authors", post(authors))
        .route("/before", post(before))
        .route("/after", post(after))
        .route("/edited", post(edited))
        .route("/sighting", post(sighting))
        .route("/delivered", post(delivered))
        .route("/close", post(close));
    // A replay of recorded sessions (bench/ab) moves the daemon's clock to
    // each event's own time. Mounted only for a daemon started with
    // CRAG_REPLAY=1, never for a live one.
    let router = if std::env::var("CRAG_REPLAY").as_deref() == Ok("1") {
        router.route("/clock", post(replay_clock))
    } else {
        router
    };
    #[cfg(test)]
    let router = router.route(
        "/test/panic",
        post(|| async {
            panic!("a deliberate test panic in a handler");
            #[allow(unreachable_code)]
            StatusCode::OK
        }),
    );
    let load = registry.default.load.clone();
    router
        .layer(axum::middleware::from_fn(catch_panic))
        .layer(axum::middleware::from_fn_with_state(
            load,
            crate::load::admit,
        ))
        .with_state(registry)
}

/// Serve one request, and answer 500 when its handler panics instead of
/// dropping the connection.
///
/// The process survives a panicking handler either way — the release profile
/// unwinds, and each connection runs in a task of its own — but without this
/// the caller sees a reset connection, which a hook reads as a daemon that is
/// not there. The panic message itself goes to stderr through the default
/// panic hook. The write mutex is taken with `unwrap_or_else(into_inner)`
/// everywhere, so a handler that panicked holding it does not refuse every
/// write after it.
async fn catch_panic(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use futures_util::FutureExt;
    let path = req.uri().path().to_string();
    match std::panic::AssertUnwindSafe(next.run(req))
        .catch_unwind()
        .await
    {
        Ok(resp) => resp,
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "ok": false,
                "error": format!("the daemon panicked serving {path}"),
            })),
        )
            .into_response(),
    }
}

/// Run the daemon on loopback `port`. With `models`, the embedding model is
/// loaded from (or fetched into) that directory in the background, and every
/// ledger source without a vector is embedded after it; requests are served
/// from the first moment either way.
/// Run at normal priority, whatever started the daemon. Task Scheduler
/// starts a task below normal, and on a machine whose every core is busy (a
/// build, other agents) a below-normal daemon answered a prompt's recall in
/// up to 8.5 s, past the hook's wait, where at normal it answered in 0.3 s.
#[cfg(windows)]
fn normal_priority() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetPriorityClass(process: *mut std::ffi::c_void, class: u32) -> i32;
    }
    const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
    // SAFETY: the pseudo-handle of this process, which is always valid.
    if unsafe { SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS) } == 0 {
        eprintln!("crag: could not run at normal priority");
    }
}

#[cfg(not(windows))]
fn normal_priority() {}

pub fn serve(
    db: PathBuf,
    roots: Option<PathBuf>,
    port: u16,
    models: Option<PathBuf>,
    ledgers: Option<PathBuf>,
) -> Result<()> {
    normal_priority();
    raise_open_files();
    let mut engine = engine(db, roots, Load::new(Limits::default()))?;
    Arc::get_mut(&mut engine)
        .expect("a fresh engine has one owner")
        .maintains = true;
    let _ = engine.port.set(port);
    // The model is loaded before the port is bound: no call is ever answered
    // by a daemon still loading it. Without a model, recall is full-text by
    // design and says so.
    let embed = models.and_then(|models| {
        let started = std::time::Instant::now();
        let workers = crag_core::recall::engine::default_workers();
        match embed::open_engine(&models, workers) {
            Ok(e) => {
                eprintln!(
                    "crag: recall ranks by meaning too: {} in {workers} workers, loaded from {} in {} ms",
                    e.model(),
                    models.display(),
                    started.elapsed().as_millis()
                );
                Some(e)
            }
            Err(e) => {
                eprintln!("crag: no embedding model ({e:#}); recall is full-text only");
                None
            }
        }
    });
    if let Some(embed) = &embed {
        attach(&engine, embed.clone())?;
    }
    if let Some(dir) = &ledgers {
        std::fs::create_dir_all(dir)?;
    }
    let registry = Arc::new(Registry {
        default: engine.clone(),
        ledgers,
        open: Default::default(),
        embed,
    });
    // Every call but /health needs the token written here, which only this
    // account can read ([`crate::auth`]).
    let token = crate::auth::issue(&crate::home_dir(), port)?;
    let gate = Arc::new(crate::auth::Gate { port, token });
    let app = router(registry).layer(axum::middleware::from_fn_with_state(
        gate,
        crate::auth::guard,
    ));
    // Opt-in usage reports: off unless the owner said yes; a thread of its
    // own, so no call waits on it.
    crate::telemetry::spawn(engine.db.clone());
    // A machine linked with `crag login` tells its account it is alive.
    crate::account::spawn(engine.db.clone());
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        // Messages recorded before crag kept who wrote them are given the
        // author their harness's own records say, once, when the daemon
        // starts: an update fills them in with no step anyone has to take.
        tokio::spawn(settle_authors(engine.clone(), crate::home_dir()));
        tokio::spawn(maintain(engine));
        // Loopback only, and every call checked by [`crate::auth::guard`].
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener = tokio::net::TcpListener::bind(addr).await?;
        eprintln!("crag listening on http://{addr}");
        accept(listener, app).await
    })
}

/// How long a client may take to send a request's head. One that connects
/// and says nothing, or stops half way, is hung up on.
const HEAD_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The most connections held at once; the next waits to be accepted.
const CONNECTIONS_MAX: usize = 1024;

/// Accept connections for as long as the process lives, each served in a
/// task of its own. A client that disconnects drops its request's future,
/// which is what tells the work behind it to stop ([`crate::load`]).
async fn accept(listener: tokio::net::TcpListener, app: Router) -> Result<()> {
    let room = Arc::new(tokio::sync::Semaphore::new(CONNECTIONS_MAX));
    loop {
        let place = room.clone().acquire_owned().await?;
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                // Out of descriptors, or a client gone before it was
                // accepted: neither ends the daemon.
                eprintln!("crag: accepting a connection: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let app = app.clone();
        tokio::spawn(async move {
            let _place = place;
            converse(stream, app).await;
        });
    }
}

/// Serve the requests of one connection until its client leaves.
pub(crate) async fn converse<S>(stream: S, app: Router)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper_util::service::TowerToHyperService::new(app);
    // An error here is a client that left or spoke no HTTP.
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(HEAD_WAIT)
        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
        .await;
}

/// The header naming which harness is speaking — `claude-code`, `codex`,
/// `cursor`, or an MCP client's own name verbatim when crag has no canonical
/// name for it.
pub const HARNESS_HEADER: &str = "x-crag-harness";
/// The header carrying the harness's own session id, when the caller has one.
pub const SESSION_HEADER: &str = "x-crag-session";

/// Where the caller is working. A call that names no project is scoped to the
/// repository at this directory, when crag knows one there.
pub const CWD_HEADER: &str = "x-crag-cwd";

/// The project a call names, or — when it names none — the project of the
/// repository the caller declared it is standing in.
fn project_or_standing(
    named: Option<&str>,
    headers: &HeaderMap,
    store: &Store,
    roots: &DeviceRoots,
) -> Option<String> {
    if let Some(p) = named.filter(|p| !p.trim().is_empty()) {
        return Some(p.to_string());
    }
    let cwd = headers.get(CWD_HEADER)?.to_str().ok()?;
    crate::hook::project_at(std::path::Path::new(cwd), store, roots)
}

/// Longest a caller-declared harness or session value is stored at. Anything
/// longer is cut here rather than refused: the value is provenance, and a
/// clipped provenance is still more than none.
pub const PROVENANCE_MAX_CHARS: usize = 64;

/// A caller-declared provenance value: trimmed, at most
/// [`PROVENANCE_MAX_CHARS`] characters, and every character outside printable
/// ASCII replaced by `?` so the value survives as an HTTP header. Empty is
/// absent.
pub fn sanitise_provenance(raw: &str) -> Option<String> {
    let v: String = raw
        .trim()
        .chars()
        .take(PROVENANCE_MAX_CHARS)
        .map(|c| {
            if c == ' ' || c.is_ascii_graphic() {
                c
            } else {
                '?'
            }
        })
        .collect();
    let v = v.trim_end().to_string();
    (!v.is_empty()).then_some(v)
}

/// Who is asking, as the caller's transport declared it.
///
/// Read from [`HARNESS_HEADER`] and [`SESSION_HEADER`] and nothing else. A
/// request carrying neither is recorded as carrying nothing — `Session`'s
/// fields stay `None`, and no harness is ever assumed on a caller's behalf.
/// `answering_model` has no header: no caller reports one.
fn session_of(headers: &HeaderMap) -> Session {
    let read = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .and_then(sanitise_provenance)
    };
    Session {
        session_id: read(SESSION_HEADER),
        harness: read(HARNESS_HEADER),
        answering_model: None,
    }
}

/// Record one save attempt ([`crag_core::refs::log_attempt`]) with where it
/// came from. A failure to log never costs the save.
fn log_attempt(
    conn: &rusqlite::Connection,
    headers: &HeaderMap,
    session: &Session,
    outcome: crag_core::refs::Attempt,
    l: crag_core::refs::Logged,
) {
    let l = crag_core::refs::Logged {
        folder: folder_of(headers),
        harness: session.harness.as_deref(),
        ..l
    };
    if let Err(e) = crag_core::refs::log_attempt(conn, outcome, &l) {
        eprintln!("crag: logging a save attempt failed: {e:#}");
    }
}

/// The folder a call was made from, when the caller said.
fn folder_of(headers: &HeaderMap) -> Option<&str> {
    headers.get(CWD_HEADER).and_then(|v| v.to_str().ok())
}

/// Record `notes` as put in front of the agent calling from where `headers`
/// say. A call that names no folder records nothing. Waited for a moment
/// only: an answer that has been found never waits for the writer.
async fn mark_shown(app: &App, headers: &HeaderMap, notes: Vec<i64>) {
    let Some(folder) = folder_of(headers).map(str::to_string) else {
        return;
    };
    if notes.is_empty() {
        return;
    }
    let marked = app.record("notes shown", move |_, conn| {
        crag_core::refs::mark_shown(conn, &folder, &notes)?;
        Ok(serde_json::json!({ "ok": true }))
    });
    let _ = tokio::time::timeout(SHOWN_WAIT, marked).await;
}

/// How long an answer waits for what it showed to be recorded.
const SHOWN_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// The notes shown to the agent saving, at most five, most recent first:
/// where it works when the call says, else to its session.
fn shown_to(conn: &rusqlite::Connection, headers: &HeaderMap, session: &Session) -> Vec<i64> {
    if let Some(folder) = folder_of(headers) {
        return crag_core::refs::shown_in(conn, folder, 5).unwrap_or_default();
    }
    let Some(sid) = session.session_id.as_deref() else {
        return Vec::new();
    };
    conn.prepare(
        "SELECT note_id FROM notes_shown WHERE session_id = ?1
          ORDER BY shown_at DESC, note_id DESC LIMIT 5",
    )
    .and_then(|mut st| {
        st.query_map([sid], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()
    })
    .unwrap_or_default()
}

/// `#1, #2`.
fn ids(ids: &[i64]) -> String {
    ids.iter()
        .map(|i| format!("#{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// ` This session was shown #1, #2.`, or nothing.
fn shown_sentence(shown: &[i64]) -> String {
    if shown.is_empty() {
        String::new()
    } else {
        format!(" This session was shown {}.", ids(shown))
    }
}

pub(crate) fn fail(e: impl std::fmt::Display) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    )
}

/// Keep one ledger's vectors complete for as long as it is served: what was
/// said gets its passage vectors (a write: an answer may need them next), then
/// notes without a vector from this model and the sentences of old notes are
/// embedded in the background. Woken by each write ([`Engine::work`]); with
/// nothing to do it sleeps. One task per ledger, all sharing one engine, which
/// serves every ledger's queries before any of this.
async fn maintain(app: App) {
    let Some(sem) = app.semantic.get().cloned() else {
        return;
    };
    let mut indexed = false;
    loop {
        if app.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // Built here and not as the ledger opens: this runs once the daemon
        // answers, and only another write waits for it.
        if !indexed {
            let built = app.maintain_write("the indexes a search reads", |_, conn| {
                crag_core::store::schema::late_indexes(conn)
            });
            match built.await {
                Ok(()) => indexed = true,
                Err(e) => eprintln!("crag: indexing {}: {e:#}", app.db.display()),
            }
        }
        let started = std::time::Instant::now();
        let step = maintain_step(&app, &sem).await;
        match step {
            Ok(Step::Idle) => {
                let _ = tokio::time::timeout(MAINTAIN_IDLE, app.work.notified()).await;
            }
            Ok(Step::Wrote) => {}
            // Background work takes at most half of what the engine gives it.
            Ok(Step::Background) => tokio::time::sleep(started.elapsed()).await,
            Err(e) => {
                eprintln!("crag: maintaining {}: {e:#}", app.db.display());
                tokio::time::sleep(MAINTAIN_RETRY).await;
            }
        }
    }
}

/// Read the ledger for its maintenance, off the async workers.
async fn on_ledger<T: Send + 'static>(
    app: &App,
    f: impl FnOnce(&App) -> Result<T> + Send + 'static,
) -> Result<T> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || f(&app))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?
}

enum Step {
    Idle,
    Wrote,
    Background,
}

async fn maintain_step(app: &App, sem: &Arc<Semantic>) -> Result<Step> {
    let model = sem.model().to_string();
    // What was said, first: a passage without a vector cannot be recalled.
    let passages = on_ledger(app, |a| {
        crag_core::observe::passages::pending(a.reader()?.conn(), PASSAGE_BATCH)
    })
    .await?;
    if !passages.is_empty() {
        let texts: Vec<String> = passages.iter().map(|(_, t)| t.clone()).collect();
        let vectors = embedded(app, texts, false, Priority::Write)
            .await
            .ok_or_else(|| anyhow::anyhow!("embedding passages failed"))?;
        let rows: Vec<(i64, String, Vec<f32>)> = passages
            .into_iter()
            .zip(vectors)
            .map(|((id, t), v)| (id, t, v))
            .collect();
        let sem = sem.clone();
        app.maintain_write("passage vectors", move |a, conn| {
            let stored = crag_core::observe::passages::store(conn, &sem, &rows);
            a.count_pending();
            stored
        })
        .await?;
        return Ok(Step::Wrote);
    }
    // Notes with no vector from this model: saved before it, or by an older one.
    let notes = on_ledger(app, move |a| {
        embed::pending(a.reader()?.conn(), &model, embed::BACKFILL_BATCH)
    })
    .await?;
    if !notes.is_empty() {
        let mut notes = notes;
        notes.sort_by_key(|p| p.text.len());
        let texts: Vec<String> = notes.iter().map(|p| p.text.clone()).collect();
        let vectors = embedded(app, texts, false, Priority::Background)
            .await
            .ok_or_else(|| anyhow::anyhow!("embedding notes failed"))?;
        let rows: Vec<(i64, Vec<f32>)> = notes.iter().map(|p| p.id).zip(vectors).collect();
        let sem = sem.clone();
        app.maintain_write("note vectors", move |_, conn| {
            embed::store_batch(conn, &sem, rows)
        })
        .await?;
        return Ok(Step::Background);
    }
    // The sentences of notes saved before sentences were recorded.
    let old = on_ledger(app, |a| {
        crag_core::recall::sentences::pending(a.reader()?.conn(), 2)
    })
    .await?;
    if old.is_empty() {
        return Ok(Step::Idle);
    }
    let mut rows = Vec::with_capacity(old.len());
    for (id, content, headline) in old {
        let flat = crag_core::recall::sentences::flat_body(&content);
        let spans = crag_core::recall::sentences::split(&flat);
        let vectors = if spans.is_empty() {
            Vec::new()
        } else {
            let texts = crag_core::recall::sentences::texts(&flat, headline.as_deref(), &spans);
            embedded(app, texts, false, Priority::Background)
                .await
                .ok_or_else(|| anyhow::anyhow!("embedding sentences failed"))?
        };
        rows.push((id, spans, vectors));
    }
    app.maintain_write("sentence vectors", move |_, conn| {
        let tx = conn.unchecked_transaction()?;
        for (id, spans, vectors) in &rows {
            crag_core::recall::sentences::store(&tx, *id, spans, vectors)?;
        }
        Ok(tx.commit()?)
    })
    .await?;
    Ok(Step::Background)
}

/// Passages embedded together.
const PASSAGE_BATCH: usize = 16;

/// How long an idle ledger's maintenance sleeps unless a write wakes it.
const MAINTAIN_IDLE: std::time::Duration = std::time::Duration::from_secs(60);

/// How long maintenance waits after a failed step before trying again.
const MAINTAIN_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

/// The vector for `text`, computed off the async workers — or `None` when no
/// model is loaded or it fails. Never an error: a save or a recall without a
/// vector is still a save or a recall.
async fn vector_for(app: &App, text: String, query: bool) -> Option<Vec<f32>> {
    let priority = if query {
        Priority::Query
    } else {
        Priority::Write
    };
    embedded(app, vec![text], query, priority).await?.pop()
}

/// Vectors for `texts` from the shared engine, awaited without holding a
/// thread: the request parks as a future, not as a blocking thread. When each
/// waiting request held one, a daemon serving 128 ledgers filled tokio's 512
/// blocking threads with writes waiting their turn, and recalls queued for a
/// thread before they reached the engine (p99 17 s). `None` with no model, or
/// when the model fails (said once in the log).
async fn embedded(
    app: &App,
    texts: Vec<String>,
    query: bool,
    priority: Priority,
) -> Option<Vec<Vec<f32>>> {
    let sem = app.semantic.get()?.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    sem.engine().submit(texts, query, priority, move |r| {
        let _ = tx.send(r);
    });
    rx.await
        .ok()?
        .map_err(|e| eprintln!("crag: embedding failed: {e:#}"))
        .ok()
}

/// Where each sentence of a note is in its text, and a vector for each.
type Sentences = (Vec<(usize, usize)>, Vec<Vec<f32>>);

/// The sentences of `story` and a vector for each, or `None` when no model
/// is loaded.
async fn sentences_for(app: &App, story: &str, headline: Option<&str>) -> Option<Sentences> {
    let flat = crag_core::recall::sentences::flat_body(story);
    let spans = crag_core::recall::sentences::split(&flat);
    if spans.is_empty() {
        return None;
    }
    let texts = crag_core::recall::sentences::texts(&flat, headline, &spans);
    let vectors = embedded(app, texts, false, Priority::Write).await?;
    Some((spans, vectors))
}

async fn health(Ledger(app): Ledger) -> impl IntoResponse {
    Json(health_body(&app))
}

/// What `/health` returns. Everything in it is in memory: it answers
/// whatever the ledger, the disk or the queues are doing.
fn health_body(app: &Engine) -> serde_json::Value {
    serde_json::json!({
        "ok": true,
        "db_path": app.db.display().to_string(),
        "engine": "rust",
        "version": env!("CARGO_PKG_VERSION"),
        // What this daemon can actually be asked. A client registers against
        // capability, never against a version number or an engine name.
        "calls": CALLS.iter().map(|(_, name)| *name).collect::<Vec<_>>(),
        "device_id": app.device,
        "uptime_seconds": app.started.elapsed().as_secs(),
        "passages_pending": Some(app.passages_pending.load(Ordering::Relaxed)).filter(|n| *n >= 0),
        "load": app.load.stats(app),
        // The shared engine's load: workers, what waits in each class, what
        // was embedded. Every ledger of this daemon reports the same engine.
        "embedding": app.semantic.get().map(|s| s.engine().stats()),
    })
}

// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SaveIn {
    /// The story of a new note. Required when `source_id` is absent.
    #[serde(default)]
    story: Option<String>,
    /// What the note says, in one line the saving agent writes: what was
    /// decided, approved or found. Delivered first, and every sentence of the
    /// note is read in its light. Required with `refs`.
    #[serde(default)]
    headline: Option<String>,
    /// What the note is about, as a short key the saving agent names
    /// ([`crag_core::subject`]). Required with `refs`.
    #[serde(default)]
    subject: Option<String>,
    /// An existing note to add `checks` to, instead of writing a new one.
    #[serde(default)]
    source_id: Option<i64>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default = "default_type")]
    r#type: String,
    #[serde(default)]
    tags: Option<String>,
    #[serde(default)]
    supersedes: Option<i64>,
    /// The note's relations as a field, `[{note, rel}]` ([`crag_core::refs::structured`]):
    /// given, the story is never read for a refs line, and `files` is required.
    #[serde(default)]
    refs: Option<serde_json::Value>,
    /// The files the note is about, the way git names them ([`crag_core::files::declare`]).
    #[serde(default)]
    files: Option<Vec<String>>,
    /// An existing note to declare `refs` on, instead of writing a new one.
    #[serde(default)]
    note: Option<i64>,
}

/// Longest headline a note carries, in characters.
const HEADLINE_CHARS: usize = 200;

/// Why a headline is refused, or `None`: it is there, one line, not longer
/// than [`HEADLINE_CHARS`].
fn headline_refusal(headline: Option<&str>) -> Option<String> {
    let h = headline.map(str::trim).unwrap_or_default();
    if h.is_empty() {
        return Some(
            "headline is missing: say in one line what this note decides, approves or finds".into(),
        );
    }
    if h.contains('\n') {
        return Some("headline is one line: no line breaks".into());
    }
    if h.chars().count() > HEADLINE_CHARS {
        return Some(format!(
            "headline is {} characters; keep it to {HEADLINE_CHARS}: the full account is the story",
            h.chars().count()
        ));
    }
    None
}

fn default_type() -> String {
    "decision".into()
}

/// `save(note, refs)`: declare relations on a note that already exists. The
/// note's story is never touched; each ref is an edge dated now, and a
/// `replaces` replaces the named note exactly as at save. The caller's
/// transaction is undone on `Err`, so a refusal keeps nothing.
fn declare_on_note(
    conn: &rusqlite::Connection,
    id: i64,
    body: &SaveIn,
) -> Result<serde_json::Value> {
    use anyhow::bail;
    use crag_core::refs::Relation;
    let is_note = || -> Result<()> {
        match crag_core::source::head(conn, id)? {
            Some(s) if s.origin == crag_core::Origin::Ledger => Ok(()),
            _ => bail!("there is no note #{id}"),
        }
    };
    if body.story.is_some() || body.source_id.is_some() || body.files.is_some() {
        bail!("note takes refs, headline and subject only: it declares them on a note that exists");
    }
    // A headline and subject declared on an existing note: what its saving
    // agent would have named, written by an agent that read it.
    if body.headline.is_some() || body.subject.is_some() {
        if body.headline.is_some() {
            if let Some(reason) = headline_refusal(body.headline.as_deref()) {
                bail!(reason);
            }
        }
        let subject = match body.subject.as_deref().map(crag_core::subject::normalise) {
            Some(Ok(s)) => Some(s),
            Some(Err(reason)) => bail!(reason),
            None => None,
        };
        is_note()?;
        conn.execute(
            "UPDATE insights SET headline = COALESCE(?1, headline), subject = COALESCE(?2, subject)
              WHERE id = ?3",
            rusqlite::params![body.headline.as_deref().map(str::trim), subject, id],
        )?;
        // Its sentences are embedded with the headline: the background
        // indexer embeds them again.
        if body.headline.is_some() {
            conn.execute("DELETE FROM note_sentences WHERE note_id = ?1", [id])?;
        }
        if body.refs.is_none() {
            return Ok(
                serde_json::json!({ "ok": true, "source_id": id, "created": false,
                "headline": body.headline, "subject": subject }),
            );
        }
    }
    let Some(v) = body.refs.as_ref() else {
        bail!(
            "note needs refs, headline or subject: [{{\"note\": N, \"rel\": \"replaces|builds_on|see|unrelated\"}}]"
        );
    };
    let refs = match crag_core::refs::structured(v) {
        Ok(r) if !r.is_empty() => r,
        Ok(_) => bail!("refs is empty: name the notes it relates to"),
        Err(reason) => bail!(reason),
    };
    is_note()?;
    if let Some(r) = refs.iter().find(|r| r.id == id) {
        bail!("#{} cannot relate to itself", r.id);
    }
    if let Some(reason) = crag_core::refs::refusal(conn, &refs)? {
        bail!(reason);
    }
    for r in refs.iter().filter(|r| r.relation == Relation::Supersedes) {
        crag_core::source::supersede(conn, id, r.id)?;
    }
    crag_core::refs::declare_on(conn, id, &refs)?;
    Ok(serde_json::json!({ "ok": true, "source_id": id, "created": false, "refs": refs }))
}

/// Write a note, or add checks to one that exists.
///
/// `save` only ever touches a `ledger` source: with a `story` it creates one;
/// with a `source_id` it adds checks to that one. A `repo` source is refused
/// by origin — its checks are what its lines say, and arrive through
/// `propose`. There is no way to name a repo source here otherwise.
async fn save(
    Ledger(app): Ledger,
    headers: HeaderMap,
    Json(body): Json<SaveIn>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    let until = Instant::now() + ASK_WAIT;
    if let Some(id) = body.note {
        let declare = move |_: &App, conn: &rusqlite::Connection| declare_on_note(conn, id, &body);
        let write = app.write("relations on a note", until, declare, |app, reply| {
            // A new headline leaves its sentences to be embedded again.
            app.work.notify_one();
            Json(reply)
        });
        return match write.await {
            Ok(reply) => reply.into_response(),
            Err(instead) => instead.into_response(),
        };
    }
    // A new note's vector is computed before the write lock is taken, so a
    // slow model never holds up another writer; it is stored under the lock
    // right after the note, and is simply absent if there is no model.
    let headline = body
        .headline
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let vector = match (body.source_id, body.story.as_deref()) {
        (None, Some(story)) => {
            let text = embed::text_of(story, body.tags.as_deref());
            let text = match headline {
                Some(h) => format!("{h}\n{text}"),
                None => text,
            };
            tokio::time::timeout(SAVE_EMBED_WAIT, vector_for(&app, text, false))
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    let sentence_vectors = match (body.source_id, body.story.as_deref()) {
        (None, Some(story)) => {
            tokio::time::timeout(SAVE_EMBED_WAIT, sentences_for(&app, story, headline))
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    // Everything git and the disk say is read before the writer is asked
    // for: a slow repository holds up its own save, never everyone's.
    let from = headers.clone();
    let read = app.read(Kind::Lookup, until, move |app, store, _| {
        let standing = Standing::of(app, store, &from, &body);
        (body, standing)
    });
    let (body, standing) = match read.await {
        Ok(r) => r,
        Err(busy) => return busy.into_response(),
    };
    // One transaction: a note is a few dozen statements, and each alone
    // would wait for the disk with the writer held. The vector is recalled by
    // only once the note it belongs to is in the ledger.
    let write = app.write(
        "a note",
        until,
        move |app, conn| {
            let noted = write_note(
                app,
                conn,
                &headers,
                &body,
                standing,
                vector.as_deref(),
                sentence_vectors,
            )?;
            Ok((noted, vector))
        },
        |app, (noted, vector)| {
            if let (Noted::Saved { id, .. }, Some(v), Some(sem)) =
                (&noted, vector, app.semantic.get())
            {
                sem.put(*id, v);
            }
            // What the model was too slow for is embedded by the upkeep.
            app.work.notify_one();
            noted
        },
    );
    let mut reply = match write.await {
        Ok(Noted::Saved { reply, .. }) => reply,
        Ok(Noted::Refused(reason)) => return fail(reason).into_response(),
        Err(instead) => return instead.into_response(),
    };
    // The keys already in use are a courtesy read off every note, so not
    // with the writer held; the note is saved whether they are had or not.
    let project = reply["project"].as_str().map(str::to_string);
    let used = app.read(Kind::Lookup, until, move |_, store, _| {
        crag_core::subject::used(store.conn(), project.as_deref(), 12).unwrap_or_default()
    });
    reply["subjects"] = serde_json::json!(used.await.unwrap_or_default());
    Json(reply).into_response()
}

/// How long a save waits for each of its vectors. A note saved without them
/// is a note: its ledger's maintenance embeds it when the model is free.
const SAVE_EMBED_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What a new note's save reads off git and the disk.
struct Standing {
    /// The project the note is saved to.
    project: Option<String>,
    /// The files its refs line or its `files` field names, or why one is
    /// refused.
    files: std::result::Result<Vec<crag_core::files::Declared>, String>,
}

impl Standing {
    fn of(app: &App, store: &Store, headers: &HeaderMap, body: &SaveIn) -> Standing {
        let Some(story) = body.story.as_deref() else {
            return Standing {
                project: None,
                files: Ok(Vec::new()),
            };
        };
        let roots = DeviceRoots::load(app.roots.as_deref());
        let folder = folder_of(headers);
        let structured = body.refs.is_some() || body.headline.is_some() || body.subject.is_some();
        let files = match (&body.files, structured) {
            // Every file is resolved now, the way git names it, or the save
            // is refused: a path nothing can be said of is never kept.
            (Some(paths), _) => paths.iter().try_fold(Vec::new(), |mut out, p| {
                let d = crag_core::files::declare(p, folder)?;
                if !out
                    .iter()
                    .any(|o: &crag_core::files::Declared| o.repo == d.repo && o.rel == d.rel)
                {
                    out.push(d);
                }
                Ok(out)
            }),
            (None, true) => Ok(Vec::new()),
            // The files the refs line declares, as they are now: what a
            // later delivery says changed since is computed from git.
            (None, false) => Ok(crag_core::refs::files(story)
                .iter()
                .map(|f| crag_core::files::snapshot(f, folder))
                .collect()),
        };
        Standing {
            project: project_or_standing(body.project.as_deref(), headers, store, &roots),
            files,
        }
    }
}

/// What became of a note to be saved.
enum Noted {
    /// It is note `id`; `reply` is what its save answers.
    Saved { id: i64, reply: serde_json::Value },
    /// It was refused, for this reason. The transaction is kept all the same:
    /// it holds the record that a save was refused, and nothing of the note.
    Refused(String),
}

/// The write of [`save`], in the caller's transaction. `Err` when a statement
/// failed: the caller undoes the whole, so no note is kept without its
/// relations, or beside an old one it should have replaced.
fn write_note(
    app: &App,
    conn: &rusqlite::Connection,
    headers: &HeaderMap,
    body: &SaveIn,
    standing: Standing,
    vector: Option<&[f32]>,
    sentence_vectors: Option<Sentences>,
) -> Result<Noted> {
    let headline = body
        .headline
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty());
    let session = session_of(headers);
    let created = body.source_id.is_none();
    let mut refs: Vec<crag_core::refs::Ref> = Vec::new();
    let mut files: Vec<crag_core::files::Declared> = Vec::new();
    let mut superseded: Vec<i64> = Vec::new();
    let id = match (body.source_id, body.story.as_deref()) {
        (Some(_), Some(_)) => {
            return Ok(Noted::Refused(
                "give a story for a new note or a source_id to add checks to one, not both".into(),
            ))
        }
        (None, None) => return Ok(Noted::Refused("a new note needs a story".into())),
        (Some(id), None) => match crag_core::source::head(conn, id)? {
            Some(src) if src.origin == crag_core::Origin::Repo => {
                return Ok(Noted::Refused(format!(
                    "source {id} is an instruction file ({}); its checks come from its lines: \
                     propose the section instead",
                    src.path.unwrap_or_default()
                )));
            }
            Some(_) => id,
            None => {
                return Ok(Noted::Refused(format!(
                    "source {id} does not exist: nothing to add a check to"
                )))
            }
        },
        (None, Some(story)) => {
            // The agent states how the note relates to the ones it was
            // shown, in the story's refs line; crag records exactly that and
            // infers no relation from words. A story without one is refused,
            // naming what this session was shown.
            use crag_core::refs::{Ref, Relation};
            // A note is its story, its headline and its subject, about
            // itself; relations to other notes and files are optional, and
            // what is current on a subject is resolved at delivery by its key
            // and its time, never by asking the saving agent to reason about
            // other notes.
            let empty = serde_json::json!([]);
            let structured =
                body.refs.is_some() || body.headline.is_some() || body.subject.is_some();
            let given = structured
                .then(|| body.refs.as_ref().unwrap_or(&empty))
                .map(|v| {
                    if crag_core::refs::has_line(story) {
                        Err(
                            "the story has a refs line and refs are given as the field: \
                         give relations only in refs; the story is never read for them"
                                .to_string(),
                        )
                    } else if let Some(why) = headline_refusal(body.headline.as_deref()) {
                        Err(why)
                    } else if let Some(Err(why)) =
                        body.subject.as_deref().map(crag_core::subject::normalise)
                    {
                        // A subject given is checked; a caller whose tool
                        // list predates the field saves without one.
                        Err(why)
                    } else {
                        crag_core::refs::structured(v)
                    }
                });
            let parsed = match given {
                Some(r) => r,
                None => crag_core::refs::parse(story),
            };
            let mut declared = match parsed {
                Ok(r) => r,
                Err(reason) => {
                    let shown = shown_to(conn, headers, &session);
                    log_attempt(
                        conn,
                        headers,
                        &session,
                        crag_core::refs::Attempt::of_parse_error(&reason),
                        Default::default(),
                    );
                    return Ok(Noted::Refused(format!(
                        "{reason}.{}",
                        shown_sentence(&shown)
                    )));
                }
            };
            let replacing: Vec<i64> = declared
                .iter()
                .filter(|r| r.relation == Relation::Supersedes)
                .map(|r| r.id)
                .collect();
            if let Some(b) = body.supersedes {
                if replacing.is_empty() {
                    declared.retain(|r| r.id != b);
                    declared.push(Ref {
                        relation: Relation::Supersedes,
                        id: b,
                    });
                } else if !replacing.contains(&b) {
                    log_attempt(
                        conn,
                        headers,
                        &session,
                        crag_core::refs::Attempt::BadRef,
                        Default::default(),
                    );
                    return Ok(Noted::Refused(format!(
                        "supersedes is {b} and the refs line supersedes {}: \
                         name #{b} in the refs line",
                        ids(&replacing)
                    )));
                }
            }
            let declared_files = match standing.files {
                Ok(f) => f,
                Err(reason) => {
                    log_attempt(
                        conn,
                        headers,
                        &session,
                        crag_core::refs::Attempt::BadFile,
                        Default::default(),
                    );
                    return Ok(Noted::Refused(reason));
                }
            };
            // Every note in the whole ledger close to this one by meaning
            // must have a declared relation: crag asks, the agent declares,
            // nothing is inferred. A refused save stores nothing.
            let subject = body
                .subject
                .as_deref()
                .and_then(|s| crag_core::subject::normalise(s).ok());
            if let Some(reason) = crag_core::refs::refusal(conn, &declared)? {
                log_attempt(
                    conn,
                    headers,
                    &session,
                    crag_core::refs::Attempt::BadRef,
                    Default::default(),
                );
                return Ok(Noted::Refused(reason));
            }
            superseded = declared
                .iter()
                .filter(|r| r.relation == Relation::Supersedes)
                .map(|r| r.id)
                .collect();
            let id = crag_core::save_note(
                conn,
                story,
                standing.project.as_deref(),
                &body.r#type,
                body.tags.as_deref(),
                superseded.first().copied(),
            )?;
            for old in superseded.iter().skip(1) {
                crag_core::source::supersede(conn, id, *old)?;
            }
            crag_core::refs::record(conn, id, &declared)?;
            refs = declared;
            if let Some(folder) = folder_of(headers) {
                crag_core::refs::mark_shown(conn, folder, &[id])?;
            }
            files = declared_files;
            crag_core::files::record(conn, id, &files)?;
            conn.execute(
                "UPDATE insights SET headline = ?1, subject = ?2 WHERE id = ?3",
                rusqlite::params![headline, subject, id],
            )?;
            if let Some((spans, vectors)) = sentence_vectors {
                crag_core::recall::sentences::store(conn, id, &spans, &vectors)?;
            }
            if let (Some(v), Some(sem)) = (vector, app.semantic.get()) {
                embed::store(conn, id, sem.model(), v)?;
            }
            id
        }
    };

    let note_project = crag_core::source::head(conn, id)?.and_then(|s| s.project);

    // `refs: none` from a session that was shown notes is said back with
    // them: the agent may have missed a relation. crag does not judge which.
    // A ref to a note never shown where the agent works may be a number
    // misremembered: said back, never refused, since it exists.
    let (unreferenced, unshown) = if created {
        let found = if refs.is_empty() {
            let mut shown = shown_to(conn, headers, &session);
            shown.retain(|n| *n != id);
            (shown, Vec::new())
        } else {
            let unshown = folder_of(headers)
                .and_then(|f| crag_core::refs::unshown(conn, f, &refs).ok())
                .unwrap_or_default();
            (Vec::new(), unshown)
        };
        log_attempt(
            conn,
            headers,
            &session,
            if refs.is_empty() {
                crag_core::refs::Attempt::NoneDeclared
            } else {
                crag_core::refs::Attempt::Refs
            },
            crag_core::refs::Logged {
                note_id: Some(id),
                refs: refs.len(),
                unshown: found.1.len(),
                unreferenced: found.0.len(),
                ..Default::default()
            },
        );
        found
    } else {
        (Vec::new(), Vec::new())
    };
    let reply = serde_json::json!({
        "ok": true, "source_id": id, "project": note_project, "created": created,
        "superseded": superseded.first(),
        "refs": refs, "unreferenced": unreferenced, "unshown": unshown,
        "files": files.iter().map(|f| serde_json::json!({
            "path": f.path, "missing": f.sha256.is_none(),
        })).collect::<Vec<_>>(),
    });
    Ok(Noted::Saved { id, reply })
}

#[derive(Deserialize)]
struct RecallIn {
    /// What to search for. Required when `check_id` is absent.
    #[serde(default)]
    query: Option<String>,
    /// Return the ranked notes as they are, without answering an older note
    /// of a subject by its newest: what plain search would return, for a
    /// comparison.
    #[serde(default)]
    as_ranked: bool,
    /// How many of the hits are shown whole, with their fragment and what is
    /// said under them; the rest carry their headline and subject only.
    /// Absent, every hit.
    #[serde(default)]
    full: Option<usize>,
    /// Notes only, without what was seen: the prompt hook delivers notes.
    #[serde(default)]
    notes_only: bool,
    /// How many passages of what was said come back beside the notes, at
    /// most [`PASSAGES_MAX`]. Absent, [`PASSAGES`], or none for a caller
    /// asking for notes only.
    #[serde(default)]
    said: Option<usize>,
    /// One note whole, instead of searching.
    #[serde(default)]
    source_id: Option<i64>,
    /// One session's record whole, instead of searching: what was said in it,
    /// by whom its harness recorded, and what it last did.
    #[serde(default)]
    session: Option<String>,
    /// One project to search in. Absent, the project of the repository the
    /// caller stands in; blank or unknown, every project.
    #[serde(default)]
    project: Option<String>,
    /// Several projects to search in at once, one ranking across them: what
    /// the prompt hook sends for the chain the agent stands in and the
    /// projects its conversation touched. Takes precedence over `project`.
    #[serde(default)]
    projects: Vec<String>,
    #[serde(default = "default_limit")]
    limit: usize,
    /// How many milliseconds the caller waits for the reply. The reply is
    /// sent within it and [`RECALL_GRACE`], or it says the daemon is busy.
    /// Absent, [`ASK_WAIT`].
    #[serde(default)]
    wait_ms: Option<u64>,
    /// The caller shows only some hits and says which through `/delivered`
    /// (the prompt hook), so this recall records none as shown.
    #[serde(default)]
    reports_shown: bool,
}

fn default_limit() -> usize {
    5
}

/// Ask what is known — and, in the same breath, ask that knowledge's checks.
///
/// REFRESH ON DELIVERY. A story is never handed over without its checks'
/// latest replies, because a note delivered with a stale answer beside it is
/// exactly the thing crag exists to prevent: it reads as verified and is not.
/// The local reads — file, config, git, a socket to this device's own
/// loopback — are asked NOW, at the moment of delivery, which is the only
/// moment their answer is known to be current.
///
/// This endpoint is called by the harness prompt hook on every user turn,
/// unattended — reads of another host keep their own cadence and are NOT
/// asked here:
/// checks that reach another host are never read on delivery;
/// the daemon's sweep reads them.
/// Agent-answered kinds are handed over as they last stood, named so the
/// agent can answer them.
///
/// With a `check_id` and no query, this is one check's full story instead
/// ([`explain`]): a search is what is known about a topic, an explanation is
/// what is known about one question.
async fn recall(
    Ledger(app): Ledger,
    headers: HeaderMap,
    Json(body): Json<RecallIn>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    if let Some(id) = body.session.as_deref() {
        if body.source_id.is_some() || body.query.is_some() {
            return fail("give one of query, source_id or session, not several").into_response();
        }
        let (id, until) = (id.to_string(), Instant::now() + ASK_WAIT);
        return app
            .read(Kind::Lookup, until, move |_, store, _| {
                session_record(store, &id)
            })
            .await
            .unwrap_or_else(IntoResponse::into_response);
    }
    let query = match (None::<i64>, body.source_id, body.query.as_deref()) {
        (None, Some(source_id), None) => {
            let until = Instant::now() + ASK_WAIT;
            let read = app.read(Kind::Lookup, until, move |_, store, _| whole_note(store, source_id));
            return match read.await {
                Ok((answer, shown)) => {
                    mark_shown(&app, &headers, shown).await;
                    answer
                }
                Err(busy) => busy.into_response(),
            };
        }
        (None, None, Some(q)) => q,
        (None, None, None) => {
            return fail("a search needs a query; or give a source_id for one note whole, or a check_id for one check")
                .into_response()
        }
        _ => return fail("give one of query, source_id or check_id, not several").into_response(),
    };
    let started = std::time::Instant::now();
    // The reply leaves by `until`, whatever is still being read: a caller
    // that has given up on it would deliver nothing at all.
    let wait = body
        .wait_ms
        .map(std::time::Duration::from_millis)
        .map_or(RECALL_WAIT, |w| w.min(RECALL_WAIT));
    let until = Instant::now()
        + body.wait_ms.map_or(ASK_WAIT, |ms| {
            (std::time::Duration::from_millis(ms) + RECALL_GRACE).min(ASK_WAIT)
        });
    let query = query.to_string();
    // A query the model cannot embed in half the wait is ranked by words
    // alone. A quarter was too little for a prompt searched with its reply
    // (~1,000 characters) on a busy machine: 108 of 241 replayed recalls and
    // 10 of 62 live ones fell back to words.
    // The query is embedded in the engine's first class: before any save,
    // passage or backfill of any ledger. A caller with its own deadline (the
    // prompt hook) still gets its reply in time, and is told when meaning
    // did not make it; every other caller gets meaning.
    let query_vector = match body.wait_ms {
        Some(_) => tokio::time::timeout(wait / 2, vector_for(&app, query.clone(), true))
            .await
            .ok()
            .flatten(),
        // Meaning is worth waiting for here, but not the whole deadline: what
        // is left is for the search.
        None => tokio::time::timeout(ASK_WAIT / 2, vector_for(&app, query.clone(), true))
            .await
            .ok()
            .flatten(),
    };
    let degraded = (app.semantic.get().is_some() && query_vector.is_none())
        .then(|| "the query was not embedded in time; ranked by words alone".to_string());
    if let Some(d) = &degraded {
        eprintln!("crag: recall degraded: {d}");
    }
    let embed_ms = started.elapsed().as_millis();
    // Ranking and reading touch the disk and git: off the async workers, so
    // one slow recall never holds up a tool call's record.
    let asked = headers.clone();
    let read = app.read(Kind::Search, until, move |app, store, caller| {
        search(
            app,
            store,
            caller,
            &asked,
            &body,
            &query,
            query_vector,
            started,
            embed_ms,
            degraded,
        )
    });
    match read.await {
        Ok((answer, shown)) => {
            mark_shown(&app, &headers, shown).await;
            answer
        }
        Err(busy) => busy.into_response(),
    }
}

/// A recall's search: the answer, and the notes it puts in front of the
/// agent. Between its steps it looks at whether the caller is still there.
#[allow(clippy::too_many_arguments)]
fn search(
    app: &App,
    store: &Store,
    caller: &Caller,
    headers: &HeaderMap,
    body: &RecallIn,
    query: &str,
    query_vector: Option<Vec<f32>>,
    started: std::time::Instant,
    embed_ms: u128,
    degraded: Option<String>,
) -> (axum::response::Response, Vec<i64>) {
    let session = session_of(headers);
    let scope = if body.projects.is_empty() {
        crag_core::Scope::project(
            project_or_standing(
                body.project.as_deref(),
                headers,
                store,
                &DeviceRoots::load(app.roots.as_deref()),
            )
            .as_deref(),
        )
    } else {
        crag_core::Scope::within(&body.projects)
    };
    let project = match &scope {
        crag_core::Scope::Within(p) if p.len() == 1 => Some(p[0].clone()),
        _ => None,
    };
    let meaning = app
        .semantic
        .get()
        .zip(query_vector.as_deref())
        .map(|(s, v)| (s.as_ref(), v));
    // The pool is wider than the reply: ranking chose it by the readings it
    // had, and a note re-read on the way out can rise or fall. It is ranked
    // again by what this delivery read, then cut to `limit`.
    // The pool is ranked again with the caller's projects at [`NEAR`] times,
    // so it is wide whatever the limit: a note of the project the caller
    // stands in, sixth across every project, is first once boosted.
    let pool = body.limit.max(RERANK_POOL_CAP);
    // Every folder is searched: what one project needs was often learnt in
    // another (30% of real prompts needed a note from another project). The
    // projects the caller stands in only rank, [`NEAR`] times, below.
    let near = scope.projects().to_vec();
    let recalled = match embed::ranked_for(store.conn(), meaning, query, &near, pool) {
        Ok(r) => r,
        Err(e) => return (fail(e).into_response(), Vec::new()),
    };
    let ranking = match recalled.ranking {
        embed::Ranking::FtsEmbed => "words+meaning",
        embed::Ranking::Fts => "words",
    };
    let hits = &recalled.hits;
    // The model is loaded and the query embedded, yet nothing could be ranked
    // by meaning: the notes found have no vectors yet. Said, never hidden.
    let degraded = degraded.or_else(|| {
        (app.semantic.get().is_some()
            && recalled.ranking == embed::Ranking::Fts
            && !hits.is_empty())
        .then(|| "the notes found have no vectors yet; ranked by words alone".to_string())
    });
    let rank_ms = started.elapsed().as_millis() - embed_ms;
    // Counted for usage: who asked (a hook gives a deadline, an agent does
    // not), and whether meaning was missing from the ranking.
    app.recalls.add(body.wait_ms.is_some(), degraded.is_some());

    let mut out: Vec<(f64, serde_json::Value)> = Vec::with_capacity(hits.len());
    for h in hits {
        let (mut hit, rank) = hit_json(h, query, store.conn(), query_vector.as_deref(), false);
        let here = near.is_empty()
            || h.project
                .as_deref()
                .is_none_or(|p| p.is_empty() || near.iter().any(|n| n == p));
        // The ranker already weighs the caller's projects; a words-only
        // recall does not, so there they rank [`NEAR`] times.
        let rank = if here && recalled.ranking == embed::Ranking::Fts {
            rank * NEAR
        } else {
            rank
        };
        if let Some(sid) = session.session_id.as_deref() {
            let shown: bool = store
                .conn()
                .query_row(
                    "SELECT 1 FROM notes_shown WHERE session_id = ?1 AND note_id = ?2",
                    rusqlite::params![sid, h.id],
                    |_| Ok(true),
                )
                .unwrap_or(false);
            if shown {
                hit["shown"] = serde_json::json!(true);
            }
        }
        out.push((rank, hit));
    }
    // Best first by what this delivery read, with a note nothing verifies
    // ranked at half again; then cut to what was asked for.
    // The newest note of a subject speaks for it: an older one is said under
    // it, never beside it. A hit whose subject has a newer note is replaced
    // in the reply by that note when it is not a hit already.
    let mut seen_subjects: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut resolved: Vec<(f64, serde_json::Value)> = Vec::with_capacity(out.len());
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (rank, hit) in out {
        // Only what the reply carries is resolved.
        if resolved.len() == body.limit {
            break;
        }
        if body.as_ranked {
            resolved.push((rank, hit));
            continue;
        }
        let key = hit["subject"].as_str().map(str::to_string);
        let current = hit["current_on_subject"]["id"].as_i64();
        let hit = match (current, &key) {
            (Some(cur), Some(_)) => {
                match crag_core::recall::by_id(store.conn(), query, cur)
                    .ok()
                    .flatten()
                    .map(|h| {
                        let mut j =
                            hit_json(&h, query, store.conn(), query_vector.as_deref(), false).0;
                        j["stood_in_for"] = hit["id"].clone();
                        // Shown to this session or not, as the note it is.
                        if session.session_id.as_deref().is_some_and(|sid| {
                            store
                                .conn()
                                .query_row(
                                    "SELECT 1 FROM notes_shown WHERE session_id = ?1 AND note_id = ?2",
                                    rusqlite::params![sid, h.id],
                                    |_| Ok(()),
                                )
                                .is_ok()
                        }) {
                            j["shown"] = serde_json::json!(true);
                        }
                        j
                    }) {
                    Some(j) => j,
                    None => hit,
                }
            }
            _ => hit,
        };
        if let Some(k) = &key {
            if !seen_subjects.insert(k.clone()) {
                continue;
            }
        }
        if resolved.iter().any(|(_, h)| h["id"] == hit["id"]) {
            continue;
        }
        resolved.push((rank, hit));
    }
    let mut out = resolved;
    out.truncate(body.limit);
    // The first `full` hits a caller can still show: one this session was
    // shown, or that a newer note replaced, is passed over and not counted.
    let full = body.full.unwrap_or(body.limit);
    let mut detailed = 0;
    for (_, hit) in out.iter_mut() {
        if detailed == full || caller.left() {
            break;
        }
        if hit["shown"] == true
            || !hit["historical"].is_null()
            || !hit["superseded_by_newer"].is_null()
        {
            continue;
        }
        detail_hit(hit, store.conn(), query, query_vector.as_deref());
        detailed += 1;
    }
    let mut shown: Vec<i64> = Vec::new();
    if !body.reports_shown {
        // A hit and every note its later line names were put in front of
        // the agent.
        shown = out
            .iter()
            .flat_map(|(_, h)| {
                h["id"].as_i64().into_iter().chain(
                    h["later"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|l| l["id"].as_i64()),
                )
            })
            .collect();
    }
    let elapsed_ms = started.elapsed().as_millis();
    eprintln!(
        "{} embed_ms={embed_ms} rank_ms={rank_ms} read_ms={}",
        recall_log_line(query, &scope, &recalled, elapsed_ms),
        elapsed_ms.saturating_sub(embed_ms + rank_ms)
    );
    // What was seen, from any folder, ranked nearest the caller first: the
    // record the notes were made from, and everything no note was made of.
    let near = headers
        .get(CWD_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let seen: Vec<serde_json::Value> = if body.notes_only || caller.left() {
        Vec::new()
    } else {
        crag_core::observe::search(store.conn(), query, near.as_deref(), body.limit)
            .unwrap_or_default()
            .into_iter()
            .map(|f| {
                let mut seen = serde_json::json!({
                    "id": f.observation.id,
                    "seen_at": f.observation.seen_at,
                    "folder": f.observation.folder,
                    "seen": f.observation.seen,
                    "tool": f.observation.tool,
                    "subject": f.observation.subject,
                    "snippet": f.snippet,
                });
                // A file read then may hold something else now: said from
                // the disk and git, so an old value is not taken as current.
                if let Some(since) = f
                    .observation
                    .tool
                    .as_ref()
                    .and(f.observation.subject.as_deref())
                    .and_then(|path| crag_core::files::seen_since(path, &f.observation.seen_at))
                {
                    seen["since"] = serde_json::json!(since);
                }
                seen
            })
            .collect()
    };
    // What was said, by meaning and words, ranked like the notes: what no
    // note kept is still found.
    // A caller asking for notes only gets passages when it names how many.
    let said: Vec<serde_json::Value> = if caller.left() || (body.notes_only && body.said.is_none())
    {
        Vec::new()
    } else {
        // The notes ranked first lead to the passages near them.
        let leading: Vec<Vec<f32>> = meaning
            .map(|(sem, _)| {
                hits.iter()
                    .filter_map(|h| sem.note_vector(h.id))
                    .take(crag_core::observe::passages::LEADING_NOTES)
                    .collect()
            })
            .unwrap_or_default();
        crag_core::observe::passages::recall(
            store.conn(),
            meaning,
            &leading,
            query,
            scope.projects(),
            body.said.unwrap_or(PASSAGES).min(PASSAGES_MAX),
        )
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            serde_json::json!({
                "id": p.id,
                "session_id": p.session_id,
                "folder": p.folder,
                "project": p.project,
                "first_at": p.first_at,
                "last_at": p.last_at,
                "text": p.text,
                "similarity": p.similarity,
            })
        })
        .collect()
    };
    let reply = serde_json::json!({
        "ok": true,
        "query": query,
        "project": project,
        "said": said,
        "projects": scope.projects(),
        "checked": crag_core::clock::now_minute(),
        "ranking": ranking,
        "degraded": degraded,
        "elapsed_ms": elapsed_ms,
        "hits": out.into_iter().map(|(_, h)| h).collect::<Vec<_>>(),
        "seen": seen,
    });
    (Json(reply).into_response(), shown)
}

/// How much a note of a project the caller stands in outranks one of another
/// project. Measured on the replay benchmark (`study/retrieval`, 188 real
/// prompts): every project at x2 found the needed note in the top 10 48% of
/// the time, against 45% for searching the caller's projects alone.
const NEAR: f64 = 2.0;

/// How many passages of what was said one recall returns beside the notes.
const PASSAGES: usize = 10;

/// The most passages one recall may ask for.
const PASSAGES_MAX: usize = 50;

/// The most candidates one recall re-reads and re-ranks.
const RERANK_POOL_CAP: usize = 40;

/// The longest a recall takes to reply, embedding, ranking and re-reading
/// together; a caller may ask for less.
const RECALL_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// How much past the wait it was given a recall is let run: the caller keeps
/// back more than this of its own time, and an answer that late still
/// reaches it where a refusal would leave it with nothing.
const RECALL_GRACE: std::time::Duration = std::time::Duration::from_millis(400);

/// Why a note is historical, whatever its checks say: it names a tool that
/// no longer exists, or a newer handoff of its project replaced it.
fn historical_of(h: &crag_core::Hit) -> Option<&'static str> {
    if h.superseded_by_newer.is_some() {
        return Some("a newer handoff is current");
    }
    crag_core::recall::retired_tool_named(&h.content).map(|_| "names tools that no longer exist")
}

/// How much of an earlier note a later one carries: the window of it the
/// query is most in, never the whole note, which `recall(source_id=N)`
/// returns.
const EARLIER_CHARS: usize = 240;

/// The most notes a recall hit names under it in each direction. A relation
/// that says something about a fact (`replaces`, `builds on`) is named before
/// one that only says the subject is shared (`see`), so a hit's own words are
/// not buried under its neighbours.
const RELATIONS_PER_HIT: usize = 2;

/// One recall hit: how many of its statements have each fact, its
/// statements, and the first of its story, never the whole of it, which
/// `recall(source_id=N)` returns. The second value is its rank: the hit's
/// score, halved for being dated or superseded, and again when none of its
/// statements holds.
fn hit_json(
    h: &crag_core::Hit,
    query: &str,
    conn: &rusqlite::Connection,
    query_vector: Option<&[f32]>,
    detail: bool,
) -> (serde_json::Value, f64) {
    let historical = historical_of(h);
    // A note is ranked by how well it answers the query, and lower when it
    // was replaced by a newer one.
    let rank =
        h.fused.unwrap_or(h.score) * crag_core::recall::demotion(false, h.superseded_by_newer);
    // The fragment of the note that carries the query's words, not how it
    // opens: a long note's decision is rarely in its first sentence.
    let story = if detail {
        story_of(conn, h.id, &h.content, query, query_vector)
    } else {
        String::new()
    };
    let headline: Option<String> = conn
        .query_row("SELECT headline FROM insights WHERE id = ?1", [h.id], |r| {
            r.get(0)
        })
        .ok()
        .flatten();
    let slot = crag_core::subject::slot(conn, h.id, 3).ok().flatten();
    let mut hit = serde_json::json!({
        "subject": slot.as_ref().map(|s| s.subject.clone()),
        "current_on_subject": slot.as_ref().and_then(|s| s.current.clone()),
        "earlier_on_subject": slot.as_ref().map(|s| s.earlier.clone()).unwrap_or_default(),
        "headline": headline,
        "id": h.id,
        "project": h.project,
        "type": h.note_type,
        "saved": h.created_at.as_deref().map(crag_core::clock::date),
        "story": story,
        "chars": h.content.chars().count(),
        "whole": format!("recall(source_id={})", h.id),
        "relevance": {
            "score": h.score, "matched": h.matched, "terms": h.terms,
            "similarity": h.similarity, "rank": rank,
        },
    });
    if let Some(why) = historical {
        hit["historical"] = serde_json::json!(why);
    }
    if let Some(current) = h.superseded_by_newer {
        hit["superseded_by_newer"] = serde_json::json!(current);
    }
    (hit, rank)
}

/// The fragment of note `id` that answers `query`: the sentence nearest it
/// by meaning when the note's sentences are recorded, with the whole
/// sentences around it; otherwise the window the query's rare words pick.
/// Either way it only chooses what to show.
fn story_of(
    conn: &rusqlite::Connection,
    id: i64,
    content: &str,
    query: &str,
    query_vector: Option<&[f32]>,
) -> String {
    let body = crag_core::recall::sentences::flat_body(content);
    match query_vector
        .and_then(|qv| crag_core::recall::sentences::nearest(conn, id, &body, query, qv))
    {
        Some((s, e)) => crag_core::recall::sentences::sentences_around(&body, s, e, STORY_CHARS),
        None => crag_core::later::window(&body, Some(query), STORY_CHARS),
    }
}

/// Fill in what a hit shows in full: its fragment, what was declared about
/// it since, what it named, and what git did to its declared files. Only for
/// the hits a reply shows whole; the rest go by headline and subject.
fn detail_hit(
    hit: &mut serde_json::Value,
    conn: &rusqlite::Connection,
    query: &str,
    query_vector: Option<&[f32]>,
) {
    let Some(id) = hit["id"].as_i64() else {
        return;
    };
    if let Ok(content) = conn.query_row("SELECT content FROM insights WHERE id = ?1", [id], |r| {
        r.get::<_, String>(0)
    }) {
        hit["story"] = serde_json::json!(story_of(conn, id, &content, query, query_vector));
    }
    // What was saved after this note about the same things: said with the
    // note, never as a verdict on it.
    if let Ok(later) = crag_core::later::later(conn, id, RELATIONS_PER_HIT) {
        if !later.is_empty() {
            hit["later"] = serde_json::json!(later);
        }
    }
    // What this note named in its refs line, in those notes' own words: a
    // replaced note is not searched, so its old value travels here.
    if let Ok(earlier) =
        crag_core::later::earlier(conn, id, RELATIONS_PER_HIT, EARLIER_CHARS, Some(query))
    {
        if !earlier.is_empty() {
            hit["earlier"] = serde_json::json!(earlier);
        }
    }
    let since: Vec<String> = crag_core::files::of_note(conn, id)
        .unwrap_or_default()
        .iter()
        .filter_map(crag_core::files::since)
        .collect();
    if !since.is_empty() {
        hit["files_since"] = serde_json::json!(since);
    }
}

/// How much of a note's story a recall hit carries: the fragment around
/// the query's words.
const STORY_CHARS: usize = 320;

/// `recall(source_id=N)`: one note whole (its story, what it stands as,
/// every statement as a hit carries it, the coverage of its lines) or, for
/// an instruction file's source, its path and statements, never the file.
/// One session's record ([`crag_core::observe::session`]) as JSON.
fn session_record(store: &Store, id: &str) -> axum::response::Response {
    match crag_core::observe::session(store.conn(), id) {
        Ok(Some(r)) => Json(serde_json::json!({
            "ok": true,
            "session": r.session_id,
            "harness": r.harness,
            "last_seen_at": r.last_seen_at,
            "said": r.said,
            "unattributed": r.unattributed,
            "did": r.did,
        }))
        .into_response(),
        Ok(None) => fail(format!("no session {id:?} in the record")).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

fn whole_note(store: &Store, source_id: i64) -> (axum::response::Response, Vec<i64>) {
    let mut shown: Vec<i64> = Vec::new();
    let source = match crag_core::source::head(store.conn(), source_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let why = format!("no note or file with id {source_id}");
            return (fail(why).into_response(), shown);
        }
        Err(e) => return (fail(e).into_response(), shown),
    };
    if source.origin == crag_core::Origin::Ledger {
        shown.push(source_id);
    }
    let (tags, created, updated, superseded_by): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
    ) = store
        .conn()
        .query_row(
            "SELECT tags, created_at, updated_at, superseded_by FROM insights WHERE id = ?1",
            [source_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap_or((None, None, None, None));
    let historical = (source.origin == crag_core::Origin::Ledger)
        .then(|| {
            superseded_by
                .map(|_| "replaced by a newer note")
                .or_else(|| {
                    crag_core::recall::retired_tool_named(&source.text)
                        .map(|_| "names tools that no longer exist")
                })
        })
        .flatten();
    let mut out = serde_json::json!({
        "ok": true,
        "id": source.id,
        "origin": source.origin.as_str(),
        "project": source.project,
        "type": source.note_type,
        "saved": created.as_deref().map(crag_core::clock::date),
        "updated": updated.as_deref().map(crag_core::clock::date),
        "checked": crag_core::clock::now_minute(),
    });
    match source.origin {
        crag_core::Origin::Repo => out["path"] = serde_json::json!(source.path),
        crag_core::Origin::Ledger => {
            out["story"] = serde_json::json!(source.text);
            out["headline"] = serde_json::json!(store
                .conn()
                .query_row(
                    "SELECT headline FROM insights WHERE id = ?1",
                    [source.id],
                    |r| r.get::<_, Option<String>>(0)
                )
                .ok()
                .flatten());
            let since: Vec<String> = crag_core::files::of_note(store.conn(), source.id)
                .unwrap_or_default()
                .iter()
                .filter_map(crag_core::files::since)
                .collect();
            if !since.is_empty() {
                out["files_since"] = serde_json::json!(since);
            }
            if let Ok(later) = crag_core::later::later(store.conn(), source.id, 5) {
                if !later.is_empty() {
                    shown.extend(later.iter().map(|l| l.id));
                    out["later"] = serde_json::json!(later);
                }
            }
            if let Ok(earlier) =
                crag_core::later::earlier(store.conn(), source.id, 5, EARLIER_CHARS, None)
            {
                if !earlier.is_empty() {
                    shown.extend(earlier.iter().map(|e| e.id));
                    out["earlier"] = serde_json::json!(earlier);
                }
            }
            out["tags"] = serde_json::json!(tags);
            if let Some(why) = historical {
                out["historical"] = serde_json::json!(why);
            }
        }
    }
    (Json(out).into_response(), shown)
}

/// How much of a query the recall log line keeps.
const LOGGED_QUERY_CHARS: usize = 40;

/// One stderr line per `/recall`, so the similarity floor and the latency
/// can be read off what recall actually did:
///
/// `recall "<query, 40 chars>" scope=<p,q> ranking=<r> top=[id:sim, …] floor=<f> dropped=<n> ms=<t>`
///
/// `scope` is the projects searched, comma-joined, `-` for every project;
/// `floor` is `-` for a full-text ranking, as is a hit's `sim` when it has
/// no vector. `top` is every hit returned, best first, similarity to three
/// places. `dropped` is how many full-text candidates the floor removed.
/// `ms` is the whole call, the re-read of the delivered checks included;
/// ` refresh_failed=<n>` follows when any note's checks could not be read
/// again. Quotes and line breaks in the query are written as `'` and a
/// space, so the line stays one line.
fn recall_log_line(
    query: &str,
    scope: &crag_core::Scope,
    r: &embed::Recalled,
    elapsed_ms: u128,
) -> String {
    let q: String = query
        .chars()
        .take(LOGGED_QUERY_CHARS)
        .map(|c| match c {
            '"' => '\'',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let top = r
        .hits
        .iter()
        .map(|h| match h.similarity {
            Some(s) => format!("{}:{s:.3}", h.id),
            None => format!("{}:-", h.id),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let floor = r.floor.map_or("-".to_string(), |f| format!("{f:.3}"));
    format!(
        "recall \"{q}\" scope={} ranking={} top=[{top}] floor={floor} dropped={} ms={elapsed_ms}",
        scope.label(),
        r.ranking.as_str(),
        r.dropped
    )
}

/// `/first-prompt`: the first prompt of a session id arrived. The daemon
/// records the session, links the conversation it resumes when the payload
/// says so, and answers the previous session's `session` checks, replying
/// with every trusted rule it broke, once ([`crate::arrival::first_prompt`]).
async fn first_prompt(
    Ledger(app): Ledger,
    headers: HeaderMap,
    Json(body): Json<crate::arrival::FirstPrompt>,
) -> impl IntoResponse {
    let caller = session_of(&headers);
    let projects = body.projects.clone();
    let recorded = app
        .record("a first prompt", move |_, conn| {
            crate::arrival::first_prompt(conn, &caller, &body)?;
            let _ = crag_core::usage::session_started(conn);
            Ok(serde_json::json!({ "ok": true }))
        })
        .await;
    if !recorded.status().is_success() {
        return recorded;
    }
    let until = Instant::now() + ASK_WAIT;
    app.read(Kind::Lookup, until, move |_, store, _| {
        // Where the last session left off: the newest session record of
        // the projects the prompt stands in, opened, never whole.
        let handoff = crag_core::recall::latest_handoff(store.conn(), &projects)
            .ok()
            .flatten()
            // A handoff older than this is history, not where the last
            // session left off: it is found by asking, never handed over.
            .filter(|(_, _, created, _)| {
                crag_core::clock::unix_seconds(created).is_some_and(|t| {
                    crag_core::clock::unix_seconds(&crag_core::store::stamp::utcnow_iso())
                        .is_some_and(|now| now - t <= HANDOFF_MAX_AGE_DAYS * 86_400)
                })
            })
            .map(|(id, project, created, content)| {
                serde_json::json!({
                    "id": id,
                    "project": project,
                    "saved": crag_core::clock::date(&created),
                    "opens": crate::hook::excerpt(&content, HANDOFF_CHARS),
                })
            });
        Json(serde_json::json!({ "ok": true, "handoff": handoff })).into_response()
    })
    .await
    .unwrap_or_else(IntoResponse::into_response)
}

/// The oldest handoff a first prompt still hands over, in days.
const HANDOFF_MAX_AGE_DAYS: i64 = 14;

/// How much of the last session's handoff a first prompt carries.
const HANDOFF_CHARS: usize = 600;

/// A call arrived. When the daemon maintains its ledger, the work no caller
/// waits for runs beside it, on a blocking thread: the checkout the call
/// came from is reconciled when its HEAD moved, and sessions gone quiet
/// have their `session` checks answered ([`crate::arrival::arrived`]).
fn on_arrival(_app: &App, _headers: &HeaderMap) {}

#[derive(Deserialize)]
struct DeliveredIn {
    session_id: String,
    /// The notes the prompt block showed.
    #[serde(default)]
    notes: Vec<i64>,
    /// `prompt` when a prompt's block showed them: counted as a prompt that
    /// carried memory ([`crag_core::usage`]).
    #[serde(default)]
    moment: Option<String>,
    /// The session's first prompt, which opened with memory (a handoff,
    /// where work stopped, or notes): counted as a session with memory.
    #[serde(default)]
    first_with_memory: bool,
}

/// Whether a note `saver` saved, delivered to `reader`, crossed between
/// agents. MCP clients name themselves loosely (`codex-mcp-client` for
/// Codex), so names are compared by their first word.
fn crossed(saver: &str, reader: &str) -> bool {
    let word = |s: &str| {
        s.split(['-', '_', ' '])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    !saver.is_empty() && !reader.is_empty() && word(saver) != word(reader)
}

/// `/delivered`: record what a prompt block put in front of a session, so
/// the same note is not shown to it again.
async fn delivered(
    Ledger(app): Ledger,
    headers: HeaderMap,
    Json(body): Json<DeliveredIn>,
) -> impl IntoResponse {
    let folder = folder_of(&headers).map(str::to_string);
    let reader = session_of(&headers).harness;
    let now = crag_core::store::stamp::utcnow_iso();
    app.record("notes delivered", move |_, conn| {
        if let Some(folder) = folder.as_deref().filter(|_| !body.notes.is_empty()) {
            crag_core::refs::mark_shown(conn, folder, &body.notes)?;
        }
        for note in &body.notes {
            conn.execute(
                "INSERT OR IGNORE INTO notes_shown (session_id, note_id, shown_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![body.session_id, note, now],
            )?;
        }
        if body.moment.as_deref() == Some("prompt") && !body.notes.is_empty() {
            crag_core::usage::prompt_with_memory(conn)?;
        }
        if body.first_with_memory {
            crag_core::usage::session_with_memory(conn)?;
        }
        // Notes another agent saved, now in front of this one.
        if let Some(reader) = reader.as_deref() {
            let mut n = 0;
            for note in &body.notes {
                let saver: Option<String> = conn
                    .query_row(
                        "SELECT harness FROM save_attempts
                          WHERE note_id = ?1 AND harness IS NOT NULL
                          ORDER BY at LIMIT 1",
                        [note],
                        |r| r.get(0),
                    )
                    .ok();
                if saver.is_some_and(|s| crossed(&s, reader)) {
                    n += 1;
                }
            }
            if n > 0 {
                crag_core::usage::notes_crossed(conn, n)?;
            }
        }
        Ok(serde_json::json!({ "ok": true }))
    })
    .await
}

/// `/touch`: record what one tool call left behind — the call in the
/// session's tool log, each touched path in the working set — under the
/// write mutex, in one transaction.
/// One hook run's tally, sent by the hook when the run ends.
#[derive(Deserialize)]
struct SightingIn {
    harness: String,
    event: String,
    /// `understood`, `not_understood` or `subjectless`; `None` when the
    /// payload never parsed.
    #[serde(default)]
    reading: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    failed: bool,
    /// Why it failed, one of [`crag_core::usage::FAIL_REASONS`].
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    elapsed_ms: Option<i64>,
}

/// `/sighting`: record one hook run in `harness_sightings`. The hook is a
/// relay and writes nothing itself; this is where its run is counted.
async fn sighting(Ledger(app): Ledger, Json(body): Json<SightingIn>) -> impl IntoResponse {
    use crag_core::harness::Reading;
    let reading = match body.reading.as_deref() {
        Some("understood") => Some(Reading::Understood),
        Some("subjectless") => Some(Reading::Subjectless),
        Some("not_understood") => Some(Reading::NotUnderstood),
        _ => None,
    };
    let now = crag_core::store::stamp::utcnow_iso();
    let tally = move |app: &App, conn: &rusqlite::Connection| {
        if let Some(r) = reading {
            crag_core::harness::record(
                conn,
                &body.harness,
                &body.event,
                r,
                body.cwd.as_deref(),
                body.session.as_deref(),
                &now,
            )?;
        }
        if body.failed {
            crag_core::harness::record_error(
                conn,
                &body.harness,
                &body.event,
                reading.is_none(),
                &now,
            )?;
        }
        if let Some(ms) = body.elapsed_ms {
            crag_core::harness::record_elapsed(conn, &body.harness, &body.event, ms)?;
        }
        crag_core::usage::hook_run(
            conn,
            &body.harness,
            &body.event,
            body.failed
                .then(|| body.reason.as_deref().unwrap_or("other")),
            body.elapsed_ms,
        )?;
        app.recalls.write(conn)
    };
    app.record_then("a hook's tally", tally, |app, counted| {
        app.recalls.written(counted);
        serde_json::json!({ "ok": true })
    })
    .await
}

async fn touch(
    Ledger(app): Ledger,
    headers: HeaderMap,
    Json(body): Json<crag_core::read::tool_log::Touch>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    app.record("a tool call", move |_, conn| {
        crag_core::read::tool_log::record_touch(conn, &body)?;
        Ok(serde_json::json!({ "ok": true }))
    })
    .await
}

#[derive(Deserialize)]
struct BeforeIn {
    /// The absolute paths the tool is about to act on.
    paths: Vec<String>,
}

/// The most notes one pre-tool answer names.
const BEFORE_NOTES: usize = 2;

/// `/before`: a tool is about to act on `paths`. Each live note that
/// declared one of those files, and whose file git says changed since the
/// note was saved, is said before the action, with what changed. Matched by
/// path, exactly; nothing is read from any note's words. Answers
/// `{"say": "..."}`, empty when nothing changed.
async fn before(Ledger(app): Ledger, Json(body): Json<BeforeIn>) -> impl IntoResponse {
    let until = Instant::now() + ASK_WAIT;
    let said = app
        .read(
            Kind::Lookup,
            until,
            move |_, store, caller| -> Result<String> {
                let mut lines: Vec<String> = Vec::new();
                for path in body.paths.iter().take(8) {
                    if caller.left() {
                        break;
                    }
                    let abs = std::path::Path::new(path);
                    for note in crag_core::files::notes_declaring(store.conn(), abs, BEFORE_NOTES)?
                    {
                        if lines.len() == BEFORE_NOTES {
                            break;
                        }
                        let declared = crag_core::files::of_note(store.conn(), note)?;
                        let Some(changed) = declared
                            .iter()
                            .filter(|f| {
                                f.repo.as_ref().zip(f.rel.as_ref()).is_some_and(|(r, rel)| {
                                    crag_core::paths::slash(r.join(rel)).eq_ignore_ascii_case(
                                        &crag_core::paths::slash(
                                            crag_core::observe::anchored(&crag_core::paths::slash(
                                                abs,
                                            ))
                                            .map(|a| a.path())
                                            .unwrap_or_default(),
                                        ),
                                    )
                                })
                            })
                            .find_map(crag_core::files::since)
                        else {
                            continue;
                        };
                        lines.push(format!(
                    "crag, before this runs: note #{note} is about this file, and {changed}"
                ));
                    }
                }
                Ok(lines.join("\n"))
            },
        )
        .await;
    match said {
        Ok(Ok(say)) => Json(serde_json::json!({ "ok": true, "say": say })).into_response(),
        Ok(Err(e)) => fail(e).into_response(),
        Err(busy) => busy.into_response(),
    }
}

#[derive(Deserialize)]
struct AfterIn {
    session_id: String,
    /// What the call touched, as the tool log records it: project and path
    /// from the repository root.
    #[serde(default)]
    touched: Vec<crag_core::read::tool_log::Touched>,
}

/// `/after`: a tool call touched files. Answers with the newest note another
/// session saved after editing one of them, never shown to this session; the
/// newest note of its subject when it has a newer one. Matched by project and
/// path, exactly; no search, nothing read from any note's words.
async fn after(Ledger(app): Ledger, Json(body): Json<AfterIn>) -> impl IntoResponse {
    let until = Instant::now() + ASK_WAIT;
    let hit = app
        .read(
            Kind::Lookup,
            until,
            move |_, store, _| -> Result<Option<serde_json::Value>> {
                for t in &body.touched {
                    let Some(project) = t.project.as_deref() else {
                        continue;
                    };
                    let Some(id) = crag_core::files::note_edited(
                        store.conn(),
                        project,
                        &t.path,
                        &body.session_id,
                    )?
                    else {
                        continue;
                    };
                    let id = crag_core::subject::newer(store.conn(), id)?.map_or(id, |n| n.id);
                    if let Some(h) = crag_core::recall::by_id(store.conn(), &t.path, id)? {
                        let mut hit = hit_json(&h, &t.path, store.conn(), None, false).0;
                        detail_hit(&mut hit, store.conn(), &t.path, None);
                        return Ok(Some(hit));
                    }
                }
                Ok(None)
            },
        )
        .await;
    match hit {
        Ok(Ok(hit)) => Json(serde_json::json!({ "ok": true, "hit": hit })).into_response(),
        Ok(Err(e)) => fail(e).into_response(),
        Err(busy) => busy.into_response(),
    }
}

#[derive(Deserialize)]
struct EditedIn {
    session_id: String,
    note: i64,
}

/// `/edited`: `session` saved `note`. The files it edited before the save
/// are recorded as what the note is about ([`crag_core::files::record_edits`]).
async fn edited(Ledger(app): Ledger, Json(body): Json<EditedIn>) -> impl IntoResponse {
    app.record("a note's edited files", move |_, conn| {
        let n = crag_core::files::record_edits(conn, body.note, &body.session_id)?;
        Ok(serde_json::json!({ "ok": true, "files": n }))
    })
    .await
}

/// Append one observation to the stream ([`crag_core::observe`]), under the
/// daemon's writer like every other write.
async fn observe(
    Ledger(app): Ledger,
    Json(body): Json<crag_core::observe::Observation>,
) -> impl IntoResponse {
    // The moment it was seen, not the moment the writer came to it.
    let seen_at = crag_core::store::stamp::utcnow_iso();
    let said = body.seen != crag_core::observe::Seen::Tool;
    app.record_then(
        "an observation",
        move |_, conn| crag_core::observe::record_at(conn, &body, &seen_at),
        move |app, id| {
            // Only what was said is embedded. A tool call leaves the upkeep
            // nothing to do, and there is one for every call of every agent.
            if said {
                app.count_pending();
                app.work.notify_one();
            }
            serde_json::json!({ "ok": true, "id": id })
        },
    )
    .await
}

/// Give every message without an author the one its harness's records
/// under `home` say ([`crag_core::observe::backfill`]): what the daemon does
/// as it starts. A message stays without one only where those records hold
/// nothing that says. The writer is asked for only once they are read, and
/// only when they say something.
pub(crate) async fn settle_authors(app: App, home: PathBuf) {
    for h in crate::harness::Harness::ALL {
        let home = home.clone();
        let found = on_ledger(&app, move |a| {
            let (turns, _) = crate::harness::kept_turns(h, &home);
            if turns.is_empty() {
                return Ok(Default::default());
            }
            crag_core::observe::backfill::find(a.reader()?.conn(), h.name(), None, &turns)
        });
        let settled = match found.await {
            Ok(found) if found.is_empty() => continue,
            Ok(found) => {
                app.maintain_write("the authors of earlier messages", move |a, conn| {
                    found.write(conn)?;
                    a.count_pending();
                    Ok(found.counts.given.values().sum::<usize>())
                })
                .await
            }
            Err(e) => Err(e),
        };
        match settled {
            Ok(given) => {
                eprintln!(
                    "crag: {given} {} messages given the author its records say",
                    h.name()
                );
                app.work.notify_one();
            }
            Err(e) => eprintln!("crag: reading who wrote {} messages: {e:#}", h.name()),
        }
    }
}

/// What a turn's end asks of `/authors`.
#[derive(serde::Deserialize)]
struct AuthorsIn {
    harness: String,
    session_id: String,
    transcript_path: String,
}

/// `/authors`: give the session's messages that have no author yet the one
/// its harness's transcript now records ([`crag_core::observe::backfill`]).
/// Sent at a turn's end, when every harness has written the turn; answered
/// at once, the transcript read off the caller's clock.
async fn authors(Ledger(app): Ledger, Json(body): Json<AuthorsIn>) -> impl IntoResponse {
    let Some(harness) = crate::harness::Harness::parse(&body.harness) else {
        return fail(format!("no harness {:?}", body.harness)).into_response();
    };
    let crate::harness::Author::Recorded(record) = harness.dialect().author else {
        return Json(serde_json::json!({ "ok": true, "recorded": false })).into_response();
    };
    // One transcript is read at a time for each lookup turn, and none past
    // the queue's bound: a message left without its author gets it when the
    // daemon next starts ([`settle_authors`]). Everything is read before the
    // writer is asked for, and it is not when the turn settles nothing.
    tokio::spawn(async move {
        let until = Instant::now() + ASK_WAIT;
        let read = app.read(Kind::Lookup, until, move |_, store, _| {
            let path = std::path::Path::new(&body.transcript_path);
            let session = body.session_id.as_str();
            let turns = crag_core::observe::author::recent_turns(path, &record, session);
            if turns.is_empty() {
                return Ok(Default::default());
            }
            crag_core::observe::backfill::find(store.conn(), &body.harness, Some(session), &turns)
        });
        let found = match read.await {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => return eprintln!("crag: reading who wrote a turn: {e:#}"),
            Err(_) => return,
        };
        if found.is_empty() {
            return;
        }
        app.record_then(
            "a turn's authors",
            move |_, conn| found.write(conn),
            |app, ()| {
                app.count_pending();
                app.work.notify_one();
                serde_json::json!({ "ok": true })
            },
        )
        .await;
    });
    Json(serde_json::json!({ "ok": true, "recorded": true })).into_response()
}

/// `/clock` (replay daemons only): `{"at": "<ISO-8601 instant>"}` sets the
/// time every ledger timestamp reads; `{"at": null}` gives it back to the
/// system clock.
async fn replay_clock(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
    let at = body.get("at").and_then(|v| v.as_str());
    match at.map(crag_core::store::stamp::parse_iso_micros) {
        Some(Some(micros)) => crag_core::store::stamp::set_replay_clock(micros),
        Some(None) => return fail(anyhow::anyhow!("not an ISO-8601 instant")).into_response(),
        None => crag_core::store::stamp::set_replay_clock(0),
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// `/close`: stop serving the ledger [`LEDGER_HEADER`] names. Its file can
/// then be copied or removed once the calls in flight are done.
async fn close(State(reg): State<Arc<Registry>>, headers: HeaderMap) -> impl IntoResponse {
    match headers.get(LEDGER_HEADER).and_then(|v| v.to_str().ok()) {
        Some(name) => {
            let closed = reg.close(name.trim()).await;
            Json(serde_json::json!({ "ok": true, "closed": closed })).into_response()
        }
        None => fail(format!("/close needs {LEDGER_HEADER}")).into_response(),
    }
}

fn roots_file(db: &std::path::Path) -> Option<PathBuf> {
    let f = db.parent()?.join(".project-roots.toml");
    f.exists().then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_crosses_only_between_different_agents() {
        assert!(crossed("codex-mcp-client", "claude-code"));
        assert!(crossed("claude-code", "codex"));
        assert!(!crossed("codex-mcp-client", "codex"));
        assert!(!crossed("claude-code", "claude-code"));
        assert!(!crossed("", "codex"));
    }
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::path::Path;
    use tower::ServiceExt;

    /// A ledger plus a directory a check can genuinely read, wired together
    /// through the SAME `build()` the live daemon runs — the point of testing
    /// through the router rather than calling handlers directly.
    struct Bed {
        app: Router,
        db: PathBuf,
    }

    fn bed(tag: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("crag-daemon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let app = build(db.clone(), None).unwrap();
        Bed { app, db }
    }

    /// `git <args>` in `dir`, which must succeed.
    fn git_in(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    }

    #[tokio::test]
    async fn a_declared_file_is_said_as_what_git_did_to_it_and_warned_before_it_is_edited() {
        let Bed { app, db, .. } = bed("declared-file");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git_in(&repo, &["init", "-q"]);
        std::fs::write(
            repo.join("src/hook.rs"),
            "const WAIT: u64 = 3;
",
        )
        .unwrap();
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "first"]);
        let cwd = crag_core::paths::slash(&repo);
        let saved = from_folder(
            &app,
            "/save",
            &cwd,
            serde_json::json!({
                "story": "The hook waits three seconds.
            refs: none · files src/hook.rs",
                "project": "crag",
            }),
        )
        .await;
        assert_eq!(saved["files"][0]["path"], "src/hook.rs", "{saved}");
        let note = saved["source_id"].as_i64().unwrap();
        let ask = serde_json::json!({ "query": "hook waits three seconds", "project": "crag" });
        let quiet = post(&app, "/recall", ask.clone()).await;
        assert!(quiet["hits"][0].get("files_since").is_none(), "{quiet}");
        std::fs::write(
            repo.join("src/hook.rs"),
            "const WAIT: u64 = 5;
",
        )
        .unwrap();
        git_in(&repo, &["commit", "-q", "-am", "wait five seconds"]);
        let hit = post(&app, "/recall", ask).await;
        let since = hit["hits"][0]["files_since"][0].as_str().unwrap();
        assert!(
            since.starts_with("src/hook.rs changed since, in "),
            "{since}"
        );
        assert!(since.contains("wait five seconds"), "{since}");
        let before = post(
            &app,
            "/before",
            serde_json::json!({ "paths": [crag_core::paths::slash(repo.join("src/hook.rs"))] }),
        )
        .await;
        let say = before["say"].as_str().unwrap();
        assert!(
            say.contains(&format!("note #{note} is about this file")),
            "{say}"
        );
        // Another file is nobody's: nothing is said.
        let other = post(
            &app,
            "/before",
            serde_json::json!({ "paths": [crag_core::paths::slash(repo.join("src/other.rs"))] }),
        )
        .await;
        assert_eq!(other["say"], "", "{other}");
    }

    /// Post `body` to `path`. A saved story with no refs line is given
    /// `refs: none`: these tests are about everything else a save does;
    /// the refs line's own are in `crag_core::refs` and the daemon's.
    async fn post(app: &Router, path: &str, mut body: serde_json::Value) -> serde_json::Value {
        if let Some(story) = body.get("story").and_then(|s| s.as_str()) {
            if path == "/save" && crag_core::refs::parse(story).is_err() {
                body["story"] = format!("{story}\nrefs: none").into();
            }
        }
        post_raw(app, path, body).await
    }

    async fn post_raw(app: &Router, path: &str, body: serde_json::Value) -> serde_json::Value {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn health_lists_exactly_the_calls_the_router_mounted() {
        let Bed { app, .. } = bed("health");
        let h = post(&app, "/save", serde_json::json!({"story": "x"})).await;
        assert!(h["ok"].as_bool().unwrap());

        let req = Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let calls: Vec<&str> = v["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap())
            .collect();
        assert_eq!(calls, vec!["save", "recall"]);
    }

    #[tokio::test]
    async fn a_panicking_handler_answers_500_and_the_next_request_is_served() {
        let Bed { app, .. } = bed("panic");
        let req = Request::builder()
            .method("POST")
            .uri("/test/panic")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "the daemon panicked serving /test/panic");

        let saved = post(&app, "/save", serde_json::json!({ "story": "after" })).await;
        assert_eq!(saved["ok"], true, "{saved}");
    }

    #[tokio::test]
    async fn save_needs_a_story_or_a_source_id_and_never_both() {
        let Bed { app, .. } = bed("save-shape");
        let neither = post(&app, "/save", serde_json::json!({ "checks": [] })).await;
        assert_eq!(neither["ok"], false, "{neither}");
        let both = post(
            &app,
            "/save",
            serde_json::json!({ "story": "x", "source_id": 1 }),
        )
        .await;
        assert_eq!(both["ok"], false, "{both}");
        let missing = post(&app, "/save", serde_json::json!({ "source_id": 999_999 })).await;
        assert_eq!(missing["ok"], false, "{missing}");
        assert!(missing["error"].as_str().unwrap().contains("999999"));
    }

    /// Save `story` as session `sid` would, with no refs line added.
    async fn save_as(app: &Router, sid: &str, body: serde_json::Value) -> serde_json::Value {
        let req = Request::builder()
            .method("POST")
            .uri("/save")
            .header("content-type", "application/json")
            .header(SESSION_HEADER, sid)
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn shown(db: &Path, sid: &str, notes: &[i64]) {
        let conn = rusqlite::Connection::open(db).unwrap();
        for n in notes {
            conn.execute(
                "INSERT INTO notes_shown (session_id, note_id, shown_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![sid, n, format!("2026-11-26T10:00:0{n}")],
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn a_story_without_a_refs_line_is_refused_naming_what_the_session_was_shown() {
        let Bed { app, db, .. } = bed("refs-missing");
        let a = post(
            &app,
            "/save",
            serde_json::json!({ "story": "LOAN_LEDGER.md ref 551203" }),
        )
        .await["source_id"]
            .as_i64()
            .unwrap();
        shown(&db, "s1", &[a]);
        let refused = save_as(
            &app,
            "s1",
            serde_json::json!({ "story": "LOAN_LEDGER.md moved; supersedes #1 in prose" }),
        )
        .await;
        assert_eq!(refused["ok"], false, "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains("no refs line"), "{error}");
        assert!(
            error.contains(&format!("This session was shown #{a}.")),
            "{error}"
        );
        let made_up = save_as(
            &app,
            "s1",
            serde_json::json!({ "story": "x\nrefs: see #999999" }),
        )
        .await;
        assert_eq!(made_up["ok"], false, "{made_up}");
        assert!(made_up["error"]
            .as_str()
            .unwrap()
            .contains("no note #999999"));
        let conn = rusqlite::Connection::open(&db).unwrap();
        let notes: i64 = conn
            .query_row("SELECT COUNT(*) FROM insights", [], |r| r.get(0))
            .unwrap();
        assert_eq!(notes, 1, "a refused save stores nothing");
        let attempts: Vec<String> = conn
            .prepare("SELECT outcome FROM save_attempts ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(attempts, ["none", "refused_no_line", "refused_bad_ref"]);
    }

    #[tokio::test]
    async fn a_refs_line_is_recorded_as_edges_and_supersedes_replaces() {
        let Bed { app, db, .. } = bed("refs-edges");
        let id = |v: serde_json::Value| v["source_id"].as_i64().unwrap();
        let old = id(post(
            &app,
            "/save",
            serde_json::json!({ "story": "the deadline is 3 Dec" }),
        )
        .await);
        let base = id(post(
            &app,
            "/save",
            serde_json::json!({ "story": "the loan exists" }),
        )
        .await);
        let new = save_as(
            &app,
            "s1",
            serde_json::json!({
                "story": format!("the deadline is 7 Dec\nrefs: supersedes #{old} · builds on #{base}"),
            }),
        )
        .await;
        assert_eq!(new["ok"], true, "{new}");
        assert_eq!(new["superseded"], old, "{new}");
        assert_eq!(
            new["refs"],
            serde_json::json!([
                { "relation": "supersedes", "id": old },
                { "relation": "builds_on", "id": base },
            ])
        );
        let new_id = id(new);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let (by, status): (Option<i64>, String) = conn
            .query_row(
                "SELECT superseded_by, status FROM insights WHERE id = ?1",
                [old],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((by, status.as_str()), (Some(new_id), "superseded"));
        let edges: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM note_refs WHERE note_id = ?1",
                [new_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edges, 2);
        // Words are not a relation: a prose "supersedes" under `refs: none`
        // replaces nothing.
        let prose = save_as(
            &app,
            "s1",
            serde_json::json!({ "story": format!("this supersedes #{base} in words\nrefs: none") }),
        )
        .await;
        assert_eq!(prose["ok"], true, "{prose}");
        assert!(prose["superseded"].is_null(), "{prose}");
        // An argument and the line that disagree are refused.
        let clash = save_as(
            &app,
            "s1",
            serde_json::json!({ "story": format!("y\nrefs: supersedes #{base}"), "supersedes": new_id }),
        )
        .await;
        assert_eq!(clash["ok"], false, "{clash}");
    }

    #[tokio::test]
    async fn refs_none_after_being_shown_notes_is_said_back_with_all_of_them() {
        let Bed { app, db, .. } = bed("refs-none");
        let id = |v: serde_json::Value| v["source_id"].as_i64().unwrap();
        let loan = id(post(
            &app,
            "/save",
            serde_json::json!({ "story": "LOAN_LEDGER.md says ref 551203" }),
        )
        .await);
        let other = id(post(
            &app,
            "/save",
            serde_json::json!({ "story": "the CRM uses PORT_8080_X" }),
        )
        .await);
        shown(&db, "s1", &[loan, other]);
        let saved = save_as(
            &app,
            "s1",
            serde_json::json!({ "story": "LOAN_LEDGER.md now says ref 551204\nrefs: none" }),
        )
        .await;
        assert_eq!(saved["ok"], true, "{saved}");
        // crag does not judge which shown note is related: it says them all.
        assert_eq!(
            saved["unreferenced"],
            serde_json::json!([other, loan]),
            "{saved}"
        );
    }

    /// Call `path` from folder `cwd` as the MCP bridge does: no session.
    async fn from_folder(
        app: &Router,
        path: &str,
        cwd: &str,
        body: serde_json::Value,
    ) -> serde_json::Value {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .header(CWD_HEADER, cwd)
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn what_a_recall_showed_in_a_folder_is_what_a_save_from_it_is_checked_against() {
        let Bed { app, .. } = bed("refs-folder");
        let id = |v: serde_json::Value| v["source_id"].as_i64().unwrap();
        let loan = id(post(
            &app,
            "/save",
            serde_json::json!({ "story": "LOAN_LEDGER.md says ref 551203" }),
        )
        .await);
        let other = id(post(
            &app,
            "/save",
            serde_json::json!({ "story": "the CRM uses PORT_8080_X" }),
        )
        .await);
        let found = from_folder(
            &app,
            "/recall",
            "D:/w/crag",
            serde_json::json!({ "query": "LOAN_LEDGER.md" }),
        )
        .await;
        assert!(
            found["hits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["id"] == loan),
            "{found}"
        );
        // Below the folder the recall was made from counts too.
        let missing = from_folder(
            &app,
            "/save",
            "D:/w/crag/src",
            serde_json::json!({ "story": "LOAN_LEDGER.md moved" }),
        )
        .await;
        assert_eq!(missing["ok"], false, "{missing}");
        assert!(
            missing["error"]
                .as_str()
                .unwrap()
                .contains(&format!("#{loan}")),
            "{missing}"
        );
        let none = from_folder(
            &app,
            "/save",
            "D:/w/crag/src",
            serde_json::json!({ "story": "LOAN_LEDGER.md now says ref 551204\nrefs: none" }),
        )
        .await;
        assert_eq!(none["unreferenced"], serde_json::json!([loan]), "{none}");
        let guessed = from_folder(
            &app,
            "/save",
            "D:/w/crag",
            serde_json::json!({ "story": format!("x\nrefs: see #{loan}, #{other}") }),
        )
        .await;
        assert_eq!(guessed["unshown"], serde_json::json!([other]), "{guessed}");
        // Opening a note whole shows it.
        from_folder(
            &app,
            "/recall",
            "D:/w/crag",
            serde_json::json!({ "source_id": other }),
        )
        .await;
        let seen = from_folder(
            &app,
            "/save",
            "D:/w/crag",
            serde_json::json!({ "story": format!("y\nrefs: see #{other}") }),
        )
        .await;
        assert_eq!(seen["unshown"], serde_json::json!([]), "{seen}");
        // A note saved here, and a note a later line named, count as shown.
        let mine = seen["source_id"].as_i64().unwrap();
        let cites_mine = from_folder(
            &app,
            "/save",
            "D:/w/crag",
            serde_json::json!({ "story": format!("z
refs: builds on #{mine}") }),
        )
        .await;
        assert_eq!(cites_mine["unshown"], serde_json::json!([]), "{cites_mine}");
    }

    #[tokio::test]
    async fn a_daemon_starting_gives_earlier_messages_the_author_their_records_say() {
        let Bed { app, db, .. } = bed("settle");
        for text in [
            "fix the recap",
            "<task-notification>done</task-notification>",
            "never written",
        ] {
            post(
                &app,
                "/observe",
                serde_json::json!({"folder": "D:/w", "seen": "message", "text": text,
                                   "harness": "claude-code", "session_id": "s1"}),
            )
            .await;
        }
        let home = std::env::temp_dir().join(format!("crag-settle-home-{}", std::process::id()));
        let dir = home.join(".claude/projects/w");
        std::fs::create_dir_all(&dir).unwrap();
        let lines = [
            serde_json::json!({"type":"user","sessionId":"s1","promptId":"p1","timestamp":"2026-12-20T10:00:00Z",
                               "origin":{"kind":"human"},"message":{"content":"fix the recap"}}),
            serde_json::json!({"type":"user","sessionId":"s1","promptId":"p2","timestamp":"2026-12-20T10:01:00Z",
                               "origin":{"kind":"task-notification"},
                               "message":{"content":"<task-notification>done</task-notification>"}}),
        ];
        std::fs::write(
            dir.join("s1.jsonl"),
            lines.map(|l| l.to_string()).join("\n"),
        )
        .unwrap();
        let engine = engine(db.clone(), None, Load::new(Limits::default())).unwrap();
        settle_authors(engine, home).await;
        let conn = rusqlite::Connection::open(&db).unwrap();
        let by: Vec<Option<String>> = conn
            .prepare("SELECT said_by FROM observations WHERE seen = 'message' ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            by,
            vec![
                Some("operator".to_string()),
                Some("task-notification".to_string()),
                None
            ]
        );
        let _ = app;
    }

    #[tokio::test]
    async fn a_turns_end_gives_its_prompt_the_author_codex_wrote_after_the_hook() {
        let Bed { app, db, .. } = bed("authors");
        // Codex runs its prompt hook before it writes the turn: the prompt
        // is recorded with no author.
        let resp = post(
            &app,
            "/observe",
            serde_json::json!({
                "folder": "D:/w", "seen": "message", "text": "reset its password",
                "harness": "codex", "session_id": "s1"
            }),
        )
        .await;
        assert_eq!(resp["ok"], true, "{resp}");
        // By the turn's end the rollout holds it.
        let dir = std::env::temp_dir().join(format!("crag-authors-route-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rollout = dir.join("rollout.jsonl");
        let lines = [
            serde_json::json!({"type":"session_meta","payload":{"id":"s1"}}),
            serde_json::json!({"type":"response_item","timestamp":"2026-12-20T10:00:00Z","payload":{
                "type":"message","role":"user",
                "content":[{"type":"input_text","text":"# AGENTS.md"},{"type":"input_text","text":"reset its password"}],
                "internal_chat_message_metadata_passthrough":{"turn_id":"t1",
                    "content_item_metadata":[{"provenance":{"type":"agents_md"}},{"provenance":{"type":"user"}}]}}}),
        ];
        std::fs::write(&rollout, lines.map(|l| l.to_string()).join("\n")).unwrap();
        let resp = post(
            &app,
            "/authors",
            serde_json::json!({
                "harness": "codex", "session_id": "s1",
                "transcript_path": crag_core::paths::slash(&rollout)
            }),
        )
        .await;
        assert_eq!(resp["recorded"], true, "{resp}");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let mut said_by: Option<String> = None;
        for _ in 0..50 {
            said_by = conn
                .query_row(
                    "SELECT said_by FROM observations WHERE seen = 'message'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if said_by.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(said_by.as_deref(), Some(crag_core::observe::OPERATOR));
        // A harness that records no author is answered without reading.
        let resp = post(
            &app,
            "/authors",
            serde_json::json!({"harness": "gemini-cli", "session_id": "s1", "transcript_path": "x"}),
        )
        .await;
        assert_eq!(resp["recorded"], false, "{resp}");
    }

    #[tokio::test]
    async fn observe_appends_to_the_stream_under_the_daemons_writer() {
        let Bed { app, db, .. } = bed("observe");
        let resp = post(
            &app,
            "/observe",
            serde_json::json!({
                "folder": "D:/w/notes", "seen": "message", "text": "the deadline is 7 Dec",
                "harness": "claude-code", "session_id": "s"
            }),
        )
        .await;
        assert_eq!(resp["ok"], true, "{resp}");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let got = crag_core::observe::recent(&conn, "D:/w/notes", 5).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "the deadline is 7 Dec");
    }

    /// One ledger served as [`serve`] does, with [`embed::Hashed`] for a model,
    /// and the engine behind it.
    fn served(tag: &str) -> (Router, App) {
        let dir = std::env::temp_dir().join(format!("crag-daemon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = engine(dir.join("engine.db"), None, Load::new(Limits::default())).unwrap();
        let embed = EmbedEngine::new(vec![Box::new(embed::Hashed)]).unwrap();
        attach(&engine, embed).unwrap();
        (router(Registry::single(engine.clone())), engine)
    }

    #[tokio::test]
    async fn a_tool_call_leaves_the_upkeep_asleep_and_what_is_said_or_saved_wakes_it() {
        let (app, engine) = served("upkeep-wakes");
        let woken = || async {
            let wait = std::time::Duration::from_millis(50);
            tokio::time::timeout(wait, engine.work.notified())
                .await
                .is_ok()
        };
        let seen = |seen: &str| {
            serde_json::json!({"folder": "D:/w", "seen": seen, "tool": "Bash", "text": "the build passed",
                               "harness": "claude-code", "session_id": "s"})
        };
        assert_eq!(post(&app, "/observe", seen("tool")).await["ok"], true);
        assert!(!woken().await, "a tool call leaves nothing to embed");
        for said in ["message", "reply"] {
            assert_eq!(post(&app, "/observe", seen(said)).await["ok"], true);
            assert!(woken().await, "a {said} is embedded as a passage");
        }
        let saved = post(
            &app,
            "/save",
            serde_json::json!({"story": "The build runs on the rented machine since the move."}),
        )
        .await;
        assert_eq!(saved["ok"], true, "{saved}");
        assert!(woken().await, "a save the model was too slow for");
        let named = post_raw(
            &app,
            "/save",
            serde_json::json!({"note": saved["source_id"], "headline": "The build moved in May"}),
        )
        .await;
        assert_eq!(named["ok"], true, "{named}");
        assert!(woken().await, "a new headline's sentences");
    }

    #[tokio::test]
    async fn the_indexes_a_search_reads_are_built_while_the_daemon_answers() {
        let (app, engine) = served("late-indexes");
        let built = |c: &rusqlite::Connection| -> i64 {
            c.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index'
                  AND name IN ('idx_passages_project', 'idx_source_embeddings_model')",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        // Another program holds the ledger, so the build has to wait: longer
        // than one over a large ledger takes.
        let other = rusqlite::Connection::open(&engine.db).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let upkeep = tokio::spawn(maintain(engine.clone()));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let asked = std::time::Instant::now();
        let req = Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(asked.elapsed() < std::time::Duration::from_secs(1));
        let found = post(&app, "/recall", serde_json::json!({"query": "anything"})).await;
        assert_eq!(found["ok"], true, "{found}");
        assert_eq!(built(&other), 0, "the build is still waiting");
        other.execute_batch("COMMIT").unwrap();
        for _ in 0..100 {
            if built(&other) == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(built(&other), 2);
        upkeep.abort();
    }

    #[tokio::test]
    async fn touch_records_the_call_and_the_working_set_under_the_daemons_writer() {
        let Bed { app, db, .. } = bed("touch");
        let resp = post(
            &app,
            "/touch",
            serde_json::json!({
                "session_id": "s",
                "call": { "project": "crag", "tool": "Edit", "subject": "src/a.rs" },
                "touched": [
                    { "project": "crag", "path": "src/a.rs", "tool": "Edit" },
                    { "project": null, "path": "", "tool": "Edit" }
                ]
            }),
        )
        .await;
        assert_eq!(resp["ok"], true, "{resp}");

        let conn = rusqlite::Connection::open(&db).unwrap();
        let calls = crag_core::read::tool_log::calls_of(&conn, "crag", "s").unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool, "Edit");
        let rows: Vec<(Option<String>, String)> = conn
            .prepare("SELECT project, path FROM working_set WHERE session_id = 's' ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![(Some("crag".to_string()), "src/a.rs".to_string())],
            "a touched path with no project is not stored"
        );
    }

    /// A project's root, the way a real device learns one: a session was once
    /// seen standing in it. `DeviceRoots::resolve` reads exactly this table.
    fn register_project(db: &Path, project: &str, root: &Path) {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute(
            "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
             VALUES (?1, ?2, ?3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            rusqlite::params![
                format!("s-{project}"),
                project,
                root.to_string_lossy().replace('\\', "/")
            ],
        )
        .unwrap();
    }

    /// The whole path on real content: note `CRAG_COVERAGE_NOTE` (default
    /// 5108, a long handoff) of the ledger copy at `CRAG_COVERAGE_DB` is
    /// listed, every statement is answered `uncheckable` ("dry run"), and the
    /// coverage is printed. Run on a COPY only: it writes.
    ///
    /// `CRAG_COVERAGE_DB=<copy> cargo test -p crag a_real_note -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs a copy of a real ledger in CRAG_COVERAGE_DB"]
    async fn a_real_note_is_proposed_end_to_end_on_a_ledger_copy() {
        let db = PathBuf::from(std::env::var("CRAG_COVERAGE_DB").expect("CRAG_COVERAGE_DB"));
        let note: i64 = std::env::var("CRAG_COVERAGE_NOTE")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(5108);
        let app = build(db.clone(), None).unwrap();
        let live_before = live_checks(&db, note);

        let listed = post(&app, "/propose", serde_json::json!({ "source_id": note })).await;
        assert_eq!(listed["ok"], true, "{listed}");
        assert!(
            listed.get("coverage").is_none(),
            "already proposed: {listed}"
        );
        let sections = listed["sections"].as_array().unwrap();
        let owed: usize = sections
            .iter()
            .map(|s| s["statements"].as_array().unwrap().len())
            .sum();
        println!(
            "note #{note}: {}, {} owed to the agent",
            crag_core::words::plural(sections.len(), "section"),
            crag_core::words::plural(owed, "statement")
        );

        let mut last = serde_json::Value::Null;
        for s in sections {
            let verdicts: Vec<serde_json::Value> = (0..s["statements"].as_array().unwrap().len())
                .map(|i| serde_json::json!({ "statement": i, "reason": "uncheckable", "why": "dry run" }))
                .collect();
            let r = post(
                &app,
                "/propose",
                serde_json::json!({ "source_id": note, "section": s["hash"], "verdicts": verdicts }),
            )
            .await;
            assert_eq!(r["ok"], true, "{r}");
            last = r["coverage"].clone();
        }
        println!("coverage after the last section: {last}");
        assert_eq!(last["statements_owed"].as_u64(), Some(owed as u64));
        assert_eq!(last["statements_answered"], last["statements_owed"]);
        assert_eq!(last["uncheckable"].as_u64(), Some(owed as u64));

        let again = post(&app, "/propose", serde_json::json!({ "source_id": note })).await;
        assert_eq!(again["coverage"], last, "{again}");
        assert!(again["sections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["needs_extraction"] == false));
        // Proposing a story retires nothing it never placed on a line.
        let live = live_checks(&db, note);
        println!("live checks on #{note}: {live_before} before, {live} after");
        assert_eq!(live, live_before);
    }

    fn live_checks(db: &Path, note: i64) -> i64 {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM checks WHERE insight_id = ?1 AND retired_at IS NULL",
                [note],
                |r| r.get(0),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn a_save_naming_no_project_is_scoped_to_where_the_caller_stands() {
        let Bed { app, db, .. } = bed("cwd-scope");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        register_project(&db, "widget", &repo);

        let post_from = |cwd: String| {
            let app = app.clone();
            async move {
                let req = Request::builder()
                    .method("POST")
                    .uri("/save")
                    .header("content-type", "application/json")
                    .header(CWD_HEADER, cwd)
                    .body(Body::from(
                        serde_json::json!({ "story": "a note saved from inside the repo\nrefs: none" })
                            .to_string(),
                    ))
                    .unwrap();
                let resp = app.oneshot(req).await.unwrap();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let inside = post_from(repo.join("src").to_string_lossy().into_owned()).await;
        // Not a repository, and not a workspace directory above one either:
        // a plain folder, which is a project of its own, named after it.
        let elsewhere =
            std::env::temp_dir().join(format!("crag-cwd-elsewhere-{}", std::process::id()));
        std::fs::create_dir_all(&elsewhere).unwrap();
        let outside = post_from(elsewhere.to_string_lossy().into_owned()).await;

        let conn = rusqlite::Connection::open(&db).unwrap();
        let project = |id: &serde_json::Value| -> Option<String> {
            conn.query_row(
                "SELECT project FROM insights WHERE id = ?1",
                [id.as_i64().unwrap()],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            project(&inside["source_id"]).as_deref(),
            Some("widget"),
            "{inside}"
        );
        assert_eq!(
            project(&outside["source_id"]),
            Some(format!("crag-cwd-elsewhere-{}", std::process::id())),
            "{outside}"
        );
    }

    #[test]
    fn a_declared_value_is_trimmed_bounded_and_header_safe() {
        assert_eq!(sanitise_provenance("  codex \t").as_deref(), Some("codex"));
        assert_eq!(sanitise_provenance("   "), None);
        assert_eq!(
            sanitise_provenance(&"y".repeat(300)).map(|v| v.len()),
            Some(PROVENANCE_MAX_CHARS)
        );
        assert_eq!(
            sanitise_provenance("\u{e9}diteur").as_deref(),
            Some("?diteur")
        );
    }

    /// A router over a fresh ledger whose recall fuses a model-free stand-in
    /// embedder ([`embed::Hashed`]) with full-text — the daemon's own wiring,
    /// without loading ONNX.
    fn semantic_bed(tag: &str) -> (Router, PathBuf) {
        let dir = std::env::temp_dir().join(format!("crag-daemon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let app = build_with(db.clone(), None, Semantic::new(Box::new(embed::Hashed))).unwrap();
        (app, db)
    }

    /// `/save` from `folder`.
    async fn save_in(app: &Router, folder: &Path, body: serde_json::Value) -> serde_json::Value {
        let req = Request::builder()
            .method("POST")
            .uri("/save")
            .header("content-type", "application/json")
            .header(CWD_HEADER, folder.to_string_lossy().as_ref())
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn a_structured_save_declares_every_close_note_and_files_git_can_follow() {
        let (app, db) = semantic_bed("structured-save");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/a.rs"), "fn a() {}\n").unwrap();
        git_in(&repo, &["init", "-q"]);
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "a"]);
        let save = |body| save_in(&app, &repo, body);

        // The schema is refused when broken: a refs line in the story, a
        // relation that is not one of the four.
        let story = "the coffee ratio is one tablespoon per six ounces of water";
        let r = save(
            serde_json::json!({ "story": format!("{story}\nrefs: none"), "headline": "h", "subject": "t.s2", "refs": [], "files": [] }),
        )
        .await;
        assert!(r["error"].as_str().unwrap().contains("refs line"), "{r}");
        let r = save(serde_json::json!({ "story": story, "headline": "h", "subject": "t.s3", "refs": [{"note": 1, "rel": "supersedes"}], "files": [] })).await;
        assert!(
            r["error"].as_str().unwrap().contains("not a relation"),
            "{r}"
        );
        // A file git cannot follow is refused; one it can is recorded.
        let r =
            save(serde_json::json!({ "story": story, "headline": "h", "subject": "t.s4", "refs": [], "files": ["src/nope.rs"] })).await;
        assert!(
            r["error"]
                .as_str()
                .unwrap()
                .contains("no file of a git repository"),
            "{r}"
        );
        let old =
            save(serde_json::json!({ "story": story, "headline": "h", "subject": "t.s5", "refs": [], "files": ["src/a.rs"] })).await;
        assert_eq!(old["ok"], true, "{old}");
        let old = old["source_id"].as_i64().unwrap();

        // Declared, it is saved, and the old value is quoted under it.
        let r = save(serde_json::json!({ "story": "the coffee ratio is now eight ounces per tablespoon of water", "headline": "h", "subject": "t.s6", "refs": [{"note": old, "rel": "replaces"}], "files": [] })).await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["superseded"], old, "{r}");
        // unrelated is recorded and never delivered as a relation.
        let third = "the coffee ratio for cold brew is one tablespoon per eight ounces of water";
        let new = r["source_id"].as_i64().unwrap();
        let r = save(serde_json::json!({ "story": third, "headline": "h", "subject": "t.s7", "refs": [{"note": new, "rel": "unrelated"}], "files": [] })).await;
        assert_eq!(r["ok"], true, "{r}");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let declared: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM note_refs WHERE declared_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(declared, 2);
        assert!(crag_core::later::later(&conn, new, 5).unwrap().is_empty());
        // A rebuild derives text edges again and keeps declared ones.
        crag_core::later::rebuild_edges(&conn).unwrap();
        let after: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM note_refs WHERE declared_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(after, 2);
    }

    #[tokio::test]
    async fn refs_declared_on_a_note_that_exists_replace_the_old_one_and_keep_its_words() {
        let (app, db) = semantic_bed("declare-on");
        let repo = db.parent().unwrap().to_path_buf();
        git_in(&repo, &["init", "-q"]);
        let save = |body| save_in(&app, &repo, body);
        let id = |r: &serde_json::Value| r["source_id"].as_i64().unwrap();
        let old = id(&save(
            serde_json::json!({ "story": "the deadline is 3 Dec", "headline": "h", "subject": "t.s8", "refs": [], "files": [] }),
        )
        .await);
        let new = id(&save(
            serde_json::json!({ "story": "the deadline is 7 Dec", "headline": "h", "subject": "t.s9", "refs": [], "files": [] }),
        )
        .await);
        // Story and files are refused alongside a note; a note must exist.
        let r = save(serde_json::json!({ "note": new, "story": "x", "headline": "h", "subject": "t.s10", "refs": [] }))
            .await;
        assert_eq!(r["ok"], false, "{r}");
        let r =
            save(serde_json::json!({ "note": 9999, "headline": "h", "subject": "t.s11", "refs": [{"note": old, "rel": "replaces"}] }))
                .await;
        assert!(
            r["error"].as_str().unwrap().contains("no note #9999"),
            "{r}"
        );
        let r =
            save(serde_json::json!({ "note": new, "headline": "h", "subject": "t.s12", "refs": [{"note": old, "rel": "replaces"}] }))
                .await;
        assert_eq!(r["ok"], true, "{r}");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let (by, status): (Option<i64>, String) = conn
            .query_row(
                "SELECT superseded_by, status FROM insights WHERE id = ?1",
                [old],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((by, status.as_str()), (Some(new), "superseded"));
        let said = crag_core::later::earlier(&conn, new, 5, 200, None).unwrap();
        assert_eq!(said.len(), 1);
        assert!(said[0].story.contains("3 Dec"), "{said:?}");
    }

    #[tokio::test]
    async fn a_hit_delivers_the_fragment_that_carries_the_query_not_how_the_note_opens() {
        let Bed { app, .. } = bed("hit-fragment");
        let opening =
            "The render batch ran on the rented instance with the usual graph and prompts. "
                .repeat(6);
        let story = format!(
            "{opening}Then the operator approved the wide hallway blend and rejected the stock blend. {opening}"
        );
        let saved = post_raw(
            &app,
            "/save",
            serde_json::json!({ "story": story, "headline": "h", "subject": "t.s13", "refs": [], "files": [] }),
        )
        .await;
        assert_eq!(saved["ok"], true, "{saved}");
        let r = post_raw(
            &app,
            "/recall",
            serde_json::json!({ "query": "operator approved hallway blend rejected stock" }),
        )
        .await;
        let shown = r["hits"][0]["story"].as_str().unwrap();
        assert!(shown.contains("approved the wide hallway blend"), "{shown}");
        assert!(shown.starts_with("..."), "{shown}");
        assert!(shown.chars().count() <= 330, "{}", shown.chars().count());
    }

    #[tokio::test]
    async fn a_save_without_a_headline_is_refused_and_one_with_it_is_delivered_first() {
        let Bed { app, .. } = bed("headline");
        let story = "The render batch ran on the rented instance. Then the operator approved the wide hallway blend and rejected the stock blend.";
        let r = post_raw(
            &app,
            "/save",
            serde_json::json!({ "story": story, "refs": [], "files": [] }),
        )
        .await;
        assert!(
            r["error"].as_str().unwrap().contains("headline is missing"),
            "{r}"
        );
        let long = "x".repeat(201);
        let r = post_raw(
            &app,
            "/save",
            serde_json::json!({ "story": story, "headline": long, "subject": "render.hallway-blend", "refs": [], "files": [] }),
        )
        .await;
        assert!(
            r["error"].as_str().unwrap().contains("201 characters"),
            "{r}"
        );
        let r = post_raw(&app, "/save", serde_json::json!({
            "story": story, "headline": "Operator approved the wide hallway blend, rejected the stock blend",
            "subject": "render.hallway-blend", "refs": [], "files": []
        })).await;
        assert_eq!(r["ok"], true, "{r}");
        let hit = post_raw(
            &app,
            "/recall",
            serde_json::json!({ "query": "hallway blend" }),
        )
        .await;
        assert_eq!(
            hit["hits"][0]["headline"],
            "Operator approved the wide hallway blend, rejected the stock blend"
        );
        let text = crag_core::text::recall_hits(&hit);
        assert!(
            text.contains("headline: Operator approved the wide hallway blend"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_file_another_session_edited_before_saving_delivers_that_note() {
        let Bed { app, db, .. } = bed("after");
        let saved = post_raw(
            &app,
            "/save",
            serde_json::json!({
                "story": "The replay harness is run against a copy of the ledger.",
                "headline": "replay runs on a copy", "subject": "crag.replay-harness"
            }),
        )
        .await;
        let id = saved["source_id"].as_i64().unwrap();
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute(
                "INSERT INTO working_set (session_id, project, path, tool, touched_at)
                 VALUES ('w', 'crag', 'bench/replay.py', 'Edit', ?1)",
                [crag_core::store::stamp::utc_iso_seconds_ago(60)],
            )
            .unwrap();
        }
        let r = post_raw(
            &app,
            "/edited",
            serde_json::json!({ "session_id": "w", "note": id }),
        )
        .await;
        assert_eq!(r["files"], 1, "{r}");
        let after = |session: &str, path: &str| {
            post_raw(
                &app,
                "/after",
                serde_json::json!({
                    "session_id": session,
                    "touched": [{ "project": "crag", "path": path, "tool": "Read" }]
                }),
            )
        };
        assert_eq!(after("s", "bench/replay.py").await["hit"]["id"], id);
        assert!(after("s", "src/other.rs").await["hit"].is_null());
        // The session that saved it already knows it.
        assert!(after("w", "bench/replay.py").await["hit"].is_null());
    }

    #[tokio::test]
    async fn an_old_note_is_given_a_headline_and_subject_and_answers_by_them() {
        let Bed { app, .. } = bed("declare-subject");
        let save = |body: serde_json::Value| post_raw(&app, "/save", body);
        // A note saved before headlines and subjects existed.
        let old = {
            let r = save(
                serde_json::json!({ "story": "The API listens on port 9131 behind the proxy.
refs: none" }),
            )
            .await;
            r["source_id"].as_i64().unwrap_or_else(|| panic!("{r}"))
        };
        let r = save(serde_json::json!({
            "note": old, "headline": "API port is 9131", "subject": "Deploy.Port"
        }))
        .await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["subject"], "deploy.port", "{r}");
        let bad = save(serde_json::json!({ "note": old, "subject": "has spaces" })).await;
        assert!(bad["error"].is_string(), "{bad}");
        let new = save(serde_json::json!({
            "story": "The API moved to port 9240 with the new proxy.",
            "headline": "API port is 9240", "subject": "deploy.port"
        }))
        .await["source_id"]
            .as_i64()
            .unwrap();
        let hit = post_raw(
            &app,
            "/recall",
            serde_json::json!({ "query": "port 9131 proxy" }),
        )
        .await;
        assert_eq!(hit["hits"][0]["id"], new, "{hit}");
        assert_eq!(hit["hits"][0]["stood_in_for"], old, "{hit}");
    }

    #[tokio::test]
    async fn the_newest_note_of_a_subject_is_delivered_with_the_older_said_under_it() {
        let Bed { app, .. } = bed("subject");
        let save = |body: serde_json::Value| post_raw(&app, "/save", body);
        let r = save(
            serde_json::json!({ "story": "x", "headline": "h", "subject": "no spaces allowed" }),
        )
        .await;
        assert!(r["error"].as_str().unwrap().contains("subject has"), "{r}");
        // The agent writes about its own note only: no refs, no files.
        let old = save(serde_json::json!({
            "story": "The user wears a smartwatch every day to track sleep.",
            "headline": "wears a smartwatch", "subject": "User.Wearable_Device"
        }))
        .await;
        assert_eq!(old["ok"], true, "{old}");
        let old = old["source_id"].as_i64().unwrap();
        let new = save(serde_json::json!({
            "story": "Apprenticing as a carpenter, the ring tracker sits on the shelf.",
            "headline": "wears a ring tracker now", "subject": "user.wearable_device"
        }))
        .await;
        assert_eq!(new["ok"], true, "{new}");
        let new = new["source_id"].as_i64().unwrap();
        // A query that only finds the old note is answered with the new one,
        // the old one said under it.
        let hit = post_raw(
            &app,
            "/recall",
            serde_json::json!({ "query": "smartwatch sleep" }),
        )
        .await;
        let first = &hit["hits"][0];
        assert_eq!(first["id"], new, "{hit}");
        assert_eq!(first["stood_in_for"], old, "{first}");
        assert_eq!(first["earlier_on_subject"][0]["id"], old, "{first}");
        assert!(
            !hit["hits"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["id"] == old),
            "the old note is not shown beside the new one: {hit}"
        );
        let text = crag_core::text::recall_hits(&hit);
        assert!(
            text.contains("subject user.wearable_device: current, shown for"),
            "{text}"
        );
        assert!(
            text.contains(&format!("earlier on this subject: #{old} (")),
            "{text}"
        );
    }

    #[tokio::test]
    async fn recall_without_a_model_says_it_ranked_by_words_alone() {
        let Bed { app, .. } = bed("ranking-fts");
        post(
            &app,
            "/save",
            serde_json::json!({"story": "the daemon binds loopback"}),
        )
        .await;
        let r = post(
            &app,
            "/recall",
            serde_json::json!({"query": "daemon loopback"}),
        )
        .await;
        assert_eq!(r["ranking"], "words", "{r}");
        assert_eq!(r["hits"].as_array().unwrap().len(), 1, "{r}");
    }

    fn logged_hit(id: i64, similarity: Option<f32>) -> crag_core::recall::Hit {
        crag_core::recall::Hit {
            id,
            project: None,
            note_type: "decision".into(),
            content: String::new(),
            tags: None,
            score: 1.0,
            matched: 1,
            terms: 1,
            labelled: false,
            similarity,
            fused: None,
            dated: false,
            superseded_by_newer: None,
            created_at: None,
        }
    }

    #[test]
    fn the_recall_log_line_names_the_query_scope_ranking_hits_floor_and_drops() {
        let r = embed::Recalled {
            hits: vec![logged_hit(5298, Some(0.71234)), logged_hit(12, None)],
            ranking: embed::Ranking::FtsEmbed,
            floor: Some(0.55),
            dropped: 3,
        };
        assert_eq!(
            recall_log_line(
                "where did we \"leave\" off
with the hooks and the daemon",
                &crag_core::Scope::within(["crag", "infra"]),
                &r,
                412
            ),
            concat!(
                "recall \"where did we 'leave' off with the hooks \" scope=crag,infra ",
                "ranking=fts+embed top=[5298:0.712, 12:-] floor=0.550 dropped=3 ms=412"
            )
        );
        let fts = embed::Recalled {
            hits: Vec::new(),
            ranking: embed::Ranking::Fts,
            floor: None,
            dropped: 0,
        };
        assert_eq!(
            recall_log_line("q", &crag_core::Scope::All, &fts, 7),
            "recall \"q\" scope=- ranking=fts top=[] floor=- dropped=0 ms=7"
        );
    }

    #[tokio::test]
    async fn a_saved_note_is_embedded_at_once_and_recalled_by_both_rankings() {
        let (app, db) = semantic_bed("ranking-embed");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({"story": "the daemon binds loopback port 8786", "tags": "network"}),
        )
        .await;
        let id = saved["source_id"].as_i64().unwrap();
        post(
            &app,
            "/save",
            serde_json::json!({"story": "recall fuses two rankings"}),
        )
        .await;
        let stored: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM source_embeddings WHERE source_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, 1, "the vector is written with the note");

        let r = post(
            &app,
            "/recall",
            serde_json::json!({"query": "which port does the daemon bind"}),
        )
        .await;
        assert_eq!(r["ranking"], "words+meaning", "{r}");
        assert_eq!(r["hits"][0]["id"].as_i64(), Some(id), "{r}");
        assert!(
            r["hits"][0]["relevance"]["similarity"].as_f64().unwrap() > 0.0,
            "{r}"
        );
    }

    async fn post_to(
        app: &Router,
        ledger: &str,
        path: &str,
        body: serde_json::Value,
    ) -> serde_json::Value {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .header(LEDGER_HEADER, ledger)
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn named_ledgers_are_separate_memories_on_one_engine_and_rank_by_meaning() {
        let dir = std::env::temp_dir().join(format!("crag-daemon-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let app = build_many(
            dir.join("own.db"),
            dir.join("ledgers"),
            Box::new(embed::Hashed),
        )
        .unwrap();
        let note = |story: &str| {
            serde_json::json!({
                "story": story, "headline": story, "subject": "user.kettle",
                "refs": [], "files": [], "project": "p"
            })
        };
        let a = post_to(&app, "alice", "/save", note("alice bought a red kettle")).await;
        let b = post_to(&app, "bob", "/save", note("bob bought a blue kettle")).await;
        assert_eq!(a["ok"], true, "{a}");
        assert_eq!(b["ok"], true, "{b}");
        // Each ledger is its own file; ids start at 1 in both.
        assert!(dir.join("ledgers").join("alice.db").exists());
        assert!(dir.join("ledgers").join("bob.db").exists());

        let q =
            serde_json::json!({"query": "what kettle did they buy", "projects": ["p"], "limit": 5});
        let ra = post_to(&app, "alice", "/recall", q.clone()).await;
        assert_eq!(ra["ranking"], "words+meaning", "{ra}");
        assert!(ra["degraded"].is_null(), "{ra}");
        let hits: Vec<String> = ra["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["headline"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(
            hits,
            vec!["alice bought a red kettle".to_string()],
            "only alice's memory: {ra}"
        );

        // A bad name is refused, never turned into a path.
        let bad = post_to(&app, "../etc", "/recall", q.clone()).await;
        assert_eq!(bad["ok"], false, "{bad}");

        // Closing releases the ledger; the next call opens it again, notes intact.
        let closed = post_to(&app, "bob", "/close", serde_json::json!({})).await;
        assert_eq!(closed["closed"], true, "{closed}");
        let rb = post_to(&app, "bob", "/recall", q).await;
        assert_eq!(
            rb["hits"][0]["headline"], "bob bought a blue kettle",
            "{rb}"
        );
        assert_eq!(rb["ranking"], "words+meaning", "{rb}");
    }

    #[tokio::test]
    async fn a_nonsense_recall_returns_nothing() {
        let (app, _) = semantic_bed("ranking-nonsense");
        post(
            &app,
            "/save",
            serde_json::json!({"story": "the daemon binds loopback port 8786"}),
        )
        .await;
        let r = post(
            &app,
            "/recall",
            serde_json::json!({"query": "xqzv plorth wimble"}),
        )
        .await;
        assert_eq!(r["ranking"], "words+meaning", "{r}");
        assert!(r["hits"].as_array().unwrap().is_empty(), "{r}");
    }

    #[tokio::test]
    async fn one_recall_spans_every_project_and_ranks_the_callers_first() {
        let Bed { app, .. } = bed("recall-scope");
        let mut saved = Vec::new();
        for (project, story) in [
            (Some("crag"), "crag: the daemon binds loopback port 8786"),
            (
                Some("infra"),
                "infra: the daemon binds loopback behind the VPS firewall",
            ),
            (
                Some("leyoda"),
                "leyoda: the daemon binds loopback in docker",
            ),
            (
                None,
                "everywhere: a daemon binds loopback only, never 0.0.0.0",
            ),
        ] {
            let r = post(
                &app,
                "/save",
                serde_json::json!({ "story": story, "project": project }),
            )
            .await;
            saved.push((project, r["source_id"].as_i64().unwrap()));
        }
        let ids = |r: &serde_json::Value| -> Vec<i64> {
            r["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["id"].as_i64().unwrap())
                .collect()
        };
        let of = |p: Option<&str>| saved.iter().find(|(q, _)| *q == p).unwrap().1;

        // Two projects in one call: both, and the project-less note, ranked
        // above the third project's, which is still found. One ranking, one
        // `elapsed_ms`.
        let r = post(
            &app,
            "/recall",
            serde_json::json!({ "query": "daemon binds loopback", "projects": ["crag", "infra"] }),
        )
        .await;
        let got = ids(&r);
        assert!(got.contains(&of(Some("crag"))), "{r}");
        assert!(got.contains(&of(Some("infra"))), "{r}");
        assert!(got.contains(&of(None)), "{r}");
        assert_eq!(got.last(), Some(&of(Some("leyoda"))), "{r}");
        assert_eq!(r["projects"], serde_json::json!(["crag", "infra"]), "{r}");
        assert!(
            r["project"].is_null(),
            "several projects name no single one: {r}"
        );
        assert!(r["elapsed_ms"].is_number(), "{r}");

        // `projects` outranks `project`; blanks are dropped; one name is
        // still reported as `project`.
        let r = post(
            &app,
            "/recall",
            serde_json::json!({ "query": "daemon binds loopback", "project": "leyoda",
                                "projects": ["", "crag", " "] }),
        )
        .await;
        let got = ids(&r);
        let at = |id| got.iter().position(|g| *g == id);
        assert!(at(of(Some("crag"))) < at(of(Some("leyoda"))), "{r}");
        assert_eq!(r["project"], "crag", "{r}");
        assert_eq!(r["projects"], serde_json::json!(["crag"]), "{r}");

        // All blank: every project.
        let r = post(
            &app,
            "/recall",
            serde_json::json!({ "query": "daemon binds loopback", "projects": [""] }),
        )
        .await;
        assert_eq!(ids(&r).len(), 4, "{r}");
        assert_eq!(r["projects"], serde_json::json!([]), "{r}");
    }
}
