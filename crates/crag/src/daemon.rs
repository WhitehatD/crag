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
        .route("/propose", post(propose))
        .route("/explain", post(explain))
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
    // Every note with at least one newsworthy answer this call, so its
    // status block gets rewritten once reconcile is done — the fast loop's
    // half of THE-LOOP §5's promise that a verdict lands in the file, not
    // just in the ledger. Not every note reconcile touches: a quiet
    // check that came back `same` produces no reason to write, and writing
    // anyway would put a changed "checked at" timestamp in the file on
    // every session-start that found nothing, which is a diff nobody made.
    let mut notes_to_refresh: std::collections::BTreeSet<i64> = std::collections::BTreeSet::new();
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
                    // The file is refreshed on a wider set than the
                    // transcript is: `reply.rs`'s epoch rule records a
                    // returning address as `FirstLook`, not `Changed`, so a
                    // target that was `Gone` (and rendered STALE) coming
                    // back is silent in `news` but still has to clear STALE
                    // from the file — otherwise the block can assert rot and
                    // never retract it, waiting on a `/propose` that nothing
                    // here would ever trigger.
                    if matches!(
                        recorded.state,
                        crag_core::State::Changed
                            | crag_core::State::Gone
                            | crag_core::State::NotHere
                            | crag_core::State::FirstLook
                    ) {
                        notes_to_refresh.insert(check.insight_id);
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
    let roots = DeviceRoots::load(app.roots.as_deref());
    for note_id in notes_to_refresh {
        write_status_block(&store, &roots, &app.device, note_id);
    }
    Json(serde_json::json!({ "ok": true, "news": news })).into_response()
}

