//! What the daemon does on its own when a call arrives.
//!
//! crag has two hooks, prompt and post-tool, and neither says anything
//! about what moved since a checkout was last looked at, or about how the
//! last session kept its rules. That work happens here, in the daemon, set
//! off by the calls that reach it anyway:
//!
//! * **Reconcile.** A call that says where it stands (`x-crag-cwd`) from a
//!   checkout whose HEAD differs from its watermark has the checks that read
//!   what moved asked again, their status blocks rewritten, the watermark
//!   advanced, and then the checks that never read anything retired
//!   ([`crag_core::store::retire`]). Cheap when nothing moved: one HEAD
//!   compared with one stored watermark, at most once every
//!   [`ARRIVAL_EVERY`] per directory.
//! * **Quiet sessions.** A session with no tool call for [`QUIET_AFTER`]
//!   has its `session` checks answered against its log, and the verdicts
//!   reach their files.
//! * **A session's first prompt** ([`first_prompt`]) records the session,
//!   answers the session before it when the quiet path has not, and hands
//!   back the rules it broke, once, for the prompt hook to say.
//!
//! No agent is told about the first two. The prompt hook re-reads every
//! check it delivers, and the post-tool hook names a check the moment the
//! agent touches what it reads: that is where a reading that moved reaches
//! an agent.

use crate::daemon::{reconcile_repos, source_label, Engine, ReconcileRepo};
use anyhow::Result;
use crag_core::read::tool_log::{self, About};
use crag_core::store::{DeviceRoots, Store};
use crag_core::Session;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a directory that set off the daemon's work is not looked at
/// again: a burst of tool calls from one checkout compares its HEAD once.
pub const ARRIVAL_EVERY: Duration = Duration::from_secs(2);

/// How long a session must have made no tool call before its `session`
/// checks are answered from its log.
pub const QUIET_AFTER: Duration = Duration::from_secs(30 * 60);

/// How far back a quiet session is still answered. Older ones were answered
/// by the hooks that ran then, or are past caring about.
const QUIET_WITHIN_DAYS: u64 = 2;

/// How often the daemon looks for sessions gone quiet.
const QUIET_LOOKED_EVERY: Duration = Duration::from_secs(60);

/// Directories remembered at most, before the oldest are forgotten.
const ARRIVALS_KEPT: usize = 256;

/// A call arrived from `cwd` (or from nowhere a header said). Runs on a
/// blocking thread beside the call, and never fails it: what goes wrong is
/// said on the daemon's stderr.
pub fn arrived(app: &Engine, cwd: Option<&Path>) {
    if let Some(cwd) = cwd.filter(|c| first_in_a_while(app, c)) {
        if let Err(e) = reconcile_at(app, cwd) {
            eprintln!("crag: reconcile at {} failed: {e:#}", cwd.display());
        }
    }
    if quiet_due(app) {
        if let Err(e) = answer_quiet_sessions(app) {
            eprintln!("crag: answering quiet sessions failed: {e:#}");
        }
    }
}

/// Whether `cwd` has not set off the daemon's work in the last
/// [`ARRIVAL_EVERY`]; marks it as having done so now.
fn first_in_a_while(app: &Engine, cwd: &Path) -> bool {
    let key = crag_core::paths::slash(cwd);
    let mut seen = app.arrivals.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if seen
        .get(&key)
        .is_some_and(|at| now.duration_since(*at) < ARRIVAL_EVERY)
    {
        return false;
    }
    if seen.len() >= ARRIVALS_KEPT {
        seen.retain(|_, at| now.duration_since(*at) < ARRIVAL_EVERY);
    }
    seen.insert(key, now);
    true
}

