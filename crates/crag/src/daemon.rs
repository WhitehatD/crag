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

use anyhow::Result;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use crag_core::recall::embed::{self, Semantic};
use crag_core::spec::Spec;
use crag_core::store::{DeviceRoots, Store};
use crag_core::{CheckDraft, Grade, Kind, Session, World};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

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
    pub(crate) write: Mutex<rusqlite::Connection>,
    /// Whether a call's arrival sets off the daemon's own work
    /// ([`crate::arrival`]): on in the daemon that serves, off in a router a
    /// test builds, so a test sees only what it asked for.
    pub(crate) maintains: bool,
    /// When each working directory last set off that work, so a burst of
    /// tool calls from one checkout looks at its HEAD once.
    pub(crate) arrivals: Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// When the daemon last looked for sessions gone quiet.
    pub(crate) quiet_looked: Mutex<Option<std::time::Instant>>,
    /// The checkout chain each caller directory stands in, projects to
    /// roots, with when it was resolved ([`Engine::checkout_of`]).
    checkouts: Mutex<std::collections::HashMap<String, Checkout>>,
    started: std::time::Instant,
    /// The embedding model and every stored vector, once loaded. Empty until
    /// then, and for good when no model can be had: recall is full-text only
    /// and says so.
    semantic: OnceLock<Arc<Semantic>>,
    /// The loopback port this daemon listens on, once it is bound. An `http`
    /// check addressed to `127.0.0.1:<this port>` is answered in-process
    /// ([`Engine::resolver`]) — never over a socket to itself.
    port: OnceLock<u16>,
}

pub(crate) type App = Arc<Engine>;

impl Engine {
    /// The resolver every read this daemon takes goes through: the device's
    /// roots, and — once the port is known — this daemon's own address
    /// answered from its own state.
    ///
    /// The daemon asks checks inside its request handlers (a note's delivery,
    /// a check's birth read, the remote sweep). A check on its own address
    /// read over a socket would wait for the process that is waiting on it
    /// and time out reading its own `/health` while saving. So an `http`
    /// check on loopback at this daemon's port gets what a `GET` would: for
    /// `/health`, status 200 and the body `/health` returns; for another
    /// route of the daemon, 405 (they take `POST`); for any other path, 404.
    /// The receipt says `in-process`. Every other loopback port keeps its
    /// socket read.
    pub(crate) fn resolver<'a>(&'a self, store: &'a Store) -> crag_core::CachedRoots<'a> {
        self.resolver_with(store, DeviceRoots::load(self.roots.as_deref()))
    }

    /// [`Engine::resolver`], with every project of the checkout chain the
    /// caller declared (`x-crag-cwd`) pinned to that checkout: a read asked
    /// for an agent answers about the tree that agent is editing. A caller
    /// that declared nowhere gets the device's roots.
    pub(crate) fn resolver_at<'a>(
        &'a self,
        store: &'a Store,
        headers: &HeaderMap,
    ) -> crag_core::CachedRoots<'a> {
        let mut roots = DeviceRoots::load(self.roots.as_deref());
        if let Some(cwd) = headers
            .get(CWD_HEADER)
            .and_then(|v| v.to_str().ok())
            .filter(|c| !c.trim().is_empty())
        {
            for (project, root) in self.checkout_of(store, cwd) {
                roots = roots.pin(&project, root);
            }
        }
        self.resolver_with(store, roots)
    }

    /// The projects and roots of the repository chain at `cwd`, innermost
    /// first; cached per directory for [`CHECKOUT_TTL`], since resolving it
    /// spawns git.
    fn checkout_of(&self, store: &Store, cwd: &str) -> Vec<(String, PathBuf)> {
        let now = std::time::Instant::now();
        if let Some((at, chain)) = self
            .checkouts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(cwd)
        {
            if now.duration_since(*at) < CHECKOUT_TTL {
                return chain.clone();
            }
        }
        let incoming = crate::harness::Incoming {
            cwd: Some(PathBuf::from(cwd)),
            ..Default::default()
        };
        let roots = DeviceRoots::load(self.roots.as_deref());
        let chain: Vec<(String, PathBuf)> = crate::hook::standing(&incoming, store, &roots)
            .map(|s| {
                s.chain
                    .into_iter()
                    .filter_map(|c| c.project.map(|p| (p, c.root)))
                    .collect()
            })
            .unwrap_or_default();
        let mut cache = self.checkouts.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= 256 {
            cache.retain(|_, (at, _)| now.duration_since(*at) < CHECKOUT_TTL);
        }
        cache.insert(cwd.to_string(), (now, chain.clone()));
        chain
    }

    fn resolver_with<'a>(
        &'a self,
        store: &'a Store,
        roots: DeviceRoots,
    ) -> crag_core::CachedRoots<'a> {
        let resolver = crag_core::CachedRoots::new(store, roots);
        match self.port.get() {
            Some(port) => resolver.answering_itself(*port, move |path| match path {
                "/health" => (200, health_body(self).to_string()),
                p if CALLS.iter().any(|(route, _)| *route == p)
                    || matches!(
                        p,
                        "/first-prompt"
                            | "/touch"
                            | "/observe"
                            | "/before"
                            | "/sighting"
                            | "/shown"
                            | "/delivered"
                    ) =>
                {
                    (405, String::new())
                }
                _ => (404, String::new()),
            }),
            None => resolver,
        }
    }
}

/// When one caller directory's checkout chain was resolved, and its
/// projects with their roots, innermost first.
type Checkout = (std::time::Instant, Vec<(String, PathBuf)>);

/// How long a caller directory's checkout chain is reused before it is
/// resolved again.
const CHECKOUT_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// The five calls: the route, and the name a caller knows it by.
///
/// `save` and `recall` serve a `ledger` source; `propose` serves a `repo`
/// one; `report` and `retire` serve a check of either. One list, read by
/// BOTH the router and `/health`. That is what makes the health reply a real
/// capability handshake rather than a claim: a caller that finds a name here
/// can call it, because the same array put the handler on the router.
/// Another engine answering on this port and lacking these names is a
/// different engine, and a client can say so instead of discovering it one
/// 404 at a time.
pub const CALLS: [(&str, &str); 2] = [
    ("/save", "save"),
    ("/recall", "recall"),
];

/// Open the ledger and mount every route onto it — what [`serve`] does,
/// without binding a port and without an embedding model.
///
/// A test drives this router directly, which means what it tests is the same
/// dispatch table the daemon runs rather than a re-declaration of it.
#[cfg(test)]
pub fn build(db: PathBuf, roots: Option<PathBuf>) -> Result<Router> {
    Ok(router(engine(db, roots)?))
}

/// [`build`] for a daemon that says it listens on loopback `port` — no
/// socket is bound; the port is what a check on its own address is matched
/// against.
#[cfg(test)]
pub fn build_on(db: PathBuf, roots: Option<PathBuf>, port: u16) -> Result<Router> {
    let engine = engine(db, roots)?;
    let _ = engine.port.set(port);
    Ok(router(engine))
}

/// [`build`], with `semantic` already loaded — recall fuses meaning from the
/// first request.
#[cfg(test)]
pub fn build_with(db: PathBuf, roots: Option<PathBuf>, semantic: Semantic) -> Result<Router> {
    let engine = engine(db, roots)?;
    {
        let store = Store::open_readonly(&engine.db)?;
        semantic.load(store.conn())?;
    }
    let _ = engine.semantic.set(Arc::new(semantic));
    Ok(router(engine))
}

