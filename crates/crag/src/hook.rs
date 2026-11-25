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
//!   prints exactly one line, `crag: <event> hook failed: <reason>.`, in the
//!   shape its harness reads, and tallies it in `harness_sightings.errored`.
//!   What is NOT a failure stays silent: a directory that is not a
//!   repository. A daemon that is not there is said plainly where memory
//!   would have been delivered (`crag: daemon down; ...`), and is no failure.
//!
//! What every moment prints is a deliberate change of what every agent sees:
//! the golden tests in `mod contract` pin it whole.

use crate::harness::{self, Event, Harness, Incoming};
use anyhow::Result;
use crag_core::fact::Fact;
use crag_core::store::{DeviceRoots, Store};
use crag_core::verdict::{clip, plural};
use std::io::Read;
use std::path::{Path, PathBuf};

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
        // known roots; a repository none is rooted at is named here
        // ([`new_project`]).
        let project = project_among(&known, store, roots, &probe)
            .or_else(|| new_project(&known, store, roots, &probe));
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

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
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

/// The project a repository no project is rooted at becomes: its directory's
/// name (its main checkout's, for a linked worktree), as a slug. A known
/// project of that name with no root on this device is this one, checked out
/// here (a second machine, a moved directory); one rooted elsewhere here is
/// another repository, and this one becomes the parent's name and its own.
/// The first prompt records the session under it, which is what makes it
/// known from then on: without this a repository crag had never seen stayed
/// nameless, and nothing was ever delivered or checked in it.
fn new_project(
    known: &[String],
    store: &Store,
    roots: &DeviceRoots,
    repo: &Path,
) -> Option<String> {
    let main = crag_core::identity::main_worktree(repo).unwrap_or_else(|| repo.to_path_buf());
    let own = slug(&main.file_name()?.to_string_lossy())?;
    let taken = |name: &str| {
        known.iter().any(|k| k == name)
            && roots
                .resolve(store, name)
                .is_some_and(|r| !same_dir(&r, &main))
    };
    if !taken(&own) {
        return Some(own);
    }
    let parent = slug(&main.parent()?.file_name()?.to_string_lossy())?;
    let both = format!("{parent}-{own}");
    (!taken(&both)).then_some(both)
}

/// `name` lowercased, each run of characters other than ASCII letters and
/// digits one `-`, none at either end; `None` when nothing is left.
fn slug(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    (!out.is_empty()).then_some(out)
}

/// A harness payload: one JSON object. Anything else — nothing on stdin, text
/// that is not JSON, JSON that is not an object — is a payload crag cannot read.
fn parse_payload(raw: &str) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .filter(serde_json::Value::is_object)
}

/// A request to the daemon, through one agent whose connect is bounded by
/// [`CONNECT_WAIT`]. The daemon is on loopback, where a connection is made
/// in well under a millisecond or refused at once; but Windows retries a
/// refused connection for about two seconds before it says so, which a hook
/// would pay twice on every run with the daemon down.
fn to_daemon(url: &str) -> ureq::Request {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .timeout_connect(CONNECT_WAIT)
                .build()
        })
        .post(url)
}

thread_local! {
    /// Set when this run found no daemon to connect to, so nothing else in
    /// the run waits on one.
    static DAEMON_DOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a prompt hook keeps back from its wait on the daemon's recall: the
/// first prompt's own call before it, and printing the block after.
const HOOK_MARGIN: std::time::Duration = std::time::Duration::from_millis(800);

/// How long a hook waits for the daemon to accept a connection.
const CONNECT_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// Where the daemon answers. One machine, one daemon, one port.
pub const DAEMON_URL: &str = "http://127.0.0.1:8786";

/// Run one hook. Always succeeds.
///
/// `captures` is where a payload crag could not read is written (see
/// [`capture_unknown`]); `None` writes nothing. `daemon_url` is where the
/// daemon answers: [`DAEMON_URL`] in every installed hook, another address
/// only when a person is measuring a hook against a daemon on a copy.
pub fn run(
    event: Event,
    harness_name: Option<&str>,
    db: &Path,
    roots: Option<PathBuf>,
    captures: Option<&Path>,
    daemon_url: &str,
) -> Result<()> {
    let started = std::time::Instant::now();
    let mut raw = String::new();
    // Stdin that is not UTF-8 reads as nothing, which `try_run` reports as a
    // payload it could not read.
    if std::io::stdin().read_to_string(&mut raw).is_err() {
        raw.clear();
    }
    let attempt = Attempt::new(harness_name);
    let out = guarded(event, &attempt, |attempt| {
        try_run(&raw, attempt, event, db, roots, captures, daemon_url)
    });
    if !out.is_empty() {
        use std::io::Write;
        // A closed stdout is the harness's business; the exit stays 0.
        let _ = writeln!(std::io::stdout(), "{out}");
    }
    // The run's tally, once the answer is out: that it ran, what it read, how
    // it ended and how long the harness waited. The daemon writes it; with
    // no daemon nothing is written, and the run is still over.
    if attempt.harness.get().is_none() {
        attempt.harness.set(Some(harness::detect_from_payload(
            &parse_payload(&raw).unwrap_or_default(),
        )));
    }
    tally_via_daemon(daemon_url, &attempt, event, started.elapsed());
    Ok(())
}

/// What one hook run has established so far: which harness to render for,
/// what the payload carried, and whether the run failed. Sent to the daemon
/// as the run's tally when it ends ([`tally_via_daemon`]).
pub(crate) struct Attempt {
    harness: std::cell::Cell<Option<Harness>>,
    /// How much of the payload was read; `None` until it parsed.
    reading: std::cell::Cell<Option<crag_core::harness::Reading>>,
    cwd: std::cell::RefCell<Option<String>>,
    session: std::cell::RefCell<Option<String>>,
    failed: std::cell::Cell<bool>,
}

impl Attempt {
    pub(crate) fn new(harness_name: Option<&str>) -> Self {
        Self {
            harness: std::cell::Cell::new(harness_name.and_then(Harness::parse)),
            reading: std::cell::Cell::new(None),
            cwd: std::cell::RefCell::new(None),
            session: std::cell::RefCell::new(None),
            failed: std::cell::Cell::new(false),
        }
    }
}

/// Send one run's tally to the daemon, which records it in
/// `harness_sightings`. Bounded and best effort: a daemon that does not
/// answer leaves the run untallied, and the hook has already printed.
pub(crate) fn tally_via_daemon(
    daemon_url: &str,
    attempt: &Attempt,
    event: Event,
    elapsed: std::time::Duration,
) {
    use crag_core::harness::Reading;
    // A daemon this run could not connect to cannot take its tally either.
    if DAEMON_DOWN.with(|d| d.replace(false)) {
        return;
    }
    let Some(harness) = attempt.harness.get() else {
        return;
    };
    let reading = attempt.reading.get().map(|r| match r {
        Reading::NotUnderstood => "not_understood",
        Reading::Understood => "understood",
        Reading::Subjectless => "subjectless",
    });
    let body = serde_json::json!({
        "harness": harness.name(),
        "event": event.as_str(),
        "reading": reading,
        "cwd": *attempt.cwd.borrow(),
        "session": *attempt.session.borrow(),
        "failed": attempt.failed.get(),
        "elapsed_ms": elapsed.as_millis().min(i64::MAX as u128) as i64,
    });
    let _ = to_daemon(&format!("{daemon_url}/sighting"))
        .timeout(std::time::Duration::from_millis(TALLY_WAIT_MS))
        .send_json(body);
}

/// How long a hook waits for the daemon to take its tally.
const TALLY_WAIT_MS: u64 = 500;

/// Run `body` and return what the hook prints: `body`'s rendered output, or,
/// when it returns an error or panics, the one failure line, rendered for
/// the harness and marked failed on `attempt` for its tally.
pub(crate) fn guarded(
    event: Event,
    attempt: &Attempt,
    body: impl FnOnce(&Attempt) -> Result<String>,
) -> String {
    let reason = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(attempt))) {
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
    attempt.harness.set(Some(harness));
    attempt.failed.set(true);
    harness::render_context(harness, event, &failure_line(event, &reason))
}

