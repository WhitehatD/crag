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
//! * **Never fail the session, never fail silently.** Every path here exits 0
//!   whatever happens: a memory that breaks the tool it attaches to is worse
//!   than no memory. But "nothing to say" and "crag is broken" must not look
//!   the same to the model reading stdout, so a hook that could not do its job
//!   prints exactly one line, `crag: <event> hook failed — <reason>`, in the
//!   shape its harness reads, and tallies it in `harness_sightings.errored`.
//!   What is NOT a failure stays silent: a daemon that is not there (the hook
//!   reads and writes the ledger directly, by design), and a directory that is
//!   not a repository.

use crate::harness::{self, Event, Harness, Incoming};
use anyhow::Result;
use crag_core::store::{DeviceRoots, Store};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Preview budget for a note whose type carries no special weight.
const DEFAULT_PREVIEW_CHARS: usize = 400;

/// Preview budget for a process correction (feedback/principle). This is the
/// class where a stub is dangerous — the operative detail (the exact
/// command, the flag, the precise condition) is prose, not a summary line,
/// and is as likely to sit at char 600 as at char 60.
const OPERATIVE_PREVIEW_CHARS: usize = 2000;

/// One repository, and which project it is on this device.
#[derive(Debug, Clone)]
pub struct RepoContext {
    pub root: PathBuf,
    pub project: Option<String>,
}

/// Everything one hook invocation needs to know about where it is.
///
/// Standing in a directory does not put you in A repository. It puts you in a
/// CHAIN of them, and every link is simultaneously true: from
/// `outer/vendor/inner/src` you are inside `inner` AND inside `outer`, and work
/// there is work in both.
///
/// The two questions come apart, and answering them the same way is the
/// mistake:
///
/// * WHICH REPOSITORY DOES THIS PATH BELONG TO — exactly one, the innermost.
///   A path is not an opinion, and a file in a submodule is that submodule's
///   file. That is what the anchor names.
/// * WHERE IS THE AGENT STANDING — the whole chain. Its memory, its
///   reconciliation and its recall span every link, because a fact about the
///   outer repository is just as relevant to someone editing the inner one.
pub struct Standing {
    /// Innermost first, outermost last. Never empty.
    pub chain: Vec<RepoContext>,
    /// The harness's id for this conversation, or [`UNKNOWN_SESSION`] when
    /// the payload carried none.
    pub session_id: String,
}

/// The session id of a payload that carried none. Shared by every such
/// payload on the machine, so nothing is ever recorded or recalled under it.
const UNKNOWN_SESSION: &str = "unknown";

impl Standing {
    /// Whether the harness named this conversation. An unnamed one has no
    /// working set of its own to speak of.
    fn identified(&self) -> bool {
        self.session_id != UNKNOWN_SESSION
    }

    /// The repository a path here belongs to by default: the innermost.
    pub fn root(&self) -> &Path {
        &self.chain[0].root
    }

    /// Every project in the chain, innermost first, deduplicated.
    pub fn projects(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for c in &self.chain {
            if let Some(p) = c.project.as_deref() {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    fn describe(&self) -> String {
        match self.projects().as_slice() {
            [] => "this repository".to_string(),
            [one] => one.to_string(),
            many => many.join(" in "),
        }
    }
}

/// Where the agent is standing, resolved to a chain of repositories.
///
/// `None` when the answer is "nowhere crag knows about" — no working directory,
/// or a directory outside any git repository. crag depends on git: a repository
/// is the only thing that gives a path an identity two machines can agree on,
/// so without one there is no project and nothing to say.
/// The project of the innermost known repository at `cwd`, if any.
pub fn project_at(cwd: &Path, store: &Store, roots: &DeviceRoots) -> Option<String> {
    let incoming = Incoming {
        cwd: Some(cwd.to_path_buf()),
        ..Incoming::default()
    };
    standing(&incoming, store, roots)?
        .chain
        .into_iter()
        .find_map(|c| c.project)
}

pub fn standing(incoming: &Incoming, store: &Store, roots: &DeviceRoots) -> Option<Standing> {
    try_standing(incoming, store, roots).ok().flatten()
}

/// [`standing`], telling "nowhere crag knows about" (`Ok(None)`) apart from a
/// ledger that could not say which projects it knows (`Err`).
fn try_standing(
    incoming: &Incoming,
    store: &Store,
    roots: &DeviceRoots,
) -> Result<Option<Standing>> {
    let Some(cwd) = incoming.cwd.as_deref() else {
        return Ok(None);
    };
    let known = store.projects()?;

    let mut chain: Vec<RepoContext> = Vec::new();
    let Some(mut probe) = crag_core::identity::git_toplevel(cwd) else {
        // cwd is not itself a repository — but may be the parent of several
        // real, registered ones: a workspace directory a multi-project
        // session commonly launches from (a harness whose cwd sits one level
        // above every actual checkout, rather than inside one). Each sibling
        // found this way is a genuine repository with its own root, so it
        // slots into `chain` exactly like a nested one would — reconciliation
        // and path anchoring both keep meaning "a repository", never a
        // directory that merely contains some. A cwd that is neither a
        // repository nor an ancestor of any known project has nothing here,
        // same as always.
        let siblings: Vec<RepoContext> = known
            .iter()
            .filter_map(|p| {
                let root = roots.resolve(store, p)?;
                is_ancestor_of(cwd, &root).then_some(RepoContext {
                    root,
                    project: Some(p.clone()),
                })
            })
            .collect();
        if siblings.is_empty() {
            return Ok(None);
        }
        let session_id = incoming
            .session_id
            .clone()
            .unwrap_or_else(|| UNKNOWN_SESSION.into());
        return Ok(Some(Standing {
            chain: touched_among(store, &session_id, siblings),
            session_id,
        }));
    };
    loop {
        // Which project this repository is, by matching its root — or, for a
        // linked worktree, its main checkout's root — against the device's
        // known roots. An unregistered repository is still a repository —
        // crag reconciles it and answers about it — it simply has no slug yet.
        let project = project_among(&known, store, roots, &probe);
        chain.push(RepoContext {
            root: probe.clone(),
            project,
        });

        // Step outside this repository and ask again. A containing repository
        // is found from the PARENT of the one just recorded, never from the
        // same directory, or git answers with the same repository forever.
        let Some(parent) = probe.parent().map(Path::to_path_buf) else {
            break;
        };
        let Some(outer) = crag_core::identity::git_toplevel(&parent) else {
            break;
        };
        if same_dir(&outer, &probe) || chain.iter().any(|c| same_dir(&c.root, &outer)) {
            break;
        }
        probe = outer;
        // A chain this deep is a filesystem loop, not a project layout.
        if chain.len() >= 8 {
            break;
        }
    }

    Ok(Some(Standing {
        chain,
        session_id: incoming
            .session_id
            .clone()
            .unwrap_or_else(|| UNKNOWN_SESSION.into()),
    }))
}

/// The `siblings` of a workspace directory this conversation is working in:
/// those it touched in the last [`TOUCHED_RECENTLY_SECS`], else all of them.
///
/// A harness reports the directory a session was LAUNCHED from — Codex's
/// `cwd` never follows a `cd` — so a session launched in a workspace that
/// then works in one project would otherwise stand in every project under
/// it, and recall from all of them. Touching a project is the evidence of
/// where the work is; until there is some, the workspace is all there is to
/// go on.
fn touched_among(store: &Store, session_id: &str, siblings: Vec<RepoContext>) -> Vec<RepoContext> {
    if session_id == UNKNOWN_SESSION {
        return siblings;
    }
    let since = crag_core::store::record::utc_iso_seconds_ago(TOUCHED_RECENTLY_SECS);
    let touched = touched_projects(store.conn(), session_id, &since).unwrap_or_default();
    let working: Vec<RepoContext> = siblings
        .iter()
        .filter(|c| c.project.as_ref().is_some_and(|p| touched.contains(p)))
        .cloned()
        .collect();
    if working.is_empty() {
        siblings
    } else {
        working
    }
}

/// Forward-slash, lower-case, no trailing slash — comparable across shells
/// and across Windows' two spellings of the same directory.
fn normalize_path_str(p: &Path) -> String {
    crag_core::paths::slash(p)
        .trim_end_matches('/')
        .to_lowercase()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    normalize_path_str(a) == normalize_path_str(b)
}

/// Whether `descendant` is `ancestor` itself or sits somewhere inside it.
/// String-normalized rather than `Path::strip_prefix`, for the same reason
/// `same_dir` is: a raw component compare fails silently across `\` vs `/`
/// and Windows' case-insensitive filesystem. The boundary check
/// (`starts_with(ancestor + "/")`) exists so `D:/play` does not match
/// `D:/playground` — a prefix of the STRING is not a prefix of the PATH.
fn is_ancestor_of(ancestor: &Path, descendant: &Path) -> bool {
    let a = normalize_path_str(ancestor);
    let d = normalize_path_str(descendant);
    d == a || d.starts_with(&format!("{a}/"))
}

fn known_projects(store: &Store) -> Vec<String> {
    store.projects().unwrap_or_default()
}

/// Which project a repository root is, on this device.
fn project_of(store: &Store, roots: &DeviceRoots, repo: &Path) -> Option<String> {
    project_among(&known_projects(store), store, roots, repo)
}

/// Which of `known` the repository rooted at `repo` is: the project whose
/// root IS `repo`, else — when `repo` is a linked worktree (`git worktree
/// add`) — the project whose root is the checkout it was added from. A
/// worktree is that project's working tree checked out somewhere else, so
/// its files are that project's files.
fn project_among(
    known: &[String],
    store: &Store,
    roots: &DeviceRoots,
    repo: &Path,
) -> Option<String> {
    let rooted_at = |dir: &Path| {
        known
            .iter()
            .find(|p| roots.resolve(store, p).is_some_and(|r| same_dir(&r, dir)))
            .cloned()
    };
    rooted_at(repo).or_else(|| {
        crag_core::identity::main_worktree(repo)
            .filter(|main| !same_dir(main, repo))
            .and_then(|main| rooted_at(&main))
    })
}

/// A harness payload: one JSON object. Anything else — nothing on stdin, text
/// that is not JSON, JSON that is not an object — is a payload crag cannot read.
fn parse_payload(raw: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .filter(serde_json::Value::is_object)
}

/// Where the daemon answers. One machine, one daemon, one port.
const DAEMON_URL: &str = "http://127.0.0.1:8786";

/// Run one hook. Always succeeds.
///
/// `captures` is where a payload crag could not read is written (see
/// [`capture_unknown`]); `None` writes nothing.
pub fn run(
    event: Event,
    harness_name: Option<&str>,
    db: &Path,
    roots: Option<PathBuf>,
    captures: Option<&Path>,
) -> Result<()> {
    let mut raw = String::new();
    // Stdin that is not UTF-8 reads as nothing, which `try_run` reports as a
    // payload it could not read.
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        raw.clear();
    }
    let out = guarded(event, harness_name, db, |attempt| {
        try_run(&raw, attempt, event, db, roots, captures, DAEMON_URL)
    });
    if !out.is_empty() {
        use std::io::Write;
        // A closed stdout is the harness's business; the exit stays 0.
        let _ = writeln!(std::io::stdout(), "{out}");
    }
    Ok(())
}

/// What one hook run has established so far, for the failure line if it does
/// not finish: which harness to render it for, and whether this run's
/// sighting is already tallied.
struct Attempt {
    harness: std::cell::Cell<Option<Harness>>,
    sighted: std::cell::Cell<bool>,
}

/// Run `body` and return what the hook prints: `body`'s rendered output, or —
/// when it returns an error or panics — the one failure line, rendered for
/// the harness and tallied in `harness_sightings.errored`.
fn guarded(
    event: Event,
    harness_name: Option<&str>,
    db: &Path,
    body: impl FnOnce(&Attempt) -> Result<String>,
) -> String {
    let attempt = Attempt {
        harness: std::cell::Cell::new(harness_name.and_then(Harness::parse)),
        sighted: std::cell::Cell::new(false),
    };
    let reason = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(&attempt))) {
        Ok(Ok(out)) => return out,
        Ok(Err(e)) => failure_reason(&e),
        Err(_) => "panicked".to_string(),
    };
    // A payload never read names no harness; the fallback dialect is the one
    // a payload with no distinguishing field is read as.
    let harness = attempt
        .harness
        .get()
        .unwrap_or_else(|| harness::detect_from_payload(&serde_json::Value::Null));
    let _ = record_failure(db, harness, event, !attempt.sighted.get());
    harness::render_context(harness, event, &failure_line(event, &reason))
}

/// `crag: <event> hook failed — <reason>`, on one line.
fn failure_line(event: Event, reason: &str) -> String {
    format!("crag: {} hook failed — {reason}", event.as_str())
}

/// A failure whose words are already the reason the line gives.
#[derive(Debug)]
struct Failed(String);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

/// The longest reason a failure line carries.
const REASON_MAX_CHARS: usize = 160;

/// One short clause naming why a hook failed: a [`Failed`] verbatim, a busy or
/// locked SQLite as `ledger locked`, any other error as `ledger error: <msg>`
/// — everything a hook does besides asking the daemon is reading or writing
/// the ledger. Flattened to one line and capped at [`REASON_MAX_CHARS`].
fn failure_reason(e: &anyhow::Error) -> String {
    let reason = if let Some(f) = e.chain().find_map(|c| c.downcast_ref::<Failed>()) {
        f.0.clone()
    } else if let Some(sql) = e.chain().find_map(|c| c.downcast_ref::<rusqlite::Error>()) {
        match sql.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                "ledger locked".to_string()
            }
            _ => format!("ledger error: {sql}"),
        }
    } else {
        format!("ledger error: {e:#}")
    };
    let one_line = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    one_line.chars().take(REASON_MAX_CHARS).collect()
}

fn try_run(
    raw: &str,
    attempt: &Attempt,
    event: Event,
    db: &Path,
    roots_override: Option<PathBuf>,
    captures: Option<&Path>,
    daemon_url: &str,
) -> Result<String> {
    let Some(payload) = parse_payload(raw) else {
        return Err(Failed("payload not understood".into()).into());
    };

    // Which harness, from what it sent rather than from what it was told: a
    // fork keeps its parent's payload shape.
    let harness = attempt
        .harness
        .get()
        .unwrap_or_else(|| harness::detect_from_payload(&payload));
    attempt.harness.set(Some(harness));

    let incoming = harness::normalize(harness, &payload);
    // A hook is the first thing that runs on a machine crag was just attached
    // to, and a read-only open of a file that does not exist yet fails. Bring
    // the ledger into existence here so no hook depends on a daemon or an
    // `init` having gone first: attaching is enough.
    bootstrap(db)?;

    // Leave a mark BEFORE anything can decline to continue. An event that
    // fires outside a repository still proves the harness dispatched it, and
    // that proof is the difference between "crag is quiet because there is
    // nothing to say" and "crag is quiet because it is no longer being called".
    // Bookkeeping: a tally that cannot be written does not fail the hook.
    attempt
        .sighted
        .set(record_sighting(db, harness, event, &incoming).is_ok());
    // A tool call crag could not read is kept whole, so the next unknown
    // payload shape is captured rather than guessed at. A call that named its
    // tool and simply carried nothing to log is not an unknown shape.
    if event == Event::PostTool && !understood(event, &incoming) {
        if let Some(dir) = captures {
            let _ = capture_unknown(dir, harness, event, &payload);
        }
    }

    let store = Store::open_readonly(db)?;
    let roots = DeviceRoots::load(roots_override.or_else(|| roots_file(db)).as_deref());

    let Some(here) = try_standing(&incoming, &store, &roots)? else {
        // Not in a repository. Nothing to say, and saying so would be noise.
        return Ok(String::new());
    };

    let caller = caller_of(harness, &incoming);
    let context = match event {
        Event::SessionStart => {
            let linked = link_resumed(db, &here, harness, &incoming);
            let out = session_start(db, &store, &here, &caller, incoming.session_id.is_some())?;
            linked?;
            out
        }
        Event::Prompt => prompt(
            &store,
            &here,
            &caller,
            incoming.prompt.as_deref(),
            daemon_url,
        )?,
        Event::PostTool => {
            post_tool(db, &store, &roots, &here, &incoming, daemon_url)?;
            String::new()
        }
        Event::SessionEnd => {
            if incoming.session_id.is_some() {
                session_end(db, &store, &here, &caller, harness, daemon_url)?;
            }
            String::new()
        }
    };

    Ok(harness::render_context(harness, event, &context))
}

/// How one request to the daemon ended.
enum Asked<T> {
    /// It answered `ok`.
    Answered(T),
    /// Nothing answered: the connection was refused, the name did not
    /// resolve, or the daemon there does not know the route (404/405, a
    /// daemon older than the route). The hook does the work itself.
    Unreachable,
    /// The daemon was reached and the request failed: an error status, an
    /// `ok: false` reply, a reply that is not JSON, or a timeout once
    /// connected. The reason, for the failure line.
    Failed(String),
}

impl<T> Asked<T> {
    /// The answer, `None` for an absent daemon, an error for a failed one.
    fn answered(self) -> Result<Option<T>> {
        match self {
            Asked::Answered(v) => Ok(Some(v)),
            Asked::Unreachable => Ok(None),
            Asked::Failed(why) => Err(Failed(why).into()),
        }
    }
}

/// Send `body` as JSON and read the reply as an `ok` JSON object.
fn ask_daemon(req: ureq::Request, body: &impl serde::Serialize) -> Asked<serde_json::Value> {
    let refused = |v: &serde_json::Value| {
        let why = v["error"].as_str().unwrap_or("no reason given");
        Asked::Failed(format!("daemon refused: {why}"))
    };
    match req.send_json(body) {
        Ok(resp) => match resp.into_json::<serde_json::Value>() {
            Ok(v) if v["ok"].as_bool().unwrap_or(false) => Asked::Answered(v),
            Ok(v) => refused(&v),
            Err(_) => Asked::Failed("daemon reply not understood".into()),
        },
        Err(ureq::Error::Status(404 | 405, _)) => Asked::Unreachable,
        Err(ureq::Error::Status(code, resp)) => match resp.into_json::<serde_json::Value>() {
            Ok(v) if v["error"].is_string() => refused(&v),
            _ => Asked::Failed(format!("daemon answered {code}")),
        },
        Err(ureq::Error::Transport(t)) => match t.kind() {
            ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns => Asked::Unreachable,
            kind => Asked::Failed(format!("daemon request failed: {kind}")),
        },
    }
}

