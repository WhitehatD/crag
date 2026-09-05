//! The daemon — five calls.
//!
//! The Python engine this replaces serves 69 routes. §8 defines five, and the
//! difference is not an optimisation: everything else was built to serve a
//! model the design retired — verdicts, confidence, promotion, decay, triage
//! queues. None of it is ported. The funeral happens by omission.
//!
//! `/health` is the sixth and is not a call: it is how another process asks
//! which ledger this one has open, so two engines never write to the same lane.

use anyhow::Result;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use crag_core::store::{DeviceRoots, Store};
use crag_core::spec::Spec;
use crag_core::record::Binding;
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

pub fn serve(db: PathBuf, roots: Option<PathBuf>, port: u16) -> Result<()> {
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

    let app = Router::new()
        .route("/health", get(health))
        .route("/save", post(save))
        .route("/attach", post(attach))
        .route("/recall", post(recall))
        .route("/report", post(report))
        .route("/retire", post(retire))
        .with_state(engine);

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
        match item.draft().and_then(|d| {
            crag_core::attach(&conn, id, &d, Some(&app.device), &resolve, None)
        }) {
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

    match body
        .check
        .draft()
        .and_then(|d| crag_core::attach(&conn, body.note_id, &d, Some(&app.device), &resolve, body.replaces))
    {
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

async fn recall(State(app): State<App>, Json(body): Json<RecallIn>) -> impl IntoResponse {
    let conn = match rusqlite::Connection::open_with_flags(
        &app.db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) {
        Ok(c) => c,
        Err(e) => return fail(e).into_response(),
    };
    match crag_core::recall(&conn, &body.query, body.project.as_deref(), body.limit) {
        Ok(hits) => Json(serde_json::json!({
            "ok": true,
            "hits": hits.iter().map(|h| serde_json::json!({
                "id": h.id, "project": h.project, "type": h.note_type,
                "content": h.content, "tags": h.tags, "score": h.score,
            })).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(e) => fail(e).into_response(),
    }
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
        if body.witnessed { Grade::Witnessed } else { Grade::Reported },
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
    Ok(Binding { existing, desc: crag_core::standing_binding(root.as_deref()) })
}