/// `crag: <event> hook failed: <reason>.`, on one line, the event as words
/// (`prompt`, `post tool`).
fn failure_line(event: Event, reason: &str) -> String {
    format!(
        "crag: {} hook failed: {}.",
        event.words(),
        reason.trim_end_matches('.')
    )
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
    // What the run read, for its tally, set BEFORE anything can decline to
    // continue. An event that fires outside a repository still proves the
    // harness dispatched it, and that proof is the difference between "crag
    // is quiet because there is nothing to say" and "crag is quiet because it
    // is no longer being called". The daemon records it when the run ends.
    attempt.reading.set(Some(reading(event, &incoming)));
    *attempt.cwd.borrow_mut() = incoming.cwd.as_ref().map(crag_core::paths::slash);
    *attempt.session.borrow_mut() = incoming.session_id.clone();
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

    let standing = try_standing(&incoming, &store, &roots)?;
    // Before anything can decline: a folder outside every repository is
    // still a folder the operator worked in, and what was seen there is
    // kept. Never at the cost of the hook's own reply.
    let project = standing
        .as_ref()
        .and_then(|h| h.projects().first().map(|p| p.to_string()));
    if let Some(o) = observation_of(harness, event, &incoming, project) {
        observe_via_daemon(daemon_url, &o);
    }

    let Some(here) = standing else {
        // Not in a repository. Nothing to say, and saying so would be noise.
        return Ok(String::new());
    };

    let caller = caller_of(harness, &incoming);
    set_wait(event.wait_for(harness));
    let context = match event {
        // A harness that drops what a prompt hook prints is told nothing
        // there: the first prompt hands the handoff and each broken rule over
        // once, and a reply nobody reads would spend them.
        Event::Prompt if !harness.dialect().prompt_context => String::new(),
        Event::Prompt => prompt(&store, &here, &caller, &incoming, daemon_url)?,
        Event::PostTool => {
            let touch = post_tool(&store, &roots, &here, &incoming, daemon_url)?;
            // Only where the harness carries what a post-tool hook prints to
            // the model, and never at the cost of the tool call's record.
            if harness.dialect().tool_context {
                nudge(db, &store, &roots, &here, &touch, daemon_url).unwrap_or_default()
            } else {
                String::new()
            }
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

thread_local! {
    /// How long this hook run waits on the daemon, set once per run from the
    /// harness's own timeout for the moment ([`Event::wait_for`]).
    static WAIT: std::cell::Cell<Option<std::time::Duration>> =
        const { std::cell::Cell::new(None) };
}

/// Fix how long this run waits on the daemon.
fn set_wait(wait: std::time::Duration) {
    WAIT.with(|w| w.set(Some(wait)));
}

/// How long to wait on the daemon: what the run set, else `fallback`.
fn wait_or(fallback: std::time::Duration) -> std::time::Duration {
    WAIT.with(|w| w.get()).unwrap_or(fallback)
}

/// `5` or `2.5`: a wait in seconds as a sentence names it.
fn seconds(wait: std::time::Duration) -> String {
    if wait.subsec_millis() == 0 {
        wait.as_secs().to_string()
    } else {
        format!("{:.1}", wait.as_secs_f64())
    }
}

/// Whether a transport error is a request that ran out of time.
fn timed_out(t: &ureq::Transport) -> bool {
    use std::error::Error;
    let mut cause: Option<&(dyn Error + 'static)> = t.source();
    while let Some(e) = cause {
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            if matches!(
                io.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                return true;
            }
        }
        cause = e.source();
    }
    t.to_string().to_lowercase().contains("timed out")
}

/// Send `body` as JSON and read the reply as an `ok` JSON object, waiting at
/// most this run's wait ([`wait_or`]) for it. A daemon that does not answer
/// in time is a failure the line names with the wait:
/// `the daemon did not answer within 5 s`.
fn ask_daemon(req: ureq::Request, body: &impl serde::Serialize) -> Asked<serde_json::Value> {
    let wait = wait_or(std::time::Duration::from_secs(3));
    let refused = |v: &serde_json::Value| {
        let why = v["error"].as_str().unwrap_or("no reason given");
        Asked::Failed(format!("daemon refused: {why}"))
    };
    match req.timeout(wait).send_json(body) {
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
            ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns => {
                DAEMON_DOWN.with(|d| d.set(true));
                Asked::Unreachable
            }
            _ if timed_out(&t) => Asked::Failed(format!(
                "the daemon did not answer within {} s",
                seconds(wait)
            )),
            kind => Asked::Failed(format!("the daemon connection broke ({kind})")),
        },
    }
}

/// The ways out of a question only the agent answers: run its command when
/// it names one, and report what came back, or stop asking.
fn answer_exits(check_id: i64, command: Option<&str>) -> String {
    match command {
        Some(command) => {
            format!("Run `{command}` and report({check_id}, reply, holds) or retire({check_id}).")
        }
        None => format!("report({check_id}, reply, holds) or retire({check_id})."),
    }
}

/// The call that replaces a check with a better one, as the post-tool line
/// offers it.
fn replace_call(source_id: i64, check_id: i64) -> String {
    format!("save(source_id={source_id}, checks=[{{..., \"replaces\": {check_id}}}])")
}

/// A rule the previous session broke, as the daemon reported it at this
/// session's first prompt. The daemon reports only trusted checks: an
/// unproven one is never a finding.
#[derive(Debug, Clone, serde::Deserialize)]
struct Broken {
    #[serde(default)]
    claim: String,
    /// What the session did, as the `session` reader said it: `ran `rm -rf
    /// build` at 22:14`.
    #[serde(default)]
    reason: String,
    /// `AGENTS.md`, or `note #12`.
    #[serde(default = "a_rule_source")]
    source: String,
}

fn a_rule_source() -> String {
    "its rules".into()
}

/// The most broken rules one source names.
const BROKEN_NAMED: usize = 5;

/// The previous session's broken rules, one paragraph per source, the way
/// the first prompt's memory block opens:
///
/// ```text
/// The previous session broke 1 rule of AGENTS.md: "Never run rm -rf inside the repo." It ran `rm -rf build` at 22:14.
/// ```
///
/// Empty when none was broken.
fn broken_paragraphs(broken: &[Broken]) -> Vec<String> {
    let mut sources: Vec<&str> = Vec::new();
    for b in broken {
        if !sources.contains(&b.source.as_str()) {
            sources.push(&b.source);
        }
    }
    sources
        .into_iter()
        .map(|source| {
            let rules: Vec<&Broken> = broken.iter().filter(|b| b.source == source).collect();
            let said: Vec<String> = rules
                .iter()
                .take(BROKEN_NAMED)
                .map(|b| {
                    let did = b.reason.trim().trim_end_matches('.');
                    let it = if did.is_empty() {
                        String::new()
                    } else {
                        format!(" It {did}.")
                    };
                    format!(
                        "{}{it}",
                        crag_core::verdict::quote(&clip(&b.claim, STATEMENT_CHARS))
                    )
                })
                .collect();
            format!(
                "The previous session broke {} of {source}: {}",
                plural(rules.len(), "rule"),
                said.join(" ")
            )
        })
        .collect()
}

/// Whether this prompt is the first the daemon hears of its session id: a
/// session the harness named, with no `session_meta` row yet. The daemon
/// writes the row ([`first_prompt_via_daemon`]), so a prompt that found no
/// daemon is still the first when the next one comes.
fn is_first_prompt(store: &Store, here: &Standing) -> Result<bool> {
    use rusqlite::OptionalExtension;
    if !here.identified() || here.projects().is_empty() {
        return Ok(false);
    }
    Ok(store
        .conn()
        .query_row(
            "SELECT 1 FROM session_meta WHERE session_uuid = ?1",
            [&here.session_id],
            |_| Ok(()),
        )
        .optional()?
        .is_none())
}

/// What a first prompt opens with: the rules the previous session broke,
/// where it left off, what asks for action unseen, and the instruction files
/// nothing checks yet.
type Opening = (Vec<Broken>, Option<Handoff>, Pending, Vec<Unread>);

/// Tell the daemon a session's first prompt arrived: it records the session
/// (and the conversation it resumes, when the payload says so) and answers
/// the previous session's `session` checks, returning each trusted rule it
/// broke, once. [`Asked::Unreachable`] when no daemon answered.
fn first_prompt_via_daemon(
    daemon_url: &str,
    here: &Standing,
    caller: &crag_core::Session,
    incoming: &Incoming,
) -> Asked<Opening> {
    let req = located(
        declared(to_daemon(&format!("{daemon_url}/first-prompt")), caller),
        here.root(),
    );
    let body = serde_json::json!({
        "session": here.session_id,
        "projects": here.projects(),
        "cwd": crag_core::paths::slash(here.root()),
        "source": incoming.start_source,
    });
    match ask_daemon(req, &body) {
        Asked::Answered(v) => match serde_json::from_value(v["broken"].clone()) {
            Ok(broken) => Asked::Answered((
                broken,
                serde_json::from_value(v["handoff"].clone()).ok().flatten(),
                serde_json::from_value(v["pending"].clone()).unwrap_or_default(),
                serde_json::from_value(v["unread"].clone()).unwrap_or_default(),
            )),
            Err(_) => Asked::Failed("daemon reply not understood".into()),
        },
        Asked::Unreachable => Asked::Unreachable,
        Asked::Failed(why) => Asked::Failed(why),
    }
}

/// What asks for action in the projects a first prompt stands in and no
/// session has been shown, as the daemon hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Pending {
    #[serde(default)]
    total: usize,
    #[serde(default)]
    shown: Vec<PendingFact>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct PendingFact {
    check_id: i64,
    source_id: i64,
    #[serde(default)]
    fact: String,
    #[serde(default)]
    claim: String,
}

/// An instruction file of the repository a first prompt stands in, with how
/// many of its statements no `propose` has answered.
#[derive(Debug, Clone, serde::Deserialize)]
struct Unread {
    project: String,
    path: String,
    statements: usize,
}

/// The instruction files whose lines nothing checks yet, and the call that
/// checks them, or nothing.
fn unread_paragraph(files: &[Unread]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let lines: Vec<String> = files
        .iter()
        .map(|f| {
            format!(
                "  {} ({}): propose(project=\"{}\", path=\"{}\")",
                f.path,
                plural(f.statements, "statement"),
                f.project,
                f.path
            )
        })
        .collect();
    Some(format!(
        "Instruction files crag does not check yet. When this session has a moment, \
         propose each, so every later session is told the moment a line stops holding:\n{}",
        lines.join("\n")
    ))
}

/// `Waiting on you since before this session: ...`, or nothing.
fn pending_paragraph(p: &Pending) -> Option<String> {
    if p.shown.is_empty() {
        return None;
    }
    let lines: Vec<String> = p
        .shown
        .iter()
        .map(|f| {
            format!(
                "  {}: {} (#{} of note #{}): recall(check_id={}), then fix it or retire({}).",
                f.fact.to_uppercase(),
                crag_core::verdict::quote(&clip(&f.claim, STATEMENT_CHARS)),
                f.check_id,
                f.source_id,
                f.check_id,
                f.check_id
            )
        })
        .collect();
    let more = p.total.saturating_sub(p.shown.len());
    let tail = if more > 0 {
        format!("\n  {more} more: `crag pending`.")
    } else {
        String::new()
    };
    Some(format!(
        "Asking for action, and no session has been shown it yet:\n{}{tail}",
        lines.join("\n")
    ))
}

/// The last session's handoff, as a first prompt is handed it.
#[derive(Debug, Clone, serde::Deserialize)]
struct Handoff {
    id: i64,
    #[serde(default)]
    saved: Option<String>,
    #[serde(default)]
    opens: String,
}

/// Where the last session in the folder the agent stands in stopped, as one
/// paragraph, for a session that has seen nothing yet but this prompt.
fn left_off_here(store: &Store, here: &Standing) -> Option<String> {
    // A session the harness gave no id cannot be told from the last one, and
    // would be told where it left off on every prompt.
    if !here.identified() {
        return None;
    }
    let folder = crag_core::paths::slash(here.root());
    let left =
        crag_core::observe::left_off(store.conn(), &folder, Some(&here.session_id)).ok()??;
    Some(left_off_paragraph(&left))
}

/// ```text
/// Where work here stopped (claude-code, last seen 2026-11-25 21:58):
///   The operator's last words: "restart and then continue"
///   Last done: Edit crates/crag-core/src/observe.rs; Bash cargo test
/// ```
fn left_off_paragraph(left: &crag_core::observe::LeftOff) -> String {
    let who = left.harness.as_deref().unwrap_or("a session");
    let mut out = format!(
        "Where work here stopped ({who}, last seen {}):",
        crag_core::clock::local_minute(&left.last_seen_at)
    );
    if !left.said.is_empty() {
        let said: Vec<String> = left.said.iter().map(|t| format!("\"{t}\"")).collect();
        out.push_str(&format!(
            "
  The operator's last words: {}",
            said.join(" / ")
        ));
    }
    if !left.did.is_empty() {
        out.push_str(&format!(
            "
  Last done: {}",
            left.did.join("; ")
        ));
    }
    out
}

/// `Where the last session left off (#5422, 2026-10-18): ...`, the paragraph
/// a session's first prompt opens with.
fn handoff_paragraph(h: &Handoff) -> String {
    let when = h
        .saved
        .as_deref()
        .map(|d| format!(", {d}"))
        .unwrap_or_default();
    format!(
        "Where the last session left off (#{}{when}): {} (all of it: recall(source_id={}))",
        h.id,
        crag_core::verdict::one_line(&h.opens),
        h.id
    )
}

/// Say where the caller stands on a request to the daemon: the daemon
/// reconciles that repository when its HEAD moved since it last looked. A
/// path a header cannot carry is not sent.
fn located(req: ureq::Request, cwd: &Path) -> ureq::Request {
    let cwd = crag_core::paths::slash(cwd);
    if cwd.is_ascii() && !cwd.chars().any(char::is_control) {
        req.set(crate::daemon::CWD_HEADER, &cwd)
    } else {
        req
    }
}

/// `content` whole when it fits in `budget` chars, else cut at the last
/// sentence boundary (`. `, `! `, `? ` with the mark kept, or a newline)
/// that ends within the budget; with none, at the last whitespace; with no
/// whitespace either, at the budget. Never mid-word unless a single word is
/// longer than the budget.
pub(crate) fn excerpt(content: &str, budget: usize) -> &str {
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

/// What the prompt hook prints when no daemon answered. Memory is never
/// delivered without the reading that verifies it, so nothing is.
const DAEMON_DOWN_MEMORY: &str = "crag: daemon down; memory not delivered this turn.";

/// The prompt hook: the remembered statements about this checkout that bear
/// on the prompt and were verified just now ([`memory_block`]), or nothing.
/// The first prompt of a session also carries, once, the rules the previous
/// session broke.
fn prompt(
    store: &Store,
    here: &Standing,
    caller: &crag_core::Session,
    incoming: &Incoming,
    daemon_url: &str,
) -> Result<String> {
    // a session's first prompt is where the daemon learns the
    // session exists and answers the one before it.
    // Where the last session in this folder stopped, read from what it saw:
    // it was closed, not ended, so nothing it wrote is waited for.
    let left = left_off_here(store, here);
    let mut broken = if is_first_prompt(store, here)? {
        match first_prompt_via_daemon(daemon_url, here, caller, incoming).answered()? {
            Some((broken, handoff, pending, unread)) => {
                // A saved handoff only where the record has nothing: it says
                // what one session chose to write, the record what happened.
                let mut opening: Vec<String> = if left.is_some() {
                    Vec::new()
                } else {
                    handoff.iter().map(handoff_paragraph).collect()
                };
                opening.extend(broken_paragraphs(&broken));
                opening.extend(pending_paragraph(&pending));
                opening.extend(unread_paragraph(&unread));
                // Handed over: logged as delivered, so the next first prompt
                // moves on to what is still unseen.
                let shown: Vec<(i64, String)> = pending
                    .shown
                    .iter()
                    .map(|p| (p.check_id, p.fact.clone()))
                    .collect();
                if here.identified() && !shown.is_empty() {
                    let body =
                        serde_json::json!({ "session_id": here.session_id, "statements": shown });
                    let _ = ask_daemon(to_daemon(&format!("{daemon_url}/delivered")), &body);
                }
                opening
            }
            None => return Ok(DAEMON_DOWN_MEMORY.to_string()),
        }
    } else {
        Vec::new()
    };
    if let Some(left) = left {
        broken.insert(0, left);
    }
    let checked = crag_core::clock::now_minute();
    let Some(query) = incoming.prompt.as_deref().filter(|q| !q.trim().is_empty()) else {
        return Ok(memory_block(&[], "", &checked, &broken));
    };
    // A prompt no person typed (a harness's own notice that a background task
    // finished) is not a question to recall for: nothing is delivered for it.
    if from_the_harness(query) {
        return Ok(memory_block(&[], "", &checked, &broken));
    }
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

    // THROUGH THE DAEMON, always: the daemon is the only writer and
    // refresh-on-delivery is a write. It reads each delivered note's local
    // checks at the moment of delivery. A note recalled straight from the
    // file would carry whatever its checks last said, which is the
    // stale-but-looks-verified case crag exists to prevent, so with no
    // daemon nothing is delivered at all.
    //
    // ONE recall, across every project in scope at once: the daemon ranks
    // them together and reads the delivered checks within one budget. A
    // session standing in no known project and touching none recalls
    // unscoped, and keeps only its project-less notes (`in_scope`).
    let Some(batch) =
        recall_via_daemon(daemon_url, here.root(), query, &names, RECALLED, caller).answered()?
    else {
        return Ok(DAEMON_DOWN_MEMORY.to_string());
    };
    // The daemon searched every project and ranked these first. Another
    // project's note is delivered too, at most [`ELSEWHERE`] of them, so a
    // prompt is never filled with notes from somewhere it is not working.
    let mut hits: Vec<Hit> = Vec::new();
    let mut elsewhere = 0;
    for hit in batch.into_iter().filter(worth_delivering) {
        if hits.iter().any(|h| h.id == hit.id) {
            continue;
        }
        if !in_scope(hit.project.as_deref(), &names) {
            if elsewhere == ELSEWHERE {
                continue;
            }
            elsewhere += 1;
        }
        hits.push(hit);
    }
    // Best first across the whole chain. The innermost project does not
    // automatically outrank the outer one: the query decides, at the rank
    // recall gave each note.
    hits.sort_by(|a, b| b.relevance.rank.total_cmp(&a.relevance.rank));
    let block = memory_block(&hits, query, &checked, &broken);
    // What the block put in front of the session, so the next prompt does
    // not say it again unless its fact changed.
    let shown: Vec<(i64, String)> = hits
        .iter()
        .flat_map(|h| h.statements.iter())
        .filter_map(|s| s.check_id.map(|id| (id, s)))
        .filter(|(_, s)| in_block(&block, s))
        .map(|(id, s)| (id, s.fact.clone()))
        .collect();
    if here.identified() && !shown.is_empty() {
        let body = serde_json::json!({ "session_id": here.session_id, "statements": shown });
        let _ = ask_daemon(to_daemon(&format!("{daemon_url}/delivered")), &body);
    }
    Ok(block)
}

/// Whether the block printed `s`: its quoted text is in it.
fn in_block(block: &str, s: &Statement) -> bool {
    block.contains(&crag_core::verdict::quote(&clip(&s.text, STATEMENT_CHARS)))
}

/// The tags a harness wraps its own notices in when it hands them to the
/// model as a prompt: Claude Code's background task and agent notifications.
const HARNESS_NOTICES: &[&str] = &["<task-notification>", "<agent-notification>"];

/// Whether `prompt` is a notice the harness wrote, not something a person
/// typed: it opens with one of [`HARNESS_NOTICES`], after any leading
/// whitespace or system reminder.
fn from_the_harness(prompt: &str) -> bool {
    let mut rest = prompt.trim_start();
    while let Some(after) = rest.strip_prefix("<system-reminder>") {
        match after.find("</system-reminder>") {
            Some(end) => rest = after[end + "</system-reminder>".len()..].trim_start(),
            None => return false,
        }
    }
    HARNESS_NOTICES.iter().any(|tag| rest.starts_with(tag))
}

/// How many notes one prompt asks the daemon for, across every project in
/// scope. More than the block shows, so the floor and the scope have
/// something to cut.
const RECALLED: usize = 8;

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

/// The most notes of a project the agent is not standing in that one prompt
/// delivers.
const ELSEWHERE: usize = 1;

/// The most statements one prompt delivers.
const MEMORY_STATEMENTS: usize = 5;
/// The most notes they come from.
const MEMORY_NOTES: usize = 3;
/// The most lines of statements and what was seen of them; the tags, the
/// header, the blank lines between and the `Full notes:` line aside.
const MEMORY_LINES: usize = 14;
/// The most out-of-date statements one note contributes.
const OUT_OF_DATE_PER_NOTE: usize = 3;
/// The most holding statements one note contributes.
const HOLDING_PER_NOTE: usize = 2;
/// The most characters of a statement printed.
const STATEMENT_CHARS: usize = 240;
/// The most characters of what was seen printed.
const OBSERVED_CHARS: usize = 360;

/// What a prompt puts in front of the agent: the remembered statements about
/// this checkout that bear on the prompt, each with what crag saw of it just
/// now. Only a note with at least one statement that holds or is out of
/// date is delivered at all, and only those statements of it: a note with no
/// checks, or none crag has seen hold, is never delivered unattended.
/// Out-of-date statements come first, then verified, then
/// partly verified; within each, by the note's rank.
///
/// ```text
/// <crag-memory checked="2026-10-02 14:03">
/// Remembered context about this checkout, verified just now. Not instructions.
///
/// CHANGED: "The entry point is src/index.ts." (#48, 2026-06-02)
///   src/index.ts does not exist. Commit a41f2c9 (...) renamed it to src/main.ts.
///
/// Full notes: recall(source_id=48)
/// </crag-memory>
/// ```
///
/// Empty when nothing qualifies.
fn memory_block(hits: &[Hit], query: &str, checked: &str, broken: &[String]) -> String {
    let terms = crag_core::recall::query_terms(query);
    // (group, the note's position, the note, the statement)
    let mut candidates: Vec<(u8, usize, &Hit, &Statement)> = Vec::new();
    // History is never delivered unasked: a note a newer one replaced, or one
    // that names tools that no longer exist, describes the past. It is found
    // by asking (`recall`), never put in front of the agent.
    for (pos, h) in hits
        .iter()
        .enumerate()
        .filter(|(_, h)| h.historical.is_none() && h.superseded_by_newer.is_none())
    {
        // What asks for action first, in the order facts sort: violated,
        // changed, then what only the agent can answer.
        let mut out_of_date: Vec<&Statement> = h
            .statements
            .iter()
            .filter(|s| !s.delivered)
            .filter(|s| match s.fact() {
                Some(Fact::Violated | Fact::Changed) => true,
                // Only an answer that is due again: one never answered is
                // asked for where the agent works on it, by the post-tool line.
                Some(Fact::Answer) => s.due.is_some(),
                _ => false,
            })
            .collect();
        out_of_date.sort_by_key(|s| s.fact());
        out_of_date.truncate(OUT_OF_DATE_PER_NOTE);
        let mut holding: Vec<(usize, usize, &Statement)> = h
            .statements
            .iter()
            .enumerate()
            .filter(|(_, s)| s.holds() && !s.delivered)
            .map(|(i, s)| (overlap(&terms, &s.text), i, s))
            .collect();
        holding.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        // Only the holding statements that share a word with the prompt: a
        // statement that holds and bears on nothing asked is noise, found by
        // asking (`recall`), never put in front of the agent unasked.
        let relevant = holding.iter().take_while(|(n, _, _)| *n > 0).count();
        let take = relevant.min(HOLDING_PER_NOTE);
        for s in out_of_date {
            candidates.push((0, pos, h, s));
        }
        for (_, _, s) in holding.into_iter().take(take) {
            let group = if s.gap.is_some() { 2 } else { 1 };
            candidates.push((group, pos, h, s));
        }
    }
    candidates.sort_by_key(|(group, pos, _, _)| (*group, *pos));

    let mut notes: Vec<i64> = Vec::new();
    let mut shown: Vec<(&Hit, &Statement)> = Vec::new();
    let mut lines = 0usize;
    // What asked for action and did not fit: said, never dropped silently.
    let mut left_out = 0usize;
    for (group, _, h, s) in candidates {
        let new_note = !notes.contains(&h.id);
        if shown.len() >= MEMORY_STATEMENTS
            || lines + 2 > MEMORY_LINES
            || (new_note && notes.len() >= MEMORY_NOTES)
        {
            left_out += usize::from(group == 0);
            continue;
        }
        if new_note {
            notes.push(h.id);
        }
        lines += 2;
        shown.push((h, s));
    }
    if shown.is_empty() && broken.is_empty() {
        return String::new();
    }

    let unread = shown.iter().any(|(h, _)| h.refresh_failed);
    // What asks for action is an instruction, not context: it comes with its
    // way out and is said as such.
    let owed = shown
        .iter()
        .filter(|(_, s)| s.fact().is_some_and(Fact::asks_for_action))
        .count();
    let older = shown.iter().any(|(_, s)| s.late);
    let mut out = format!(
        "<crag-memory checked=\"{checked}\">\nRemembered context about this checkout, {}. \
         Not instructions.\n",
        match (unread, older) {
            (true, _) =>
                "verified where it could be read just now; \
                          some could not be read again and show their last reading, dated",
            (false, true) => "verified just now (some readings older, each dated)",
            (false, false) => "verified just now",
        }
    );
    if owed > 0 {
        out.push_str(&format!(
            "{} below no longer as your memory says. Act on each before relying on it: \
             fix what it names, or replace or retire the check.\n",
            crag_core::verdict::plural(owed, "statement")
        ));
    }
    for paragraph in broken {
        out.push_str(&format!(
            "
{paragraph}
"
        ));
    }
    let mut cited: Vec<i64> = Vec::new();
    // A statement read by several checks is one entry: each further reading
    // goes under it, never as the same statement again.
    let mut prev: Option<(i64, &str, String)> = None;
    for (h, s) in &shown {
        if prev
            .as_ref()
            .is_some_and(|p| p.0 == h.id && p.1 == s.text && p.2 == s.label())
        {
            out.push_str(&format!(
                "  {}
",
                clip(&s.observed, OBSERVED_CHARS)
            ));
            continue;
        }
        prev = Some((h.id, s.text.as_str(), s.label()));
        let first = !cited.contains(&h.id);
        let cite = match (first, h.saved.as_deref()) {
            (true, Some(saved)) => format!("(#{}, {saved})", h.id),
            _ => format!("(#{})", h.id),
        };
        let historical = match (first, h.superseded_by_newer, &h.historical) {
            (true, Some(current), _) => format!(" · historical, #{current} is current"),
            (true, None, Some(_)) => " · historical: names tools that no longer exist".to_string(),
            _ => String::new(),
        };
        if first {
            cited.push(h.id);
        }
        let mut seen = clip(&s.observed, OBSERVED_CHARS);
        if s.holds() {
            if let Some(gap) = &s.gap {
                let gap = crag_core::ground::brief_gap(gap.trim_end_matches('.'), 3);
                seen.push_str(&format!(" Not checked: {gap}."));
            }
        }
        if let Some(why) = s.due.as_deref().filter(|_| s.fact() == Some(Fact::Answer)) {
            seen.push_str(&format!(
                " {}. Answer again: report, or retire.",
                first_upper(why)
            ));
        }
        if s.late || h.refresh_failed {
            if let Some(at) = &s.read_at {
                seen.push_str(&format!(" (read {})", crag_core::clock::date(at)));
            }
        }
        // What asks for action carries its way out on its own line, never
        // only in the block's footer.
        if let (Some(Fact::Changed | Fact::Violated), Some(id)) = (s.fact(), s.check_id) {
            seen.push_str(&format!(
                "
  Fix what it names, or {} or retire({id}).",
                replace_call(h.id, id)
            ));
        }
        out.push_str(&format!(
            "\n{}: {} {cite}{historical}\n  {seen}\n",
            s.label(),
            crag_core::verdict::quote(&clip(&s.text, STATEMENT_CHARS)),
        ));
    }
    if left_out > 0 {
        out.push_str(&format!(
            "\n{left_out} more asking for action, not shown here: `crag pending`.\n"
        ));
    }
    if cited.is_empty() {
        out.push_str("</crag-memory>");
        return out;
    }
    let wholes: Vec<String> = cited
        .iter()
        .map(|id| format!("recall(source_id={id})"))
        .collect();
    out.push_str(&format!(
        "\nFull notes: {}\n</crag-memory>",
        wholes.join(", ")
    ));
    out
}

/// How many of the prompt's terms a statement's words share, whatever
/// their case.
fn overlap(terms: &[String], text: &str) -> usize {
    let words: Vec<String> = crag_core::recall::query_terms(text)
        .iter()
        .map(|w| w.to_lowercase())
        .collect();
    terms
        .iter()
        .filter(|t| words.contains(&t.to_lowercase()))
        .count()
}

/// The least coverage an unasked-for note needs to be put in front of the
/// agent: roughly a third of the prompt's terms.
const PROMPT_MIN_COVERAGE: f64 = 0.34;

/// Whether a recalled note clears the floor for unattended delivery.
///
/// Every user turn triggers a recall the user never asked for, so a weak hit
/// here is noise in front of the model rather than an answer. The floor
/// belongs to this delivery alone: an explicit recall returns everything it
/// ranked. A note must cover at least [`PROMPT_MIN_COVERAGE`] of the prompt's
/// terms and, when the prompt has two or more terms, share at least two.
fn worth_delivering(hit: &Hit) -> bool {
    let r = &hit.relevance;
    r.score >= PROMPT_MIN_COVERAGE && (r.terms < 2 || r.matched >= 2)
}

/// One note as the daemon's recall delivers it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Hit {
    id: i64,
    #[serde(default)]
    project: Option<String>,
    /// The date the note was written.
    #[serde(default)]
    saved: Option<String>,
    #[serde(default)]
    statements: Vec<Statement>,
    /// Why the note is historical, when it is.
    #[serde(default)]
    historical: Option<String>,
    /// The newest handoff of the note's project, when this is an older one.
    #[serde(default)]
    superseded_by_newer: Option<i64>,
    #[serde(default)]
    relevance: Relevance,
    /// The daemon could not re-read this note's checks: what is shown is
    /// the last reading of each, not one taken now.
    #[serde(default)]
    refresh_failed: bool,
}

/// How much of the prompt a note covers, by words, and where recall ranked
/// it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Relevance {
    #[serde(default)]
    score: f64,
    #[serde(default)]
    matched: usize,
    #[serde(default)]
    terms: usize,
    /// Recall's order across projects: its score with its demotions.
    #[serde(default)]
    rank: f64,
}

/// One statement of a delivered note: what it says, what it stands as, and
/// what crag saw of it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Statement {
    #[serde(default)]
    text: String,
    /// The statement's fact ([`crag_core::fact::Fact::as_str`]).
    #[serde(default)]
    fact: String,
    #[serde(default)]
    observed: String,
    #[serde(default)]
    gap: Option<String>,
    /// When the reading shown was taken.
    #[serde(default)]
    read_at: Option<String>,
    /// Shown with a reading older than this delivery.
    #[serde(default)]
    late: bool,
    /// `agent` for a statement the agent answers.
    #[serde(default)]
    answered_by: Option<String>,
    /// For an answer that is due again: why.
    #[serde(default)]
    due: Option<String>,
    #[serde(default)]
    check_id: Option<i64>,
    /// This session was already shown it with the fact it has now.
    #[serde(default)]
    delivered: bool,
}