/// A repository crag is reconciling, and where it sits.
struct Reconciled {
    root: PathBuf,
    lane: String,
    /// HEAD at the moment this repository was scanned — the value that
    /// becomes the new watermark once every selected check has been asked.
    head: String,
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
    // Every repository the agent is standing in — innermost through outermost —
    // and then, from each, any repository nested inside it that moved. Both
    // directions, because containment is a relationship and not a ranking: a
    // fact about the outer repository matters to someone editing the inner one,
    // and the reverse.
    let mut queue: Vec<(PathBuf, Option<String>)> = here
        .chain
        .iter()
        .map(|c| (c.root.clone(), c.project.clone()))
        .collect();
    let mut seen: Vec<PathBuf> = Vec::new();

    while let Some((root, project)) = queue.pop() {
        if seen.iter().any(|s| same_dir(s, &root)) {
            continue;
        }
        seen.push(root.clone());

        let lane = crag_core::lane_binding(Some(&root));
        let since = store.watermark(&lane)?.map(|w| w.commit);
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
        out.push(Reconciled {
            root,
            lane,
            head,
            changed,
            changeset,
        });
    }
    Ok(out)
}

/// What moved since this checkout was last looked at, which questions might
/// care, and how the previous session kept its rules — then, last, the
/// housekeeping the agent owes ([`housekeeping`]).
fn session_start(
    db: &Path,
    store: &Store,
    here: &Standing,
    caller: &crag_core::Session,
    identified: bool,
) -> Result<String> {
    // THE-LOOP §4: every `session` check is answered at the next session's
    // start. Only a session that knows its own id can say which session is
    // the previous one.
    let projects: Vec<String> = here.projects().into_iter().map(str::to_string).collect();
    let session = (identified && !projects.is_empty()).then(|| SessionAsk {
        id: here.session_id.clone(),
        projects,
        ended: false,
    });
    let mut out = reconcile_digest(store, here, caller, session.as_ref())?;
    out.push_str(&housekeeping(db, store, here)?);
    Ok(out)
}

/// The most lines a session start's housekeeping list prints.
const HOUSEKEEPING_AT_START: usize = 5;

/// The heading the housekeeping list is printed under.
const HOUSEKEEPING: &str = "crag housekeeping (not your task):";

/// What the agent owes this session's projects, as ONE list printed after
/// everything else a session start says: the questions owed an answer
/// ([`questions`]) first, then the checks to prove or kill ([`sweep_lines`]),
/// no check twice, at most [`HOUSEKEEPING_AT_START`] lines in all, each with
/// its ways out:
///
/// ```text
/// crag housekeeping (not your task):
///   unanswered: <claim> — answer with report(<id>, reply, holds) or retire(<id>)
///   due: <claim> — <why> · answer with report(<id>, reply, holds) or retire(<id>)
///   unproven: <claim> — <found> · fix the check (save source_id=<sid>, replaces=<id>) or retire(<id>)
/// ```
///
/// Empty when nothing is owed.
fn housekeeping(db: &Path, store: &Store, here: &Standing) -> Result<String> {
    let mut listed: Vec<(i64, String)> = questions(store, here)?;
    listed.truncate(HOUSEKEEPING_AT_START);
    let already: Vec<i64> = listed.iter().map(|(id, _)| *id).collect();
    let room = HOUSEKEEPING_AT_START - listed.len();
    listed.extend(sweep_lines(db, store, here, &already, room)?);
    if listed.is_empty() {
        return Ok(String::new());
    }
    let mut out = format!("{HOUSEKEEPING}\n");
    for (_, line) in listed {
        out.push_str(&format!("  {line}\n"));
    }
    Ok(out)
}

/// Days a check listed by a session start's sweep is not listed again.
const SWEEP_QUIET_DAYS: u64 = 7;

/// The checks of the projects being stood in that need proving or killing
/// ([`Store::sweep`]) — the ones a recall rarely delivers otherwise — oldest
/// first, at most `room`, none listed by a session start in the last
/// [`SWEEP_QUIET_DAYS`] days and none `already` listed, each as its
/// [`owed_line`] with its check id. Each one returned is stamped in
/// `sweep_shown`, so the next ones come next time.
fn sweep_lines(
    db: &Path,
    store: &Store,
    here: &Standing,
    already: &[i64],
    room: usize,
) -> Result<Vec<(i64, String)>> {
    if room == 0 {
        return Ok(Vec::new());
    }
    let all = store.sweep(&here.projects())?;
    let quiet_since = crag_core::store::record::utc_iso_days_ago(SWEEP_QUIET_DAYS);
    let listed: Vec<(i64, String)> = all
        .iter()
        .filter(|s| !already.contains(&s.delivery.check.id))
        .filter(|s| s.shown_at.as_deref().is_none_or(|at| *at < *quiet_since))
        .filter_map(|s| {
            let c = &s.delivery.check;
            let found = s.delivery.latest.as_ref().and_then(|l| l.found.as_deref());
            let line = owed_line(
                s.delivery.word(),
                c.source_id,
                c.id,
                &c.asks,
                found,
                c.command(),
            )?;
            Some((c.id, line))
        })
        .take(room)
        .collect();
    if listed.is_empty() {
        return Ok(listed);
    }
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let now = crag_core::store::record::utcnow_iso();
    for (id, _) in &listed {
        conn.execute(
            "INSERT INTO sweep_shown (check_id, shown_at) VALUES (?1, ?2)
             ON CONFLICT(check_id) DO UPDATE SET shown_at = excluded.shown_at",
            rusqlite::params![id, now],
        )?;
    }
    Ok(listed)
}

/// The session a reconcile answers `session` checks for.
struct SessionAsk {
    id: String,
    projects: Vec<String>,
    /// `false` at a start: `id` is the session starting and the one before
    /// it is evaluated. `true` at an end: `id` is the session that ended and
    /// is evaluated itself.
    ended: bool,
}

/// What a session's end does: leave its mark in `session_meta`, and have the
/// daemon answer this session's `session` checks now, from a log that is
/// complete, instead of waiting for the next session to start. The daemon
/// records the verdicts and writes them into their instruction files; the
/// next start delivers them. Prints nothing on success, and `Ok(None)` when no
/// daemon is there to ask, which leaves the answer to the next start. An
/// error when the mark could not be written or the daemon was reached and
/// failed — the mark's error first, once the daemon has still been asked.
fn session_end(
    db: &Path,
    store: &Store,
    here: &Standing,
    caller: &crag_core::Session,
    harness: Harness,
    daemon_url: &str,
) -> Result<Option<ReconcileReply>> {
    let marked = mark_session_ended(db, here, harness);
    let asked = (|| {
        let projects: Vec<String> = here.projects().into_iter().map(str::to_string).collect();
        if projects.is_empty() {
            return Ok(None);
        }
        // Nothing to answer means nothing to ask: the daemon is not woken for
        // a project that has no rule about what its sessions do.
        if !store
            .live_checks()?
            .iter()
            .any(|c| c.kind == crag_core::Kind::Session)
        {
            return Ok(None);
        }
        let ask = SessionAsk {
            id: here.session_id.clone(),
            projects,
            ended: true,
        };
        reconcile_via_daemon(daemon_url, &[], caller, Some(&ask)).answered()
    })();
    marked?;
    asked
}

/// Record in `session_meta` that this session was last seen now, at its end.
///
/// One row per session, keyed by the harness's session id and the innermost
/// project stood in; the row is created here if nothing created it earlier,
/// with its start taken from the session's first logged call. The table has
/// no "ended" column and this adds none: `last_seen_at` set at the end IS
/// the mark, and `source` names the harness that reported it.
fn mark_session_ended(db: &Path, here: &Standing, harness: Harness) -> Result<()> {
    let Some(project) = here.projects().first().copied() else {
        return Ok(());
    };
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let now = crag_core::store::record::utcnow_iso();
    let started: String = conn
        .query_row(
            "SELECT MIN(at) FROM tool_calls WHERE session_id = ?1",
            [&here.session_id],
            |r| r.get::<_, Option<String>>(0),
        )?
        .unwrap_or_else(|| now.clone());
    conn.execute(
        "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at, source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(session_uuid) DO UPDATE SET last_seen_at = excluded.last_seen_at",
        rusqlite::params![
            here.session_id,
            project,
            normalize_path_str(here.root()),
            started,
            now,
            harness.name(),
        ],
    )?;
    Ok(())
}

/// How soon after one session of a harness ends a `resume` start is taken to
/// continue it.
const RESUME_WINDOW_SECS: u64 = 30;

/// At a session start whose source is `resume`, record this session id as a
/// continuation of the session the same harness ended, in the same project,
/// in the last [`RESUME_WINDOW_SECS`] — so every reader of "this session"
/// ([`crag_core::read::tool_log::conversation`]) sees both ids as one.
///
/// Measured on Claude Code (2026-10-01): a process that started as one id
/// and resumed another conversation fired SessionEnd under the id it started
/// with, then 131 ms later SessionStart (`source: resume`) under the resumed
/// conversation's id; later hooks carried the resumed id while the harness's
/// own session directory kept the first. The ended session is found by its
/// `session_meta` row, or — when that end's own hook has not written it yet —
/// by the harness tally's last session-end sighting from this repository.
/// Nothing is linked when neither is that recent.
///
/// Writes `session_meta` directly, as [`mark_session_ended`] does; the row's
/// end mark (`last_seen_at`) is still set by the session's own end.
fn link_resumed(db: &Path, here: &Standing, harness: Harness, incoming: &Incoming) -> Result<()> {
    if incoming.start_source.as_deref() != Some("resume") {
        return Ok(());
    }
    let Some(id) = incoming.session_id.as_deref() else {
        return Ok(());
    };
    let Some(project) = here.projects().first().map(|p| p.to_string()) else {
        return Ok(());
    };
    use rusqlite::OptionalExtension;
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    let since = crag_core::store::record::utc_iso_seconds_ago(RESUME_WINDOW_SECS);
    let ended: Option<String> = conn
        .query_row(
            "SELECT session_uuid FROM session_meta
              WHERE source = ?1 AND project = ?2 AND session_uuid != ?3
                AND last_seen_at >= ?4
              ORDER BY last_seen_at DESC LIMIT 1",
            rusqlite::params![harness.name(), project, id, since],
            |r| r.get(0),
        )
        .optional()?;
    let ended = match ended {
        Some(e) => Some(e),
        None => conn
            .query_row(
                "SELECT last_session, last_cwd FROM harness_sightings
                  WHERE harness = ?1 AND event = ?2 AND last_seen_at >= ?3
                    AND last_session IS NOT NULL AND last_session != ?4",
                rusqlite::params![harness.name(), Event::SessionEnd.as_str(), since, id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()?
            .filter(|(_, cwd)| {
                cwd.as_deref()
                    .is_some_and(|c| is_ancestor_of(here.root(), Path::new(c)))
            })
            .map(|(s, _)| s),
    };
    let Some(ended) = ended else {
        return Ok(());
    };
    let now = crag_core::store::record::utcnow_iso();
    conn.execute(
        "INSERT INTO session_meta
             (session_uuid, project, cwd, started_at, last_seen_at, source, continues)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)
         ON CONFLICT(session_uuid) DO UPDATE SET continues = excluded.continues",
        rusqlite::params![
            id,
            project,
            normalize_path_str(here.root()),
            now,
            harness.name(),
            ended,
        ],
    )?;
    Ok(())
}

/// The daemon-driven half of session start: what moved and what was
/// re-asked, and the previous session's rules answered.
fn reconcile_digest(
    store: &Store,
    here: &Standing,
    caller: &crag_core::Session,
    session: Option<&SessionAsk>,
) -> Result<String> {
    let checks = store.live_checks()?;
    // No `session` check anywhere: nothing for the daemon to answer.
    let session = session.filter(|_| checks.iter().any(|c| c.kind == crag_core::Kind::Session));
    let repos = repos_to_reconcile(store, here)?;
    if repos.is_empty() && session.is_none() {
        return Ok(String::new());
    }

    // Grouped BY REPO, because the ask and the watermark advance are a unit
    // per repository: a repo whose checks were not all asked must not have
    // its watermark moved, or the file that caused a check to error would
    // stop being reported ever again.
    let mut request = Vec::new();
    let mut labels: HashMap<i64, String> = HashMap::new();
    let mut moved = 0usize;
    for repo in &repos {
        moved += repo.changed.len();
        let mut ids = Vec::new();
        for check in &checks {
            let check_project = check.spec.project().map(str::to_string);
            let picked = if crag_core::identity::trigger::fingerprint_is_surface(check.kind) {
                check
                    .substrate_fp
                    .as_deref()
                    .map(crag_core::parse_surface)
                    .is_some_and(|s| repo.changeset.selects(&s, check_project.as_deref()))
            } else if check.kind == crag_core::Kind::GitHistory {
                repo.changeset.repo_check_selects(&check.reads())
            } else {
                false
            };
            if picked {
                ids.push(check.id);
                labels
                    .entry(check.id)
                    .or_insert_with(|| check.label.clone());
            }
        }
        if !ids.is_empty() {
            request.push((repo, ids));
        }
    }

    if request.is_empty() && session.is_none() {
        return Ok(String::new());
    }
    let total_selected: usize = request.iter().map(|(_, ids)| ids.len()).sum();
    let where_ = if repos.len() > 1 {
        format!("{} repositories", repos.len())
    } else {
        here.describe()
    };

    // `None` is a daemon that is not there; a daemon reached that failed is
    // the hook's failure.
    let reply = reconcile_via_daemon(DAEMON_URL, &request, caller, session).answered()?;
    let broken = reply
        .as_ref()
        .map(|r| broken_rules_digest(&r.broken))
        .unwrap_or_default();
    if request.is_empty() {
        return Ok(broken);
    }
    // A reading that moved and still holds is crag working, not news; one
    // of a check crag never saw hold is not a finding (THE-LOOP §3) — it is
    // listed to prove or kill instead.
    let news = reply.map(|r| {
        r.news
            .into_iter()
            .filter(|n| NEWS.contains(&n.verdict.as_str()))
            .collect::<Vec<_>>()
    });
    let digest = match news {
        Some(news) if news.is_empty() => {
            // Everything asked came back holding, or `same` or `first` — the
            // ordinary case, and worth exactly one quiet line: the watermark
            // moved, nothing needs the agent's eye.
            Ok(format!(
                "crag: {moved} file(s) moved in {where_}; {total_selected} question(s) \
                 re-checked, all consistent.\n"
            ))
        }
        Some(news) => {
            let mut out = format!(
                "crag: {moved} file(s) moved in {where_}; {} of {total_selected} question(s) \
                 changed answer.\n",
                news.len()
            );
            for n in news.iter().take(12) {
                let evidence = Evidence {
                    found: n.found.as_deref(),
                    since: None,
                    cause: None,
                };
                out.push_str(&format!(
                    "  {}\n",
                    check_line(&n.verdict, &n.claim, &evidence)
                ));
            }
            Ok(out)
        }
        None => {
            // The daemon is down. Say what moved, name what is outstanding,
            // and do NOT pretend the watermark advanced — it did not, so the
            // very next session-start with a daemon up will ask exactly this
            // again rather than skipping the gap silently.
            let mut out = format!(
                "crag: {moved} file(s) moved in {where_}; {total_selected} question(s) read \
                 something that moved (daemon down — NOT re-checked, watermark not advanced):\n"
            );
            for (id, label) in labels.iter().take(12) {
                out.push_str(&format!("  #{id} {label}\n"));
            }
            Ok::<_, anyhow::Error>(out)
        }
    }?;
    Ok(digest + &broken)
}

/// The previous session's broken rules, as the daemon reported them. The
/// daemon reports only trusted checks: an unproven one is never a finding
/// (THE-LOOP §3).
fn broken_rules_digest(broken: &[(i64, String, String)]) -> String {
    if broken.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "crag: the previous session broke {} rule(s):\n",
        broken.len()
    );
    for (_, claim, reason) in broken.iter().take(12) {
        let evidence = Evidence {
            found: Some(reason.as_str()).filter(|r| !r.is_empty()),
            since: None,
            cause: None,
        };
        out.push_str(&format!("  {}\n", check_line("violated", claim, &evidence)));
    }
    out
}

/// Questions in this session's projects that only the agent can answer and
/// that are owed an answer now: never answered, or answered before and due
/// again because what they read changed or their cadence elapsed.
///
/// Delivered at session start, in its housekeeping list ([`housekeeping`]),
/// and never per prompt (THE-LOOP §4), at most [`QUESTIONS_AT_START`] of
/// them, each with its ways out. Only a question hanging off a note of a
/// project the agent is standing in is delivered. Never-answered questions
/// come first, oldest first. Each line comes with its check id, so the sweep
/// after it does not list the same check twice.
fn questions(store: &Store, here: &Standing) -> Result<Vec<(i64, String)>> {
    let projects = here.projects();
    let now = std::time::SystemTime::now();
    let mut never: Vec<(i64, String, Option<String>)> = Vec::new();
    let mut owed: Vec<(i64, String, String, Option<String>)> = Vec::new();
    for check in store.live_checks()? {
        if check.kind.is_readable() {
            continue;
        }
        // A judged check carries no project in its spec; it is scoped by the
        // note it hangs off.
        let note_project: Option<String> = crag_core::source::head(store.conn(), check.source_id)
            .ok()
            .flatten()
            .and_then(|s| s.project);
        if !note_project
            .as_deref()
            .is_some_and(|p| projects.contains(&p))
        {
            continue;
        }
        let command = check.command().map(str::to_string);
        let Some(answered_at) = store.latest_answer_at(check.id)? else {
            never.push((check.id, check.asks.clone(), command));
            continue;
        };
        let age_days = parse_iso(&answered_at)
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs() / 86_400);
        let root = note_project.as_deref().and_then(|p| {
            here.chain
                .iter()
                .find(|c| c.project.as_deref() == Some(p))
                .map(|c| c.root.clone())
        });
        let target_changed =
            root.is_some_and(|r| reads_changed_since(&r, &check.reads(), &answered_at));
        if let Some(why) = due(&check.spec, age_days, target_changed) {
            owed.push((check.id, check.asks.clone(), why, command));
        }
    }

    never.sort_by_key(|(id, _, _)| *id);
    let lines = never
        .iter()
        .map(|(id, claim, command)| (*id, unanswered_line(*id, claim, command.as_deref())))
        .chain(owed.iter().map(|(id, claim, why, command)| {
            (
                *id,
                format!(
                    "due: {claim} — {why} · {}",
                    answer_exits(*id, command.as_deref())
                ),
            )
        }));
    Ok(lines.take(QUESTIONS_AT_START).collect())
}

