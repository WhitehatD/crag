//! How a request waits, and what the daemon says when it cannot be served.
//!
//! The daemon's async workers also drive its sockets. A handler that blocks
//! one of them, on a lock or on the disk, can leave nobody polling the
//! network: no connection is accepted, no reply leaves, no departed client
//! is noticed, and `/health` is as silent as the rest, while the process
//! uses no processor at all. So nothing here waits on a worker:
//!
//! * a **read** ([`Engine::read`]) waits its turn as a future, then runs on
//!   a blocking thread. It ends at its deadline, and stops reading the
//!   ledger when its caller has gone.
//! * a **write** ([`Engine::write`]) waits its turn for the one writer the
//!   same way. One that has not begun by its deadline is dropped and says
//!   nothing was written; one that has begun is never cut short.
//! * a **record** ([`Engine::record`]) is what a hook tells the daemon and
//!   does not wait for. Once taken it is written even when the hook has gone.
//!
//! A write and a record are each one transaction, opened here: whatever fails
//! in it, nothing of it is kept, so it can always be sent or tried again.
//! What must follow only a write that was kept (a vector held in memory, a
//! count taken off a tally) is given beside it and runs after the commit.
//!
//! Each queue is bounded. Past its bound a caller is told `busy` at once
//! ([`Load::refuse`]), which it can act on; silence it can only time out on.

use crate::daemon::{App, Engine};
use anyhow::Result;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use crag_core::record;
use crag_core::store::Store;
use rusqlite::Connection;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

/// How long a caller that names no deadline of its own is kept waiting. The
/// MCP bridge gives up at 30 s: an answer, even `busy`, leaves before it.
pub(crate) const ASK_WAIT: Duration = Duration::from_secs(20);

/// How much longer a write that has begun is waited for: it cannot be taken
/// back, so its caller is better told how it ended.
const WRITE_GRACE: Duration = Duration::from_secs(5);

/// The longest any request is held, its body included: a caller that sends a
/// request's head and never its body would otherwise be waited for for good.
const REQUEST_WAIT: Duration = Duration::from_secs(28);

/// How long a hook waits to hear that what it sent was written, before it is
/// told that it is queued.
const RECORD_WAIT: Duration = Duration::from_secs(1);

/// How long the writer waits for another process that holds the ledger.
pub(crate) const WRITER_BUSY: Duration = Duration::from_secs(10);

/// How many times a record is tried on a ledger another process holds:
/// two minutes at [`WRITER_BUSY`] each.
const RECORD_TRIES: usize = 12;

/// A write that has the writer longer than this is named in the log.
const SLOW_WRITE: Duration = Duration::from_secs(2);

/// How many SQLite steps a read takes between two looks at whether its
/// caller is still there.
const STEPS_BETWEEN_LOOKS: i32 = 500;

/// The most of each kind of work the daemon takes on.
#[derive(Debug, Clone)]
pub(crate) struct Limits {
    /// Recalls searching at once: each reads much of the ledger, so more at
    /// once only makes each slower.
    pub searches: usize,
    /// Short reads at once: one note, one file's notes.
    pub lookups: usize,
    /// Reads of one kind waiting for their turn.
    pub reads_waiting: usize,
    /// Writes waiting for one ledger's writer: room for what every agent on
    /// a machine reports while another program holds the ledger a minute.
    pub writes_waiting: usize,
    /// Requests of every kind being served.
    pub in_flight: usize,
}

impl Default for Limits {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        Limits {
            searches: (cores / 2).clamp(4, 16),
            lookups: cores.clamp(4, 16),
            reads_waiting: 64,
            writes_waiting: 1024,
            in_flight: 512,
        }
    }
}

/// Why a request is not served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Its queue is full.
    Full,
    /// Its turn did not come, or its work did not end, by its deadline.
    Late,
}

/// The answer to send in place of the one asked for.
#[derive(Debug)]
pub(crate) struct Instead(Box<Response>);

impl IntoResponse for Instead {
    fn into_response(self) -> Response {
        *self.0
    }
}

/// A bounded queue for a number of turns, first come first served.
pub(crate) struct Gate {
    turns: Arc<Semaphore>,
    at_once: usize,
    waiting: AtomicUsize,
    most_waiting: usize,
}

