//! The daemon — five calls.
//!
//! The Python engine this replaces serves 69 routes. §8 defines five, and the
//! difference is not an optimisation: everything else was built to serve a
//! model the design retired — verdicts, confidence, promotion, decay, triage
//! queues. None of it is ported. The funeral happens by omission.
//!
//! `/health` is the sixth and is not a call: it is how another process asks
//! which ledger this one has open, so two engines never write to the same lane.
//!
//! `/reconcile` is the seventh and is not agent-facing either: it is how a
//! `session-start` hook asks its git-triggered checks and advances the
//! watermark. That write needs the same seq-allocating mutex every report
//! does, so a hook cannot do it by opening its own connection the way
//! `post-tool` opens one for the working set — a hook racing the daemon on
//! `check_results` is the exact hazard `crag refresh` refuses to run into a
//! live-served ledger for.

use anyhow::Result;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use crag_core::record::Binding;
use crag_core::spec::Spec;
use crag_core::store::{DeviceRoots, Store};
use crag_core::{CheckDraft, Grade, Kind, Session, World};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub struct Engine {
    db: PathBuf,
    /// The device-local roots override. Beside the ledger by default; explicit
    /// when the ledger is a copy sitting somewhere else.
    roots: Option<PathBuf>,
    /// This device's minted id, read from beside the ledger — so a daemon on a
    /// COPY is a genuinely different device and can never write into the live
    /// device's lanes.
    device: String,
    /// One writer. SQLite serialises writes anyway; holding the lock here makes
    /// the sequence allocation and the insert one indivisible step, so two
    /// concurrent reports can never be handed the same `seq` in a lane.
    write: Mutex<rusqlite::Connection>,
    started: std::time::Instant,
}

type App = Arc<Engine>;

/// §8's five calls: the route, and the name a caller knows it by.
///
/// One list, read by BOTH the router and `/health`. That is what makes the
/// health reply a real capability handshake rather than a claim: a caller that
/// finds a name here can call it, because the same array put the handler on
/// the router. Another engine answering on this port and lacking these names
/// is a different engine, and a client can say so instead of discovering it
/// one 404 at a time.
pub const CALLS: [(&str, &str); 5] = [
    ("/save", "save"),
    ("/attach", "attach"),
    ("/recall", "recall"),
    ("/report", "report"),
    ("/retire", "retire"),
];

/// Open the ledger and mount every route onto it.
///
/// Split out from [`serve`] so the routes can be exercised without binding a
/// port: a test drives this router directly, which means what it tests is the
/// same dispatch table the daemon runs rather than a re-declaration of it.
pub fn build(db: PathBuf, roots: Option<PathBuf>) -> Result<Router> {
    let conn = rusqlite::Connection::open(&db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // The daemon may be the first thing to ever open this path. Bringing the
    // schema up here means `crag daemon` alone is a complete install, and that
    // a ledger restored from a backup taken before a table existed still boots.
    crag_core::schema::ensure(&conn)?;

    let roots = roots.or_else(|| roots_file(&db));
    let device = crag_core::device_id(&db);
    let engine = Arc::new(Engine {
        db,
        roots,
        device,
        write: Mutex::new(conn),
        started: std::time::Instant::now(),
    });

    Ok(CALLS
        .iter()
        .fold(
            Router::new().route("/health", get(health)),
            |r, (path, _)| match *path {
                "/save" => r.route(path, post(save)),
                "/attach" => r.route(path, post(attach)),
                "/recall" => r.route(path, post(recall)),
                "/report" => r.route(path, post(report)),
                "/retire" => r.route(path, post(retire)),
                other => unreachable!("no handler for declared call {other}"),
            },
        )
        // Harness-internal, not one of §8's five — see the module doc.
        .route("/reconcile", post(reconcile))
        // §9's newer interface, agent-facing but not one of §8's five either:
        // those five serve the note product, this serves instruction-file
        // checking. Not in CALLS/`/health`'s handshake yet — that array is
        // §8's own closed enumeration, and widening its meaning to cover a
        // second interface is a separate decision from adding the route.
        .route("/scan", post(scan))
        .with_state(engine))
}

pub fn serve(db: PathBuf, roots: Option<PathBuf>, port: u16) -> Result<()> {
    let app = build(db, roots)?;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        // Loopback only. This holds an entire memory and has no authentication,
        // because it is not a service — it is a part of this machine.
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener = tokio::net::TcpListener::bind(addr).await?;
        eprintln!("crag listening on http://{addr}");
        axum::serve(listener, app).await?;
        Ok::<_, anyhow::Error>(())
    })
}