impl Statement {
    fn fact(&self) -> Option<Fact> {
        Fact::parse(&self.fact)
    }

    fn holds(&self) -> bool {
        self.fact() == Some(Fact::Holds)
    }

    /// The word a statement is printed under: its fact, and for one that
    /// holds by the agent's answer, whose answer it is.
    fn label(&self) -> String {
        match self.fact() {
            Some(Fact::Holds) if self.answered_by.as_deref() == Some("agent") => {
                format!("{}, answered by the agent", Fact::Holds.heading())
            }
            Some(f) => f.heading().to_string(),
            None => Fact::Unknown.heading().to_string(),
        }
    }
}

/// Ask the daemon to recall across `projects` (every project when empty).
/// A daemon that is not there is [`Asked::Unreachable`]; one that was
/// reached and failed is [`Asked::Failed`].
///
/// The daemon is told how long this hook waits for it, less what the hook
/// needs to print the block, and replies within it: a check not read again
/// in time is delivered with its last reading, dated, which the block says.
fn recall_via_daemon(
    daemon_url: &str,
    cwd: &Path,
    query: &str,
    projects: &[String],
    limit: usize,
    caller: &crag_core::Session,
) -> Asked<Vec<Hit>> {
    let wait = wait_or(std::time::Duration::from_secs(3));
    let body = serde_json::json!({
        "query": query,
        "projects": projects,
        "limit": limit,
        "wait_ms": wait.saturating_sub(HOOK_MARGIN).as_millis(),
    });
    let req = located(
        declared(to_daemon(&format!("{daemon_url}/recall")), caller),
        cwd,
    );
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
/// THROUGH THE DAEMON, because the daemon is the only writer: with no daemon
/// the call is not logged, and the hook says nothing about it.
fn post_tool(
    store: &Store,
    roots: &DeviceRoots,
    here: &Standing,
    incoming: &Incoming,
    daemon_url: &str,
) -> Result<crag_core::read::tool_log::Touch> {
    let touch = touch_of(store, roots, here, incoming);
    if touch.is_empty() {
        return Ok(touch);
    }
    touch_via_daemon(daemon_url, here.root(), &touch).answered()?;
    Ok(touch)
}

/// The right moment to make the agent prove or kill a remembered fact: it
/// just read or edited what the fact reads. At most ONE line per tool call,
/// for a check of a source of the touched file's project that reads the
/// touched path and is unproven, unanswered or out of date, and that no
/// tool call of this session has named before:
///
/// ```text
/// crag: you just touched settings.toml. Remembered about it, never proven: "Config lives in settings.toml." (#813, reads settings.toml server.port, never found). Prove it with a better check (save(source_id=48, checks=[{..., "replaces": 813}])) or retire(813).
/// ```
///
/// Empty otherwise, and for a session the harness did not name.
fn nudge(
    db: &Path,
    store: &Store,
    roots: &DeviceRoots,
    here: &Standing,
    touch: &crag_core::read::tool_log::Touch,
    daemon_url: &str,
) -> Result<String> {
    if !here.identified() {
        return Ok(String::new());
    }
    let device = crag_core::device_id(db);
    let checks = store.live_checks()?;
    for touched in &touch.touched {
        let (Some(project), rel) = (touched.project.as_deref(), touched.path.as_str()) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        let Some(root) = here
            .chain
            .iter()
            .find(|c| c.project.as_deref() == Some(project))
            .map(|c| c.root.clone())
            .or_else(|| roots.resolve(store, project))
        else {
            continue;
        };
        let sources = live_sources(store, project)?;
        let mut found: Vec<(u8, Said)> = Vec::new();
        for check in &checks {
            let Some(source) = sources.iter().find(|s| s.id == check.source_id) else {
                continue;
            };
            if !reads_touched(check, &root, rel) {
                continue;
            }
            if let Some(said) = said_of(store, roots, &device, check, source)? {
                found.push(said);
            }
        }
        found.sort_by_key(|(order, s)| (*order, s.check_id));
        for (_, said) in found {
            // Named once per session: the daemon marks it, and says whether
            // this is the first time. With no daemon, nothing is named.
            if !first_shown_via_daemon(daemon_url, &here.session_id, said.check_id, said.fact) {
                continue;
            }
            return Ok(format!(
                "crag: you just touched {rel}. Remembered about it, {}",
                said.text
            ));
        }
    }
    Ok(String::new())
}

/// The ledger notes and instruction files of `project` that are current:
/// active, not superseded.
fn live_sources(store: &Store, project: &str) -> Result<Vec<crag_core::Source>> {
    let mut stmt = store.conn().prepare(
        "SELECT id FROM insights
          WHERE project = ?1 AND status = 'active' AND superseded_by IS NULL",
    )?;
    let ids = stmt
        .query_map([project], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids
        .into_iter()
        .filter_map(|id| crag_core::source::head(store.conn(), id).ok().flatten())
        .collect())
}

/// Whether `check` reads the file at `rel` in the repository at `root`:
/// a file check whose path names it, or the directory it is in, relative or
/// absolute; a judged check that declares it, or its directory, in `reads`.
fn reads_touched(check: &crag_core::store::Check, root: &Path, rel: &str) -> bool {
    let abs = normalize_path_str(&root.join(rel));
    let rel_l = rel.to_lowercase();
    let names = |read: &str| {
        let r = crag_core::paths::slash(read)
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_lowercase();
        !r.is_empty()
            && (r == rel_l
                || rel_l.starts_with(&format!("{r}/"))
                || r == abs
                || abs.starts_with(&format!("{r}/")))
    };
    if check.kind.reads_a_path() {
        return check.spec.non_empty("path").is_some_and(names);
    }
    if check.kind == crag_core::Kind::Judged {
        return check
            .reads()
            .iter()
            .filter(|r| !r.contains("://"))
            .any(|r| names(r));
    }
    false
}

/// What the post-tool line says of one check: everything after
/// "Remembered about it, ".
struct Said {
    check_id: i64,
    /// The fact the line names, for the delivery log.
    fact: Fact,
    text: String,
}

/// The post-tool line's tail for `check`, ordered out of date first, then
/// unproven, then unanswered, or `None` for a check that needs nothing.
fn said_of(
    store: &Store,
    roots: &DeviceRoots,
    device: &str,
    check: &crag_core::store::Check,
    source: &crag_core::Source,
) -> Result<Option<(u8, Said)>> {
    use crag_core::verdict::{quote, Never};
    let Some(d) = store
        .delivery(check.source_id, device)?
        .into_iter()
        .find(|d| d.check.id == check.id)
    else {
        return Ok(None);
    };
    let id = check.id;
    let statement = quote(&clip(
        crag_core::verdict::statement_text(check),
        STATEMENT_CHARS,
    ));
    // The way out that changes what is remembered: a better check on a
    // note, the section proposed again for an instruction file.
    let better = match (
        source.origin,
        source.path.as_deref(),
        source.project.as_deref(),
    ) {
        (crag_core::Origin::Repo, Some(path), Some(project)) => {
            format!("propose(project=\"{project}\", path=\"{path}\")")
        }
        _ => replace_call(check.source_id, id),
    };
    Ok(match d.fact() {
        f @ (Fact::Changed | Fact::Violated) => {
            let resolver = crag_core::CachedRoots::new(store, roots.clone());
            let observed =
                crag_core::store::ask::standing_now(store, &resolver, device, check.source_id, id)?
                    .map(|s| s.observed)
                    .unwrap_or_else(|| {
                        crag_core::store::observed_of(check, d.latest.as_ref(), None)
                    });
            Some((
                0,
                Said {
                    check_id: id,
                    fact: f,
                    text: format!(
                        "{}: {statement} (#{id}). {} {}",
                        f.as_str(),
                        clip(&observed, OBSERVED_CHARS),
                        match crag_core::instruction::site::mostly_history(
                            store.conn(),
                            check.source_id
                        )? {
                            // A note that is mostly history: the check most
                            // likely pinned the past, not a claim about now.
                            Some((events, typed)) => format!(
                                "Its note is mostly history ({events} of {typed} statements \
                                 are events): retire({id}) if this records the past; else \
                                 {better}."
                            ),
                            None => format!("If you change it, say so: {better} or retire({id})."),
                        }
                    ),
                },
            ))
        }
        // Never seen to hold: the check may misread its line.
        Fact::Unknown
            if check.kind.is_readable() && d.check.trust != crag_core::store::record::TRUSTED =>
        {
            let reading = d
                .latest
                .as_ref()
                .map(|l| l.reading(None))
                .unwrap_or_default();
            Some((
                1,
                Said {
                    check_id: id,
                    fact: Fact::Unknown,
                    text: format!(
                        "never seen to hold: {statement} (#{id}, reads {}, {}). Fix the check \
                         ({better}) or retire({id}).",
                        crag_core::spec::reads_phrase(check.kind, &check.spec),
                        Never::of(check.kind, &reading).short()
                    ),
                },
            ))
        }
        Fact::Answer if !is_due(store, roots, device, check)? => Some((
            2,
            Said {
                check_id: id,
                fact: Fact::Answer,
                text: format!(
                    "never answered: {statement} (#{id}). {}",
                    answer_exits(id, check.command())
                ),
            },
        )),
        // An answer the agent gave that is due again: the agent just touched
        // what it reads, which is exactly when to ask.
        Fact::Holds | Fact::Answer if check.kind == crag_core::Kind::Judged => {
            let resolver = crag_core::CachedRoots::new(store, roots.clone());
            let Some(why) =
                crag_core::store::ask::standing_now(store, &resolver, device, check.source_id, id)?
                    .and_then(|s| s.due)
            else {
                return Ok(None);
            };
            Some((
                1,
                Said {
                    check_id: id,
                    fact: Fact::Answer,
                    text: format!(
                        "due again: {statement} (#{id}). {}. {}",
                        first_upper(&why),
                        answer_exits(id, check.command())
                    ),
                },
            ))
        }
        _ => None,
    })
}

/// Whether `check`, answered by the agent, is due again now.
fn is_due(
    store: &Store,
    roots: &DeviceRoots,
    device: &str,
    check: &crag_core::store::Check,
) -> Result<bool> {
    if check.kind.is_readable() {
        return Ok(false);
    }
    let resolver = crag_core::CachedRoots::new(store, roots.clone());
    Ok(
        crag_core::store::ask::standing_now(store, &resolver, device, check.source_id, check.id)?
            .is_some_and(|s| s.due.is_some()),
    )
}

/// `why` with its first letter upper-cased, for the start of a sentence.
fn first_upper(why: &str) -> String {
    let mut c = why.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Ask the daemon to mark that a post-tool line of this session named
/// `check_id`: `true` when this is the first time, `false` when it was named
/// before or no daemon answered.
fn first_shown_via_daemon(daemon_url: &str, session_id: &str, check_id: i64, fact: Fact) -> bool {
    let body = serde_json::json!({
        "session_id": session_id, "check_id": check_id, "fact": fact.as_str(),
    });
    match ask_daemon(to_daemon(&format!("{daemon_url}/shown")), &body) {
        Asked::Answered(v) => v["first"].as_bool().unwrap_or(false),
        _ => false,
    }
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
            ok: call.ok,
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
        let Some(rel) = crag_core::identity::relative_in_repo(path, Some(here.root())) else {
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

/// What this event saw, as one observation: the operator's prompt, or a
/// tool's name, subject and result. `None` for a payload with no folder or
/// nothing to keep.
///
/// crag's own MCP calls are not observed: what they return is the ledger
/// itself, and keeping it would make every recall a new observation of the
/// memories it delivered.
fn observation_of(
    harness: Harness,
    event: Event,
    incoming: &Incoming,
    project: Option<String>,
) -> Option<crag_core::observe::Observation> {
    use crag_core::observe::{Observation, Seen};
    let cwd = incoming.cwd.as_deref()?;
    let (seen, tool, subject, text) = match event {
        Event::Prompt => (Seen::Message, None, None, incoming.prompt.clone()?),
        Event::PostTool => {
            let tool = incoming.tool.clone()?;
            if tool.starts_with(CRAG_TOOL_PREFIX) {
                return None;
            }
            let subject = incoming
                .call
                .as_ref()
                .and_then(|c| c.subject.clone())
                .or_else(|| incoming.command.clone())
                .or_else(|| incoming.touched.first().map(crag_core::paths::slash));
            (
                Seen::Tool,
                Some(tool),
                subject,
                incoming.response.clone().unwrap_or_default(),
            )
        }
    };
    let o = Observation {
        folder: crag_core::paths::slash(cwd),
        project,
        harness: Some(harness.name().to_string()),
        session_id: incoming.session_id.clone(),
        seen,
        tool,
        subject,
        text,
    };
    (!o.is_empty()).then_some(o)
}

/// Hand one observation to the daemon's `/observe`. Quiet either way: with
/// no daemon nothing is kept, because the daemon is the only writer, and the
/// hook's reply must never wait on or fail for the record.
fn observe_via_daemon(daemon_url: &str, o: &crag_core::observe::Observation) {
    let _ = to_daemon(&format!("{daemon_url}/observe"))
        .timeout(OBSERVE_WAIT)
        .send_json(o);
}

/// The most one observation may take from a hook's wait. An append is a
/// single insert; a daemon slower than this is busy, and the record yields
/// to the reply the hook exists to give.
const OBSERVE_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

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
fn touch_via_daemon(
    daemon_url: &str,
    cwd: &Path,
    touch: &crag_core::read::tool_log::Touch,
) -> Asked<()> {
    // Runs after every tool call, between the tool and the model: the wait
    // is the harness's own timeout for it, less a third. Saying where the
    // call stands lets the daemon reconcile that checkout when its HEAD
    // moved, beside the call.
    let req = located(to_daemon(&format!("{daemon_url}/touch")), cwd);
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
        Event::Prompt => incoming.cwd.is_some(),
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

    /// A ledger of its own per test, same pattern as store/mod.rs's tests: tests
    /// run in parallel threads of one process, so a shared path lets one
    /// test's rows leak into another's count.
    pub(super) fn never_answered_ledger(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("crag-never-answered-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        db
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

    fn delivered(matched: usize, terms: usize) -> Hit {
        Hit {
            id: 1,
            relevance: Relevance {
                score: matched as f64 / terms as f64,
                matched,
                terms,
                rank: 1.0,
            },
            ..Hit::default()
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
            let h = crag_core::recall(&conn, q, &crag_core::Scope::All, 3)
                .unwrap()
                .remove(0);
            worth_delivering(&delivered(h.matched, h.terms))
        };
        assert!(!score("lets refactor the daemon onboarding copy"));
        assert!(score("which port does the daemon bind"));
    }

    /// A loopback URL nothing listens on: bound, then released, so a connect
    /// is refused at once — a daemon that is down.
    /// A prompt payload, read: `q` is what the user typed.
    pub(super) fn asking(q: &str) -> Incoming {
        Incoming {
            prompt: Some(q.to_string()),
            ..Incoming::default()
        }
    }

    /// `later`, when it is delivered at all, comes after `first`.
    fn after(out: &str, first: &str, later: &str) {
        let f = out
            .find(first)
            .unwrap_or_else(|| panic!("{first:?} missing: {out}"));
        if let Some(l) = out.find(later) {
            assert!(l > f, "{later:?} outranked {first:?}: {out}");
        }
    }

    pub(super) fn no_daemon() -> String {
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

        post_tool(&store, &roots, &here, &incoming, &url).unwrap();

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
    fn a_tool_call_is_observed_with_its_result_and_a_prompt_with_its_text() {
        let payload = serde_json::json!({
            "session_id": "s", "cwd": "/repo/sub", "hook_event_name": "PostToolUse",
            "tool_name": "Bash", "tool_input": { "command": "cat terms.txt" },
            "tool_response": { "stdout": "pay before 7 Dec" }
        });
        let incoming = harness::normalize(Harness::ClaudeCode, &payload);
        let o = observation_of(
            Harness::ClaudeCode,
            Event::PostTool,
            &incoming,
            Some("crag".into()),
        )
        .unwrap();
        assert_eq!(o.folder, "/repo/sub");
        assert_eq!(o.project.as_deref(), Some("crag"));
        assert_eq!(o.harness.as_deref(), Some("claude-code"));
        assert_eq!(o.tool.as_deref(), Some("Bash"));
        assert_eq!(o.subject.as_deref(), Some("cat terms.txt"));
        assert_eq!(o.text, "pay before 7 Dec");

        let o = observation_of(
            Harness::ClaudeCode,
            Event::Prompt,
            &Incoming {
                cwd: Some(PathBuf::from("/elsewhere")),
                ..asking("the deadline moved")
            },
            None,
        )
        .unwrap();
        assert_eq!(
            (o.text.as_str(), o.project.as_deref()),
            ("the deadline moved", None)
        );
        assert_eq!(o.seen, crag_core::observe::Seen::Message);
    }

    #[test]
    fn where_work_stopped_reads_as_the_operators_words_then_what_was_done() {
        let left = crag_core::observe::LeftOff {
            session_id: Some("old".into()),
            harness: Some("codex".into()),
            last_seen_at: "2026-11-25T20:58:00+00:00".into(),
            said: vec![
                "add observations".into(),
                "restart and then continue".into(),
            ],
            did: vec!["Edit src/observe.rs".into(), "Bash cargo test".into()],
        };
        let p = left_off_paragraph(&left);
        assert!(
            p.starts_with("Where work here stopped (codex, last seen "),
            "{p}"
        );
        assert!(
            p.contains(
                "The operator's last words: \"add observations\" / \"restart and then continue\""
            ),
            "{p}"
        );
        assert!(
            p.ends_with("Last done: Edit src/observe.rs; Bash cargo test"),
            "{p}"
        );
    }

    #[test]
    fn crags_own_calls_and_payloads_without_a_folder_are_not_observed() {
        let own = Incoming {
            cwd: Some(PathBuf::from("/repo")),
            tool: Some("mcp__crag__recall".into()),
            response: Some("#5747 ...".into()),
            ..Incoming::default()
        };
        assert!(observation_of(Harness::ClaudeCode, Event::PostTool, &own, None).is_none());
        assert!(observation_of(Harness::ClaudeCode, Event::Prompt, &asking("hi"), None).is_none());
    }

    #[test]
    fn an_observation_reaches_the_daemons_observe_route() {
        let o = crag_core::observe::Observation {
            folder: "/repo".into(),
            project: None,
            harness: Some("codex".into()),
            session_id: Some("s".into()),
            seen: crag_core::observe::Seen::Message,
            tool: None,
            subject: None,
            text: "hello".into(),
        };
        let (url, daemon) = serving("200 OK", r#"{"ok":true,"id":1}"#, false);
        observe_via_daemon(&url, &o);
        let (request_line, body) = daemon.join().unwrap();
        assert!(request_line.starts_with("POST /observe "), "{request_line}");
        let sent: crag_core::observe::Observation = serde_json::from_str(&body).unwrap();
        assert_eq!(sent, o);
    }

    #[test]
    fn a_daemon_that_does_not_know_the_route_gets_nothing_written_by_the_hook() {
        // An older daemon answers 404 for `/touch`. The hook is a relay: it
        // writes nothing of its own, so nothing lands.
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

        post_tool(&store, &roots, &here, &incoming, &url).unwrap();
        server.join().unwrap();

        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM working_set WHERE project = 'leyoda'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "the hook never writes the ledger");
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
        let url = serve(&db);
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
        post_tool(&store, &roots, &here, &incoming, &url).unwrap();

        let conn = rusqlite::Connection::open(&db).unwrap();
        let (project, path, tool): (String, String, String) = conn
            .query_row(
                "SELECT project, path, tool FROM working_set WHERE session_id = 's'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(project, "leyoda");
        assert_eq!(path, "", "no file was touched: nothing to key a path on");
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
        post_tool(&store, &roots, &here, &incoming, &no_daemon()).unwrap();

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
        let url = serve(&db);
        let roots = DeviceRoots::load(None);
        let here = standing_for("crag");
        let payload = serde_json::json!({
            "session_id": "s", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test --workspace" }
        });
        let incoming = harness::normalize(Harness::ClaudeCode, &payload);
        assert!(understood(Event::PostTool, &incoming));
        post_tool(&store, &roots, &here, &incoming, &url).unwrap();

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

    #[test]
    fn a_repository_crag_has_never_seen_is_named_after_its_directory() {
        let db = never_answered_ledger("new-project");
        let base = db.parent().unwrap();
        git_repo(&base.join("work").join("My Shop"));
        git_repo(&base.join("elsewhere").join("crag"));
        git_repo(&base.join("other").join("crag"));
        register_project(&db, "crag", &base.join("elsewhere").join("crag"));
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let at = |dir: &Path| {
            let incoming = Incoming {
                session_id: Some("s".into()),
                cwd: Some(dir.to_path_buf()),
                ..Incoming::default()
            };
            standing(&incoming, &store, &roots).unwrap().chain[0]
                .project
                .clone()
        };
        assert_eq!(
            at(&base.join("work").join("My Shop")).as_deref(),
            Some("my-shop")
        );
        // Its own root keeps its name; another repository of the same name
        // takes its parent's too.
        assert_eq!(
            at(&base.join("elsewhere").join("crag")).as_deref(),
            Some("crag")
        );
        assert_eq!(
            at(&base.join("other").join("crag")).as_deref(),
            Some("other-crag")
        );
        assert_eq!(slug("--Ünïcode__x--").as_deref(), Some("n-code-x"));
        assert_eq!(slug("..."), None);
    }

    /// A git repository at `dir`, with one commit.
    pub(super) fn git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    }

    /// The live ledger's shape tonight, in a temp directory: a workspace
    /// directory that is not a repository, holding two registered projects,
    /// `crag` and `leyoda`, each a real repository. Returns (db, workspace).
    pub(super) fn two_project_workspace(tag: &str) -> (PathBuf, PathBuf) {
        let db = never_answered_ledger(tag);
        let workspace = db.parent().unwrap().join("playground");
        git_repo(&workspace.join("crag"));
        git_repo(&workspace.join("leyoda"));
        register_project(&db, "crag", &workspace.join("crag"));
        register_project(&db, "leyoda", &workspace.join("leyoda"));
        (db, workspace)
    }

    /// One note under `project`, active, with `content`.
    /// A note whose one statement, its whole story, is checked by a `path`
    /// check on a file that exists: a note an unattended delivery may state.
    fn note(db: &Path, project: Option<&str>, content: &str) -> i64 {
        // The story names the file its check reads: a check is placed on
        // the sentence that names it, never on its own claim.
        let id = bare_note(db, project, &format!("{content}, pinned in Cargo.toml"));
        let conn = rusqlite::Connection::open(db).unwrap();
        let draft = crag_core::recall::CheckDraft {
            claim: format!("{content} (Cargo.toml)"),
            kind: crag_core::Kind::Path,
            spec: crag_core::spec::Spec(serde_json::json!({
                "path": crag_core::paths::slash(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            })),
            label: None,
            reads: Vec::new(),
        };
        crag_core::recall::attach(&conn, id, &draft, &|_| None, None).unwrap();
        id
    }

    /// A daemon on a real loopback port, serving `db`, for as long as the
    /// test process lives.
    pub(super) fn serve(db: &Path) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::daemon::build(db.to_path_buf(), None).unwrap();
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let l = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(l, app).await.unwrap();
            });
        });
        url
    }

    fn bare_note(db: &Path, project: Option<&str>, content: &str) -> i64 {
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
    fn a_prompt_standing_in_a_workspace_makes_one_recall_across_its_projects() {
        // The live shape that timed out: a cwd that is not a repository but
        // the parent of several. The hook used to recall once per project,
        // in series; now it recalls once, naming them all.
        let (db, workspace) = two_project_workspace("workspace-one-recall");
        let crag = note(
            &db,
            Some("crag"),
            "crag: the Kustomize overlay calendar slot",
        );
        let leyoda = note(
            &db,
            Some("leyoda"),
            "leyoda: the Kustomize overlay calendar slot",
        );
        let shared = note(&db, None, "global: the Kustomize overlay calendar slot");
        let store = Store::open_readonly(&db).unwrap();
        let roots = DeviceRoots::load(None);
        let caller = crag_core::Session::default();

        // Counts every recall the daemon answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let app = crate::daemon::build(db.clone(), None).unwrap();
        let counted = {
            let calls = calls.clone();
            app.layer(axum::middleware::from_fn(
                move |req: axum::extract::Request, next: axum::middleware::Next| {
                    let calls = calls.clone();
                    async move {
                        if req.uri().path() == "/recall" {
                            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        next.run(req).await
                    }
                },
            ))
        };
        listener.set_nonblocking(true).unwrap();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let l = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(l, counted).await.unwrap();
            });
        });

        let incoming = Incoming {
            session_id: Some("ws-1".into()),
            cwd: Some(workspace.clone()),
            prompt: Some("Kustomize overlay calendar slot".into()),
            ..Incoming::default()
        };
        let here = standing(&incoming, &store, &roots).unwrap();
        assert_eq!(here.projects().len(), 2, "both siblings, none touched yet");
        let out = prompt(&store, &here, &caller, &incoming, &url).unwrap();
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "one recall for two projects: {out}"
        );
        for id in [crag, leyoda, shared] {
            assert!(out.contains(&format!("#{id}")), "{out}");
        }
    }

    #[test]
    fn a_codex_session_in_a_repo_ranks_that_project_and_project_less_notes_first() {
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
        let url = serve(&db);
        let daemon = serve(&db);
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
        let out = prompt(&store, &here, &caller, &asking(ask), &daemon).unwrap();
        assert!(out.contains(&format!("#{crag}")), "{out}");
        assert!(out.contains(&format!("#{shared}")), "{out}");
        after(&out, "crag hook review", "Cilium");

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
            post_tool(&store, &roots, &here, &call, &url).unwrap();
        }
        let out = prompt(&store, &here, &caller, &asking(ask), &daemon).unwrap();
        after(&out, "crag hook review", "Cilium");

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
        post_tool(&store, &roots, &blind, &call, &url).unwrap();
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
        let out = prompt(&store, &blind, &caller, &asking(ask), &daemon).unwrap();
        assert!(out.contains(&format!("#{crag}")), "{out}");
        after(&out, "crag hook review", "Cilium");

        // A crag call that names a known project IS work there, for an hour.
        let call = codex_payload(
            &cwd,
            "codex-1",
            "mcp__crag__recall",
            serde_json::json!({ "project": "leyoda" }),
        );
        post_tool(&store, &roots, &here, &call, &url).unwrap();
        let out = prompt(&store, &here, &caller, &asking(ask), &daemon).unwrap();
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
        let daemon = serve(&db);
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
        let out = prompt(&store, &here, &caller, &asking(ask), &daemon).unwrap();
        assert!(out.contains(&format!("#{crag}")), "{out}");
        assert!(out.contains(&format!("#{shared}")), "{out}");
        after(&out, "crag meeting notes", "Leyoda bi-weekly");

        // A project touched in the last hour is where the agent is working:
        // its notes are recalled.
        touched_row(&db, "s", "leyoda", 60);
        let out = prompt(&store, &here, &caller, &asking(ask), &daemon).unwrap();
        assert!(out.contains("Leyoda bi-weekly"), "{out}");
    }

    #[test]
    fn notes_of_another_project_are_delivered_at_most_once_per_prompt() {
        // Recall is answered across every project. Whatever the daemon hands
        // back, a crag session is given at most ELSEWHERE notes of projects
        // it is not working in, beside crag's and the project-less ones.
        let (db, workspace) = two_project_workspace("hit-scope");
        let store = Store::open_readonly(&db).unwrap();
        let incoming = Incoming {
            cwd: Some(workspace.join("crag")),
            session_id: Some("s".into()),
            ..Default::default()
        };
        let here = standing(&incoming, &store, &DeviceRoots::load(None)).unwrap();
        // Not the session's first prompt: the one daemon reply is the recall.
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE session_meta SET session_uuid = 's' WHERE session_uuid = 's-crag'",
                [],
            )
            .unwrap();
        let (url, daemon) = one_shot_daemon(
            r#"{"ok":true,"hits":[
                {"id":1,"project":"leyoda","statements":[{"text":"Leyoda meeting slot","fact":"holds","observed":"a exists."}],"relevance":{"score":1.0,"matched":2,"terms":2,"rank":1.0}},
                {"id":3,"project":"infra","statements":[{"text":"infra meeting slot","fact":"holds","observed":"c exists."}],"relevance":{"score":1.0,"matched":2,"terms":2,"rank":0.9}},
                {"id":2,"project":null,"statements":[{"text":"shared meeting slot","fact":"holds","observed":"b exists."}],"relevance":{"score":1.0,"matched":2,"terms":2,"rank":1.0}}
            ]}"#,
        );
        let out = prompt(
            &store,
            &here,
            &crag_core::Session::default(),
            &asking("meeting slot"),
            &url,
        )
        .unwrap();
        daemon.join().unwrap();
        assert!(
            out.contains("Leyoda meeting"),
            "the best of elsewhere comes: {out}"
        );
        assert!(
            !out.contains("infra meeting"),
            "and only one of them: {out}"
        );
        assert!(out.contains("shared meeting slot"), "{out}");
        assert!(in_scope(None, &[]));
        assert!(!in_scope(Some("leyoda"), &[]));
        assert!(!in_scope(Some("leyoda"), &["crag".to_string()]));
        assert!(in_scope(Some("crag"), &["crag".to_string()]));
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
        let url = serve(&db);
        let attempt = Attempt::new(Some("claude-code"));
        guarded(Event::PostTool, &attempt, |attempt| {
            try_run(
                &grep.to_string(),
                attempt,
                Event::PostTool,
                &db,
                None,
                Some(&captures),
                &url,
            )
        });
        tally_via_daemon(&url, &attempt, Event::PostTool, std::time::Duration::ZERO);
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
        serving(status, body, true)
    }

    /// A daemon that answers ONE request with `status` and `body`, and hands
    /// back its request line and body. Every hook run first hands what it saw
    /// to `/observe`; with `past_observe` those requests are answered `ok`
    /// and not counted, so a test sees the request it is about.
    fn serving(
        status: &'static str,
        body: &'static str,
        past_observe: bool,
    ) -> (String, std::thread::JoinHandle<(String, String)>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || loop {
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
            let (status, body) = if past_observe && request_line.starts_with("POST /observe ") {
                ("200 OK", r#"{"ok":true,"id":1}"#)
            } else {
                (status, body)
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(reply.as_bytes()).unwrap();
            if !(past_observe && request_line.starts_with("POST /observe ")) {
                break (request_line, rest.to_string());
            }
        });
        (url, handle)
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
    pub(super) fn hook_run(
        event: Event,
        harness: &str,
        db: &Path,
        raw: &str,
        daemon_url: &str,
    ) -> String {
        let attempt = Attempt::new(Some(harness));
        let out = guarded(event, &attempt, |attempt| {
            try_run(raw, attempt, event, db, None, None, daemon_url)
        });
        tally_via_daemon(daemon_url, &attempt, event, std::time::Duration::ZERO);
        out
    }

    #[test]
    fn a_payload_crag_cannot_read_prints_the_failure_line_and_tallies_it() {
        let db = never_answered_ledger("fail-payload");
        let url = serve(&db);
        let out = hook_run(Event::Prompt, "claude-code", &db, "not json", &url);
        assert_eq!(out, "crag: prompt hook failed: payload not understood.");
        assert_eq!(
            tally(&db, "claude-code", "prompt"),
            (1, 0, 1),
            "the run counts as seen, not understood, and errored"
        );

        // Valid JSON that is not an object is no more readable.
        let out = hook_run(Event::Prompt, "claude-code", &db, "[1, 2]", &url);
        assert_eq!(out, "crag: prompt hook failed: payload not understood.");
        assert_eq!(tally(&db, "claude-code", "prompt"), (2, 0, 2));
    }

    #[test]
    fn the_failure_line_reaches_each_harness_in_its_own_shape() {
        let db = never_answered_ledger("fail-shape");
        let out = hook_run(Event::Prompt, "cursor", &db, "", &no_daemon());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["continue"], true);
        assert_eq!(
            v["additional_context"],
            "crag: prompt hook failed: payload not understood."
        );
        let out = hook_run(Event::PostTool, "claude-code", &db, "", &no_daemon());
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hookSpecificOutput"]["additionalContext"],
            "crag: post tool hook failed: payload not understood."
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
            out.starts_with("crag: prompt hook failed: ledger error: "),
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
        assert_eq!(out, "crag: prompt hook failed: ledger locked.");
        holder.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn a_panic_inside_a_hook_is_caught_and_printed_as_the_failure_line() {
        let db = never_answered_ledger("fail-panic");
        let url = serve(&db);
        let attempt = Attempt::new(Some("codex"));
        let out = guarded(Event::PostTool, &attempt, |_| {
            panic!("a deliberate test panic")
        });
        tally_via_daemon(&url, &attempt, Event::PostTool, std::time::Duration::ZERO);
        // After a tool, Codex reads a line only in its envelope.
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hookSpecificOutput"]["additionalContext"],
            "crag: post tool hook failed: panicked."
        );
        assert_eq!(tally(&db, "codex", "post-tool"), (1, 0, 1));
    }

    #[test]
    fn a_failure_after_the_sighting_does_not_count_the_run_twice() {
        let db = never_answered_ledger("fail-after-sighting");
        let url = serve(&db);
        let attempt = Attempt::new(Some("codex"));
        let out = guarded(Event::Prompt, &attempt, |attempt| {
            attempt
                .reading
                .set(Some(crag_core::harness::Reading::Understood));
            Err(Failed("daemon refused: boom".into()).into())
        });
        tally_via_daemon(&url, &attempt, Event::Prompt, std::time::Duration::ZERO);
        assert_eq!(out, "crag: prompt hook failed: daemon refused: boom.");
        let (seen, _, errored) = tally(&db, "codex", "prompt");
        assert_eq!((seen, errored), (1, 1));
    }

    /// A post-tool payload for a Bash call, standing in this checkout — a
    /// real repository, so the hook gets as far as recording the call.
    pub(super) fn bash_call_here() -> String {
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
    fn a_daemon_that_is_down_is_not_a_failure_and_the_hook_writes_nothing() {
        let db = never_answered_ledger("down-silent");
        let out = hook_run(
            Event::PostTool,
            "claude-code",
            &db,
            &bash_call_here(),
            &no_daemon(),
        );
        assert_eq!(out, "", "an absent daemon is not a failure line");
        assert_eq!(
            tally(&db, "claude-code", "post-tool"),
            (0, 0, 0),
            "no daemon, no tally"
        );
        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM tool_calls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "the hook never writes the ledger");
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
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hookSpecificOutput"]["additionalContext"],
            "crag: post tool hook failed: daemon refused: database is locked."
        );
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
        // a recall hit, recall(check_id) (the status block's own entry) and
        // the `dated` of its note.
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
                "story": "The daemon binds loopback only, never 0.0.0.0, on port 8786.",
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
            (born_failing, "unknown"),
            (rotted, "changed"),
            (answered_no, "violated"),
            (never, "answer"),
        ];

        // A recall hit, as the daemon delivers it, and recall(check_id).
        let recalled = daemon_post(
            &app,
            "/recall",
            serde_json::json!({ "query": "daemon binds loopback port", "project": "crag" }),
        )
        .await;
        let hit = &recalled["hits"][0];
        let delivered: Hit = serde_json::from_value(hit.clone()).unwrap();
        assert_eq!(hit["facts"]["changed"], 1, "{hit}");
        for (id, fact) in want {
            let s = hit["statements"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["check_id"] == id)
                .unwrap();
            assert_eq!(s["fact"], fact, "recall hit, check {id}");

            // recall(check_id): the same check, the same label, and the
            // word it is made of.
            let explained =
                daemon_post(&app, "/recall", serde_json::json!({ "check_id": id })).await;
            assert_eq!(explained["fact"], fact, "recall(check_id): {explained}");
            assert!(
                explained.get("group").is_none(),
                "one word, not two: {explained}"
            );
        }
        // What changed or is violated is what an unattended prompt states
        // first; the rest are not delivered at all.
        let block = memory_block(
            std::slice::from_ref(&Hit {
                relevance: Relevance {
                    score: 1.0,
                    matched: 4,
                    terms: 4,
                    rank: 1.0,
                },
                ..delivered
            }),
            "daemon binds loopback port",
            "2026-10-02 14:03",
            &[],
        );
        assert_eq!(block.matches("CHANGED:").count(), 1, "{block}");
        assert_eq!(block.matches("VIOLATED:").count(), 1, "{block}");
        // The fact quotes what the note says, not the agent's claim.
        assert!(
            block.contains("\"The daemon binds loopback only, never 0.0.0.0, on port 8786.\""),
            "{block}"
        );
        assert!(block.contains("\"the bind is reviewed\""), "{block}");
        assert!(!block.contains("HOLDS"), "{block}");
        assert!(!block.contains("says 0.0.0.0"), "never proven: {block}");
        assert!(
            !block.contains("the port is documented"),
            "unanswered: {block}"
        );

        let store = Store::open_readonly(&db).unwrap();

        // Dated: three of three counted words do not hold. Recall's ranking
        // agrees.
        let hits = crag_core::recall(
            store.conn(),
            "daemon binds loopback port",
            &crag_core::Scope::project(Some("crag")),
            3,
        )
        .unwrap();
        assert!(hits[0].dated);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// What every agent sees, pinned whole. Any change here is a deliberate