/// A place in a [`Gate`]'s queue, given up on drop.
struct Place(Arc<Gate>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Gate {
    pub(crate) fn new(at_once: usize, most_waiting: usize) -> Arc<Gate> {
        Arc::new(Gate {
            turns: Arc::new(Semaphore::new(at_once)),
            at_once,
            waiting: AtomicUsize::new(0),
            most_waiting,
        })
    }

    fn place(self: &Arc<Self>) -> std::result::Result<Place, Refused> {
        let place = Place(self.clone());
        if self.waiting.fetch_add(1, Ordering::Relaxed) >= self.most_waiting {
            return Err(Refused::Full);
        }
        Ok(place)
    }

    async fn turn(&self) -> OwnedSemaphorePermit {
        let turn = self.turns.clone().acquire_owned().await;
        turn.expect("a gate is never closed")
    }

    pub(crate) async fn enter(
        self: &Arc<Self>,
        until: Instant,
    ) -> std::result::Result<OwnedSemaphorePermit, Refused> {
        if let Ok(turn) = self.turns.clone().try_acquire_owned() {
            return Ok(turn);
        }
        let _place = self.place()?;
        tokio::time::timeout_at(until, self.turn())
            .await
            .map_err(|_| Refused::Late)
    }

    fn running(&self) -> usize {
        self.at_once.saturating_sub(self.turns.available_permits())
    }

    pub(crate) fn waiting(&self) -> usize {
        self.waiting.load(Ordering::Relaxed)
    }
}

/// Which queue a read waits in, so a pile of slow recalls never keeps a tool
/// call's lookup waiting.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kind {
    Search,
    Lookup,
}

/// What this process is serving, and what it could not.
pub(crate) struct Load {
    limits: Limits,
    searches: Arc<Gate>,
    lookups: Arc<Gate>,
    in_flight: AtomicUsize,
    shed: AtomicU64,
    timed_out: AtomicU64,
    abandoned: AtomicU64,
}

impl Load {
    pub(crate) fn new(limits: Limits) -> Arc<Load> {
        Arc::new(Load {
            searches: Gate::new(limits.searches, limits.reads_waiting),
            lookups: Gate::new(limits.lookups, limits.reads_waiting),
            in_flight: AtomicUsize::new(0),
            shed: AtomicU64::new(0),
            timed_out: AtomicU64::new(0),
            abandoned: AtomicU64::new(0),
            limits,
        })
    }

    /// The queue for one ledger's single writer.
    pub(crate) fn writer(&self) -> Arc<Gate> {
        Gate::new(1, self.limits.writes_waiting)
    }

    /// The `busy` answer, counted. `effect` says what became of the request.
    fn refuse(&self, why: Refused, effect: &str) -> Instead {
        let (counter, why) = match why {
            Refused::Full => (&self.shed, "too many requests are waiting"),
            Refused::Late => (&self.timed_out, "it could not be done in time"),
        };
        counter.fetch_add(1, Ordering::Relaxed);
        let answer = (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "1")],
            Json(serde_json::json!({
                "ok": false,
                "busy": true,
                "error": format!("the daemon is busy: {why}; {effect}"),
            })),
        )
            .into_response();
        Instead(Box::new(answer))
    }

    /// What `/health` says of it. Read from memory alone.
    pub(crate) fn stats(&self, app: &Engine) -> serde_json::Value {
        let n = |c: &AtomicU64| c.load(Ordering::Relaxed);
        let writing = *app.writing.lock().unwrap_or_else(|e| e.into_inner());
        serde_json::json!({
            "in_flight": self.in_flight.load(Ordering::Relaxed),
            "reads_running": self.searches.running() + self.lookups.running(),
            "reads_waiting": self.searches.waiting() + self.lookups.waiting(),
            "writes_waiting": app.writer.waiting(),
            // The write that holds the ledger now, and for how long.
            "writing": writing.map(|(what, _)| what),
            "writing_ms": writing.map(|(_, since)| since.elapsed().as_millis() as u64),
            // Since the daemon started: refused because a queue was full,
            // not done by their deadline, given up by their caller.
            "shed": n(&self.shed),
            "timed_out": n(&self.timed_out),
            "abandoned": n(&self.abandoned),
        })
    }
}

