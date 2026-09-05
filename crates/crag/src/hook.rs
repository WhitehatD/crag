//! What runs when a harness fires.
//!
//! One entrypoint per moment, shared by every harness. The dialect was stripped
//! off in [`crate::harness`]; from here the loop is the same everywhere.
//!
//! THREE RULES, and the first two are why this can be installed once per
//! machine rather than once per repository:
//!
//! * **Resolve the git root, upstream, from wherever the agent is standing.**
//!   A harness reports a working directory that is often a subdirectory. The
//!   repository is what a project means, so the root is discovered, never
//!   assumed to be the cwd.
//! * **No repository means no project, and no project means silence.** A hook
//!   fires everywhere on the machine, including in directories crag has no
//!   business in. It answers by doing nothing at all — not an error, not a
//!   warning, nothing.
//! * **Never fail the session.** Every path here exits 0 whatever happens. A
//!   memory that breaks the tool it attaches to is worse than no memory.

use crate::harness::{self, Event, Harness, Incoming};
use anyhow::Result;
use crag_core::store::{DeviceRoots, Store};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Everything one hook invocation needs to know about where it is.
pub struct Standing {
    pub root: PathBuf,
    pub project: Option<String>,
    pub session_id: String,
}

/// Where the agent is standing, resolved to a repository.
///
/// `None` when the answer is "nowhere crag knows about" — no working
/// directory, or a directory outside any git repository. crag depends on git:
/// a repository is the only thing that gives a path an identity two machines
/// can agree on, so without one there is no project and nothing to say.
pub fn standing(incoming: &Incoming, store: &Store, roots: &DeviceRoots) -> Option<Standing> {
    let cwd = incoming.cwd.as_deref()?;
    let root = crag_core::identity::git_toplevel(cwd)?;

    // Which project this repository is, by matching its root against the
    // device's known roots. An unregistered repository is still a repository —
    // crag can reconcile it and answer about it — it simply has no slug yet.
    let project = known_projects(store)
        .into_iter()
        .find(|p| roots.resolve(store, p).is_some_and(|r| same_dir(&r, &root)));

    Some(Standing {
        root,
        project,
        session_id: incoming.session_id.clone().unwrap_or_else(|| "unknown".into()),
    })
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    n(a) == n(b)
}

fn known_projects(store: &Store) -> Vec<String> {
    store.projects().unwrap_or_default()
}

/// Read the harness's payload from stdin.
///
/// An empty or unparseable stdin is not an error: it means this invocation has
/// nothing to work from, and the hook goes quiet.
fn read_payload() -> Option<serde_json::Value> {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&raw).ok()
}

/// Run one hook. Always succeeds.
pub fn run(event: Event, harness_name: Option<&str>, db: &Path) -> Result<()> {
    // Whatever goes wrong past this point, the session continues.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Err(e) = try_run(event, harness_name, db) {
            // stderr, never stdout: stdout at these moments IS the context.
            eprintln!("crag hook {}: {e}", event.as_str());
        }
    }));
    Ok(())
}

fn try_run(event: Event, harness_name: Option<&str>, db: &Path) -> Result<()> {
    let Some(payload) = read_payload() else { return Ok(()) };

    // Which harness, from what it sent rather than from what it was told: a
    // fork keeps its parent's payload shape.
    let harness = harness_name
        .and_then(|n| Harness::ALL.into_iter().find(|h| h.name() == n))
        .unwrap_or_else(|| detect_from_payload(&payload));

    let incoming = harness::normalize(harness, &payload);
    let store = Store::open_readonly(db)?;
    let roots = DeviceRoots::load(roots_file(db).as_deref());

    let Some(here) = standing(&incoming, &store, &roots) else {
        // Not in a repository. Nothing to say, and saying so would be noise.
        return Ok(());
    };

    let context = match event {
        Event::SessionStart => session_start(&store, &here)?,
        Event::Prompt => prompt(&store, &here, incoming.prompt.as_deref())?,
        Event::PostTool => {
            post_tool(db, &here, &incoming)?;
            String::new()
        }
        Event::SessionEnd => String::new(),
    };

    let rendered = harness::render_context(harness, event, &context);
    if !rendered.is_empty() {
        println!("{rendered}");
    }
    Ok(())
}