/// THE-LOOP §6: write the status block for one instruction-file note between
/// its own markers, and nowhere else.
///
/// Shared between `/propose`, which calls this every time it admits, and
/// `/reconcile`, which calls it only for a note whose fast-loop answer
/// actually moved this call — see the comment at that call site for why
/// "every reconcile" would be wrong. `note_id` is trusted to belong to an
/// instruction file; a note of any other type has no path in `content` to
/// write to and is skipped rather than corrupted.
fn write_status_block(store: &Store, roots: &DeviceRoots, device: &str, note_id: i64) -> bool {
    (|| -> Option<()> {
        let (project, path, kind): (Option<String>, String, String) = store
            .conn()
            .query_row(
                "SELECT project, content, type FROM insights WHERE id = ?1",
                [note_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok()?;
        if kind != crag_core::notes::INSTRUCTION_FILE {
            return None;
        }
        let root = roots.resolve(store, project.as_deref()?)?;
        let full = root.join(&path);
        let entries = crag_core::status::entries_for(store, note_id, device).ok()?;
        let checked = crag_core::record::utcnow_iso();
        let head = crag_core::identity::head_short(&root).unwrap_or_default();
        let block = crag_core::status::render(&entries, &checked, &head);
        let current = std::fs::read_to_string(&full).ok()?;
        std::fs::write(&full, crag_core::status::upsert(&current, &block)).ok()
    })()
    .is_some()
}

#[derive(Deserialize)]
struct ProposeIn {
    project: String,
    path: String,
    /// The hash `scan` reported for the section these verdicts answer. A
    /// section that has changed since then hashes differently and this call
    /// is refused — verdicts about text nobody is looking at any more would
    /// admit checks for lines that no longer say what the agent read.
    section: String,
    #[serde(default)]
    verdicts: Vec<VerdictIn>,
}

/// One line's answer. `checks` empty means the line yields none — THE-LOOP
/// §5's `skip` and `ambiguous` both reach reconciliation the same way, as a
/// line that produced no check; `ambiguous` additionally carries the rewrite
/// the agent proposes, which is reported back untouched and never applied.
#[derive(Deserialize)]
struct VerdictIn {
    line: usize,
    #[serde(default)]
    checks: Vec<CheckIn>,
    #[serde(default)]
    ambiguous: Option<String>,
}

/// THE-LOOP §9's `propose`: reconcile one section's extraction against what
/// that file's note already carries.
///
/// crag counts, not the caller (§5): the section is re-split from the file on
/// disk and every line it actually contains must appear among the verdicts,
/// or nothing is admitted and the missing lines are named. A caller cannot
/// buy a partial admission by answering only the lines it found interesting.
async fn propose(State(app): State<App>, Json(body): Json<ProposeIn>) -> impl IntoResponse {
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

    let full = root.join(&body.path);
    let Ok(text) = std::fs::read_to_string(&full) else {
        return fail(format!("cannot read {}", body.path)).into_response();
    };
    let Some(section) = crag_core::section::split(&text)
        .into_iter()
        .find(|s| s.hash == body.section)
    else {
        return fail(format!(
            "no section in {} hashes to {} — it changed since the scan; scan again",
            body.path, body.section
        ))
        .into_response();
    };

    let answered: std::collections::BTreeMap<usize, crag_core::propose::LineVerdict> = body
        .verdicts
        .iter()
        .map(|v| {
            let verdict = if !v.checks.is_empty() {
                crag_core::propose::LineVerdict::Checks(v.checks.len())
            } else if v.ambiguous.is_some() {
                crag_core::propose::LineVerdict::Ambiguous
            } else {
                crag_core::propose::LineVerdict::Skip
            };
            (v.line, verdict)
        })
        .collect();

    let missing = crag_core::propose::missing_lines(&section.lines, &answered);
    if !missing.is_empty() {
        return Json(serde_json::json!({
            "ok": false,
            "error": "incomplete: every line of the section needs a verdict",
            "missing_lines": missing,
        }))
        .into_response();
    }

    // The converse of "incomplete": a verdict naming a line this section
    // does not have. Accepting it would store a check whose `site_line`
    // sits outside every section's range — `/propose`'s own reconciliation
    // scopes retirement to a section's lines, so a check admitted at a line
    // no section owns could never be retired by anything short of `/retire`
    // itself, however many times the section it was mistakenly attributed
    // to gets re-proposed without it.
    let section_lines: std::collections::HashSet<usize> = section.lines.iter().copied().collect();
    let out_of_section: Vec<usize> = answered
        .keys()
        .copied()
        .filter(|l| !section_lines.contains(l))
        .collect();
    if !out_of_section.is_empty() {
        return Json(serde_json::json!({
            "ok": false,
            "error": "a verdict named a line this section does not have",
            "unknown_lines": out_of_section,
        }))
        .into_response();
    }

    // stamp_project applied HERE, before check_id is ever computed, because
    // attach() applies the identical stamp before storing — two proposals of
    // the same unqualified path must compute the same identity on both
    // sides, or the second proposal of an already-admitted check would
    // silently fail to match it and get admitted again as a duplicate.
    let mut proposed = Vec::new();
    for v in body.verdicts {
        for c in v.checks {
            let draft = match c.draft() {
                Ok(d) => d,
                Err(e) => return fail(e).into_response(),
            };
            let spec = crag_core::notes::stamp_project(draft.kind, draft.spec, Some(&body.project));
            proposed.push(crag_core::propose::Proposed {
                expect: spec.expect(),
                claim: draft.claim,
                kind: draft.kind,
                spec,
                line: v.line,
            });
        }
    }

    // The write lock is held only for the inserts and retirements below —
    // fast, synchronous SQLite operations — and dropped before the birth
    // test runs, because ask_and_record_locked takes the same mutex itself
    // for its own record step and a std::sync::Mutex is not reentrant.
    let (note_id, admit_results, kept, retired) = {
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        let note_id =
            match crag_core::notes::note_for_instruction_file(&conn, &body.project, &body.path) {
                Ok(id) => id,
                Err(e) => return fail(e).into_response(),
            };

        let all_checks = match store.live_checks_for(note_id) {
            Ok(c) => c,
            Err(e) => return fail(e).into_response(),
        };
        // Retirement is scoped to THIS section's lines; matching is not.
        // `live_checks_for` returns every live check the whole file has,
        // across every section it has ever been proposed for. Reconciling
        // the unfiltered list would read every OTHER section's checks as
        // "not proposed again this time" and retire them — the bug this
        // scoping exists to close. But matching a proposal against ONLY the
        // checks already sitting in this section would miss a check
        // `/attach` just created (no `site_line` yet, so it belongs to no
        // section) or one whose `site_line` has drifted out of range since
        // it was last reconciled — and a proposal that fails to match an
        // identical existing check is not a new question, it is the same
        // one admitted a second time. So identity is matched against the
        // WHOLE file, the same as `check_id` itself is content — never
        // position — and only the RESULT is filtered down to what this
        // section is allowed to retire.
        let scoped_ids: std::collections::HashSet<i64> = all_checks
            .iter()
            .filter(|c| {
                c.site_line
                    .is_some_and(|l| section.lines.contains(&(l as usize)))
            })
            .map(|c| c.id)
            .collect();
        let existing: Vec<crag_core::propose::Existing<i64>> = all_checks
            .into_iter()
            .map(|c| crag_core::propose::Existing {
                content_id: crag_core::propose::check_id(&c.asks, c.kind, &c.spec, c.spec.expect()),
                handle: c.id,
            })
            .collect();

        let mut outcome = crag_core::propose::reconcile(existing, proposed);
        outcome.retired.retain(|id| scoped_ids.contains(id));
        let resolve = |p: &str| roots.resolve(&store, p);

        let mut admit_results = Vec::new();
        for p in outcome.admitted {
            let corroboration_spec = (p.kind == Kind::FileContains).then(|| p.spec.clone());
            let draft = CheckDraft {
                claim: p.claim,
                kind: p.kind,
                spec: p.spec,
                label: None,
                reads: Vec::new(),
            };
            match crag_core::attach(&conn, note_id, &draft, Some(&app.device), &resolve, None) {
                Ok(id) => {
                    let _ = crag_core::record::update_site_line(&conn, id, p.line);
                    admit_results.push(Ok((id, p.line, corroboration_spec)));
                }
                // A draft crag cannot even store — an undeclarable read
                // surface, a malformed spec — is rejected with the reason
                // and costs only itself. The rest of the section still
                // admits.
                Err(e) => admit_results.push(Err((p.line, e.to_string()))),
            }
        }

        // A kept check's line moves with the proposal that matched it —
        // this is `site` being "re-resolved on every extraction" in code,
        // not just in the doc's own words.
        for (id, p) in &outcome.kept {
            let _ = crag_core::record::update_site_line(&conn, *id, p.line);
        }

        let mut retired = Vec::new();
        for id in outcome.retired {
            if crag_core::record::retire_check(&conn, id).unwrap_or(false) {
                retired.push(id);
            }
        }

        (note_id, admit_results, outcome.kept, retired)
    };

    // THE-LOOP §5: "every new check runs once... one that evaluates is
    // stored, unproven." Run now, lock released: `ask` needs no lock at all,
    // and the one record write below takes it only for that step.
    let resolver = crag_core::CachedRoots::new(&store, DeviceRoots::load(app.roots.as_deref()));
    let mut admitted = Vec::new();
    // (check_id, line, spec) for every check corroboration should attempt —
    // admitted and kept both, since a kept check may never have been
    // corroborated before this call.
    let mut to_corroborate: Vec<(i64, usize, Spec)> = Vec::new();
    for result in admit_results {
        match result {
            Err((line, reason)) => {
                admitted.push(serde_json::json!({ "line": line, "rejected": reason }))
            }
            Ok((id, line, corroboration_spec)) => {
                let checks = store.live_checks_for(note_id).unwrap_or_default();
                let Some(check) = checks.iter().find(|c| c.id == id) else {
                    admitted.push(serde_json::json!({ "check_id": id, "line": line }));
                    continue;
                };
                let state = crag_core::ask_and_record_locked(
                    &store,
                    &app.write,
                    &resolver,
                    &app.device,
                    check,
                )
                .ok()
                .flatten()
                .map(|r| r.state.as_str());
                admitted.push(serde_json::json!({
                    "check_id": id, "line": line, "first_look": state,
                }));
                if let Some(spec) = corroboration_spec {
                    to_corroborate.push((id, line, spec));
                }
            }
        }
    }
    for (id, p) in &kept {
        if p.kind == Kind::FileContains {
            to_corroborate.push((*id, p.line, p.spec.clone()));
        }
    }

    // THE-LOOP §5's Corroborate: "finds when the line's text entered the
    // file and runs the check at that commit." Shells out to git, an
    // external process — same reason the birth test above waits until the
    // write lock is released, and the lock here is retaken only for the one
    // row this actually earns trust for.
    for (id, line, spec) in to_corroborate {
        let Some(rule_line) = text.lines().nth(line.saturating_sub(1)) else {
            continue;
        };
        if let crag_core::corroborate::Corroboration::HeldThen { .. } =
            crag_core::corroborate::corroborate(&root, &body.path, rule_line, &spec)
        {
            let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
            let _ = crag_core::record::mark_trusted(&conn, id);
        }
    }

    // THE-LOOP §6: crag writes the block between its own markers and
    // "nowhere else... the only thing it ever writes without asking." Goes
    // through `write_status_block` rather than reusing `root`/`full` from
    // above, so `propose` and `reconcile` write the file the exact same way.
    let block_written = write_status_block(&store, &roots, &app.device, note_id);

    Json(serde_json::json!({
        "ok": true,
        "note_id": note_id,
        "section": body.section,
        "admitted": admitted,
        "kept": kept.iter().map(|(id, p)| {
            serde_json::json!({ "check_id": id, "line": p.line })
        }).collect::<Vec<_>>(),
        "retired": retired,
        "status_block_written": block_written,
    }))
    .into_response()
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
#[derive(Deserialize)]
struct ExplainIn {
    check_id: i64,
}

/// THE-LOOP §9's `explain`: one check's group, claim, site, what was found,
/// and the corroboration result.
///
/// Corroboration is run fresh here rather than read from a stored outcome —
/// nothing persists a corroboration's commit or its "found" text, only the
/// trust it earned, so re-deriving it against the file and target as they
/// stand now costs one more `git log`/`git show` pair and is never stale.
async fn explain(State(app): State<App>, Json(body): Json<ExplainIn>) -> impl IntoResponse {
    let store = match Store::open_readonly(&app.db) {
        Ok(s) => s,
        Err(e) => return fail(e).into_response(),
    };
    let checks = match store.live_checks() {
        Ok(c) => c,
        Err(e) => return fail(e).into_response(),
    };
    let Some(check) = checks.iter().find(|c| c.id == body.check_id) else {
        return fail(format!("check {} not found or retired", body.check_id)).into_response();
    };
    let (project, path): (Option<String>, String) = match store.conn().query_row(
        "SELECT project, content FROM insights WHERE id = ?1",
        [check.insight_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ) {
        Ok(row) => row,
        Err(e) => return fail(e).into_response(),
    };

    let entry = match crag_core::status::entry_for(&store, check, &app.device) {
        Ok(e) => e,
        Err(e) => return fail(e).into_response(),
    };
    let group = crag_core::status::group_of(&entry);

    let mut out = serde_json::json!({
        "ok": true,
        "check_id": check.id,
        "claim": check.asks,
        "kind": check.kind.as_str(),
        "group": group.as_str(),
        "site": { "path": path, "line": check.site_line },
        "found": entry.found,
        "trust": check.trust,
    });

    // Corroboration is only meaningful for a repo check with somewhere to
    // read a rule's line from, same gate /propose applies before ever
    // calling it — see the comment there for why config_key is excluded.
    if check.kind == Kind::FileContains {
        let roots = DeviceRoots::load(app.roots.as_deref());
        if let Some(root) = project.as_deref().and_then(|p| roots.resolve(&store, p)) {
            if let Ok(text) = std::fs::read_to_string(root.join(&path)) {
                if let Some(line) = check
                    .site_line
                    .and_then(|n| text.lines().nth((n as usize).saturating_sub(1)))
                {
                    let c = crag_core::corroborate::corroborate(&root, &path, line, &check.spec);
                    out["corroboration"] = serde_json::json!(match c {
                        crag_core::corroborate::Corroboration::HeldThen { commit } =>
                            serde_json::json!({ "outcome": "held_then", "commit": commit }),
                        crag_core::corroborate::Corroboration::DidNotHoldThen { commit, found } =>
                            serde_json::json!({
                                "outcome": "did_not_hold_then", "commit": commit, "found": found
                            }),
                        crag_core::corroborate::Corroboration::NoEvidence { why } =>
                            serde_json::json!({ "outcome": "no_evidence", "why": why }),
                    });
                }
            }
        }
    }

    Json(out).into_response()
}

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
    async fn reconcile_alone_rewrites_a_stale_status_block_with_no_second_propose() {
        // `/propose` writing the block covers the SLOW loop. This is the
        // FAST loop, THE-LOOP §5's other half: a rule that held when it was
        // admitted rots between two session-starts, nobody re-runs `/propose`
        // on it, and `/reconcile` alone is what has to put STALE in the file.
        let Bed { app, db, .. } = bed("reconcile-writes-block");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nthe entry point is bin/tool.js\n\n## Two\nmore",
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

        let scanned = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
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
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "the entry point is bin/tool.js",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                    { "line": 3 }
                ]
            }),
        )
        .await;
        let check_id = proposed["admitted"][0]["check_id"].as_i64().unwrap();

        let agents_md = repo.join("AGENTS.md");
        let after_propose = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            !after_propose.contains("STALE"),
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
        assert_eq!(news[0]["state"].as_str().unwrap(), "gone");

        let after_reconcile = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            after_reconcile.contains("STALE"),
            "reconcile alone should have rewritten the block: {after_reconcile}"
        );

        // The tool comes back — a branch switch, a revert, anything that
        // makes the address answer again. `reply.rs`'s epoch rule records
        // this as `FirstLook`, not `Changed`, because nothing was observed
        // across the gap. `news` stays quiet (this is not a fact worth a
        // transcript line), but the file must still stop asserting rot that
        // is no longer true — a block frozen on STALE forever, waiting on a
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
            !after_recovery.contains("STALE"),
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

    /// A repo with one instruction file, registered as `widget`, plus the
    /// section hash for its first heading — everything a `/propose` test
    /// needs, gathered the way a real caller would: by actually calling
    /// `/scan` first.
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

        let scanned = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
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
        "# One\nthe file AGENTS.md contains \"# One\"\n\n## Two\nmore"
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
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                    { "line": 3 }
                ]
            }),
        )
        .await;

        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        let admitted = resp["admitted"].as_array().unwrap();
        assert_eq!(admitted.len(), 1);
        assert!(admitted[0]["check_id"].as_i64().is_some());
        // The birth test ran: a check that reads a file that really does
        // contain the pattern gets its first answer immediately, not on
        // some later cadence.
        assert_eq!(admitted[0]["first_look"], "first_look");
        assert!(resp["kept"].as_array().unwrap().is_empty());
        assert!(resp["retired"].as_array().unwrap().is_empty());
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
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                    { "line": 3 }
                ]
            }),
        )
        .await;
        let one_check_id = one["admitted"][0]["check_id"].as_i64().unwrap();

        // Admitting One's check already wrote a status block into the file,
        // so re-scan rather than trust the line numbers from before — the
        // whole point of content-addressed identity is that this is safe to
        // do.
        let scanned = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
        let two = &scanned["files"][0]["sections"][1];
        let two_hash = two["hash"].as_str().unwrap().to_string();
        let start = two["start_line"].as_u64().unwrap();
        let end = two["end_line"].as_u64().unwrap();
        let verdicts: Vec<_> = (start..=end)
            .map(|l| serde_json::json!({ "line": l }))
            .collect();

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

        // `/explain` only ever finds a LIVE check (`store.live_checks()`) —
        // a retired one fails named, "not found or retired". Succeeding
        // here is the proof that proposing Two left One's check alone.
        let explained = post(
            &app,
            "/explain",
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
    async fn a_verdict_naming_a_line_outside_the_section_is_refused() {
        // The converse of "incomplete". A check admitted at a line no
        // section owns would sit outside every section's line range, and
        // `/propose`'s retirement is scoped to a section's lines — such a
        // check could then never be retired short of calling `/retire`
        // directly, however many times the section it was wrongly
        // attributed to gets re-proposed without it.
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-out-of-section", agents_md_fixture()).await;

        // Line 999 carries an actual check, not just an empty verdict — the
        // real harm this guard exists to prevent is a check landing at a
        // `site_line` no section will ever claim, not merely an unused line
        // number being named.
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "line": 1 }, { "line": 2 }, { "line": 3 },
                    { "line": 999, "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]}
                ]
            }),
        )
        .await;

        assert_eq!(resp["ok"].as_bool(), Some(false), "{resp}");
        assert_eq!(resp["unknown_lines"], serde_json::json!([999]));
        assert!(
            resp["admitted"].is_null(),
            "a refused proposal must admit nothing at all: {resp}"
        );
    }

    #[tokio::test]
    async fn an_incomplete_section_is_refused_and_names_what_is_missing() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-incomplete", agents_md_fixture()).await;

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [ { "line": 1 } ]
            }),
        )
        .await;

        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert_eq!(resp["missing_lines"], serde_json::json!([2, 3]));
    }

    #[tokio::test]
    async fn a_stale_section_hash_is_refused_not_silently_applied() {
        let ProposeBed { app, .. } = propose_bed("propose-stale", agents_md_fixture()).await;

        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": "not-a-real-hash",
                "verdicts": [ { "line": 1 }, { "line": 2 }, { "line": 3 } ]
            }),
        )
        .await;

        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert!(resp["error"].as_str().unwrap().contains("scan again"));
    }

    #[tokio::test]
    async fn proposing_the_same_claim_twice_keeps_it_rather_than_duplicating() {
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-idempotent", agents_md_fixture()).await;
        let verdicts = serde_json::json!([
            { "line": 1 },
            { "line": 2, "checks": [{
                "claim": "AGENTS.md contains the heading # One",
                "kind": "file_contains",
                "spec": { "path": "AGENTS.md", "pattern": "# One" }
            }]},
            { "line": 3 }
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
        assert_eq!(kept[0]["line"], 2);
    }

    #[tokio::test]
    async fn a_check_attached_directly_is_kept_not_duplicated_when_propose_reaches_its_section() {
        // `/attach` never sets `site_line` — a check it creates belongs to
        // no section yet. Scoping the RETIRE side of reconciliation to the
        // section just proposed (the previous test) must not also scope the
        // MATCH side: a proposal whose claim is identical to something
        // `/attach` already put on this note is the same question, however
        // it got there, and must come back `kept`, never a second admission.
        let ProposeBed {
            app, section_hash, ..
        } = propose_bed("propose-attach-then-match", agents_md_fixture()).await;
        let admitted_one = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                    { "line": 3 }
                ]
            }),
        )
        .await;
        let note_id = admitted_one["note_id"].as_i64().unwrap();

        let attached = post(
            &app,
            "/attach",
            serde_json::json!({
                "note_id": note_id,
                "claim": "AGENTS.md contains the word more",
                "kind": "file_contains",
                "spec": { "path": "AGENTS.md", "pattern": "more" }
            }),
        )
        .await;
        let attached_id = attached["check_id"].as_i64().unwrap();

        let scanned = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
        let two = &scanned["files"][0]["sections"][1];
        let two_hash = two["hash"].as_str().unwrap().to_string();
        let start = two["start_line"].as_u64().unwrap();
        let end = two["end_line"].as_u64().unwrap();
        let mut verdicts: Vec<serde_json::Value> = (start..end)
            .map(|l| serde_json::json!({ "line": l }))
            .collect();
        verdicts.push(serde_json::json!({ "line": end, "checks": [{
            "claim": "AGENTS.md contains the word more",
            "kind": "file_contains",
            "spec": { "path": "AGENTS.md", "pattern": "more" }
        }]}));

        let two = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": two_hash,
                "verdicts": verdicts
            }),
        )
        .await;

        assert!(
            two["admitted"].as_array().unwrap().is_empty(),
            "the attached claim already exists on this note: {two}"
        );
        let kept = two["kept"].as_array().unwrap();
        assert_eq!(kept.len(), 1, "{two}");
        assert_eq!(
            kept[0]["check_id"], attached_id,
            "propose must match the check /attach already created, not duplicate it: {two}"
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
                { "line": 1 },
                { "line": 2, "checks": [{
                    "claim": "AGENTS.md contains the heading # One",
                    "kind": "file_contains",
                    "spec": { "path": "AGENTS.md", "pattern": "# One" }
                }]},
                { "line": 3 }
            ]
        });
        let first = post(&app, "/propose", with_check).await;
        let id = first["admitted"][0]["check_id"].as_i64().unwrap();

        let without_check = serde_json::json!({
            "project": "widget", "path": "AGENTS.md", "section": section_hash,
            "verdicts": [ { "line": 1 }, { "line": 2 }, { "line": 3 } ]
        });
        let second = post(&app, "/propose", without_check).await;
        assert_eq!(second["retired"], serde_json::json!([id]));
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
        // The one thing that makes the status block able to say STALE or
        // VIOLATED at all: a check with real commit history behind it earns
        // trust the moment it is admitted, not on some later pass.
        let Bed { app, db, .. } = bed("corroborate");
        let repo = db.parent().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        std::fs::write(
            repo.join("AGENTS.md"),
            "# One\nthe entry point is bin/tool.js\n\n## Two\nmore",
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

        let scanned = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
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
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "the entry point is bin/tool.js",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                    { "line": 3 }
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

    #[tokio::test]
    async fn a_check_with_no_commit_history_stays_unproven() {
        // No git repo behind the fixture at all -- corroborate() must decline
        // rather than guess, and the default `local` trust must never be
        // read as `trusted` by anything downstream.
        let ProposeBed {
            app,
            db,
            section_hash,
        } = propose_bed("corroborate-none", agents_md_fixture()).await;
        let resp = post(
            &app,
            "/propose",
            serde_json::json!({
                "project": "widget", "path": "AGENTS.md", "section": section_hash,
                "verdicts": [
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                    { "line": 3 }
                ]
            }),
        )
        .await;
        let check_id = resp["admitted"][0]["check_id"].as_i64().unwrap();

        // propose_bed's fixture directory is never git-initialised, so there
        // is no history to corroborate against -- this is the graceful
        // decline path, not a bug in the test's own setup.
        let conn = rusqlite::Connection::open(&db).unwrap();
        let trust: String = conn
            .query_row("SELECT trust FROM checks WHERE id = ?1", [check_id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_ne!(trust, "trusted");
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
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "AGENTS.md contains the heading # One",
                        "kind": "file_contains",
                        "spec": { "path": "AGENTS.md", "pattern": "# One" }
                    }]},
                    { "line": 3 }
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
                { "line": 1 },
                { "line": 2, "checks": [{
                    "claim": "AGENTS.md contains the heading # One",
                    "kind": "file_contains",
                    "spec": { "path": "AGENTS.md", "pattern": "# One" }
                }]},
                { "line": 3 }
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
    async fn explain_reports_a_freshly_admitted_checks_corroboration() {
        // A check whose target is still fine reads FirstLook, not Same or
        // Changed -- there is nothing yet to compare it against -- so its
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
            "# One\nthe entry point is bin/tool.js\n\n## Two\nmore",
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

        let scanned = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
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
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "the entry point is bin/tool.js",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                    { "line": 3 }
                ]
            }),
        )
        .await;
        let check_id = proposed["admitted"][0]["check_id"].as_i64().unwrap();

        let resp = post(
            &app,
            "/explain",
            serde_json::json!({ "check_id": check_id }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert_eq!(resp["claim"], "the entry point is bin/tool.js");
        assert_eq!(
            resp["group"], "unproven",
            "no baseline exists yet to compare against"
        );
        assert_eq!(resp["site"]["path"], "AGENTS.md");
        assert_eq!(resp["site"]["line"], 2);
        assert_eq!(resp["corroboration"]["outcome"], "held_then");
        assert!(resp["corroboration"]["commit"].as_str().unwrap().len() >= 7);
    }

    #[tokio::test]
    async fn explain_reports_stale_for_a_corroborated_rule_whose_target_rotted() {
        // The real product moment: a rule that was true when written, and
        // is now provably not -- the target is gone in the SAME snapshot
        // /propose reads, so Outcome::Absent needs no prior comparison at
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
            "# One\nthe entry point is bin/tool.js\n\n## Two\nmore",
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

        let scanned = post(&app, "/scan", serde_json::json!({ "project": "widget" })).await;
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
                    { "line": 1 },
                    { "line": 2, "checks": [{
                        "claim": "the entry point is bin/tool.js",
                        "kind": "file_contains",
                        "spec": { "path": "bin/tool.js", "pattern": "console.log" }
                    }]},
                    { "line": 3 }
                ]
            }),
        )
        .await;
        let check_id = proposed["admitted"][0]["check_id"].as_i64().unwrap();

        let resp = post(
            &app,
            "/explain",
            serde_json::json!({ "check_id": check_id }),
        )
        .await;
        assert!(resp["ok"].as_bool().unwrap(), "{resp}");
        assert_eq!(
            resp["group"], "stale",
            "trusted and Gone together read as stale"
        );
        assert_eq!(resp["corroboration"]["outcome"], "held_then");
    }

    #[tokio::test]
    async fn a_judged_check_is_answered_through_report_and_explain_shows_it() {
        // THE-LOOP §9 names `answer` as its own operation. In this codebase
        // it is not one: `report` already takes an agent-supplied reply for
        // ANY kind, judged included, stamping the lane and grade itself,
        // and the session-start digest already surfaces judged checks
        // nobody has answered. A third path would be a second way to do one
        // thing. This test is what makes that claim checkable rather than
        // asserted — the whole judged round trip, through the ops that
        // exist.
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

        let before = post(
            &app,
            "/explain",
            serde_json::json!({ "check_id": check_id }),
        )
        .await;
        assert_eq!(before["group"], "judged");
        assert!(
            before["found"].is_null(),
            "nobody has answered it yet: {before}"
        );

        let reported = post(
            &app,
            "/report",
            serde_json::json!({ "check_id": check_id, "reply": "yes — checked src/errors/, all phrased plainly" }),
        )
        .await;
        assert!(reported["ok"].as_bool().unwrap(), "{reported}");

        let after = post(
            &app,
            "/explain",
            serde_json::json!({ "check_id": check_id }),
        )
        .await;
        assert_eq!(after["group"], "judged", "still the agent's to answer");
        assert!(
            after["found"]
                .as_str()
                .unwrap_or_default()
                .contains("phrased plainly"),
            "the agent's own answer is what explain reports back: {after}"
        );
    }

    #[tokio::test]
    async fn explain_of_an_unknown_check_fails_named_not_silent() {
        let Bed { app, .. } = bed("explain-unknown");
        let resp = post(&app, "/explain", serde_json::json!({ "check_id": 999_999 })).await;
        assert_eq!(resp["ok"].as_bool(), Some(false));
        assert!(resp["error"].as_str().unwrap().contains("999999"));
    }
}
