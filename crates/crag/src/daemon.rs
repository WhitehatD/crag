//! The daemon: one process that holds the ledger open and answers the hooks and
//! the bridge over HTTP, on loopback.
//!
//! It is a shell. What each route does is a plain function in [`crate::calls`];
//! a handler here reads who calls from the headers, hands the function a
//! connection and the time its answer is due, and puts what comes back in a
//! reply. Two of the routes are an agent's ([`CALLS`]); the rest are the moments
//! of a session, which only hooks call.
//!
//! Every write goes through one connection behind one mutex, and every call runs
//! off the async workers, so one that waits for the ledger or for git never
//! keeps `/health`, or a call that only reads, from being answered.

use crate::calls::recall::{Recall, RECALL_WAIT};
use crate::calls::save::{Save, SAVE_WAIT};
use crate::calls::{self, moments, Caller};
use crate::standing::roots_file;
pub use crate::wire::{CALLS, CWD_HEADER, HARNESS_HEADER, SESSION_HEADER};
use anyhow::Result;
use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use crag_core::recall::embed::{self, Semantic};
use crag_core::recall::engine::{EmbedEngine, Priority};
use crag_core::store::{DeviceRoots, Store};
use crag_core::Deadline;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

// Whose is what in this file (docs/design/footprint.md, "Who builds what"):
//
// * Step 4 made it a shell over [`crate::calls`].
// * Step 3 takes the model out: `Engine::semantic`, `Registry::embed`, `attach`,
//   the loading in `serve`, and what is between the two marks below. No call here
//   asks the model anything.
// * Step 5 takes `settle_sessions`, `settle_authors`, `sync_cores` and `maintain`
//   to [`crate::tidy`] and the bridge, once hooks no longer come here.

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
    pub(crate) write: Mutex<Connection>,
    started: std::time::Instant,
    /// The embedding model and every stored vector, once loaded; empty when no
    /// model can be had. What was said still gets its vectors ([`maintain`]).
    semantic: OnceLock<Arc<Semantic>>,
    /// Wakes this ledger's maintenance ([`maintain`]): something was written
    /// that still needs embedding.
    work: tokio::sync::Notify,
    /// Wakes this ledger's core sync ([`sync_cores`]): a note was saved to a
    /// shared core.
    sync_now: tokio::sync::Notify,
    /// The ledger was closed ([`Registry::close`]): its maintenance stops.
    closed: std::sync::atomic::AtomicBool,
    /// Read-only connections kept open for reuse ([`Engine::reader`]).
    readers: Mutex<Vec<Store>>,
    /// Recalls counted for usage, held in memory so a recall never waits on
    /// the writer; written with the next hook run that is counted ([`sighting`]).
    pub(crate) recalls: crag_core::usage::RecallTally,
}

pub(crate) type App = Arc<Engine>;

/// How many idle read connections a ledger keeps for reuse.
const READERS_KEPT: usize = 4;