/// Which harness sent this, judged by the shape of the payload.
fn detect_from_payload(v: &serde_json::Value) -> Harness {
    if v.get("workspace_roots").is_some() || v.get("conversation_id").is_some() {
        return Harness::Cursor;
    }
    if v.get("turn_id").is_some() {
        return Harness::Codex;
    }
    Harness::ClaudeCode
}

/// A repository crag is reconciling, and where it sits.
struct Reconciled {
    changed: Vec<String>,
    changeset: crag_core::ChangeSet,
}

/// Every repository this session start has to look at: the one being stood in,
/// plus any repository NESTED inside it that moved.
///
/// A repository inside a repository — a submodule, a vendored checkout, a
/// worktree parked under the tree — is its own repository, with its own root
/// commits and therefore its own name. git says so too, and says it in a way
/// that matters here: the outer repository reports the whole nested one as ONE
/// opaque entry, `vendor/inner/`, and never names the file inside it that
/// changed. So an outer feed alone can never wake a check on an inner file, and
/// the check would stay silent until someone happened to open a session in the
/// inner repository.
///
/// Each nested repository is therefore reconciled AS ITSELF, against its own
/// watermark, with its own anchor. Its checks then match exactly, because
/// `decompose` already gave them the inner repository's anchor when they were
/// authored. Bounded by construction: only a nested repository git reports as
/// having moved is looked at, never a walk of the tree.
fn repos_to_reconcile(store: &Store, here: &Standing) -> Result<Vec<Reconciled>> {
    let mut out = Vec::new();
    let mut queue = vec![(here.root.clone(), here.project.clone())];
    let mut seen: Vec<PathBuf> = Vec::new();

    while let Some((root, project)) = queue.pop() {
        if seen.iter().any(|s| same_dir(s, &root)) {
            continue;
        }
        seen.push(root.clone());

        let lane = crag_core::lane_binding(Some(&root));
        let since = store.watermark(&lane)?.map(|w| w.commit);
        let (changed, head) = crag_core::changed_since(&root, since.as_deref());
        if head.is_none() {
            continue;
        }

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
        out.push(Reconciled { changed, changeset });
    }
    Ok(out)
}

/// What moved since this checkout was last looked at, and which questions might
/// care.
fn session_start(store: &Store, here: &Standing) -> Result<String> {
    let repos = repos_to_reconcile(store, here)?;
    if repos.is_empty() {
        return Ok(String::new());
    }

    let checks = store.live_checks()?;
    let mut selected = Vec::new();
    let mut moved = 0usize;
    for repo in &repos {
        moved += repo.changed.len();
        for check in &checks {
            let check_project = check.spec.project().map(str::to_string);
            let picked = if crag_core::trigger::fingerprint_is_surface(check.kind) {
                check
                    .substrate_fp
                    .as_deref()
                    .map(crag_core::parse_surface)
                    .is_some_and(|s| repo.changeset.selects(&s, check_project.as_deref()))
            } else if check.kind == crag_core::Kind::GitHistory {
                repo.changeset.repo_check_selects(&check.reads)
            } else {
                false
            };
            if picked && !selected.iter().any(|c: &&crag_core::store::Check| c.id == check.id) {
                selected.push(check);
            }
        }
    }

    if selected.is_empty() {
        return Ok(String::new());
    }
    let where_ = if repos.len() > 1 {
        format!("{} repositories", repos.len())
    } else {
        here.project.as_deref().unwrap_or("this repository").to_string()
    };
    let mut out = format!(
        "crag: {moved} file(s) moved in {where_} since this checkout was last looked at; \
         {} question(s) read something that moved.\n",
        selected.len()
    );
    for check in selected.iter().take(12) {
        out.push_str(&format!("  #{} {}\n", check.id, check.label));
    }
    Ok(out)
}