/// One request being served. Dropped unfinished when its client disconnects:
/// the server drops the request's future with the connection.
struct InFlight {
    load: Arc<Load>,
    answered: bool,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.load.in_flight.fetch_sub(1, Ordering::Relaxed);
        if !self.answered {
            self.load.abandoned.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Serve a request within [`REQUEST_WAIT`], or refuse it at once when the
/// daemon is already serving all it can. `/health` always passes: it reads
/// memory alone, and is how a full daemon says that it is full.
pub(crate) async fn admit(State(load): State<Arc<Load>>, req: Request, next: Next) -> Response {
    if req.uri().path() == "/health" {
        return next.run(req).await;
    }
    let serving = load.in_flight.fetch_add(1, Ordering::Relaxed);
    let mut this = InFlight {
        load: load.clone(),
        answered: false,
    };
    let answer = if serving >= load.limits.in_flight {
        load.refuse(Refused::Full, "nothing was done")
            .into_response()
    } else {
        match tokio::time::timeout(REQUEST_WAIT, next.run(req)).await {
            Ok(answer) => answer,
            Err(_) => load
                .refuse(Refused::Late, "how far it got is not known")
                .into_response(),
        }
    };
    this.answered = true;
    answer
}

/// Whether the caller of a read is still there.
#[derive(Clone, Default)]
pub(crate) struct Caller(Arc<AtomicBool>);

impl Caller {
    pub(crate) fn left(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Held by the future a caller waits on: dropping it tells the read.
struct Waiting(Caller);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0 .0.store(true, Ordering::Relaxed);
    }
}

/// A blocking task's value; a panic in it goes on in the request, where
/// `catch_panic` answers for it.
fn joined<T>(r: std::result::Result<T, tokio::task::JoinError>) -> T {
    match r {
        Ok(v) => v,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => panic!("{e}"),
    }
}

/// Run `f` as one change of the record ([`record::begin`]) on the writer
/// `conn`: kept when it is `Ok`, undone when it is not. Another process may hold
/// the ledger for up to `wait` before it begins; once begun, nothing but `f` can
/// stop it.
///
/// Erased words are taken out of the write-ahead log when nobody stands in the
/// way of that. A request never waits for somebody who does: it would keep the
/// writer from every other, for as long as one long recall reads.
fn in_transaction<T>(
    conn: &Connection,
    wait: Duration,
    f: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    conn.busy_timeout(wait)?;
    let begun = record::begin(conn);
    conn.busy_timeout(WRITER_BUSY)?;
    let change = begun?;
    let done = f(&change)?;
    change.commit_within(Duration::ZERO)?;
    Ok(done)
}

/// Whether `e` is another connection holding the ledger.
fn ledger_is_held(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|c| c.downcast_ref::<rusqlite::Error>())
        .filter_map(rusqlite::Error::sqlite_error_code)
        .any(|c| {
            matches!(
                c,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
        })
}

impl Engine {
    /// Run `f` on a read-only connection, off the async workers, by `until`.
    /// `Err` is the answer to send instead.
    ///
    /// The turn is held until the read has really ended, not until its caller
    /// stopped waiting, so abandoned reads can never pile up on the disk.
    pub(crate) async fn read<T: Send + 'static>(
        self: &Arc<Self>,
        kind: Kind,
        until: Instant,
        f: impl FnOnce(&App, &Store, &Caller) -> T + Send + 'static,
    ) -> std::result::Result<T, Instead> {
        let gate = match kind {
            Kind::Search => &self.load.searches,
            Kind::Lookup => &self.load.lookups,
        };
        let refuse = |why| self.load.refuse(why, "ask again");
        let turn = gate.enter(until).await.map_err(refuse)?;
        let caller = Caller::default();
        let _waiting = Waiting(caller.clone());
        let app = self.clone();
        let read = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let store = app.reader()?;
            let gone = caller.clone();
            store
                .conn()
                .progress_handler(STEPS_BETWEEN_LOOKS, Some(move || gone.left()));
            Ok::<T, anyhow::Error>(f(&app, &store, &caller))
        });
        match tokio::time::timeout_at(until, read).await {
            Ok(done) => {
                joined(done).map_err(|e| Instead(Box::new(crate::daemon::fail(e).into_response())))
            }
            Err(_) => Err(refuse(Refused::Late)),
        }
    }

    /// Run `f` as one transaction on the ledger's one writer, off the async
    /// workers, beginning by `until` or not at all: neither the queue for the
    /// writer nor another process that holds the ledger is waited for longer.
    /// `kept` runs once the transaction is committed, whether or not the
    /// caller is still there. `Err` is the answer to send instead, and says
    /// that nothing was written when nothing was.
    pub(crate) async fn write<T: Send + 'static, K: Send + 'static>(
        self: &Arc<Self>,
        what: &'static str,
        until: Instant,
        f: impl FnOnce(&App, &Connection) -> Result<K> + Send + 'static,
        kept: impl FnOnce(&App, K) -> T + Send + 'static,
    ) -> std::result::Result<T, Instead> {
        let unwritten = |why| self.load.refuse(why, "nothing was written, send it again");
        let turn = self.writer.enter(until).await.map_err(unwritten)?;
        let app = self.clone();
        let write = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let done = app.with_writer(what, |conn| {
                let wait = until.saturating_duration_since(Instant::now());
                in_transaction(conn, wait, |tx| f(&app, tx))
            });
            done.map(|k| kept(&app, k))
        });
        match tokio::time::timeout_at(until + WRITE_GRACE, write).await {
            Ok(done) => joined(done).map_err(|e| {
                if ledger_is_held(&e) {
                    unwritten(Refused::Late)
                } else {
                    Instead(Box::new(crate::daemon::fail(e).into_response()))
                }
            }),
            Err(_) => Err(self.load.refuse(
                Refused::Late,
                "it is still being written: look for it before sending it again",
            )),
        }
    }

    /// Write what a hook reports. It is taken now or refused now; once taken
    /// it is written even when the hook has gone, because a hook leaves long
    /// before a busy ledger is free and what it saw is said only once. The
    /// answer is `f`'s, or `queued` when the writer is not that quick.
    ///
    /// `f` is one transaction and is run again when that met a held ledger:
    /// what it wrote was undone, so nothing is written twice or skipped.
    pub(crate) async fn record(
        self: &Arc<Self>,
        what: &'static str,
        f: impl Fn(&App, &Connection) -> Result<serde_json::Value> + Send + 'static,
    ) -> Response {
        self.record_then(what, f, |_, answer| answer).await
    }

    /// [`Engine::record`], with `kept` run once, after the transaction is
    /// committed: its answer is the record's.
    pub(crate) async fn record_then<K: 'static>(
        self: &Arc<Self>,
        what: &'static str,
        f: impl Fn(&App, &Connection) -> Result<K> + Send + 'static,
        kept: impl FnOnce(&App, K) -> serde_json::Value + Send + 'static,
    ) -> Response {
        let place = match self.writer.place() {
            Ok(p) => p,
            Err(why) => return self.load.refuse(why, "nothing was written").into_response(),
        };
        let app = self.clone();
        let written = tokio::spawn(async move {
            let turn = app.writer.turn().await;
            drop(place);
            let done = tokio::task::spawn_blocking(move || {
                let _turn = turn;
                let mut tries = 1;
                let done = loop {
                    let done = app.with_writer(what, |conn| {
                        in_transaction(conn, WRITER_BUSY, |tx| f(&app, tx))
                    });
                    match done {
                        Err(e) if ledger_is_held(&e) && tries < RECORD_TRIES => tries += 1,
                        done => break done,
                    }
                };
                done.map(|k| kept(&app, k))
            });
            let done = joined(done.await);
            if let Err(e) = &done {
                eprintln!("crag: {what} was not written: {e:#}");
            }
            done
        });
        match tokio::time::timeout(RECORD_WAIT, written).await {
            Ok(done) => match joined(done) {
                Ok(v) => Json(v).into_response(),
                Err(e) => crate::daemon::fail(e).into_response(),
            },
            Err(_) => Json(serde_json::json!({ "ok": true, "queued": true })).into_response(),
        }
    }

    /// Run the daemon's own write in its turn, however long that takes.
    pub(crate) async fn maintain_write<T: Send + 'static>(
        self: &Arc<Self>,
        what: &'static str,
        f: impl FnOnce(&App, &Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let turn = self.writer.turn().await;
        let app = self.clone();
        let done = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            app.with_writer(what, |conn| f(&app, conn))
        });
        done.await.map_err(|e| anyhow::anyhow!("{e}"))?
    }

    /// The writer, on this thread: only ever a blocking one. Which write
    /// holds it is kept for `/health`, and one that held it long is logged.
    pub(crate) fn with_writer<T>(&self, what: &'static str, f: impl FnOnce(&Connection) -> T) -> T {
        struct Done<'a>(&'a Mutex<Option<(&'static str, Instant)>>);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                let held = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some((what, since)) = held.filter(|(_, s)| s.elapsed() > SLOW_WRITE) {
                    eprintln!(
                        "crag: {what} had the writer for {:.1} s, any wait for another program included",
                        since.elapsed().as_secs_f64()
                    );
                }
            }
        }
        let conn = self.write.lock().unwrap_or_else(|e| e.into_inner());
        *self.writing.lock().unwrap_or_else(|e| e.into_inner()) = Some((what, Instant::now()));
        let _done = Done(&self.writing);
        f(&conn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::{build, build_limited};
    use axum::body::Body;
    use axum::Router;
    use http_body_util::BodyExt;
    use std::path::PathBuf;
    use tower::ServiceExt;

    fn ledger(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-load-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("engine.db")
    }

    async fn ask(app: &Router, path: &str, body: Option<serde_json::Value>) -> serde_json::Value {
        let req = Request::builder()
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let mut v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        v["status"] = status.into();
        v
    }

    fn seen(n: usize) -> serde_json::Value {
        serde_json::json!({
            "folder": "/w/crag", "seen": "tool", "tool": "Bash",
            "subject": format!("call {n}"), "text": "kettle",
        })
    }

    /// Hold `db`'s write lock from another connection, as another process
    /// would, for as long as the value lives.
    fn hold(db: &std::path::Path) -> Connection {
        let conn = Connection::open(db).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        conn
    }

    /// The load of a machine full of agents, in small: many hooks write
    /// while another process holds the ledger, more of them than there are
    /// async workers. The daemon still answers, and everything the hooks
    /// said is in the ledger once it is free.
    #[test]
    fn a_held_ledger_never_silences_the_daemon() {
        const HOOKS: usize = 24;
        let db = ledger("held");
        let app = build(db.clone(), None).unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let held = hold(&db);
        let (said, heard) = std::sync::mpsc::channel();
        rt.spawn({
            let app = app.clone();
            async move {
                for n in 0..HOOKS {
                    let app = app.clone();
                    tokio::spawn(async move { ask(&app, "/observe", Some(seen(n))).await });
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
                let health = ask(&app, "/health", None).await;
                let query = serde_json::json!({ "query": "kettle" });
                let recall = ask(&app, "/recall", Some(query)).await;
                let _ = said.send((health, recall));
            }
        });
        let answered = heard.recv_timeout(Duration::from_secs(5));
        held.execute_batch("ROLLBACK").unwrap();
        let (health, recall) = answered.expect("the daemon answers while its ledger is held");
        assert_eq!(health["ok"], true, "{health}");
        assert_eq!(recall["ok"], true, "{recall}");
        let written = || -> usize {
            let conn = Connection::open(&db).unwrap();
            conn.query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
                .unwrap()
        };
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while written() < HOOKS && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(written(), HOOKS, "nothing a hook said is lost");
    }

    #[tokio::test]
    async fn a_hook_is_told_its_record_is_queued_and_health_says_what_writes() {
        let db = ledger("queued");
        let app = build(db.clone(), None).unwrap();
        let held = hold(&db);
        let started = Instant::now();
        let told = ask(&app, "/observe", Some(seen(0))).await;
        assert_eq!(told["queued"], true, "{told}");
        assert!(started.elapsed() < Duration::from_secs(5));
        let load = &ask(&app, "/health", None).await["load"];
        assert_eq!(load["writing"], "an observation", "{load}");
        assert!(load["writing_ms"].as_u64().unwrap() >= 900, "{load}");
        drop(held);
    }

    #[tokio::test]
    async fn a_full_queue_is_refused_at_once_and_counted() {
        let db = ledger("full");
        let limits = Limits {
            writes_waiting: 2,
            ..Limits::default()
        };
        let app = build_limited(db.clone(), None, limits).unwrap();
        let held = hold(&db);
        // One has the writer, two wait for it.
        for n in 0..3 {
            let app = app.clone();
            tokio::spawn(async move { ask(&app, "/observe", Some(seen(n))).await });
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let started = Instant::now();
        let refused = ask(&app, "/observe", Some(seen(3))).await;
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(refused["status"], 503, "{refused}");
        assert_eq!(refused["busy"], true, "{refused}");
        let why = refused["error"].as_str().unwrap();
        assert!(why.starts_with("the daemon is busy"), "{why}");
        let load = &ask(&app, "/health", None).await["load"];
        assert_eq!(load["shed"], 1, "{load}");
        assert_eq!(load["writes_waiting"], 2, "{load}");
        drop(held);
    }

    /// A read that only its caller leaving, or its deadline, ends.
    fn endless(store: &Store) -> rusqlite::Result<i64> {
        store.conn().query_row(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT COUNT(*) FROM n",
            [],
            |r| r.get(0),
        )
    }

    fn engine_of(tag: &str, limits: Limits) -> App {
        let db = ledger(tag);
        let install = crate::daemon::own_key(&db);
        crate::daemon::engine(db, None, install, Load::new(limits)).unwrap()
    }

    async fn soon(what: &str, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < until, "{what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_read_ends_at_its_deadline_and_gives_its_turn_back() {
        let limits = Limits {
            searches: 1,
            ..Limits::default()
        };
        let app = engine_of("deadline", limits);
        let until = Instant::now() + Duration::from_millis(200);
        let late = app.read(Kind::Search, until, |_, s, _| endless(s)).await;
        let busy = late.unwrap_err().into_response();
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(app.load.stats(&app)["timed_out"], 1);
        // The one turn is free again, and the connection reads as before.
        let until = Instant::now() + Duration::from_secs(10);
        let read = app.read(Kind::Search, until, |_, s, _| s.projects().unwrap().len());
        assert_eq!(read.await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_read_stops_when_its_client_disconnects() {
        let app = engine_of("left", Limits::default());
        let reading = tokio::spawn({
            let app = app.clone();
            async move {
                let until = Instant::now() + Duration::from_secs(600);
                let _ = app.read(Kind::Search, until, |_, s, _| endless(s)).await;
            }
        });
        soon("the read began", || app.load.searches.running() == 1).await;
        // A client that hangs up drops its request's future.
        reading.abort();
        soon("the read stopped", || app.load.searches.running() == 0).await;
    }

    #[tokio::test]
    async fn a_write_not_begun_by_its_deadline_writes_nothing() {
        let app = engine_of("late-write", Limits::default());
        let turn = app.writer.turn().await;
        let ran = Arc::new(AtomicBool::new(false));
        let until = Instant::now() + Duration::from_millis(100);
        let write = {
            let ran = ran.clone();
            move |_: &App, _: &Connection| {
                ran.store(true, Ordering::SeqCst);
                Ok(())
            }
        };
        let late = app.write("a test", until, write, |_, done| done);
        let busy = late
            .await
            .unwrap_err()
            .into_response()
            .into_body()
            .collect()
            .await
            .unwrap();
        let said = String::from_utf8(busy.to_bytes().to_vec()).unwrap();
        assert!(said.contains("nothing was written"), "{said}");
        drop(turn);
        let until = Instant::now() + Duration::from_secs(10);
        let next = app.write("a test", until, |_, _| Ok(()), |_, done| done);
        next.await.unwrap();
        assert!(!ran.load(Ordering::SeqCst), "the late write never ran");
    }

    fn a_note(story: &str) -> serde_json::Value {
        serde_json::json!({ "story": story, "headline": "where the kettle is" })
    }

    fn count(db: &std::path::Path, sql: &str) -> i64 {
        let conn = Connection::open(db).unwrap();
        conn.query_row(sql, [], |r| r.get(0)).unwrap()
    }

    #[tokio::test]
    async fn a_save_waits_for_a_ledger_held_longer_than_the_writers_own_wait() {
        let db = ledger("held-save");
        let app = build(db.clone(), None).unwrap();
        let held = hold(&db);
        let saving = tokio::spawn({
            let app = app.clone();
            async move { ask(&app, "/save", Some(a_note("The kettle is in the van."))).await }
        });
        tokio::time::sleep(WRITER_BUSY + Duration::from_millis(1500)).await;
        held.execute_batch("ROLLBACK").unwrap();
        let saved = saving.await.unwrap();
        assert_eq!(saved["ok"], true, "{saved}");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM insights"), 1);
    }

    #[tokio::test]
    async fn a_write_that_never_gets_the_ledger_says_busy_is_counted_and_keeps_nothing() {
        let app = engine_of("held-write", Limits::default());
        let held = hold(&app.db);
        let until = Instant::now() + Duration::from_millis(300);
        let write = |_: &App, conn: &Connection| {
            conn.execute("INSERT INTO usage_counts VALUES ('d', 'k', 1)", [])?;
            Ok(())
        };
        let started = Instant::now();
        let late = app.write("a test", until, write, |_, done| done).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        let busy = late.unwrap_err().into_response();
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        let said = busy.into_body().collect().await.unwrap().to_bytes();
        let said = String::from_utf8(said.to_vec()).unwrap();
        assert!(
            said.contains("nothing was written, send it again"),
            "{said}"
        );
        assert_eq!(app.load.stats(&app)["timed_out"], 1);
        drop(held);
        assert_eq!(count(&app.db, "SELECT COUNT(*) FROM usage_counts"), 0);
    }

    /// What a statement that meets a held ledger fails with.
    fn held() -> anyhow::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None)
            .into()
    }

    #[tokio::test]
    async fn a_record_that_is_tried_again_is_written_once_and_whole() {
        let app = engine_of("again", Limits::default());
        let (tries, after) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (t, a) = (tries.clone(), after.clone());
        let answer = app
            .record_then(
                "a test",
                move |_, conn| {
                    conn.execute(
                        "INSERT INTO usage_counts VALUES ('d', 'k', 1)
                         ON CONFLICT DO UPDATE SET n = n + 1",
                        [],
                    )?;
                    // The ledger is held between its two statements, once.
                    if t.fetch_add(1, Ordering::SeqCst) == 0 {
                        return Err(held());
                    }
                    Ok(())
                },
                move |_, ()| {
                    a.fetch_add(1, Ordering::SeqCst);
                    serde_json::json!({ "ok": true })
                },
            )
            .await;
        assert_eq!(answer.status(), StatusCode::OK);
        assert_eq!(tries.load(Ordering::SeqCst), 2);
        assert_eq!(after.load(Ordering::SeqCst), 1);
        assert_eq!(count(&app.db, "SELECT n FROM usage_counts"), 1);
    }

    /// Make every statement that does `what` fail, as a full disk would.
    fn fails(db: &std::path::Path, what: &str) {
        let conn = Connection::open(db).unwrap();
        conn.execute_batch(&format!(
            "CREATE TRIGGER fails BEFORE {what} BEGIN SELECT RAISE(ABORT, 'the disk is full'); END"
        ))
        .unwrap();
    }

    fn works_again(db: &std::path::Path) {
        let conn = Connection::open(db).unwrap();
        conn.execute_batch("DROP TRIGGER fails").unwrap();
    }

    #[tokio::test]
    async fn a_save_that_fails_half_way_keeps_nothing_and_can_be_sent_again() {
        let db = ledger("half-save");
        let app = build(db.clone(), None).unwrap();
        let old = ask(&app, "/save", Some(a_note("The kettle is in the van."))).await;
        let mut new = a_note("The kettle is in the kitchen.");
        new["refs"] = serde_json::json!([{ "note": old["source_id"], "rel": "replaces" }]);
        // Each is a statement of the save after the note's own row.
        for what in [
            "INSERT ON note_origin",
            "UPDATE OF held ON note_origin",
            "UPDATE OF superseded_by ON insights",
            "INSERT ON note_refs",
        ] {
            fails(&db, what);
            let failed = ask(&app, "/save", Some(new.clone())).await;
            assert_eq!(failed["ok"], false, "{what}: {failed}");
            let why = failed["error"].as_str().unwrap();
            assert!(why.contains("the disk is full"), "{what}: {why}");
            assert_eq!(count(&db, "SELECT COUNT(*) FROM insights"), 1, "{what}");
            works_again(&db);
        }
        let signed = "SELECT COUNT(*) FROM note_origin WHERE entry IS NOT NULL";
        assert_eq!(count(&db, signed), 1, "nothing of the others was signed");
        let saved = ask(&app, "/save", Some(new)).await;
        assert_eq!(saved["ok"], true, "{saved}");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM insights"), 2);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM note_refs"), 1);
        assert_eq!(count(&db, signed), 2);
    }

    /// A note that cannot be signed is still a note: it is signed later, at the
    /// place it was saved at.
    #[tokio::test]
    async fn a_save_whose_signing_fails_keeps_the_note_and_nothing_of_the_signing() {
        let db = ledger("half-signed");
        let app = build(db.clone(), None).unwrap();
        fails(&db, "UPDATE OF entry ON note_origin");
        let saved = ask(&app, "/save", Some(a_note("The kettle is in the van."))).await;
        assert_eq!(saved["ok"], true, "{saved}");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM insights"), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM record_entries"), 0);
        works_again(&db);
        let next = ask(&app, "/save", Some(a_note("The kettle is in the kitchen."))).await;
        assert_eq!(next["ok"], true, "{next}");
        let signed = "SELECT COUNT(*) FROM note_origin WHERE entry IS NOT NULL";
        assert_eq!(count(&db, signed), 1);
        let edited = serde_json::json!({ "session_id": "s1", "note": saved["source_id"] });
        assert_eq!(ask(&app, "/edited", Some(edited)).await["ok"], true);
        assert_eq!(count(&db, signed), 2);
    }

    /// Which session saved a note is said once, so a hook's report that meets a
    /// ledger another program holds is written once it is free, and signed with
    /// the session it names.
    #[tokio::test]
    async fn the_session_of_a_note_is_signed_once_a_held_ledger_is_free() {
        let db = ledger("held-session");
        let app = build(db.clone(), None).unwrap();
        // One of an agent whose hook follows with the session.
        let request = Request::builder()
            .method("POST")
            .uri("/save")
            .header("content-type", "application/json")
            .header(crate::daemon::HARNESS_HEADER, "codex-mcp-client")
            .body(Body::from(a_note("The kettle is in the van.").to_string()))
            .unwrap();
        let saved = app.clone().oneshot(request).await.unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let signed = "SELECT COUNT(*) FROM note_origin WHERE entry IS NOT NULL";
        assert_eq!(count(&db, signed), 0);
        let held = hold(&db);
        let edited = serde_json::json!({ "session_id": "s1", "note": 1 });
        let told = ask(&app, "/edited", Some(edited)).await;
        assert_eq!(told["queued"], true, "{told}");
        assert_eq!(ask(&app, "/health", None).await["ok"], true);
        held.execute_batch("ROLLBACK").unwrap();
        soon("the note was signed", || count(&db, signed) == 1).await;
        let conn = Connection::open(&db).unwrap();
        let by = record::about(&conn, 1).unwrap().signed.unwrap().says;
        assert!(by.iter().any(|link| link.name == "s1"), "{by:?}");
    }

    /// Erased words leave the write-ahead log once nobody reads from it. Whoever
    /// does is not waited for with the writer held: every hook would wait with it.
    #[tokio::test]
    async fn a_long_read_after_words_were_erased_holds_up_no_write() {
        let db = ledger("erased");
        let app = build(db.clone(), None).unwrap();
        let saved = ask(&app, "/save", Some(a_note("The kettle is in the van."))).await;
        let reading = Connection::open(&db).unwrap();
        reading.execute_batch("BEGIN").unwrap();
        let notes = "SELECT COUNT(*) FROM insights";
        let _: i64 = reading.query_row(notes, [], |r| r.get(0)).unwrap();
        let command = Connection::open(&db).unwrap();
        let install = crate::daemon::own_key(&db);
        record::delete(&command, &install, saved["source_id"].as_i64().unwrap()).unwrap();
        assert!(record::has_erased_in_log(&command).unwrap());
        let started = Instant::now();
        for n in 0..5 {
            assert_eq!(ask(&app, "/observe", Some(seen(n))).await["ok"], true);
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(record::has_erased_in_log(&command).unwrap());
        reading.execute_batch("COMMIT").unwrap();
        assert_eq!(ask(&app, "/observe", Some(seen(5))).await["ok"], true);
        assert!(!record::has_erased_in_log(&command).unwrap());
    }

    #[tokio::test]
    async fn relations_that_fail_half_way_keep_nothing_and_can_be_declared_again() {
        let db = ledger("half-refs");
        let app = build(db.clone(), None).unwrap();
        let old = ask(&app, "/save", Some(a_note("The kettle is in the van."))).await;
        // One from before the record: a signed note is never given a headline.
        let new = {
            let conn = Connection::open(&db).unwrap();
            let new = record::NewNote {
                story: "The kettle is in the kitchen.",
                note_type: "decision",
                ..Default::default()
            };
            crag_core::save_note(&conn, &new).unwrap()
        };
        let declare = serde_json::json!({
            "note": new,
            "headline": "the kettle moved",
            "refs": [{ "note": old["source_id"], "rel": "replaces" }],
        });
        fails(&db, "INSERT ON note_refs");
        let failed = ask(&app, "/save", Some(declare.clone())).await;
        assert_eq!(failed["ok"], false, "{failed}");
        let replaced = "SELECT COUNT(*) FROM insights WHERE superseded_by IS NOT NULL";
        assert_eq!(count(&db, replaced), 0, "the old note stands");
        let renamed = "SELECT COUNT(*) FROM insights WHERE headline = 'the kettle moved'";
        assert_eq!(count(&db, renamed), 0);
        works_again(&db);
        let declared = ask(&app, "/save", Some(declare)).await;
        assert_eq!(declared["ok"], true, "{declared}");
        assert_eq!(count(&db, replaced), 1);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM note_refs"), 1);
    }

    #[tokio::test]
    async fn a_recall_counted_is_in_the_ledger_once_whatever_the_first_tally_met() {
        let db = ledger("tally");
        let app = build(db.clone(), None).unwrap();
        let query = serde_json::json!({ "query": "kettle" });
        assert_eq!(ask(&app, "/recall", Some(query)).await["ok"], true);
        let run = serde_json::json!({
            "harness": "claude-code", "event": "post-tool", "reading": "understood",
        });
        let runs = "SELECT COALESCE(SUM(n), 0) FROM usage_counts WHERE key LIKE 'hook%runs'";
        let recalls = "SELECT COALESCE(SUM(n), 0) FROM usage_counts WHERE key = 'recall\tagent'";
        fails(&db, "INSERT ON usage_counts WHEN NEW.key LIKE 'recall%'");
        let failed = ask(&app, "/sighting", Some(run.clone())).await;
        assert_eq!(failed["ok"], false, "{failed}");
        assert_eq!((count(&db, runs), count(&db, recalls)), (0, 0));
        works_again(&db);
        for _ in 0..2 {
            assert_eq!(ask(&app, "/sighting", Some(run.clone())).await["ok"], true);
        }
        assert_eq!((count(&db, runs), count(&db, recalls)), (2, 1));
    }

    /// One connection as the daemon serves it, over a pipe instead of a
    /// socket: what a dropped future stands for in the tests above.
    #[tokio::test]
    async fn a_client_that_hangs_up_is_noticed_and_counted() {
        use tokio::io::AsyncWriteExt;
        let db = ledger("hang-up");
        let app = build(db.clone(), None).unwrap();
        let held = hold(&db);
        let (mut client, served) = tokio::io::duplex(4096);
        tokio::spawn(crate::daemon::converse(served, app.clone()));
        // A note that can be saved: it waits for the held ledger.
        let story = "The kettle is in the van.
refs: none";
        let body = serde_json::json!({ "story": story }).to_string();
        let head = format!(
            "POST /save HTTP/1.1\r\nhost: 127.0.0.1\r\ncontent-type: application/json\r\n\
             content-length: {}\r\n\r\n",
            body.len()
        );
        client.write_all((head + &body).as_bytes()).await.unwrap();
        let load = |k: &'static str| {
            let app = app.clone();
            async move {
                ask(&app, "/health", None).await["load"][k]
                    .as_u64()
                    .unwrap()
            }
        };
        let until = Instant::now() + Duration::from_secs(5);
        while load("in_flight").await != 1 {
            assert!(Instant::now() < until, "the request arrived");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(client);
        while load("abandoned").await != 1 {
            assert!(Instant::now() < until, "the client leaving was noticed");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(load("in_flight").await, 0);
        drop(held);
    }
}