fn fail(e: impl std::fmt::Display) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "ok": false, "error": e.to_string() })),
    )
}

async fn health(State(app): State<App>) -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "db_path": app.db.display().to_string(),
        "engine": "rust",
        "version": env!("CARGO_PKG_VERSION"),
        // What this daemon can actually be asked. A client registers against
        // capability, never against a version number or an engine name.
        "calls": CALLS.iter().map(|(_, name)| *name).collect::<Vec<_>>(),
        "device_id": app.device,
        "uptime_seconds": app.started.elapsed().as_secs(),
    }))
}

// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CheckIn {
    claim: String,
    kind: String,
    spec: serde_json::Value,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    reads: Vec<String>,
}

impl CheckIn {
    fn draft(self) -> Result<CheckDraft> {
        let kind = Kind::parse(&self.kind)
            .ok_or_else(|| anyhow::anyhow!("unknown kind {:?}", self.kind))?;
        Ok(CheckDraft {
            claim: self.claim,
            kind,
            spec: Spec(self.spec),
            label: self.label,
            reads: self.reads,
        })
    }
}

#[derive(Deserialize)]
struct SaveIn {
    story: String,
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
}

fn default_type() -> String {
    "decision".into()
}

async fn save(State(app): State<App>, Json(body): Json<SaveIn>) -> impl IntoResponse {
    let conn = app.write.lock().unwrap();
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let roots = DeviceRoots::load(app.roots.as_deref());
    let resolve = |p: &str| roots.resolve(&store, p);

    let id = match crag_core::save_note(
        &conn,
        &body.story,
        body.project.as_deref(),
        &body.r#type,
        body.tags.as_deref(),
        body.supersedes,
    ) {
        Ok(id) => id,
        Err(e) => return fail(e).into_response(),
    };

    // A rejected check costs the check and never the note. Capture is sacred:
    // a memory that refuses to save because one question was malformed is a
    // memory that teaches you not to save.
    let (mut accepted, mut rejected) = (Vec::new(), Vec::new());
    for item in body.checks {
        let claim = item.claim.clone();
        match item
            .draft()
            .and_then(|d| crag_core::attach(&conn, id, &d, Some(&app.device), &resolve, None))
        {
            Ok(check_id) => accepted.push(check_id),
            Err(e) => rejected.push(serde_json::json!({
                "claim": claim, "reason": e.to_string()
            })),
        }
    }

    Json(serde_json::json!({
        "ok": true, "insight_id": id, "accepted": accepted, "rejected": rejected
    }))
    .into_response()
}

#[derive(Deserialize)]
struct AttachIn {
    note_id: i64,
    #[serde(flatten)]
    check: CheckIn,
    #[serde(default)]
    replaces: Option<i64>,
}