/// What is worth putting in front of the agent, given what it just asked.
fn prompt(store: &Store, here: &Standing, query: Option<&str>) -> Result<String> {
    let Some(query) = query.filter(|q| !q.trim().is_empty()) else { return Ok(String::new()) };
    let conn = rusqlite::Connection::open_with_flags(
        store.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let hits = crag_core::recall(&conn, query, here.project.as_deref(), 3)?;
    if hits.is_empty() {
        return Ok(String::new());
    }
    let mut out = String::from("crag remembers:\n");
    for h in &hits {
        let head: String = h.content.chars().take(240).collect();
        out.push_str(&format!("  [#{}] {head}\n", h.id));
    }
    Ok(out)
}

/// Record what the agent just touched.
///
/// Paths are stored REPO-RELATIVE and forward-slash — git's own spelling, and
/// the same one substrate fingerprints and the change feed use — so an
/// intersection is an exact match rather than a guess, and a working set
/// recorded on Windows means the same thing read on Linux.
fn post_tool(db: &Path, here: &Standing, incoming: &Incoming) -> Result<()> {
    if incoming.touched.is_empty() {
        return Ok(());
    }
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    ensure_working_set(&conn)?;

    let now = crag_core::record::utcnow_iso();
    let tool = incoming.tool.as_deref().unwrap_or("unknown");
    for path in &incoming.touched {
        let Some((_, rel)) = crag_core::decompose(path, Some(&here.root)) else { continue };
        if rel.is_empty() {
            continue;
        }
        conn.execute(
            "INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![here.session_id, here.project, rel, tool, now],
        )?;
    }
    Ok(())
}

/// The working-set table, created on demand.
///
/// The migration file is the canonical schema; this exists so a hook does not
/// depend on a daemon restart having happened first.
pub fn ensure_working_set(conn: &rusqlite::Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS working_set (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
             session_id  TEXT    NOT NULL,
             project     TEXT,
             path        TEXT    NOT NULL,
             tool        TEXT    NOT NULL,
             touched_at  TEXT    NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_working_set_session ON working_set (session_id, touched_at);
         CREATE INDEX IF NOT EXISTS idx_working_set_path ON working_set (project, path);",
    )?;
    Ok(())
}

fn roots_file(db: &Path) -> Option<PathBuf> {
    let f = db.parent()?.join(".project-roots.toml");
    f.exists().then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_spellings_of_one_directory_are_one_directory() {
        // A harness reports whatever the OS handed it. A separator or a
        // trailing slash is not a different repository.
        assert!(same_dir(Path::new(r"D:\repo"), Path::new("D:/repo")));
        assert!(same_dir(Path::new("D:/repo/"), Path::new("D:/repo")));
        assert!(!same_dir(Path::new("D:/repo"), Path::new("D:/other")));
    }

    #[test]
    fn the_working_set_table_can_be_created_twice() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        ensure_working_set(&conn).unwrap();
        ensure_working_set(&conn).unwrap();
        conn.execute(
            "INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES ('s', 'p', 'src/a.rs', 'Edit', '2026-01-01T00:00:00+00:00')",
            [],
        )
        .unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM working_set", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn a_payload_shape_names_its_harness() {
        use serde_json::json;
        assert_eq!(detect_from_payload(&json!({ "workspace_roots": ["/a"] })), Harness::Cursor);
        assert_eq!(detect_from_payload(&json!({ "conversation_id": "c" })), Harness::Cursor);
        assert_eq!(detect_from_payload(&json!({ "turn_id": "t" })), Harness::Codex);
        assert_eq!(detect_from_payload(&json!({ "session_id": "s" })), Harness::ClaudeCode);
    }
}