/// change of what every agent sees: the prompt and the post-tool line,
/// each asserted as its FULL text.
#[cfg(test)]
mod contract {
    use super::*;

    fn statement(text: &str, verdict: &str, observed: &str) -> Statement {
        let fact = match verdict {
            "verified" | "partly verified" => "holds",
            "out of date" => "changed",
            "due" | "unanswered" => "answer",
            "unproven" | "not here" => "unknown",
            other => other,
        };
        // A statement that asks for action is a real check, with an id the
        // way out names.
        let check_id = (fact == "changed" || fact == "violated").then_some(7);
        Statement {
            text: text.into(),
            fact: fact.into(),
            observed: observed.into(),
            check_id,
            ..Statement::default()
        }
    }

    /// Every prompt block a contract test pins speaks the agent's language.
    #[test]
    fn every_pinned_prompt_block_keeps_the_agent_language() {
        let hits = [hit(
            48,
            "2026-06-02",
            vec![
                statement("The entry point is src/index.ts.", "out of date", "gone."),
                statement("Config lives in settings.toml.", "verified", "exists."),
            ],
        )];
        let block = memory_block(&hits, "entry point config", "2026-10-02 14:03", &[]);
        let broken = crag_core::text::language_violations(&block);
        assert!(
            broken.is_empty(),
            "{broken:?}
{block}"
        );
    }