/// [`questions`], one line each.
#[cfg(test)]
fn questions_digest(store: &Store, here: &Standing) -> Result<String> {
    Ok(questions(store, here)?
        .into_iter()
        .map(|(_, l)| format!("{l}\n"))
        .collect())
}

/// How many questions a session start delivers.
const QUESTIONS_AT_START: usize = 3;

/// Days after its last answer that an agent-answered question is asked
/// again, when its spec names no `every_days`.
const DEFAULT_EVERY_DAYS: u64 = 7;

/// Why an answered question is due again, or `None` when it is not:
/// something it reads changed since the answer, or the answer is at least
/// `every_days` (default [`DEFAULT_EVERY_DAYS`]) whole days old. `age_days`
/// is `None` when the answer's date does not parse — never due on age then.
fn due(
    spec: &crag_core::spec::Spec,
    age_days: Option<u64>,
    target_changed: bool,
) -> Option<String> {
    if target_changed {
        return Some("what it reads changed since the last answer".into());
    }
    let every = spec
        .0
        .get("every_days")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(DEFAULT_EVERY_DAYS);
    let days = age_days?;
    (days >= every).then(|| format!("last answered {days} days ago"))
}

/// Whether any declared read under `root` has a commit after `since`, or an
/// uncommitted change. Reads that are not repository paths are ignored.
fn reads_changed_since(root: &Path, reads: &[String], since: &str) -> bool {
    let paths: Vec<&str> = reads
        .iter()
        .map(String::as_str)
        .filter(|r| !r.contains("://") && !r.starts_with("project:") && !r.is_empty())
        .collect();
    if paths.is_empty() {
        return false;
    }
    let git =
        |args: &[&str]| crag_core::read::git::stdout(args, root).is_some_and(|o| !o.is_empty());
    let since_arg = format!("--since={since}");
    let mut log = vec!["log", "-1", "--format=%H", since_arg.as_str(), "--"];
    log.extend(&paths);
    let mut status = vec!["status", "--porcelain", "--"];
    status.extend(&paths);
    git(&log) || git(&status)
}

/// An ISO-8601 UTC timestamp as crag writes them (`2026-09-22T21:33:28…`).
fn parse_iso(s: &str) -> Option<std::time::SystemTime> {
    let date = s.get(0..10)?;
    let time = s.get(11..19)?;
    let mut d = date.split('-').map(|p| p.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.split(':').map(|p| p.parse::<i64>());
    let (hh, mm, ss) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss;
    u64::try_from(secs)
        .ok()
        .map(|s| std::time::UNIX_EPOCH + std::time::Duration::from_secs(s))
}

/// One git-selected check whose reading moved, as `/reconcile` reported it.
struct News {
    verdict: String,
    claim: String,
    found: Option<String>,
}

/// What `/reconcile` answered.
struct ReconcileReply {
    /// Git-selected checks whose reading moved.
    news: Vec<News>,
    /// Trusted `session` checks the previous session broke:
    /// `(check_id, claim, reason)`.
    broken: Vec<(i64, String, String)>,
}

/// Ask the daemon to reconcile. A daemon that is not there is
/// [`Asked::Unreachable`], and the session starts with what moved named as
/// not re-checked; one that was reached and failed is [`Asked::Failed`].
fn reconcile_via_daemon(
    daemon_url: &str,
    request: &[(&Reconciled, Vec<i64>)],
    caller: &crag_core::Session,
    session: Option<&SessionAsk>,
) -> Asked<ReconcileReply> {
    let repos: Vec<serde_json::Value> = request
        .iter()
        .map(|(repo, ids)| {
            serde_json::json!({
                "lane": repo.lane,
                "repo_path": crag_core::paths::slash(&repo.root),
                "head": repo.head,
                "check_ids": ids,
            })
        })
        .collect();
    let req = declared(ureq::post(&format!("{daemon_url}/reconcile")), caller)
        // Reconciling can ask a real filesystem or git each check touches;
        // give it room, but a session must still start within a human's
        // patience even if the daemon is thrashing.
        .timeout(std::time::Duration::from_secs(10));
    let v = match ask_daemon(
        req,
        &serde_json::json!({
            "repos": repos,
            "session": session.map(|s| {
                serde_json::json!({ "id": s.id, "projects": s.projects, "ended": s.ended })
            }),
        }),
    ) {
        Asked::Answered(v) => v,
        Asked::Unreachable => return Asked::Unreachable,
        Asked::Failed(why) => return Asked::Failed(why),
    };
    let Some(news) = v["news"].as_array() else {
        return Asked::Failed("daemon reply not understood".into());
    };
    Asked::Answered(ReconcileReply {
        news: news
            .iter()
            .filter_map(|n| {
                Some(News {
                    verdict: n["verdict"].as_str()?.to_string(),
                    claim: n["claim"].as_str().unwrap_or_default().to_string(),
                    found: n["found"].as_str().map(str::to_string),
                })
            })
            .collect(),
        broken: v["broken"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| {
                Some((
                    n["check_id"].as_i64()?,
                    n["claim"].as_str().or(n["label"].as_str())?.to_string(),
                    n["reason"].as_str().unwrap_or_default().to_string(),
                ))
            })
            .collect(),
    })
}

/// `[<project>/#<id>]`, or `[#<id>]` for a note of no project.
fn note_tag(id: i64, project: Option<&str>) -> String {
    let scope = project.map(|p| format!("{p}/")).unwrap_or_default();
    format!("[{scope}#{id}]")
}

/// A delivered note's story as the "crag remembers" block prints it.
///
/// A cut preview is where the failure lives: the elided region is
/// disproportionately likely to hold the operative instruction of a process
/// note, and a bare cutoff gives no signal that anything was cut. So the
/// excerpt ends at a sentence boundary ([`excerpt`]), process corrections
/// (feedback / principle) get a wider budget, and every cut says so and
/// names the call that returns the whole note.
fn preview(project: Option<&str>, note_type: &str, content: &str) -> String {
    let budget = match note_type {
        "feedback" | "principle" => OPERATIVE_PREVIEW_CHARS,
        _ => DEFAULT_PREVIEW_CHARS,
    };
    let head = excerpt(content, budget);
    let mut line = head.to_string();
    if head.len() < content.trim_end().len() {
        let total = content.chars().count();
        let query = pointer_words(content);
        let project = project
            .map(|p| format!(", project=\"{p}\""))
            .unwrap_or_default();
        line.push_str(&format!(
            " [cut — {total} chars; read the rest before acting on it: \
             recall(query=\"{query}\"{project})]"
        ));
    }
    line
}

/// `content` whole when it fits in `budget` chars, else cut at the last
/// sentence boundary — `. `, `! `, `? ` (the mark kept) or a newline — that
/// ends within the budget; with none, at the last whitespace; with no
/// whitespace either, at the budget. Never mid-word unless a single word is
/// longer than the budget.
fn excerpt(content: &str, budget: usize) -> &str {
    let content = content.trim_end();
    let end = content
        .char_indices()
        .nth(budget)
        .map_or(content.len(), |(i, _)| i);
    if end == content.len() {
        return content;
    }
    let window = &content[..end];
    // A mark is a boundary when whitespace follows it, and that whitespace
    // may be the first char past the window.
    let next = content[end..].chars().next();
    let mut cut = None;
    for (i, c) in window.char_indices() {
        let after = window[i + c.len_utf8()..].chars().next().or(next);
        match c {
            '\n' => cut = Some(i),
            '.' | '!' | '?' if after.is_some_and(char::is_whitespace) => {
                cut = Some(i + c.len_utf8())
            }
            _ => {}
        }
    }
    let cut = cut
        .filter(|&i| i > 0)
        .or_else(|| window.rfind(char::is_whitespace).filter(|&i| i > 0))
        .unwrap_or(end);
    content[..cut].trim_end()
}

/// The first five significant words of a note, as a query that recalls it:
/// stopwords and one-letter words dropped ([`crag_core::recall::query_terms`]).
fn pointer_words(content: &str) -> String {
    crag_core::recall::query_terms(content)
        .into_iter()
        .take(5)
        .collect::<Vec<_>>()
        .join(" ")
}

fn prompt(
    store: &Store,
    here: &Standing,
    caller: &crag_core::Session,
    query: Option<&str>,
    daemon_url: &str,
) -> Result<String> {
    let Some(query) = query.filter(|q| !q.trim().is_empty()) else {
        return Ok(String::new());
    };
    let conn = rusqlite::Connection::open_with_flags(
        store.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    // Recall spans the WHOLE chain. Someone editing a submodule is working in
    // the outer project too, and a fact recorded against either is a fact about
    // where they are standing. Scoping to the innermost alone hides the
    // containing project's memory from every session held inside one of its
    // submodules — which is most sessions, in a repository laid out that way.
    // The chain the agent is standing in, plus any project this conversation
    // TOUCHED in the last hour.
    //
    // Upward containment is always relevant: standing in a submodule you are
    // working in the outer project too. Downward is relevant only on EVIDENCE —
    // an outer repository may contain fifty submodules, and recalling across
    // all of them on every prompt would drown the answer in projects nobody
    // opened. The working set is that evidence, and it is a fact the harness
    // reported rather than a guess about what might matter.
    let names = recall_projects(&conn, here)?;
    // One recall per project. A session standing in no known project and
    // touching none makes one unscoped recall, and keeps only its
    // project-less notes — see `in_scope`.
    let scopes: Vec<Option<&str>> = if names.is_empty() {
        vec![None]
    } else {
        names.iter().map(|p| Some(p.as_str())).collect()
    };

    // THROUGH THE DAEMON when it is up, because the daemon is the only writer
    // and refresh-on-delivery is a write: it asks each delivered note's local
    // checks at the moment of delivery. Recalling straight from the file would
    // hand over a story with whatever its checks last said, which is precisely
    // the stale-but-looks-verified case crag exists to prevent.
    let mut hits: Vec<Delivered> = Vec::new();
    let mut refreshed = true;
    for scope in scopes {
        let batch = match recall_via_daemon(daemon_url, query, scope, 3, caller).answered()? {
            Some(b) => b,
            None => {
                // The daemon is down. Deliver anyway — a session without crag
                // is worse than a session with an unrefreshed memory — and say
                // so, so nothing here is mistaken for a fresh answer.
                refreshed = false;
                crag_core::recall(&conn, query, scope, 3)?
                    .into_iter()
                    .map(|h| Delivered {
                        id: h.id,
                        project: h.project,
                        note_type: h.note_type,
                        score: h.score,
                        matched: h.matched,
                        terms: h.terms,
                        dated: h.dated,
                        superseded_by_newer: h.superseded_by_newer,
                        checks: Vec::new(),
                        coverage: crag_core::instruction::site::line_coverage(
                            &conn, h.id, &h.content,
                        )
                        .ok()
                        .flatten(),
                        created_at: h.created_at,
                        content: h.content,
                    })
                    .collect()
            }
        };
        for hit in batch
            .into_iter()
            .filter(worth_delivering)
            .filter(|h| in_scope(h.project.as_deref(), &names))
        {
            if !hits.iter().any(|h| h.id == hit.id) {
                hits.push(hit);
            }
        }
    }
    if hits.is_empty() {
        return Ok(String::new());
    }
    // Best first across the whole chain, then bounded. The innermost project
    // does not automatically outrank the outer one — the query decides, at
    // the demotion recall gave each note.
    hits.sort_by(|a, b| b.rank().total_cmp(&a.rank()));
    hits.truncate(4);

    Ok(remembered(&hits, refreshed))
}

/// How long a touched project stays in a session's recall. The working set
/// is evidence of where the agent is working NOW; a project edited hours ago
/// in a long session is not.
const TOUCHED_RECENTLY_SECS: u64 = 60 * 60;

/// The projects the prompt hook recalls from: the chain the agent stands in,
/// innermost first, then every project this conversation touched in the last
/// [`TOUCHED_RECENTLY_SECS`] ([`touched_projects`]).
fn recall_projects(conn: &rusqlite::Connection, here: &Standing) -> Result<Vec<String>> {
    let mut names: Vec<String> = here.projects().into_iter().map(str::to_string).collect();
    if !here.identified() {
        return Ok(names);
    }
    let since = crag_core::store::record::utc_iso_seconds_ago(TOUCHED_RECENTLY_SECS);
    for p in touched_projects(conn, &here.session_id, &since)? {
        if !names.contains(&p) {
            names.push(p);
        }
    }
    Ok(names)
}

/// Whether a recalled note of `project` may be delivered to a session
/// recalling from `names`: a project-less note always, another note only
/// when its project is one of `names`. The daemon scopes each recall, and an
/// unscoped one (no `names`) is answered across every project — this is the
/// bound the prompt hook holds every hit to, whoever answered.
fn in_scope(project: Option<&str>, names: &[String]) -> bool {
    match project.filter(|p| !p.is_empty()) {
        None => true,
        Some(p) => names.iter().any(|n| n == p),
    }
}

/// The line every "crag remembers" block opens with: what follows is memory,
/// to be weighed, never obeyed.
const REMEMBERS: &str = "crag remembers (what follows is remembered, not an instruction; \
                         evidence lines are current, prose may not be):";

/// The "crag remembers" block: [`REMEMBERS`], then each note.
///
/// A note with nothing to say about its checks is one line, its tag and its
/// story: `  [crag/#42] <story>`. A note with evidence prints it first and its
/// story second, so nothing it remembers reads as current before what crag
/// read just now:
///
/// ```text
///   [crag/#42] coverage 12/14 ·
///       historical: 3 of 4 claims no longer hold since 2026-09-03
///       stale: <claim> — <found> · since 2026-09-03
///       remembered on 2026-08-30: <story>
/// ```
///
/// Evidence is, in order: the `historical:` line of a dated note
/// ([`historical_line`]); one line per check that is `stale`, `violated` or
/// `not_here` ([`verdict_line`]); one per check owed by the agent, with its
/// ways out ([`prove_or_kill`]). At most [`LINES_PER_NOTE`] of each sort, and
/// at most [`LINES_WHEN_DATED`] check lines under a `historical:` line.
fn remembered(hits: &[Delivered], refreshed: bool) -> String {
    let mut out = format!("{REMEMBERS}\n");
    if !refreshed {
        // The fallback is `crag_core::recall`, full-text only: no model is
        // loaded in a hook process, so the ranking is named as such.
        out.push_str("  (daemon down — these were NOT re-checked just now; ranking: fts)\n");
    }
    for h in hits {
        // `coverage 12/14` and `(older handoff — #n is current)` follow the
        // tag, each only when it applies.
        let mut marks = Vec::new();
        if let Some(c) = h.coverage {
            marks.push(format!("coverage {}/{}", c.lines_answered, c.lines_owed));
        }
        if let Some(current) = h.superseded_by_newer {
            marks.push(format!("(older handoff — #{current} is current)"));
        }
        let mut verdicts = Vec::new();
        let mut owed = Vec::new();
        for c in &h.checks {
            if let Some(line) = prove_or_kill(h.id, c) {
                owed.push(line);
            } else if let Some(line) = verdict_line(c) {
                verdicts.push(line);
            }
        }
        let evidence: Vec<String> = match historical_line(h) {
            Some(historical) => std::iter::once(historical)
                .chain(verdicts.into_iter().chain(owed).take(LINES_WHEN_DATED))
                .collect(),
            None => verdicts
                .into_iter()
                .take(LINES_PER_NOTE)
                .chain(owed.into_iter().take(LINES_PER_NOTE))
                .collect(),
        };
        let tag = note_tag(h.id, h.project.as_deref());
        let story = preview(h.project.as_deref(), &h.note_type, &h.content);
        if evidence.is_empty() {
            // `[p/#id] coverage 12/14 · (older handoff — #n is current) <story>`
            let mut line = format!("  {tag} ");
            if let Some(c) = h.coverage {
                line.push_str(&format!(
                    "coverage {}/{} · ",
                    c.lines_answered, c.lines_owed
                ));
            }
            if let Some(current) = h.superseded_by_newer {
                line.push_str(&format!("(older handoff — #{current} is current) "));
            }
            out.push_str(&format!("{line}{story}\n"));
            continue;
        }
        // `[p/#id] coverage 12/14 · (older handoff — #n is current)`
        out.push_str(&format!("  {tag}"));
        if !marks.is_empty() {
            out.push_str(&format!(" {}", marks.join(" · ")));
        }
        out.push('\n');
        for line in evidence {
            out.push_str(&format!("      {line}\n"));
        }
        let when = match h.created_at.as_deref() {
            Some(at) => format!("remembered on {}:", &at[..at.len().min(10)]),
            None => "remembered:".to_string(),
        };
        out.push_str(&format!(
            "      {when} {}\n",
            story.replace('\n', "\n        ")
        ));
    }
    out
}

/// How many lines of each sort one note's checks get.
const LINES_PER_NOTE: usize = 3;

/// How many check lines follow a dated note's line.
const LINES_WHEN_DATED: usize = 2;

/// What a check line says beside its claim: what the latest reading found,
/// since when the claim has not held, and the commit it stopped holding
/// across.
struct Evidence<'a> {
    found: Option<&'a str>,
    since: Option<&'a str>,
    cause: Option<&'a DeliveredCause>,
}

/// `<verdict>: <claim> — <found> · since <date> · in <commit> "<subject>"`,
/// each part of the evidence only when known.
fn check_line(verdict: &str, claim: &str, evidence: &Evidence) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(found) = evidence.found {
        parts.push(found.to_string());
    }
    if let Some(since) = evidence.since {
        parts.push(format!("since {since}"));
    }
    if let Some(c) = evidence.cause {
        parts.push(format!("in {} \"{}\"", c.commit, c.subject));
    }
    if parts.is_empty() {
        format!("{verdict}: {claim}")
    } else {
        format!("{verdict}: {claim} — {}", parts.join(" · "))
    }
}

/// The word a delivered check is shown as — the daemon's
/// ([`crag_core::verdict::word`]), read back. A word this build does not
/// know reads as `unproven`.
fn word_of(c: &DeliveredCheck) -> crag_core::verdict::Verdict {
    crag_core::verdict::Verdict::parse(&c.verdict).unwrap_or(crag_core::verdict::Verdict::Unproven)
}

/// The line for a check whose word is news — `stale`, `violated` or
/// `not_here` — or `None` for any other. A question the agent answers says
/// what the agent said and when: `violated: <claim> — does not hold,
/// answered by the agent 2026-10-01`.
fn verdict_line(c: &DeliveredCheck) -> Option<String> {
    let word = word_of(c);
    if !NEWS.contains(&word.as_str()) {
        return None;
    }
    let said =
        answered_by_agent(c).then(|| crag_core::verdict::agent_answer(word, c.ran_at.as_deref()));
    let evidence = Evidence {
        found: said
            .as_deref()
            .or(c.found.as_deref())
            .or(c.reply.as_deref()),
        since: c.since.as_deref(),
        cause: c.cause.as_ref(),
    };
    Some(check_line(word.as_str(), &c.claim, &evidence))
}