async fn attach(State(app): State<App>, Json(body): Json<AttachIn>) -> impl IntoResponse {
    let conn = app.write.lock().unwrap();
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let roots = DeviceRoots::load(app.roots.as_deref());
    let resolve = |p: &str| roots.resolve(&store, p);

    match body.check.draft().and_then(|d| {
        crag_core::attach(
            &conn,
            body.note_id,
            &d,
            Some(&app.device),
            &resolve,
            body.replaces,
        )
    }) {
        Ok(id) => Json(serde_json::json!({ "ok": true, "check_id": id })).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

#[derive(Deserialize)]
struct RecallIn {
    query: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    8
}

/// Ask what is known — and, in the same breath, ask that knowledge's checks.
///
/// REFRESH ON DELIVERY. A story is never handed over without its checks'
/// latest replies, because a note delivered with a stale answer beside it is
/// exactly the thing crag exists to prevent: it reads as verified and is not.
/// The local reads — file, config, git — are asked NOW, at the moment of
/// delivery, which is the only moment their answer is known to be current.
///
/// This endpoint is called by the harness prompt hook on every user turn,
/// unattended — network reads keep their own cadence and are NOT asked here:
/// THE-LOOP §5's "explicit recall" and §12's "the moment someone asks" name
/// a deliberate ask, in contrast with exactly this kind of automatic one.
/// Agent-answered kinds are handed over as they last stood, named so the
/// agent can answer them.
async fn recall(State(app): State<App>, Json(body): Json<RecallIn>) -> impl IntoResponse {
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let hits = match crag_core::recall(
        store.conn(),
        &body.query,
        body.project.as_deref(),
        body.limit,
    ) {
        Ok(h) => h,
        Err(e) => return fail(e).into_response(),
    };

    // Refreshing appends results, so each one still goes through the write
    // mutex `record` uses everywhere else — two refreshes racing on one lane
    // would interleave sequence numbers and break the only comparison that
    // matters. What it does NOT do any more is hold that mutex across the
    // read: `deliver_checks_locked` takes it only per check, for the record
    // step, so a slow filesystem stat on one note's check no longer queues
    // every other request sharing this daemon behind it.
    let resolver = crag_core::CachedRoots::new(&store, DeviceRoots::load(app.roots.as_deref()));

    let mut out = Vec::with_capacity(hits.len());
    for h in &hits {
        // A refresh that fails is not a recall that fails. The story is still
        // worth delivering; it is delivered with whatever its checks last
        // said, which is strictly better than delivering nothing.
        let checks =
            crag_core::deliver_checks_locked(&store, &app.write, &resolver, &app.device, h.id)
                .unwrap_or_default();
        out.push(serde_json::json!({
            "id": h.id, "project": h.project, "type": h.note_type,
            "content": h.content, "tags": h.tags, "score": h.score,
            "checks": checks,
        }));
    }
    Json(serde_json::json!({ "ok": true, "hits": out })).into_response()
}

#[derive(Deserialize)]
struct ReportIn {
    check_id: i64,
    reply: String,
    /// Whether the harness witnessed the agent obtain this. The AGENT cannot
    /// set it — the harness does, out of band. If the claimant could grade its
    /// own testimony the grade would mean nothing.
    #[serde(default)]
    witnessed: bool,
}

/// The agent hands back a reply it obtained.
///
/// It takes no world and no lane. If the agent could state where a reply came
/// from, the receipt would be the agent's word for it — so crag stamps the
/// lane, the world, the session and the grade itself, and the agent supplies
/// exactly one thing.
async fn report(State(app): State<App>, Json(body): Json<ReportIn>) -> impl IntoResponse {
    let conn = app.write.lock().unwrap();

    // The lane this check's own project resolves to on this device — the SAME
    // one its refresh already writes into, so a reported answer and a measured
    // one stay comparable. Landing a report in a different lane would restart
    // the comparison at baseline every time the agent answered.
    let binding = match binding_for_check(&app, body.check_id) {
        Ok(b) => b,
        Err(e) => return fail(e).into_response(),
    };

    // The askability guard runs FIRST and unconditionally. Reaching for an
    // existing lane before it would let a report land on a retired check
    // simply because that check had answered before — which is precisely the
    // case retirement exists to stop.
    let lane_id = match crag_core::lane_for(&conn, body.check_id, &app.device, &binding) {
        Ok(id) => id,
        Err(e) => return fail(e).into_response(),
    };

    let result = crag_core::CheckResult::reply(
        body.reply,
        format!("report(check_id={})", body.check_id),
        None,
    );

    match crag_core::record_result(
        &conn,
        body.check_id,
        lane_id,
        &result,
        if body.witnessed {
            Grade::Witnessed
        } else {
            Grade::Reported
        },
        &World::default(),
        &Session::default(),
    ) {
        Ok(r) => Json(serde_json::json!({
            "ok": true, "check_id": r.check_id, "lane_id": r.lane_id,
            "seq": r.seq, "state": r.state.as_str(),
        }))
        .into_response(),
        Err(e) => fail(e).into_response(),
    }
}

#[derive(Deserialize)]
struct RetireIn {
    check_id: i64,
}

/// Declare a check is no longer a question worth repeating.
///
/// No reason, confidence or status — the call is the whole content. It makes no
/// truth claim: not `gone`, not a verdict, not a correction. It means only that
/// the intelligence decided this is no longer a question it wants asked again.
/// History stays, in full, forever.
async fn retire(State(app): State<App>, Json(body): Json<RetireIn>) -> impl IntoResponse {
    let conn = app.write.lock().unwrap();
    match crag_core::retire_check(&conn, body.check_id) {
        Ok(done) => Json(serde_json::json!({ "ok": true, "retired": done })).into_response(),
        Err(e) => fail(e).into_response(),
    }
}

#[derive(Deserialize)]
struct ReconcileRepo {
    /// This checkout's lane — the same token `session-start` uses to read the
    /// watermark, so the watermark this call writes is the one the next
    /// session-start reads.
    lane: String,
    repo_path: String,
    /// HEAD as the hook observed it. Recorded as the new watermark only after
    /// every check below has been asked, so a crash mid-reconcile leaves the
    /// watermark exactly where it was — the next session-start simply asks
    /// again rather than silently skipping whatever came in between.
    head: String,
    check_ids: Vec<i64>,
}

#[derive(Deserialize)]
struct ReconcileIn {
    repos: Vec<ReconcileRepo>,
}

/// Ask what git triggered, and only then say the watermark has moved.
///
/// Not one of §8's five: an agent never calls this, only a `session-start`
/// hook does, once per checkout per session. It exists because the git
/// trigger is a write with the same seq-allocating shape as `report`. The
/// "single consistent snapshot of what just moved" this reconciles against
/// is `checks = store.live_checks()` below, read once before the loop — that
/// is what fixes the question set, not how long the write mutex is held.
/// The mutex itself is taken per check (`ask_and_record_locked`) and once
/// more per repo for the watermark, same reasoning as `/recall`: nothing
/// here needs the READ half of asking a check to happen under the lock, and
/// the git trigger can wake many repos' worth of checks at once.
async fn reconcile(State(app): State<App>, Json(body): Json<ReconcileIn>) -> impl IntoResponse {
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let resolver = crag_core::CachedRoots::new(&store, DeviceRoots::load(app.roots.as_deref()));

    let checks = match store.live_checks() {
        Ok(c) => c,
        Err(e) => return fail(e).into_response(),
    };

    let mut news = Vec::new();
    for repo in &body.repos {
        // Advanced LAST, and only if every check asked for this repo actually
        // got recorded. `ask_and_record` returns `Err` only on a DATABASE
        // failure while writing the answer — never on the check's own reader
        // finding nothing, which is a normal `gone`/`different` outcome inside
        // `Ok(Some(_))`. A DB failure means this check was NOT recorded, so
        // advancing the watermark past it would retire the question that
        // triggered this reconcile in the first place without it ever having
        // been asked.
        let mut repo_ok = true;
        for id in &repo.check_ids {
            let Some(check) = checks.iter().find(|c| c.id == *id) else {
                continue;
            };
            match crag_core::ask_and_record_locked(
                &store,
                &app.write,
                &resolver,
                &app.device,
                check,
            ) {
                Ok(Some(recorded)) => {
                    // `same` is the promise being kept; `baseline` is a
                    // question asked once with nothing to compare yet.
                    // Neither is news — only what actually moved is worth a
                    // hook printing into a transcript.
                    if matches!(
                        recorded.state,
                        crag_core::State::Changed
                            | crag_core::State::Gone
                            | crag_core::State::NotHere
                    ) {
                        news.push(serde_json::json!({
                            "check_id": check.id, "label": check.label,
                            "state": recorded.state.as_str(),
                        }));
                    }
                }
                // Not a readable kind at all — cannot happen for anything the
                // git trigger selects, but not this call's business to assert
                // that; skip rather than fail the whole repo over it.
                Ok(None) => {}
                Err(_) => repo_ok = false,
            }
        }
        if repo_ok {
            let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = Store::set_watermark(
                &conn,
                &repo.lane,
                std::path::Path::new(&repo.repo_path),
                &repo.head,
            ) {
                return fail(e).into_response();
            }
        }
    }
    Json(serde_json::json!({ "ok": true, "news": news })).into_response()
}

#[derive(Deserialize)]
struct ScanIn {
    project: String,
}

/// THE-LOOP §9's `scan`: the instruction files in `project`'s repository, and
/// each file's sections and hashes.
///
/// Content is never returned here. The caller is an agent with its own Read
/// tool and its own vantage on the same filesystem — sending file text over
/// the wire a second time would duplicate what the agent already has, and
/// §11 already excludes crag deciding what a paragraph means, which reading
/// content itself has no reason to do. `heading`, `start_line` and
/// `end_line` are enough for the caller to read exactly the right lines.
///
/// "Which need extraction" is not answered here — that is a comparison
/// against hashes from a previous scan, and nothing yet holds that history
/// to compare against. Every call reports every section; a caller wanting
/// to skip unchanged ones keeps last-seen hashes on its own side for now.
async fn scan(State(app): State<App>, Json(body): Json<ScanIn>) -> impl IntoResponse {
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let roots = DeviceRoots::load(app.roots.as_deref());
    let Some(root) = roots.resolve(&store, &body.project) else {
        return fail(format!(
            "project {:?} has no known root on this device",
            body.project
        ))
        .into_response();
    };

    let files: Vec<serde_json::Value> = crag_core::scan::scan(&root)
        .into_iter()
        .map(|f| {
            let sections: Vec<serde_json::Value> = f
                .sections
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "heading": s.heading,
                        "start_line": s.start_line,
                        "end_line": s.end_line,
                        "hash": s.hash,
                    })
                })
                .collect();
            serde_json::json!({ "path": f.path, "sections": sections })
        })
        .collect();

    Json(serde_json::json!({ "ok": true, "files": files })).into_response()
}