fn engine(db: PathBuf, roots: Option<PathBuf>) -> Result<App> {
    let conn = rusqlite::Connection::open(&db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // The daemon may be the first thing to ever open this path. Bringing the
    // schema up here means `crag daemon` alone is a complete install, and that
    // a ledger restored from a backup taken before a table existed still boots.
    crag_core::store::schema::ensure(&conn)?;
    // Answers stored under a split this build no longer makes are moved onto
    // the statements it makes, before any call is served.
    let (carried, grounded) = {
        let tx = conn.unchecked_transaction()?;
        let c = crag_core::store::schema::carry_answers(&tx)?;
        let g = crag_core::store::schema::ground_unplaced(&tx)?;
        tx.commit()?;
        (c, g)
    };
    if grounded > 0 {
        eprintln!("crag: placed {grounded} checks back on the statement that names what they read");
    }
    if carried.sections > 0 {
        eprintln!(
            "crag: carried answers of {} sections onto their statements ({} still owed)",
            carried.sections,
            carried.sections - carried.complete
        );
    }

    let roots = roots.or_else(|| roots_file(&db));
    let device = crag_core::device_id(&db);
    let engine = Arc::new(Engine {
        db,
        roots,
        device,
        write: Mutex::new(conn),
        maintains: false,
        arrivals: Mutex::new(Default::default()),
        quiet_looked: Mutex::new(None),
        checkouts: Mutex::new(Default::default()),
        started: std::time::Instant::now(),
        semantic: OnceLock::new(),
        port: OnceLock::new(),
    });
    Ok(engine)
}

/// [`build`], and the engine behind the router, for a test that runs the
/// daemon's own work ([`crate::arrival`]) directly. With `maintains`, a
/// call's arrival sets that work off too, as it does in the served daemon.
#[cfg(test)]
pub fn build_engine(db: PathBuf, roots: Option<PathBuf>, maintains: bool) -> Result<(Router, App)> {
    let mut engine = engine(db, roots)?;
    Arc::get_mut(&mut engine)
        .expect("a fresh engine has one owner")
        .maintains = maintains;
    Ok((router(engine.clone()), engine))
}

fn router(engine: App) -> Router {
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
        .route("/before", post(before))
        .route("/sighting", post(sighting))
        .route("/shown", post(shown))
        .route("/delivered", post(delivered));
    // A test asks a reconcile pass directly; nothing outside the daemon
    // does: the daemon runs it itself when a checkout's HEAD moved.
    #[cfg(test)]
    let router = router.route("/reconcile", post(reconcile)).route(
        "/test/panic",
        post(|| async {
            panic!("a deliberate test panic in a handler");
            #[allow(unreachable_code)]
            StatusCode::OK
        }),
    );
    router
        .layer(axum::middleware::from_fn(catch_panic))
        .with_state(engine)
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
) -> Result<()> {
    normal_priority();
    let mut engine = engine(db, roots)?;
    Arc::get_mut(&mut engine)
        .expect("a fresh engine has one owner")
        .maintains = true;
    let _ = engine.port.set(port);
    let app = router(engine.clone());
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        tokio::spawn(remote_sweeps(engine.clone()));
        tokio::spawn(warm_standings(engine.clone()));
        if let Some(models) = models {
            tokio::spawn(semantic_start(engine, models));
        }
        // Loopback only. This holds an entire memory and has no authentication,
        // because it is not a service — it is a part of this machine.
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener = tokio::net::TcpListener::bind(addr).await?;
        eprintln!("crag listening on http://{addr}");
        axum::serve(listener, app).await?;
        Ok::<_, anyhow::Error>(())
    })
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
/// say. A call that names no folder records nothing.
fn mark_shown(app: &Engine, headers: &HeaderMap, notes: &[i64]) {
    let Some(folder) = folder_of(headers) else {
        return;
    };
    if notes.is_empty() {
        return;
    }
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = crag_core::refs::mark_shown(&conn, folder, notes) {
        eprintln!("crag: recording notes shown in {folder} failed: {e:#}");
    }
}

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

fn fail(e: impl std::fmt::Display) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    )
}

/// Work out every live check's standing once, in the background, at start:
/// what a stretch of failures began across is a walk through git, the same
/// answer on every delivery, and the first prompt after a restart should not
/// be the one that pays for it. Reads only; records nothing.
async fn warm_standings(app: App) {
    let started = std::time::Instant::now();
    let warmed = tokio::task::spawn_blocking(move || -> Result<usize> {
        let store = Store::open_readonly(&app.db)?;
        let resolver = app.resolver(&store);
        let mut n = 0usize;
        for check in store.live_checks()? {
            if crag_core::store::ask::standing_now(
                &store,
                &resolver,
                &app.device,
                check.source_id,
                check.id,
            )?
            .is_some()
            {
                n += 1;
            }
        }
        // Every fact worked out once and kept: what asks for action is then
        // found from the cache, working out only checks that moved since.
        let w = app.write.lock().unwrap_or_else(|e| e.into_inner());
        crag_core::store::acted::facts_now(&store, &app.device, Some(&w))?;
        Ok(n)
    })
    .await;
    match warmed {
        Ok(Ok(n)) => eprintln!(
            "crag: {n} standings worked out in {} ms",
            started.elapsed().as_millis()
        ),
        Ok(Err(e)) => eprintln!("crag: working out standings at start failed: {e:#}"),
        Err(e) => eprintln!("crag: working out standings at start failed: {e}"),
    }
}

/// Load the model, then embed every source that has no vector from it.
///
/// Opening the model may fetch it, so it runs on a blocking thread. When it
/// cannot be opened the reason is printed once and recall stays full-text.
/// The backfill embeds [`embed::BACKFILL_BATCH`] sources at a time: the batch
/// is chosen through a read-only connection and embedded with no lock held,
/// and only writing its rows takes the write mutex. It pauses between batches
/// so requests always come first, and stops when nothing is pending.
async fn semantic_start(app: App, models: PathBuf) {
    let db = app.db.clone();
    let opened = tokio::task::spawn_blocking(move || -> Result<Arc<Semantic>> {
        let started = std::time::Instant::now();
        let sem = Semantic::open(&models)?;
        let loaded = sem.load(Store::open_readonly(&db)?.conn())?;
        eprintln!(
            "crag: recall ranks by meaning too: {} loaded from {} in {} ms, {loaded} vectors",
            sem.model(),
            models.display(),
            started.elapsed().as_millis()
        );
        Ok(Arc::new(sem))
    })
    .await;
    let sem = match opened {
        Ok(Ok(sem)) => sem,
        Ok(Err(e)) => {
            eprintln!("crag: no embedding model ({e:#}); recall is full-text only");
            return;
        }
        Err(e) => {
            eprintln!("crag: loading the embedding model failed ({e}); recall is full-text only");
            return;
        }
    };
    let _ = app.semantic.set(sem.clone());

    let started = std::time::Instant::now();
    let mut done = 0usize;
    loop {
        let (app2, sem2) = (app.clone(), sem.clone());
        let step = tokio::task::spawn_blocking(move || -> Result<usize> {
            let batch = {
                let store = Store::open_readonly(&app2.db)?;
                embed::pending(store.conn(), sem2.model(), embed::BACKFILL_BATCH)?
            };
            if batch.is_empty() {
                return Ok(0);
            }
            let rows = embed::embed_batch(&sem2, &batch)?;
            let conn = app2.write.lock().unwrap_or_else(|e| e.into_inner());
            embed::store_batch(&conn, &sem2, rows)?;
            Ok(batch.len())
        })
        .await;
        match step {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => done += n,
            Ok(Err(e)) => {
                eprintln!("crag: embedding backfill stopped after {done}: {e:#}");
                return;
            }
            Err(e) => {
                eprintln!("crag: embedding backfill stopped after {done}: {e}");
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    if done > 0 {
        eprintln!(
            "crag: embedded {done} sources in {} s",
            started.elapsed().as_secs()
        );
    }
}

/// How long after boot the first remote sweep runs.
const REMOTE_FIRST_SWEEP: std::time::Duration = std::time::Duration::from_secs(60);
/// How long between remote sweeps after the first.
const REMOTE_SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);
/// How long a sweep waits for one remote check before it moves on.
const REMOTE_READ_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The live checks a remote sweep asks: every one whose read crosses to
/// another host ([`crag_core::spec::is_remote_read`]) — `http` and `port`
/// checks whose host is not this device's loopback.
fn remote_checks(store: &Store) -> Result<Vec<crag_core::store::Check>> {
    Ok(store
        .live_checks()?
        .into_iter()
        .filter(|c| crag_core::spec::is_remote_read(c.kind, &c.spec))
        .collect())
}

/// Ask every remote check on a cadence: [`REMOTE_FIRST_SWEEP`] after boot,
/// then every [`REMOTE_SWEEP_EVERY`].
///
/// Delivery never asks a remote check (it runs on every user turn, and a
/// network read there costs another host's latency and rate limit), so this
/// is the one place remote checks are asked.
async fn remote_sweeps(app: App) {
    tokio::time::sleep(REMOTE_FIRST_SWEEP).await;
    loop {
        sweep_remote(&app).await;
        tokio::time::sleep(REMOTE_SWEEP_EVERY).await;
    }
}

/// One sweep: the remote checks one at a time, each through
/// `ask_and_record_locked` on a blocking thread, so the network read holds
/// no lock and only the record takes the write mutex. The sweep waits at most
/// [`REMOTE_READ_WAIT`] for each; a read still running then finishes on its
/// own thread and records when it does. Prints one line with the counts.
async fn sweep_remote(app: &App) {
    let started = std::time::Instant::now();
    let listed = {
        let app = app.clone();
        tokio::task::spawn_blocking(move || remote_checks(&Store::open_readonly(&app.db)?)).await
    };
    let checks = match listed {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            eprintln!("crag: remote sweep could not list checks: {e:#}");
            return;
        }
        Err(e) => {
            eprintln!("crag: remote sweep could not list checks: {e}");
            return;
        }
    };
    let (mut recorded, mut late, mut failed) = (0usize, 0usize, 0usize);
    for check in &checks {
        let (app2, check) = (app.clone(), check.clone());
        let asked = tokio::task::spawn_blocking(move || -> Result<bool> {
            let store = Store::open_readonly(&app2.db)?;
            let resolver = app2.resolver(&store);
            let answered = crag_core::ask_and_record_locked(
                &app2.write,
                &resolver,
                &app2.device,
                &check,
                &Session::default(),
            )?;
            Ok(answered.is_some())
        });
        match tokio::time::timeout(REMOTE_READ_WAIT, asked).await {
            Ok(Ok(Ok(true))) => recorded += 1,
            Ok(Ok(Ok(false))) => {}
            Ok(Ok(Err(_)) | Err(_)) => failed += 1,
            Err(_) => late += 1,
        }
    }
    eprintln!(
        "crag: remote sweep: {}: {recorded} recorded, {late} still reading after {} s, \
         {failed} failed, in {} s",
        crag_core::verdict::plural(checks.len(), "remote check"),
        REMOTE_READ_WAIT.as_secs(),
        started.elapsed().as_secs()
    );
}

/// The vector for `text`, computed off the async workers — or `None` when no
/// model is loaded or it fails. Never an error: a save or a recall without a
/// vector is still a save or a recall.
async fn vector_for(app: &App, text: String, query: bool) -> Option<Vec<f32>> {
    let sem = app.semantic.get()?.clone();
    tokio::task::spawn_blocking(move || {
        if query {
            sem.embed_query(&text)
        } else {
            sem.embed(&[text]).map(|mut v| v.remove(0))
        }
    })
    .await
    .ok()?
    .map_err(|e| eprintln!("crag: embedding failed: {e:#}"))
    .ok()
}

async fn health(State(app): State<App>) -> impl IntoResponse {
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
    })
}

// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SaveIn {
    /// The story of a new note. Required when `source_id` is absent.
    #[serde(default)]
    story: Option<String>,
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

fn default_type() -> String {
    "decision".into()
}

/// `save(note, refs)`: declare relations on a note that already exists. The
/// note's story is never touched; each ref is an edge dated now, and a
/// `replaces` replaces the named note exactly as at save.
fn declare_on_note(app: &App, id: i64, body: &SaveIn) -> (StatusCode, Json<serde_json::Value>) {
    use crag_core::refs::Relation;
    if body.story.is_some() || body.source_id.is_some() || body.files.is_some() {
        return fail("note takes refs only: it declares relations on a note that exists");
    }
    let Some(v) = body.refs.as_ref() else {
        return fail(
            "note needs refs: [{\"note\": N, \"rel\": \"replaces|builds_on|see|unrelated\"}]",
        );
    };
    let refs = match crag_core::refs::structured(v) {
        Ok(r) if !r.is_empty() => r,
        Ok(_) => return fail("refs is empty: name the notes it relates to"),
        Err(reason) => return fail(reason),
    };
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(crag_core::source::head(&conn, id), Ok(Some(s)) if s.origin == crag_core::Origin::Ledger)
    {
        return fail(format!("there is no note #{id}"));
    }
    if let Some(r) = refs.iter().find(|r| r.id == id) {
        return fail(format!("#{} cannot relate to itself", r.id));
    }
    match crag_core::refs::refusal(&conn, &refs) {
        Ok(None) => {}
        Ok(Some(reason)) => return fail(reason),
        Err(e) => return fail(e),
    }
    for r in refs.iter().filter(|r| r.relation == Relation::Supersedes) {
        if let Err(e) = crag_core::source::supersede(&conn, id, r.id) {
            return fail(e);
        }
    }
    if let Err(e) = crag_core::refs::declare_on(&conn, id, &refs) {
        return fail(e);
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "ok": true, "source_id": id, "created": false, "refs": refs })),
    )
}