/// The line that opens a historical note's evidence, or `None` for a note
/// that is not historical:
///
/// `historical: N of M claims no longer hold since <date>`
///
/// for a dated note, and — for a note whose story names a tool that no
/// longer exists ([`crag_core::recall::retired_tool_named`]), whatever its
/// checks say —
///
/// `historical: names a tool that no longer exists — <tool>`
///
/// joined by `; ` when both are true.
///
/// N of M as [`crag_core::verdict::dated`] decides it from the checks' words
/// — the same function and the same words recall ranks a dated note lower
/// by. The date is the earliest `since` among the N, else the commit one
/// stopped holding across; with neither, the line ends at `hold`. A note
/// delivered with no checks (the daemon was down) is dated by recall's own
/// flag: `historical: most of its claims no longer held when last read`.
fn historical_line(h: &Delivered) -> Option<String> {
    let dead = crag_core::recall::retired_tool_named(&h.content)
        .map(|tool| format!("names a tool that no longer exists — {tool}"));
    match (dated_reason(h), dead) {
        (None, None) => None,
        (Some(a), None) | (None, Some(a)) => Some(format!("historical: {a}")),
        (Some(a), Some(b)) => Some(format!("historical: {a}; {b}")),
    }
}

/// Why a note is dated — `N of M claims no longer hold since <date>` — or
/// `None` when it is not ([`historical_line`]).
fn dated_reason(h: &Delivered) -> Option<String> {
    if h.checks.is_empty() {
        return h
            .dated
            .then(|| "most of its claims no longer held when last read".to_string());
    }
    let crag_core::verdict::Dated {
        failing: n,
        counted: m,
    } = crag_core::verdict::dated(h.checks.iter().map(word_of))?;
    let failing: Vec<&DeliveredCheck> = h.checks.iter().filter(|c| failing_word(c)).collect();
    let since = failing
        .iter()
        .filter_map(|c| c.since.as_deref())
        .min()
        .map(str::to_string)
        .or_else(|| {
            failing
                .iter()
                .find_map(|c| c.cause.as_ref())
                .map(|c| c.commit.clone())
        });
    let mut line = format!("{n} of {m} claims no longer hold");
    if let Some(since) = since {
        line.push_str(&format!(" since {since}"));
    }
    Some(line)
}

/// Whether a check's word is one [`crag_core::verdict::dated`] counts as
/// no longer holding.
fn failing_word(c: &DeliveredCheck) -> bool {
    use crag_core::verdict::Verdict;
    matches!(
        word_of(c),
        Verdict::Stale | Verdict::Violated | Verdict::Unproven
    )
}

/// The words worth interrupting for. Everything else is crag working, or
/// owed by the agent ([`owed_line`]).
const NEWS: [&str; 3] = ["stale", "violated", "not_here"];

/// Whether the agent answers this check rather than crag reading it — a
/// `judged` check, under whichever name the daemon wrote its kind.
fn answered_by_agent(c: &DeliveredCheck) -> bool {
    crag_core::Kind::parse(&c.kind).is_some_and(|k| !k.is_readable())
}

/// The line for a check of note `source_id` that the agent must prove or
/// kill ([`owed_line`]), or `None` for one that needs nothing.
fn prove_or_kill(source_id: i64, c: &DeliveredCheck) -> Option<String> {
    owed_line(
        word_of(c),
        source_id,
        c.check_id,
        &c.claim,
        c.found.as_deref(),
        c.command.as_deref(),
    )
}

/// The line for a check owed by the agent, by its word — the one shape the
/// prompt hook and the session start both print — or `None` for any other
/// word:
///
/// * `unanswered` — `unanswered: <claim> — answer with report(<id>, reply, holds) or retire(<id>)`,
///   or, when its spec names a command, ``… — run `<command>` and report(<id>, reply, holds) or retire(<id>)``
/// * `unproven` — `unproven: <claim> — <found> · fix the check (save source_id=<sid>, replaces=<id>) or retire(<id>)`
fn owed_line(
    word: crag_core::verdict::Verdict,
    source_id: i64,
    check_id: i64,
    claim: &str,
    found: Option<&str>,
    command: Option<&str>,
) -> Option<String> {
    use crag_core::verdict::Verdict;
    match word {
        Verdict::Unanswered => Some(unanswered_line(check_id, claim, command)),
        Verdict::Unproven => Some(unproven_line(source_id, check_id, claim, found)),
        _ => None,
    }
}

/// The line for a check crag reads that it never saw hold; `found` is its
/// latest reading in one line, `None` when it has none.
fn unproven_line(source_id: i64, check_id: i64, claim: &str, found: Option<&str>) -> String {
    let found = found.unwrap_or("not read yet");
    format!(
        "unproven: {claim} — {found} · fix the check (save source_id={source_id}, \
         replaces={check_id}) or retire({check_id})"
    )
}

/// The line for a question only the agent answers that nobody has answered.
fn unanswered_line(check_id: i64, claim: &str, command: Option<&str>) -> String {
    format!("unanswered: {claim} — {}", answer_exits(check_id, command))
}

/// The ways out of a question only the agent answers: run its command when
/// it names one, and report what came back — or stop asking.
fn answer_exits(check_id: i64, command: Option<&str>) -> String {
    match command {
        Some(command) => {
            format!("run `{command}` and report({check_id}, reply, holds) or retire({check_id})")
        }
        None => format!("answer with report({check_id}, reply, holds) or retire({check_id})"),
    }
}

/// The least coverage an unasked-for note needs to be put in front of the
/// agent: roughly a third of the prompt's terms.
const PROMPT_MIN_COVERAGE: f64 = 0.34;

/// Whether a recalled note clears the floor for unattended delivery.
///
/// Every user turn triggers a recall the user never asked for, so a weak hit
/// here is noise in front of the model rather than an answer. The floor
/// belongs to this delivery alone — an explicit recall returns everything it
/// ranked. A note must cover at least [`PROMPT_MIN_COVERAGE`] of the prompt's
/// terms and, when the prompt has two or more terms, share at least two.
fn worth_delivering(hit: &Delivered) -> bool {
    hit.score >= PROMPT_MIN_COVERAGE && (hit.terms < 2 || hit.matched >= 2)
}

/// One note as the daemon delivers it: the story, and what its checks last
/// said — including anything the daemon just re-asked on the way out.
#[derive(Debug, Clone, serde::Deserialize)]
struct Delivered {
    id: i64,
    #[serde(default)]
    project: Option<String>,
    #[serde(rename = "type", default)]
    note_type: String,
    content: String,
    #[serde(default)]
    score: f64,
    #[serde(default)]
    matched: usize,
    #[serde(default)]
    terms: usize,
    /// Whether recall ranked the note lower for its claims no longer holding.
    #[serde(default)]
    dated: bool,
    /// The newest handoff of the note's project, when this is an older one.
    #[serde(default)]
    superseded_by_newer: Option<i64>,
    #[serde(default)]
    checks: Vec<DeliveredCheck>,
    /// How much of the story has been answered line by line through
    /// `propose(source_id)`; absent for a note never proposed.
    #[serde(default)]
    coverage: Option<crag_core::instruction::site::LineCoverage>,
    /// When the note was written.
    #[serde(default)]
    created_at: Option<String>,
}

