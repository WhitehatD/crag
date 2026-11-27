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
pub const CALLS: [(&str, &str); 5] = [
    ("/save", "save"),
    ("/recall", "recall"),
    ("/propose", "propose"),
    ("/report", "report"),
    ("/retire", "retire"),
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
                "/propose" => r.route(path, post(propose)),
                "/report" => r.route(path, post(report)),
                "/retire" => r.route(path, post(retire)),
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

#[derive(Clone, Deserialize)]
struct CheckIn {
    claim: String,
    kind: String,
    spec: serde_json::Value,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    reads: Vec<String>,
    /// A check this one retires — the question changed shape. Both stay
    /// linked; the replacement starts with no reading.
    #[serde(default)]
    replaces: Option<i64>,
}

impl CheckIn {
    fn draft(self) -> Result<(CheckDraft, Option<i64>)> {
        let kind = Kind::parse(&self.kind)
            .ok_or_else(|| anyhow::anyhow!("unknown kind {:?}", self.kind))?;
        Ok((
            CheckDraft {
                claim: self.claim,
                kind,
                spec: Spec(self.spec),
                label: self.label,
                reads: self.reads,
            },
            self.replaces,
        ))
    }
}

#[derive(Deserialize)]
struct SaveIn {
    /// The story of a new note. Required when `source_id` is absent.
    #[serde(default)]
    story: Option<String>,
    /// An existing note to add `checks` to, instead of writing a new one.
    #[serde(default)]
    source_id: Option<i64>,
    #[serde(default)]
    checks: Vec<CheckIn>,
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

    // A rejected check costs the check and never the note. Capture is sacred:
    // a memory that refuses to save because one question was malformed is a
    // memory that teaches you not to save.
    //
    // every new check runs once, now. The read happens before
    // the check is stored and outside the lock: a check whose reader found
    // its target and could not read it as its kind is refused with the
    // reader's reason, never admitted. A check this note already asks is
    // not born again and is not read.
    let live_before = store.live_checks_for(id).unwrap_or_default();
    let existed: std::collections::HashSet<i64> = live_before.iter().map(|c| c.id).collect();
    let asked: std::collections::HashSet<String> = live_before
        .iter()
        .map(|c| {
            crag_core::instruction::propose::check_id(&c.asks, c.kind, &c.spec, c.spec.expect())
        })
        .collect();
    let resolver = app.resolver_at(&store, &headers);
    let mut rejected = Vec::new();
    let mut born = Vec::new();
    for item in body.checks {
        let claim = item.claim.clone();
        let (draft, replaces) = match item.draft() {
            Ok(d) => d,
            Err(e) => {
                rejected.push(serde_json::json!({ "claim": claim, "reason": e.to_string() }));
                continue;
            }
        };
        // ANCHOR: a statement of the story names what the check reads
        // (crag_core::ground); `attach` places the check on it. The story,
        // not the claim: the claim is the agent's question, and a fact is
        // about what the note says. A check no sentence names is refused
        // here rather than stored unplaced and forever unknown.
        if !matches!(draft.kind, Kind::Session | Kind::Judged)
            && crag_core::spec::validate(draft.kind, &draft.spec).is_ok()
            && crag_core::instruction::site::naming_statement(&story, draft.kind, &draft.spec)
                .is_none()
        {
            rejected.push(serde_json::json!({
                "claim": claim,
                "reason": crag_core::anchor::refusal(draft.kind, &draft.spec),
            }));
            continue;
        }
        let spec = crag_core::recall::stamp_project(
            draft.kind,
            draft.spec.clone(),
            note_project.as_deref(),
        );
        let content_id = crag_core::instruction::propose::check_id(
            &draft.claim,
            draft.kind,
            &spec,
            spec.expect(),
        );
        let reading = if replaces.is_none() && asked.contains(&content_id) {
            None
        } else {
            match crag_core::store::ask::birth(&resolver, draft.kind, &spec) {
                Ok(reading) => reading,
                Err(reason) => {
                    rejected.push(serde_json::json!({ "claim": claim, "reason": reason }));
                    continue;
                }
            }
        };
        if let Some(fault) =
            crag_core::instruction::site::naming_statement(&story, draft.kind, &draft.spec)
                .and_then(|(_, _, text)| {
                    crag_core::fidelity::birth_fault(
                        draft.kind,
                        &spec,
                        &text,
                        reading.as_ref().and_then(|r| r.reply.as_deref()),
                    )
                })
        {
            rejected.push(serde_json::json!({
                "claim": claim, "reason": crag_core::fidelity::refusal(&fault)
            }));
            continue;
        }
        born.push((claim, draft, replaces, reading));
    }

    let mut accepted = Vec::new();
    let mut first_readings = std::collections::HashMap::new();
    {
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        for (claim, draft, replaces, reading) in born {
            match crag_core::attach(&conn, id, &draft, &resolve, replaces) {
                Ok(check_id) => {
                    accepted.push(check_id);
                    if let Some(r) = reading {
                        first_readings.entry(check_id).or_insert(r);
                    }
                }
                Err(e) => rejected.push(serde_json::json!({
                    "claim": claim, "reason": e.to_string()
                })),
            }
        }
    }

    // The birth reading is recorded under the lock; one that does not hold
    // is returned with what was found and the ways out.
    let live = store.live_checks_for(id).unwrap_or_default();
    let mut born_failing = Vec::new();
    for check in live.iter().filter(|c| !existed.contains(&c.id)) {
        if let Some(reading) = first_readings.get(&check.id) {
            let (_, failing) =
                birth_record(&app, &session, crag_core::Origin::Ledger, check, reading);
            born_failing.extend(failing);
        }
    }

    // How many statements of the story a verdict is owed for: what
    // `propose(source_id)` answers, section by section, for full coverage.
    let statements_owed = crag_core::source::head(store.conn(), id)
        .ok()
        .flatten()
        .map_or(0, |src| {
            crag_core::instruction::site::statements_owed(&src.text)
        });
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
        "accepted": accepted, "rejected": rejected,
        "born_failing": born_failing, "statements_owed": statements_owed,
        "superseded": superseded.first(),
        "refs": refs, "unreferenced": unreferenced, "unshown": unshown,
        "files": files.iter().map(|f| serde_json::json!({
            "path": f.path, "missing": f.sha256.is_none(),
        })).collect::<Vec<_>>(),
    });
    Json(reply).into_response()
}

/// Record the birth reading of a check just admitted, and return the fact it
/// is shown as ([`crag_core::fact::Fact::of`]) with, when that is not
/// `holds`, its `born_failing` entry: `{check_id, claim, fact, found, exits}`.
fn birth_record(
    app: &Engine,
    session: &Session,
    origin: crag_core::Origin,
    check: &crag_core::store::Check,
    reading: &crag_core::CheckResult,
) -> (crag_core::fact::Fact, Option<serde_json::Value>) {
    let recorded = {
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        crag_core::store::ask::record(&conn, &app.device, check, reading, session).ok()
    };
    let latest = crag_core::PreviousResult {
        outcome: reading.outcome,
        reply: reading.reply.clone(),
        holds: None,
    };
    // The fact every other view shows for this check: a check that did not
    // hold at birth was never seen to hold, so it is `unknown` unless it is
    // trusted at birth (a prohibition).
    let fact = crag_core::fact::Fact::of(
        !check.kind.is_readable(),
        check.anchored(),
        recorded
            .as_ref()
            .map_or(check.trust == crag_core::store::record::TRUSTED, |r| {
                r.trusted
            }),
        crag_core::reply::verdict(
            check.kind,
            &check.spec,
            Some(&latest),
            recorded.as_ref().map(|r| r.state),
        ),
        false,
    );
    let failing = (fact != crag_core::fact::Fact::Holds).then(|| {
        serde_json::json!({
            "check_id": check.id,
            "claim": check.asks,
            "fact": fact.as_str(),
            "found": reading.gist(check.kind, &check.spec),
            "exits": born_failing_exits(origin, check.source_id, check.id),
        })
    });
    (fact, failing)
}