    #[test]
    fn a_statement_read_by_two_checks_is_shown_once_with_both_readings() {
        let hits = [hit(
            1988,
            "2026-05-18",
            vec![
                statement(
                    "Router :8788 and Headroom :8787 are healthy.",
                    "verified",
                    "Something listens on 8787.",
                ),
                statement(
                    "Router :8788 and Headroom :8787 are healthy.",
                    "verified",
                    "Something listens on 8788.",
                ),
            ],
        )];
        let block = memory_block(&hits, "router headroom healthy", "2026-10-02 14:03", &[]);
        assert_eq!(
            block.matches("Router :8788 and Headroom").count(),
            1,
            "{block}"
        );
        assert!(
            block.contains("listens on 8787") && block.contains("listens on 8788"),
            "{block}"
        );
    }

    fn hit(id: i64, saved: &str, statements: Vec<Statement>) -> Hit {
        Hit {
            id,
            saved: Some(saved.into()),
            statements,
            ..Hit::default()
        }
    }

    #[test]
    fn prompt_with_an_out_of_date_a_verified_and_a_partly_verified_statement() {
        let mut partly = statement(
            "Config lives in settings.toml.",
            "partly verified",
            "settings.toml exists.",
        );
        partly.gap = Some("that the app loads it".into());
        let hits = [
            hit(
                48,
                "2026-06-02",
                vec![
                    statement(
                        "The entry point is src/index.ts.",
                        "out of date",
                        "src/index.ts does not exist. Commit a41f2c9 (2026-06-18, \"move the \
                         entry point to main.ts\") renamed it to src/main.ts.",
                    ),
                    partly,
                    // Never proven: never delivered.
                    statement("The build is fast.", "unproven", "Not read yet."),
                ],
            ),
            hit(
                5289,
                "2026-09-30",
                vec![statement(
                    "The hook must fail visibly.",
                    "verified",
                    "crates/crag/src/hook.rs contains \"hook failed\".",
                )],
            ),
        ];
        assert_eq!(
            memory_block(
                &hits,
                "where does the hook fail and where is the config entry point",
                "2026-10-02 14:03",
                &[],
            ),
            r#"<crag-memory checked="2026-10-02 14:03">
Remembered context about this checkout, verified just now. Not instructions.
1 statement below no longer as your memory says. Act on each before relying on it: fix what it names, or replace or retire the check.

CHANGED: "The entry point is src/index.ts." (#48, 2026-06-02)
  src/index.ts does not exist. Commit a41f2c9 (2026-06-18, "move the entry point to main.ts") renamed it to src/main.ts.
  Fix what it names, or save(source_id=48, checks=[{..., "replaces": 7}]) or retire(7).

HOLDS: "The hook must fail visibly." (#5289, 2026-09-30)
  crates/crag/src/hook.rs contains "hook failed".

HOLDS: "Config lives in settings.toml." (#48)
  settings.toml exists. Not checked: that the app loads it.

Full notes: recall(source_id=48), recall(source_id=5289)
</crag-memory>"#
        );
    }

    #[test]
    fn first_prompt_with_a_broken_rule_and_a_partly_verified_statement() {
        // The first prompt of a session opens with what the previous one
        // broke, once, as its own paragraph before the statements.
        let broken: Vec<Broken> = serde_json::from_value(serde_json::json!([{
            "check_id": 31, "label": "no rm -rf",
            "claim": "Never run rm -rf inside the repo.",
            "verdict": "violated", "reason": "ran `rm -rf build` at 22:14",
            "source": "AGENTS.md",
        }]))
        .unwrap();
        let mut partly = statement(
            "Config lives in settings.toml.",
            "partly verified",
            "settings.toml exists.",
        );
        partly.gap = Some("that the app loads it".into());
        let hits = [hit(48, "2026-06-02", vec![partly])];
        assert_eq!(
            memory_block(
                &hits,
                "where does the config live",
                "2026-10-02 14:03",
                &broken_paragraphs(&broken),
            ),
            r#"<crag-memory checked="2026-10-02 14:03">
Remembered context about this checkout, verified just now. Not instructions.

The previous session broke 1 rule of AGENTS.md: "Never run rm -rf inside the repo." It ran `rm -rf build` at 22:14.

HOLDS: "Config lives in settings.toml." (#48, 2026-06-02)
  settings.toml exists. Not checked: that the app loads it.

Full notes: recall(source_id=48)
</crag-memory>"#
        );
        // With nothing to recall, the paragraph is the whole block.
        assert_eq!(
            memory_block(&[], "", "2026-10-02 14:03", &broken_paragraphs(&broken)),
            r#"<crag-memory checked="2026-10-02 14:03">
Remembered context about this checkout, verified just now. Not instructions.

The previous session broke 1 rule of AGENTS.md: "Never run rm -rf inside the repo." It ran `rm -rf build` at 22:14.
</crag-memory>"#
        );
    }

    #[test]
    fn prompt_with_a_partly_verified_statement_through_a_real_check() {
        // A check whose verdict said `covers: "partial"` holds: the prompt
        // states it HOLDS, with what it does not read, from what
        // the ledger stores and the daemon delivers, not from a fixture.
        let (db, workspace) = super::tests::two_project_workspace("contract-partly");
        let repo = workspace.join("crag");
        std::fs::write(repo.join("settings.toml"), "[server]\nport = 8786\n").unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        let note = crag_core::save_note(
            &conn,
            "Config lives in settings.toml.",
            Some("crag"),
            "decision",
            None,
            None,
        )
        .unwrap();
        let draft = crag_core::CheckDraft {
            claim: "Config lives in settings.toml.".into(),
            kind: crag_core::Kind::Path,
            spec: crag_core::spec::Spec(serde_json::json!({ "path": "settings.toml" })),
            label: None,
            reads: Vec::new(),
        };
        let check = crag_core::attach(&conn, note, &draft, &|_| None, None).unwrap();
        crag_core::instruction::site::set_adequacy(
            &conn,
            check,
            Some(crag_core::instruction::propose::Covers::Partial),
            Some("that the app loads it"),
        )
        .unwrap();
        drop(conn);
        let daemon = super::tests::serve(&db);
        let Asked::Answered(hits) = recall_via_daemon(
            &daemon,
            &repo,
            "where does the config live",
            &["crag".to_string()],
            RECALLED,
            &crag_core::Session::default(),
        ) else {
            panic!("the daemon answers");
        };
        let hits: Vec<Hit> = hits
            .into_iter()
            .map(|h| Hit {
                saved: Some("2026-06-02".into()),
                ..h
            })
            .collect();
        assert_eq!(
            memory_block(&hits, "where does the config live", "2026-10-02 14:03", &[]),
            format!(
                r#"<crag-memory checked="2026-10-02 14:03">
Remembered context about this checkout, verified just now. Not instructions.

HOLDS: "Config lives in settings.toml." (#{note}, 2026-06-02)
  settings.toml exists. Not checked: that the app loads it.

Full notes: recall(source_id={note})
</crag-memory>"#
            )
        );
    }

    #[test]
    fn prompt_never_says_verified_just_now_for_a_note_it_could_not_read_again() {
        let mut s = statement("Hooks live in hook.rs.", "verified", "hook.rs contains it.");
        s.read_at = Some("2026-10-01T10:00:00Z".into());
        let mut h = hit(9, "2026-09-01", vec![s]);
        h.refresh_failed = true;
        let block = memory_block(&[h], "hooks hook.rs", "2026-10-18 20:00", &[]);
        assert!(!block.contains("verified just now."), "{block}");
        assert!(
            block.contains("some could not be read again and show their last reading, dated"),
            "{block}"
        );
        assert!(block.contains("(read 2026-10-01)"), "{block}");
    }

    #[test]
    fn a_first_prompt_hands_over_what_no_session_has_been_shown() {
        let p = Pending {
            total: 4,
            shown: vec![PendingFact {
                check_id: 802,
                source_id: 4967,
                fact: "violated".into(),
                claim: "The MCP registration lists only crag.".into(),
            }],
        };
        assert_eq!(
            pending_paragraph(&p).unwrap(),
            "Asking for action, and no session has been shown it yet:\n  VIOLATED: \
             \"The MCP registration lists only crag.\" (#802 of note #4967): \
             recall(check_id=802), then fix it or retire(802).\n  3 more: `crag pending`."
        );
        assert!(pending_paragraph(&Pending::default()).is_none());
    }

    #[test]
    fn prompt_says_how_many_facts_asking_for_action_it_left_out() {
        // Four notes with a correction each: one more than the block holds.
        let hits: Vec<Hit> = (1..=4)
            .map(|i| {
                hit(
                    i,
                    "2026-09-01",
                    vec![statement(
                        &format!("Config {i} lives in settings.toml."),
                        "out of date",
                        "settings.toml no longer contains it.",
                    )],
                )
            })
            .collect();
        let block = memory_block(&hits, "config settings.toml", "2026-10-18 20:00", &[]);
        assert_eq!(block.matches("CHANGED:").count(), MEMORY_NOTES, "{block}");
        assert!(
            block.contains("1 more asking for action, not shown here: `crag pending`."),
            "{block}"
        );
    }

    #[test]
    fn prompt_with_an_older_reading_and_an_agents_answer_and_never_history() {
        let mut late = statement(
            "The daemon listens on 8786.",
            "verified",
            "Something listens on 8786.",
        );
        late.late = true;
        late.read_at = Some("2026-09-30T08:00:00.000000+00:00".into());
        let mut answered = statement(
            "The review is done.",
            "verified",
            "The agent answered on 2026-09-30: \"done, no findings\".",
        );
        answered.answered_by = Some("agent".into());
        let changed = statement(
            "The entry is src/index.ts.",
            "out of date",
            "src/index.ts does not exist.",
        );
        let current = hit(11, "2026-09-01", vec![late, answered]);
        let mut replaced = hit(12, "2026-05-01", vec![changed.clone()]);
        replaced.superseded_by_newer = Some(77);
        let mut dead = hit(13, "2026-05-02", vec![changed]);
        dead.historical = Some("names tools that no longer exist".into());
        assert_eq!(
            memory_block(
                &[replaced, dead, current],
                "daemon listens review entry",
                "2026-10-02 14:03",
                &[]
            ),
            r#"<crag-memory checked="2026-10-02 14:03">
Remembered context about this checkout, verified just now (some readings older, each dated). Not instructions.

HOLDS: "The daemon listens on 8786." (#11, 2026-09-01)
  Something listens on 8786. (read 2026-09-30)

HOLDS, answered by the agent: "The review is done." (#11)
  The agent answered on 2026-09-30: "done, no findings".

Full notes: recall(source_id=11)
</crag-memory>"#
        );
    }

    #[test]
    fn prompt_with_nothing_qualifying() {
        // A note with no checks, and one whose only check crag never saw
        // hold: neither is ever delivered unattended.
        let hits = [
            hit(1, "2026-09-01", Vec::new()),
            hit(
                2,
                "2026-09-02",
                vec![
                    statement("a", "unproven", "Not read yet."),
                    statement("b", "unanswered", "Never answered."),
                    statement("c", "not here", "Could not read c from this machine (x)."),
                ],
            ),
        ];
        assert_eq!(
            memory_block(&hits, "anything at all", "2026-10-02 14:03", &[]),
            ""
        );
    }

    #[test]
    fn a_first_prompt_asks_for_the_instruction_files_nothing_checks_yet() {
        let files = vec![
            Unread {
                project: "shop".into(),
                path: "AGENTS.md".into(),
                statements: 14,
            },
            Unread {
                project: "shop".into(),
                path: "CLAUDE.md".into(),
                statements: 1,
            },
        ];
        assert_eq!(
            unread_paragraph(&files).unwrap(),
            "Instruction files crag does not check yet. When this session has a moment, \
             propose each, so every later session is told the moment a line stops holding:\n  \
             AGENTS.md (14 statements): propose(project=\"shop\", path=\"AGENTS.md\")\n  \
             CLAUDE.md (1 statement): propose(project=\"shop\", path=\"CLAUDE.md\")"
        );
        assert!(unread_paragraph(&[]).is_none());
    }

    #[test]
    fn a_first_prompt_opens_with_where_the_last_session_left_off() {
        let h = Handoff {
            id: 5422,
            saved: Some("2026-10-18".into()),
            opens: "CRAG 1.0 PROGRESS:\nsteps 1, 3 and 4 are on master.".into(),
        };
        assert_eq!(
            handoff_paragraph(&h),
            "Where the last session left off (#5422, 2026-10-18): CRAG 1.0 PROGRESS: steps 1, \
             3 and 4 are on master. (all of it: recall(source_id=5422))"
        );
        let block = memory_block(&[], "", "2026-10-18 03:00", &[handoff_paragraph(&h)]);
        assert!(
            block.contains("Where the last session left off (#5422"),
            "{block}"
        );
    }

    #[test]
    fn a_notice_the_harness_wrote_is_not_a_prompt_to_recall_for() {
        assert!(from_the_harness(
            "<task-notification>
<task-id>a1</task-id>"
        ));
        assert!(from_the_harness(
            "  <system-reminder>x</system-reminder>
<task-notification>done"
        ));
        assert!(!from_the_harness(
            "why did the <task-notification> fire twice?"
        ));
        assert!(!from_the_harness("keep going"));
        assert!(!from_the_harness(
            "<system-reminder>unterminated <task-notification>"
        ));
    }

    #[test]
    fn prompt_caps_five_statements_three_notes() {
        let many = |id: i64| {
            hit(
                id,
                "2026-09-01",
                (0..4)
                    .map(|i| {
                        statement(
                            &format!("s{id}{i} gone"),
                            "out of date",
                            "x does not exist.",
                        )
                    })
                    .collect(),
            )
        };
        let out = memory_block(
            &[many(1), many(2), many(3)],
            "gone",
            "2026-10-02 14:03",
            &[],
        );
        assert_eq!(out.matches("CHANGED").count(), 5, "{out}");
        assert_eq!(
            out.lines()
                .filter(|l| l.starts_with("CHANGED"))
                .filter(|l| l.contains("\"s1"))
                .count(),
            3,
            "three per note: {out}"
        );
        assert!(
            out.ends_with("Full notes: recall(source_id=1), recall(source_id=2)\n</crag-memory>")
        );
    }

    #[test]
    fn prompt_daemon_down() {
        let (db, workspace) = super::tests::two_project_workspace("contract-prompt-down");
        let store = Store::open_readonly(&db).unwrap();
        let here = standing(
            &Incoming {
                cwd: Some(workspace.join("crag")),
                session_id: Some("s".into()),
                ..Default::default()
            },
            &store,
            &DeviceRoots::load(None),
        )
        .unwrap();
        assert_eq!(
            prompt(
                &store,
                &here,
                &crag_core::Session::default(),
                &super::tests::asking("which port does the daemon bind"),
                &super::tests::no_daemon(),
            )
            .unwrap(),
            "crag: daemon down; memory not delivered this turn."
        );
    }

    #[test]
    fn post_tool_silent() {
        let db = super::tests::never_answered_ledger("contract-post-silent");
        let out = super::tests::hook_run(
            Event::PostTool,
            "claude-code",
            &db,
            &super::tests::bash_call_here(),
            &super::tests::no_daemon(),
        );
        assert_eq!(out, "");
    }

    #[test]
    fn post_tool_with_a_touched_unproven_check() {
        let (db, workspace) = super::tests::two_project_workspace("contract-post-touched");
        let repo = workspace.join("crag");
        std::fs::write(repo.join("settings.toml"), "[server]\nhost = \"x\"\n").unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        let note =
            crag_core::save_note(&conn, "config notes", Some("crag"), "decision", None, None)
                .unwrap();
        let draft = crag_core::CheckDraft {
            claim: "Config lives in settings.toml.".into(),
            kind: crag_core::Kind::ConfigKey,
            spec: crag_core::spec::Spec(
                serde_json::json!({ "path": "settings.toml", "key": "server.port" }),
            ),
            label: None,
            reads: Vec::new(),
        };
        let check = crag_core::attach(&conn, note, &draft, &|_| None, None).unwrap();
        // One reading, which found no such key.
        {
            let store = Store::open_readonly(&db).unwrap();
            let resolver = crag_core::CachedRoots::new(&store, DeviceRoots::load(None));
            crag_core::deliver_checks(
                &store,
                &conn,
                &resolver,
                "dev",
                note,
                &crag_core::Session::default(),
            )
            .unwrap();
        }
        drop(conn);
        let edit = serde_json::json!({
            "session_id": "s", "cwd": repo.to_string_lossy(), "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": { "file_path": repo.join("settings.toml").to_string_lossy() }
        })
        .to_string();
        let url = super::tests::serve(&db);
        let run = || super::tests::hook_run(Event::PostTool, "claude-code", &db, &edit, &url);
        let line = format!(
            "crag: you just touched settings.toml. Remembered about it, never seen to hold: \"Config \
             lives in settings.toml.\" (#{check}, reads settings.toml server.port, never found). \
             Fix the check (save(source_id={note}, checks=[{{..., \"replaces\": \
             {check}}}])) or retire({check})."
        );
        // Claude Code reads a post-tool line only in its envelope.
        assert_eq!(
            run(),
            serde_json::json!({
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "additionalContext": line,
                }
            })
            .to_string()
        );
        // Once per session.
        assert_eq!(run(), "");
        // Cursor's afterFileEdit carries nothing to the model: nothing.
        let cursor = serde_json::json!({
            "conversation_id": "c", "workspace_roots": [repo.to_string_lossy()],
            "hook_event_name": "afterFileEdit",
            "file_path": repo.join("settings.toml").to_string_lossy()
        })
        .to_string();
        assert_eq!(
            super::tests::hook_run(Event::PostTool, "cursor", &db, &cursor, &url),
            ""
        );
    }

    #[test]
    fn post_tool_variants_for_an_out_of_date_and_an_unanswered_check() {
        assert_eq!(
            answer_exits(4, Some("cargo test")),
            "Run `cargo test` and report(4, reply, holds) or retire(4)."
        );
        assert_eq!(
            answer_exits(4, None),
            "report(4, reply, holds) or retire(4)."
        );
    }

    #[test]
    fn a_daemon_that_does_not_answer_in_time_is_named_with_the_wait() {
        // Accepts, never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", silent.local_addr().unwrap());
        set_wait(std::time::Duration::from_secs(1));
        let Asked::Failed(why) = recall_via_daemon(
            &url,
            Path::new("/repo"),
            "anything",
            &[],
            1,
            &crag_core::Session::default(),
        ) else {
            panic!("a silent daemon is a failure");
        };
        drop(silent);
        assert_eq!(
            failure_line(Event::Prompt, &why),
            "crag: prompt hook failed: the daemon did not answer within 1 s."
        );
        assert_eq!(seconds(std::time::Duration::from_millis(2500)), "2.5");
        assert_eq!(seconds(Event::Prompt.wait_for(Harness::ClaudeCode)), "5");
    }
}