/// Write a note, or add checks to one that exists.
///
/// `save` only ever touches a `ledger` source: with a `story` it creates one;
/// with a `source_id` it adds checks to that one. A `repo` source is refused
/// by origin — its checks are what its lines say, and arrive through
/// `propose`. There is no way to name a repo source here otherwise.
async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<SaveIn>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    if let Some(id) = body.note {
        return declare_on_note(&app, id, &body).into_response();
    }
    // A new note's vector is computed before the write lock is taken, so a
    // slow model never holds up another writer; it is stored under the lock
    // right after the note, and is simply absent if there is no model.
    let vector = match (body.source_id, body.story.as_deref()) {
        (None, Some(story)) => {
            vector_for(&app, embed::text_of(story, body.tags.as_deref()), false).await
        }
        _ => None,
    };
    let session = session_of(&headers);
    let created = body.source_id.is_none();
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let roots = DeviceRoots::load(app.roots.as_deref());
    let resolve = |p: &str| roots.resolve(&store, p);

    let mut refs: Vec<crag_core::refs::Ref> = Vec::new();
    let mut files: Vec<crag_core::files::Declared> = Vec::new();
    let mut superseded: Vec<i64> = Vec::new();
    let id = match (body.source_id, body.story.as_deref()) {
        (Some(_), Some(_)) => {
            return fail(
                "give a story for a new note or a source_id to add checks to one, not both",
            )
            .into_response()
        }
        (None, None) => return fail("a new note needs a story").into_response(),
        (Some(id), None) => match crag_core::source::head(&conn, id) {
            Ok(Some(src)) if src.origin == crag_core::Origin::Repo => {
                return fail(format!(
                    "source {id} is an instruction file ({}); its checks come from its lines: \
                     propose the section instead",
                    src.path.unwrap_or_default()
                ))
                .into_response();
            }
            Ok(Some(_)) => id,
            Ok(None) => {
                return fail(format!(
                    "source {id} does not exist: nothing to add a check to"
                ))
                .into_response()
            }
            Err(e) => return fail(e).into_response(),
        },
        (None, Some(story)) => {
            let project = project_or_standing(body.project.as_deref(), &headers, &store, &roots);
            // The agent states how the note relates to the ones it was
            // shown, in the story's refs line; crag records exactly that and
            // infers no relation from words. A story without one is refused,
            // naming what this session was shown.
            use crag_core::refs::{Ref, Relation};
            let given = body.refs.as_ref().map(|v| {
                if crag_core::refs::has_line(story) {
                    Err(
                        "the story has a refs line and refs are given as the field: \
                         give relations only in refs; the story is never read for them"
                            .to_string(),
                    )
                } else if body.files.is_none() {
                    Err(
                        "files is missing: list the files the note is about, from the \
                         repository root as `git status` shows them, or [] for none"
                            .to_string(),
                    )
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
                    let shown = shown_to(&conn, &headers, &session);
                    log_attempt(
                        &conn,
                        &headers,
                        &session,
                        crag_core::refs::Attempt::of_parse_error(&reason),
                        Default::default(),
                    );
                    return fail(format!("{reason}.{}", shown_sentence(&shown))).into_response();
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
                        &conn,
                        &headers,
                        &session,
                        crag_core::refs::Attempt::BadRef,
                        Default::default(),
                    );
                    return fail(format!(
                        "supersedes is {b} and the refs line supersedes {}: \
                         name #{b} in the refs line",
                        ids(&replacing)
                    ))
                    .into_response();
                }
            }
            // Every file is resolved now, the way git names it, or the save
            // is refused: a path nothing can be said of is never kept.
            let mut given_files: Option<Vec<crag_core::files::Declared>> = None;
            if let Some(paths) = &body.files {
                let mut out: Vec<crag_core::files::Declared> = Vec::new();
                for p in paths {
                    match crag_core::files::declare(p, folder_of(&headers)) {
                        Ok(d) if out.iter().any(|o| o.repo == d.repo && o.rel == d.rel) => {}
                        Ok(d) => out.push(d),
                        Err(reason) => {
                            log_attempt(
                                &conn,
                                &headers,
                                &session,
                                crag_core::refs::Attempt::BadFile,
                                Default::default(),
                            );
                            return fail(reason).into_response();
                        }
                    }
                }
                given_files = Some(out);
            }
            // Every note in the whole ledger close to this one by meaning
            // must have a declared relation: crag asks, the agent declares,
            // nothing is inferred. A refused save stores nothing.
            match crag_core::refs::refusal(&conn, &declared) {
                Ok(None) => {}
                Ok(Some(reason)) => {
                    log_attempt(
                        &conn,
                        &headers,
                        &session,
                        crag_core::refs::Attempt::BadRef,
                        Default::default(),
                    );
                    return fail(reason).into_response();
                }
                Err(e) => return fail(e).into_response(),
            }
            superseded = declared
                .iter()
                .filter(|r| r.relation == Relation::Supersedes)
                .map(|r| r.id)
                .collect();
            match crag_core::save_note(
                &conn,
                story,
                project.as_deref(),
                &body.r#type,
                body.tags.as_deref(),
                superseded.first().copied(),
            ) {
                Ok(id) => {
                    for old in superseded.iter().skip(1) {
                        if let Err(e) = crag_core::source::supersede(&conn, id, *old) {
                            eprintln!("crag: note {id} replacing #{old} failed: {e:#}");
                        }
                    }
                    if let Err(e) = crag_core::refs::record(&conn, id, &declared) {
                        eprintln!("crag: recording note {id}'s refs failed: {e:#}");
                    }
                    refs = declared;
                    if let Some(folder) = folder_of(&headers) {
                        if let Err(e) = crag_core::refs::mark_shown(&conn, folder, &[id]) {
                            eprintln!("crag: recording note {id} as shown failed: {e:#}");
                        }
                    }
                    // The files the refs line declares, as they are now: what
                    // a later delivery says changed since is computed from git.
                    let folder = folder_of(&headers);
                    files = match given_files {
                        Some(f) => f,
                        None => crag_core::refs::files(story)
                            .iter()
                            .map(|f| crag_core::files::snapshot(f, folder))
                            .collect(),
                    };
                    if let Err(e) = crag_core::files::record(&conn, id, &files) {
                        eprintln!("crag: recording note {id}'s files failed: {e:#}");
                    }
                    if let (Some(v), Some(sem)) = (vector, app.semantic.get()) {
                        match embed::store(&conn, id, sem.model(), &v) {
                            Ok(()) => sem.put(id, v),
                            Err(e) => eprintln!("crag: storing note {id}'s vector failed: {e:#}"),
                        }
                    }
                    id
                }
                Err(e) => return fail(e).into_response(),
            }
        }
    };

    let (note_project, story) = crag_core::source::head(&conn, id)
        .ok()
        .flatten()
        .map(|s| (s.project, s.text))
        .unwrap_or_default();
    drop(conn);

    // `refs: none` from a session that was shown notes is said back with
    // them: the agent may have missed a relation. crag does not judge which.
    // A ref to a note never shown where the agent works may be a number
    // misremembered: said back, never refused, since it exists.
    let (unreferenced, unshown) = if created {
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        let found = if refs.is_empty() {
            let mut shown = shown_to(&conn, &headers, &session);
            shown.retain(|n| *n != id);
            (shown, Vec::new())
        } else {
            let unshown = folder_of(&headers)
                .and_then(|f| crag_core::refs::unshown(&conn, f, &refs).ok())
                .unwrap_or_default();
            (Vec::new(), unshown)
        };
        log_attempt(
            &conn,
            &headers,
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
    Json(reply).into_response()
}

#[derive(Deserialize)]
struct RecallIn {
    /// What to search for. Required when `check_id` is absent.
    #[serde(default)]
    query: Option<String>,
    /// One check to explain in full, instead of searching.
    #[serde(default)]
    check_id: Option<i64>,
    /// One note whole, instead of searching.
    #[serde(default)]
    source_id: Option<i64>,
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
    /// sent within it: a check not read again in time is delivered with its
    /// last reading, dated. Absent, or more than [`RECALL_WAIT`], that.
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
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<RecallIn>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    let query = match (None::<i64>, body.source_id, body.query.as_deref()) {
        (None, Some(source_id), None) => return whole_note(&app, &headers, source_id),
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
    let until = started + wait.saturating_sub(REPLY_MARGIN);
    let query = query.to_string();
    // A query the model cannot embed in its share of the wait is ranked by
    // words alone.
    let query_vector = tokio::time::timeout(wait / 4, vector_for(&app, query.clone(), true))
        .await
        .ok()
        .flatten();
    let embed_ms = started.elapsed().as_millis();
    // Ranking and reading touch the disk and git: off the async workers, so
    // one slow recall never holds up a tool call's record.
    let app2 = app.clone();
    match tokio::task::spawn_blocking(move || {
        search(
            &app2,
            &headers,
            &body,
            &query,
            query_vector,
            started,
            embed_ms,
            until,
        )
    })
    .await
    {
        Ok(r) => r,
        Err(e) => fail(format!("recall failed: {e}")).into_response(),
    }
}

/// A recall's search, ranked and with each delivered note's checks read
/// again until `until`.
#[allow(clippy::too_many_arguments)]
fn search(
    app: &App,
    headers: &HeaderMap,
    body: &RecallIn,
    query: &str,
    query_vector: Option<Vec<f32>>,
    started: std::time::Instant,
    embed_ms: u128,
    until: std::time::Instant,
) -> axum::response::Response {
    let session = session_of(headers);
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let scope = if body.projects.is_empty() {
        crag_core::Scope::project(
            project_or_standing(
                body.project.as_deref(),
                headers,
                &store,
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
    let pool = body
        .limit
        .saturating_add(body.limit / 2 + 1)
        .min(RERANK_POOL_CAP);
    // Every folder is searched: what one project needs was often learnt in
    // another (30% of real prompts needed a note from another project). The
    // projects the caller stands in only rank, [`NEAR`] times, below.
    let near = scope.projects().to_vec();
    let recalled = match embed::recall(store.conn(), meaning, query, &crag_core::Scope::All, pool) {
        Ok(r) => r,
        Err(e) => return fail(e).into_response(),
    };
    let ranking = match recalled.ranking {
        embed::Ranking::FtsEmbed => "words+meaning",
        embed::Ranking::Fts => "words",
    };
    let hits = &recalled.hits;
    let rank_ms = started.elapsed().as_millis() - embed_ms;

    let mut out: Vec<(f64, serde_json::Value)> = Vec::with_capacity(hits.len());
    for h in hits {
        let (mut hit, rank) = hit_json(h);
        let here = near.is_empty()
            || h.project
                .as_deref()
                .is_none_or(|p| p.is_empty() || near.iter().any(|n| n == p));
        let rank = if here { rank * NEAR } else { rank };
        // What was saved after this note about the same things: said with
        // the note, never as a verdict on it.
        if let Ok(later) = crag_core::later::later(store.conn(), h.id, 3) {
            if !later.is_empty() {
                hit["later"] = serde_json::json!(later);
            }
        }
        // What this note named in its refs line, in those notes' own words:
        // a replaced note is not searched, so its old value travels here.
        if let Ok(earlier) =
            crag_core::later::earlier(store.conn(), h.id, 3, EARLIER_CHARS, Some(query))
        {
            if !earlier.is_empty() {
                hit["earlier"] = serde_json::json!(earlier);
            }
        }
        let since: Vec<String> = crag_core::files::of_note(store.conn(), h.id)
            .unwrap_or_default()
            .iter()
            .filter_map(crag_core::files::since)
            .collect();
        if !since.is_empty() {
            hit["files_since"] = serde_json::json!(since);
        }
        if let Some(sid) = session.session_id.as_deref() {
            mark_delivered(&store, sid, &mut hit);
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
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.truncate(body.limit);
    if !body.reports_shown {
        // A hit and every note its later line names were put in front of
        // the agent.
        let ids: Vec<i64> = out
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
        mark_shown(app, headers, &ids);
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
    let seen: Vec<serde_json::Value> =
        crag_core::observe::search(store.conn(), query, near.as_deref(), body.limit)
            .unwrap_or_default()
            .into_iter()
            .map(|f| {
                serde_json::json!({
                    "id": f.observation.id,
                    "seen_at": f.observation.seen_at,
                    "folder": f.observation.folder,
                    "seen": f.observation.seen,
                    "tool": f.observation.tool,
                    "subject": f.observation.subject,
                    "snippet": f.snippet,
                })
            })
            .collect();
    let mut reply = serde_json::json!({
        "ok": true,
        "query": query,
        "project": project,
        "projects": scope.projects(),
        "checked": crag_core::clock::now_minute(),
        "ranking": ranking,
        "elapsed_ms": elapsed_ms,
        "hits": out.into_iter().map(|(_, h)| h).collect::<Vec<_>>(),
        "seen": seen,
    });
    Json(reply).into_response()
}

/// How much a note of a project the caller stands in outranks one of another
/// project. Measured on the replay benchmark (`study/retrieval`, 188 real
/// prompts): every project at x2 found the needed note in the top 10 48% of
/// the time, against 45% for searching the caller's projects alone.
const NEAR: f64 = 2.0;

/// Set `"delivered": true` on each statement of `hit` this session was
/// already shown with the fact it has now.
fn mark_delivered(store: &Store, session_id: &str, hit: &mut serde_json::Value) {
    let Some(statements) = hit["statements"].as_array_mut() else {
        return;
    };
    for s in statements {
        let (Some(id), Some(fact)) = (s["check_id"].as_i64(), s["fact"].as_str()) else {
            continue;
        };
        let was = crag_core::store::acted::last_shown(
            store.conn(),
            session_id,
            id,
            crag_core::store::acted::Surface::Prompt,
        )
        .ok()
        .flatten();
        if was.as_deref() == Some(fact) {
            s["delivered"] = serde_json::json!(true);
        }
    }
}

/// The most candidates one recall re-reads and re-ranks.
const RERANK_POOL_CAP: usize = 24;

/// The longest a recall takes to reply, embedding, ranking and re-reading
/// together; a caller may ask for less.
const RECALL_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// What a recall keeps back from its wait for writing the reply and
/// sending it.
const REPLY_MARGIN: std::time::Duration = std::time::Duration::from_millis(150);

/// The most time a call for one note or one check spends reading its checks
/// again.
const REREAD_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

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

/// One recall hit: how many of its statements have each fact, its
/// statements, and the first of its story, never the whole of it, which
/// `recall(source_id=N)` returns. The second value is its rank: the hit's
/// score, halved for being dated or superseded, and again when none of its
/// statements holds.
fn hit_json(h: &crag_core::Hit) -> (serde_json::Value, f64) {
    let historical = historical_of(h);
    // A note is ranked by how well it answers the query, and lower when it
    // was replaced by a newer one.
    let rank =
        h.fused.unwrap_or(h.score) * crag_core::recall::demotion(false, h.superseded_by_newer);
    let story = crate::hook::excerpt(&h.content, STORY_CHARS);
    let mut hit = serde_json::json!({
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

/// How much of a note's story a recall hit carries.
const STORY_CHARS: usize = 300;

/// `recall(source_id=N)`: one note whole (its story, what it stands as,
/// every statement as a hit carries it, the coverage of its lines) or, for
/// an instruction file's source, its path and statements, never the file.
fn whole_note(app: &Engine, headers: &HeaderMap, source_id: i64) -> axum::response::Response {
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let source = match crag_core::source::head(store.conn(), source_id) {
        Ok(Some(s)) => s,
        Ok(None) => return fail(format!("no note or file with id {source_id}")).into_response(),
        Err(e) => return fail(e).into_response(),
    };
    if source.origin == crag_core::Origin::Ledger {
        mark_shown(app, headers, &[source_id]);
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
                    let named: Vec<i64> = later.iter().map(|l| l.id).collect();
                    mark_shown(app, headers, &named);
                    out["later"] = serde_json::json!(later);
                }
            }
            if let Ok(earlier) =
                crag_core::later::earlier(store.conn(), source.id, 5, EARLIER_CHARS, None)
            {
                if !earlier.is_empty() {
                    let named: Vec<i64> = earlier.iter().map(|e| e.id).collect();
                    mark_shown(app, headers, &named);
                    out["earlier"] = serde_json::json!(earlier);
                }
            }
            out["tags"] = serde_json::json!(tags);
            if let Some(why) = historical {
                out["historical"] = serde_json::json!(why);
            }
            if let Ok(Some(c)) = crag_core::instruction::site::statement_coverage(
                store.conn(),
                source.id,
                &source.text,
            ) {
                out["coverage"] = serde_json::json!(c);
            }
        }
    }
    Json(out).into_response()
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

/// One checkout a reconcile pass asks: the checks git selected in it, and
/// the HEAD that becomes its watermark once every one of them is recorded.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ReconcileRepo {
    /// This checkout's token ([`crag_core::lane_binding`]): the watermark
    /// this pass writes is the one the next arrival from it compares.
    pub(crate) lane: String,
    pub(crate) repo_path: String,
    /// HEAD as it was observed. Recorded as the new watermark only after
    /// every check below has been asked, so a crash mid-reconcile leaves the
    /// watermark exactly where it was: the next arrival simply asks again
    /// rather than silently skipping whatever came in between.
    pub(crate) head: String,
    pub(crate) check_ids: Vec<i64>,
}

#[cfg(test)]
#[derive(Deserialize)]
struct ReconcileIn {
    #[serde(default)]
    repos: Vec<ReconcileRepo>,
}

/// `/reconcile`, which only a test calls: one reconcile pass over the
/// checkouts and checks it names, replying with the readings that moved.
#[cfg(test)]
async fn reconcile(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<ReconcileIn>,
) -> impl IntoResponse {
    match reconcile_repos(&app, &body.repos, &session_of(&headers)) {
        Ok(news) => Json(serde_json::json!({ "ok": true, "news": news })).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

/// Ask what git triggered, and only then say the watermark has moved.
///
/// Not one of the five calls: an agent never reaches this. The daemon runs it
/// itself ([`crate::arrival`]) when a call arrives from a checkout whose
/// HEAD differs from its watermark. The "single consistent snapshot of what
/// just moved" this reconciles against is `checks = store.live_checks()`
/// below, read once before the loop: that is what fixes the question set,
/// not how long the write mutex is held. The mutex itself is taken per
/// check (`ask_and_record_locked`) and once more per repo for the
/// watermark: nothing here needs the READ half of asking a check to happen
/// under the lock, and the git trigger can wake many repos' worth of checks
/// at once.
///
/// Returns the readings that moved (`changed`), each as `{check_id, label,
/// claim, verdict, outcome, state, found}`, and rewrites the status block of
/// every instruction file whose answer moved.
pub(crate) fn reconcile_repos(
    app: &Engine,
    repos: &[ReconcileRepo],
    session: &Session,
) -> Result<Vec<serde_json::Value>> {
    let store = Store::open_readonly(&app.db)?;
    let resolver = app.resolver(&store);
    let checks = store.live_checks()?;
    let roots = DeviceRoots::load(app.roots.as_deref());

    let mut news = Vec::new();
    // Every source with at least one answer that moved this pass, so its
    // status block gets rewritten once reconcile is done: the fast loop's
    // half of the promise that a verdict lands in the file, not
    // just in the ledger. A check that came back `same` gives no reason to
    // write, and writing anyway would put a changed "checked at" timestamp
    // in the file on every pass that found nothing, a diff nobody made.
    let mut sources_to_refresh: std::collections::BTreeSet<i64> = std::collections::BTreeSet::new();
    for repo in repos {
        // Advanced LAST, and only if every check asked for this repo actually
        // got recorded. `ask_and_record` returns `Err` only on a DATABASE
        // failure while writing the answer, never on the check's own reader
        // finding nothing, which is a normal `missing` or `stale` reading
        // inside `Ok(Some(_))`. A DB failure means this check was NOT
        // recorded, so advancing the watermark past it would retire the
        // question that triggered this reconcile without it ever having been
        // asked.
        let mut repo_ok = true;
        for id in &repo.check_ids {
            let Some(check) = checks.iter().find(|c| c.id == *id) else {
                continue;
            };
            match crag_core::ask_and_record_locked(
                &app.write,
                &resolver,
                &app.device,
                check,
                session,
            ) {
                Ok(Some(recorded)) => {
                    // Only a reading that moved is news: `same` is the
                    // promise being kept, and `first` has nothing to compare.
                    if recorded.state == crag_core::State::Changed {
                        news.push(serde_json::json!({
                            "check_id": check.id, "label": check.label,
                            "claim": check.asks,
                            "fact": crag_core::fact::Fact::of(
                                !check.kind.is_readable(),
                                check.anchored(),
                                recorded.trusted,
                                recorded.verdict,
                                false,
                            )
                            .as_str(),
                            "outcome": recorded.outcome.as_str(),
                            "state": recorded.state.as_str(),
                            "found": recorded.found,
                        }));
                    }
                    // The file is refreshed on a wider set than `news`: the
                    // epoch rule records a returning address as `first`, not
                    // `changed`, so a target that was `missing` (and rendered
                    // STALE) coming back is not news but still has to clear
                    // STALE from the file. Otherwise the block can assert rot
                    // and never retract it, waiting on a `/propose` that
                    // nothing here would ever trigger.
                    if recorded.state != crag_core::State::Same {
                        sources_to_refresh.insert(check.source_id);
                    }
                }
                // Not a readable kind at all: cannot happen for anything the
                // git trigger selects, but not this pass's business to assert
                // that; skip rather than fail the whole repo over it.
                Ok(None) => {}
                Err(_) => repo_ok = false,
            }
        }
        if repo_ok {
            let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
            Store::set_watermark(
                &conn,
                &repo.lane,
                std::path::Path::new(&repo.repo_path),
                &repo.head,
            )?;
        }
    }
    for source_id in sources_to_refresh {
        write_status_block(&store, &app.write, &roots, &app.device, source_id);
    }
    Ok(news)
}

/// What a person calls the source a check belongs to: an instruction file's
/// path, or `note #<id>`.
pub(crate) fn source_label(store: &Store, source_id: i64) -> String {
    match crag_core::source::head(store.conn(), source_id) {
        Ok(Some(s)) if s.origin == crag_core::Origin::Repo => {
            s.path.unwrap_or_else(|| format!("file #{source_id}"))
        }
        _ => format!("note #{source_id}"),
    }
}

/// `/first-prompt`: the first prompt of a session id arrived. The daemon
/// records the session, links the conversation it resumes when the payload
/// says so, and answers the previous session's `session` checks, replying
/// with every trusted rule it broke, once ([`crate::arrival::first_prompt`]).
async fn first_prompt(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<crate::arrival::FirstPrompt>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    let caller = session_of(&headers);
    match crate::arrival::first_prompt(&app, &caller, &body) {
        Ok(broken) => {
            // Where the last session left off: the newest session record of
            // the projects the prompt stands in, opened, never whole.
            let handoff = Store::open_readonly(&app.db)
                .ok()
                .and_then(|s| crag_core::recall::latest_handoff(s.conn(), &body.projects).ok())
                .flatten()
                // A handoff older than this is history, not where the last
                // session left off: it is found by asking, never handed over.
                .filter(|(_, _, created, _)| {
                    crag_core::clock::unix_seconds(created).is_some_and(|t| {
                        crag_core::clock::unix_seconds(&crag_core::store::record::utcnow_iso())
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
            // What asks for action in these projects and no session has
            // been shown yet, worst first: a first prompt is where it is
            // handed over, so no fact waits for a prompt that happens to
            // recall its note.
            let pending = Store::open_readonly(&app.db)
                .ok()
                .and_then(|s| {
                    let w = app.write.lock().unwrap_or_else(|e| e.into_inner());
                    crag_core::store::acted::tally_cached(&s, &app.device, &w).ok()
                })
                .map(|t| {
                    let mine: Vec<_> = t
                        .unseen
                        .into_iter()
                        .filter(|p| {
                            p.project
                                .as_deref()
                                .is_some_and(|p| body.projects.iter().any(|b| b == p))
                        })
                        .collect();
                    serde_json::json!({
                        "total": mine.len(),
                        "shown": mine.iter().take(PENDING_AT_FIRST_PROMPT).map(|p| serde_json::json!({
                            "check_id": p.check_id,
                            "source_id": p.source_id,
                            "fact": p.fact.as_str(),
                            "claim": p.claim,
                        })).collect::<Vec<_>>(),
                    })
                });
            let unread = Store::open_readonly(&app.db)
                .ok()
                .map(|s| unread_instructions(s.conn(), &body))
                .unwrap_or_default();
            Json(serde_json::json!({
                "ok": true, "broken": broken, "handoff": handoff, "pending": pending,
                "unread": unread,
            }))
            .into_response()
        }
        Err(e) => fail(e).into_response(),
    }
}

/// The instruction files of the repository a first prompt stands in that
/// still have statements no `propose` has answered, each with how many: what
/// the session is asked to check, so a file's lines are verified from the
/// first session on, not only once an agent thinks of it.
fn unread_instructions(
    conn: &rusqlite::Connection,
    body: &crate::arrival::FirstPrompt,
) -> Vec<serde_json::Value> {
    let (Some(project), Some(cwd)) = (body.projects.first(), body.cwd.as_deref()) else {
        return Vec::new();
    };
    crag_core::instruction::scan(std::path::Path::new(cwd))
        .iter()
        .filter_map(|file| {
            let unread = crag_core::instruction::unread_sections(conn, project, file);
            let statements: usize = file
                .sections
                .iter()
                .filter(|s| unread.contains(&s.hash))
                .map(|s| s.statements.len())
                .sum();
            (statements > 0).then(|| {
                serde_json::json!({ "project": project, "path": file.path, "statements": statements })
            })
        })
        .collect()
}

/// The most never-shown facts asking for action one first prompt hands over.
const PENDING_AT_FIRST_PROMPT: usize = 3;

/// The oldest handoff a first prompt still hands over, in days.
const HANDOFF_MAX_AGE_DAYS: i64 = 14;

/// How much of the last session's handoff a first prompt carries.
const HANDOFF_CHARS: usize = 600;

/// A call arrived. When the daemon maintains its ledger, the work no caller
/// waits for runs beside it, on a blocking thread: the checkout the call
/// came from is reconciled when its HEAD moved, and sessions gone quiet
/// have their `session` checks answered ([`crate::arrival::arrived`]).
fn on_arrival(app: &App, headers: &HeaderMap) {
    if !app.maintains {
        return;
    }
    let cwd = headers
        .get(CWD_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|c| !c.trim().is_empty())
        .map(PathBuf::from);
    let app = app.clone();
    tokio::task::spawn_blocking(move || crate::arrival::arrived(&app, cwd.as_deref()));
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
    #[serde(default)]
    elapsed_ms: Option<i64>,
}

/// `/sighting`: record one hook run in `harness_sightings`. The hook is a
/// relay and writes nothing itself; this is where its run is counted.
async fn sighting(State(app): State<App>, Json(body): Json<SightingIn>) -> impl IntoResponse {
    use crag_core::harness::Reading;
    let reading = match body.reading.as_deref() {
        Some("understood") => Some(Reading::Understood),
        Some("subjectless") => Some(Reading::Subjectless),
        Some("not_understood") => Some(Reading::NotUnderstood),
        _ => None,
    };
    let now = crag_core::store::record::utcnow_iso();
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    let recorded = (|| -> anyhow::Result<()> {
        if let Some(r) = reading {
            crag_core::harness::record(
                &conn,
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
                &conn,
                &body.harness,
                &body.event,
                reading.is_none(),
                &now,
            )?;
        }
        if let Some(ms) = body.elapsed_ms {
            crag_core::harness::record_elapsed(&conn, &body.harness, &body.event, ms)?;
        }
        Ok(())
    })();
    match recorded {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

#[derive(Deserialize)]
struct DeliveredIn {
    session_id: String,
    /// `(check_id, fact)` for each statement the prompt block showed.
    #[serde(default)]
    statements: Vec<(i64, String)>,
    /// The notes the prompt block showed.
    #[serde(default)]
    notes: Vec<i64>,
}

/// `/delivered`: record what a prompt block put in front of a session, so
/// the same statement with the same fact is not shown to it again.
async fn delivered(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<DeliveredIn>,
) -> impl IntoResponse {
    mark_shown(&app, &headers, &body.notes);
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    let now = crag_core::store::record::utcnow_iso();
    let wrote = (|| -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        for (check_id, fact) in &body.statements {
            if let Some(f) = crag_core::fact::Fact::parse(fact) {
                crag_core::store::acted::record(
                    &tx,
                    &body.session_id,
                    *check_id,
                    f,
                    crag_core::store::acted::Surface::Prompt,
                    &now,
                )
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
            }
        }
        for note in &body.notes {
            tx.execute(
                "INSERT OR IGNORE INTO notes_shown (session_id, note_id, shown_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![body.session_id, note, now],
            )?;
        }
        tx.commit()
    })();
    match wrote {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

#[derive(Deserialize)]
struct ShownIn {
    session_id: String,
    check_id: i64,
    /// The fact the line named, for the delivery log; an older hook omits it.
    #[serde(default)]
    fact: Option<String>,
}

/// `/shown`: mark that a post-tool line of a session named a check, and say
/// whether this was the first time.
async fn shown(State(app): State<App>, Json(body): Json<ShownIn>) -> impl IntoResponse {
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    let now = crag_core::store::record::utcnow_iso();
    // The line is printed only the first time a session's post-tool hook
    // names the check; that first naming is the delivery logged.
    let first = (|| -> anyhow::Result<bool> {
        let surface = crag_core::store::acted::Surface::PostTool;
        if crag_core::store::acted::last_shown(&conn, &body.session_id, body.check_id, surface)?
            .is_some()
        {
            return Ok(false);
        }
        let fact = body
            .fact
            .as_deref()
            .and_then(crag_core::fact::Fact::parse)
            .unwrap_or(crag_core::fact::Fact::Unknown);
        crag_core::store::acted::record(
            &conn,
            &body.session_id,
            body.check_id,
            fact,
            surface,
            &now,
        )?;
        Ok(true)
    })();
    match first {
        Ok(first) => Json(serde_json::json!({ "ok": true, "first": first })).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

async fn touch(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<crag_core::read::tool_log::Touch>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    match crag_core::read::tool_log::record_touch(&conn, &body) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => fail(e).into_response(),
    }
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
async fn before(State(app): State<App>, Json(body): Json<BeforeIn>) -> impl IntoResponse {
    let app2 = app.clone();
    let said = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let store = Store::open_readonly(&app2.db)?;
        let mut lines: Vec<String> = Vec::new();
        for path in body.paths.iter().take(8) {
            let abs = std::path::Path::new(path);
            for note in crag_core::files::notes_declaring(store.conn(), abs, BEFORE_NOTES)? {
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
                                    crag_core::observe::anchored(&crag_core::paths::slash(abs))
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
    })
    .await;
    match said {
        Ok(Ok(say)) => Json(serde_json::json!({ "ok": true, "say": say })).into_response(),
        Ok(Err(e)) => fail(e).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

/// Append one observation to the stream ([`crag_core::observe`]), under the
/// daemon's writer like every other write.
async fn observe(
    State(app): State<App>,
    Json(body): Json<crag_core::observe::Observation>,
) -> impl IntoResponse {
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    match crag_core::observe::record(&conn, &body) {
        Ok(id) => Json(serde_json::json!({ "ok": true, "id": id })).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

/// write the status block for one `repo` source between its own
/// markers, and nowhere else.
///
/// Shared between `/propose`, which calls this every time it admits, and
/// `/reconcile`, which calls it only for a source whose fast-loop answer
/// actually moved this call — see the comment at that call site for why
/// "every reconcile" would be wrong. A `ledger` source has no file and is
/// skipped.
///
/// What the ledger says about the source is read under the write mutex, so
/// no answer lands between two of those reads; the mutex is released before
/// the root is resolved, the file is read, a stale check's cause is
/// attributed in git, and the block is written. The file is replaced whole,
/// never left half-written.
pub(crate) fn write_status_block(
    store: &Store,
    write: &Mutex<rusqlite::Connection>,
    roots: &DeviceRoots,
    device: &str,
    source_id: i64,
) -> bool {
    let gathered = {
        let _writer = write.lock().unwrap_or_else(|e| e.into_inner());
        (|| -> Option<_> {
            let src = crag_core::source::head(store.conn(), source_id).ok()??;
            let path = match src.origin {
                crag_core::Origin::Repo => src.path?,
                crag_core::Origin::Ledger => return None,
            };
            let project = src.project?;
            let snapshot =
                crag_core::instruction::status::snapshot(store, source_id, device).ok()?;
            Some((project, path, snapshot))
        })()
    };
    let Some((project, path, snapshot)) = gathered else {
        return false;
    };
    (|| -> Option<()> {
        // Resolving the root touches the filesystem, so it waits for the
        // mutex to be released too.
        let root = roots.resolve(store, &project)?;
        let full = root.join(&path);
        let read = std::fs::read_to_string(&full).ok()?;
        // The slow part — attributing stale checks to a commit — runs
        // against the file as read.
        let entries = snapshot.entries(&crag_core::instruction::status::FileView {
            root: &root,
            text: &read,
        });
        let checked = crag_core::store::record::utcnow_iso();
        let head = crag_core::identity::head_short(&root).unwrap_or_default();
        // The block goes into the file as it is NOW: a person may have edited
        // it while the entries were computed, and nothing outside the markers
        // is crag's to write.
        let current = std::fs::read_to_string(&full).ok()?;
        let next = snapshot.place(&current, &entries, &checked[..16], &head);
        if next != current {
            crag_core::instruction::status::write_atomic(&full, &next).ok()?;
        }
        crag_core::instruction::manifest::write(&root, &snapshot, &path, &next).ok()
    })()
    .is_some()
}

/// What one `propose` call answers: an instruction file in a repository, or
/// a note's story in the ledger.
enum Proposing {
    Repo { root: PathBuf, path: String },
    Note { id: i64 },
}


fn roots_file(db: &std::path::Path) -> Option<PathBuf> {
    let f = db.parent()?.join(".project-roots.toml");
    f.exists().then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        file: PathBuf,
        db: PathBuf,
    }

    fn bed(tag: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("crag-daemon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let file = dir.join("subject.txt");
        std::fs::write(&file, "the daemon binds loopback only\n").unwrap();
        let app = build(db.clone(), None).unwrap();
        Bed { app, file, db }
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

    /// Save a note with one `file_contains` check reading `file`, returning
    /// the check id.
    async fn seeded_check(app: &Router, file: &Path, claim: &str) -> i64 {
        let saved = post(
            app,
            "/save",
            serde_json::json!({
                "story": "a story worth a question: the subject says loopback",
                "project": "crag",
                "checks": [{
                    "claim": format!("{claim}: it says loopback"),
                    "kind": "file_contains",
                    "spec": {
                        "path": file.to_string_lossy().replace('\\', "/"),
                        "pattern": "loopback",
                    },
                }],
            }),
        )
        .await;
        assert!(saved["ok"].as_bool().unwrap(), "{saved}");
        let accepted = saved["accepted"].as_array().unwrap();
        assert_eq!(accepted.len(), 1, "{saved}");
        accepted[0].as_i64().unwrap()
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

    #[tokio::test]
    async fn a_check_id_that_does_not_exist_is_skipped_not_fatal() {
        let Bed { app, .. } = bed("missing-check");
        let resp = post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [{
                "lane": "lane-x", "repo_path": "/x", "head": "commit-1",
                "check_ids": [999999],
            }]}),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert!(resp["news"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_empty_reconcile_is_a_valid_no_op() {
        let Bed { app, .. } = bed("empty");
        let resp = post(&app, "/reconcile", serde_json::json!({ "repos": [] })).await;
        assert!(resp["ok"].as_bool().unwrap());
        assert!(resp["news"].as_array().unwrap().is_empty());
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

    /// A repo with one instruction file, registered as `widget`, plus the
    /// section hash for its first heading — everything a `/propose` test
    /// needs, gathered the way a real caller would: by actually calling
    /// `/propose` with no section first.
    struct ProposeBed {
        app: Router,
        db: PathBuf,
        section_hash: String,
    }

    async fn propose_bed(tag: &str, agents_md: &str) -> ProposeBed {
        let Bed { app, db, .. } = bed(tag);
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("AGENTS.md"), agents_md).unwrap();
        register_project(&db, "widget", &repo);

        let scanned = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let section_hash = scanned["files"][0]["sections"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();
        ProposeBed {
            app,
            db,
            section_hash,
        }
    }

    fn agents_md_fixture() -> &'static str {
        "# One\nthe file AGENTS.md contains \"# One\", one.txt exists, and NOTES.md says \"# Nowhere\"\n\n## Two\nmore"
    }


    /// A section of three statements, the second wrapped over two lines.
    const THREE_STATEMENTS: &str =
        "# One\nFirst one is here.\nSecond one wraps onto\na line. Third one is short.\n";

    fn line_reasons(db: &Path) -> Vec<(i64, String, Option<String>)> {
        let conn = rusqlite::Connection::open(db).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT statement_index, reason, why FROM statement_reasons
                  ORDER BY statement_index",
            )
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// A note of ten lines and four statements: three stating checks, one a
    /// claim nothing crag reads can answer. Headings, blanks and rules are
    /// not statements and are owed nothing.
    const RETRY_NOTE: &str = "# Retry\n\
        \n\
        Retry logic lives in SUBJECT.\n\
        The subject still says loopback.\n\
        \n\
        ## Details\n\
        - the old file SUBJECT.gone is gone\n\
        ---\n\
        Retries are idempotent.\n\
        * * *";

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
            crag_core::verdict::plural(sections.len(), "section"),
            crag_core::verdict::plural(owed, "statement")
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

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs")
            .status
            .success();
        assert!(ok, "git {args:?} failed in {dir:?}");
    }

    /// The trust a check `propose` admits on line 2 of the fixture with
    /// `pattern`, in a directory with no git history to corroborate against.
    async fn trust_of_a_check_admitted_with_no_history(tag: &str, pattern: &str) -> String {
        let file = if pattern == "# One" {
            "AGENTS.md"
        } else {
            "NOTES.md"
        };
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed(tag, agents_md_fixture()).await;
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": format!("{file} contains {pattern}"),
                        "kind": "file_contains",
                        "spec": { "path": file, "pattern": pattern }
                    }]},
                ]
            }),
        )
        .await;
        let check_id = resp["admitted"][0]["check_id"].as_i64().unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.query_row("SELECT trust FROM checks WHERE id = ?1", [check_id], |r| {
            r.get(0)
        })
        .unwrap()
    }

    async fn propose_all(
        app: &Router,
        project: &str,
        file_index: usize,
        mut checks_for: impl FnMut(usize) -> Vec<serde_json::Value>,
    ) -> Vec<serde_json::Value> {
        let scanned = post(app, "/propose", serde_json::json!({ "project": project })).await;
        let file = &scanned["files"][file_index];
        let path = file["path"].as_str().unwrap().to_string();
        let mut out = Vec::new();
        for section in file["sections"].as_array().unwrap() {
            let verdicts: Vec<_> = section["statements"]
                .as_array()
                .unwrap()
                .iter()
                .map(|st| {
                    let i = st["index"].as_u64().unwrap();
                    let l = st["lines"][0].as_u64().unwrap() as usize;
                    let checks = checks_for(l);
                    if checks.is_empty() {
                        serde_json::json!({ "statement": i, "reason": "structural" })
                    } else {
                        serde_json::json!({
                            "statement": i, "covers": covers_of(&checks), "checks": checks
                        })
                    }
                })
                .collect();
            out.push(
                post(
                    app,
                    "/propose",
                    serde_json::json!({
                        "project": project, "path": path,
                        "section": section["hash"], "verdicts": verdicts,
                    }),
                )
                .await,
            );
        }
        out
    }

    /// `existence` for checks that are all `path`, `full` otherwise: what a
    /// test verdict says about checks it wrote for exactly what they read.
    fn covers_of(checks: &[serde_json::Value]) -> &'static str {
        if checks.iter().all(|c| c["kind"] == "path") {
            "existence"
        } else {
            "full"
        }
    }

    fn path_check(path: &str) -> serde_json::Value {
        serde_json::json!({
            "claim": format!("{path} exists"), "kind": "path", "spec": { "path": path }
        })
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
        // Not a repository, and not a workspace directory above one either.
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
        assert_eq!(project(&outside["source_id"]), None, "{outside}");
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

        // The schema is refused when broken: no files, a refs line in the
        // story, a relation that is not one of the four.
        let story = "the coffee ratio is one tablespoon per six ounces of water";
        let r = save(serde_json::json!({ "story": story, "refs": [] })).await;
        assert!(
            r["error"].as_str().unwrap().contains("files is missing"),
            "{r}"
        );
        let r = save(
            serde_json::json!({ "story": format!("{story}\nrefs: none"), "refs": [], "files": [] }),
        )
        .await;
        assert!(r["error"].as_str().unwrap().contains("refs line"), "{r}");
        let r = save(serde_json::json!({ "story": story, "refs": [{"note": 1, "rel": "supersedes"}], "files": [] })).await;
        assert!(
            r["error"].as_str().unwrap().contains("not a relation"),
            "{r}"
        );
        // A file git cannot follow is refused; one it can is recorded.
        let r =
            save(serde_json::json!({ "story": story, "refs": [], "files": ["src/nope.rs"] })).await;
        assert!(
            r["error"]
                .as_str()
                .unwrap()
                .contains("no file of a git repository"),
            "{r}"
        );
        let old =
            save(serde_json::json!({ "story": story, "refs": [], "files": ["src/a.rs"] })).await;
        assert_eq!(old["ok"], true, "{old}");
        let old = old["source_id"].as_i64().unwrap();

        let newer = "the coffee ratio is now one tablespoon per eight ounces of water";
        // Declared, it is saved, and the old value is quoted under it.
        let r = save(serde_json::json!({ "story": "the coffee ratio is now eight ounces per tablespoon of water", "refs": [{"note": old, "rel": "replaces"}], "files": [] })).await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["superseded"], old, "{r}");
        // unrelated is recorded and never delivered as a relation.
        let third = "the coffee ratio for cold brew is one tablespoon per eight ounces of water";
        let new = r["source_id"].as_i64().unwrap();
        let r = save(serde_json::json!({ "story": third, "refs": [{"note": new, "rel": "unrelated"}], "files": [] })).await;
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
            serde_json::json!({ "story": "the deadline is 3 Dec", "refs": [], "files": [] }),
        )
        .await);
        let new = id(&save(
            serde_json::json!({ "story": "the deadline is 7 Dec", "refs": [], "files": [] }),
        )
        .await);
        // Story and files are refused alongside a note; a note must exist.
        let r = save(serde_json::json!({ "note": new, "story": "x", "refs": [] })).await;
        assert_eq!(r["ok"], false, "{r}");
        let r =
            save(serde_json::json!({ "note": 9999, "refs": [{"note": old, "rel": "replaces"}] }))
                .await;
        assert!(
            r["error"].as_str().unwrap().contains("no note #9999"),
            "{r}"
        );
        let r =
            save(serde_json::json!({ "note": new, "refs": [{"note": old, "rel": "replaces"}] }))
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