/// The ways out of a check that did not hold at birth: fix the check, say
/// the claim is stale, or stop asking. A note's check is fixed by a `save`
/// that replaces it; an instruction file's by proposing its section again,
/// because `save` refuses a file's source.
fn born_failing_exits(origin: crag_core::Origin, source_id: i64, check_id: i64) -> String {
    match origin {
        crag_core::Origin::Ledger => format!(
            "fix the check: save(source_id={source_id}, checks:[{{…, replaces: {check_id}}}]) \
             · the claim is stale: supersede the note · retire({check_id})"
        ),
        crag_core::Origin::Repo => format!(
            "fix the check: propose the section again with the check corrected \
             · the claim is stale: edit the line · retire({check_id})"
        ),
    }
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
    let query = match (body.check_id, body.source_id, body.query.as_deref()) {
        (Some(check_id), None, None) => return explain(&app, &headers, check_id),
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

    // Refreshing appends results, so each one still goes through the write
    // mutex `record` uses everywhere else — two refreshes racing on one lane
    // would interleave sequence numbers and break the only comparison that
    // matters. What it does NOT do any more is hold that mutex across the
    // read: `deliver_checks_until` takes it only per check, for the record
    // step, so a slow filesystem stat on one note's check no longer queues
    // every other request sharing this daemon behind it.
    let resolver = app.resolver_at(&store, headers);
    // The re-read of ALL the delivered notes' checks shares one deadline,
    // not one per note: past it a check is delivered with its last reading,
    // dated.

    let mut out: Vec<(f64, serde_json::Value)> = Vec::with_capacity(hits.len());
    let mut refresh_failed = 0usize;
    for h in hits {
        // A refresh that fails is not a recall that fails. The story is still
        // worth delivering; it is delivered with whatever its checks last
        // said, and SAYS so: a note whose checks could not be read again is
        // not a note with no checks.
        let (standings, refreshed) = match crag_core::store::ask::deliver_checks_until(
            &store,
            &app.write,
            &resolver,
            &app.device,
            h.id,
            &session,
            Some(until),
        ) {
            Ok(s) => (s, true),
            Err(e) => {
                eprintln!("crag: refreshing note {}'s checks failed: {e:#}", h.id);
                refresh_failed += 1;
                (last_standings(&store, &resolver, &app.device, h.id), false)
            }
        };
        // `dated` is said from the facts its checks are delivered with, so
        // the hit and its checks never disagree; recall ranked it by the
        // same rule over the readings it had before this refresh.
        let dated = crag_core::fact::Summary::of(standings.iter().map(|c| c.fact)).mostly_changed();
        let (mut hit, rank) = hit_json(&store, h, &standings, dated);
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
        if !refreshed {
            hit["refresh_failed"] = serde_json::json!(true);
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
        recall_log_line(query, &scope, &recalled, elapsed_ms, refresh_failed),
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
    if refresh_failed > 0 {
        reply["refresh_failed"] = serde_json::json!(refresh_failed);
    }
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

/// What a note's checks last said, read nothing: what a recall delivers
/// for a note whose refresh failed, so the failure is named beside the
/// last readings rather than hidden behind an empty list.
fn last_standings(
    store: &Store,
    resolver: &crag_core::CachedRoots<'_>,
    device: &str,
    source_id: i64,
) -> Vec<crag_core::store::ask::Standing> {
    store
        .live_checks_for(source_id)
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            crag_core::store::ask::standing_now(store, resolver, device, source_id, c.id)
                .ok()
                .flatten()
        })
        .collect()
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

/// One statement as `recall` states it: the words of the claim, what it
/// stands as, and what was seen of it just now.
fn statement_json(s: &crag_core::store::ask::Standing) -> serde_json::Value {
    let mut v = serde_json::json!({
        "text": s.statement,
        "fact": s.fact.as_str(),
        "observed": s.observed,
        "check_id": s.check_id,
    });
    if let Some(why) = s.unknown {
        v["unknown"] = serde_json::json!(why);
    }
    if let Some(c) = &s.covers {
        v["covers"] = serde_json::json!(if c.whole { "whole" } else { "part" });
        if let Some(gap) = &c.gap {
            v["gap"] = serde_json::json!(gap);
        }
    }
    if let Some(w) = &s.whereabouts {
        v["whereabouts"] = serde_json::json!(w);
    }
    if let Some(at) = &s.ran_at {
        v["read_at"] = serde_json::json!(at);
    }
    if s.late {
        v["late"] = serde_json::json!(true);
    }
    if s.kind == "judged" {
        v["answered_by"] = serde_json::json!("agent");
    }
    if let Some(why) = &s.due {
        v["due"] = serde_json::json!(why);
    }
    v
}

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
fn hit_json(
    store: &Store,
    h: &crag_core::Hit,
    standings: &[crag_core::store::ask::Standing],
    dated: bool,
) -> (serde_json::Value, f64) {
    let summary = crag_core::fact::Summary::of(standings.iter().map(|s| s.fact));
    let historical = historical_of(h);
    // A note is ranked by how well it answers the query, and lower when it
    // was replaced or what it reads mostly changed. Never for having no
    // check: most of what is worth remembering has nothing to read.
    let rank =
        h.fused.unwrap_or(h.score) * crag_core::recall::demotion(dated, h.superseded_by_newer);
    let story = crate::hook::excerpt(&h.content, STORY_CHARS);
    let mut hit = serde_json::json!({
        "id": h.id,
        "project": h.project,
        "type": h.note_type,
        "saved": h.created_at.as_deref().map(crag_core::clock::date),
        "facts": summary.json(),
        "statements": standings.iter().map(statement_json).collect::<Vec<_>>(),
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
    if let Ok(Some(c)) =
        crag_core::instruction::site::statement_coverage(store.conn(), h.id, &h.content)
    {
        hit["coverage"] = serde_json::json!(c);
    }
    // The decisions that stand on what this note decides about: its own and
    // every other live one in the project naming the same things, newest
    // first, so the agent sees the whole policy at once.
    if let Ok(decided) =
        crag_core::instruction::site::decided_with(store.conn(), h.id, h.project.as_deref(), 6)
    {
        if decided.iter().any(|d| d.source_id != h.id) {
            hit["decided"] = serde_json::json!(decided);
        }
    }
    // What the note is made of beyond its checks: its statements typed as
    // events, decisions, preferences and the rest.
    if let Ok(types) = crag_core::instruction::site::types_of(store.conn(), h.id) {
        if !types.is_empty() {
            hit["types"] = types
                .into_iter()
                .map(|(t, n)| (t, serde_json::json!(n)))
                .collect::<serde_json::Map<_, _>>()
                .into();
        }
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
    let session = session_of(headers);
    if source.origin == crag_core::Origin::Ledger {
        mark_shown(app, headers, &[source_id]);
    }
    let resolver = app.resolver_at(&store, headers);
    let until = std::time::Instant::now() + REREAD_BUDGET;
    let standings = crag_core::store::ask::deliver_checks_until(
        &store,
        &app.write,
        &resolver,
        &app.device,
        source_id,
        &session,
        Some(until),
    )
    .unwrap_or_default();
    let summary = crag_core::fact::Summary::of(standings.iter().map(|s| s.fact));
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
        "facts": summary.json(),
        "saved": created.as_deref().map(crag_core::clock::date),
        "updated": updated.as_deref().map(crag_core::clock::date),
        "checked": crag_core::clock::now_minute(),
        "statements": standings.iter().map(statement_json).collect::<Vec<_>>(),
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
    refresh_failed: usize,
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
    let failed = if refresh_failed > 0 {
        format!(" refresh_failed={refresh_failed}")
    } else {
        String::new()
    };
    format!(
        "recall \"{q}\" scope={} ranking={} top=[{top}] floor={floor} dropped={} ms={elapsed_ms}{failed}",
        scope.label(),
        r.ranking.as_str(),
        r.dropped
    )
}

#[derive(Deserialize)]
struct ReportIn {
    check_id: i64,
    reply: String,
    /// The agent's conclusion about the claim: true when what it found
    /// satisfies it, false when it does not, absent when it only observed.
    #[serde(default)]
    holds: Option<bool>,
}

/// The agent hands back a reply it obtained.
///
/// It takes no world and no lane. If the agent could state where a reply came
/// from, the receipt would be the agent's word for it — so crag stamps the
/// lane, the world, the session and the grade itself, and the agent supplies
/// exactly one thing.
async fn report(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<ReportIn>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    let session = session_of(&headers);
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());

    // A reply is the agent's to give only for a question crag cannot read
    // itself. For a kind crag reads, the reading is the answer: a reported
    // "no such file" recorded as a reading of a `path` check would read as the
    // path being there.
    if let Some(kind) = crag_core::store::kind_of(&conn, body.check_id) {
        if kind.is_readable() {
            return fail(format!(
                "check {} is a `{}` check, which crag reads itself: its answer is \
                 the reading, not a report",
                body.check_id,
                kind.as_str()
            ))
            .into_response();
        }
    }

    // This device's lane for the check — the SAME one a measured reading
    // writes into, so a reported answer and a measured one stay comparable.
    // The askability guard inside `lane_for` runs before any lane is found: a
    // report must not land on a retired check because that check had
    // answered before, which is precisely the case retirement exists to stop.
    let lane_id = match crag_core::lane_for(&conn, body.check_id, &app.device) {
        Ok(id) => id,
        Err(e) => return fail(e).into_response(),
    };

    let result = crag_core::CheckResult::found(
        body.reply,
        format!("report(check_id={})", body.check_id),
        None,
    )
    .with_holds(body.holds);

    // What the answer was taken against: the content under the check's
    // declared reads, now. A later delivery compares against it to say the
    // question is due again.
    let reads_fp = {
        let store = Store::open_readonly(&app.db).ok();
        let roots = DeviceRoots::load(app.roots.as_deref());
        store.as_ref().and_then(|store| {
            let check = store.check(body.check_id).ok().flatten()?;
            let root = crag_core::source::head(store.conn(), check.source_id)
                .ok()
                .flatten()
                .and_then(|s| s.project)
                .and_then(|p| roots.resolve(store, &p));
            crag_core::read::reads_fp::fingerprint(root.as_deref(), &check.reads())
        })
    };

    match crag_core::record_result(
        &conn,
        body.check_id,
        lane_id,
        &result,
        // The agent's answer is always graded `reported`: nothing the caller
        // sends can raise it.
        Grade::Reported,
        &World {
            reads_fp,
            ..World::default()
        },
        &session,
    ) {
        Ok(r) => {
            let mut reply = serde_json::json!({
                "ok": true, "check_id": r.check_id, "lane_id": r.lane_id,
                "seq": r.seq,
                "fact": crag_core::fact::Fact::of(true, true, true, r.verdict, false).as_str(),
                "outcome": r.outcome.as_str(), "state": r.state.as_str(),
                "checked": crag_core::clock::now_minute(),
            });
            if let Some(owed) = owed_after(&app, &conn, r.check_id) {
                reply["owed"] = owed;
            }
            Json(reply).into_response()
        }
        Err(e) => fail(e).into_response(),
    }
}

/// What is still owed in the project of `check_id` once a call changed it:
/// `{"project": .., "count": n}`, so a reply closes the loop.
fn owed_after(
    app: &Engine,
    write: &rusqlite::Connection,
    check_id: i64,
) -> Option<serde_json::Value> {
    let project: Option<String> = write
        .query_row(
            "SELECT i.project FROM checks c JOIN insights i ON i.id = c.insight_id WHERE c.id = ?1",
            [check_id],
            |r| r.get(0),
        )
        .ok()?;
    let store = Store::open_readonly(&app.db).ok()?;
    let n =
        crag_core::store::acted::owed_in(&store, &app.device, project.as_deref(), write).ok()?;
    Some(serde_json::json!({ "project": project, "count": n }))
}

#[derive(Deserialize)]
struct RetireIn {
    check_id: i64,
}

/// Declare a check is no longer a question worth repeating.
///
/// No reason, confidence or status — the call is the whole content. It makes no
/// truth claim: not `stale`, not a verdict, not a correction. It means only that
/// the intelligence decided this is no longer a question it wants asked again.
/// History stays, in full, forever. The same for either origin: an
/// instruction file's retired check is not admitted again when its line is
/// next proposed, and the status block stops showing it.
async fn retire(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<RetireIn>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    match crag_core::retire_check(&conn, body.check_id) {
        Ok(done) => {
            let mut reply = serde_json::json!({
                "ok": true, "check_id": body.check_id, "retired": done,
            });
            if let Some(owed) = owed_after(&app, &conn, body.check_id) {
                reply["owed"] = owed;
            }
            Json(reply).into_response()
        }
        Err(e) => fail(e).into_response(),
    }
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

#[derive(Deserialize)]
struct ProposeIn {
    /// The project whose instruction files are listed or proposed. Not
    /// needed with `source_id`: a note knows its project.
    #[serde(default)]
    project: Option<String>,
    /// One instruction file. Absent: every instruction file in the project
    /// is listed with its sections.
    #[serde(default)]
    path: Option<String>,
    /// A note, in place of `path`: its story is split into sections and
    /// answered line by line exactly like a file's.
    #[serde(default)]
    source_id: Option<i64>,
    /// The hash a listing reported for the section these verdicts answer. A
    /// section that has changed since then hashes differently and this call
    /// is refused — verdicts about text nobody is looking at any more would
    /// admit checks for lines that no longer say what the agent read.
    /// Absent: the file's sections are listed and nothing is submitted.
    #[serde(default)]
    section: Option<String>,
    #[serde(default)]
    verdicts: Vec<VerdictIn>,
}

/// One statement's answer. A statement that says two things carries two
/// checks; how much of it they read is computed from its anchors, never
/// declared (`covers` and `gap` from an older client are ignored). `checks` empty
/// means the statement yields none, and then it is said why:
/// `ambiguous` carries the rewrite the agent proposes, which is reported back
/// untouched and never applied; otherwise `reason` names why no check is
/// possible, and `why` says it in a sentence when the reason is
/// `uncheckable`.
#[derive(Deserialize)]
struct VerdictIn {
    statement: usize,
    #[serde(default)]
    checks: Vec<CheckIn>,
    #[serde(default)]
    ambiguous: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    why: Option<String>,
}

/// What one `propose` call answers: an instruction file in a repository, or
/// a note's story in the ledger.
enum Proposing {
    Repo { root: PathBuf, path: String },
    Note { id: i64 },
}

/// What `propose` says about corroborating a note's checks: there is no
/// commit a statement of a story was written in.
const NOTE_CORROBORATION: &str =
    "skipped: a note's statements were written in no commit; trust comes from the birth read";

/// `propose`, in three shapes by what it is given.
///
/// No `path`: the project's instruction files, each file's sections with
/// their hashes and the statements a verdict is owed for, and which
/// sections need extraction. A `path` alone: that file's sections. A `path`
/// and a `section`: reconcile that section's verdicts against what the
/// file's source already carries.
///
/// A `source_id` in place of `path` does the same for a note: its story is
/// the text, split into sections and statements the same way. For a note,
/// crag skips corroboration and writes no status block: nothing on disk
/// holds the story; its coverage is returned instead.
///
/// crag counts, not the caller: the section is re-split from the text
/// and every statement it makes must appear among the verdicts, or nothing
/// is admitted and the missing statements are named. A caller cannot buy a
/// partial admission by answering only the statements it found interesting.
/// Every verdict with checks says how much of its statement they read
/// (`propose::inadequate`), or the section is refused.
async fn propose(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<ProposeIn>,
) -> impl IntoResponse {
    on_arrival(&app, &headers);
    let session = session_of(&headers);
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let roots = DeviceRoots::load(app.roots.as_deref());
    let (target, text, project, section_hash) = match body.source_id {
        Some(_) if body.path.is_some() => {
            return fail("give a path for an instruction file or a source_id for a note, not both")
                .into_response()
        }
        Some(id) => {
            let src = match crag_core::source::head(store.conn(), id) {
                Ok(Some(src)) => src,
                Ok(None) => return fail(format!("source {id} does not exist")).into_response(),
                Err(e) => return fail(e).into_response(),
            };
            if src.origin == crag_core::Origin::Repo {
                return fail(format!(
                    "source {id} is an instruction file ({}); propose it by its path",
                    src.path.unwrap_or_default()
                ))
                .into_response();
            }
            match body.section.as_deref() {
                None if body.verdicts.is_empty() => return list_note_sections(&store, &src),
                None => return fail("verdicts need the section they answer").into_response(),
                Some(hash) => (
                    Proposing::Note { id },
                    src.text,
                    src.project,
                    hash.to_string(),
                ),
            }
        }
        None => {
            let Some(project) = body.project.as_deref() else {
                return fail("propose needs a project, or a source_id for a note").into_response();
            };
            let Some(root) = roots.resolve(&store, project) else {
                return fail(format!(
                    "project {project:?} has no known root on this device"
                ))
                .into_response();
            };
            let (path, section_hash) = match (body.path.as_deref(), body.section.as_deref()) {
                (None, None) if body.verdicts.is_empty() => {
                    return list_sections(&store, &root, project, None)
                }
                (Some(path), None) if body.verdicts.is_empty() => {
                    return list_sections(&store, &root, project, Some(path))
                }
                (Some(path), Some(section)) => (path, section),
                (None, Some(_)) => {
                    return fail("a section needs the path of its file, or a source_id")
                        .into_response()
                }
                (_, None) => return fail("verdicts need the section they answer").into_response(),
            };
            // Only a file the listing would find is proposed, and crag
            // writes a block into what it proposes: anything else is refused
            // before a byte is read.
            let full = match crag_core::instruction::instruction_file(&root, path) {
                Ok(f) => f,
                Err(why) => return fail(why).into_response(),
            };
            let Ok(text) = std::fs::read_to_string(&full) else {
                return fail(format!("cannot read {path}")).into_response();
            };
            (
                Proposing::Repo {
                    root,
                    path: path.to_string(),
                },
                text,
                Some(project.to_string()),
                section_hash.to_string(),
            )
        }
    };
    let Some(section) = crag_core::instruction::section::split(&text)
        .into_iter()
        .find(|s| s.hash == section_hash)
    else {
        return fail(match &target {
            Proposing::Repo { path, .. } => format!(
                "no section in {path} hashes to {section_hash}: it changed since it was \
                 listed; propose the path again to list it"
            ),
            Proposing::Note { id } => format!(
                "no section of note {id} hashes to {section_hash}: propose source_id={id} \
                 alone to list its sections"
            ),
        })
        .into_response();
    };

    use crag_core::instruction::propose::{Answer, LineReason};
    let heading = section
        .heading
        .clone()
        .unwrap_or_else(|| crag_core::instruction::site::NO_HEADING.to_string());
    let owed = section.statements.len();
    let mut answered: std::collections::BTreeMap<usize, Answer> = Default::default();
    let mut twice = Vec::new();
    for v in &body.verdicts {
        let answer = Answer::of(
            v.checks.len(),
            v.ambiguous.is_some(),
            v.reason.as_deref(),
            v.why.as_deref(),
        );
        if answered.insert(v.statement, answer).is_some() {
            twice.push(v.statement);
        }
    }
    let statement_of = |i: usize| {
        section
            .statements
            .get(i)
            .map(|st| serde_json::json!({ "statement": i, "lines": st.lines, "text": st.text }))
    };

    // A verdict naming a statement this section does not have. Accepting it
    // would store a site no section resolves, a check that no re-proposal of
    // this section could ever retire.
    let unknown: Vec<usize> = answered.keys().copied().filter(|&i| i >= owed).collect();
    if !unknown.is_empty() {
        return Json(serde_json::json!({
            "ok": false,
            "error": "a verdict named a statement this section does not have",
            "heading": heading,
            "unknown_statements": unknown,
        }))
        .into_response();
    }
    if !twice.is_empty() {
        return Json(serde_json::json!({
            "ok": false,
            "error": "one verdict per statement: put every check for a statement in its one verdict",
            "heading": heading,
            "statements_answered_twice": twice,
        }))
        .into_response();
    }

    let missing = crag_core::instruction::propose::missing_statements(owed, &answered);
    if !missing.is_empty() {
        return Json(serde_json::json!({
            "ok": false,
            "error": "incomplete: every statement of the section needs a verdict",
            "heading": heading,
            "missing_statements": missing.iter().filter_map(|&i| statement_of(i)).collect::<Vec<_>>(),
        }))
        .into_response();
    }

    // A statement that yields no check must say why. Without this a claim
    // the agent could not check would read the same as a heading.
    let unexplained = crag_core::instruction::propose::unexplained(&answered);
    if !unexplained.is_empty() {
        return Json(serde_json::json!({
            "ok": false,
            "error": "unexplained: a statement with no checks and no ambiguous rewrite needs a reason: structural, example, conditional, or uncheckable with a why",
            "heading": heading,
            "reasonless_statements": unexplained,
        }))
        .into_response();
    }

    // Drafts first: a malformed check refuses the call, and adequacy is
    // judged against the kinds and specs the checks really have.
    let mut drafted: Vec<(usize, Vec<CheckDraft>)> = Vec::new();
    for v in &body.verdicts {
        let mut drafts = Vec::new();
        for c in &v.checks {
            match c.clone().draft() {
                Ok((d, _)) => drafts.push(d),
                Err(e) => return fail(e).into_response(),
            }
        }
        drafted.push((v.statement, drafts));
    }

    // ADEQUACY is computed, never declared: once the section is restated,
    // each statement's checks are measured against its anchors
    // (`site::cover`). A verdict's `covers` and `gap` are accepted and
    // ignored.

    // ANCHOR: the statement's own line names what each of its checks reads
    // (crag_core::anchor). The line, not the claim: a claim is the agent's
    // paraphrase, and a fact is about what the file says.
    let unanchored: Vec<serde_json::Value> = drafted
        .iter()
        .flat_map(|(statement, drafts)| {
            let line = section
                .statements
                .get(*statement)
                .map(|s| s.text.clone())
                .unwrap_or_default();
            drafts
                .iter()
                .filter(|d| crag_core::spec::validate(d.kind, &d.spec).is_ok())
                .filter(move |d| !crag_core::anchor::is_named(d.kind, &d.spec, &[&line]))
                .map(move |d| {
                    serde_json::json!({
                        "statement": statement,
                        "error": crag_core::anchor::refusal(d.kind, &d.spec),
                    })
                })
        })
        .collect();
    if !unanchored.is_empty() {
        return Json(serde_json::json!({
            "ok": false,
            "error": "unanchored: a check reads something its statement does not name",
            "heading": heading,
            "inadequate": unanchored,
        }))
        .into_response();
    }

    // The project is stamped before identity is computed, exactly as
    // `attach` stamps it before storing, so a proposal and the check it
    // restates compute the same id.
    let ambiguous: Vec<serde_json::Value> = body
        .verdicts
        .iter()
        .filter_map(|v| {
            v.ambiguous
                .as_ref()
                .map(|rewrite| serde_json::json!({ "statement": v.statement, "rewrite": rewrite }))
        })
        .collect();
    let reasons: Vec<(usize, LineReason, Option<String>)> = body
        .verdicts
        .iter()
        .filter(|v| v.checks.is_empty() && v.ambiguous.is_none())
        .filter_map(|v| {
            let reason = LineReason::parse(v.reason.as_deref()?)?;
            Some((v.statement, reason, v.why.clone()))
        })
        .collect();
    let first_line = |i: usize| section.statements.get(i).map_or(0, |st| st.first_line());
    let mut proposed = Vec::new();
    for (statement, drafts) in drafted {
        for draft in drafts {
            let spec = crag_core::recall::stamp_project(draft.kind, draft.spec, project.as_deref());
            proposed.push(crag_core::instruction::propose::Proposed {
                expect: spec.expect(),
                claim: draft.claim,
                kind: draft.kind,
                spec,
                statement,
                reads: draft.reads,
                label: draft.label,
            });
        }
    }

    // every new check runs once, now — read before it is stored
    // and outside the lock. A proposal the file already asks, or one someone
    // retired, is not born and is not read here; one whose reader found its
    // target and could not read it as its kind is refused on its line with
    // the reader's reason, never admitted.
    let resolver = app.resolver_at(&store, &headers);
    let content_id = |claim: &str, kind: Kind, spec: &Spec| {
        crag_core::instruction::propose::check_id(claim, kind, spec, spec.expect())
    };
    let existing_source = match &target {
        Proposing::Repo { path, .. } => {
            crag_core::source::find_repo(store.conn(), project.as_deref().unwrap_or_default(), path)
        }
        Proposing::Note { id } => Some(*id),
    };
    let known: std::collections::HashSet<String> = match existing_source {
        Some(sid) => store
            .live_checks_for(sid)
            .unwrap_or_default()
            .into_iter()
            .chain(store.retired_checks_for(sid).unwrap_or_default())
            .map(|c| content_id(&c.asks, c.kind, &c.spec))
            .collect(),
        None => Default::default(),
    };
    let mut first_readings: std::collections::HashMap<String, crag_core::CheckResult> =
        Default::default();
    let mut refused_lines = Vec::new();
    proposed.retain(|p| {
        let id = content_id(&p.claim, p.kind, &p.spec);
        if known.contains(&id) || first_readings.contains_key(&id) {
            return true;
        }
        match crag_core::store::ask::birth(&resolver, p.kind, &p.spec) {
            Ok(reading) => {
                // FIDELITY: a check that reads its statement's name only in
                // a comment answers what the code says of itself, never what
                // it does (crag_core::fidelity).
                let said = section.statements.get(p.statement).map(|s| s.text.as_str());
                if let Some(fault) = said.and_then(|text| {
                    crag_core::fidelity::birth_fault(
                        p.kind,
                        &p.spec,
                        text,
                        reading.as_ref().and_then(|r| r.reply.as_deref()),
                    )
                }) {
                    refused_lines.push(serde_json::json!({
                        "statement": p.statement, "line": first_line(p.statement),
                        "rejected": crag_core::fidelity::refusal(&fault)
                    }));
                    return false;
                }
                if let Some(r) = reading {
                    first_readings.insert(id, r);
                }
                true
            }
            Err(reason) => {
                refused_lines.push(serde_json::json!({
                    "statement": p.statement, "line": first_line(p.statement), "rejected": reason
                }));
                false
            }
        }
    });

    // Admission. Identity is matched against every live check the file has
    // (content, never position), so a claim restated in a
    // second section, or attached directly, is kept rather than admitted
    // twice. What this section stated replaces the sites it held; a check is
    // retired only when no section of the file states it any more
    // (`site::settle`). The write lock is released before any check is
    // read, because reading takes it again for its own record step.
    let all_sections = crag_core::instruction::section::split(&text);
    let (source_id, admit_results, kept, retired, ignored, rejected_lines) = {
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        let source_id = match &target {
            Proposing::Repo { path, .. } => match crag_core::source::find_or_create_repo(
                &conn,
                project.as_deref().unwrap_or_default(),
                path,
            ) {
                Ok(id) => id,
                Err(e) => return fail(e).into_response(),
            },
            Proposing::Note { id } => *id,
        };
        let identities = |checks: Vec<crag_core::store::Check>| {
            checks
                .into_iter()
                .map(|c| crag_core::instruction::propose::Existing {
                    content_id: crag_core::instruction::propose::check_id(
                        &c.asks,
                        c.kind,
                        &c.spec,
                        c.spec.expect(),
                    ),
                    handle: c.id,
                })
                .collect::<Vec<_>>()
        };
        let existing = match store.live_checks_for(source_id) {
            Ok(c) => identities(c),
            Err(e) => return fail(e).into_response(),
        };
        // A check someone retired is not asked again when its line comes
        // round: the proposal is reported as ignored.
        let retired_before = match store.retired_checks_for(source_id) {
            Ok(c) => identities(c),
            Err(e) => return fail(e).into_response(),
        };
        let lines_of: std::collections::HashMap<String, Vec<usize>> = proposed
            .iter()
            .map(|p| {
                let id =
                    crag_core::instruction::propose::check_id(&p.claim, p.kind, &p.spec, p.expect);
                (id, p.statement)
            })
            .fold(Default::default(), |mut m, (id, line)| {
                m.entry(id).or_default().push(line);
                m
            });
        let outcome =
            crag_core::instruction::propose::reconcile(existing, retired_before, proposed);
        let resolve = |p: &str| roots.resolve(&store, p);

        let mut stated: Vec<(i64, usize)> = Vec::new();
        let mut admit_results = Vec::new();
        let mut rejected_lines = Vec::new();
        for p in outcome.admitted {
            let id_key =
                crag_core::instruction::propose::check_id(&p.claim, p.kind, &p.spec, p.expect);
            let (kind, spec, line) = (p.kind, p.spec.clone(), p.statement);
            let draft = CheckDraft {
                claim: p.claim,
                kind: p.kind,
                spec: p.spec,
                label: p.label,
                reads: p.reads,
            };
            match crag_core::attach(&conn, source_id, &draft, &resolve, None) {
                Ok(id) => {
                    for &l in lines_of.get(&id_key).into_iter().flatten() {
                        stated.push((id, l));
                    }
                    admit_results.push((id, line, kind, spec));
                }
                // A draft crag cannot store — an undeclarable read surface,
                // a malformed spec — is rejected with its reason and costs
                // only itself.
                Err(e) => rejected_lines.push(serde_json::json!({
                    "statement": line, "line": first_line(line), "rejected": e.to_string()
                })),
            }
        }
        // A proposal matching a check someone retired is not asked again,
        // but its statement was answered: the retired check is placed on it,
        // so the statement counts as answered and is never owed for ever.
        for (id, p) in &outcome.ignored {
            stated.push((*id, p.statement));
        }
        for (id, p) in &outcome.kept {
            let id_key =
                crag_core::instruction::propose::check_id(&p.claim, p.kind, &p.spec, p.expect);
            for &l in lines_of.get(&id_key).into_iter().flatten() {
                stated.push((*id, l));
            }
        }

        let result = (|| -> anyhow::Result<Vec<i64>> {
            let touched = crag_core::instruction::site::stated_in(&conn, source_id, &section.hash)?;
            // A note's section proposed for the first time holds only the
            // sites `save` placed its checks on: they are kept, never read as
            // checks the section stopped stating.
            let first_time =
                !crag_core::instruction::site::extracted(&conn, source_id)?.contains(&section.hash);
            if first_time && matches!(target, Proposing::Note { .. }) {
                let named: std::collections::HashSet<i64> =
                    stated.iter().map(|(id, _)| *id).collect();
                for site in crag_core::instruction::site::sites_for_source(&conn, source_id)? {
                    if site.section_hash == section.hash && !named.contains(&site.check_id) {
                        if let Some(i) = site.statement_index {
                            stated.push((site.check_id, i));
                        }
                    }
                }
            }
            crag_core::instruction::site::restate(&conn, source_id, &section, &stated)?;
            // What each statement's checks cover of it, measured again now
            // that the section's sites are what it states.
            let mut statements: Vec<usize> = stated.iter().map(|(_, i)| *i).collect();
            statements.sort_unstable();
            statements.dedup();
            for i in statements {
                crag_core::instruction::site::cover(&conn, &section.hash, i)?;
            }
            crag_core::instruction::site::restate_reasons(&conn, source_id, &section, &reasons)?;
            crag_core::instruction::site::name_extractions(&conn, source_id, &all_sections)?;
            let gone =
                crag_core::instruction::site::settle(&conn, source_id, &all_sections, &touched)?;
            // A note's checks added with `save` were never placed on a line:
            // having no site is how they were born, not a sign their claim
            // left the story. Only a check this section stated before and
            // states no longer is retired.
            let gone = match target {
                Proposing::Repo { .. } => gone,
                Proposing::Note { .. } => {
                    gone.into_iter().filter(|id| touched.contains(id)).collect()
                }
            };
            let mut retired = Vec::new();
            for id in gone {
                if crag_core::store::record::retire_check(&conn, id)? {
                    retired.push(id);
                }
            }
            Ok(retired)
        })();
        let retired = match result {
            Ok(r) => r,
            Err(e) => return fail(e).into_response(),
        };
        (
            source_id,
            admit_results,
            outcome.kept,
            retired,
            outcome.ignored,
            rejected_lines,
        )
    };

    // The birth reading taken above is recorded under the lock.
    let live = store.live_checks_for(source_id).unwrap_or_default();
    let mut admitted = refused_lines;
    admitted.extend(rejected_lines);
    let mut born_failing = Vec::new();
    let mut to_corroborate: Vec<(i64, usize, Kind, Spec)> = Vec::new();
    for (id, line, kind, spec) in admit_results {
        let Some(check) = live.iter().find(|c| c.id == id) else {
            continue;
        };
        let reading = match first_readings.get(&content_id(&check.asks, check.kind, &check.spec)) {
            Some(r) => Some(r.clone()),
            None => crag_core::store::ask::ask(&resolver, check),
        };
        let fact = reading.as_ref().map(|r| {
            let origin = match target {
                Proposing::Repo { .. } => crag_core::Origin::Repo,
                Proposing::Note { .. } => crag_core::Origin::Ledger,
            };
            let (fact, failing) = birth_record(&app, &session, origin, check, r);
            born_failing.extend(failing);
            fact.as_str()
        });
        admitted.push(serde_json::json!({
            "check_id": id,
            "statement": line,
            "line": first_line(line),
            "fact": fact,
        }));
        to_corroborate.push((id, line, kind, spec));
    }
    for (id, p) in &kept {
        to_corroborate.push((*id, p.statement, p.kind, p.spec.clone()));
    }

    // Corroborate: find when the rule's line entered the file
    // and read the check at that commit. Shells out to git, so it runs with
    // no lock held; each finding is stored under the lock, and one that held
    // raises trust by the same rule as any measured reading. A note's story
    // was written in no commit: nothing to corroborate against, and the
    // reply says so.
    if let Proposing::Repo { root, path } = &target {
        for (id, statement, kind, spec) in to_corroborate {
            // A statement entered the file when its first line did.
            let Some(rule_line) = text.lines().nth(first_line(statement).saturating_sub(1)) else {
                continue;
            };
            let finding = crag_core::instruction::corroborate::corroborate(
                root, path, rule_line, kind, &spec,
            );
            let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
            let _ = crag_core::instruction::corroborate::record(&conn, id, &finding);
        }
    }

    // A file carries its status block; a note's story is on no disk, so its
    // coverage comes back in the reply instead.
    let (block_written, coverage, corroboration) = match target {
        Proposing::Repo { .. } => (
            write_status_block(&store, &app.write, &roots, &app.device, source_id),
            None,
            None,
        ),
        Proposing::Note { .. } => (
            false,
            crag_core::instruction::site::statement_coverage(store.conn(), source_id, &text)
                .ok()
                .flatten(),
            Some(NOTE_CORROBORATION),
        ),
    };
    let extracted = crag_core::instruction::site::answered(store.conn(), source_id, &all_sections)
        .unwrap_or_default();
    let remaining: Vec<&str> = all_sections
        .iter()
        .filter(|s| !extracted.contains(&s.hash))
        .map(|s| s.hash.as_str())
        .collect();

    let path = match &target {
        Proposing::Repo { path, .. } => Some(path.clone()),
        Proposing::Note { .. } => None,
    };
    let mut reply = serde_json::json!({
        "ok": true,
        "source_id": source_id,
        "project": project,
        "path": path,
        "heading": heading,
        "section": section_hash,
        "admitted": admitted,
        "kept": kept.iter().map(|(id, p)| {
            serde_json::json!({ "check_id": id, "statement": p.statement, "line": first_line(p.statement) })
        }).collect::<Vec<_>>(),
        "retired": retired,
        "ignored": ignored.iter().map(|(id, p)| {
            serde_json::json!({ "check_id": id, "statement": p.statement, "line": first_line(p.statement) })
        }).collect::<Vec<_>>(),
        "born_failing": born_failing,
        "ambiguous": ambiguous,
        "sections_awaiting_extraction": remaining,
        "status_block_written": block_written,
    });
    if let Some(c) = coverage {
        reply["coverage"] = serde_json::json!(c);
    }
    if let Some(c) = corroboration {
        reply["corroboration"] = serde_json::json!(c);
    }
    Json(reply).into_response()
}

/// `recall(check_id)`: one check's verdict — the word every
/// other view shows for it ([`crag_core::verdict::word`]) — claim, site,
/// what was found, and either the candidate cause or the corroboration
/// result.
fn explain(app: &Engine, headers: &HeaderMap, check_id: i64) -> axum::response::Response {
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let check = match store.check(check_id) {
        Ok(Some(c)) => c,
        Ok(None) => return fail(format!("check {check_id} not found")).into_response(),
        Err(e) => return fail(e).into_response(),
    };
    let check = &check;
    let source = match crag_core::source::head(store.conn(), check.source_id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return fail(format!("check {} belongs to no source", check.id)).into_response()
        }
        Err(e) => return fail(e).into_response(),
    };

    // A `repo` source's check has a site in its file; a note's check is
    // sited by its note alone.
    let roots = DeviceRoots::load(app.roots.as_deref());
    let root = source
        .project
        .as_deref()
        .and_then(|p| roots.resolve(&store, p));
    let line = match (&root, source.origin, &source.path) {
        (Some(root), crag_core::Origin::Repo, Some(path)) => {
            std::fs::read_to_string(root.join(path))
                .ok()
                .and_then(|text| {
                    crag_core::instruction::status::current_lines(&store, check.source_id, &text)
                        .ok()?
                        .remove(&check.id)
                })
        }
        // A note's check proposed onto a line of its story has a site there
        // too; a check `save` attached without one has none.
        (_, crag_core::Origin::Ledger, _) => {
            crag_core::instruction::status::current_lines(&store, check.source_id, &source.text)
                .ok()
                .and_then(|mut m| m.remove(&check.id))
        }
        _ => None,
    };

    let entry = match crag_core::instruction::status::entry_for(
        &store,
        check,
        &app.device,
        line.as_ref().and_then(|l| l.first().copied()).unwrap_or(0),
        root.as_deref(),
    ) {
        Ok(e) => e,
        Err(e) => return fail(e).into_response(),
    };
    let statement = crag_core::instruction::site::statement_of(store.conn(), check.id)
        .ok()
        .flatten();
    let site = match source.origin {
        crag_core::Origin::Repo => serde_json::json!({
            "path": source.path.unwrap_or_default(), "lines": line.unwrap_or_default(),
            "statement": statement,
        }),
        crag_core::Origin::Ledger => serde_json::json!({
            "note": check.source_id, "lines": line.unwrap_or_default(),
            "statement": statement,
        }),
    };
    let coverage = match source.origin {
        crag_core::Origin::Ledger => {
            crag_core::instruction::site::statement_coverage(store.conn(), source.id, &source.text)
                .ok()
                .flatten()
        }
        crag_core::Origin::Repo => None,
    };

    // What the check says now: a fresh local read, recorded like any
    // delivery's, with the sentence every other view shows for it.
    let session = session_of(headers);
    let resolver = app.resolver_at(&store, headers);
    // A retired check is not asked again: it is shown as it last stood.
    let now = (!check.is_retired())
        .then(|| {
            crag_core::store::ask::deliver_check_locked(
                &store,
                &app.write,
                &resolver,
                &app.device,
                check.source_id,
                check.id,
                &session,
            )
            .ok()
            .flatten()
        })
        .flatten();
    let fact = now.as_ref().map_or(entry.fact(), |s| s.fact);
    let unknown = match &now {
        Some(s) => s.unknown,
        None => entry.unknown().map(crag_core::fact::Unknown::as_str),
    };
    let due = now
        .as_ref()
        .and_then(|s| s.due.clone())
        .or_else(|| entry.due.clone());
    let readings = store.recent_readings(check, 5).unwrap_or_default();
    let trusted_since = store.trusted_since(check).ok().flatten();
    let reviewed = crag_core::store::acted::reviewed_at(store.conn(), check.id)
        .ok()
        .flatten();
    let mut out = serde_json::json!({
        "ok": true,
        "check_id": check.id,
        "source_id": check.source_id,
        "project": source.project,
        "origin": source.origin.as_str(),
        "device": app.device,
        "statement": crag_core::verdict::statement_text(check),
        "claim": check.asks,
        "kind": check.kind.as_str(),
        "spec": check.spec.0,
        "reads": crag_core::spec::read_of(check.kind, &check.spec),
        "fact": fact.as_str(),
        "observed": now.as_ref().map(|s| s.observed.clone()),
        "checked": crag_core::clock::now_minute(),
        "holds": entry.holds,
        "site": site,
        "found": entry.found,
        "note": entry.note,
        "trust": check.trust,
        "trusted_since": trusted_since.as_deref().map(crag_core::clock::date),
        "reviewed": reviewed.as_deref().map(crag_core::clock::date),
        "readings": readings,
        "covers": check.covers.as_deref().unwrap_or(crag_core::instruction::site::COVERAGE_NOT_STATED),
    });
    if let Some(why) = due {
        out["due"] = serde_json::json!(why);
    }
    if let Some(why) = unknown {
        out["unknown"] = serde_json::json!(why);
    }
    if check.covers.as_deref() == Some("partial") {
        out["gap"] = serde_json::json!(check.gap);
    }
    if let Some(at) = &check.retired_at {
        let reason = crag_core::store::retire::retired_by_crag(store.conn(), check.id)
            .ok()
            .flatten()
            .map(|(_, why)| why);
        out["retired"] = serde_json::json!({ "at": at, "reason": reason });
    }
    if let Some(s) = &now {
        if let Some(w) = &s.whereabouts {
            out["whereabouts"] = serde_json::json!(w);
        }
        if let Some(c) = &s.cause {
            out["cause"] = serde_json::json!({ "commit": c.commit, "subject": c.subject });
        }
    }
    if let Some(c) = coverage {
        out["coverage"] = serde_json::json!(c);
    }
    if let Some(c) = crag_core::instruction::corroborate::stored(store.conn(), check.id) {
        out["corroboration"] = serde_json::json!({
            "outcome": c.outcome(),
            "commit": c.commit(),
            "found": c.found(),
            // One line a person reads: where it held, or what was found.
            "says": c.describe(),
        });
    }
    Json(out).into_response()
}

/// Sections, reached through `propose` without a section: the
/// instruction files in `project`'s repository (or just the one at `only`),
/// each file's sections with their hashes and the statements a verdict is
/// owed for, and which sections need extraction: those whose current hash
/// has not been extracted.
///
/// Each statement comes with its lines, kind and normalised text, so the
/// unit crag counts is the unit the agent answers. The file itself is never
/// returned: the caller has its own Read tool for the context around them.
fn list_sections(
    store: &Store,
    root: &std::path::Path,
    project: &str,
    only: Option<&str>,
) -> axum::response::Response {
    let found = crag_core::instruction::scan(root);
    if let Some(path) = only {
        if let Err(why) = crag_core::instruction::instruction_file(root, path) {
            return fail(why).into_response();
        }
        if !found.iter().any(|f| f.path == path) {
            return fail(format!("{path} is not an instruction file of {project:?}"))
                .into_response();
        }
    }
    let files: Vec<serde_json::Value> = found
        .into_iter()
        .filter(|f| only.is_none_or(|p| f.path == p))
        .map(|f| {
            let unread = crag_core::instruction::unread_sections(store.conn(), project, &f);
            let sections: Vec<serde_json::Value> = f
                .sections
                .iter()
                .map(|s| section_json(s, unread.contains(&s.hash)))
                .collect();
            serde_json::json!({ "path": f.path, "sections": sections })
        })
        .collect();

    Json(serde_json::json!({ "ok": true, "files": files })).into_response()
}

/// One section as a listing reports it: its heading, lines, hash, whether it
/// needs extraction, and the statements a verdict is owed for, each
/// `{index, lines, text, kind}`. A section with none (a heading alone) is
/// answered by an empty `verdicts`.
fn section_json(s: &crag_core::instruction::section::Section, needs: bool) -> serde_json::Value {
    let statements: Vec<serde_json::Value> = s
        .statements
        .iter()
        .map(|st| {
            serde_json::json!({
                "index": st.index,
                "lines": st.lines,
                "text": st.text,
                "kind": st.kind.as_str(),
                // What the statement names, found in its own text: a check
                // is admitted only on one of these (crag_core::ground).
                "anchors": crag_core::ground::anchors(&st.text)
                    .into_iter()
                    .map(|a| serde_json::json!({ "kind": a.kind.as_str(), "value": a.value }))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::json!({
        "heading": s.heading,
        "lines": s.lines,
        "hash": s.hash,
        "statements": statements,
        "needs_extraction": needs,
    })
}

/// `propose(source_id)` with no section: a note's story split into sections
/// and statements the way a file is, each section with its hash, the
/// statements a verdict is owed for, and whether it needs extraction.
/// `coverage` is present once any section of the story has been proposed.
fn list_note_sections(store: &Store, src: &crag_core::Source) -> axum::response::Response {
    let split = crag_core::instruction::section::split(&src.text);
    let answered =
        crag_core::instruction::site::answered(store.conn(), src.id, &split).unwrap_or_default();
    let sections: Vec<serde_json::Value> = split
        .iter()
        .map(|s| section_json(s, !answered.contains(&s.hash)))
        .collect();
    let coverage =
        crag_core::instruction::site::statement_coverage(store.conn(), src.id, &src.text)
            .ok()
            .flatten();
    let mut reply = serde_json::json!({
        "ok": true,
        "source_id": src.id,
        "project": src.project,
        "sections": sections,
    });
    if let Some(c) = coverage {
        reply["coverage"] = serde_json::json!(c);
    }
    Json(reply).into_response()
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
    async fn every_reply_the_daemon_gives_reads_as_text_through_the_renderers() {
        use crag_core::text;
        let Bed { app, db, file } = bed("as-text");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-q"]);
        std::fs::write(repo.join("settings.toml"), "[server]\nport = 8786\n").unwrap();
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "first"]);
        let settings = crag_core::paths::slash(repo.join("settings.toml"));
        let missing = crag_core::paths::slash(repo.join("src/index.ts"));
        let subject = crag_core::paths::slash(&file);

        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "Config lives in settings.toml. The entry point is src/index.ts. The daemon binds loopback.",
                "project": "crag",
                "checks": [
                    { "claim": "Config lives in settings.toml.", "kind": "path",
                      "spec": { "path": settings } },
                    { "claim": "The entry point is src/index.ts.", "kind": "path",
                      "spec": { "path": missing } },
                    { "claim": "the daemon binds loopback", "kind": "file_contains",
                      "spec": { "path": subject, "pattern": "loopback" } },
                    { "claim": "a port check", "kind": "port", "spec": { "port": 1 } },
                ],
            }),
        )
        .await;
        let note = saved["source_id"].as_i64().unwrap();
        let text_of_save = text::saved(&saved);
        assert!(
            text_of_save.starts_with(&format!(
                "Saved #{note} in crag. 3 checks admitted, 2 hold now. 1 born failing: "
            )),
            "{text_of_save}"
        );
        assert!(
            text_of_save.contains("1 rejected: \"a port check\":"),
            "{text_of_save}"
        );
        let failing = saved["born_failing"][0]["check_id"].as_i64().unwrap();

        // recall(query): out of date first, and the check id only where an
        // action is expected.
        let recalled = post(
            &app,
            "/recall",
            serde_json::json!({ "query": "config settings entry point", "project": "crag" }),
        )
        .await;
        let hits = text::recall_hits(&recalled);
        assert!(
            hits.starts_with("1 note matches \"config settings entry point\" (checked "),
            "{hits}"
        );
        assert!(hits.contains(&format!("#{note} crag, ")), "{hits}");
        // Never seen to hold is no line: only what reads differently now is.
        assert!(!hits.contains("retire("), "{hits}");
        assert!(hits.contains("\"Config lives in settings.toml."), "{hits}");
        assert!(
            hits.contains(&format!("recall(source_id={note}))")),
            "{hits}"
        );
        let nothing = post(
            &app,
            "/recall",
            serde_json::json!({ "query": "zzzz qqqq", "project": "crag" }),
        )
        .await;
        assert_eq!(
            text::recall_hits(&nothing),
            "Nothing matches \"zzzz qqqq\" in crag."
        );

        // recall(source_id) and recall(check_id).
        let whole = text::whole_note(
            &post(&app, "/recall", serde_json::json!({ "source_id": note })).await,
        );
        assert!(
            whole.starts_with(&format!("#{note} crag, decision, saved ")),
            "{whole}"
        );
        assert!(
            whole.contains("The entry point is src/index.ts."),
            "{whole}"
        );
        assert!(!whole.contains("Statements ("), "{whole}");
        let one =
            text::check(&post(&app, "/recall", serde_json::json!({ "check_id": failing })).await);
        assert!(
            one.starts_with(&format!("Check {failing} of #{note} (crag). ")),
            "{one}"
        );
        assert!(
            one.contains("Statement: \"The entry point is src/index.ts.\"\nSited: note #"),
            "{one}"
        );
        assert!(one.contains("\nReads: path "), "{one}");
        // Every name of its sentence is read: covered in full.
        assert!(one.contains("\nCovers: full\n"), "{one}");
        assert!(one.contains("\nNever held\n"), "{one}");
        assert!(one.contains("\nReadings:\n  "), "{one} ");

        // retire, then the same check recalled as retired.
        let retired = post(&app, "/retire", serde_json::json!({ "check_id": failing })).await;
        // A reply that changed a check says where its project stands.
        assert_eq!(
            text::retired(&retired),
            format!("Check {failing} retired. Nothing else is owed in crag.")
        );
        let again = post(&app, "/retire", serde_json::json!({ "check_id": failing })).await;
        assert_eq!(
            text::retired(&again),
            format!("Check {failing} was already retired. Nothing else is owed in crag.")
        );
        let gone =
            text::check(&post(&app, "/recall", serde_json::json!({ "check_id": failing })).await);
        assert!(
            gone.starts_with(&format!("Check {failing} of #{note} (crag), retired on ")),
            "{gone}"
        );
        assert!(!gone.contains("\nNow: "), "{gone}");

        // report on a judged check.
        let judged = post(
            &app,
            "/save",
            serde_json::json!({
                "source_id": note,
                "checks": [{ "claim": "the release build passes", "kind": "judged",
                             "spec": {}, "reads": ["Cargo.toml"] }],
            }),
        )
        .await;
        assert_eq!(
            text::saved(&judged),
            format!("Added to #{note} in crag. 1 check admitted, 1 holds now.")
        );
        let judged_id = judged["accepted"][0].as_i64().unwrap();
        let reported = post(
            &app,
            "/report",
            serde_json::json!({ "check_id": judged_id, "reply": "ok", "holds": false }),
        )
        .await;
        let said = text::reported(&reported);
        assert!(
            said.starts_with(&format!(
                "Check {judged_id} answered: does not hold. Recorded on this device, "
            )),
            "{said}"
        );
        // Every reply above speaks the agent's language (text::language_violations).
        for (name, reply) in [
            ("save", &text_of_save),
            ("recall", &hits),
            ("whole note", &whole),
            ("check", &one),
            ("retired check", &gone),
            ("report", &said),
        ] {
            let broken = text::language_violations(reply);
            assert!(
                broken.is_empty(),
                "{name}: {broken:?}
{reply}"
            );
        }
    }

    #[tokio::test]
    async fn a_proposed_section_and_a_refused_one_read_as_text() {
        use crag_core::text;
        let Bed { app, db, .. } = bed("propose-text");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-q"]);
        std::fs::write(
            repo.join("AGENTS.md"),
            "# Rules\n\n## Build and test\n- cargo test runs before every commit, as Cargo.toml declares\n- clippy is clean\n",
        )
        .unwrap();
        std::fs::write(repo.join("Cargo.toml"), "[package]\n").unwrap();
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "first"]);
        register_project(&db, "widget", &repo);

        let listed = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let trimmed = text::listing(&listed);
        assert!(trimmed.get("ok").is_none());
        let section = &trimmed["files"][0]["sections"][1];
        assert_eq!(section["heading"], "## Build and test");
        assert!(section.get("start_line").is_none() && section.get("owed").is_none());
        let hash = section["hash"].as_str().unwrap().to_string();

        let refused = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": hash,
                "verdicts": [ { "statement": 0, "reason": "structural" } ]
            }),
        )
        .await;
        assert_eq!(
            text::refused(&refused),
            "Refused: 1 statement of ## Build and test has no verdict: 1 \"clippy is clean\"."
        );

        let answered = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": hash,
                "verdicts": [
                    { "statement": 0, "covers": "existence", "checks": [{
                        "claim": "Cargo.toml exists", "kind": "path",
                        "spec": { "path": "Cargo.toml" } }] },
                    { "statement": 1, "reason": "uncheckable", "why": "a matter of taste" },
                ]
            }),
        )
        .await;
        let said = text::proposed(&answered);
        assert!(
            said.starts_with(
                "## Build and test answered: 0 kept, 1 admitted, 0 retired, 0 ignored. "
            ),
            "{said}"
        );
        assert!(
            said.contains("Status block written to AGENTS.md."),
            "{said}"
        );
        assert!(said.ends_with("1 section still needs verdicts."), "{said}");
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

    #[tokio::test]
    async fn a_note_about_what_a_file_says_still_holds_after_the_file_is_renamed() {
        let Bed { app, db, .. } = bed("follow-move");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git_in(&repo, &["init", "-q"]);
        std::fs::write(repo.join("src/observe.rs"), "pub fn specific_names() {}\n").unwrap();
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "first"]);
        let file = crag_core::paths::slash(repo.join("src/observe.rs"));
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "src/observe.rs defines specific_names.",
                "project": "crag",
                "checks": [{ "claim": "src/observe.rs defines specific_names.",
                             "kind": "file_contains",
                             "spec": { "path": file, "pattern": "specific_names" } }]
            }),
        )
        .await;
        let check = saved["accepted"][0].as_i64().unwrap();
        std::fs::create_dir_all(repo.join("src/observe")).unwrap();
        git_in(&repo, &["mv", "src/observe.rs", "src/observe/mod.rs"]);
        git_in(&repo, &["commit", "-q", "-m", "observe becomes a module"]);
        let ask = serde_json::json!({ "query": "specific_names", "project": "crag" });
        let hit = post(&app, "/recall", ask.clone()).await;
        assert_eq!(hit["hits"][0]["facts"]["holds"], 1, "{hit}");
        let one = post(&app, "/recall", serde_json::json!({ "check_id": check })).await;
        assert_eq!(one["readings"][0]["outcome"], "found", "{one}");
        let observed = one["observed"].as_str().unwrap();
        assert!(
            observed.starts_with("src/observe/mod.rs contains \"specific_names\".")
                || observed.contains("observe/mod.rs contains \"specific_names\""),
            "{observed}"
        );
        assert!(observed.contains("observe becomes a module"), "{observed}");
        // Gone from the new path too: said as a rename, then the pattern.
        std::fs::write(repo.join("src/observe/mod.rs"), "pub fn other() {}\n").unwrap();
        git_in(&repo, &["commit", "-q", "-am", "drop it"]);
        post(&app, "/recall", ask).await;
        let gone = post(&app, "/recall", serde_json::json!({ "check_id": check })).await;
        assert_eq!(gone["readings"][0]["outcome"], "missing", "{gone}");
        assert!(
            gone["observed"]
                .as_str()
                .unwrap()
                .contains("does not contain \"specific_names\" either"),
            "{gone}"
        );
    }

    #[tokio::test]
    async fn a_recall_hit_is_its_statements_with_what_was_seen_and_where_it_went() {
        let Bed { app, db, .. } = bed("recall-whereabouts");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git_in(&repo, &["init", "-q"]);
        std::fs::write(repo.join("src/index.ts"), "export {};\n").unwrap();
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "first"]);
        let entry = crag_core::paths::slash(repo.join("src/index.ts"));
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "The entry point is src/index.ts. Everything starts there.",
                "project": "crag",
                "checks": [{ "claim": "The entry point is src/index.ts.", "kind": "path",
                             "spec": { "path": entry } }]
            }),
        )
        .await;
        assert!(saved["ok"].as_bool().unwrap(), "{saved}");
        let (note, check) = (
            saved["source_id"].as_i64().unwrap(),
            saved["accepted"][0].as_i64().unwrap(),
        );
        git_in(&repo, &["mv", "src/index.ts", "src/main.ts"]);
        git_in(
            &repo,
            &["commit", "-q", "-m", "move the entry point to main.ts"],
        );

        let r = post(
            &app,
            "/recall",
            serde_json::json!({ "query": "entry point", "project": "crag" }),
        )
        .await;
        let hit = &r["hits"][0];
        println!("{}", serde_json::to_string_pretty(hit).unwrap());
        assert_eq!(hit["id"], note, "{r}");
        assert_eq!(hit["facts"]["changed"], 1, "{hit}");
        assert_eq!(hit["whole"], format!("recall(source_id={note})"));
        assert!(hit.get("content").is_none(), "no whole story: {hit}");
        let s = &hit["statements"][0];
        assert_eq!(s["check_id"], check);
        assert_eq!(s["text"], "The entry point is src/index.ts.");
        assert_eq!(s["fact"], "changed");
        assert_eq!(s["whereabouts"]["renamed_to"]["path"], "src/main.ts", "{s}");
        let observed = s["observed"].as_str().unwrap();
        assert!(
            observed.starts_with(&format!("{entry} does not exist. Commit ")),
            "{observed}"
        );
        assert!(
            observed.ends_with(", \"move the entry point to main.ts\") renamed it to src/main.ts."),
            "{observed}"
        );

        // recall(check_id): the same sentence, what it reads, and its
        // readings, newest first.
        let one = post(&app, "/recall", serde_json::json!({ "check_id": check })).await;
        assert_eq!(one["observed"], s["observed"], "{one}");
        assert_eq!(one["reads"], format!("path {entry}"));
        assert_eq!(one["whereabouts"], s["whereabouts"]);
        assert_eq!(one["readings"][0]["outcome"], "missing", "{one}");
        assert!(one["trusted_since"].is_string(), "{one}");

        // recall(source_id): the note whole.
        let whole = post(&app, "/recall", serde_json::json!({ "source_id": note })).await;
        assert_eq!(
            whole["story"],
            "The entry point is src/index.ts. Everything starts there.\nrefs: none"
        );
        assert_eq!(whole["facts"]["changed"], 1);
        assert_eq!(whole["statements"][0]["fact"], "changed");
        assert_eq!(whole["origin"], "ledger");

        // The failing reading's whereabouts were stored once, on its row.
        let stored: Option<String> = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT whereabouts FROM check_results ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(stored.unwrap().contains("src/main.ts"));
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
        assert_eq!(calls, vec!["save", "recall", "propose", "report", "retire"]);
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
    async fn save_with_a_source_id_adds_checks_to_that_note_and_can_replace_one() {
        let Bed { app, file, .. } = bed("save-source-id");
        let first = seeded_check(&app, &file, "still says loopback").await;
        let saved = post(
            &app,
            "/save",
            serde_json::json!({ "story": "the file still mentions loopback" }),
        )
        .await;
        let note = saved["source_id"].as_i64().unwrap();

        let added = post(
            &app,
            "/save",
            serde_json::json!({
                "source_id": note,
                "checks": [{
                    "claim": "the file still mentions loopback",
                    "kind": "file_contains",
                    "spec": {
                        "path": file.to_string_lossy().replace('\\', "/"),
                        "pattern": "loopback",
                    },
                    "replaces": first,
                }],
            }),
        )
        .await;
        assert_eq!(added["ok"], true, "{added}");
        assert_eq!(added["source_id"], note);
        let replacement = added["accepted"][0].as_i64().unwrap();
        assert_ne!(replacement, first);

        let old = post(&app, "/recall", serde_json::json!({ "check_id": first })).await;
        assert!(old["retired"].is_object(), "replaced means retired: {old}");
        assert!(
            old["observed"].is_null(),
            "a retired check is not read: {old}"
        );
        let new = post(
            &app,
            "/recall",
            serde_json::json!({ "check_id": replacement }),
        )
        .await;
        assert_eq!(new["ok"], true, "{new}");
        assert_eq!(new["site"]["note"], note);
    }

    #[tokio::test]
    async fn save_returns_every_new_check_whose_birth_read_did_not_hold() {
        let Bed { app, file, .. } = bed("save-born-failing");
        let path = file.to_string_lossy().replace('\\', "/");
        let missing = format!("{path}.gone");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "the daemon binds loopback, never 0.0.0.0; subject.txt.gone is there",
                "checks": [
                    { "claim": "still says loopback", "kind": "file_contains",
                      "spec": { "path": path, "pattern": "loopback" } },
                    { "claim": "says 0.0.0.0", "kind": "file_contains",
                      "spec": { "path": path, "pattern": "0.0.0.0" } },
                    { "claim": "subject.txt.gone is there", "kind": "path",
                      "spec": { "path": missing } },
                ],
            }),
        )
        .await;
        assert_eq!(saved["ok"], true, "{saved}");
        let note = saved["source_id"].as_i64().unwrap();
        let ids: Vec<i64> = saved["accepted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        let exits = |id: i64| {
            format!(
                "fix the check: save(source_id={note}, checks:[{{…, replaces: {id}}}]) \
                 · the claim is stale: supersede the note · retire({id})"
            )
        };
        assert_eq!(
            saved["born_failing"],
            serde_json::json!([
                {
                    "check_id": ids[1],
                    "claim": "says 0.0.0.0",
                    "fact": "unknown",
                    "found": format!("not found in {path}: \"0.0.0.0\""),
                    "exits": exits(ids[1]),
                },
                {
                    "check_id": ids[2],
                    "claim": "subject.txt.gone is there",
                    "fact": "unknown",
                    "found": format!("{missing} does not exist"),
                    "exits": exits(ids[2]),
                },
            ]),
            "{saved}"
        );

        // Saving the same claims again admits nothing new and reads nothing.
        let again = post(
            &app,
            "/save",
            serde_json::json!({
                "source_id": note,
                "checks": [{ "claim": "says 0.0.0.0", "kind": "file_contains",
                             "spec": { "path": path, "pattern": "0.0.0.0" } }],
            }),
        )
        .await;
        assert_eq!(again["accepted"][0], ids[1]);
        assert_eq!(again["born_failing"], serde_json::json!([]));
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
    async fn recall_takes_a_query_or_a_check_id_and_never_both() {
        let Bed { app, .. } = bed("recall-shape");
        let neither = post(&app, "/recall", serde_json::json!({})).await;
        assert_eq!(neither["ok"], false, "{neither}");
        let both = post(
            &app,
            "/recall",
            serde_json::json!({ "query": "x", "check_id": 1 }),
        )
        .await;
        assert_eq!(both["ok"], false, "{both}");
        let search = post(&app, "/recall", serde_json::json!({ "query": "loopback" })).await;
        assert_eq!(search["ok"], true, "{search}");
        assert!(search["hits"].is_array());
    }

    #[tokio::test]
    async fn propose_with_a_path_alone_lists_that_file_and_refuses_half_a_submission() {
        let Bed { app, db, .. } = bed("propose-shapes");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("AGENTS.md"), "# One\nbody\n").unwrap();
        std::fs::write(repo.join("CLAUDE.md"), "# Claude\nbody\n").unwrap();
        register_project(&db, "widget", &repo);

        let all = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        assert_eq!(all["files"].as_array().unwrap().len(), 2, "{all}");

        let one = post(
            &app,
            "/propose",
            serde_json::json!({ "project": "widget", "path": "CLAUDE.md" }),
        )
        .await;
        assert_eq!(one["ok"], true, "{one}");
        let files = one["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], "CLAUDE.md");
        let hash = files[0]["sections"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();

        let not_one = post(
            &app,
            "/propose",
            serde_json::json!({ "project": "widget", "path": "README.md" }),
        )
        .await;
        assert_eq!(not_one["ok"], false, "{not_one}");

        let no_path = post(
            &app,
            "/propose",
            serde_json::json!({ "project": "widget", "section": hash,
                                "verdicts": [{ "statement": 0, "reason": "structural" }] }),
        )
        .await;
        assert_eq!(no_path["ok"], false, "{no_path}");
        let no_section = post(
            &app,
            "/propose",
            serde_json::json!({ "project": "widget", "path": "CLAUDE.md",
                                "verdicts": [{ "statement": 0, "reason": "structural" }] }),
        )
        .await;
        assert_eq!(no_section["ok"], false, "{no_section}");

        let submitted = post(
            &app,
            "/propose",
            serde_json::json!({ "project": "widget", "path": "CLAUDE.md", "section": hash,
                                "verdicts": [{ "statement": 0, "reason": "structural" }] }),
        )
        .await;
        assert_eq!(submitted["ok"], true, "{submitted}");
        assert_eq!(submitted["section"], hash);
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
    async fn reconcile_asks_the_named_checks_and_reports_only_what_moved() {
        let Bed { app, file, .. } = bed("basic");
        let same_check = seeded_check(&app, &file, "still says loopback").await;

        // The first reading has nothing to compare — never news on its own.
        let first = post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [{
                "lane": "lane-1", "repo_path": "/repo", "head": "commit-1",
                "check_ids": [same_check],
            }]}),
        )
        .await;
        assert!(first["ok"].as_bool().unwrap());
        assert!(first["news"].as_array().unwrap().is_empty(), "{first}");

        // The world does not move; asking again must report nothing either.
        let second = post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [{
                "lane": "lane-1", "repo_path": "/repo", "head": "commit-2",
                "check_ids": [same_check],
            }]}),
        )
        .await;
        assert!(
            second["news"].as_array().unwrap().is_empty(),
            "`same` is not news: {second}"
        );

        // Now it moves, and the very next reconcile says so.
        std::fs::write(&file, "gone now\n").unwrap();
        let third = post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [{
                "lane": "lane-1", "repo_path": "/repo", "head": "commit-3",
                "check_ids": [same_check],
            }]}),
        )
        .await;
        let news = third["news"].as_array().unwrap();
        assert_eq!(news.len(), 1, "{third}");
        assert_eq!(news[0]["check_id"].as_i64().unwrap(), same_check);
        assert_eq!(news[0]["state"].as_str().unwrap(), "changed");
        assert_eq!(news[0]["outcome"].as_str().unwrap(), "found");
        assert_eq!(news[0]["fact"].as_str().unwrap(), "changed");
    }

    #[tokio::test]
    async fn reconcile_alone_rewrites_a_stale_status_block_with_no_second_propose() {
        // `/propose` writing the block covers the SLOW loop. This is the
        // FAST loop, the other half: a rule that held when it was
        // admitted rots between two commits, nobody re-runs `/propose` on it,
        // and a reconcile pass alone is what has to put CHANGED in the file.
        let Bed { app, db, .. } = bed("reconcile-writes-block");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nthe entry point bin/tool.js calls console.log\n\n## Two\nmore",
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "the rule and the thing it describes",
            ],
        );
        register_project(&db, "widget", &repo);

        let scanned = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let section_hash = scanned["files"][0]["sections"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();
        let proposed = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "bin/tool.js calls console.log",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                ]
            }),
        )
        .await;
        let check_id = proposed["admitted"][0]["check_id"].as_i64().unwrap();

        let agents_md = repo.join("AGENTS.md");
        let after_propose = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            !after_propose.contains("CHANGED"),
            "the target still exists at admission: {after_propose}"
        );

        // The rot: the tool disappears, and nobody touches AGENTS.md or
        // calls /propose again.
        std::fs::remove_file(repo.join("bin/tool.js")).unwrap();

        let reconciled = post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [{
                "lane": "lane-1", "repo_path": repo.to_string_lossy(), "head": "commit-2",
                "check_ids": [check_id],
            }]}),
        )
        .await;
        let news = reconciled["news"].as_array().unwrap();
        assert_eq!(news.len(), 1, "{reconciled}");
        assert_eq!(
            (news[0]["fact"].as_str(), news[0]["outcome"].as_str()),
            (Some("changed"), Some("missing")),
            "{reconciled}"
        );

        let after_reconcile = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            after_reconcile.contains("CHANGED"),
            "reconcile alone should have rewritten the block: {after_reconcile}"
        );

        // The tool comes back — a branch switch, a revert, anything that
        // makes the address answer again. `reply.rs`'s epoch rule records
        // this as `first`, not `changed`, because nothing was observed
        // across the gap. `news` stays quiet (this is not a fact worth a
        // transcript line), but the file must still stop asserting rot that
        // is no longer true — a block frozen on CHANGED forever, waiting on a
        // `/propose` nothing here triggers, is worse than not writing at all.
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi again');\n").unwrap();
        let recovered = post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [{
                "lane": "lane-1", "repo_path": repo.to_string_lossy(), "head": "commit-3",
                "check_ids": [check_id],
            }]}),
        )
        .await;
        assert_eq!(
            recovered["news"].as_array().unwrap().len(),
            0,
            "a returning address is not transcript news: {recovered}"
        );
        let after_recovery = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            !after_recovery.contains("CHANGED"),
            "the block must clear once crag has re-read the target and found it fine: {after_recovery}"
        );
    }

    #[tokio::test]
    async fn reconcile_advances_the_watermark_so_the_same_range_is_never_reported_twice() {
        let Bed { app, file, db } = bed("watermark");
        let check = seeded_check(&app, &file, "claim").await;

        assert!(post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [{
                "lane": "lane-w", "repo_path": "/repo", "head": "commit-1",
                "check_ids": [check],
            }]}),
        )
        .await["ok"]
            .as_bool()
            .unwrap());

        // Reading the SAME ledger file the router just wrote to — never a
        // second handle held open, since the router's own write connection
        // owns it for the daemon's whole life. This is the ground truth: the
        // watermark is not just present in the response, it is on disk.
        let store = Store::open_readonly(&db).unwrap();
        let w = store.watermark("lane-w").unwrap();
        assert_eq!(w.unwrap().commit, "commit-1");
    }

    #[tokio::test]
    async fn two_repos_in_one_reconcile_advance_two_independent_watermarks() {
        let Bed { app, file, .. } = bed("two-repos");
        let a = seeded_check(&app, &file, "claim a").await;
        let b = seeded_check(&app, &file, "claim b").await;

        let resp = post(
            &app,
            "/reconcile",
            serde_json::json!({ "repos": [
                { "lane": "lane-a", "repo_path": "/a", "head": "commit-a", "check_ids": [a] },
                { "lane": "lane-b", "repo_path": "/b", "head": "commit-b", "check_ids": [b] },
            ]}),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert!(resp["news"].as_array().unwrap().is_empty());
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

    #[tokio::test]
    async fn propose_without_a_path_lists_an_instruction_files_sections_by_project() {
        let Bed { app, db, .. } = bed("scan");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("AGENTS.md"), "# One\nbody\n\n## Two\nmore").unwrap();
        register_project(&db, "widget", &repo);

        let resp = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        assert!(resp["ok"].as_bool().unwrap());
        let files = resp["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], "AGENTS.md");
        let sections = files[0]["sections"].as_array().unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[1]["heading"], "## Two");
        assert_eq!(sections[1]["lines"][0], 4);
        // Content never crosses the wire — only what a caller needs to Read
        // the right lines itself.
        assert!(files[0].get("content").is_none());
        assert!(sections[0].get("content").is_none());
    }

    #[tokio::test]
    async fn listing_an_unknown_project_fails_named_not_silent() {
        let Bed { app, .. } = bed("scan-unknown");
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({ "project": "never-registered" }),
        )
        .await;
        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert!(resp["error"].as_str().unwrap().contains("never-registered"));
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

    #[tokio::test]
    async fn a_first_prompt_names_the_instruction_statements_no_propose_answered() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("first-unread", agents_md_fixture()).await;
        let repo = db.parent().unwrap().join("repo");
        std::fs::write(repo.join("one.txt"), "x").unwrap();
        let listed = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let owed = |i: usize| {
            listed["files"][0]["sections"][i]["statements"]
                .as_array()
                .unwrap()
                .len() as u64
        };
        let first = |session: &str| {
            serde_json::json!({
                "session": session, "projects": ["widget"],
                "cwd": crag_core::paths::slash(&repo),
            })
        };

        let before = post(&app, "/first-prompt", first("s1")).await;
        assert_eq!(before["unread"][0]["path"], "AGENTS.md", "{before}");
        assert_eq!(
            before["unread"][0]["statements"],
            owed(0) + owed(1),
            "{before}"
        );

        let check = serde_json::json!({
            "claim": "one.txt exists", "kind": "path", "spec": { "path": "one.txt" }
        });
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [ { "statement": 0, "checks": [check] } ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");

        let after = post(&app, "/first-prompt", first("s2")).await;
        assert_eq!(after["unread"][0]["statements"], owed(1), "{after}");
    }

    #[tokio::test]
    async fn a_note_that_supersedes_another_takes_none_of_its_checks() {
        let Bed { app, file, .. } = bed("inherit");
        let old = seeded_check(&app, &file, "the daemon binds loopback only").await;
        let old_note = post(&app, "/recall", serde_json::json!({ "check_id": old })).await
            ["source_id"]
            .as_i64()
            .unwrap();
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "the daemon is reached through the bridge",
                "project": "crag",
                "supersedes": old_note,
            }),
        )
        .await;
        assert_eq!(saved["ok"], true, "{saved}");
        assert!(saved.get("inherited").is_none(), "{saved}");
        let one = post(&app, "/recall", serde_json::json!({ "check_id": old })).await;
        assert_eq!(one["source_id"], old_note, "{one}");
        assert!(
            one["retired"]["reason"]
                .as_str()
                .unwrap()
                .contains("replaced by"),
            "{one}"
        );
    }

    #[tokio::test]
    async fn a_proposed_check_is_anchored_by_its_line_not_by_its_claim() {
        // The claim names Cargo.toml; the line does not. A fact about the
        // line cannot come from a file the line never mentions, however the
        // agent paraphrased it.
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-anchor-line", agents_md_fixture()).await;
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "existence", "checks": [{
                        "claim": "Cargo.toml exists", "kind": "path",
                        "spec": { "path": "Cargo.toml" }
                    }]},
                ]
            }),
        )
        .await;
        assert_eq!(resp["ok"], false, "{resp}");
        assert!(
            resp["error"].as_str().unwrap().starts_with("unanchored"),
            "{resp}"
        );
    }

    #[tokio::test]
    async fn a_new_check_is_admitted_and_run_once_immediately() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-new", agents_md_fixture()).await;

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                ]
            }),
        )
        .await;

        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let admitted = resp["admitted"].as_array().unwrap();
        assert_eq!(admitted.len(), 1);
        assert!(admitted[0]["check_id"].as_i64().is_some());
        // The birth test ran: the check read its target immediately, and
        // the file does contain the pattern.
        assert_eq!(admitted[0]["fact"], "holds");
        assert!(resp["kept"].as_array().unwrap().is_empty());
        assert!(resp["retired"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn propose_returns_a_new_check_whose_birth_read_did_not_hold() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-born-failing", agents_md_fixture()).await;
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "NOTES.md has a heading # Nowhere",
                        "kind": "file_contains",
                        "spec": { "path": "NOTES.md", "pattern": "# Nowhere" }
                    }]},
                ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let id = resp["admitted"][0]["check_id"].as_i64().unwrap();
        // A check that did not hold at birth was never seen to hold: it is
        // shown as `unproven`, and `found` says what the reading was.
        assert_eq!(resp["admitted"][0]["fact"], "unknown");
        assert!(resp.get("uncorroborated").is_none(), "{resp}");
        assert_eq!(
            resp["born_failing"],
            serde_json::json!([{
                "check_id": id,
                "claim": "NOTES.md has a heading # Nowhere",
                "fact": "unknown",
                "found": "NOTES.md does not exist",
                "exits": format!(
                    "fix the check: propose the section again with the check corrected \
                     · the claim is stale: edit the line · retire({id})"
                ),
            }]),
            "{resp}"
        );
    }

    #[tokio::test]
    async fn proposing_one_section_never_retires_another_sections_checks() {
        // The reconcile set for one `/propose` call must be scoped to the
        // section just answered. `agents_md_fixture()` has two: admitting a
        // check in `# One`, then proposing `## Two` on its own, must leave
        // One's check live — proposing Two says nothing about whether One's
        // claim is still being made, only that Two's lines were just read.
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-cross-section", agents_md_fixture()).await;

        let one = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                ]
            }),
        )
        .await;
        let one_check_id = one["admitted"][0]["check_id"].as_i64().unwrap();

        // Admitting One's check already wrote a status block into the file,
        // so list again rather than trust the line numbers from before — the
        // whole point of content-addressed identity is that this is safe to
        // do.
        let scanned = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let two = &scanned["files"][0]["sections"][1];
        let two_hash = two["hash"].as_str().unwrap().to_string();
        assert_eq!(two["statements"].as_array().unwrap().len(), 1, "{two}");
        let verdicts = serde_json::json!([{ "statement": 0, "reason": "structural" }]);

        // Section Two answered with no checks at all — the sharpest form of
        // the bug: a section that proposes NOTHING must still not read as
        // "One's check was not proposed again."
        let two = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": two_hash,
                "verdicts": verdicts
            }),
        )
        .await;

        assert!(two["ok"].as_bool().unwrap(), "{two}");
        assert!(
            two["retired"].as_array().unwrap().is_empty(),
            "proposing Two must not retire anything from One: {two}"
        );

        // `recall(check_id)` only ever finds a LIVE check (`store.live_checks()`) —
        // a retired one fails named, "not found or retired". Succeeding
        // here is the proof that proposing Two left One's check alone.
        let explained = post(
            &app,
            "/recall",
            serde_json::json!({ "check_id": one_check_id }),
        )
        .await;
        assert_eq!(
            explained["ok"].as_bool(),
            Some(true),
            "One's check must still be live: {explained}"
        );
    }

    #[tokio::test]
    async fn a_verdict_naming_a_statement_outside_the_section_is_refused() {
        // The converse of "incomplete". A check admitted at a line no
        // section owns would sit outside every section's line range, and
        // `/propose`'s retirement is scoped to a section's lines — such a
        // check could then never be retired short of calling `/retire`
        // directly, however many times the section it was wrongly
        // attributed to gets re-proposed without it.
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-out-of-section", agents_md_fixture()).await;

        // Statement 999 carries an actual check, not just an empty verdict:
        // the real harm this guard exists to prevent is a check landing on a
        // statement no section will ever claim, not merely an unused index
        // being named.
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "reason": "structural" },
                    { "statement": 999, "covers": "full", "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]}
                ]
            }),
        )
        .await;

        assert_eq!(resp["ok"].as_bool(), Some(false), "{resp}");
        assert_eq!(resp["unknown_statements"], serde_json::json!([999]));
        assert!(
            resp["admitted"].is_null(),
            "a refused proposal must admit nothing at all: {resp}"
        );
    }

    #[tokio::test]
    async fn an_incomplete_section_is_refused_and_names_what_is_missing() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-incomplete", THREE_STATEMENTS).await;

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [ { "statement": 0, "reason": "structural" } ]
            }),
        )
        .await;

        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert_eq!(
            resp["missing_statements"],
            serde_json::json!([
                { "statement": 1, "lines": [3, 4], "text": "Second one wraps onto a line." },
                { "statement": 2, "lines": [4], "text": "Third one is short." },
            ])
        );
    }

    #[tokio::test]
    async fn a_checkless_statement_with_no_reason_is_refused_and_named() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("propose-reasonless", THREE_STATEMENTS).await;

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "reason": "structural" },
                    { "statement": 1 },
                    { "statement": 2, "reason": "uncheckable" }
                ]
            }),
        )
        .await;

        assert_eq!(resp["ok"].as_bool(), Some(false), "{resp}");
        assert_eq!(
            resp["error"],
            "unexplained: a statement with no checks and no ambiguous rewrite needs a reason: \
             structural, example, conditional, or uncheckable with a why"
        );
        assert_eq!(resp["reasonless_statements"], serde_json::json!([1, 2]));
        let conn = rusqlite::Connection::open(&db).unwrap();
        let stored: i64 = conn
            .query_row("SELECT COUNT(*) FROM statement_reasons", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, 0, "a refused section stores nothing");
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

    #[tokio::test]
    async fn statement_reasons_are_stored_and_replaced_on_re_propose() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("propose-reasons", agents_md_fixture()).await;
        let agents_md = db.parent().unwrap().join("repo").join("AGENTS.md");
        let body = |only: serde_json::Value| {
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [ only ]
            })
        };

        let resp = post(
            &app,
            "/propose",
            body(serde_json::json!({
                "statement": 0, "reason": "uncheckable", "why": "a matter of taste"
            })),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert_eq!(
            line_reasons(&db),
            vec![(0, "uncheckable".into(), Some("a matter of taste".into()))]
        );
        let block = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            block.contains("· 0 unknown · 1 uncheckable · checked "),
            "{block}"
        );
        assert!(
            block.contains(
                "UNCHECKABLE: stated, but nothing crag can read answers it.\n  \
                 line 2    the file AGENTS.md contains \"# One\", one.txt exists, and NOTES.md says \"# Nowhere\": a matter of taste\n"
            ),
            "{block}"
        );

        let resp = post(
            &app,
            "/propose",
            body(serde_json::json!({ "statement": 0, "reason": "example" })),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert_eq!(line_reasons(&db), vec![(0, "example".into(), None)]);
        let block = std::fs::read_to_string(&agents_md).unwrap();
        assert!(!block.contains("uncheckable"), "{block}");
        assert!(!block.contains("UNCHECKABLE"), "{block}");
    }

    #[tokio::test]
    async fn an_edited_checked_statement_names_its_section_until_it_is_proposed_again() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("propose-edited", agents_md_fixture()).await;
        let repo = db.parent().unwrap().join("repo");
        let agents_md = repo.join("AGENTS.md");
        std::fs::write(repo.join("one.txt"), "x").unwrap();
        let check = serde_json::json!({
            "claim": "one.txt exists", "kind": "path", "spec": { "path": "one.txt" }
        });
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [ { "statement": 0, "covers": "existence", "checks": [check.clone()] } ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let block = std::fs::read_to_string(&agents_md).unwrap();
        assert!(!block.contains("edited since"), "{block}");

        // A person rewrites the very line the check is anchored to.
        let edited = block.replacen(
            "the file AGENTS.md contains \"# One\"",
            "one.txt must exist",
            1,
        );
        std::fs::write(&agents_md, &edited).unwrap();

        let listed = post(
            &app,
            "/propose",
            serde_json::json!({ "project": "widget", "path": "AGENTS.md" }),
        )
        .await;
        let sections = listed["files"][0]["sections"].as_array().unwrap();
        assert_eq!(sections[0]["needs_extraction"], true, "{listed}");
        let new_hash = sections[0]["hash"].as_str().unwrap().to_string();
        let two_hash = sections[1]["hash"].as_str().unwrap().to_string();

        // Proposing the other section rewrites the block: it now names the
        // edited one.
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": two_hash,
                "verdicts": [ { "statement": 0, "reason": "example" } ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let block = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            block.contains(
                "\n1 section edited since their checks were written: propose \"# One\"\n"
            ),
            "{block}"
        );
        assert!(!block.contains("never proposed"), "{block}");
        // The check whose statement was rewritten is still listed, saying
        // where to propose: never silently dropped.
        assert!(
            block.contains("one.txt exists \u{b7} ")
                && block.contains("\u{b7} statement changed, propose # One again"),
            "{block}"
        );

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": new_hash,
                "verdicts": [ { "statement": 0, "covers": "existence", "checks": [check] } ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let block = std::fs::read_to_string(&agents_md).unwrap();
        assert!(!block.contains("edited since"), "{block}");
        assert!(!block.contains("statement changed"), "{block}");
    }

    #[tokio::test]
    async fn a_stale_section_hash_is_refused_not_silently_applied() {
        let ProposeBed { app, .. } = propose_bed("propose-stale", agents_md_fixture()).await;

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": "not-a-real-hash",
                "verdicts": [ { "statement": 0, "reason": "structural" } ]
            }),
        )
        .await;

        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert!(resp["error"].as_str().unwrap().contains("list it"));
    }

    #[tokio::test]
    async fn proposing_the_same_claim_twice_keeps_it_rather_than_duplicating() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-idempotent", agents_md_fixture()).await;
        let verdicts = serde_json::json!([
            { "statement": 0, "covers": "full", "checks": [{
                "claim": "AGENTS.md contains the heading # One",
                "kind": "file_contains",
                "spec": { "path": "AGENTS.md", "pattern": "# One" }
            }]},
        ]);
        let body = serde_json::json!({
            "project": "widget", "path": "AGENTS.md", "section": section_hash,
            "verdicts": verdicts
        });

        let first = post(&app, "/propose", body.clone()).await;
        let id = first["admitted"][0]["check_id"].as_i64().unwrap();

        let second = post(&app, "/propose", body).await;
        assert!(second["admitted"].as_array().unwrap().is_empty());
        let kept = second["kept"].as_array().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["check_id"], id, "the same claim is the same check");
        assert_eq!(kept[0]["statement"], 0);
        assert_eq!(kept[0]["line"], 2);
    }

    #[tokio::test]
    async fn save_never_adds_a_check_to_an_instruction_file() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("attach-to-file", agents_md_fixture()).await;
        let proposed = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [ { "statement": 0, "reason": "structural" } ]
            }),
        )
        .await;
        let source_id = proposed["source_id"].as_i64().unwrap();
        let attached = post(
            &app,
            "/save",
            serde_json::json!({
                "source_id": source_id,
                "checks": [{
                    "claim": "AGENTS.md contains the word more",
                    "kind": "file_contains",
                    "spec": { "path": "AGENTS.md", "pattern": "more" }
                }]
            }),
        )
        .await;
        assert_eq!(attached["ok"], false, "{attached}");
        assert!(
            attached["error"].as_str().unwrap().contains("AGENTS.md"),
            "{attached}"
        );
    }

    #[tokio::test]
    async fn propose_refuses_a_path_that_is_not_an_instruction_file() {
        let ProposeBed {
            app,
            db,
            section_hash,
            ..
        } = propose_bed("propose-outside", agents_md_fixture()).await;
        let outside = db.parent().unwrap().join("outside.md");
        std::fs::write(&outside, "# One\nx\n").unwrap();
        for path in ["../outside.md", "README.md", "docs/AGENTS.md"] {
            let resp = post(
                &app,
                "/propose",
                serde_json::json!({
                    "project": "widget", "path": path, "section": section_hash,
                    "verdicts": [ { "statement": 0, "reason": "structural" } ]
                }),
            )
            .await;
            assert_eq!(resp["ok"], false, "{path}: {resp}");
        }
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "# One\nx\n",
            "nothing outside the project was written"
        );
    }

    #[tokio::test]
    async fn a_claim_dropped_from_the_next_proposal_is_retired() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-retire", agents_md_fixture()).await;
        let with_check = serde_json::json!({
            "project": "widget", "path": "AGENTS.md", "section": section_hash,
            "verdicts": [
                { "statement": 0, "covers": "full", "checks": [{
                    "claim": "AGENTS.md contains the heading # One",
                    "kind": "file_contains",
                    "spec": { "path": "AGENTS.md", "pattern": "# One" }
                }]},
            ]
        });
        let first = post(&app, "/propose", with_check).await;
        let id = first["admitted"][0]["check_id"].as_i64().unwrap();

        let without_check = serde_json::json!({
            "project": "widget", "path": "AGENTS.md", "section": section_hash,
            "verdicts": [ { "statement": 0, "reason": "structural" } ]
        });
        let second = post(&app, "/propose", without_check).await;
        assert_eq!(second["retired"], serde_json::json!([id]));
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

    #[tokio::test]
    async fn a_note_is_proposed_statement_by_statement_and_reports_its_coverage() {
        let Bed { app, file, .. } = bed("propose-note");
        let path = file.to_string_lossy().replace('\\', "/");
        let story = RETRY_NOTE.replace("SUBJECT", &path);
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": story,
                "project": "crag",
                // A check saved beside the story has no statement: proposing
                // the story must not retire it.
                "checks": [{ "claim": "subject says daemon", "kind": "file_contains",
                             "spec": { "path": path, "pattern": "daemon" } }],
            }),
        )
        .await;
        assert_eq!(saved["ok"], true, "{saved}");
        assert_eq!(saved["statements_owed"], 4, "{saved}");
        let note = saved["source_id"].as_i64().unwrap();
        let saved_check = saved["accepted"][0].as_i64().unwrap();

        // Never proposed: no coverage anywhere.
        let r = post(
            &app,
            "/recall",
            serde_json::json!({"query": "retry logic", "project": "crag"}),
        )
        .await;
        assert_eq!(r["hits"][0]["id"].as_i64(), Some(note), "{r}");
        assert!(r["hits"][0].get("coverage").is_none(), "{r}");

        let listed = post(&app, "/propose", serde_json::json!({ "source_id": note })).await;
        assert_eq!(listed["ok"], true, "{listed}");
        assert!(listed.get("coverage").is_none(), "{listed}");
        let sections = listed["sections"].as_array().unwrap();
        assert_eq!(sections.len(), 2, "{listed}");
        assert_eq!(
            sections[0]["statements"].as_array().unwrap().len(),
            2,
            "{listed}"
        );
        assert_eq!(
            sections[0]["statements"][1],
            serde_json::json!({
                "index": 1, "lines": [4], "text": "The subject still says loopback.",
                "kind": "sentence", "anchors": []
            })
        );
        assert_eq!(sections[1]["statements"][0]["kind"], "list_item");
        assert_eq!(
            sections[1]["statements"][1]["text"],
            "Retries are idempotent."
        );
        assert!(sections.iter().all(|s| s["needs_extraction"] == true));

        // A section left half-answered is refused.
        let half = post(
            &app,
            "/propose",
            serde_json::json!({
                "source_id": note, "section": sections[0]["hash"],
                "verdicts": [{ "statement": 0, "reason": "uncheckable", "why": "x" }],
            }),
        )
        .await;
        assert_eq!(half["ok"], false, "{half}");
        assert!(half.to_string().contains("missing_statements"), "{half}");

        // A statement that says two things gets two checks in one verdict.
        let first = post(
            &app,
            "/propose",
            serde_json::json!({
                "source_id": note, "section": sections[0]["hash"],
                "verdicts": [
                    { "statement": 0, "covers": "partial",
                      "gap": "that the retry logic is in it",
                      "checks": [{ "claim": "subject.txt exists", "kind": "path",
                                   "spec": { "path": path } }] },
                    { "statement": 1, "covers": "full",
                      "checks": [{ "claim": "subject says loopback",
                                   "kind": "file_contains",
                                   "spec": { "path": path, "pattern": "loopback" } },
                                 { "claim": "subject says subject", "kind": "file_contains",
                                   "spec": { "path": path, "pattern": "subject" } }] },
                ],
            }),
        )
        .await;
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["status_block_written"], false, "{first}");
        assert!(first["corroboration"]
            .as_str()
            .unwrap()
            .starts_with("skipped"));
        assert_eq!(
            first["coverage"],
            // The check saved beside the story sits on the sentence that
            // names the subject, so it counts too; "Retry logic lives in"
            // and "still" are left unread by the path and pattern checks.
            serde_json::json!({"statements_owed": 4, "statements_answered": 2, "checks": 4,
                               "uncheckable": 0, "partial": 0})
        );
        assert_eq!(first["retired"], serde_json::json!([]), "{first}");

        let second = post(
            &app,
            "/propose",
            serde_json::json!({
                "source_id": note, "section": sections[1]["hash"],
                "verdicts": [
                    { "statement": 0, "covers": "existence",
                      "checks": [{ "claim": "subject.txt.gone is gone", "kind": "path",
                                   "spec": { "path": format!("{path}.gone"),
                                             "expect": "absent" } }] },
                    { "statement": 1, "reason": "uncheckable", "why": "dry run" },
                ],
            }),
        )
        .await;
        assert_eq!(second["ok"], true, "{second}");
        // Every checked sentence leaves a word unread ("Retry logic",
        // "still", "old"), and crag says so.
        let full = serde_json::json!({"statements_owed": 4, "statements_answered": 4,
                                      "checks": 5, "uncheckable": 1, "partial": 0});
        assert_eq!(second["coverage"], full);
        assert_eq!(second["born_failing"], serde_json::json!([]), "{second}");

        // The saved check was never placed on a statement and is still live.
        let r = post(
            &app,
            "/recall",
            serde_json::json!({"query": "retry logic", "project": "crag"}),
        )
        .await;
        assert_eq!(r["hits"][0]["coverage"], full, "{r}");
        assert_eq!(
            r["hits"][0]["statements"].as_array().unwrap().len(),
            5,
            "{r}"
        );
        let explained = post(
            &app,
            "/recall",
            serde_json::json!({ "check_id": saved_check }),
        )
        .await;
        assert_eq!(explained["coverage"], full, "{explained}");
        // A check saved beside the story is placed on the sentence of the
        // story that names what it reads.
        assert_eq!(
            explained["site"],
            serde_json::json!({"note": note, "lines": [3],
                               "statement": format!("Retry logic lives in {path}.")})
        );
        // Every name of each sentence is read, so each is covered in full:
        // prose around a name is not a gap in what is checked.
        assert_eq!(explained["covers"], "full", "{explained}");
        let placed = second["admitted"][0]["check_id"].as_i64().unwrap();
        let explained = post(&app, "/recall", serde_json::json!({ "check_id": placed })).await;
        assert_eq!(
            explained["site"],
            serde_json::json!({"note": note, "lines": [7],
                               "statement": format!("the old file {path}.gone is gone")})
        );
        assert_eq!(explained["covers"], "full", "{explained}");
        let partial = first["admitted"][0]["check_id"].as_i64().unwrap();
        let explained = post(&app, "/recall", serde_json::json!({ "check_id": partial })).await;
        assert_eq!(explained["covers"], "full", "{explained}");
        assert!(explained.get("gap").is_none(), "{explained}");

        // A file's source by id, or a path beside a source_id, is refused.
        let both = post(
            &app,
            "/propose",
            serde_json::json!({ "source_id": note, "path": "AGENTS.md" }),
        )
        .await;
        assert_eq!(both["ok"], false, "{both}");
    }

    #[tokio::test]
    async fn what_a_statements_checks_cover_is_computed_from_its_anchors() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("propose-existence", agents_md_fixture()).await;
        let repo = db.parent().unwrap().join("repo");
        std::fs::write(repo.join("one.txt"), "x").unwrap();
        let path_check = serde_json::json!([{
            "claim": "one.txt exists", "kind": "path", "spec": { "path": "one.txt" }
        }]);
        // A declared `covers` is ignored: one anchor of three is read, so the
        // check covers part of its statement and the gap names the rest.
        let partial = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [{ "statement": 0, "covers": "full", "checks": path_check }]
            }),
        )
        .await;
        assert_eq!(partial["ok"], true, "{partial}");
        let id = partial["admitted"][0]["check_id"].as_i64().unwrap();
        let explained = post(&app, "/recall", serde_json::json!({ "check_id": id })).await;
        assert_eq!(explained["covers"], "partial", "{explained}");
        let gap = explained["gap"].as_str().unwrap();
        assert!(
            gap.contains("AGENTS.md") && gap.contains("NOTES.md"),
            "{gap}"
        );
        assert!(!gap.contains("one.txt"), "{gap}");
        let agents = std::fs::read_to_string(repo.join("AGENTS.md")).unwrap();
        assert!(agents.contains("1 partly covered"), "{agents}");

        // Checks on every name it points at cover it in full; the same check
        // is kept and its coverage measured again.
        let listed = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let hash = listed["files"][0]["sections"][0]["hash"].clone();
        let full = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": hash,
                "verdicts": [{ "statement": 0, "checks": [
                    path_check[0].clone(),
                    { "claim": "AGENTS.md says # One", "kind": "file_contains",
                      "spec": { "path": "AGENTS.md", "pattern": "# One" } },
                    { "claim": "NOTES.md says # Nowhere", "kind": "file_contains",
                      "spec": { "path": "NOTES.md", "pattern": "# Nowhere" } }
                ]}]
            }),
        )
        .await;
        assert_eq!(full["ok"], true, "{full}");
        assert_eq!(full["kept"][0]["check_id"], id, "{full}");
        let explained = post(&app, "/recall", serde_json::json!({ "check_id": id })).await;
        assert_eq!(explained["covers"], "full", "{explained}");
        assert!(explained.get("gap").is_none(), "{explained}");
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

    #[tokio::test]
    async fn an_admitted_check_that_held_when_written_is_corroborated_trusted() {
        // The one thing that makes the status block able to say CHANGED or
        // VIOLATED at all: a check with real commit history behind it earns
        // trust the moment it is admitted, not on some later pass.
        let Bed { app, db, .. } = bed("corroborate");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nthe entry point bin/tool.js calls console.log\n\n## Two\nmore",
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "the rule and the thing it describes",
            ],
        );
        register_project(&db, "widget", &repo);

        let scanned = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let section_hash = scanned["files"][0]["sections"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "bin/tool.js calls console.log",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let check_id = resp["admitted"][0]["check_id"].as_i64().unwrap();

        let conn = rusqlite::Connection::open(&db).unwrap();
        let trust: String = conn
            .query_row("SELECT trust FROM checks WHERE id = ?1", [check_id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(trust, "trusted");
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

    #[tokio::test]
    async fn a_check_on_a_file_over_the_read_cap_is_refused_at_birth_as_too_large() {
        // Could not read, never "is not there": the file exists, and no
        // reader will open it, so the check is refused with that reason.
        let Bed { app, file, .. } = bed("too-large");
        let big = file.with_file_name("cli.js");
        std::fs::write(&big, vec![b'x'; crag_core::read::FILE_READ_CAP + 1]).unwrap();
        let path = big.to_string_lossy().replace('\\', "/");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "the bundle cli.js carries its banner `#!/usr/bin/env node`",
                "project": "crag",
                "checks": [
                    { "claim": "cli.js starts with #!/usr/bin/env node", "kind": "file_contains",
                      "spec": { "path": path, "pattern": "#!/usr/bin/env node" } },
                    { "claim": "cli.js exists", "kind": "path", "spec": { "path": path } },
                ],
            }),
        )
        .await;
        assert_eq!(saved["accepted"].as_array().unwrap().len(), 1, "{saved}");
        let reason = saved["rejected"][0]["reason"].as_str().unwrap();
        assert!(reason.ends_with("too large: 9 MB > 8 MB cap"), "{reason}");
        assert_eq!(
            saved["born_failing"],
            serde_json::json!([]),
            "the path holds"
        );
    }

    #[tokio::test]
    async fn a_check_on_the_daemons_own_address_is_answered_in_process() {
        // A port nothing listens on: had the read used a socket it would
        // have come back unreachable. The daemon says it listens there, and
        // answers a check on its own address from its own state.
        let (port, other) = {
            let a = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let b = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            (
                a.local_addr().unwrap().port(),
                b.local_addr().unwrap().port(),
            )
        };
        let dir = std::env::temp_dir().join(format!("crag-daemon-itself-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let app = build_on(db.clone(), None, port).unwrap();
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "the daemon at 127.0.0.1 answers its own /health",
                "project": "crag",
                "checks": [
                    {
                        "claim": "the daemon at 127.0.0.1 serves /health",
                        "kind": "http",
                        "spec": {
                            "url": format!("http://127.0.0.1:{port}/health"),
                            "expect_status": 200,
                            "body_matches": "\"engine\":\"rust\"",
                        },
                    },
                    {
                        "claim": "something else at 127.0.0.1 serves /health",
                        "kind": "http",
                        "spec": { "url": format!("http://127.0.0.1:{other}/health"), "expect_status": 200 },
                    },
                ],
            }),
        )
        .await;
        let ids = saved["accepted"].as_array().unwrap();
        assert_eq!(ids.len(), 2, "{saved}");
        let failing = saved["born_failing"].as_array().unwrap();
        assert_eq!(failing.len(), 1, "only the other port: {saved}");
        assert_eq!(failing[0]["check_id"], ids[1]);
        assert_eq!(failing[0]["fact"], "unknown", "a socket, refused");

        let conn = rusqlite::Connection::open(&db).unwrap();
        let (outcome, reply, receipt): (String, String, String) = conn
            .query_row(
                "SELECT r.outcome, r.reply, r.receipt_json FROM check_results r
                   JOIN check_lanes l ON l.id = r.check_lane_id WHERE l.check_id = ?1",
                [ids[0].as_i64().unwrap()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(outcome, "found");
        assert!(reply.contains("status 200"), "{reply}");
        assert!(reply.contains(": yes"), "{reply}");
        assert!(
            receipt.contains(&format!(
                "http GET http://127.0.0.1:{port}/health (in-process)"
            )),
            "{receipt}"
        );

        let explained = post(&app, "/recall", serde_json::json!({ "check_id": ids[0] })).await;
        assert_eq!(explained["fact"], "holds", "{explained}");
        assert_eq!(explained["fact"], "holds", "{explained}");
    }

    #[tokio::test]
    async fn a_check_whose_birth_read_holds_is_trusted_with_no_history() {
        // propose_bed's fixture is never git-initialised, so corroboration
        // declines; the birth read is a measured reading that holds, and that
        // alone raises trust.
        assert_eq!(
            trust_of_a_check_admitted_with_no_history("birth-holds", "# One").await,
            "trusted"
        );
    }

    #[tokio::test]
    async fn a_check_that_never_held_with_no_history_stays_unproven() {
        assert_eq!(
            trust_of_a_check_admitted_with_no_history("birth-fails", "# Nowhere").await,
            "unproven"
        );
    }

    #[tokio::test]
    async fn propose_writes_the_status_block_into_the_real_file() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("write-block", agents_md_fixture()).await;
        let agents_md = db.parent().unwrap().join("repo").join("AGENTS.md");
        let before = std::fs::read_to_string(&agents_md).unwrap();
        assert!(!before.contains("crag:status"));

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                ]
            }),
        )
        .await;
        assert_eq!(resp["status_block_written"], true);

        let after = std::fs::read_to_string(&agents_md).unwrap();
        assert!(after.contains("<!-- crag:status -->"));
        assert!(after.contains("<!-- crag:end -->"));
        assert!(
            after.starts_with("# One\n"),
            "the original content survives; the block only appends"
        );
    }

    #[tokio::test]
    async fn a_status_block_rewrite_leaves_no_temporary_file_and_is_the_block_placed_in_the_file() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("write-block-atomic", agents_md_fixture()).await;
        let repo = db.parent().unwrap().join("repo");
        let agents_md = repo.join("AGENTS.md");
        let before = std::fs::read_to_string(&agents_md).unwrap();
        let body = serde_json::json!({
            "project": "widget", "path": "AGENTS.md", "section": section_hash,
            "verdicts": [
                { "statement": 0, "covers": "full", "checks": [{
                    "claim": "AGENTS.md contains the heading # One",
                    "kind": "file_contains",
                    "spec": { "path": "AGENTS.md", "pattern": "# One" }
                }]},
            ]
        });
        // Twice: the first write creates the block, the second replaces it
        // over a file that already exists.
        for _ in 0..2 {
            let resp = post(&app, "/propose", body.clone()).await;
            assert_eq!(resp["status_block_written"], true, "{resp}");
        }

        let leftovers: Vec<String> = [repo.clone(), repo.join(".crag")]
            .iter()
            .flat_map(|d| std::fs::read_dir(d).unwrap())
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        // What is on disk is exactly the file as it was with the block
        // placed into it — what a direct write of the same text leaves.
        let after = std::fs::read_to_string(&agents_md).unwrap();
        let start = after.find(crag_core::instruction::status::START).unwrap()
            + crag_core::instruction::status::START.len();
        let end = after.find(crag_core::instruction::status::END).unwrap();
        assert_eq!(
            after,
            crag_core::instruction::status::upsert(&before, after[start..end].trim_matches('\n'))
        );
        let manifest =
            std::fs::read_to_string(repo.join(crag_core::instruction::manifest::PATH)).unwrap();
        assert!(manifest.contains("# One"), "{manifest}");
    }

    #[tokio::test]
    async fn a_second_propose_on_the_same_section_does_not_stack_status_blocks() {
        // The status block's own exclusion from hashing is what makes this
        // safe: writing the block changes the file's bytes, but never the
        // hash of a real section, so the same section_hash still matches on
        // the next call.
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("write-block-twice", agents_md_fixture()).await;
        let agents_md = db.parent().unwrap().join("repo").join("AGENTS.md");
        let body = serde_json::json!({
            "project": "widget", "path": "AGENTS.md", "section": section_hash,
            "verdicts": [
                { "statement": 0, "covers": "full", "checks": [{
                    "claim": "AGENTS.md contains the heading # One",
                    "kind": "file_contains",
                    "spec": { "path": "AGENTS.md", "pattern": "# One" }
                }]},
            ]
        });
        let first = post(&app, "/propose", body.clone()).await;
        assert!(first["ok"].as_bool().unwrap(), "{first}");
        let second = post(&app, "/propose", body).await;
        assert!(second["ok"].as_bool().unwrap(), "{second}");

        let text = std::fs::read_to_string(&agents_md).unwrap();
        assert_eq!(text.matches("<!-- crag:status -->").count(), 1);
    }

    #[tokio::test]
    async fn recall_by_check_id_reports_a_freshly_admitted_checks_corroboration() {
        // A check whose target is still fine reads `first`, not `same` or
        // `changed` -- there is nothing yet to compare it against -- so its
        // GROUP is correctly unproven even once corroboration has earned it
        // trust. Trust answers "did this rule ever hold"; group answers
        // "does the live read agree with something", and a first-ever read
        // has nothing to agree or disagree WITH yet. Corroboration itself,
        // which looks at history rather than at comparison, still reports.
        let Bed { app, db, .. } = bed("explain-corroborated");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nthe entry point bin/tool.js calls console.log\n\n## Two\nmore",
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "the rule and the thing it describes",
            ],
        );
        register_project(&db, "widget", &repo);

        let scanned = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let section_hash = scanned["files"][0]["sections"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();
        let proposed = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "bin/tool.js calls console.log",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                ]
            }),
        )
        .await;
        let check_id = proposed["admitted"][0]["check_id"].as_i64().unwrap();

        let resp = post(&app, "/recall", serde_json::json!({ "check_id": check_id })).await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert_eq!(resp["claim"], "bin/tool.js calls console.log");
        assert_eq!(
            resp["fact"], "holds",
            "corroborated, and the target contains the pattern on its first reading"
        );
        assert_eq!(resp["site"]["path"], "AGENTS.md");
        assert_eq!(resp["site"]["lines"], serde_json::json!([2]));
        assert_eq!(resp["corroboration"]["outcome"], "held_then");
        assert!(resp["corroboration"]["commit"].as_str().unwrap().len() >= 7);
    }

    #[tokio::test]
    async fn recall_by_check_id_reports_stale_for_a_corroborated_rule_whose_target_rotted() {
        // The real product moment: a rule that was true when written, and
        // is now provably not -- the target is gone in the SAME snapshot
        // /propose reads, so Outcome::Missing needs no prior comparison at
        // all (unlike a match, Gone is unconditional) and the check is
        // simultaneously trusted (it held at the commit) and stale (it does
        // not hold now).
        let Bed { app, db, .. } = bed("explain-rotted");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nthe entry point bin/tool.js calls console.log\n\n## Two\nmore",
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "the rule and the thing it describes",
            ],
        );
        std::fs::remove_file(repo.join("bin/tool.js")).unwrap();
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "delete the tool, leave the rule",
            ],
        );
        register_project(&db, "widget", &repo);

        let scanned = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let section_hash = scanned["files"][0]["sections"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();
        let proposed = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "bin/tool.js calls console.log",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                ]
            }),
        )
        .await;
        let check_id = proposed["admitted"][0]["check_id"].as_i64().unwrap();

        let resp = post(&app, "/recall", serde_json::json!({ "check_id": check_id })).await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert_eq!(
            resp["fact"], "changed",
            "trusted and Gone together read as stale"
        );
        assert_eq!(resp["corroboration"]["outcome"], "held_then");
        let note = resp["note"].as_str().unwrap();
        assert!(
            note.starts_with("gone, likely ") && note.contains("delete the tool, leave the rule"),
            "the one commit that touched the target is named: {note}"
        );
        let block = std::fs::read_to_string(repo.join("AGENTS.md")).unwrap();
        assert!(block.contains("delete the tool, leave the rule"), "{block}");
        assert!(block.contains("lines 2\n"), "{block}");

        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(repo.join(".crag/checks.json")).unwrap())
                .unwrap();
        let entry = &manifest["files"]["AGENTS.md"][0];
        assert_eq!(entry["line"], 2);
        assert_eq!(entry["trusted"], true);
        assert!(entry["spec"].get("project").is_none(), "{entry}");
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

    #[tokio::test]
    async fn a_check_that_reads_its_name_only_in_a_comment_is_refused_at_birth() {
        let Bed { app, db, .. } = bed("fidelity-birth");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("build.gradle.kts"),
            "// oauth2-client is not needed and was removed\nimplementation(\"web\")\n",
        )
        .unwrap();
        register_project(&db, "widget", &repo);
        let save = |pattern: &str| {
            let app = app.clone();
            let body = serde_json::json!({
                "story": "The backend depends on oauth2-client and web in build.gradle.kts.\n\
                          refs: none",
                "project": "widget",
                "checks": [{ "claim": "depends", "kind": "file_contains",
                             "spec": { "path": "build.gradle.kts", "pattern": pattern } }],
            });
            async move {
                let req = Request::builder()
                    .method("POST")
                    .uri("/save")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap();
                let resp = app.oneshot(req).await.unwrap();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let comment = save("oauth2-client").await;
        assert_eq!(
            comment["accepted"].as_array().unwrap().len(),
            0,
            "{comment}"
        );
        assert!(
            comment["rejected"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("does not mean what its statement means"),
            "{comment}"
        );
        let code = save("web").await;
        assert_eq!(code["accepted"].as_array().unwrap().len(), 1, "{code}");
    }

    #[tokio::test]
    async fn a_block_above_its_rules_names_the_lines_they_are_really_on() {
        // A block that sits mid-file and changes size moves every line below
        // it; the numbers it prints are counted in the file it is written to.
        let text = concat!(
            "# Top
<!-- crag:status -->
crag · 0 rules
<!-- crag:end -->

",
            "# Layout
- The entry is `bin/tool.js`.
"
        );
        let ProposeBed { app, db, .. } = propose_bed("mid-file", text).await;
        let repo = db.parent().unwrap().join("repo");
        propose_all(&app, "widget", 0, |l| {
            if l == 7 {
                vec![path_check("bin/tool.js")]
            } else {
                Vec::new()
            }
        })
        .await;

        let written = std::fs::read_to_string(repo.join("AGENTS.md")).unwrap();
        let rule_line = written
            .lines()
            .position(|l| l.contains("The entry is"))
            .unwrap()
            + 1;
        assert!(
            rule_line > 7,
            "the block grew above the rule:
{written}"
        );
        assert!(
            written.contains(&format!("line {rule_line:<4} bin/tool.js exists")),
            "{written}"
        );
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(repo.join(".crag/checks.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["files"]["AGENTS.md"][0]["line"], rule_line);
    }

    #[tokio::test]
    async fn a_listing_reports_lines_and_which_sections_await_extraction() {
        let ProposeBed { app, .. } = propose_bed("scan-lines", agents_md_fixture()).await;
        let before = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        let sections = before["files"][0]["sections"].as_array().unwrap();
        assert_eq!(sections[0]["lines"], serde_json::json!([1, 2, 3]));
        assert!(sections.iter().all(|s| s["needs_extraction"] == true));

        let results = propose_all(&app, "widget", 0, |_| Vec::new()).await;
        assert!(results.iter().all(|r| r["ok"] == true), "{results:?}");
        let after = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        assert!(after["files"][0]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["needs_extraction"] == false));
    }

    #[tokio::test]
    async fn a_claim_stated_in_two_sections_survives_one_of_them_dropping_it() {
        let ProposeBed { app, db, .. } = propose_bed(
            "two-sections",
            "# One\nuses AGENTS.md\n\n## Two\nuses AGENTS.md\n",
        )
        .await;
        let repo = db.parent().unwrap().join("repo");
        let lines_with_claim = [2usize, 5];
        propose_all(&app, "widget", 0, |l| {
            if lines_with_claim.contains(&l) {
                vec![path_check("AGENTS.md")]
            } else {
                Vec::new()
            }
        })
        .await;

        // Section Two stops stating it; section One still does.
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nuses AGENTS.md\n\n## Two\nsomething else\n",
        )
        .unwrap();
        let results = propose_all(&app, "widget", 0, |l| {
            if l == 2 {
                vec![path_check("AGENTS.md")]
            } else {
                Vec::new()
            }
        })
        .await;
        assert!(
            results
                .iter()
                .all(|r| r["retired"].as_array().unwrap().is_empty()),
            "section One still states it: {results:?}"
        );

        // And now One drops it too: nothing states it, so it retires.
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nnothing\n\n## Two\nsomething else\n",
        )
        .unwrap();
        let results = propose_all(&app, "widget", 0, |_| Vec::new()).await;
        let retired: usize = results
            .iter()
            .map(|r| r["retired"].as_array().unwrap().len())
            .sum();
        assert_eq!(retired, 1, "{results:?}");
    }

    #[tokio::test]
    async fn a_directory_claim_holds_through_the_path_kind() {
        let ProposeBed { app, db, .. } =
            propose_bed("path-kind", "# Layout\nsource lives in `src/`\n").await;
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let results = propose_all(&app, "widget", 0, |l| {
            if l == 2 {
                vec![path_check("src/")]
            } else {
                Vec::new()
            }
        })
        .await;
        assert_eq!(results[0]["admitted"][0]["fact"], "holds", "{results:?}");
    }

    #[tokio::test]
    async fn a_judged_check_is_answered_through_report_and_recall_shows_it() {
        // a `judged` check is answered through `report`, which
        // stamps the lane and grade itself, and the post-tool hook names a
        // judged check nobody has answered when the agent touches what it
        // reads. This test is the whole judged round trip, through the
        // calls that exist.
        let Bed { app, .. } = bed("judged-answer");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "error messages should read like a person wrote them",
                "project": "widget",
                "checks": [{
                    "claim": "are the error messages user-friendly",
                    "kind": "judged",
                    "spec": {},
                    "reads": ["src/errors/"]
                }]
            }),
        )
        .await;
        assert!(saved["ok"].as_bool().unwrap(), "{saved}");
        let check_id = saved["accepted"][0].as_i64().unwrap();

        let before = post(&app, "/recall", serde_json::json!({ "check_id": check_id })).await;
        assert_eq!(before["fact"], "answer", "{before}");
        assert!(
            before["found"].is_null(),
            "nobody has answered it yet: {before}"
        );

        let reported = post(
            &app,
            "/report",
            serde_json::json!({ "check_id": check_id, "reply": "yes: checked src/errors/, all phrased plainly" }),
        )
        .await;
        assert!(reported["ok"].as_bool().unwrap(), "{reported}");

        let after = post(&app, "/recall", serde_json::json!({ "check_id": check_id })).await;
        assert_eq!(
            after["fact"], "holds",
            "an answer with no conclusion holds: {after}"
        );
        assert!(
            after["note"]
                .as_str()
                .unwrap_or_default()
                .starts_with("holds, answered by the agent "),
            "{after}"
        );
        assert!(
            after["found"]
                .as_str()
                .unwrap_or_default()
                .contains("phrased plainly"),
            "the agent's own answer is what explain reports back: {after}"
        );
        assert!(after["holds"].is_null(), "no conclusion stated: {after}");
    }

    #[tokio::test]
    async fn a_judged_answer_comes_due_when_what_it_reads_changes_and_not_before() {
        // A1/A2 of the assessment: a positive answer used to stand forever.
        // Now the answer is stamped with what its reads looked like, and a
        // delivery compares: a change under `src/errors/` makes the check
        // due, in recall and in the status block; an unrelated edit does not;
        // answering again clears it.
        let Bed { app, db, .. } = bed("judged-due");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src/errors")).unwrap();
        git_in(&repo, &["init", "-q"]);
        std::fs::write(repo.join("src/errors/mod.rs"), "fn e() {}\n").unwrap();
        std::fs::write(repo.join("README.md"), "hi\n").unwrap();
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "first"]);
        register_project(&db, "widget", &repo);

        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "error messages should read like a person wrote them",
                "project": "widget",
                "checks": [{
                    "claim": "the error messages are user-friendly",
                    "kind": "judged",
                    "spec": {},
                    "reads": ["src/errors/"]
                }]
            }),
        )
        .await;
        let (note, check) = (
            saved["source_id"].as_i64().unwrap(),
            saved["accepted"][0].as_i64().unwrap(),
        );
        let answer = |holds: bool| serde_json::json!({ "check_id": check, "reply": "checked src/errors/", "holds": holds });
        assert!(post(&app, "/report", answer(true)).await["ok"]
            .as_bool()
            .unwrap());

        let r = post(&app, "/recall", serde_json::json!({ "source_id": note })).await;
        assert_eq!(r["statements"][0]["fact"], "holds", "{r}");
        assert!(r["statements"][0].get("due").is_none(), "{r}");

        // An edit elsewhere: still verified.
        std::fs::write(repo.join("README.md"), "changed\n").unwrap();
        let r = post(&app, "/recall", serde_json::json!({ "source_id": note })).await;
        assert_eq!(r["statements"][0]["fact"], "holds", "{r}");

        // An edit under what it reads: due, and the reason names the read.
        std::fs::write(repo.join("src/errors/mod.rs"), "fn e() { panic!() }\n").unwrap();
        let r = post(&app, "/recall", serde_json::json!({ "source_id": note })).await;
        let s = &r["statements"][0];
        assert_eq!(s["fact"], "answer", "{r}");
        assert!(
            s["due"]
                .as_str()
                .unwrap()
                .starts_with("src/errors/ changed since the agent answered on "),
            "{s}"
        );
        assert_eq!(
            r["facts"]["holds"], 0,
            "a due answer no longer holds for the note: {r}"
        );
        let one = post(&app, "/recall", serde_json::json!({ "check_id": check })).await;
        assert_eq!(one["fact"], "answer", "{one}");
        assert!(one["due"].is_string(), "{one}");
        let text = crag_core::text::check(&one);
        assert!(text.contains("\nDue: src/errors/ changed since"), "{text}");
        assert!(
            text.ends_with(&format!(
                "Due again: report({check}, reply, holds) or retire({check})."
            )),
            "{text}"
        );

        // Answering again, against the new content, clears it.
        assert!(post(&app, "/report", answer(true)).await["ok"]
            .as_bool()
            .unwrap());
        let r = post(&app, "/recall", serde_json::json!({ "source_id": note })).await;
        assert_eq!(r["statements"][0]["fact"], "holds", "{r}");
    }

    #[tokio::test]
    async fn a_judged_check_answered_does_not_hold_twice_reads_violated() {
        // The same "no" twice in a row is a same reply, and a same reply
        // used to read as HOLDS. `holds: false` is the agent saying it
        // checked and the claim is false; the verdict follows it.
        let Bed { app, .. } = bed("judged-holds");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "error messages should read like a person wrote them",
                "project": "widget",
                "checks": [{
                    "claim": "are the error messages user-friendly",
                    "kind": "judged",
                    "spec": {},
                    "reads": ["src/errors/"]
                }]
            }),
        )
        .await;
        let check_id = saved["accepted"][0].as_i64().unwrap();

        for _ in 0..2 {
            let reported = post(
                &app,
                "/report",
                serde_json::json!({
                    "check_id": check_id, "reply": "no: stack traces in src/errors/", "holds": false
                }),
            )
            .await;
            assert!(reported["ok"].as_bool().unwrap(), "{reported}");
        }
        let after = post(&app, "/recall", serde_json::json!({ "check_id": check_id })).await;
        assert_eq!(after["holds"], false, "{after}");
        assert_eq!(after["fact"], "violated", "{after}");

        let reported = post(
            &app,
            "/report",
            serde_json::json!({ "check_id": check_id, "reply": "fixed", "holds": true }),
        )
        .await;
        assert!(reported["ok"].as_bool().unwrap(), "{reported}");
        let after = post(&app, "/recall", serde_json::json!({ "check_id": check_id })).await;
        assert_eq!(after["fact"], "holds", "{after}");
        assert_eq!(after["holds"], true, "{after}");
    }

    #[tokio::test]
    async fn a_retired_file_check_stays_retired_when_its_line_is_proposed_again() {
        // Retire is uniform: "stop asking", for a file's check as for a
        // note's. The line is still in the file, so the next extraction
        // proposes the same claim again — and it is ignored, not re-admitted,
        // and the status block does not show it.
        let ProposeBed { app, db, .. } =
            propose_bed("retire-file-check", agents_md_fixture()).await;
        let checks_for = |l: usize| {
            if l == 2 {
                vec![path_check("AGENTS.md")]
            } else {
                Vec::new()
            }
        };
        let results = propose_all(&app, "widget", 0, checks_for).await;
        let check_id = results[0]["admitted"][0]["check_id"].as_i64().unwrap();
        let agents_md = db.parent().unwrap().join("repo").join("AGENTS.md");
        assert!(
            std::fs::read_to_string(&agents_md)
                .unwrap()
                .contains("crag · 1 rule · 1 hold"),
            "the block counts the live check"
        );

        let resp = post(&app, "/retire", serde_json::json!({ "check_id": check_id })).await;
        assert_eq!(resp["ok"], true, "{resp}");
        assert_eq!(resp["retired"], true);

        let again = propose_all(&app, "widget", 0, checks_for).await;
        assert!(again.iter().all(|r| r["ok"] == true), "{again:?}");
        assert!(
            again[0]["admitted"].as_array().unwrap().is_empty(),
            "a retired question is not asked again: {again:?}"
        );
        assert!(again[0]["kept"].as_array().unwrap().is_empty());
        assert_eq!(again[0]["ignored"][0]["check_id"], check_id, "{again:?}");
        assert_eq!(again[0]["ignored"][0]["line"], 2);
        let listed = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        assert_eq!(
            listed["files"][0]["sections"][0]["needs_extraction"], false,
            "a statement answered by a retired check is answered: {listed}"
        );

        let explained = post(&app, "/recall", serde_json::json!({ "check_id": check_id })).await;
        assert!(
            explained["retired"].is_object(),
            "still retired: {explained}"
        );
        let block = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            !block.contains("AGENTS.md exists"),
            "a retired check is not in the block: {block}"
        );
        assert!(block.contains("crag · 0 rules"), "{block}");
    }

    #[tokio::test]
    async fn save_cannot_express_an_instruction_file() {
        // `save` has no origin argument: a story typed `file` with a path for
        // a story is a note like any other, and a listing still sees the file
        // as never extracted.
        let Bed { app, db, .. } = bed("save-file-type");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("AGENTS.md"), "# One\nbody\n").unwrap();
        register_project(&db, "widget", &repo);
        let resp = post(
            &app,
            "/save",
            serde_json::json!({ "story": "AGENTS.md", "project": "widget", "type": "file" }),
        )
        .await;
        assert_eq!(resp["ok"], true, "{resp}");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let origin: String = conn
            .query_row(
                "SELECT origin FROM insights WHERE id = ?1",
                [resp["source_id"].as_i64().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(origin, "ledger");
        assert_eq!(
            crag_core::source::find_repo(&conn, "widget", "AGENTS.md"),
            None
        );
        let scanned = post(&app, "/propose", serde_json::json!({ "project": "widget" })).await;
        assert_eq!(scanned["files"][0]["sections"][0]["needs_extraction"], true);
    }

    #[tokio::test]
    async fn a_reply_to_a_check_crag_reads_itself_is_refused() {
        let Bed { app, file, db } = bed("report-readable");
        let check_id = seeded_check(&app, &file, "still says loopback").await;
        let resp = post(
            &app,
            "/report",
            serde_json::json!({ "check_id": check_id, "reply": "no such file" }),
        )
        .await;
        assert_eq!(resp["ok"], false, "{resp}");
        let n: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM check_results WHERE reply = 'no such file'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "nothing was recorded");
    }

    #[tokio::test]
    async fn a_report_is_stamped_with_the_harness_and_session_its_caller_declared() {
        // The harness column is what shows a harness going dark. It carries
        // exactly what the request declared: both headers when sent, and
        // NULL — never a default harness — when not.
        let Bed { app, db, .. } = bed("provenance");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "a question only the agent can answer",
                "project": "crag",
                "checks": [{
                    "claim": "are the error messages user-friendly",
                    "kind": "judged", "spec": {}, "reads": ["src/errors/"]
                }],
            }),
        )
        .await;
        let check_id = saved["accepted"][0].as_i64().unwrap();

        let req = Request::builder()
            .method("POST")
            .uri("/report")
            .header("content-type", "application/json")
            .header(HARNESS_HEADER, "claude-code")
            .header(SESSION_HEADER, "s1")
            .body(Body::from(
                serde_json::json!({ "check_id": check_id, "reply": "declared" }).to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let silent = post(
            &app,
            "/report",
            serde_json::json!({ "check_id": check_id, "reply": "undeclared" }),
        )
        .await;
        assert!(silent["ok"].as_bool().unwrap(), "{silent}");

        let conn = rusqlite::Connection::open(&db).unwrap();
        let rows: Vec<(String, Option<String>, Option<String>)> = conn
            .prepare(
                "SELECT reply, harness, session_id FROM check_results
                  WHERE reply IN ('declared', 'undeclared') ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (
                    "declared".to_string(),
                    Some("claude-code".to_string()),
                    Some("s1".to_string())
                ),
                ("undeclared".to_string(), None, None),
            ]
        );
    }

    #[tokio::test]
    async fn a_report_is_graded_reported_whatever_the_caller_sends() {
        let Bed { app, db, .. } = bed("grade");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "a question only the agent can answer",
                "project": "crag",
                "checks": [{
                    "claim": "are the error messages user-friendly",
                    "kind": "judged", "spec": {}, "reads": ["src/errors/"]
                }],
            }),
        )
        .await;
        let check_id = saved["accepted"][0].as_i64().unwrap();
        let r = post(
            &app,
            "/report",
            serde_json::json!({ "check_id": check_id, "reply": "yes", "witnessed": true }),
        )
        .await;
        assert!(r["ok"].as_bool().unwrap(), "{r}");
        let grade: String = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT grade FROM check_results WHERE reply = 'yes'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(grade, "reported");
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

    #[tokio::test]
    async fn a_malformed_session_rule_is_rejected_and_the_note_still_saves() {
        let Bed { app, .. } = bed("session-malformed");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "never force-push",
                "project": "crag",
                "checks": [{
                    "claim": "no force push",
                    "kind": "session",
                    "spec": { "rule": "never" },
                }],
            }),
        )
        .await;
        assert!(saved["ok"].as_bool().unwrap(), "{saved}");
        assert!(saved["accepted"].as_array().unwrap().is_empty(), "{saved}");
        assert!(saved.to_string().contains("session spec"), "{saved}");
    }

    #[tokio::test]
    async fn save_rejects_a_malformed_check_naming_its_kind_and_field() {
        let Bed { app, file, .. } = bed("save-validate");
        let path = file.to_string_lossy().replace('\\', "/");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "a note with one good check and four malformed ones: the subject says loopback",
                "checks": [
                    { "claim": "good: it says loopback", "kind": "file_contains",
                      "spec": { "path": path, "pattern": "loopback" } },
                    { "claim": "no pattern", "kind": "file_contains",
                      "spec": { "path": path } },
                    { "claim": "bad port", "kind": "port",
                      "spec": { "host": "127.0.0.1", "port": 70000 } },
                    { "claim": "no scheme", "kind": "http",
                      "spec": { "url": "localhost:8786/health" } },
                    { "claim": "answers nothing", "kind": "judged", "spec": {} },
                ],
            }),
        )
        .await;
        assert_eq!(saved["ok"], true, "{saved}");
        assert_eq!(saved["accepted"].as_array().unwrap().len(), 1, "{saved}");
        let reasons: Vec<(&str, &str)> = saved["rejected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["claim"].as_str().unwrap(), r["reason"].as_str().unwrap()))
            .collect();
        assert_eq!(reasons[0].1, "file_contains needs a non-empty \"pattern\"");
        assert!(
            reasons[1].1.starts_with("port needs a \"port\""),
            "{reasons:?}"
        );
        assert!(
            reasons[2].1 == "http \"url\" must be http or https, not \"localhost\"",
            "{reasons:?}"
        );
        assert_eq!(reasons[3].1, "judged needs a non-empty \"reads\"");
        assert_eq!(reasons.len(), 4, "{reasons:?}");
    }

    #[tokio::test]
    async fn a_check_that_reads_a_directory_as_a_file_is_refused_at_birth_where_the_root_resolves()
    {
        let Bed { app, db, .. } = bed("save-birth-malformed");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("crates")).unwrap();
        register_project(&db, "widget", &repo);
        let save = |project: &'static str| {
            let app = app.clone();
            async move {
                post(
                    &app,
                    "/save",
                    serde_json::json!({
                        "story": "the crates mention `x`",
                        "project": project,
                        "checks": [{ "claim": "crates mention x", "kind": "file_contains",
                                     "spec": { "path": "crates", "pattern": "x" } }],
                    }),
                )
                .await
            }
        };

        // The root resolves and the path names a directory: the check is
        // wrong, so it is never stored.
        let here = save("widget").await;
        assert_eq!(here["ok"], true, "{here}");
        assert!(here["accepted"].as_array().unwrap().is_empty(), "{here}");
        let reason = here["rejected"][0]["reason"].as_str().unwrap();
        let dir = repo.join("crates").to_string_lossy().replace('\\', "/");
        assert!(reason.contains(&dir), "{reason}");
        assert!(reason.contains("target is a directory"), "{reason}");
        let stored: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM checks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, 0);

        // The same spec where the project does not resolve on this device:
        // this device cannot look, and that is all it says.
        let elsewhere = save("elsewhere").await;
        assert_eq!(
            elsewhere["accepted"].as_array().unwrap().len(),
            1,
            "{elsewhere}"
        );
        assert!(elsewhere["rejected"].as_array().unwrap().is_empty());
        assert_eq!(
            elsewhere["born_failing"][0]["fact"], "unknown",
            "{elsewhere}"
        );
    }

    #[tokio::test]
    async fn propose_refuses_a_check_that_reads_a_directory_as_a_file() {
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("propose-birth-malformed", agents_md_fixture()).await;
        std::fs::create_dir_all(db.parent().unwrap().join("repo/crates")).unwrap();
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [{
                        "claim": "the crates mention # One",
                        "kind": "file_contains",
                        "spec": { "path": "crates", "pattern": "# One" }
                    }]},
                ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert_eq!(resp["admitted"].as_array().unwrap().len(), 1, "{resp}");
        assert_eq!(resp["admitted"][0]["line"], 2);
        let reason = resp["admitted"][0]["rejected"].as_str().unwrap();
        assert!(reason.contains("crates"), "{reason}");
        assert!(reason.contains("target is a directory"), "{reason}");
        assert_eq!(resp["born_failing"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn propose_rejects_a_malformed_check_on_its_line_and_admits_the_rest() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-validate", agents_md_fixture()).await;
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "statement": 0, "covers": "full", "checks": [
                        { "claim": "AGENTS.md contains the heading # One",
                          "kind": "file_contains",
                          "spec": { "path": "AGENTS.md", "pattern": "# One" } },
                        { "claim": "AGENTS.md has a regex (Nowhere",
                          "kind": "file_contains",
                          "spec": { "path": "AGENTS.md", "pattern": "(Nowhere", "mode": "regex" } },
                    ]},
                ]
            }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let admitted = resp["admitted"].as_array().unwrap();
        let rejected: Vec<_> = admitted
            .iter()
            .filter(|a| a.get("rejected").is_some())
            .collect();
        assert_eq!(rejected.len(), 1, "{resp}");
        assert_eq!(rejected[0]["line"], 2);
        assert!(
            rejected[0]["rejected"]
                .as_str()
                .unwrap()
                .starts_with("file_contains \"pattern\" is not a regex"),
            "{resp}"
        );
        assert_eq!(admitted.len() - rejected.len(), 1, "{resp}");
    }

    #[tokio::test]
    async fn recall_of_an_unknown_check_id_fails_named_not_silent() {
        let Bed { app, .. } = bed("explain-unknown");
        let resp = post(&app, "/recall", serde_json::json!({ "check_id": 999_999 })).await;
        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert!(resp["error"].as_str().unwrap().contains("999999"));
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
                412,
                1
            ),
            concat!(
                "recall \"where did we 'leave' off with the hooks \" scope=crag,infra ",
                "ranking=fts+embed top=[5298:0.712, 12:-] floor=0.550 dropped=3 ms=412 refresh_failed=1"
            )
        );
        let fts = embed::Recalled {
            hits: Vec::new(),
            ranking: embed::Ranking::Fts,
            floor: None,
            dropped: 0,
        };
        assert_eq!(
            recall_log_line("q", &crag_core::Scope::All, &fts, 7, 0),
            "recall \"q\" scope=- ranking=fts top=[] floor=- dropped=0 ms=7"
        );
    }

    #[tokio::test]
    async fn a_read_asked_from_a_linked_worktree_answers_about_that_worktree() {
        // A5: two checkouts of one project disagree. The project's recorded
        // root is the main checkout; the agent stands in a linked worktree
        // where the file was removed. Its recall reads the worktree, never
        // whichever checkout crag saw last.
        let Bed { app, db, .. } = bed("worktree-pin");
        let main = db.parent().unwrap().join("main");
        std::fs::create_dir_all(&main).unwrap();
        git_in(&main, &["init", "-q"]);
        std::fs::write(main.join("settings.toml"), "[server]\nport = 8786\n").unwrap();
        git_in(&main, &["add", "."]);
        git_in(&main, &["commit", "-q", "-m", "first"]);
        let wt = db.parent().unwrap().join("feature");
        git_in(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature",
                wt.to_str().unwrap(),
            ],
        );
        git_in(&wt, &["rm", "-q", "settings.toml"]);
        git_in(&wt, &["commit", "-q", "-m", "drop settings"]);
        register_project(&db, "widget", &main);

        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "the widget config lives in settings.toml",
                "project": "widget",
                "checks": [{ "claim": "settings.toml exists", "kind": "path",
                             "spec": { "path": "settings.toml" } }]
            }),
        )
        .await;
        assert!(saved["ok"].as_bool().unwrap(), "{saved}");

        let ask = |cwd: &std::path::Path| {
            Request::builder()
                .method("POST")
                .uri("/recall")
                .header("content-type", "application/json")
                .header(CWD_HEADER, cwd.to_string_lossy().replace('\\', "/"))
                .body(Body::from(
                    serde_json::json!({ "query": "widget config settings.toml", "project": "widget" })
                        .to_string(),
                ))
                .unwrap()
        };
        let read = |req: Request<Body>| {
            let app = app.clone();
            async move {
                let resp = app.oneshot(req).await.unwrap();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let from_main = read(ask(&main)).await;
        assert_eq!(
            from_main["hits"][0]["statements"][0]["fact"], "holds",
            "{from_main}"
        );
        let from_wt = read(ask(&wt)).await;
        assert_eq!(
            from_wt["hits"][0]["statements"][0]["fact"], "changed",
            "the worktree the agent stands in has no settings.toml: {from_wt}"
        );
        // And the main checkout is still read as itself afterwards.
        let again = read(ask(&main)).await;
        assert_eq!(
            again["hits"][0]["statements"][0]["fact"], "holds",
            "{again}"
        );
    }

    #[tokio::test]
    async fn a_note_that_broke_since_ranking_is_ranked_by_what_this_recall_read() {
        // A6: ranking picks its pool from stored readings. A note whose
        // check broke since must fall below one that still holds, on the
        // first recall after the break, not the second.
        let Bed { app, db, .. } = bed("rerank");
        let dir = db.parent().unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "loopback\n").unwrap();
        std::fs::write(&b, "loopback\n").unwrap();
        let save = |story: &str, file: &std::path::Path| {
            serde_json::json!({
                "story": story,
                "checks": [{ "claim": "it binds loopback", "kind": "file_contains",
                             "spec": { "path": file.to_string_lossy().replace('\\', "/"),
                                       "pattern": "loopback" } }]
            })
        };
        // The first note matches the query best by words.
        let first = post(
            &app,
            "/save",
            save("daemon binds loopback port alpha beta", &a),
        )
        .await;
        let second = post(&app, "/save", save("daemon binds loopback port alpha", &b)).await;
        let (first, second) = (
            first["source_id"].as_i64().unwrap(),
            second["source_id"].as_i64().unwrap(),
        );
        let ids = |r: &serde_json::Value| -> Vec<i64> {
            r["hits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h["id"].as_i64().unwrap())
                .collect()
        };
        let q = serde_json::json!({ "query": "daemon binds loopback port alpha beta", "limit": 1 });
        let r = post(&app, "/recall", q.clone()).await;
        assert_eq!(ids(&r), vec![first], "{r}");

        std::fs::write(&a, "nothing here\n").unwrap();
        let r = post(&app, "/recall", q).await;
        assert_eq!(
            ids(&r),
            vec![second],
            "the broken note fell on the first recall: {r}"
        );
    }

    #[tokio::test]
    async fn a_recall_hit_says_whether_it_is_dated_and_which_handoff_is_current() {
        let Bed { app, db, .. } = bed("ranking-demoted");
        let mut ids = Vec::new();
        for (story, at) in [
            ("SESSION HANDOFF one: the daemon port", "2026-09-01"),
            ("SESSION HANDOFF two: the daemon port", "2026-10-01"),
        ] {
            let saved = post(
                &app,
                "/save",
                serde_json::json!({"story": story, "project": "crag", "type": "reference"}),
            )
            .await;
            let id = saved["source_id"].as_i64().unwrap();
            rusqlite::Connection::open(&db)
                .unwrap()
                .execute(
                    "UPDATE insights SET created_at = ?1 WHERE id = ?2",
                    rusqlite::params![format!("{at}T00:00:00.000000+00:00"), id],
                )
                .unwrap();
            ids.push(id);
        }
        let r = post(
            &app,
            "/recall",
            serde_json::json!({"query": "daemon port", "project": "crag"}),
        )
        .await;
        let hits = r["hits"].as_array().unwrap();
        assert_eq!(hits[0]["id"].as_i64(), Some(ids[1]), "{r}");
        assert!(hits[0]["superseded_by_newer"].is_null(), "{r}");
        assert_eq!(hits[0]["facts"]["holds"], 0, "{r}");
        assert_eq!(hits[1]["superseded_by_newer"].as_i64(), Some(ids[1]), "{r}");
        assert_eq!(hits[1]["historical"], "a newer handoff is current", "{r}");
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

    #[tokio::test]
    async fn every_fact_is_logged_each_place_it_reaches_a_session() {
        let Bed { app, file, db } = bed("fact-log");
        let check = seeded_check(&app, &file, "the daemon binds loopback only").await;
        let logged = || {
            let conn = rusqlite::Connection::open(&db).unwrap();
            let mut stmt = conn
                .prepare("SELECT surface, fact FROM fact_deliveries ORDER BY id")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        // One log: a HOLDS is logged too; the loop counts only what asks
        // for action.
        post(
            &app,
            "/delivered",
            serde_json::json!({ "session_id": "s1", "statements": [[check, "holds"]] }),
        )
        .await;
        assert_eq!(logged(), vec![("prompt".to_string(), "holds".to_string())]);
        post(
            &app,
            "/delivered",
            serde_json::json!({ "session_id": "s1", "statements": [[check, "changed"]] }),
        )
        .await;
        // A post-tool line is logged the one time it is printed.
        for _ in 0..2 {
            post(
                &app,
                "/shown",
                serde_json::json!({ "session_id": "s1", "check_id": check, "fact": "changed" }),
            )
            .await;
        }
        assert_eq!(
            logged(),
            vec![
                ("prompt".to_string(), "holds".to_string()),
                ("prompt".to_string(), "changed".to_string()),
                ("post-tool".to_string(), "changed".to_string())
            ]
        );
    }

    #[tokio::test]
    async fn a_statement_shown_to_a_session_is_marked_delivered_until_its_fact_changes() {
        let Bed { app, file, .. } = bed("delivered");
        let check = seeded_check(&app, &file, "the daemon binds loopback only").await;
        let ask = |session: &'static str| {
            Request::builder()
                .method("POST")
                .uri("/recall")
                .header("content-type", "application/json")
                .header(SESSION_HEADER, session)
                .body(Body::from(
                    serde_json::json!({ "query": "a story worth a question", "project": "crag" })
                        .to_string(),
                ))
                .unwrap()
        };
        let read = |req: Request<Body>| {
            let app = app.clone();
            async move {
                let resp = app.oneshot(req).await.unwrap();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let first = read(ask("s1")).await;
        assert!(
            first["hits"][0]["statements"][0]["delivered"].is_null(),
            "{first}"
        );
        post(
            &app,
            "/delivered",
            serde_json::json!({ "session_id": "s1", "statements": [[check, "holds"]] }),
        )
        .await;
        let again = read(ask("s1")).await;
        assert_eq!(
            again["hits"][0]["statements"][0]["delivered"], true,
            "{again}"
        );
        let other = read(ask("s2")).await;
        assert!(
            other["hits"][0]["statements"][0]["delivered"].is_null(),
            "another session: {other}"
        );
        std::fs::write(
            &file,
            "the daemon binds every interface
",
        )
        .unwrap();
        let changed = read(ask("s1")).await;
        assert_eq!(
            changed["hits"][0]["statements"][0]["fact"], "changed",
            "{changed}"
        );
        assert!(
            changed["hits"][0]["statements"][0]["delivered"].is_null(),
            "a new fact is news again: {changed}"
        );
    }

    #[tokio::test]
    async fn a_recall_whose_refresh_cannot_run_says_so_and_keeps_the_last_readings() {
        let Bed { app, db, file } = bed("recall-refresh-failed");
        let check = seeded_check(&app, &file, "the daemon binds loopback only").await;
        let ask = serde_json::json!({ "query": "a story worth a question", "project": "crag" });
        let first = post(&app, "/recall", ask.clone()).await;
        assert!(first.get("refresh_failed").is_none(), "{first}");
        assert_eq!(
            first["hits"][0]["statements"][0]["check_id"], check,
            "{first}"
        );

        // The ledger refuses the row a refresh records. Ranking still reads;
        // delivery fails; the note is still delivered, with the failure
        // named, never as a note that was just verified.
        // The file changes, so this recall must record a new reading.
        std::fs::write(
            &file,
            "the daemon binds loopback only, still
",
        )
        .unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER refuse_results BEFORE INSERT ON check_results
             BEGIN SELECT RAISE(ABORT, 'refresh blocked'); END;",
        )
        .unwrap();
        let r = post(&app, "/recall", ask).await;
        conn.execute_batch("DROP TRIGGER refuse_results;").unwrap();
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["refresh_failed"], 1, "{r}");
        let hit = &r["hits"][0];
        assert_eq!(hit["id"], first["hits"][0]["id"], "{r}");
        assert_eq!(hit["refresh_failed"], true, "{hit}");
    }

    #[tokio::test]
    async fn a_remote_sweep_picks_live_remote_reads_and_nothing_else() {
        let Bed { app, file, db } = bed("sweep-select");
        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "what the sweep may and may not ask: example.invalid, db.example.invalid on 5432, the daemon at 127.0.0.1, localhost port 1, the file that says loopback, retired.example.invalid",
                "project": "crag",
                "checks": [
                    { "claim": "example.invalid answers", "kind": "http",
                      "spec": { "url": "https://example.invalid/health" } },
                    { "claim": "db.example.invalid listens on 5432", "kind": "port",
                      "spec": { "host": "db.example.invalid", "port": 5432 } },
                    { "claim": "the local daemon at 127.0.0.1 answers", "kind": "http",
                      "spec": { "url": "http://127.0.0.1:1/health" } },
                    { "claim": "port 1 is open", "kind": "port",
                      "spec": { "host": "localhost", "port": 1 } },
                    { "claim": "the file says loopback", "kind": "file_contains",
                      "spec": { "path": file.to_string_lossy().replace('\\', "/"),
                                "pattern": "loopback" } },
                    { "claim": "retired.example.invalid answers", "kind": "http",
                      "spec": { "url": "https://retired.example.invalid/" } },
                ],
            }),
        )
        .await;
        let ids: Vec<i64> = saved["accepted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        assert_eq!(ids.len(), 6, "{saved}");
        let retired = post(&app, "/retire", serde_json::json!({ "check_id": ids[5] })).await;
        assert!(retired["ok"].as_bool().unwrap(), "{retired}");

        let store = Store::open_readonly(&db).unwrap();
        let picked: Vec<i64> = remote_checks(&store)
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(
            picked,
            vec![ids[0], ids[1]],
            "the two live checks that cross to another host, in id order"
        );
    }
}