impl Engine {
    /// The one connection that writes. A call that panicked holding it does not
    /// refuse every write after it.
    fn writer(&self) -> MutexGuard<'_, Connection> {
        self.write.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where projects are on this device, as its file says now.
    fn device_roots(&self) -> DeviceRoots {
        DeviceRoots::load(self.roots.as_deref())
    }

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
            default,
            embed: None,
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
        let opened = cell
            .get_or_try_init(|| async move {
                let app = tokio::task::spawn_blocking(move || -> Result<App> {
                    let app = engine(db, None)?;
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
    type Rejection = Response;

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

/// Open the ledger and mount every route onto it — what [`serve`] does,
/// without binding a port and without an embedding model.
///
/// A test drives this router directly, which means what it tests is the same
/// dispatch table the daemon runs rather than a re-declaration of it.
#[cfg(test)]
pub fn build(db: PathBuf, roots: Option<PathBuf>) -> Result<Router> {
    Ok(router(Registry::single(engine(db, roots)?)))
}

/// A daemon serving many ledgers from `dir`, as `crag daemon --ledgers DIR` does.
#[cfg(test)]
pub fn build_many(db: PathBuf, dir: PathBuf) -> Result<Router> {
    std::fs::create_dir_all(&dir)?;
    Ok(router(Arc::new(Registry {
        default: engine(db, None)?,
        ledgers: Some(dir),
        open: Default::default(),
        embed: None,
    })))
}

fn engine(db: PathBuf, roots: Option<PathBuf>) -> Result<App> {
    let conn = Connection::open(&db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // The daemon may be the first thing to ever open this path. Bringing the
    // schema up here means `crag daemon` alone is a complete install, and that
    // a ledger restored from a backup taken before a table existed still boots.
    crag_core::store::schema::ensure(&conn)?;
    let roots = roots.or_else(|| roots_file(&db));
    let device = crag_core::identity::device_id(&db);
    let engine = Arc::new(Engine {
        db,
        roots,
        device,
        write: Mutex::new(conn),
        started: std::time::Instant::now(),
        semantic: OnceLock::new(),
        work: tokio::sync::Notify::new(),
        sync_now: tokio::sync::Notify::new(),
        closed: std::sync::atomic::AtomicBool::new(false),
        readers: Mutex::new(Vec::new()),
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
        // The moments of a session: only hooks call these.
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
    router
        .layer(axum::middleware::from_fn(catch_panic))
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
async fn catch_panic(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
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

/// Run the daemon on loopback `port`. With `models`, the embedding model is
/// loaded from (or fetched into) that directory first.
pub fn serve(
    db: PathBuf,
    roots: Option<PathBuf>,
    port: u16,
    models: Option<PathBuf>,
    ledgers: Option<PathBuf>,
) -> Result<()> {
    normal_priority();
    raise_open_files();
    let engine = engine(db, roots)?;
    // The model is loaded before the port is bound: no call is ever answered
    // by a daemon still loading it. Without one, what was said is found by its
    // words alone.
    let embed = models.and_then(|models| {
        let started = std::time::Instant::now();
        let workers = crag_core::recall::engine::default_workers();
        match embed::open_engine(&models, workers) {
            Ok(e) => {
                eprintln!(
                    "crag: what was said is found by meaning too: {} in {workers} workers, loaded from {} in {} ms",
                    e.model(),
                    models.display(),
                    started.elapsed().as_millis()
                );
                Some(e)
            }
            Err(e) => {
                eprintln!("crag: no embedding model ({e:#}); what was said is found by its words alone");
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
    // Messages recorded before crag kept who wrote them are given the
    // author their harness's own records say, once, when the daemon starts:
    // an update fills them in with no step anyone has to take.
    {
        let engine = engine.clone();
        std::thread::spawn(move || {
            settle_authors(&engine, &crate::home_dir());
            settle_sessions(&engine, &crate::home_dir());
        });
    }
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        tokio::spawn(sync_cores(engine.clone()));
        tokio::spawn(maintain(engine));
        // Loopback only, and every call checked by [`crate::auth::guard`].
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener = tokio::net::TcpListener::bind(addr).await?;
        eprintln!("crag listening on http://{addr}");
        axum::serve(listener, app).await?;
        Ok::<_, anyhow::Error>(())
    })
}

/// Who calls, as the headers say.
fn caller_of(headers: &HeaderMap) -> Caller {
    let read = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    Caller::new(read(HARNESS_HEADER), read(SESSION_HEADER), read(CWD_HEADER))
}

fn fail(e: impl std::fmt::Display) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": e.to_string() })),
    )
}

/// A call's answer as a reply: an error is a refusal, in its own words.
fn answered(r: Result<Value>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => fail(format!("{e:#}")).into_response(),
    }
}

// ==== step 3 owns from here to the next mark ====

/// Keep one ledger's index complete for as long as it is served: the encoder
/// reads the notes saved since ([`read_notes`]), and what was said gets its
/// vectors. Woken by each write ([`Engine::work`]); with nothing to do it
/// sleeps. One task per ledger.
async fn maintain(app: App) {
    loop {
        if app.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let started = std::time::Instant::now();
        let step = maintain_step(&app).await;
        match step {
            Ok(Step::Idle) => {
                let _ = tokio::time::timeout(MAINTAIN_IDLE, app.work.notified()).await;
            }
            Ok(Step::Wrote) => {}
            // Background work takes at most half of a processor's time.
            Ok(Step::Background) => tokio::time::sleep(started.elapsed()).await,
            Err(e) => {
                eprintln!("crag: maintaining {}: {e:#}", app.db.display());
                tokio::time::sleep(MAINTAIN_RETRY).await;
            }
        }
    }
}

/// How often shared cores sync when nothing was saved to them.
const SYNC_EVERY: std::time::Duration = std::time::Duration::from_secs(300);

/// Keep this ledger's shared cores in step with their servers: shortly after
/// a note is saved to one, and every [`SYNC_EVERY`]. The network is reached
/// on a connection of its own, outside the daemon's writer, so a slow or
/// absent server never holds up a save or a recall; each merge is one short
/// transaction. Nothing happens on a machine that shares no core.
async fn sync_cores(app: App) {
    loop {
        let _ = tokio::time::timeout(SYNC_EVERY, app.sync_now.notified()).await;
        if app.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // Saves come in bursts; one sync after the burst carries them all.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let db = app.db.clone();
        let merged = tokio::task::spawn_blocking(move || -> Result<usize> {
            let conn = rusqlite::Connection::open(&db)?;
            conn.busy_timeout(std::time::Duration::from_secs(10))?;
            if !crag_core::store::schema::has_table(&conn, "core_remotes")? {
                return Ok(0);
            }
            let mut merged = 0;
            for (core, r) in crate::sync::sync_all(&conn) {
                match r {
                    Ok(s) => merged += s.merged.notes + s.merged.deletions,
                    Err(e) => eprintln!("crag: syncing core {core}: {e:#}"),
                }
            }
            Ok(merged)
        })
        .await;
        match merged {
            // New notes from other machines are read by the encoder next.
            Ok(Ok(n)) if n > 0 => app.work.notify_one(),
            Ok(Err(e)) => eprintln!("crag: syncing cores: {e:#}"),
            _ => {}
        }
    }
}

/// Run `f` against the ledger off the async workers: SQLite reads and writes
/// are short and bounded, unlike waiting for the model.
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

/// How many notes the encoder reads before others get a turn: a fifth of a
/// second's work.
const READ_AT_ONCE: usize = 4;

/// Index what something else wrote to the ledger, have the encoder read a few
/// of the notes it has not read, newest first, and fold those it has once there
/// are enough. The writer is taken only to put down what is ready. Whether
/// there was anything to read.
async fn read_notes(app: &App) -> Result<bool> {
    use crag_core::index::{self, notes};
    on_ledger(app, |a| {
        let writer = || a.write.lock().unwrap_or_else(|e| e.into_inner());
        let store = a.reader()?;
        if notes::waits(store.conn())? {
            index::settle(&writer())?;
        }
        let unread = notes::unread(store.conn(), READ_AT_ONCE)?;
        let any = !unread.is_empty();
        if any {
            let encoder = notes::Encoder::open();
            let read = unread.into_iter().map(|n| n.read(&encoder)).collect();
            notes::keep(&writer(), read)?;
        }
        if let Some(fold) = notes::fold(store.conn(), notes::WAITING)? {
            fold.put(&writer())?;
        }
        Ok(any)
    })
    .await
}

async fn maintain_step(app: &App) -> Result<Step> {
    let read = if read_notes(app).await? {
        Step::Background
    } else {
        Step::Idle
    };
    let Some(sem) = app.semantic.get().cloned() else {
        return Ok(read);
    };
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
        on_ledger(app, move |a| {
            let conn = a.write.lock().unwrap_or_else(|e| e.into_inner());
            crag_core::observe::passages::store(&conn, &sem, &rows)
        })
        .await?;
        return Ok(Step::Wrote);
    }
    // Notes with no vector from this model lead to no passage yet.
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
        on_ledger(app, move |a| {
            let conn = a.write.lock().unwrap_or_else(|e| e.into_inner());
            embed::store_batch(&conn, &sem, rows)
        })
        .await?;
        return Ok(Step::Background);
    }
    Ok(read)
}

/// Passages embedded together.
const PASSAGE_BATCH: usize = 16;

/// How long an idle ledger's maintenance sleeps unless a write wakes it.
const MAINTAIN_IDLE: std::time::Duration = std::time::Duration::from_secs(60);

/// How long maintenance waits after a failed step before trying again.
const MAINTAIN_RETRY: std::time::Duration = std::time::Duration::from_secs(5);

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

// ==== the end of what step 3 owns ====

async fn health(Ledger(app): Ledger) -> impl IntoResponse {
    Json(health_body(&app))
}

/// What `/health` returns — also what an `http` check on this daemon's own
/// address reads ([`Engine::resolver`]).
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
        "notes_unread": app.reader()
            .ok()
            .and_then(|s| crag_core::index::notes::unread_count(s.conn()).ok()),
        "passages_pending": app.reader()
            .ok()
            .and_then(|s| crag_core::observe::passages::pending_count(s.conn()).ok()),
        // The shared engine's load: workers, what waits in each class, what
        // was embedded. Every ledger of this daemon reports the same engine.
        "embedding": app.semantic.get().map(|s| s.engine().stats()),
    })
}

/// Answer from the ledger's writer.
async fn on_writer<T: Send + 'static>(
    app: &App,
    f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    on_ledger(app, |a| f(&a.writer())).await
}

/// `/save`: a new note, or what an agent declares about one that exists
/// ([`calls::save::save`]). The encoder reads it afterwards ([`maintain`]).
async fn save(Ledger(app): Ledger, headers: HeaderMap, Json(ask): Json<Save>) -> Response {
    let by = caller_of(&headers);
    let until = Deadline::within(SAVE_WAIT);
    let saved = on_ledger(&app, move |a| {
        let on = calls::Ledger {
            conn: &a.writer(),
            roots: &a.device_roots(),
        };
        calls::save::save(on, &by, &ask, until)
    })
    .await;
    if let Ok(saved) = &saved {
        app.work.notify_one();
        if !saved["core"].is_null() {
            app.sync_now.notify_one();
        }
    }
    answered(saved)
}

/// `/recall`: what is known about a question, one note whole, or one session's
/// record ([`calls::recall::recall`]). The prompt hook calls it on every turn and
/// says how long it waits; an agent does not.
async fn recall(Ledger(app): Ledger, headers: HeaderMap, Json(ask): Json<Recall>) -> Response {
    let wait = ask.wait_ms.map(std::time::Duration::from_millis);
    let until = Deadline::within(wait.unwrap_or(RECALL_WAIT).min(RECALL_WAIT));
    let by = caller_of(&headers);
    let (searches, by_hook) = (ask.query.is_some(), ask.wait_ms.is_some());
    let found = on_ledger(&app, move |a| {
        let store = a.reader()?;
        let on = calls::Ledger {
            conn: store.conn(),
            roots: &a.device_roots(),
        };
        let answer = calls::recall::recall(on, &by, &ask, until)?;
        if by.folder.is_some() && !answer.shown.is_empty() {
            if let Err(e) = moments::shown(&a.writer(), &by, &answer.shown) {
                eprintln!("crag: recording the notes shown failed: {e:#}");
            }
        }
        Ok(answer.reply)
    })
    .await;
    if let (true, Ok(reply)) = (searches, &found) {
        app.recalls.add(by_hook, false);
        eprintln!("{}", recall_log_line(reply));
    }
    answered(found)
}

/// How much of a query the recall log line keeps.
const LOGGED_QUERY_CHARS: usize = 40;

/// One stderr line per search, so the latency and the ranking can be read off
/// what recall actually did:
///
/// `recall "<query, 40 chars>" scope=<p,q> top=[id:score, …] ms=<t>`
///
/// `scope` is the projects asked from, comma-joined, `-` for none; `top` is
/// every hit returned, best first, with what the ranking gave it. Quotes and
/// line breaks in the query are written as `'` and a space, so the line stays
/// one line.
fn recall_log_line(reply: &Value) -> String {
    let query = reply["query"].as_str().unwrap_or_default().chars();
    let as_logged = |c: char| match c {
        '"' => '\'',
        c if c.is_control() => ' ',
        c => c,
    };
    let query: String = query.take(LOGGED_QUERY_CHARS).map(as_logged).collect();
    let listed = |what: &str, one: fn(&Value) -> String, between: &str| {
        let all = reply[what].as_array().into_iter().flatten();
        all.map(one).collect::<Vec<_>>().join(between)
    };
    let scope = listed("projects", |p| p.as_str().unwrap_or_default().into(), ",");
    let score = |h: &Value| {
        let score = h["relevance"]["score"].as_f64().unwrap_or_default();
        format!("{}:{score:.3}", h["id"])
    };
    format!(
        "recall \"{query}\" scope={} top=[{}] ms={}",
        if scope.is_empty() { "-" } else { &scope },
        listed("hits", score, ", "),
        reply["elapsed_ms"]
    )
}

/// `/first-prompt`: a session's first prompt ([`moments::first_prompt`]).
async fn first_prompt(
    Ledger(app): Ledger,
    headers: HeaderMap,
    Json(first): Json<crate::arrival::FirstPrompt>,
) -> Response {
    let by = caller_of(&headers);
    let handoff = on_writer(&app, move |c| moments::first_prompt(c, &by, &first)).await;
    answered(handoff.map(|h| json!({ "ok": true, "handoff": h })))
}

/// `/delivered`: what a block put in front of a session ([`moments::delivered`]).
async fn delivered(
    Ledger(app): Ledger,
    headers: HeaderMap,
    Json(block): Json<moments::Delivered>,
) -> Response {
    let by = caller_of(&headers);
    let kept = on_writer(&app, move |c| moments::delivered(c, &by, &block)).await;
    answered(kept.map(|()| json!({ "ok": true })))
}

/// `/sighting`: one hook run, counted ([`moments::sighting`]) with the recalls
/// counted since the last one.
async fn sighting(Ledger(app): Ledger, Json(run): Json<moments::Sighting>) -> Response {
    let kept = on_ledger(&app, move |a| {
        let conn = a.writer();
        moments::sighting(&conn, &run)?;
        a.recalls.flush(&conn)
    })
    .await;
    answered(kept.map(|()| json!({ "ok": true })))
}

/// `/touch`: what one tool call left behind ([`moments::touch`]).
async fn touch(
    Ledger(app): Ledger,
    Json(touch): Json<crag_core::read::tool_log::Touch>,
) -> Response {
    let kept = on_writer(&app, move |c| moments::touch(c, &touch)).await;
    answered(kept.map(|()| json!({ "ok": true })))
}

#[derive(Deserialize)]
struct BeforeIn {
    /// The absolute paths the tool is about to act on.
    paths: Vec<String>,
}

/// `/before`: a tool is about to act on `paths` ([`moments::before`]). Answers
/// `{"say": "..."}`, empty when no note's file changed.
async fn before(Ledger(app): Ledger, Json(body): Json<BeforeIn>) -> Response {
    let until = Deadline::within(RECALL_WAIT);
    let changed = on_ledger(&app, move |a| {
        moments::before(a.reader()?.conn(), &body.paths, until)
    })
    .await;
    answered(changed.map(|c| json!({ "ok": true, "say": crate::say::before_tool(&c) })))
}

#[derive(Deserialize)]
struct AfterIn {
    session_id: String,
    /// What the call touched, as the tool log records it: project and path
    /// from the repository root.
    #[serde(default)]
    touched: Vec<crag_core::read::tool_log::Touched>,
}

/// `/after`: a tool call touched files ([`moments::after`]).
async fn after(Ledger(app): Ledger, Json(body): Json<AfterIn>) -> Response {
    let hit = on_ledger(&app, move |a| {
        moments::after(a.reader()?.conn(), &body.session_id, &body.touched)
    })
    .await;
    answered(hit.map(|hit| json!({ "ok": true, "hit": hit })))
}

#[derive(Deserialize)]
struct EditedIn {
    session_id: String,
    note: i64,
}

/// `/edited`: a session saved a note ([`moments::edited`]).
async fn edited(Ledger(app): Ledger, Json(body): Json<EditedIn>) -> Response {
    let files = on_writer(&app, move |c| {
        moments::edited(c, &body.session_id, body.note)
    })
    .await;
    answered(files.map(|n| json!({ "ok": true, "files": n })))
}

/// `/observe`: one thing seen, added to the record ([`moments::observe`]).
async fn observe(
    Ledger(app): Ledger,
    Json(seen): Json<crag_core::observe::Observation>,
) -> Response {
    let id = on_writer(&app, move |c| moments::observe(c, &seen)).await;
    app.work.notify_one();
    answered(id.map(|id| json!({ "ok": true, "id": id })))
}

/// Give every note saved before notes recorded their session the session
/// that saved it, as the Claude Code and Codex transcripts under `home` show
/// it ([`crag_core::origin::fill_sessions`]): once per ledger, since every
/// note saved since has its session from the hook.
pub(crate) fn settle_sessions(app: &Engine, home: &std::path::Path) {
    const JOB: &str = "sessions_from_transcripts";
    let done = {
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row("SELECT 1 FROM jobs_done WHERE name = ?1", [JOB], |_| Ok(()))
            .is_ok()
    };
    if done {
        return;
    }
    let mut found = Vec::new();
    for (dir, read) in [
        (
            home.join(".claude").join("projects"),
            crag_core::origin::saves_in_claude_code as fn(&str) -> Vec<_>,
        ),
        (
            home.join(".codex").join("sessions"),
            crag_core::origin::saves_in_codex,
        ),
    ] {
        let mut files = Vec::new();
        crate::harness::jsonl_below(&dir, &mut files);
        for f in files {
            if let Ok(text) = std::fs::read_to_string(&f) {
                if text.contains("Saved #") {
                    found.extend(read(&text));
                }
            }
        }
    }
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    let result = conn.unchecked_transaction().and_then(|tx| {
        let n = crag_core::origin::fill_sessions(&tx, &found)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        tx.execute(
            "INSERT OR IGNORE INTO jobs_done (name, done_at) VALUES (?1, ?2)",
            rusqlite::params![JOB, crag_core::store::stamp::utcnow_iso()],
        )?;
        tx.commit()?;
        Ok(n)
    });
    match result {
        Ok(n) if n > 0 => eprintln!("crag: {n} notes given the session that saved them"),
        Ok(_) => {}
        Err(e) => eprintln!("crag: reading which sessions saved notes: {e:#}"),
    }
}

/// Give every message without an author the one its harness's records
/// under `home` say ([`crag_core::observe::backfill`]): what the daemon does
/// as it starts. A message stays without one only where those records hold
/// nothing that says.
pub(crate) fn settle_authors(app: &Engine, home: &std::path::Path) {
    for h in crate::harness::Harness::ALL {
        let (turns, _) = crate::harness::kept_turns(h, home);
        if turns.is_empty() {
            continue;
        }
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        match crag_core::observe::backfill::authors(&conn, h.name(), &turns, true) {
            Ok(b) if !b.given.is_empty() => {
                let given: usize = b.given.values().sum();
                eprintln!(
                    "crag: {given} {} messages given the author its records say",
                    h.name()
                );
                app.work.notify_one();
            }
            Ok(_) => {}
            Err(e) => eprintln!("crag: reading who wrote {} messages: {e:#}", h.name()),
        }
    }
}

/// `/authors`: who wrote the session's messages ([`moments::Authors`]). Sent at a
/// turn's end, when every harness has written the turn; answered at once, the
/// transcript read off the caller's clock.
async fn authors(Ledger(app): Ledger, Json(asked): Json<moments::Authors>) -> Response {
    let record = asked.record();
    if let Ok(Some(record)) = record {
        tokio::task::spawn_blocking(move || {
            let turns = asked.read(&record);
            if !turns.is_empty() && asked.keep(&app.writer(), &turns).is_ok() {
                app.work.notify_one();
            }
        });
    }
    answered(record.map(|r| json!({ "ok": true, "recorded": r.is_some() })))
}

/// `/clock` (replay daemons only): `{"at": "<ISO-8601 instant>"}` sets the
/// time every ledger timestamp reads; `{"at": null}` gives it back to the
/// system clock.
async fn replay_clock(Json(body): Json<Value>) -> impl IntoResponse {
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::path::Path;
    use tower::ServiceExt;

    /// A fresh folder for one test's ledger.
    fn place(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-daemon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("engine.db")
    }

    /// The same router the live daemon runs, on a fresh ledger.
    fn bed(tag: &str) -> (Router, PathBuf) {
        let db = place(tag);
        (build(db.clone(), None).unwrap(), db)
    }

    /// `path` asked with `body` and `headers`: the status and what it says.
    async fn ask(
        app: &Router,
        path: &str,
        headers: &[(&str, &str)],
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json");
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let req = req.body(Body::from(body.to_string())).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn post(app: &Router, path: &str, body: Value) -> Value {
        ask(app, path, &[], body).await.1
    }

    #[tokio::test]
    async fn each_route_answers_what_its_function_does_and_says_who_calls() {
        let (app, db) = bed("routes");
        let from = [
            (HARNESS_HEADER, "claude-code"),
            (SESSION_HEADER, "s1"),
            (CWD_HEADER, "/w/kitchen"),
        ];
        let call = |path: &'static str, body: Value| {
            let app = app.clone();
            async move { ask(&app, path, &from, body).await }
        };
        let ok = |(status, said): (StatusCode, Value)| {
            assert_eq!(
                (status, &said["ok"]),
                (StatusCode::OK, &json!(true)),
                "{said}"
            );
            said
        };
        let first = json!({ "session": "s1", "projects": ["kitchen"], "cwd": "/w/kitchen" });
        assert!(ok(call("/first-prompt", first).await)["handoff"].is_null());
        let story = "The kettle is blue.";
        let note = json!({ "story": story, "headline": "blue kettle", "subject": "kettle.colour" });
        let saved = ok(call("/save", note).await);
        assert_eq!(saved["source_id"], 1);
        let found = ok(call("/recall", json!({ "query": "which kettle" })).await);
        assert_eq!(found["hits"][0]["id"], 1, "{found}");
        let edit = json!({ "project": "kitchen", "path": "kettle.md", "tool": "Edit" });
        ok(call("/touch", json!({ "session_id": "s1", "touched": [edit] })).await);
        let files = ok(call("/edited", json!({ "session_id": "s1", "note": 1 })).await);
        assert!(files["files"].is_number(), "{files}");
        let after = json!({ "session_id": "s2", "touched": [edit] });
        assert!(ok(call("/after", after).await).get("hit").is_some());
        let before = ok(call("/before", json!({ "paths": ["/w/kitchen/kettle.md"] })).await);
        assert_eq!(before["say"], "");
        let seen = json!({ "folder": "/w/kitchen", "seen": "message", "text": "paint it" });
        assert!(ok(call("/observe", seen).await)["id"].is_number());
        let block = json!({ "session_id": "s1", "notes": [1], "moment": "prompt" });
        ok(call("/delivered", block).await);
        let run = json!({ "harness": "claude-code", "event": "prompt", "reading": "understood" });
        ok(call("/sighting", run).await);
        let who = json!({ "harness": "gemini-cli", "session_id": "s1", "transcript_path": "x" });
        assert_eq!(ok(call("/authors", who).await)["recorded"], false);

        // Who called reached the functions: the note has its harness and its
        // session, and what was shown is kept for the folder.
        let conn = Connection::open(&db).unwrap();
        let one = |sql: &str| -> String { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(one("SELECT harness FROM note_origin"), "claude-code");
        assert_eq!(one("SELECT session_id FROM note_origin"), "s1");
        assert_eq!(one("SELECT folder FROM notes_shown_in"), "/w/kitchen");
        // A search is counted with the next hook run.
        let counted = "SELECT key FROM usage_counts WHERE key LIKE 'recall%'";
        assert_eq!(one(counted), "recall	agent");

        // A refusal is a 400 that says why.
        let (status, said) = call("/save", json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(said["error"], "a new note needs a story");
    }

    #[tokio::test]
    async fn health_lists_exactly_the_calls_the_router_mounted() {
        let (app, _) = bed("health");
        let req = Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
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
        let (app, _) = bed("panic");
        let req = Request::builder()
            .method("POST")
            .uri("/test/panic")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "the daemon panicked serving /test/panic");

        let saved = post(&app, "/save", json!({ "story": "after\nrefs: none" })).await;
        assert_eq!(saved["ok"], true, "{saved}");
    }

    #[test]
    fn a_daemon_starting_gives_earlier_messages_the_author_their_records_say() {
        let db = place("settle");
        let engine = engine(db.clone(), None).unwrap();
        for text in [
            "fix the recap",
            "<task-notification>done</task-notification>",
            "never written",
        ] {
            let seen = json!({"folder": "D:/w", "seen": "message", "text": text,
                              "harness": "claude-code", "session_id": "s1"});
            let seen = serde_json::from_value(seen).unwrap();
            moments::observe(&engine.writer(), &seen).unwrap();
        }
        let home = std::env::temp_dir().join(format!("crag-settle-home-{}", std::process::id()));
        let dir = home.join(".claude/projects/w");
        std::fs::create_dir_all(&dir).unwrap();
        let lines = [
            json!({"type":"user","sessionId":"s1","promptId":"p1","timestamp":"2026-12-20T10:00:00Z",
                               "origin":{"kind":"human"},"message":{"content":"fix the recap"}}),
            json!({"type":"user","sessionId":"s1","promptId":"p2","timestamp":"2026-12-20T10:01:00Z",
                               "origin":{"kind":"task-notification"},
                               "message":{"content":"<task-notification>done</task-notification>"}}),
        ];
        std::fs::write(
            dir.join("s1.jsonl"),
            lines.map(|l| l.to_string()).join("\n"),
        )
        .unwrap();
        settle_authors(&engine, &home);
        let conn = Connection::open(&db).unwrap();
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
    }

    /// How many notes of the ledger at `db` the encoder has read, and has not.
    fn read_and_unread(db: &Path) -> (i64, i64) {
        let conn = Connection::open(db).unwrap();
        let of = |read: i64| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM note_new WHERE read = ?1",
                [read],
                |r| r.get(0),
            )
            .unwrap()
        };
        (of(1), of(0))
    }

    #[tokio::test]
    async fn a_saved_note_is_found_at_once_and_read_by_the_encoder_after() {
        let db = place("read");
        let engine = engine(db.clone(), None).unwrap();
        let app = router(Registry::single(engine.clone()));
        let save = |story: &str| {
            let body = json!({ "story": story, "headline": story, "subject": "a.b" });
            post(&app, "/save", body)
        };
        let first = save("Backups are copied to the second disk each night").await;
        let id = first["source_id"].as_i64().unwrap();
        let ask = |q: &str| post(&app, "/recall", json!({ "query": q }));
        assert_eq!(ask("which disk has the backups").await["hits"][0]["id"], id);
        assert_eq!(read_and_unread(&db), (0, 1));
        assert_eq!(health_body(&engine)["notes_unread"], 1);
        // A note written past the daemon is found and read like any other.
        Connection::open(&db)
            .unwrap()
            .execute(
                "INSERT INTO insights (project, type, content) VALUES ('p', 'decision', 'the teapot is green')",
                [],
            )
            .unwrap();
        assert!(!ask("teapot").await["hits"][0]["id"].is_null());
        assert_eq!(read_and_unread(&db), (0, 1), "marked, not indexed yet");
        while matches!(maintain_step(&engine).await.unwrap(), Step::Background) {}
        assert_eq!(read_and_unread(&db), (2, 0));
        assert_eq!(ask("which disk has the backups").await["hits"][0]["id"], id);
    }

    #[tokio::test]
    async fn enough_notes_that_were_read_are_folded_and_found_as_before() {
        let db = place("fold");
        let engine = engine(db.clone(), None).unwrap();
        let app = router(Registry::single(engine.clone()));
        for i in 0..crag_core::index::notes::WAITING {
            let story = format!("Shelf {i} holds the box of year {}", 1900 + i);
            post(
                &app,
                "/save",
                json!({ "story": story, "headline": story, "subject": format!("shelf.{i}") }),
            )
            .await;
        }
        let ask = json!({ "query": "where is the box of 1931?" });
        while matches!(maintain_step(&engine).await.unwrap(), Step::Background) {}
        assert_eq!(read_and_unread(&db), (0, 0), "all are in a part");
        let hits = post(&app, "/recall", ask).await;
        assert_eq!(hits["hits"][0]["id"], 32, "{hits}");
    }

    #[test]
    fn the_recall_log_line_names_the_query_scope_and_hits() {
        let hit = |id: i64, score: f32| json!({ "id": id, "relevance": { "score": score } });
        assert_eq!(
            recall_log_line(&json!({
                "query": "where did we \"leave\" off\nwith the hooks and the daemon",
                "projects": ["crag", "infra"],
                "hits": [hit(5298, 9.71234), hit(12, 0.5)],
                "elapsed_ms": 412,
            })),
            concat!(
                "recall \"where did we 'leave' off with the hooks \" scope=crag,infra ",
                "top=[5298:9.712, 12:0.500] ms=412"
            )
        );
        assert_eq!(
            recall_log_line(&json!({ "query": "q", "projects": [], "hits": [], "elapsed_ms": 7 })),
            "recall \"q\" scope=- top=[] ms=7"
        );
    }

    #[tokio::test]
    async fn named_ledgers_are_separate_memories_in_one_daemon() {
        let own = place("many");
        let dir = own.parent().unwrap().join("ledgers");
        let app = build_many(own, dir.clone()).unwrap();
        let post_to = |ledger: &'static str, path: &'static str, body: Value| {
            let app = app.clone();
            async move { ask(&app, path, &[(LEDGER_HEADER, ledger)], body).await.1 }
        };
        let note = |story: &str| json!({ "story": story, "headline": story, "subject": "user.kettle", "project": "p" });
        let a = post_to("alice", "/save", note("alice bought a red kettle")).await;
        let b = post_to("bob", "/save", note("bob bought a blue kettle")).await;
        // Each ledger is its own file; ids start at 1 in both.
        assert_eq!((&a["source_id"], &b["source_id"]), (&json!(1), &json!(1)));
        assert!(dir.join("alice.db").exists());
        assert!(dir.join("bob.db").exists());

        let q = json!({ "query": "what kettle did they buy", "projects": ["p"], "limit": 5 });
        let ra = post_to("alice", "/recall", q.clone()).await;
        let hits = ra["hits"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "only alice's memory: {ra}");
        assert_eq!(hits[0]["headline"], "alice bought a red kettle", "{ra}");

        // A bad name is refused, never turned into a path.
        let bad = post_to("../etc", "/recall", q.clone()).await;
        assert_eq!(bad["ok"], false, "{bad}");

        // Closing releases the ledger; the next call opens it again, notes intact.
        let closed = post_to("bob", "/close", json!({})).await;
        assert_eq!(closed["closed"], true, "{closed}");
        let rb = post_to("bob", "/recall", q).await;
        assert_eq!(
            rb["hits"][0]["headline"], "bob bought a blue kettle",
            "{rb}"
        );
    }
}