/// Whether the daemon has not looked for quiet sessions in the last
/// [`QUIET_LOOKED_EVERY`]; marks it as looking now.
fn quiet_due(app: &Engine) -> bool {
    let mut looked = app.quiet_looked.lock().unwrap_or_else(|e| e.into_inner());
    if looked.is_some_and(|at| at.elapsed() < QUIET_LOOKED_EVERY) {
        return false;
    }
    *looked = Some(Instant::now());
    true
}

/// One repository whose HEAD moved since crag last looked, with what moved
/// in it.
struct Moved {
    root: PathBuf,
    lane: String,
    head: String,
    changeset: crag_core::ChangeSet,
}

/// Reconcile every repository the caller at `cwd` stands in whose HEAD
/// moved since its watermark: ask the checks that read what moved, rewrite
/// their status blocks, advance each watermark, and retire the checks that
/// never read anything. Returns the ids auto-retire retired; nothing at all
/// when no HEAD moved.
pub fn reconcile_at(app: &Engine, cwd: &Path) -> Result<Vec<i64>> {
    let store = Store::open_readonly(&app.db)?;
    let roots = DeviceRoots::load(app.roots.as_deref());
    let incoming = crate::harness::Incoming {
        cwd: Some(cwd.to_path_buf()),
        ..Default::default()
    };
    let Some(here) = crate::hook::standing(&incoming, &store, &roots) else {
        return Ok(Vec::new());
    };
    let moved = moved_checkouts(&store, &here)?;
    if moved.is_empty() {
        return Ok(Vec::new());
    }
    let checks = store.live_checks()?;
    let repos: Vec<ReconcileRepo> = moved
        .iter()
        .map(|m| ReconcileRepo {
            lane: m.lane.clone(),
            repo_path: crag_core::paths::slash(&m.root),
            head: m.head.clone(),
            check_ids: selected(&checks, &m.changeset),
        })
        .collect();
    reconcile_repos(app, &repos, &Session::default())?;
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    crag_core::store::retire::retire_dead(&conn)
}

/// The checks a change set selects: a check reading a file that moved, or
/// a `git_history` check of a repository that moved.
fn selected(checks: &[crag_core::store::Check], changeset: &crag_core::ChangeSet) -> Vec<i64> {
    checks
        .iter()
        .filter(|check| {
            let project = check.spec.project().map(str::to_string);
            if crag_core::identity::trigger::fingerprint_is_surface(check.kind) {
                check
                    .substrate_fp
                    .as_deref()
                    .map(crag_core::parse_surface)
                    .is_some_and(|s| changeset.selects(&s, project.as_deref()))
            } else if check.kind == crag_core::Kind::GitHistory {
                changeset.repo_check_selects(&check.reads())
            } else {
                false
            }
        })
        .map(|c| c.id)
        .collect()
}

/// Every repository the caller stands in whose HEAD is not its watermark,
/// and any repository nested inside one of those that git reports as moved.
///
/// A repository inside a repository (a submodule, a vendored checkout, a
/// worktree parked under the tree) is its own repository, with its own
/// root commits and so its own name, and git reports the whole nested one
/// as ONE opaque entry, `vendor/inner/`, never naming the file inside it
/// that changed. Each nested repository is therefore reconciled AS ITSELF,
/// against its own watermark. Bounded by construction: only a nested
/// repository git reports as having moved is looked at, never a walk of the
/// tree.
fn moved_checkouts(store: &Store, here: &crate::hook::Standing) -> Result<Vec<Moved>> {
    let mut out = Vec::new();
    let mut queue: Vec<(PathBuf, Option<String>)> = here
        .chain
        .iter()
        .map(|c| (c.root.clone(), c.project.clone()))
        .collect();
    let mut seen: Vec<PathBuf> = Vec::new();
    while let Some((root, project)) = queue.pop() {
        if seen.iter().any(|s| crate::hook::same_dir(s, &root)) {
            continue;
        }
        seen.push(root.clone());
        // Only a git checkout has a lane: a folder that is not one gets no
        // `.crag/` written into it. Then the cheap check: a HEAD that is
        // still the watermark has nothing to reconcile.
        let Some(head) = crag_core::head_commit(&root) else {
            continue;
        };
        let lane = crag_core::lane_binding(Some(&root));
        let visit = store.watermark(&lane)?;
        if visit.as_ref().is_some_and(|w| w.commit == head) {
            continue;
        }
        let since = visit.as_ref().map(|w| w.commit.clone());
        let (changed, head) = crag_core::changed_since(&root, since.as_deref());
        let Some(head) = head else { continue };
        // git marks an embedded repository with a trailing slash and stops
        // there. That entry is the signal to go and ask it directly.
        for path in &changed {
            if !path.ends_with('/') {
                continue;
            }
            let nested = root.join(path.trim_end_matches('/'));
            if crag_core::identity::is_git_repo(&nested) {
                queue.push((nested, None));
            }
        }
        let anchor = crag_core::anchor_for(&root);
        let changeset = crag_core::ChangeSet::new(&root, &changed, anchor, project);
        out.push(Moved {
            root,
            lane,
            head,
            changeset,
        });
    }
    Ok(out)
}