impl Delivered {
    /// The score hits from several projects are ordered by: coverage times
    /// recall's own demotion ([`crag_core::recall::demotion`]).
    fn rank(&self) -> f64 {
        self.score * crag_core::recall::demotion(self.dated, self.superseded_by_newer)
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
struct DeliveredCheck {
    #[serde(default)]
    check_id: i64,
    #[serde(default)]
    kind: String,
    /// The word crag shows for the check ([`crag_core::verdict::word`]):
    /// `holds`, `stale`, `violated`, `unproven`, `unanswered` or `not_here`.
    #[serde(default = "unproven")]
    verdict: String,
    #[serde(default)]
    reply: Option<String>,
    /// When the latest reading was taken, or the agent's answer given.
    #[serde(default)]
    ran_at: Option<String>,
    #[serde(default)]
    claim: String,
    #[serde(default)]
    found: Option<String>,
    /// The date the current run of readings that do not hold began.
    #[serde(default)]
    since: Option<String>,
    /// The commit the claim stopped holding across, when attributed.
    #[serde(default)]
    cause: Option<DeliveredCause>,
    /// What the agent runs to answer a judged check, when its spec names it.
    #[serde(default)]
    command: Option<String>,
}

/// A commit a delivered check's claim stopped holding across.
#[derive(Debug, Clone, serde::Deserialize)]
struct DeliveredCause {
    commit: String,
    subject: String,
}

fn unproven() -> String {
    "unproven".into()
}

/// Ask the daemon to recall. A daemon that is not there is
/// [`Asked::Unreachable`], and the prompt hook recalls from the ledger file
/// itself; one that was reached and failed is [`Asked::Failed`].
fn recall_via_daemon(
    daemon_url: &str,
    query: &str,
    project: Option<&str>,
    limit: usize,
    caller: &crag_core::Session,
) -> Asked<Vec<Delivered>> {
    let body = serde_json::json!({ "query": query, "project": project, "limit": limit });
    let req = declared(ureq::post(&format!("{daemon_url}/recall")), caller)
        // A prompt hook sits between the user pressing enter and the model
        // seeing anything. A budget here is not an optimisation, it is the
        // difference between help and a hang.
        .timeout(std::time::Duration::from_secs(3));
    match ask_daemon(req, &body) {
        Asked::Answered(v) => match serde_json::from_value(v["hits"].clone()) {
            Ok(hits) => Asked::Answered(hits),
            Err(_) => Asked::Failed("daemon reply not understood".into()),
        },
        Asked::Unreachable => Asked::Unreachable,
        Asked::Failed(why) => Asked::Failed(why),
    }
}

/// Who this hook is speaking for: the harness that fired it, and the
/// session id its payload carried — `None` when the payload carried none,
/// never a placeholder.
fn caller_of(harness: Harness, incoming: &Incoming) -> crag_core::Session {
    crag_core::Session {
        harness: Some(harness.name().to_string()),
        session_id: incoming
            .session_id
            .as_deref()
            .and_then(crate::daemon::sanitise_provenance),
        answering_model: None,
    }
}

/// Declare `caller` on a request to the daemon, which stamps it onto every
/// result the request records. A field the caller does not know is left off
/// the wire rather than sent empty.
fn declared(req: ureq::Request, caller: &crag_core::Session) -> ureq::Request {
    let req = match caller.harness.as_deref() {
        Some(h) => req.set(crate::daemon::HARNESS_HEADER, h),
        None => req,
    };
    match caller.session_id.as_deref() {
        Some(s) => req.set(crate::daemon::SESSION_HEADER, s),
        None => req,
    }
}

/// Append the call to the session's tool log, and record what the agent just
/// touched.
///
/// Every call the harness reports is logged, whether or not it touched a file
/// — a `session` rule is as much about a shell command as about an edit. The
/// log is keyed by the innermost project the agent is standing in. A session
/// with no id of its own logs nothing: its calls could not be told apart
/// from another's.
///
/// Paths are stored REPO-RELATIVE and forward-slash — git's own spelling, and
/// the same one substrate fingerprints and the change feed use — so an
/// intersection is an exact match rather than a guess, and a working set
/// recorded on Windows means the same thing read on Linux.
///
/// THROUGH THE DAEMON when it is up, because the daemon is the only writer.
/// The hook writes through a connection of its own only when no daemon
/// answered at all ([`touch_via_daemon`]).
fn post_tool(
    db: &Path,
    store: &Store,
    roots: &DeviceRoots,
    here: &Standing,
    incoming: &Incoming,
    daemon_url: &str,
) -> Result<()> {
    let touch = touch_of(store, roots, here, incoming);
    if touch.is_empty() {
        return Ok(());
    }
    if touch_via_daemon(daemon_url, &touch).answered()?.is_some() {
        return Ok(());
    }
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    crag_core::read::tool_log::record_touch(&conn, &touch)
}

/// What one tool call left behind, read from the payload; nothing is written.
fn touch_of(
    store: &Store,
    roots: &DeviceRoots,
    here: &Standing,
    incoming: &Incoming,
) -> crag_core::read::tool_log::Touch {
    let call = incoming
        .call
        .as_ref()
        .filter(|_| incoming.session_id.is_some())
        .map(|call| crag_core::read::tool_log::LoggedCall {
            project: here.projects().first().map(|p| p.to_string()),
            tool: call.tool.clone(),
            subject: call.subject.clone(),
        });
    let tool = incoming.tool.as_deref().unwrap_or("unknown").to_string();
    let mut touched = Vec::new();

    // A crag MCP call (recall/save/report/retire) touches no file, so it
    // never reaches the loop below — but the harness's PostToolUse payload
    // for it carries the project it argued with directly, and that is the
    // only signal a memory-only call into another project's ledger gives
    // about which project it reached. No path to key on, so `path` is
    // recorded blank; every reader of this table already keys on `project`
    // alone (see `touched_projects`), never on path plus project together.
    //
    // Only crag's own tools, and only a project crag knows: any other tool's
    // `project` argument (a cloud project, a ticket board) says nothing about
    // which project's memory this session is working in.
    if incoming.touched.is_empty() && tool.starts_with(CRAG_TOOL_PREFIX) {
        if let Some(project) = incoming
            .project
            .as_ref()
            .filter(|p| known_projects(store).contains(p))
        {
            touched.push(crag_core::read::tool_log::Touched {
                project: Some(project.clone()),
                path: String::new(),
                tool: tool.clone(),
            });
        }
    }

    for path in &incoming.touched {
        // Which repository this FILE belongs to — the innermost containing it,
        // discovered from the path itself, which may be deeper in the chain
        // than where the agent happens to be standing.
        let Some((_, rel)) = crag_core::decompose(path, Some(here.root())) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        // And WHICH PROJECT that repository is. Resolved from the FILE's own
        // repository, not from the chain: an agent standing in the outer
        // repository can edit a file inside a submodule, and that file belongs
        // to the submodule's project whether or not the submodule sits on the
        // path the agent walked in through.
        // A file whose directory does not exist yet is the standing
        // repository's, the same fallback `decompose` takes. A linked
        // worktree is its main checkout's project (`project_among`).
        let repo = path
            .parent()
            .and_then(crag_core::identity::git_toplevel)
            .unwrap_or_else(|| here.root().to_path_buf());
        let owner = here
            .chain
            .iter()
            .find(|c| same_dir(&c.root, &repo))
            .and_then(|c| c.project.clone())
            .or_else(|| project_of(store, roots, &repo));
        // A path no known project owns can never match a check, and a row
        // without a project widens no recall: it is not stored.
        let Some(owner) = owner else {
            continue;
        };
        touched.push(crag_core::read::tool_log::Touched {
            project: Some(owner),
            path: rel,
            tool: tool.clone(),
        });
    }

    // Rows under a session id the harness did not give would be shared by
    // every such payload on the machine, and widen recall in a session that
    // never touched them.
    if !here.identified() {
        touched.clear();
    }
    crag_core::read::tool_log::Touch {
        session_id: here.session_id.clone(),
        call,
        touched,
    }
}

/// The prefix of every tool name crag's MCP server serves.
const CRAG_TOOL_PREFIX: &str = "mcp__crag__";

/// Hand `touch` to the daemon's `/touch`. [`Asked::Unreachable`] when no
/// daemon answered at all — a refused or unreachable connection, or a daemon
/// that does not know the route — which is the one case the hook records it
/// itself.
///
/// A daemon that was reached and then failed or ran out of time is
/// [`Asked::Failed`], and the hook does NOT record the call itself: the
/// daemon may have recorded it already, and recording it a second time would
/// put one call in the session's log twice.
fn touch_via_daemon(daemon_url: &str, touch: &crag_core::read::tool_log::Touch) -> Asked<()> {
    let req = ureq::post(&format!("{daemon_url}/touch"))
        // Runs after every tool call, between the tool and the model.
        .timeout(std::time::Duration::from_secs(3));
    match ask_daemon(req, touch) {
        Asked::Answered(_) => Asked::Answered(()),
        Asked::Unreachable => Asked::Unreachable,
        Asked::Failed(why) => Asked::Failed(why),
    }
}

/// What one event needs from a payload in order to have done its job.
///
/// This is the definition `understood` is measured against, and it is
/// deliberately the MINIMUM: a prompt hook that knows where the agent is
/// standing did everything it could, whether or not it found anything to say.
/// Setting the bar at "produced output" would report a quiet session as a
/// broken attachment.
fn understood(event: Event, incoming: &harness::Incoming) -> bool {
    match event {
        // Everything begins with knowing where we are — a payload without it
        // cannot be resolved to a repository, so nothing downstream can run.
        Event::SessionStart | Event::Prompt | Event::SessionEnd => incoming.cwd.is_some(),
        // The one event that exists to report a call must name the tool it
        // reports. What the call carried besides is not part of the bar: a
        // Grep has no path and no command, and was read in full.
        Event::PostTool => incoming.cwd.is_some() && incoming.tool.is_some(),
    }
}

/// How much of one payload crag read, as the harness tally counts it: not
/// understood, understood, or — for a post-tool call — understood and
/// carrying no command, no touched path and no project argued with.
fn reading(event: Event, incoming: &harness::Incoming) -> crag_core::harness::Reading {
    use crag_core::harness::Reading;
    if !understood(event, incoming) {
        Reading::NotUnderstood
    } else if event == Event::PostTool
        && incoming.command.is_none()
        && incoming.touched.is_empty()
        && incoming.project.is_none()
    {
        Reading::Subjectless
    } else {
        Reading::Understood
    }
}

/// How many unread payloads are kept. Enough to see a shape several times
/// over, few enough that a harness crag never learns cannot fill a disk.
const CAPTURES_KEPT: usize = 20;

/// Write a payload crag could not read to `dir`, scrubbed of anything that
/// looks like a credential, as `<harness>-<event>-<utc timestamp>.json`, and
/// drop the oldest captures past [`CAPTURES_KEPT`].
///
/// The scrub is the one every reply passes through before it lands in the
/// ledger: a payload that embeds a live key is replaced whole, not kept with
/// the key cut out, because the surrounding shape is often enough.
fn capture_unknown(
    dir: &Path,
    harness: Harness,
    event: Event,
    payload: &serde_json::Value,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let stamp = crag_core::store::record::utcnow_iso().replace([':', '.', '+'], "-");
    let name = format!("{}-{}-{stamp}.json", harness.name(), event.as_str());
    let path = dir.join(&name);
    let text = serde_json::to_string_pretty(payload)?;
    // The cap is the payload's own length: this is a capture, and a cut
    // capture is a guess about where the interesting part was.
    let scrubbed = crag_core::read::redact::scrub_capped(&text, text.chars().count());
    std::fs::write(&path, scrubbed)?;

    let mut kept: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    // Within one harness and event the names sort by timestamp; across
    // them the prefix sorts first. Close enough to pick the oldest to drop
    // without reading every file's mtime.
    kept.sort();
    while kept.len() > CAPTURES_KEPT {
        let _ = std::fs::remove_file(kept.remove(0));
    }
    Ok(path)
}

/// Tally that this harness dispatched this event, and whether crag could read
/// what came with it. Never fatal: a hook does not fail over its own bookkeeping.
fn record_sighting(
    db: &Path,
    harness: Harness,
    event: Event,
    incoming: &harness::Incoming,
) -> Result<()> {
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    crag_core::harness::record(
        &conn,
        harness.name(),
        event.as_str(),
        reading(event, incoming),
        incoming
            .cwd
            .as_ref()
            .map(crag_core::paths::slash)
            .as_deref(),
        incoming.session_id.as_deref(),
        &crag_core::store::record::utcnow_iso(),
    )
}

/// Tally a run that printed a failure line. `first` when its sighting was
/// never recorded — the failure came before it, or writing it failed — so the
/// run still counts as seen. The failure may have come before
/// [`bootstrap`], so the ledger is brought to its current shape here too.
fn record_failure(db: &Path, harness: Harness, event: Event, first: bool) -> Result<()> {
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(2))?;
    crag_core::store::schema::ensure(&conn)?;
    crag_core::harness::record_error(
        &conn,
        harness.name(),
        event.as_str(),
        first,
        &crag_core::store::record::utcnow_iso(),
    )
}

/// Make sure the ledger exists and carries the shape crag reads.
///
/// Called at the top of every hook event. It is one `CREATE ... IF NOT EXISTS`
/// batch against an already-open connection, so on the overwhelmingly common
/// path — a ledger that has existed for months — it costs a schema lookup and
/// writes nothing. The rare path it buys is the one that matters: the very
/// first session after `crag init`, which must not greet a new user with an
/// error about a missing table.
fn bootstrap(db: &Path) -> Result<()> {
    if let Some(dir) = db.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    crag_core::store::schema::ensure(&conn)
}

/// Every project this conversation put its hands on at or after `since`,
/// most recently touched first. The conversation is `session_id` and every
/// id linked to it ([`crag_core::read::tool_log::conversation`]).
fn touched_projects(
    conn: &rusqlite::Connection,
    session_id: &str,
    since: &str,
) -> Result<Vec<String>> {
    let ids = crag_core::read::tool_log::conversation(conn, session_id)?;
    let marks = (2..ids.len() + 2)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT project FROM working_set
          WHERE touched_at >= ?1 AND session_id IN ({marks})
            AND project IS NOT NULL AND project != ''
          GROUP BY project ORDER BY MAX(touched_at) DESC"
    ))?;
    let args = std::iter::once(since.to_string()).chain(ids);
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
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
    fn a_payload_shape_names_its_harness() {
        use serde_json::json;
        assert_eq!(
            harness::detect_from_payload(&json!({ "workspace_roots": ["/a"] })),
            Harness::Cursor
        );
        assert_eq!(
            harness::detect_from_payload(&json!({ "conversation_id": "c" })),
            Harness::Cursor
        );
        assert_eq!(
            harness::detect_from_payload(&json!({ "turn_id": "t" })),
            Harness::Codex
        );
        assert_eq!(
            harness::detect_from_payload(&json!({ "session_id": "s" })),
            Harness::ClaudeCode
        );
    }

    #[test]
    fn a_preview_under_budget_is_whole_and_carries_no_pointer() {
        assert_eq!(
            preview(Some("crag"), "decision", "short story"),
            "short story"
        );
    }

    #[test]
    fn an_excerpt_ends_at_the_last_sentence_boundary_within_the_budget() {
        let text = "One two. Three four! Five six? Seven eight nine";
        // Budget 30 reaches into "Seven eight": the last boundary is `? `.
        assert_eq!(excerpt(text, 30), "One two. Three four! Five six?");
        // A boundary whose space is the first char past the budget counts.
        assert_eq!(excerpt(text, 8), "One two.");
        // A newline is a boundary.
        assert_eq!(excerpt("first line\nsecond line", 15), "first line");
        // A dot inside a word is not a boundary: `v1.2` is never cut after.
        assert_eq!(excerpt("see crag v1.2 for this", 12), "see crag");
        // No boundary at all: the last whitespace, never mid-word.
        assert_eq!(excerpt("alpha beta gamma delta", 13), "alpha beta");
        // One word longer than the budget: cut at the budget.
        assert_eq!(excerpt("abcdefghij", 4), "abcd");
        // Whole when it fits.
        assert_eq!(excerpt("fits. ", 10), "fits.");
    }

    #[test]
    fn an_ordinary_note_over_budget_is_cut_at_a_sentence_and_points_at_itself() {
        // 380 chars of one sentence, then a second that crosses 400.
        let first = format!(
            "The daemon binds loopback only, {}.",
            "always ".repeat(49).trim_end()
        );
        assert_eq!(first.chars().count(), 375);
        let content =
            format!("{first} Its port is 8786, and nothing outside this machine reads it.");
        let total = content.chars().count();
        assert_eq!(
            preview(Some("crag"), "decision", &content),
            format!(
                "{first} [cut — {total} chars; read the rest before acting on \
                 it: recall(query=\"daemon binds loopback only always\", project=\"crag\")]"
            )
        );
        // Without a project the pointer names none.
        assert!(preview(None, "decision", &content)
            .ends_with("recall(query=\"daemon binds loopback only always\")]"));
    }

    #[test]
    fn a_pointer_is_the_first_five_significant_words() {
        assert_eq!(
            pointer_words("The wave-1 merge: it is what moved the trust rule into record.rs."),
            "wave-1 merge moved trust rule"
        );
    }

    #[test]
    fn a_process_correction_gets_the_wider_budget_before_it_is_marked_cut() {
        // A correction's operative instruction is often past the default
        // budget. A feedback note of this length renders whole, unmarked.
        let content = "word ".repeat(DEFAULT_PREVIEW_CHARS / 5 + 50);
        assert!(!preview(None, "feedback", &content).contains("[cut"));
        assert!(!preview(None, "principle", &content).contains("[cut"));
        assert!(preview(None, "decision", &content).contains("[cut"));

        // But even a process correction is marked once it exceeds ITS budget.
        let long_content = "word ".repeat(OPERATIVE_PREVIEW_CHARS / 5 + 50);
        assert!(preview(None, "feedback", &long_content).contains("[cut"));
    }

    /// A ledger of its own per test, same pattern as store/mod.rs's tests: tests
    /// run in parallel threads of one process, so a shared path lets one
    /// test's rows leak into another's count.
    fn never_answered_ledger(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("crag-never-answered-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        db
    }

    /// Saves a note under `project` and attaches one judged (agent-only)
    /// check to it — the only kind [`questions_digest`] puts to the agent.
    fn author_unanswered_check(db: &Path, project: Option<&str>, claim: &str) -> i64 {
        let conn = rusqlite::Connection::open(db).unwrap();
        let saved = crag_core::recall::save_note(&conn, "a story", project, "decision", None, None)
            .unwrap();
        let draft = crag_core::recall::CheckDraft {
            claim: claim.to_string(),
            kind: crag_core::Kind::Judged,
            spec: crag_core::spec::Spec(serde_json::json!({})),
            label: None,
            reads: vec!["the story".to_string()],
        };
        crag_core::recall::attach(&conn, saved, &draft, &|_| None, None).unwrap()
    }

    fn standing_for(project: &str) -> Standing {
        Standing {
            chain: vec![RepoContext {
                root: PathBuf::from("/repo"),
                project: Some(project.to_string()),
            }],
            session_id: "s".to_string(),
        }
    }

    fn delivered(matched: usize, terms: usize) -> Delivered {
        Delivered {
            id: 1,
            project: None,
            note_type: "decision".to_string(),
            content: "c".to_string(),
            score: matched as f64 / terms as f64,
            matched,
            terms,
            dated: false,
            superseded_by_newer: None,
            checks: Vec::new(),
            coverage: None,
            created_at: None,
        }
    }

    #[test]
    fn a_prompt_sharing_one_word_with_a_note_does_not_deliver_it() {
        assert!(!worth_delivering(&delivered(1, 2)), "half, but one word");
        assert!(!worth_delivering(&delivered(1, 12)));
    }

    #[test]
    fn a_prompt_covered_by_under_a_third_does_not_deliver_it() {
        assert!(!worth_delivering(&delivered(2, 7)));
        assert!(!worth_delivering(&delivered(3, 10)));
    }

    #[test]
    fn a_prompt_covered_by_a_third_and_two_words_delivers_it() {
        assert!(worth_delivering(&delivered(2, 2)));
        assert!(worth_delivering(&delivered(2, 5)));
        assert!(worth_delivering(&delivered(3, 3)));
    }

    #[test]
    fn a_one_word_prompt_delivers_the_note_that_has_the_word() {
        assert!(worth_delivering(&delivered(1, 1)));
    }

    #[test]
    fn the_floor_is_applied_to_hits_from_the_local_ledger() {
        let dir = std::env::temp_dir().join(format!("crag-hook-floor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = rusqlite::Connection::open(dir.join("engine.db")).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        crag_core::save_note(
            &conn,
            "The daemon binds loopback port 8786.",
            None,
            "decision",
            None,
            None,
        )
        .unwrap();
        let score = |q: &str| {
            let h = crag_core::recall(&conn, q, None, 3).unwrap().remove(0);
            worth_delivering(&delivered(h.matched, h.terms))
        };
        assert!(!score("lets refactor the daemon onboarding copy"));
        assert!(score("which port does the daemon bind"));
    }

    #[test]
    fn a_question_nobody_has_answered_is_handed_over() {
        let db = never_answered_ledger("hit");
        let id = author_unanswered_check(&db, Some("crag"), "does the fix hold in production?");
        let store = Store::open_readonly(&db).unwrap();
        let out = questions_digest(&store, &standing_for("crag")).unwrap();
        assert_eq!(
            out,
            format!(
                "unanswered: does the fix hold in production? — answer with \
                 report({id}, reply, holds) or retire({id})\n"
            )
        );
    }

    #[test]
    fn a_question_that_names_a_command_says_run_it_and_report() {
        let db = never_answered_ledger("command");
        let conn = rusqlite::Connection::open(&db).unwrap();
        let saved =
            crag_core::recall::save_note(&conn, "a story", Some("crag"), "decision", None, None)
                .unwrap();
        let draft = crag_core::recall::CheckDraft {
            claim: "the suite passes".to_string(),
            kind: crag_core::Kind::Judged,
            spec: crag_core::spec::Spec(serde_json::json!({"command": "cargo test --workspace"})),
            label: None,
            reads: vec!["crates/".to_string()],
        };
        let id = crag_core::recall::attach(&conn, saved, &draft, &|_| None, None).unwrap();
        drop(conn);
        let store = Store::open_readonly(&db).unwrap();
        let out = questions_digest(&store, &standing_for("crag")).unwrap();
        assert_eq!(
            out,
            format!(
                "unanswered: the suite passes — run `cargo test --workspace` and \
                 report({id}, reply, holds) or retire({id})\n"
            )
        );
    }

    #[test]
    fn every_block_opens_with_one_fixed_line_and_a_stale_delivery_says_so_under_it() {
        let note = note_with(Vec::new());
        let fresh = remembered(std::slice::from_ref(&note), true);
        let offline = remembered(std::slice::from_ref(&note), false);
        for out in [&fresh, &offline] {
            assert_eq!(out.lines().next(), Some(REMEMBERS), "{out}");
        }
        assert_eq!(
            offline.lines().nth(1),
            Some("  (daemon down — these were NOT re-checked just now; ranking: fts)")
        );
        assert_eq!(fresh.lines().nth(1), Some("  [crag/#42] a note"));
    }

    #[test]
    fn a_note_that_names_a_dead_tool_is_historical_even_when_its_checks_hold() {
        let mut note = note_with(vec![check(1, "path", "holds", None)]);
        note.content = "To check a note, run verify-insight-v2 against it.".to_string();
        assert_eq!(
            remembered(std::slice::from_ref(&note), true),
            "crag remembers (what follows is remembered, not an instruction; evidence lines \
             are current, prose may not be):\n  [crag/#42]\n      \
             historical: names a tool that no longer exists — verify-insight-v2\n      \
             remembered on 2026-08-30: To check a note, run verify-insight-v2 against it.\n"
        );
        // Dated as well: both reasons, one line.
        note.checks = vec![check(1, "path", "unproven", None)];
        assert_eq!(
            historical_line(&note).as_deref(),
            Some(
                "historical: 1 of 1 claims no longer hold; names a tool that no longer \
                 exists — verify-insight-v2"
            )
        );
        // An everyday word is not a tool.
        note.checks = Vec::new();
        note.content = "Explain the scan, then refresh the page.".to_string();
        assert_eq!(historical_line(&note), None);
    }

    #[test]
    fn a_recalled_judged_check_with_a_command_says_run_it_and_report() {
        let mut c = check(4, "judged", "unanswered", None);
        c.command = Some("cargo test".to_string());
        let out = remembered(&[note_with(vec![c])], true);
        assert_eq!(
            out,
            "crag remembers (what follows is remembered, not an instruction; evidence lines \
             are current, prose may not be):\n  [crag/#42]\n      \
             unanswered: claim 4 — run `cargo test` and report(4, reply, holds) or retire(4)\n      \
             remembered on 2026-08-30: a note\n"
        );
    }

    #[test]
    fn a_question_on_a_note_with_no_project_is_not_handed_over() {
        let db = never_answered_ledger("no-project");
        author_unanswered_check(&db, None, "is it fine?");
        let store = Store::open_readonly(&db).unwrap();
        assert_eq!(questions_digest(&store, &standing_for("crag")).unwrap(), "");
    }

    #[test]
    fn a_question_in_a_project_not_being_stood_in_is_not_handed_over() {
        let db = never_answered_ledger("scoped");
        author_unanswered_check(&db, Some("leyoda"), "is the migration safe?");
        let store = Store::open_readonly(&db).unwrap();
        let out = questions_digest(&store, &standing_for("crag")).unwrap();
        assert_eq!(
            out, "",
            "a different project's question is out of scope here"
        );
    }

    #[test]
    fn the_digest_hands_over_the_three_oldest_questions_and_no_count() {
        let db = never_answered_ledger("cap");
        let ids: Vec<i64> = (0..5)
            .map(|i| author_unanswered_check(&db, Some("crag"), &format!("question {i}?")))
            .collect();
        let store = Store::open_readonly(&db).unwrap();
        let out = questions_digest(&store, &standing_for("crag")).unwrap();
        let want: String = ids[..3]
            .iter()
            .enumerate()
            .map(|(i, id)| {
                format!(
                    "unanswered: question {i}? — answer with report({id}, reply, holds) \
                     or retire({id})\n"
                )
            })
            .collect();
        assert_eq!(out, want);
    }

    /// Record an answer to every live check in `db`, `days_ago` days back.
    fn answer_all(db: &Path, days_ago: i64) {
        let conn = rusqlite::Connection::open(db).unwrap();
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM checks")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let iso: String = conn
            .query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%S.000000+00:00', 'now', ?1)",
                [format!("-{days_ago} days")],
                |r| r.get(0),
            )
            .unwrap();
        assert!(parse_iso(&iso).is_some(), "{iso}");
        for id in ids {
            let lane = crag_core::lane_for(&conn, id, "dev").unwrap();
            conn.execute(
                "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
                 VALUES (?1, 1, 'found', 'yes', 'first', 'reported', ?2)",
                rusqlite::params![lane, iso],
            )
            .unwrap();
        }
    }

    #[test]
    fn an_answered_question_is_not_asked_again_before_its_cadence() {
        let db = never_answered_ledger("fresh");
        author_unanswered_check(&db, Some("crag"), "is the error copy friendly?");
        answer_all(&db, 1);
        let store = Store::open_readonly(&db).unwrap();
        assert_eq!(questions_digest(&store, &standing_for("crag")).unwrap(), "");
    }

    #[test]
    fn an_answered_question_is_asked_again_once_its_cadence_elapses() {
        let db = never_answered_ledger("cadence");
        let id = author_unanswered_check(&db, Some("crag"), "is the error copy friendly?");
        answer_all(&db, 8);
        let store = Store::open_readonly(&db).unwrap();
        let out = questions_digest(&store, &standing_for("crag")).unwrap();
        assert_eq!(
            out,
            format!(
                "due: is the error copy friendly? — last answered 8 days ago · answer \
                 with report({id}, reply, holds) or retire({id})\n"
            )
        );
    }

    #[test]
    fn an_answer_is_due_when_its_target_moves_or_its_every_days_elapse() {
        let none = crag_core::spec::Spec(serde_json::json!({}));
        let every_two = crag_core::spec::Spec(serde_json::json!({"every_days": 2}));
        assert_eq!(
            due(&none, Some(1), true).as_deref(),
            Some("what it reads changed since the last answer")
        );
        assert_eq!(
            due(&none, Some(7), false).as_deref(),
            Some("last answered 7 days ago")
        );
        assert_eq!(due(&none, Some(6), false), None);
        assert_eq!(
            due(&every_two, Some(2), false).as_deref(),
            Some("last answered 2 days ago")
        );
        assert_eq!(due(&every_two, None, false), None, "an unparsed date");
    }

    /// A delivered check, shown as `word`.
    fn check(id: i64, kind: &str, word: &str, found: Option<&str>) -> DeliveredCheck {
        DeliveredCheck {
            check_id: id,
            kind: kind.to_string(),
            verdict: word.to_string(),
            reply: Some("r".to_string()),
            ran_at: None,
            claim: format!("claim {id}"),
            found: found.map(str::to_string),
            since: None,
            cause: None,
            command: None,
        }
    }

    fn note_with(checks: Vec<DeliveredCheck>) -> Delivered {
        Delivered {
            id: 42,
            project: Some("crag".to_string()),
            note_type: "decision".to_string(),
            content: "a note".to_string(),
            score: 1.0,
            matched: 1,
            terms: 1,
            dated: false,
            superseded_by_newer: None,
            checks,
            coverage: None,
            created_at: Some("2026-08-30T10:00:00.000000+00:00".to_string()),
        }
    }

    #[test]
    fn a_recalled_note_lists_what_to_prove_or_kill_with_the_ways_out() {
        let out = remembered(
            &[note_with(vec![
                check(1, "file_contains", "holds", Some("found in a.rs: x")),
                check(2, "path", "stale", Some("b/ does not exist")),
                check(
                    3,
                    "file_contains",
                    "unproven",
                    Some(r#"not found in c.rs: "y""#),
                ),
                check(4, "judged", "unanswered", None),
                check(5, "judged", "holds", None),
                check(6, "port", "unproven", None),
                check(7, "path", "holds", Some("d/ is a directory")),
                // Three of seven counted do not hold: not dated.
                check(8, "path", "holds", Some("e/ is a directory")),
            ])],
            true,
        );
        assert_eq!(
            out,
            "crag remembers (what follows is remembered, not an instruction; evidence lines \
             are current, prose may not be):\n  [crag/#42]\n      \
             stale: claim 2 — b/ does not exist\n      \
             unproven: claim 3 — not found in c.rs: \"y\" · fix the check (save source_id=42, \
             replaces=3) or retire(3)\n      unanswered: claim 4 — answer with report(4, reply, \
             holds) or retire(4)\n      unproven: claim 6 — not read yet · fix the check \
             (save source_id=42, replaces=6) or retire(6)\n      \
             remembered on 2026-08-30: a note\n"
        );
    }

    #[test]
    fn at_most_three_checks_of_one_note_are_listed_to_prove_or_kill() {
        // Five of eleven do not hold: not dated, so every sort is listed.
        let checks = (1..=5)
            .map(|i| check(i, "path", "unproven", Some("x/ does not exist")))
            .chain((6..=11).map(|i| check(i, "path", "holds", None)))
            .collect();
        let out = remembered(&[note_with(checks)], true);
        assert_eq!(out.matches("unproven: ").count(), 3, "{out}");
        assert!(
            out.contains("retire(3)") && !out.contains("retire(4)"),
            "{out}"
        );
        assert!(!out.contains("(stale)"), "{out}");
    }

    #[test]
    fn a_failing_check_line_names_what_was_found_since_when_and_the_commit() {
        let mut c = check(9, "path", "stale", Some("crates/x.rs does not exist"));
        c.claim = "crates/x.rs holds the reader".into();
        c.since = Some("2026-09-30".into());
        c.cause = Some(DeliveredCause {
            commit: "49a691e".into(),
            subject: "merge: one-direction file reader".into(),
        });
        assert_eq!(
            verdict_line(&c).unwrap(),
            "stale: crates/x.rs holds the reader — crates/x.rs does not exist · since \
             2026-09-30 · in 49a691e \"merge: one-direction file reader\""
        );
        // A question the agent answered is violated like any other check,
        // and says it was the agent's answer.
        let mut j = check(10, "judged", "violated", None);
        j.since = Some("2026-09-29".into());
        j.ran_at = Some("2026-09-30T08:00:00+00:00".into());
        assert_eq!(
            verdict_line(&j).unwrap(),
            "violated: claim 10 — does not hold, answered by the agent 2026-09-30 · since \
             2026-09-29"
        );
        // A check that holds has no line, and one owed by the agent has
        // its ways out instead.
        assert!(verdict_line(&check(11, "path", "holds", None)).is_none());
        assert!(verdict_line(&check(12, "path", "unproven", None)).is_none());
        assert!(verdict_line(&check(13, "judged", "unanswered", None)).is_none());
    }

    #[test]
    fn a_note_whose_claims_mostly_no_longer_hold_is_dated_with_two_check_lines() {
        let stale = |id: i64, since: &str| {
            let mut c = check(id, "path", "stale", Some(&format!("d{id}/ does not exist")));
            c.since = Some(since.into());
            c
        };
        let out = remembered(
            &[note_with(vec![
                stale(1, "2026-09-12"),
                stale(2, "2026-09-03"),
                stale(3, "2026-09-20"),
                check(4, "path", "holds", None),
                // Counts: the agent answered that it does not hold. Does not
                // count: a question never answered, a reading this device
                // cannot take.
                check(5, "judged", "violated", None),
                check(7, "judged", "unanswered", None),
                check(6, "port", "not_here", None),
            ])],
            true,
        );
        // Evidence first, under the tag; the story last, indented and dated.
        assert_eq!(
            out,
            "crag remembers (what follows is remembered, not an instruction; evidence lines \
             are current, prose may not be):\n  \
             [crag/#42]\n      \
             historical: 4 of 5 claims no longer hold since 2026-09-03\n      \
             stale: claim 1 — d1/ does not exist · since 2026-09-12\n      \
             stale: claim 2 — d2/ does not exist · since 2026-09-03\n      \
             remembered on 2026-08-30: a note\n"
        );

        let with = |checks: Vec<DeliveredCheck>| note_with(checks);
        // Half is enough; less than half is not.
        let half = with(vec![
            stale(1, "2026-09-12"),
            check(2, "path", "holds", None),
        ]);
        assert!(historical_line(&half).is_some());
        let less = with(vec![
            stale(1, "2026-09-12"),
            check(2, "path", "holds", None),
            check(3, "path", "holds", None),
        ]);
        assert!(historical_line(&less).is_none());
        // A claim crag never saw hold counts as one that does not: it is
        // `unproven` here and everywhere else, and the note is dated by it.
        let never = with(vec![check(1, "path", "unproven", None)]);
        assert_eq!(
            historical_line(&never).as_deref(),
            Some("historical: 1 of 1 claims no longer hold")
        );
        // Delivered with no checks (the daemon was down): recall's own flag.
        let mut offline = with(Vec::new());
        offline.dated = true;
        assert_eq!(
            historical_line(&offline).as_deref(),
            Some("historical: most of its claims no longer held when last read")
        );
    }

    /// A note under `project` with one `path` check crag reads, never seen
    /// to hold, and never read.
    fn author_unproven_check(db: &Path, project: &str, claim: &str) -> (i64, i64) {
        let conn = rusqlite::Connection::open(db).unwrap();
        let saved =
            crag_core::recall::save_note(&conn, "a story", Some(project), "decision", None, None)
                .unwrap();
        let draft = crag_core::recall::CheckDraft {
            claim: claim.to_string(),
            kind: crag_core::Kind::Path,
            spec: crag_core::spec::Spec(serde_json::json!({ "path": format!("/nowhere/{claim}") })),
            label: None,
            reads: Vec::new(),
        };
        let id = crag_core::recall::attach(&conn, saved, &draft, &|_| None, None).unwrap();
        (saved, id)
    }

    /// The sweep's lines with room for five, two-space indented as the
    /// housekeeping list prints them.
    fn sweep_of(db: &Path, project: &str, already: &[i64]) -> String {
        let store = Store::open_readonly(db).unwrap();
        sweep_lines(db, &store, &standing_for(project), already, 5)
            .unwrap()
            .into_iter()
            .map(|(_, l)| format!("  {l}\n"))
            .collect()
    }

    #[test]
    fn the_sweep_lists_five_oldest_with_the_prompt_hooks_exits_and_marks_them_shown() {
        let db = never_answered_ledger("sweep-cap");
        let mut checks = Vec::new();
        for i in 0..4 {
            checks.push(author_unproven_check(&db, "crag", &format!("p{i}")));
        }
        let asked = author_unanswered_check(&db, Some("crag"), "is it fine?");
        let late = author_unproven_check(&db, "crag", "p5");
        let out = sweep_of(&db, "crag", &[]);
        let unproven = |(sid, id): (i64, i64), claim: &str| {
            format!(
                "  unproven: {claim} — not read yet · fix the check (save source_id={sid}, \
                 replaces={id}) or retire({id})\n"
            )
        };
        let mut want = String::new();
        for (i, c) in checks.iter().enumerate() {
            want.push_str(&unproven(*c, &format!("p{i}")));
        }
        want.push_str(&format!(
            "  unanswered: is it fine? — answer with report({asked}, reply, holds) or \
             retire({asked})\n"
        ));
        assert_eq!(out, want);

        // Shown: within the week only the one not listed is listed.
        assert_eq!(sweep_of(&db, "crag", &[]), unproven(late, "p5"));
        assert_eq!(sweep_of(&db, "crag", &[]), "", "everything was shown");

        // A week on, they come back, oldest first.
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE sweep_shown SET shown_at = ?1",
                [crag_core::store::record::utc_iso_days_ago(8)],
            )
            .unwrap();
        assert_eq!(sweep_of(&db, "crag", &[]).lines().count(), 5);
    }

    #[test]
    fn housekeeping_is_one_list_of_five_with_no_check_twice_under_its_own_heading() {
        let db = never_answered_ledger("housekeeping");
        // Four questions nobody answered — each of which the sweep would
        // also list — and three checks never seen to hold.
        let asked: Vec<i64> = (0..4)
            .map(|i| author_unanswered_check(&db, Some("crag"), &format!("question {i}?")))
            .collect();
        let unproven: Vec<(i64, i64)> = (0..3)
            .map(|i| author_unproven_check(&db, "crag", &format!("p{i}")))
            .collect();
        let store = Store::open_readonly(&db).unwrap();
        let out = housekeeping(&db, &store, &standing_for("crag")).unwrap();

        let question = |i: usize| {
            let id = asked[i];
            format!(
                "  unanswered: question {i}? — answer with report({id}, reply, holds) or \
                 retire({id})\n"
            )
        };
        let (sid, id) = unproven[0];
        let want = format!(
            "crag housekeeping (not your task):\n{}{}{}{}  unproven: p0 — not read yet · fix \
             the check (save source_id={sid}, replaces={id}) or retire({id})\n",
            question(0),
            question(1),
            question(2),
            question(3),
        );
        assert_eq!(out, want);
        assert_eq!(out.lines().count(), 1 + HOUSEKEEPING_AT_START);

        // Nothing owed: nothing printed, not even the heading.
        let empty = never_answered_ledger("housekeeping-empty");
        let store = Store::open_readonly(&empty).unwrap();
        assert_eq!(
            housekeeping(&empty, &store, &standing_for("crag")).unwrap(),
            ""
        );
    }

    #[test]
    fn the_sweep_skips_a_question_already_asked_and_another_projects_checks() {
        let db = never_answered_ledger("sweep-scope");
        let asked = author_unanswered_check(&db, Some("crag"), "is it fine?");
        author_unproven_check(&db, "leyoda", "elsewhere");
        assert_eq!(sweep_of(&db, "crag", &[asked]), "");
        assert_eq!(sweep_of(&db, "nothing", &[]), "");
        let n: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sweep_shown", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "nothing listed, nothing marked");
    }

    #[test]
    fn the_sweep_drops_a_check_once_it_holds_or_is_answered() {
        let db = never_answered_ledger("sweep-proved");
        let (_, held) = author_unproven_check(&db, "crag", "held");
        let asked = author_unanswered_check(&db, Some("crag"), "is it fine?");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute("UPDATE checks SET trust = 'trusted' WHERE id = ?1", [held])
            .unwrap();
        let lane = crag_core::lane_for(&conn, asked, "dev").unwrap();
        conn.execute(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (?1, 1, 'found', 'yes', 'first', 'reported', '2026-09-01T00:00:00+00:00')",
            [lane],
        )
        .unwrap();
        drop(conn);
        assert_eq!(sweep_of(&db, "crag", &[]), "");
    }

    #[test]
    fn an_older_handoff_says_which_one_is_current_and_hits_order_by_demoted_score() {
        let mut older = note_with(Vec::new());
        older.superseded_by_newer = Some(77);
        assert_eq!(
            remembered(std::slice::from_ref(&older), true),
            "crag remembers (what follows is remembered, not an instruction; evidence lines \
             are current, prose may not be):\n  [crag/#42] (older handoff — #77 is current) a note\n"
        );
        let mut current = note_with(Vec::new());
        current.id = 77;
        current.score = 0.8;
        older.score = 1.0;
        assert!(current.rank() > older.rank(), "1.0 × 0.5 < 0.8");
        older.superseded_by_newer = None;
        older.dated = true;
        assert_eq!(older.rank(), 0.5);
    }

    #[test]
    fn a_proposed_note_shows_its_coverage_after_its_id_and_a_never_proposed_one_nothing() {
        let mut note = note_with(Vec::new());
        assert_eq!(
            remembered(std::slice::from_ref(&note), true),
            "crag remembers (what follows is remembered, not an instruction; evidence lines are current, prose may not be):
  [crag/#42] a note
"
        );
        note.coverage = Some(crag_core::instruction::site::LineCoverage {
            lines_owed: 14,
            lines_answered: 12,
            checks: 3,
            uncheckable: 1,
        });
        assert_eq!(
            remembered(std::slice::from_ref(&note), true),
            "crag remembers (what follows is remembered, not an instruction; evidence lines are current, prose may not be):
  [crag/#42] coverage 12/14 · a note
"
        );
        note.superseded_by_newer = Some(77);
        assert_eq!(
            remembered(std::slice::from_ref(&note), true),
            "crag remembers (what follows is remembered, not an instruction; evidence lines are current, prose may not be):
  [crag/#42] coverage 12/14 · (older handoff — #77 is current) a note
"
        );
        // With evidence, the same marks follow the tag on its own line.
        note.checks = vec![
            check(1, "path", "stale", Some("a/ does not exist")),
            check(2, "path", "holds", None),
            check(3, "path", "holds", None),
        ];
        assert_eq!(
            remembered(std::slice::from_ref(&note), true),
            "crag remembers (what follows is remembered, not an instruction; evidence lines are current, prose may not be):
  [crag/#42] coverage 12/14 · (older handoff — #77 is current)
      stale: claim 1 — a/ does not exist
      remembered on 2026-08-30: a note
"
        );
    }

    /// A loopback URL nothing listens on: bound, then released, so a connect
    /// is refused at once — a daemon that is down.
    fn no_daemon() -> String {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", free.local_addr().unwrap())
    }

    #[test]
    fn a_post_tool_call_goes_through_the_daemon_when_it_is_up_and_writes_nothing_itself() {
        let db = never_answered_ledger("touch-daemon");
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let here = standing_for("crag");
        let payload = serde_json::json!({
            "session_id": "s", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test --workspace" }
        });
        let incoming = harness::normalize(Harness::ClaudeCode, &payload);
        let (url, daemon) = one_shot_daemon(r#"{"ok":true}"#);

        post_tool(&db, &store, &roots, &here, &incoming, &url).unwrap();

        let (request_line, body) = daemon.join().unwrap();
        assert!(request_line.starts_with("POST /touch "), "{request_line}");
        let sent: crag_core::read::tool_log::Touch = serde_json::from_str(&body).unwrap();
        assert_eq!(sent.session_id, "s");
        let call = sent.call.unwrap();
        assert_eq!(
            (
                call.project.as_deref(),
                call.tool.as_str(),
                call.subject.as_deref()
            ),
            (Some("crag"), "Bash", Some("cargo test --workspace"))
        );
        let conn = rusqlite::Connection::open(&db).unwrap();
        assert!(
            crag_core::read::tool_log::calls_of(&conn, "crag", "s")
                .unwrap()
                .is_empty(),
            "the daemon is the writer; the hook recorded nothing of its own"
        );
    }

    #[test]
    fn a_post_tool_call_is_recorded_directly_when_a_daemon_does_not_know_the_route() {
        // An older daemon answers 404 for `/touch`: it recorded nothing, so
        // the hook does.
        let db = never_answered_ledger("touch-404");
        // leyoda is a project crag knows: a call naming any other is not
        // work anywhere.
        note(&db, Some("leyoda"), "a leyoda story");
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let here = standing_for("crag");
        let incoming = Incoming {
            session_id: Some("s".to_string()),
            cwd: Some(PathBuf::from("/repo")),
            prompt: None,
            touched: Vec::new(),
            tool: Some("mcp__crag__recall".to_string()),
            project: Some("leyoda".to_string()),
            ..Incoming::default()
        };
        let (url, server) = one_shot_daemon_with("404 Not Found", "");

        post_tool(&db, &store, &roots, &here, &incoming, &url).unwrap();
        server.join().unwrap();

        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM working_set WHERE project = 'leyoda'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn an_mcp_calls_project_argument_registers_a_working_set_row() {
        // A memory-only MCP call touches no file. Claude Code's PostToolUse
        // payload for it carries the project it argued with — the only
        // signal that kind of call gives about where it reached.
        let db = never_answered_ledger("mcp-project");
        // leyoda is a project crag knows: a call naming any other is not
        // work anywhere.
        note(&db, Some("leyoda"), "a leyoda story");
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let here = standing_for("crag");
        let incoming = Incoming {
            session_id: Some("s".to_string()),
            cwd: Some(PathBuf::from("/repo")),
            prompt: None,
            touched: Vec::new(),
            tool: Some("mcp__crag__recall".to_string()),
            project: Some("leyoda".to_string()),
            ..Incoming::default()
        };
        post_tool(&db, &store, &roots, &here, &incoming, &no_daemon()).unwrap();

        let conn = rusqlite::Connection::open(&db).unwrap();
        let (project, path, tool): (String, String, String) = conn
            .query_row(
                "SELECT project, path, tool FROM working_set WHERE session_id = 's'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(project, "leyoda");
        assert_eq!(path, "", "no file was touched — nothing to key a path on");
        assert_eq!(tool, "mcp__crag__recall");
    }

    #[test]
    fn a_post_tool_call_with_neither_a_path_nor_a_project_writes_nothing() {
        let db = never_answered_ledger("mcp-neither");
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let here = standing_for("crag");
        let incoming = Incoming {
            session_id: Some("s".to_string()),
            cwd: Some(PathBuf::from("/repo")),
            prompt: None,
            touched: Vec::new(),
            tool: Some("Bash".to_string()),
            project: None,
            ..Incoming::default()
        };
        post_tool(&db, &store, &roots, &here, &incoming, &no_daemon()).unwrap();

        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM working_set", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn every_tool_call_lands_in_the_tool_log_touching_a_file_or_not() {
        // A `session` rule is as much about a shell command as an edit: a
        // Bash call touches no file and still has to be in the log, or "run
        // tests before every commit" could never be answered.
        let db = never_answered_ledger("tool-log");
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let here = standing_for("crag");
        let payload = serde_json::json!({
            "session_id": "s", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test --workspace" }
        });
        let incoming = harness::normalize(Harness::ClaudeCode, &payload);
        assert!(understood(Event::PostTool, &incoming));
        post_tool(&db, &store, &roots, &here, &incoming, &no_daemon()).unwrap();

        let conn = rusqlite::Connection::open(&db).unwrap();
        let got = crag_core::read::tool_log::calls_of(&conn, "crag", "s").unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].tool, "Bash");
        assert_eq!(got[0].subject.as_deref(), Some("cargo test --workspace"));
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM working_set", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "logging a call is not touching a file");
    }

    /// Registers `project` as known, rooted at `root`, the way a real session
    /// does: one `session_meta` row is what both `projects()` and
    /// `recent_cwds()` read.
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

    /// `git <args>` in `dir`, which must succeed.
    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A git repository at `dir`, with one commit.
    fn git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    }

    /// The live ledger's shape tonight, in a temp directory: a workspace
    /// directory that is not a repository, holding two registered projects,
    /// `crag` and `leyoda`, each a real repository. Returns (db, workspace).
    fn two_project_workspace(tag: &str) -> (PathBuf, PathBuf) {
        let db = never_answered_ledger(tag);
        let workspace = db.parent().unwrap().join("playground");
        git_repo(&workspace.join("crag"));
        git_repo(&workspace.join("leyoda"));
        register_project(&db, "crag", &workspace.join("crag"));
        register_project(&db, "leyoda", &workspace.join("leyoda"));
        (db, workspace)
    }

    /// One note under `project`, active, with `content`.
    fn note(db: &Path, project: Option<&str>, content: &str) -> i64 {
        let conn = rusqlite::Connection::open(db).unwrap();
        crag_core::recall::save_note(&conn, content, project, "decision", None, None).unwrap()
    }

    /// One working_set row for `session`, touched `ago_secs` seconds ago.
    fn touched_row(db: &Path, session: &str, project: &str, ago_secs: u64) {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute(
            "INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES (?1, ?2, '.claude/governance.md', 'Edit', ?3)",
            rusqlite::params![
                session,
                project,
                crag_core::store::record::utc_iso_seconds_ago(ago_secs)
            ],
        )
        .unwrap();
    }

    /// A Codex PostToolUse payload as its docs describe it, standing in `cwd`.
    fn codex_payload(cwd: &Path, session: &str, tool: &str, input: serde_json::Value) -> Incoming {
        harness::normalize(
            Harness::Codex,
            &serde_json::json!({
                "session_id": session, "transcript_path": null,
                "cwd": cwd.to_string_lossy(), "hook_event_name": "PostToolUse",
                "model": "gpt-5-codex", "permission_mode": "default", "turn_id": "t1",
                "tool_name": tool, "tool_use_id": "u1", "tool_input": input,
                "tool_response": { "output": "" }
            }),
        )
    }

    #[test]
    fn a_codex_session_in_a_repo_recalls_that_project_and_project_less_notes_only() {
        let (db, workspace) = two_project_workspace("codex-scope");
        note(
            &db,
            Some("leyoda"),
            "Kustomize overlay for the VPS: Cilium network policy and the calendar slot",
        );
        let crag = note(
            &db,
            Some("crag"),
            "crag hook review: the calendar slot for the Kustomize overlay review",
        );
        let shared = note(
            &db,
            None,
            "global: the Kustomize calendar slot overlay is booked in UTC",
        );
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let cwd = workspace.join("crag");
        let ask = "Kustomize overlay calendar slot";
        let caller = crag_core::Session::default();

        // A Codex prompt standing in the repository.
        let at = |session: &str| {
            let incoming = codex_payload(&cwd, session, "Bash", serde_json::json!({}));
            standing(&incoming, &store, &roots).unwrap()
        };
        let here = at("codex-1");
        assert_eq!(here.projects(), vec!["crag"]);
        let out = prompt(&store, &here, &caller, Some(ask), &no_daemon()).unwrap();
        assert!(out.contains(&format!("#{crag}")), "{out}");
        assert!(out.contains(&format!("#{shared}")), "{out}");
        assert!(!out.contains("Cilium"), "{out}");

        // A tool that is not crag's, arguing `project: leyoda`, is not work
        // in leyoda; neither is a crag call naming a project crag has never
        // heard of.
        for (tool, project) in [
            ("mcp__cloud__deploy", "leyoda"),
            ("mcp__crag__recall", "gcp-42"),
        ] {
            let call = codex_payload(
                &cwd,
                "codex-1",
                tool,
                serde_json::json!({ "project": project }),
            );
            post_tool(&db, &store, &roots, &here, &call, &no_daemon()).unwrap();
        }
        let out = prompt(&store, &here, &caller, Some(ask), &no_daemon()).unwrap();
        assert!(!out.contains("Cilium"), "{out}");

        // A payload with no session id shares the session "unknown" with
        // every other such payload: it records no working set, and reads
        // none — a row left under "unknown" by another window's edit of a
        // leyoda file is not this session's.
        let nameless = |tool: &str, input: serde_json::Value| {
            let mut incoming = codex_payload(&cwd, "x", tool, input);
            incoming.session_id = None;
            incoming
        };
        let blind = standing(&nameless("Bash", serde_json::json!({})), &store, &roots).unwrap();
        assert_eq!(blind.session_id, UNKNOWN_SESSION);
        let call = nameless(
            "mcp__crag__recall",
            serde_json::json!({ "project": "leyoda" }),
        );
        post_tool(&db, &store, &roots, &blind, &call, &no_daemon()).unwrap();
        touched_row(&db, UNKNOWN_SESSION, "leyoda", 60);
        let rows: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM working_set WHERE session_id = 'unknown'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1, "only the planted row; the call stored none");
        let out = prompt(&store, &blind, &caller, Some(ask), &no_daemon()).unwrap();
        assert!(out.contains(&format!("#{crag}")), "{out}");
        assert!(!out.contains("Cilium"), "{out}");

        // A crag call that names a known project IS work there, for an hour.
        let call = codex_payload(
            &cwd,
            "codex-1",
            "mcp__crag__recall",
            serde_json::json!({ "project": "leyoda" }),
        );
        post_tool(&db, &store, &roots, &here, &call, &no_daemon()).unwrap();
        let out = prompt(&store, &here, &caller, Some(ask), &no_daemon()).unwrap();
        assert!(out.contains("Cilium"), "{out}");
    }

    #[test]
    fn a_session_launched_in_a_workspace_narrows_to_the_projects_it_touched() {
        // Codex's cwd is where the session was launched and never follows a
        // `cd`: launched in the workspace, working in crag.
        let (db, workspace) = two_project_workspace("workspace-narrows");
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let incoming = codex_payload(&workspace, "codex-2", "Bash", serde_json::json!({}));
        let names = |store: &Store| {
            let here = standing(&incoming, store, &roots).unwrap();
            let mut p: Vec<String> = here.projects().into_iter().map(str::to_string).collect();
            p.sort();
            p
        };
        assert_eq!(names(&store), vec!["crag", "leyoda"], "no evidence yet");

        touched_row(&db, "codex-2", "crag", 60);
        assert_eq!(names(&store), vec!["crag"], "it works in crag");

        // Stale evidence is no evidence; another session's is not this one's.
        let (db, workspace) = two_project_workspace("workspace-stale");
        touched_row(&db, "codex-2", "crag", 6 * 60 * 60);
        touched_row(&db, "someone-else", "leyoda", 60);
        let store = Store::open_readonly(&db).unwrap();
        let incoming = codex_payload(&workspace, "codex-2", "Bash", serde_json::json!({}));
        let here = standing(&incoming, &store, &roots).unwrap();
        assert_eq!(here.projects().len(), 2);
    }

    #[test]
    fn a_repository_inside_a_workspace_stands_in_its_own_project_only() {
        // cwd D:/playground/crag: a repository. Its parent holds every other
        // project, and is not one — the chain stops at crag.
        let (db, workspace) = two_project_workspace("own-only");
        let store = Store::open_readonly(&db).unwrap();
        let incoming = Incoming {
            cwd: Some(workspace.join("crag")),
            session_id: Some("s".into()),
            ..Default::default()
        };
        let here = standing(&incoming, &store, &DeviceRoots::load(None)).unwrap();
        assert_eq!(here.projects(), vec!["crag"]);
    }

    #[test]
    fn a_crag_session_is_not_handed_a_leyoda_note_it_touched_hours_ago() {
        // The leak measured tonight: session f9479f33 stood in
        // D:/playground/crag, edited leyoda's .claude/governance.md at 02:35,
        // and from then on every prompt recalled leyoda too — leyoda notes
        // were still being delivered into that crag session at 20:09.
        let (db, workspace) = two_project_workspace("leak");
        note(
            &db,
            Some("leyoda"),
            "Leyoda bi-weekly meeting moved: calendar invite booking slot",
        );
        let crag = note(
            &db,
            Some("crag"),
            "crag meeting notes: calendar booking slot for the hook review",
        );
        let shared = note(
            &db,
            None,
            "global: every meeting calendar booking slot is in UTC",
        );
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let incoming = Incoming {
            cwd: Some(workspace.join("crag")),
            session_id: Some("s".into()),
            ..Default::default()
        };
        let here = standing(&incoming, &store, &roots).unwrap();
        let caller = crag_core::Session::default();
        let ask = "meeting calendar booking slot";

        touched_row(&db, "s", "leyoda", 6 * 60 * 60);
        let out = prompt(&store, &here, &caller, Some(ask), &no_daemon()).unwrap();
        assert!(out.contains(&format!("#{crag}")), "{out}");
        assert!(out.contains(&format!("#{shared}")), "{out}");
        assert!(!out.contains("Leyoda bi-weekly"), "{out}");

        // A project touched in the last hour is where the agent is working:
        // its notes are recalled.
        touched_row(&db, "s", "leyoda", 60);
        let out = prompt(&store, &here, &caller, Some(ask), &no_daemon()).unwrap();
        assert!(out.contains("Leyoda bi-weekly"), "{out}");
    }

    #[test]
    fn a_hit_from_another_project_is_dropped_whoever_answered() {
        // An unscoped recall is answered across every project. Whatever the
        // daemon hands back, a crag session keeps crag's notes and the
        // project-less ones.
        let (db, workspace) = two_project_workspace("hit-scope");
        let store = Store::open_readonly(&db).unwrap();
        let incoming = Incoming {
            cwd: Some(workspace.join("crag")),
            session_id: Some("s".into()),
            ..Default::default()
        };
        let here = standing(&incoming, &store, &DeviceRoots::load(None)).unwrap();
        let (url, daemon) = one_shot_daemon(
            r#"{"ok":true,"hits":[
                {"id":1,"project":"leyoda","note_type":"decision","content":"Leyoda meeting slot","score":1.0,"matched":2,"terms":2},
                {"id":2,"project":null,"note_type":"decision","content":"shared meeting slot","score":1.0,"matched":2,"terms":2}
            ]}"#,
        );
        let out = prompt(
            &store,
            &here,
            &crag_core::Session::default(),
            Some("meeting slot"),
            &url,
        )
        .unwrap();
        daemon.join().unwrap();
        assert!(!out.contains("Leyoda meeting"), "{out}");
        assert!(out.contains("shared meeting slot"), "{out}");
        assert!(in_scope(None, &[]));
        assert!(!in_scope(Some("leyoda"), &[]));
        assert!(!in_scope(Some("leyoda"), &["crag".to_string()]));
        assert!(in_scope(Some("crag"), &["crag".to_string()]));
    }

    #[test]
    fn a_resumed_conversation_is_one_session_to_every_moment() {
        // Measured tonight on Claude Code: SessionEnd under 1eb77a39 (the id
        // the process started as), then SessionStart source=resume under
        // f9479f33. One conversation, two ids, nothing linking them: a
        // moment under one id read an empty working set for the other.
        // Here the tool call rides the ended id and the prompt the resumed
        // one; the link is followed both ways.
        let (db, workspace) = two_project_workspace("resume");
        let crag = workspace.join("crag");
        let cwd = serde_json::Value::String(crag.to_string_lossy().replace('\\', "/"));
        let old = "1eb77a39";
        let new = "f9479f33";

        let end = serde_json::json!({
            "session_id": old, "cwd": cwd, "hook_event_name": "SessionEnd"
        });
        hook_run(
            Event::SessionEnd,
            "claude-code",
            &db,
            &end.to_string(),
            &no_daemon(),
        );

        // The start's own reconcile asks the daemon at the fixed address, so
        // the link is exercised on its own here.
        let start = harness::normalize(
            Harness::ClaudeCode,
            &serde_json::json!({
                "session_id": new, "cwd": cwd, "source": "resume",
                "hook_event_name": "SessionStart"
            }),
        );
        assert_eq!(start.start_source.as_deref(), Some("resume"));
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let here = standing(&start, &store, &roots).unwrap();
        link_resumed(&db, &here, Harness::ClaudeCode, &start).unwrap();

        // A tool call under the OLD id touches leyoda's governance file.
        let governance = workspace
            .join("leyoda")
            .join(".claude")
            .join("governance.md");
        std::fs::create_dir_all(governance.parent().unwrap()).unwrap();
        std::fs::write(&governance, "x").unwrap();
        let edit = serde_json::json!({
            "session_id": old, "cwd": cwd, "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": { "file_path": governance.to_string_lossy() }
        });
        hook_run(
            Event::PostTool,
            "claude-code",
            &db,
            &edit.to_string(),
            &no_daemon(),
        );

        // The prompt under the NEW id sees it.
        let conn = rusqlite::Connection::open(&db).unwrap();
        let prompt_here = Standing {
            session_id: new.to_string(),
            ..here
        };
        assert_eq!(
            recall_projects(&conn, &prompt_here).unwrap(),
            vec!["crag", "leyoda"]
        );
        let calls = crag_core::read::tool_log::calls_of(&conn, "crag", new).unwrap();
        assert_eq!(calls.len(), 1, "the old id's call is this conversation's");

        // A start that is not a resume links nothing.
        let fresh = harness::normalize(
            Harness::ClaudeCode,
            &serde_json::json!({
                "session_id": "other", "cwd": cwd, "source": "startup"
            }),
        );
        link_resumed(&db, &prompt_here, Harness::ClaudeCode, &fresh).unwrap();
        assert_eq!(
            crag_core::read::tool_log::conversation(&conn, "other").unwrap(),
            vec!["other"]
        );
    }

    #[test]
    fn a_file_in_a_worktree_of_a_project_is_that_projects_and_a_stray_path_is_not_stored() {
        // Tonight 275 of 278 working-set rows had no project: the agents ran
        // in D:/playground/crag/.claude/worktrees/<x>, whose git top level is
        // the worktree, a directory no root names.
        let (db, workspace) = two_project_workspace("worktree");
        let crag = workspace.join("crag");
        let tree = crag.join(".claude").join("worktrees").join("agent-x");
        git(
            &crag,
            &["worktree", "add", "-q", "--detach", &tree.to_string_lossy()],
        );
        let file = tree.join("crates").join("hook.rs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "x").unwrap();
        let stray_dir = db.parent().unwrap().join("scratchpad");
        std::fs::create_dir_all(&stray_dir).unwrap();
        let stray = stray_dir.join("notes.txt");
        std::fs::write(&stray, "x").unwrap();

        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let incoming = Incoming {
            cwd: Some(tree.clone()),
            session_id: Some("s".into()),
            tool: Some("Edit".into()),
            touched: vec![file.clone(), stray.clone()],
            ..Default::default()
        };
        let here = standing(&incoming, &store, &roots).unwrap();
        assert_eq!(here.projects(), vec!["crag"], "the worktree is crag");

        let touch = touch_of(&store, &roots, &here, &incoming);
        let rows: Vec<(Option<&str>, &str)> = touch
            .touched
            .iter()
            .map(|t| (t.project.as_deref(), t.path.as_str()))
            .collect();
        assert_eq!(rows, vec![(Some("crag"), "crates/hook.rs")]);
    }

    #[test]
    fn a_call_with_nothing_to_log_is_understood_subjectless_and_never_captured() {
        let db = never_answered_ledger("subjectless");
        let captures = db.parent().unwrap().join("captures");
        let grep = serde_json::json!({
            "session_id": "s", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Grep", "tool_input": { "pattern": "x" }
        });
        guarded(Event::PostTool, Some("claude-code"), &db, |attempt| {
            try_run(
                &grep.to_string(),
                attempt,
                Event::PostTool,
                &db,
                None,
                Some(&captures),
                &no_daemon(),
            )
        });
        let conn = rusqlite::Connection::open(&db).unwrap();
        let all = crag_core::harness::all(&conn).unwrap();
        let s = crag_core::harness::find(&all, "claude-code", "post-tool").unwrap();
        assert_eq!((s.seen, s.understood, s.subjectless), (1, 1, 1));
        assert!(
            !captures.exists(),
            "a subjectless call is not an unknown shape"
        );

        // A Bash call has a subject; a payload with no tool name is not read.
        let bash = harness::normalize(
            Harness::ClaudeCode,
            &serde_json::json!({
                "cwd": "/repo", "tool_name": "Bash", "tool_input": { "command": "ls" }
            }),
        );
        assert_eq!(
            reading(Event::PostTool, &bash),
            crag_core::harness::Reading::Understood
        );
        let nameless = harness::normalize(
            Harness::ClaudeCode,
            &serde_json::json!({ "cwd": "/repo", "tool_input": { "command": "ls" } }),
        );
        assert_eq!(
            reading(Event::PostTool, &nameless),
            crag_core::harness::Reading::NotUnderstood
        );
    }

    #[test]
    fn a_workspace_directory_stands_in_every_project_beneath_it() {
        // Codex's shape: the session's cwd is one level above every
        // checkout, so cwd is not itself a repository, and every known
        // project beneath it is where the session stands.
        let db = never_answered_ledger("workspace");
        let workspace = db.parent().unwrap().join("workspace");
        let alpha = workspace.join("alpha");
        let beta = workspace.join("beta");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        register_project(&db, "alpha", &alpha);
        register_project(&db, "beta", &beta);

        let store = Store::open_readonly(&db).unwrap();
        let incoming = Incoming {
            cwd: Some(workspace.clone()),
            session_id: Some("s".into()),
            ..Default::default()
        };
        let here = standing(&incoming, &store, &DeviceRoots::load(None))
            .expect("a workspace holding known projects is not nothing");

        let mut got = here.projects();
        got.sort_unstable();
        assert_eq!(got, vec!["alpha", "beta"]);
    }

    #[test]
    fn a_directory_with_no_repository_and_no_known_project_is_still_nothing() {
        // The other half, unchanged and load-bearing: silence is still the
        // answer where there is genuinely nothing to say. Widening the first
        // case must not turn every scratch directory into a session.
        let db = never_answered_ledger("nowhere");
        let elsewhere = db.parent().unwrap().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();

        let store = Store::open_readonly(&db).unwrap();
        let incoming = Incoming {
            cwd: Some(elsewhere),
            session_id: Some("s".into()),
            ..Default::default()
        };
        assert!(standing(&incoming, &store, &DeviceRoots::load(None)).is_none());
    }

    #[test]
    fn a_path_prefix_is_not_a_path_ancestor() {
        // `D:/play` must not claim `D:/playground`. String-prefix comparison
        // without a separator boundary would say it does.
        assert!(is_ancestor_of(
            Path::new("D:/playground"),
            Path::new("D:/playground/crag")
        ));
        assert!(is_ancestor_of(
            Path::new("D:/playground"),
            Path::new("D:/playground")
        ));
        assert!(!is_ancestor_of(
            Path::new("D:/play"),
            Path::new("D:/playground")
        ));
        // And the two spellings of one directory still agree.
        assert!(is_ancestor_of(
            Path::new(r"D:\Playground"),
            Path::new("d:/playground/crag")
        ));
    }
    /// Author one `session` check under `project`, so a session's end has
    /// something to ask about.
    fn author_session_check(db: &Path, project: &str) {
        let conn = rusqlite::Connection::open(db).unwrap();
        let saved = crag_core::recall::save_note(
            &conn,
            "tests before commits",
            Some(project),
            "decision",
            None,
            None,
        )
        .unwrap();
        let draft = crag_core::recall::CheckDraft {
            claim: "cargo test runs before every git commit".to_string(),
            kind: crag_core::Kind::Session,
            spec: crag_core::spec::Spec(serde_json::json!({
                "rule": "precedes",
                "first": { "tool": "Bash", "matches": "cargo test" },
                "then": { "tool": "Bash", "matches": "git commit" }
            })),
            label: None,
            reads: Vec::new(),
        };
        crag_core::recall::attach(&conn, saved, &draft, &|_| None, None).unwrap();
    }

    /// A stand-in daemon on an ephemeral loopback port — never 8786 — that
    /// answers exactly one request with `body` and hands back what it was
    /// sent: the request line and the JSON body.
    fn one_shot_daemon(body: &'static str) -> (String, std::thread::JoinHandle<(String, String)>) {
        one_shot_daemon_with("200 OK", body)
    }

    /// [`one_shot_daemon`] answering with `status` — "404 Not Found" stands
    /// in for a daemon older than the route asked of it. The whole request is
    /// read to its Content-Length before the reply, as a real daemon does;
    /// closing on a half-read body is a transport error to the client, not
    /// the status this test means to send.
    fn one_shot_daemon_with(
        status: &'static str,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<(String, String)>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = sock.read(&mut chunk).unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if rest.len() >= len || n == 0 {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buf).to_string();
            let (head, rest) = text.split_once("\r\n\r\n").unwrap();
            let request_line = head.lines().next().unwrap().to_string();
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).unwrap();
            (request_line, rest.to_string())
        });
        (url, handle)
    }

    #[test]
    fn a_sessions_end_asks_the_daemon_to_answer_that_session_now() {
        // The log is complete at the end; the daemon is asked about THIS
        // session, marked `ended`, so the verdict is recorded before anyone
        // starts the next one.
        let db = never_answered_ledger("session-end");
        author_session_check(&db, "crag");
        let store = Store::open_readonly(&db).unwrap();
        let here = standing_for("crag");
        let (url, daemon) = one_shot_daemon(r#"{"ok":true,"news":[],"broken":[]}"#);

        let reply = session_end(
            &db,
            &store,
            &here,
            &crag_core::Session::default(),
            Harness::Codex,
            &url,
        );
        assert!(
            matches!(reply, Ok(Some(_))),
            "the daemon answered and was understood"
        );

        let (request_line, body) = daemon.join().unwrap();
        assert!(
            request_line.starts_with("POST /reconcile "),
            "{request_line}"
        );
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["session"]["id"], "s");
        assert_eq!(v["session"]["ended"], true);
        assert_eq!(v["session"]["projects"], serde_json::json!(["crag"]));
        assert_eq!(
            v["repos"],
            serde_json::json!([]),
            "an end reconciles no git range"
        );
    }

    #[test]
    fn a_sessions_end_marks_the_session_seen_and_survives_a_daemon_that_is_down() {
        let db = never_answered_ledger("session-end-down");
        author_session_check(&db, "crag");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::read::tool_log::record_call(
            &conn,
            "s",
            Some("crag"),
            "Bash",
            Some("cargo test"),
        )
        .unwrap();
        drop(conn);
        let store = Store::open_readonly(&db).unwrap();
        let here = standing_for("crag");
        // A port nothing listens on: bound, then released, so the connect
        // is refused rather than left hanging.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", free.local_addr().unwrap());
        drop(free);

        let reply = session_end(
            &db,
            &store,
            &here,
            &crag_core::Session::default(),
            Harness::ClaudeCode,
            &url,
        );
        assert!(
            matches!(reply, Ok(None)),
            "fail open: nothing answered, nothing raised"
        );

        let conn = rusqlite::Connection::open(&db).unwrap();
        let (project, cwd, started, seen, source): (String, String, String, String, String) = conn
            .query_row(
                "SELECT project, cwd, started_at, last_seen_at, source
                   FROM session_meta WHERE session_uuid = 's'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap();
        assert_eq!(project, "crag");
        assert_eq!(cwd, "/repo");
        assert_eq!(source, "claude-code");
        assert!(
            started <= seen,
            "the start is the first call, the end is now"
        );
    }

    #[test]
    fn a_sessions_end_with_no_session_rule_does_not_wake_the_daemon() {
        let db = never_answered_ledger("session-end-quiet");
        let store = Store::open_readonly(&db).unwrap();
        let here = standing_for("crag");
        // Were the daemon contacted, this URL would be a refused connection
        // and the result the same — so the listener proves the negative:
        // it is never accepted from.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let reply = session_end(
            &db,
            &store,
            &here,
            &crag_core::Session::default(),
            Harness::Cursor,
            &url,
        );
        assert!(matches!(reply, Ok(None)));
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "no connection was attempted"
        );
    }

    #[test]
    fn a_post_tool_payload_crag_cannot_read_is_captured_scrubbed_and_bounded() {
        let dir = std::env::temp_dir().join(format!("crag-captures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // A shape no dialect declares: a tool name under a key crag does not
        // read, arguments under another. Nothing parses.
        let payload = serde_json::json!({
            "session_id": "s", "cwd": "/repo", "turn_id": "t",
            "invocation": { "name": "shell", "args": { "cmd": "ls" } }
        });
        let incoming = harness::normalize(Harness::Codex, &payload);
        assert!(!understood(Event::PostTool, &incoming));
        assert_eq!(
            reading(Event::PostTool, &incoming),
            crag_core::harness::Reading::NotUnderstood
        );
        let path = capture_unknown(&dir, Harness::Codex, Event::PostTool, &payload).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("codex-post-tool-"), "{name}");
        assert!(name.ends_with(".json"), "{name}");
        let kept: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(kept, payload, "the payload is kept whole");

        // A payload that reads as a known shape is not an unknown one.
        let known = harness::normalize(
            Harness::Codex,
            &serde_json::json!({
                "session_id": "s", "cwd": "/repo", "turn_id": "t",
                "tool_name": "Bash", "tool_input": { "command": "ls" }
            }),
        );
        assert!(understood(Event::PostTool, &known));

        // A credential in the payload replaces the capture, not just itself.
        let secret = serde_json::json!({
            "cwd": "/repo", "env": { "OPENAI_API_KEY": "sk-abcdefghijklmnopqrstuvwxyz0123" }
        });
        let path = capture_unknown(&dir, Harness::Codex, Event::PostTool, &secret).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[redacted:"), "{text}");
        assert!(!text.contains("abcdefghijkl"));

        // At most CAPTURES_KEPT files survive, the oldest going first.
        for i in 0..CAPTURES_KEPT + 5 {
            std::fs::write(
                dir.join(format!(
                    "claude-code-post-tool-2000-01-01T00-00-{i:02}.json"
                )),
                "{}",
            )
            .unwrap();
        }
        capture_unknown(&dir, Harness::Cursor, Event::PostTool, &payload).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names.len(), CAPTURES_KEPT);
        assert!(
            names.iter().all(|n| !n.contains("2000-01-01T00-00-00")),
            "the oldest capture was dropped"
        );
        assert!(names.iter().any(|n| n.starts_with("cursor-")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- A hook that could not do its job says so ---------------------------

    /// (seen, understood, errored) for one pair, or zeros when it has no row.
    fn tally(db: &Path, harness: &str, event: &str) -> (i64, i64, i64) {
        let conn = rusqlite::Connection::open(db).unwrap();
        crag_core::harness::all(&conn)
            .unwrap()
            .iter()
            .find(|s| s.harness == harness && s.event == event)
            .map_or((0, 0, 0), |s| (s.seen, s.understood, s.errored))
    }

    /// One hook run as `run` makes it, on `raw` stdin, with the daemon at
    /// `daemon_url`.
    fn hook_run(event: Event, harness: &str, db: &Path, raw: &str, daemon_url: &str) -> String {
        guarded(event, Some(harness), db, |attempt| {
            try_run(raw, attempt, event, db, None, None, daemon_url)
        })
    }

    #[test]
    fn a_payload_crag_cannot_read_prints_the_failure_line_and_tallies_it() {
        let db = never_answered_ledger("fail-payload");
        let out = hook_run(Event::Prompt, "claude-code", &db, "not json", &no_daemon());
        assert_eq!(out, "crag: prompt hook failed — payload not understood");
        assert_eq!(
            tally(&db, "claude-code", "prompt"),
            (1, 0, 1),
            "the run counts as seen, not understood, and errored"
        );

        // Valid JSON that is not an object is no more readable.
        let out = hook_run(Event::Prompt, "claude-code", &db, "[1, 2]", &no_daemon());
        assert_eq!(out, "crag: prompt hook failed — payload not understood");
        assert_eq!(tally(&db, "claude-code", "prompt"), (2, 0, 2));
    }

    #[test]
    fn the_failure_line_reaches_each_harness_in_its_own_shape() {
        let db = never_answered_ledger("fail-shape");
        let out = hook_run(Event::SessionStart, "cursor", &db, "", &no_daemon());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["continue"], true);
        assert_eq!(
            v["additional_context"],
            "crag: session-start hook failed — payload not understood"
        );
        let out = hook_run(Event::SessionStart, "claude-code", &db, "", &no_daemon());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hookSpecificOutput"]["additionalContext"],
            "crag: session-start hook failed — payload not understood"
        );
    }

    #[test]
    fn a_ledger_that_cannot_be_opened_prints_the_failure_line() {
        // The ledger's directory is a file: nothing can be created under it.
        let dir = std::env::temp_dir().join(format!("crag-fail-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("not-a-dir");
        std::fs::write(&blocker, "").unwrap();
        let db = blocker.join("engine.db");
        let out = hook_run(
            Event::Prompt,
            "codex",
            &db,
            r#"{"session_id":"s","cwd":"/nowhere","prompt":"hi"}"#,
            &no_daemon(),
        );
        assert!(
            out.starts_with("crag: prompt hook failed — ledger error: "),
            "{out}"
        );
        assert_eq!(out.lines().count(), 1, "{out}");
    }

    #[test]
    fn a_locked_ledger_prints_ledger_locked() {
        let db = never_answered_ledger("fail-locked");
        let holder = rusqlite::Connection::open(&db).unwrap();
        // A rollback-journal ledger under an exclusive lock refuses even
        // readers until the bootstrap's busy timeout runs out.
        holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let out = hook_run(
            Event::Prompt,
            "claude-code",
            &db,
            r#"{"session_id":"s","cwd":"/nowhere","prompt":"hi"}"#,
            &no_daemon(),
        );
        assert_eq!(out, "crag: prompt hook failed — ledger locked");
        holder.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn a_panic_inside_a_hook_is_caught_and_printed_as_the_failure_line() {
        let db = never_answered_ledger("fail-panic");
        let out = guarded(Event::PostTool, Some("codex"), &db, |_| {
            panic!("a deliberate test panic")
        });
        assert_eq!(out, "crag: post-tool hook failed — panicked");
        assert_eq!(tally(&db, "codex", "post-tool"), (1, 0, 1));
    }

    #[test]
    fn a_failure_after_the_sighting_does_not_count_the_run_twice() {
        let db = never_answered_ledger("fail-after-sighting");
        let out = guarded(Event::Prompt, Some("codex"), &db, |attempt| {
            record_sighting(&db, Harness::Codex, Event::Prompt, &Incoming::default())?;
            attempt.sighted.set(true);
            Err(Failed("daemon refused: boom".into()).into())
        });
        assert_eq!(out, "crag: prompt hook failed — daemon refused: boom");
        let (seen, _, errored) = tally(&db, "codex", "prompt");
        assert_eq!((seen, errored), (1, 1));
    }

    /// A post-tool payload for a Bash call, standing in this checkout — a
    /// real repository, so the hook gets as far as recording the call.
    fn bash_call_here() -> String {
        serde_json::json!({
            "session_id": "s",
            "cwd": env!("CARGO_MANIFEST_DIR"),
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test" }
        })
        .to_string()
    }

    #[test]
    fn a_daemon_that_is_down_is_not_a_failure_the_hook_records_the_call_itself() {
        let db = never_answered_ledger("down-silent");
        let out = hook_run(
            Event::PostTool,
            "claude-code",
            &db,
            &bash_call_here(),
            &no_daemon(),
        );
        assert_eq!(out, "", "the direct fallback is by design and says nothing");
        assert_eq!(tally(&db, "claude-code", "post-tool"), (1, 1, 0));
        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM tool_calls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "the hook wrote the call itself");
    }

    #[test]
    fn a_daemon_that_was_reached_and_failed_prints_the_failure_line() {
        let db = never_answered_ledger("daemon-failed");
        let (url, server) = one_shot_daemon_with(
            "500 Internal Server Error",
            r#"{"ok":false,"error":"database is locked"}"#,
        );
        let out = hook_run(Event::PostTool, "claude-code", &db, &bash_call_here(), &url);
        server.join().unwrap();
        assert_eq!(
            out,
            "crag: post-tool hook failed — daemon refused: database is locked"
        );
        assert_eq!(tally(&db, "claude-code", "post-tool"), (1, 1, 1));
        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM tool_calls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "the daemon may have written it; the hook does not");
    }

    /// POST `body` to `path` on the daemon's own router, in process.
    async fn daemon_post(
        app: &axum::Router,
        path: &str,
        body: serde_json::Value,
    ) -> serde_json::Value {
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn one_check_is_one_word_through_every_path() {
        // The same check must be called the same thing by the prompt hook,
        // the session start's list, a recall hit, recall(check_id) — which is
        // the status block's own entry — and the `dated` of its note.
        let dir = std::env::temp_dir().join(format!("crag-one-word-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let subject = dir.join("subject.txt");
        std::fs::write(&subject, "the daemon binds loopback only\n").unwrap();
        let path = subject.to_string_lossy().replace('\\', "/");
        let app = crate::daemon::build(db.clone(), None).unwrap();

        let saved = daemon_post(
            &app,
            "/save",
            serde_json::json!({
                "story": "The daemon binds loopback only, on port 8786.",
                "project": "crag",
                "checks": [
                    { "claim": "says 0.0.0.0", "kind": "file_contains",
                      "spec": { "path": path, "pattern": "0.0.0.0" } },
                    { "claim": "says loopback", "kind": "file_contains",
                      "spec": { "path": path, "pattern": "loopback" } },
                    { "claim": "the bind is reviewed", "kind": "judged", "spec": {},
                      "reads": ["src/"] },
                    { "claim": "the port is documented", "kind": "judged", "spec": {},
                      "reads": ["docs/"] },
                ]
            }),
        )
        .await;
        assert!(saved["ok"].as_bool().unwrap(), "{saved}");
        let ids: Vec<i64> = saved["accepted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        let (born_failing, rotted, answered_no, never) = (ids[0], ids[1], ids[2], ids[3]);
        // The held check rots; the agent says the review does not hold.
        std::fs::write(&subject, "the daemon binds every interface\n").unwrap();
        let reported = daemon_post(
            &app,
            "/report",
            serde_json::json!({ "check_id": answered_no, "reply": "no review", "holds": false }),
        )
        .await;
        assert!(reported["ok"].as_bool().unwrap(), "{reported}");

        let want = [
            (born_failing, "unproven"),
            (rotted, "stale"),
            (answered_no, "violated"),
            (never, "unanswered"),
        ];

        // A recall hit, as the daemon delivers it — and as the prompt hook
        // renders it.
        let recalled = daemon_post(
            &app,
            "/recall",
            serde_json::json!({ "query": "daemon binds loopback port", "project": "crag" }),
        )
        .await;
        let hit = &recalled["hits"][0];
        let delivered: Delivered = serde_json::from_value(hit.clone()).unwrap();
        for (id, word) in want {
            let c = delivered.checks.iter().find(|c| c.check_id == id).unwrap();
            assert_eq!(c.verdict, word, "recall hit, check {id}");
            let line = prove_or_kill(delivered.id, c)
                .or_else(|| verdict_line(c))
                .unwrap();
            assert!(
                line.starts_with(&format!("{word}: ")),
                "prompt hook: {line}"
            );

            // recall(check_id): the status block's entry for the check.
            let explained =
                daemon_post(&app, "/recall", serde_json::json!({ "check_id": id })).await;
            assert_eq!(explained["verdict"], word, "recall(check_id): {explained}");
            assert!(
                explained.get("group").is_none(),
                "one word, not two: {explained}"
            );
        }

        // The session start's list names the two the agent owes, by the
        // same words, and nothing else.
        let store = Store::open_readonly(&db).unwrap();
        let swept = housekeeping(&db, &store, &standing_for("crag")).unwrap();
        assert!(swept.contains("  unproven: says 0.0.0.0 — "), "{swept}");
        assert!(
            swept.contains("  unanswered: the port is documented — "),
            "{swept}"
        );
        assert!(
            !swept.contains("says loopback") && !swept.contains("reviewed"),
            "{swept}"
        );

        // Dated: three of three counted words do not hold. Recall's ranking,
        // the hit and the prompt hook all say so.
        assert_eq!(hit["dated"], true, "{hit}");
        assert!(historical_line(&delivered)
            .unwrap()
            .starts_with("historical: 3 of 3 claims no longer hold since "));
        let hits =
            crag_core::recall(store.conn(), "daemon binds loopback port", Some("crag"), 3).unwrap();
        assert!(hits[0].dated);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