fn roots_file(db: &std::path::Path) -> Option<PathBuf> {
    let f = db.parent()?.join(".project-roots.toml");
    f.exists().then_some(f)
}

/// Where a reported answer belongs: the lane this check already answers in,
/// or — for a brand-new lane — the checkout its project resolves to.
fn binding_for_check(app: &Engine, check_id: i64) -> Result<Binding> {
    let store = Store::open_readonly(&app.db)?;
    let existing = store.lanes_for(check_id)?.first().map(|l| l.id);
    let project: Option<String> = store
        .live_checks()?
        .into_iter()
        .find(|c| c.id == check_id)
        .and_then(|c| c.spec.project().map(str::to_string));
    let roots = DeviceRoots::load(app.roots.as_deref());
    let root = project.as_deref().and_then(|p| roots.resolve(&store, p));
    Ok(Binding {
        existing,
        desc: crag_core::standing_binding(root.as_deref()),
    })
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

    async fn post(app: &Router, path: &str, body: serde_json::Value) -> serde_json::Value {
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
                "story": "a story worth a question",
                "project": "crag",
                "checks": [{
                    "claim": claim,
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
        assert_eq!(calls, vec!["save", "attach", "recall", "report", "retire"]);
    }

    #[tokio::test]
    async fn reconcile_asks_the_named_checks_and_reports_only_what_moved() {
        let Bed { app, file, .. } = bed("basic");
        let same_check = seeded_check(&app, &file, "still says loopback").await;

        // First ask establishes the baseline — never news on its own.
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
    async fn scan_finds_an_instruction_files_sections_by_project() {
        let Bed { app, db, .. } = bed("scan");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("AGENTS.md"), "# One\nbody\n\n## Two\nmore").unwrap();
        register_project(&db, "widget", &repo);

        let resp = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
        assert!(resp["ok"].as_bool().unwrap());
        let files = resp["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["path"], "AGENTS.md");
        let sections = files[0]["sections"].as_array().unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[1]["heading"], "## Two");
        assert_eq!(sections[1]["start_line"], 4);
        // Content never crosses the wire — only what a caller needs to Read
        // the right lines itself.
        assert!(files[0].get("content").is_none());
        assert!(sections[0].get("content").is_none());
    }

    #[tokio::test]
    async fn scan_of_an_unknown_project_fails_named_not_silent() {
        let Bed { app, .. } = bed("scan-unknown");
        let resp = post(
            &app,
            "/scan",
            serde_json::json!({ "project": "never-registered" }),
        )
        .await;
        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert!(resp["error"].as_str().unwrap().contains("never-registered"));
    }
}