/// Answer the `session` checks of every session that has made no tool call
/// for [`QUIET_AFTER`] and has logged calls its last answer did not read,
/// oldest first, each against its own log ([`About::Ended`]); the verdicts
/// reach their files, and the answer waits, undelivered, for the next
/// session's first prompt to say what was broken. Every such session is
/// marked answered through what it logged, whether or not its project has a
/// rule. Returns how many sessions were answered.
pub fn answer_quiet_sessions(app: &Engine) -> Result<usize> {
    let store = Store::open_readonly(&app.db)?;
    let quiet_since = crag_core::store::record::utc_iso_seconds_ago(QUIET_AFTER.as_secs());
    let floor = crag_core::store::record::utc_iso_days_ago(QUIET_WITHIN_DAYS);
    let quiet: Vec<(String, String, i64)> = {
        let mut stmt = store.conn().prepare(
            "SELECT t.session_id, t.project, COUNT(*) FROM tool_calls t
              WHERE t.project IS NOT NULL AND t.project != ''
              GROUP BY t.session_id, t.project
             HAVING MAX(t.at) < ?1 AND MAX(t.at) >= ?2
                AND COUNT(*) > COALESCE(
                      (SELECT a.calls FROM sessions_answered a
                        WHERE a.session_id = t.session_id AND a.project = t.project), 0)
              ORDER BY MAX(t.at)",
        )?;
        let rows = stmt.query_map(rusqlite::params![quiet_since, floor], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    if quiet.is_empty() {
        return Ok(0);
    }
    let rules = store
        .live_checks()?
        .iter()
        .any(|c| c.kind == crag_core::Kind::Session);
    let roots = DeviceRoots::load(app.roots.as_deref());
    for (session, project, calls) in &quiet {
        if rules {
            let answered = tool_log::answer_due(
                &store,
                &app.write,
                &app.device,
                About::Ended { id: session },
                &[project.as_str()],
                &Session::default(),
            )?;
            refresh(app, &store, &roots, answered.iter().map(|a| a.source_id));
        }
        mark_answered(app, session, project, *calls)?;
    }
    Ok(quiet.len())
}

/// Record that `session`'s `session` checks in `project` are answered
/// through its first `calls` logged calls.
fn mark_answered(app: &Engine, session: &str, project: &str, calls: i64) -> Result<()> {
    let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
    conn.execute(
        "INSERT INTO sessions_answered (session_id, project, calls, answered_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(session_id, project) DO UPDATE
            SET calls = excluded.calls, answered_at = excluded.answered_at",
        rusqlite::params![
            session,
            project,
            calls,
            crag_core::store::record::utcnow_iso()
        ],
    )?;
    Ok(())
}

/// Rewrite the status block of each source once.
fn refresh(app: &Engine, store: &Store, roots: &DeviceRoots, sources: impl Iterator<Item = i64>) {
    let sources: std::collections::BTreeSet<i64> = sources.collect();
    for source_id in sources {
        crate::daemon::write_status_block(store, &app.write, roots, &app.device, source_id);
    }
}

/// What the prompt hook sends when a session's first prompt arrives.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct FirstPrompt {
    /// The harness's id for the session.
    pub session: String,
    /// The projects the prompt stands in, innermost first.
    #[serde(default)]
    pub projects: Vec<String>,
    /// The root of the repository the prompt stands in.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Why the session started, when the harness's prompt payload says
    /// (`resume`, `startup`).
    #[serde(default)]
    pub source: Option<String>,
}

/// How soon after another session's last tool call a resumed session is
/// taken to continue it.
const RESUME_WINDOW_SECS: u64 = 30;

/// A session's first prompt: record the session in `session_meta` (with
/// the conversation it continues, when its payload says it resumed one),
/// then answer the `session` checks of the session before it in each
/// project it stands in, and return every trusted rule that session broke,
/// each `{check_id, label, claim, verdict, reason, source}`. Delivered once:
/// a second call for the same session returns nothing, and an answer
/// already delivered is not delivered again (`check_results.delivered_at`).
pub fn first_prompt(
    app: &Engine,
    caller: &Session,
    body: &FirstPrompt,
) -> Result<Vec<serde_json::Value>> {
    let Some(project) = body.projects.first() else {
        return Ok(Vec::new());
    };
    let now = crag_core::store::record::utcnow_iso();
    {
        let conn = app.write.lock().unwrap_or_else(|e| e.into_inner());
        let inserted = conn.execute(
            "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at, source)
             VALUES (?1, ?2, ?3, ?4, ?4, ?5)
             ON CONFLICT(session_uuid) DO NOTHING",
            rusqlite::params![
                body.session,
                project,
                body.cwd,
                now,
                caller.harness.as_deref().unwrap_or("unknown"),
            ],
        )?;
        if inserted == 0 {
            return Ok(Vec::new());
        }
        if body.source.as_deref() == Some("resume") {
            link_resumed(&conn, &body.session, project, caller.harness.as_deref())?;
        }
    }

    let store = Store::open_readonly(&app.db)?;
    let projects: Vec<&str> = body.projects.iter().map(String::as_str).collect();
    // Which session each project's rules are answered against, read before
    // the answer: it is marked answered through what it logged, so the
    // quiet path does not read it again.
    let mut previous = Vec::new();
    for p in &projects {
        if let Some(s) = tool_log::previous_session(store.conn(), p, &body.session)? {
            let calls: i64 = store.conn().query_row(
                "SELECT COUNT(*) FROM tool_calls WHERE session_id = ?1 AND project = ?2",
                rusqlite::params![s, p],
                |r| r.get(0),
            )?;
            previous.push((s, p.to_string(), calls));
        }
    }
    let answered = tool_log::answer_due(
        &store,
        &app.write,
        &app.device,
        About::Previous {
            current: &body.session,
        },
        &projects,
        caller,
    )?;
    for (session, project, calls) in &previous {
        mark_answered(app, session, project, *calls)?;
    }
    let roots = DeviceRoots::load(app.roots.as_deref());
    refresh(app, &store, &roots, answered.iter().map(|a| a.source_id));

    // A broken rule is news only when crag trusts the check reads its line:
    // an unproven check is never a finding.
    let checks = store.live_checks()?;
    Ok(answered
        .iter()
        .filter(|a| a.verdict == crag_core::reply::Verdict::Violated)
        .filter_map(|a| {
            let check = checks.iter().find(|c| c.id == a.check_id)?;
            (check.trust == crag_core::store::record::TRUSTED).then(|| {
                serde_json::json!({
                    "check_id": a.check_id,
                    "label": a.label,
                    "claim": crag_core::verdict::statement_text(check),
                    "fact": crag_core::fact::Fact::Violated.as_str(),
                    "reason": a.reason,
                    "source": source_label(&store, a.source_id),
                })
            })
        })
        .collect())
}

/// Record `session` as continuing the session of the same harness whose
/// last tool call in `project` came in the last [`RESUME_WINDOW_SECS`], so
/// every reader of "this session" ([`tool_log::conversation`]) sees both ids
/// as one. Measured on Claude Code (2026-10-01): a process that resumed
/// another conversation went on under the resumed conversation's id while
/// the harness kept the first. Nothing is linked when no session of the
/// harness is that recent.
fn link_resumed(
    conn: &rusqlite::Connection,
    session: &str,
    project: &str,
    harness: Option<&str>,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    let since = crag_core::store::record::utc_iso_seconds_ago(RESUME_WINDOW_SECS);
    let ended: Option<String> = conn
        .query_row(
            "SELECT t.session_id FROM tool_calls t
               JOIN session_meta m ON m.session_uuid = t.session_id
              WHERE t.project = ?1 AND t.session_id != ?2 AND m.source = ?3 AND t.at >= ?4
              ORDER BY t.id DESC LIMIT 1",
            rusqlite::params![project, session, harness.unwrap_or("unknown"), since],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(ended) = ended {
        conn.execute(
            "UPDATE session_meta SET continues = ?2 WHERE session_uuid = ?1",
            rusqlite::params![session, ended],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    /// Post `body` to `path`. A saved story with no refs line is given
    /// `refs: none`: these tests are about everything else a save does;
    /// the refs line's own are in `crag_core::refs` and the daemon's.
    async fn post(
        app: &axum::Router,
        path: &str,
        mut body: serde_json::Value,
    ) -> serde_json::Value {
        if let Some(story) = body.get("story").and_then(|s| s.as_str()) {
            if path == "/save" && crag_core::refs::parse(story).is_err() {
                body["story"] = format!("{story}\nrefs: none").into();
            }
        }
        post_raw(app, path, body).await
    }

    async fn post_raw(
        app: &axum::Router,
        path: &str,
        body: serde_json::Value,
    ) -> serde_json::Value {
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

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-arrival-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    }

    fn register_project(db: &Path, project: &str, root: &Path) {
        let conn = rusqlite::Connection::open(db).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        conn.execute(
            "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
             VALUES (?1, ?2, ?3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            rusqlite::params![
                format!("s-{project}"),
                project,
                crag_core::paths::slash(root)
            ],
        )
        .unwrap();
    }

    fn results(db: &Path, check: i64) -> i64 {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
                  WHERE l.check_id = ?1",
                [check],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// A saved note of `crag` with one `session` rule, trusted, and a tool
    /// log for session `s1` that breaks it, its last call `ago` old.
    async fn broken_rule(app: &axum::Router, db: &Path, ago: Duration) -> i64 {
        let saved = post(
            app,
            "/save",
            serde_json::json!({
                "story": "tests run before every commit",
                "project": "crag",
                "checks": [{
                    "claim": "cargo test runs before every git commit",
                    "kind": "session",
                    "spec": {
                        "rule": "precedes",
                        "first": {"tool": "Bash", "matches": "cargo test"},
                        "then": {"tool": "Bash", "matches": "git commit"},
                    },
                }],
            }),
        )
        .await;
        let check = saved["accepted"][0]
            .as_i64()
            .expect("session check admitted");
        let conn = rusqlite::Connection::open(db).unwrap();
        tool_log::record_call(
            &conn,
            "s1",
            Some("crag"),
            "Bash",
            Some("git commit -m x"),
            None,
        )
        .unwrap();
        conn.execute(
            "UPDATE tool_calls SET at = ?1 WHERE session_id = 's1'",
            [crag_core::store::record::utc_iso_seconds_ago(ago.as_secs())],
        )
        .unwrap();
        // A session rule is unproven until a reading of it holds, and this
        // log only breaks it. Trusted here, so its break is a finding.
        conn.execute("UPDATE checks SET trust = 'trusted' WHERE id = ?1", [check])
            .unwrap();
        check
    }

    #[tokio::test]
    async fn the_next_sessions_first_prompt_answers_the_rules_of_the_one_before_once() {
        let dir = scratch("first-prompt");
        let db = dir.join("engine.db");
        let (app, _) = crate::daemon::build_engine(db.clone(), None, false).unwrap();
        // The session before stopped a minute ago: not quiet yet.
        let check = broken_rule(&app, &db, Duration::from_secs(60)).await;

        let first = serde_json::json!({ "session": "s2", "projects": ["crag"] });
        let got = post(&app, "/first-prompt", first.clone()).await;
        assert!(got["ok"].as_bool().unwrap(), "{got}");
        let broken = got["broken"].as_array().unwrap();
        assert_eq!(broken.len(), 1, "{got}");
        assert_eq!(broken[0]["check_id"], check);
        assert_eq!(
            broken[0]["claim"],
            "cargo test runs before every git commit"
        );
        assert!(broken[0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("ran `git commit -m x` at "));
        assert!(broken[0]["source"].as_str().unwrap().starts_with("note #"));

        // The same session's next prompt is not a first prompt, and the
        // session after it is not told what was already told.
        let again = post(&app, "/first-prompt", first).await;
        assert!(again["broken"].as_array().unwrap().is_empty(), "{again}");
        let third = post(
            &app,
            "/first-prompt",
            serde_json::json!({ "session": "s3", "projects": ["crag"] }),
        )
        .await;
        assert!(third["broken"].as_array().unwrap().is_empty(), "{third}");
        assert_eq!(results(&db, check), 1, "one answer per closed session");

        // The session is recorded, and the one it answered is marked.
        let conn = rusqlite::Connection::open(&db).unwrap();
        let project: String = conn
            .query_row(
                "SELECT project FROM session_meta WHERE session_uuid = 's2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(project, "crag");
        let calls: i64 = conn
            .query_row(
                "SELECT calls FROM sessions_answered WHERE session_id = 's1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(calls, 1);
    }

    #[tokio::test]
    async fn a_quiet_session_is_answered_by_the_daemon_and_reported_once_at_the_next_first_prompt()
    {
        let dir = scratch("quiet");
        let db = dir.join("engine.db");
        let (app, engine) = crate::daemon::build_engine(db.clone(), None, false).unwrap();
        let check = broken_rule(&app, &db, QUIET_AFTER + Duration::from_secs(60)).await;
        // One still making calls is not quiet.
        let conn = rusqlite::Connection::open(&db).unwrap();
        tool_log::record_call(
            &conn,
            "busy",
            Some("other"),
            "Bash",
            Some("git commit"),
            None,
        )
        .unwrap();
        drop(conn);

        assert_eq!(answer_quiet_sessions(&engine).unwrap(), 1);
        assert_eq!(results(&db, check), 1, "answered while nobody asked");
        let explained = post(&app, "/recall", serde_json::json!({ "check_id": check })).await;
        assert_eq!(explained["fact"], "violated", "{explained}");
        // Answered once: the mark keeps it from being read again.
        assert_eq!(answer_quiet_sessions(&engine).unwrap(), 0);

        let got = post(
            &app,
            "/first-prompt",
            serde_json::json!({ "session": "s2", "projects": ["crag"] }),
        )
        .await;
        assert_eq!(got["broken"][0]["check_id"], check, "{got}");
        let later = post(
            &app,
            "/first-prompt",
            serde_json::json!({ "session": "s3", "projects": ["crag"] }),
        )
        .await;
        assert!(later["broken"].as_array().unwrap().is_empty(), "{later}");
        assert_eq!(results(&db, check), 1, "reported, never recorded twice");
    }

    #[tokio::test]
    async fn a_moved_head_is_reconciled_and_a_dead_check_retired_on_arrival() {
        let dir = scratch("reconcile");
        let db = dir.join("engine.db");
        let repo = dir.join("widget");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "the tool"]);
        register_project(&db, "widget", &repo);
        let (app, engine) = crate::daemon::build_engine(db.clone(), None, false).unwrap();

        let saved = post(
            &app,
            "/save",
            serde_json::json!({
                "story": "The tool lives in bin/tool.js and calls console.log. Its plan lives in PLAN.md.",
                "project": "widget",
                "checks": [
                    { "claim": "bin/tool.js calls console.log", "kind": "file_contains",
                      "spec": { "path": "bin/tool.js", "pattern": "console.log" } },
                    { "claim": "PLAN.md exists", "kind": "path", "spec": { "path": "PLAN.md" } },
                ],
            }),
        )
        .await;
        let (tool, plan) = (
            saved["accepted"][0].as_i64().unwrap(),
            saved["accepted"][1].as_i64().unwrap(),
        );
        // The plan was named more than a week ago and never written.
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE checks SET created_at = ?1 WHERE id = ?2",
                rusqlite::params![crag_core::store::record::utc_iso_days_ago(9), plan],
            )
            .unwrap();

        // The first arrival has no watermark: it reconciles and records one,
        // and retires the dead check in the same pass.
        let head = |r: &Path| crag_core::head_commit(r).unwrap();
        let retired = reconcile_at(&engine, &repo).unwrap();
        assert_eq!(retired, vec![plan]);
        let lane = crag_core::lane_binding(Some(&repo));
        let store = || Store::open_readonly(&db).unwrap();
        assert_eq!(
            store().watermark(&lane).unwrap().unwrap().commit,
            head(&repo)
        );
        let before = results(&db, tool);

        // Nothing moved: the cheap check stops it.
        reconcile_at(&engine, &repo).unwrap();
        assert_eq!(results(&db, tool), before);

        // The tool goes away in a commit: the next arrival re-reads it.
        std::fs::remove_file(repo.join("bin/tool.js")).unwrap();
        git(&repo, &["commit", "-q", "-am", "drop the tool"]);
        reconcile_at(&engine, &repo.join("bin")).unwrap();
        assert_eq!(results(&db, tool), before + 1);
        assert_eq!(
            store().watermark(&lane).unwrap().unwrap().commit,
            head(&repo)
        );
        let explained = post(&app, "/recall", serde_json::json!({ "check_id": tool })).await;
        assert_eq!(explained["fact"], "changed", "{explained}");
    }

    #[tokio::test]
    async fn a_call_that_says_where_it_stands_sets_off_the_reconcile_beside_it() {
        let dir = scratch("trigger");
        let db = dir.join("engine.db");
        let repo = dir.join("widget");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("README.md"), "hi\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        register_project(&db, "widget", &repo);
        let (app, _) = crate::daemon::build_engine(db.clone(), None, true).unwrap();
        // The checkout's token is minted before the call, so the test and
        // the work beside the call read the same one.
        let lane = crag_core::lane_binding(Some(&repo));
        let req = Request::builder()
            .method("POST")
            .uri("/touch")
            .header("content-type", "application/json")
            .header(crate::daemon::CWD_HEADER, crag_core::paths::slash(&repo))
            .body(Body::from(
                serde_json::json!({ "session_id": "s", "touched": [] }).to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert!(resp.status().is_success());
        let head = crag_core::head_commit(&repo).unwrap();
        // The reconcile runs beside the call; the call does not wait for it.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let mark = Store::open_readonly(&db).unwrap().watermark(&lane).unwrap();
            if mark.is_some_and(|w| w.commit == head) {
                break;
            }
            assert!(Instant::now() < deadline, "no reconcile after the call");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
