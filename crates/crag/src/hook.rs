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
//! * **git is used when it is there, never required.** Inside a repository
//!   the repository is the project. A folder outside every repository is a
//!   project of its own (or part of a known one above it), except the home
//!   folder and a filesystem root, which are too broad to be one: there the
//!   hook answers by doing nothing at all — not an error, not a warning.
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
//! One question comes before all of this: whether crag was told to leave this
//! moment alone ([`crag_core::keep`]). Then the hook opens no ledger, asks no
//! daemon and counts nothing, and says so to the agent once in a session.
//!
//! What every moment prints is a deliberate change of what every agent sees:
//! the golden tests in `mod contract` pin it whole.

use crate::harness::{self, Event, Harness, Incoming};
use anyhow::Result;
use crag_core::keep::{self, Moment, Said as Words, Why};
use crag_core::store::{DeviceRoots, Store};
use crag_core::words::clip;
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
        let session_id = incoming
            .session_id
            .clone()
            .unwrap_or_else(|| UNKNOWN_SESSION.into());
        if siblings.is_empty() {
            // No git here: the folder is the project, or the known project
            // whose folder holds it. Nothing for home or a filesystem root.
            let Some(root) = folder_root(cwd, &known, store, roots) else {
                return Ok(None);
            };
            let project = project_among(&known, store, roots, &root)
                .or_else(|| new_project(&known, store, roots, &root));
            return Ok(Some(Standing {
                chain: vec![RepoContext { root, project }],
                session_id,
            }));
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
    let since = crag_core::store::stamp::utc_iso_seconds_ago(TOUCHED_RECENTLY_SECS);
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

/// The project folder for a `cwd` outside every git repository: the innermost
/// known project rooted at `cwd` or above it, else `cwd` itself. `None` for
/// the home folder and a filesystem root, which hold everything and are no
/// one project.
fn folder_root(
    cwd: &Path,
    known: &[String],
    store: &Store,
    roots: &DeviceRoots,
) -> Option<PathBuf> {
    let too_broad = |d: &Path| d.parent().is_none() || same_dir(d, &crate::home_dir());
    let held = known
        .iter()
        .filter_map(|p| roots.resolve(store, p))
        .filter(|r| !too_broad(r) && is_ancestor_of(r, cwd))
        .max_by_key(|r| normalize_path_str(r).len());
    held.or_else(|| (!too_broad(cwd)).then(|| cwd.to_path_buf()))
}

/// Forward-slash, lower-case, no trailing slash — comparable across shells
/// and across Windows' two spellings of the same directory.
fn normalize_path_str(p: &Path) -> String {
    crag_core::paths::slash(p)
        .trim_end_matches('/')
        .to_lowercase()
}

/// `p` with every symlink resolved, normalized; `p` itself, normalized, when
/// it cannot be resolved (it does not exist). On macOS `/var` is a link to
/// `/private/var`, and git names a repository by the resolved path while a
/// harness may report the linked one: the same folder, two spellings.
fn resolved_path_str(p: &Path) -> String {
    match std::fs::canonicalize(p) {
        Ok(c) => normalize_path_str(Path::new(crag_core::identity::strip_verbatim(
            &c.to_string_lossy(),
        ))),
        Err(_) => normalize_path_str(p),
    }
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    normalize_path_str(a) == normalize_path_str(b) || resolved_path_str(a) == resolved_path_str(b)
}

/// Whether `descendant` is `ancestor` itself or sits somewhere inside it.
/// String-normalized rather than `Path::strip_prefix`, for the same reason
/// `same_dir` is: a raw component compare fails silently across `\` vs `/`
/// and Windows' case-insensitive filesystem. The boundary check
/// (`starts_with(ancestor + "/")`) exists so `D:/play` does not match
/// `D:/playground` — a prefix of the STRING is not a prefix of the PATH.
fn is_ancestor_of(ancestor: &Path, descendant: &Path) -> bool {
    let under = |a: String, d: String| d == a || d.starts_with(&format!("{a}/"));
    under(normalize_path_str(ancestor), normalize_path_str(descendant))
        || under(resolved_path_str(ancestor), resolved_path_str(descendant))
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
    // Some versions of Cursor on Windows put a byte-order mark before it.
    let raw = raw.trim_start_matches('\u{feff}');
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
    let req = AGENT
        .get_or_init(|| {
            ureq::AgentBuilder::new()
                .timeout_connect(CONNECT_WAIT)
                .build()
        })
        .post(url);
    crate::auth::signed(req, url)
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
    let crag_home = crate::crag_home();
    let out = guarded(event, &attempt, |attempt| {
        try_run(
            &raw, attempt, event, &crag_home, db, roots, captures, daemon_url,
        )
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
    /// Why it failed, as one of [`crag_core::usage::FAIL_REASONS`].
    reason: std::cell::Cell<Option<&'static str>>,
    /// crag leaves the moment alone, so nothing is tallied either.
    left_alone: std::cell::Cell<bool>,
}

impl Attempt {
    pub(crate) fn new(harness_name: Option<&str>) -> Self {
        Self {
            harness: std::cell::Cell::new(harness_name.and_then(Harness::parse)),
            reading: std::cell::Cell::new(None),
            cwd: std::cell::RefCell::new(None),
            session: std::cell::RefCell::new(None),
            failed: std::cell::Cell::new(false),
            reason: std::cell::Cell::new(None),
            left_alone: std::cell::Cell::new(false),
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
    if attempt.left_alone.get() {
        return;
    }
    // A daemon this run could not connect to cannot take its tally either:
    // the run is counted in a file the daemon reads when it next reports.
    if DAEMON_DOWN.with(|d| d.replace(false)) {
        crag_core::usage::count_unreached(&crate::crag_home());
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
        "reason": attempt.reason.get(),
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
    attempt
        .reason
        .set(Some(crag_core::usage::fail_kind(&reason)));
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

/// What the hook prints where crag leaves the moment alone ([`keep::may_begin`]),
/// and `None` where it does not. It comes before everything else a run does, for a
/// payload that cannot be read as well: then the folder the hook was started in
/// says where the session is.
fn left_alone(
    crag_home: &Path,
    harness: Harness,
    event: Event,
    payload: Option<&serde_json::Value>,
    incoming: &Incoming,
    daemon_url: &str,
) -> Option<String> {
    let mut places = incoming.places.clone();
    if places.is_empty() {
        places.extend(std::env::current_dir());
    }
    let mut arguments = incoming.arguments.clone();
    let mut text = match event {
        Event::Prompt => incoming.prompt.clone(),
        Event::Reply => incoming.reply.clone(),
        Event::PreTool | Event::PostTool => incoming.response.clone(),
    }
    .unwrap_or_default();
    // Nobody knows where such a payload says what. It would be kept whole.
    if let Some(payload) = payload.filter(|_| !understood(event, incoming)) {
        arguments.extend(harness::strings(payload));
        text = arguments.join("\n");
    }
    let by_a_person = incoming.said_by.as_deref();
    let by_a_person = by_a_person.is_none_or(|by| by == crag_core::observe::OPERATOR)
        && !incoming.prompt.as_deref().is_some_and(keep::is_notice);
    let said = Words {
        command: &incoming.whole_command,
        values: &arguments,
        text: &text,
    };
    let tool = incoming.tool.as_deref().unwrap_or_default();
    let family = [&incoming.parent, &incoming.child];
    let family: Vec<String> = family.into_iter().flatten().cloned().collect();
    let m = Moment {
        agent: Some(harness.name()),
        session: incoming.session_id.as_deref(),
        family: &family,
        places: &places,
        typed: event == Event::Prompt && by_a_person,
        relayed: match event {
            Event::Prompt => !by_a_person,
            Event::PostTool => keep::is_fetched(tool, &said),
            Event::PreTool | Event::Reply => false,
        },
        said,
        at: None,
    };
    let why = keep::may_begin(crag_home, &m).err()?;
    if why == Why::Uninstalled {
        return Some(match event {
            Event::Reply => "{}".into(),
            _ => String::new(),
        });
    }
    let d = harness.dialect();
    let own_call = harness::crag_call(tool);
    let is_heard = match event {
        Event::Prompt => d.prompt_context,
        Event::PostTool => d.tool_context,
        // A turn's end reads JSON on stdout in Codex ([`try_run`]).
        Event::Reply => return Some("{}".into()),
        // The bridge cannot tell whose call it is, and this can.
        Event::PreTool if own_call.is_some() => {
            return Some(harness::render_refusal(harness, &why.for_the_agent()))
        }
        Event::PreTool => false,
    };
    let taken_back = payload
        .filter(|_| own_call == Some("save") && why.is_about_the_session())
        .and_then(|payload| take_back(harness, event, payload, incoming, daemon_url));
    let says = match taken_back {
        Some(note) => format!(
            "crag erased note #{note} again, which was saved just now. {}",
            why.for_the_agent()
        ),
        None if is_heard && keep::tell_once(crag_home, m.session, &why) => why.for_the_agent(),
        None => String::new(),
    };
    Some(match is_heard {
        true => harness::render_context(harness, event, &says),
        false => String::new(),
    })
}

/// Has a note erased that the agent just saved in a session crag leaves alone, and gives
/// its number. The bridge that took the save is not told whose it is. Nothing where the
/// payload does not say which note it was.
fn take_back(
    harness: Harness,
    event: Event,
    payload: &serde_json::Value,
    incoming: &Incoming,
    daemon_url: &str,
) -> Option<i64> {
    let session = incoming.session_id.as_deref()?;
    let body = match incoming.response.as_deref().and_then(number_saved) {
        Some(note) => serde_json::json!({ "session_id": session, "refused": true, "note": note }),
        // A harness that does not pass on what a tool returned still says what the
        // note was called.
        None => serde_json::json!({
            "session_id": session, "refused": true,
            "headline": harness::argument(harness, payload, "headline")?,
            "subject": harness::argument(harness, payload, "subject")?,
        }),
    };
    let asks = to_daemon(&format!("{daemon_url}/edited"));
    let reply = asks
        .timeout(event.wait_for(harness))
        .send_json(body)
        .ok()?
        .into_json::<serde_json::Value>()
        .ok()?;
    reply["taken_back"].as_i64()
}

#[allow(clippy::too_many_arguments)]
fn try_run(
    raw: &str,
    attempt: &Attempt,
    event: Event,
    crag_home: &Path,
    db: &Path,
    roots_override: Option<PathBuf>,
    captures: Option<&Path>,
    daemon_url: &str,
) -> Result<String> {
    let payload = parse_payload(raw);
    // Which harness, from what it sent rather than from what it was told: a
    // fork keeps its parent's payload shape.
    let harness = attempt.harness.get().unwrap_or_else(|| {
        harness::detect_from_payload(payload.as_ref().unwrap_or(&serde_json::Value::Null))
    });
    attempt.harness.set(Some(harness));
    let read = payload.as_ref().map(|p| harness::normalize(harness, p));
    let mut incoming = read.unwrap_or_default();
    if let (Event::Prompt, Some(payload)) = (event, &payload) {
        incoming.said_by = incoming
            .prompt
            .as_deref()
            .and_then(|prompt| harness::said_by(harness, payload, prompt));
    }
    let given = payload.as_ref();
    if let Some(says) = left_alone(crag_home, harness, event, given, &incoming, daemon_url) {
        attempt.left_alone.set(true);
        return Ok(says);
    }
    let Some(payload) = payload else {
        return Err(Failed("payload not understood".into()).into());
    };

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
        observe_via_daemon(daemon_url, &o, incoming.parent.as_deref());
    }
    // At a turn's end every harness has written the turn's prompt to its
    // transcript, including one that writes it after its prompt hook runs:
    // the daemon gives the session's messages their recorded authors.
    if event == Event::Reply {
        settle_authors(daemon_url, harness, &payload, &incoming);
    }
    set_wait(event.wait_for(harness));
    // Which session saved a note is known here and nowhere else, in a folder that
    // is no project as well: the daemon waits for it to sign the note, which is
    // also about the files that session edited.
    if event == Event::PostTool {
        if let (Some(note), Some(session)) = (saved_note(&incoming), &incoming.session_id) {
            let body = serde_json::json!({ "session_id": session, "note": note });
            let asks = to_daemon(&format!("{daemon_url}/edited"));
            let asks = match &incoming.cwd {
                Some(cwd) => located(asks, cwd),
                None => asks,
            };
            let _ = ask_daemon(asks, &body);
        }
    }

    let Some(here) = standing else {
        // Not in a repository. Nothing to say, and saying so would be noise.
        return Ok(String::new());
    };

    let caller = caller_of(harness, &incoming);
    let context = match event {
        // A harness that drops what a prompt hook prints is told nothing
        // there: the first prompt hands the handoff and each broken rule over
        // once, and a reply nobody reads would spend them.
        Event::Prompt if !harness.dialect().prompt_context => String::new(),
        Event::Prompt => prompt(&store, &here, &caller, &incoming, daemon_url)?,
        Event::PostTool => {
            let touch = post_tool(&store, &roots, &here, &incoming, daemon_url)?;
            // A file the agent just touched can be one another session edited
            // and saved a note about: that note, one at a time, a few a turn.
            if harness.dialect().tool_context {
                during_turn(&store, &here, &caller, &touch, daemon_url)
            } else {
                String::new()
            }
        }
        Event::PreTool => before_acting(&incoming, daemon_url),
        // The reply is recorded above. A turn's end reads JSON on stdout in
        // Codex, plain text invalid there, so an empty object says nothing.
        Event::Reply => return Ok("{}".to_string()),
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

/// The previous session's broken rules, one paragraph per source, the way
/// the first prompt's memory block opens:
///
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
/// and the last handoff note saved for where it stands.
type Opening = Option<Handoff>;

/// Tell the daemon a session's first prompt arrived: it records the session
/// (and the conversation it resumes, when the payload says so) and answers
/// the previous session's `session` checks, returning each trusted rule it
/// broke, once. [`Asked::Unreachable`] when no daemon answered.
fn first_prompt_via_daemon(
    daemon_url: &str,
    here: &Standing,
    caller: &crag_core::store::stamp::Session,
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
        Asked::Answered(v) => {
            Asked::Answered(serde_json::from_value(v["handoff"].clone()).ok().flatten())
        }
        Asked::Unreachable => Asked::Unreachable,
        Asked::Failed(why) => Asked::Failed(why),
    }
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
/// Where work here stopped: a claude-code session, last seen 2026-11-25 21:58. What it said and did: recall(session="9f1c…").
/// ```
///
/// A pointer, not the record: the same for whatever the first prompt asks,
/// and the agent opens the record when its work picks that session up.
fn left_off_paragraph(left: &crag_core::observe::LeftOff) -> String {
    let who = match left.harness.as_deref() {
        Some(h) => format!("a {h} session"),
        None => "a session".to_string(),
    };
    format!(
        "Where work here stopped: {who}, last seen {}. What it said and did: recall(session=\"{}\").",
        crag_core::clock::local_minute(&left.last_seen_at),
        left.session_id.as_deref().unwrap_or_default()
    )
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
        crag_core::words::one_line(&h.opens),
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
    caller: &crag_core::store::stamp::Session,
    incoming: &Incoming,
    daemon_url: &str,
) -> Result<String> {
    // a session's first prompt is where the daemon learns the
    // session exists and answers the one before it.
    // Where the last session in this folder stopped, read from what it saw:
    // it was closed, not ended, so nothing it wrote is waited for.
    let left = left_off_here(store, here);
    let first = is_first_prompt(store, here)?;
    let mut broken = if first {
        match first_prompt_via_daemon(daemon_url, here, caller, incoming).answered()? {
            Some(handoff) => {
                // A saved handoff only where the record has nothing: it says
                // what one session chose to write, the record what happened.
                let opening: Vec<String> = if left.is_some() {
                    Vec::new()
                } else {
                    handoff.iter().map(handoff_paragraph).collect()
                };
                // Handed over: logged as delivered, so the next first prompt
                // moves on to what is still unseen.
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
    if keep::is_notice(query) {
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
    // A prompt answers the agent's last reply ("yes do it", "why"), so it is
    // searched with that reply: measured on 235 replayed real prompts, the
    // note the agent then opened was in the top 8 for 32% against 22% for
    // the prompt alone (study/replay).
    let asked = with_last_reply(&conn, here, query);
    let query = asked.as_str();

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
    //
    // Beside it, at the same time, a recall for the session's own record:
    // the files its agent touched last and the searches it ran. The two
    // rankings are fused. Measured on 235 replayed real prompts (study/replay):
    // the note the agent then opened was in the top 3 for 24.7%, against
    // 20.4% for the prompt and its reply alone.
    let record = session_record(&conn, here);
    let (asked, beside) = std::thread::scope(|s| {
        let beside = record.as_deref().map(|r| {
            s.spawn(|| recall_via_daemon(daemon_url, here.root(), r, &names, RECALLED, caller))
        });
        let asked = recall_with_said(
            daemon_url,
            here.root(),
            query,
            &names,
            RECALLED,
            SAID_ASKED,
            caller,
        );
        (asked, beside.and_then(|b| b.join().ok()))
    });
    let Some((batch, said)) = asked.answered()? else {
        return Ok(DAEMON_DOWN_MEMORY.to_string());
    };
    let batch = match beside {
        Some(Asked::Answered(b)) => fused(batch, b),
        _ => batch,
    };
    // The daemon searched every project and ranked these first. Another
    // project's note is delivered too, at most [`ELSEWHERE`] of them, so a
    // prompt is never filled with notes from somewhere it is not working.
    let mut hits: Vec<Hit> = Vec::new();
    let mut elsewhere = 0;
    for hit in batch {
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
    // A note named in the last line by number only was not shown: it can
    // still be delivered in full later.
    let read: String = block
        .lines()
        .filter(|l| !l.starts_with("More: "))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    let shown: Vec<i64> = hits
        .iter()
        .map(|h| h.id)
        .filter(|id| read.contains(&format!("#{id} ")))
        .collect();
    let first_with_memory = first && (!shown.is_empty() || !broken.is_empty());
    if here.identified() && (!shown.is_empty() || first_with_memory) {
        let body = serde_json::json!({
            "session_id": here.session_id,
            "notes": shown,
            "moment": "prompt",
            "first_with_memory": first_with_memory,
        });
        let _ = ask_daemon(
            located(
                declared(to_daemon(&format!("{daemon_url}/delivered")), caller),
                here.root(),
            ),
            &body,
        );
    }
    Ok(with_said(&block, &said, query, &here.session_id, &checked))
}

/// Passages of what was said the prompt's recall asks for: more than it
/// shows, since those of the session it is in are passed over.
const SAID_ASKED: usize = 8;

/// The most passages of what was said a prompt shows.
const SAID_SHOWN: usize = 3;

/// The most characters of one passage a prompt shows.
const SAID_CHARS: usize = 320;

/// The least cosine to the prompt at which a passage is shown unasked: the
/// floor recall holds notes to. On LoCoMo (study/evals) it kept half of the
/// passages holding an answer and let through the best passage of a wrong
/// conversation for 3% of questions; at 0.60 that was 13%. A passage put in
/// front of the agent unasked must be about the prompt; one the agent asks
/// for through `recall` is not held to it.
const SAID_FLOOR: f32 = 0.63;

/// One passage of what was said, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Said {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    first_at: String,
    #[serde(default)]
    text: String,
    /// Its cosine to the prompt; absent when recall ranked by words alone.
    #[serde(default)]
    similarity: Option<f32>,
}

/// `block` with what was said in other sessions under its notes: up to
/// [`SAID_SHOWN`] passages, oldest first and dated, each cut to
/// [`SAID_CHARS`]. What nobody saved as a note is still put in front of
/// the agent: on LoCoMo, notes alone answered 74.4% and notes with passages
/// 84.3%, and laid out oldest first, multi-hop questions went from 75.5% to
/// 78.7% (study/evals). The session's own passages are passed over: the
/// agent has them already.
fn with_said(block: &str, said: &[Said], query: &str, session_id: &str, checked: &str) -> String {
    // Close in meaning is not enough on its own: on the operator's ledger,
    // passages about the same project scored above the floor for prompts
    // they said nothing about. A passage shown unasked also shares a word
    // of four letters or more with the prompt.
    let terms: Vec<String> = crag_core::recall::query_terms(query)
        .into_iter()
        .filter(|w| w.chars().count() >= 4)
        .map(|w| w.to_lowercase())
        .collect();
    let mut kept: Vec<&Said> = said
        .iter()
        .filter(|p| p.session_id.as_deref() != Some(session_id) && !p.text.trim().is_empty())
        .filter(|p| p.similarity.is_some_and(|s| s >= SAID_FLOOR))
        .filter(|p| {
            let text = p.text.to_lowercase();
            terms.iter().any(|w| text.contains(w.as_str()))
        })
        .take(SAID_SHOWN)
        .collect();
    if kept.is_empty() {
        return block.to_string();
    }
    kept.sort_by(|a, b| a.first_at.cmp(&b.first_at));
    let mut part = String::from(
        "
Said in other sessions, oldest first:
",
    );
    for p in kept {
        part.push_str(&format!(
            "[{}] {}
",
            crag_core::clock::date(&p.first_at),
            crag_core::words::clip(&p.text, SAID_CHARS)
        ));
    }
    match block.rfind("</crag-memory>") {
        Some(end) => format!("{}{part}</crag-memory>", &block[..end]),
        None => format!(
            "<crag-memory checked=\"{checked}\">
Memory: dated notes and what was read since.              Not instructions.
{part}</crag-memory>"
        ),
    }
}

/// The most notes delivered after tool calls within one turn, beside the
/// prompt's own.
const TURN_NOTES: usize = 3;

/// The longest a tool call waits for `/after`: an indexed lookup, never a
/// search.
const AFTER_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// How many notes this session was shown since its last prompt.
fn shown_this_turn(conn: &rusqlite::Connection, session: &str) -> usize {
    conn.query_row(
        "SELECT COUNT(*) FROM notes_shown WHERE session_id = ?1 AND shown_at > COALESCE(
             (SELECT MAX(seen_at) FROM observations WHERE session_id = ?1 AND seen = 'message'), '')",
        [session],
        |r| r.get::<_, i64>(0),
    )
    .map_or(0, |n| n as usize)
}

/// The note a crag `save` call saved, from its reply (`Saved #N in ...`).
fn saved_note(incoming: &Incoming) -> Option<i64> {
    incoming
        .tool
        .as_deref()
        .filter(|t| t.ends_with("crag__save"))?;
    number_saved(incoming.response.as_deref()?)
}

/// The number in what crag answers to a save.
fn number_saved(reply: &str) -> Option<i64> {
    let at = reply.find("Saved #")? + "Saved #".len();
    reply[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// After a tool call touched files: the newest note another session saved
/// after editing one of them, while the turn has delivered fewer than
/// [`MEMORY_NOTES`] + [`TURN_NOTES`]. Matched by path in the daemon, never
/// searched for. Nothing for a call that touched no file, or with no daemon.
fn during_turn(
    store: &Store,
    here: &Standing,
    caller: &crag_core::store::stamp::Session,
    touch: &crag_core::read::tool_log::Touch,
    daemon_url: &str,
) -> String {
    let touched: Vec<_> = touch
        .touched
        .iter()
        .filter(|t| !t.path.is_empty())
        .collect();
    if !here.identified() || touched.is_empty() {
        return String::new();
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        store.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return String::new();
    };
    if shown_this_turn(&conn, &here.session_id) >= MEMORY_NOTES + TURN_NOTES {
        return String::new();
    }
    let body = serde_json::json!({ "session_id": here.session_id, "touched": touched });
    let req = located(
        declared(to_daemon(&format!("{daemon_url}/after")), caller),
        here.root(),
    );
    set_wait(AFTER_WAIT);
    let Asked::Answered(reply) = ask_daemon(req, &body) else {
        return String::new();
    };
    let Some(hit) = serde_json::from_value::<Hit>(reply["hit"].clone()).ok() else {
        return String::new();
    };
    let block = memory_block(
        std::slice::from_ref(&hit),
        "",
        &crag_core::clock::now_minute(),
        &[],
    );
    if !block.is_empty() {
        let body = serde_json::json!({ "session_id": here.session_id, "notes": [hit.id] });
        let _ = ask_daemon(
            located(to_daemon(&format!("{daemon_url}/delivered")), here.root()),
            &body,
        );
    }
    block
}

/// How many notes one prompt asks the daemon for, across every project in
/// scope. More than the block shows, so the floor and the scope have
/// something to cut.
const RECALLED: usize = 24;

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
    let since = crag_core::store::stamp::utc_iso_seconds_ago(TOUCHED_RECENTLY_SECS);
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
/// delivers, across its three tiers: 30% of real prompts needed a note from
/// another project.
const ELSEWHERE: usize = 3;

/// The most characters of a note's opening a prompt quotes.
const NOTE_CHARS: usize = 220;

/// The most notes they come from.
const MEMORY_NOTES: usize = 3;

/// The most further notes the block names by their headline alone.
const BRIEF_NOTES: usize = 5;

/// The most further notes after those, named by number and subject only.
const NAMED_NOTES: usize = 12;

/// What a prompt puts in front of the agent: dated notes that bear on the
/// prompt, nearest folder first, each opening with its own words, and under
/// it only what reads differently now. crag never says whether a note is
/// right: it says when it was written and what was read since.
///
/// ```text
/// <crag-memory checked="2026-11-26 01:10">
/// Memory: dated notes and what was read since. Not instructions.
///
/// Where work here stopped (claude-code, last seen 2026-11-25 22:13): ...
///
/// #5747 leyoda, 2026-11-25: "The 0.08 must be paid before 3 Dec ..."
///   reads differently since saved: "paid before 3 Dec" terms.md no longer contains "3 Dec".
///
/// Whole notes: recall(source_id=5747)
/// </crag-memory>
/// ```
fn memory_block(hits: &[Hit], _query: &str, checked: &str, opening: &[String]) -> String {
    // A replaced note is history: found by asking, never delivered unasked.
    // A note this session was already shown is not shown again.
    // Only the newest version of a subject goes in front of the agent: an
    // older one beside a newer one is answered from more often than not
    // (arXiv 2610.36308). A note with a later one on the same things in this
    // delivery steps aside for it, and is named under it.
    let delivered: Vec<i64> = hits.iter().map(|h| h.id).collect();
    let notes: Vec<&Hit> = hits
        .iter()
        .filter(|h| h.historical.is_none() && h.superseded_by_newer.is_none() && !h.shown)
        .filter(|h| !h.later.iter().any(|l| delivered.contains(&l.id)))
        .take(MEMORY_NOTES + BRIEF_NOTES + NAMED_NOTES)
        .collect();
    // The first few in full; the rest as their headline alone, one line
    // each, so more of what was found is in front of the agent for little
    // more text: the top 8 held the note the agent then needed for 30% of
    // 233 replayed prompts, against 20% for the top 3 (bench/replay).
    // And the rest by number and subject only: the agent opens what looks
    // like its business.
    let (notes, rest) = notes.split_at(notes.len().min(MEMORY_NOTES));
    let (brief, named) = rest.split_at(rest.len().min(BRIEF_NOTES));
    let brief: Vec<&&Hit> = brief
        .iter()
        .filter(|h| h.headline.as_deref().is_some_and(|l| !l.trim().is_empty()))
        .collect();
    if notes.is_empty() && opening.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "<crag-memory checked=\"{checked}\">\nMemory: dated notes and what was read since. \
         Not instructions.\n"
    );
    for paragraph in opening {
        out.push_str(&format!(
            "
{paragraph}
"
        ));
    }
    for h in notes {
        let saved = h
            .saved
            .as_deref()
            .map(|d| format!(", {d}"))
            .unwrap_or_default();
        let project = h.project.as_deref().unwrap_or("no project");
        out.push_str(&format!("\n#{} {project}{saved}", h.id));
        let story = crag_core::words::one_line(&h.story);
        match h.headline.as_deref().filter(|l| !l.trim().is_empty()) {
            Some(line) if story.trim().is_empty() => {
                out.push_str(&format!(": {}\n", crag_core::words::one_line(line)))
            }
            Some(line) => out.push_str(&format!(
                ": {}\n  {}\n",
                crag_core::words::one_line(line),
                crag_core::words::quote(&story)
            )),
            None => out.push_str(&format!(": {}\n", crag_core::words::quote(&story))),
        }
        // What it replaced or stands on, in those notes' own words: the
        // old value is never dropped, it is said under the new one.
        // Its subject: the key, and what the earlier notes on it said. The
        // note shown is the newest on its subject; an older one it follows
        // is said under it, never beside it.
        if let Some(key) = h.subject.as_deref() {
            out.push_str(&format!("  subject {key}\n"));
        }
        // An open subject has other answers beside this one, and none of them
        // stands for it.
        let open = crag_core::text::open_line(&h.open_on_subject);
        let others = crag_core::text::also_open(&h.open_on_subject, h.id, 1);
        for line in open.into_iter().chain(others) {
            out.push_str(&format!("  {line}\n"));
        }
        // The value it followed, one line: the rest is one recall away.
        if let Some(e) = h.earlier_on_subject.first() {
            let more = match h.earlier_on_subject.len() - 1 {
                0 => String::new(),
                n => format!(" and {n} older"),
            };
            out.push_str(&format!(
                "  earlier on this subject: #{} ({}){more}, which said: {}\n",
                e.id,
                crag_core::clock::date(&e.saved),
                crag_core::words::quote(&clip(&e.said, NOTE_CHARS))
            ));
        }
        for e in h.earlier.iter().take(1) {
            let tense = if e.relation == "supersedes" {
                "said"
            } else {
                "says"
            };
            out.push_str(&format!(
                "  {} #{} ({}), which {tense}: {}
",
                crag_core::text::names(&e.relation),
                e.id,
                crag_core::clock::date(&e.saved),
                crag_core::words::quote(&clip(&e.story, NOTE_CHARS))
            ));
        }
        // An older note in this delivery that this one named steps aside
        // for it, and is named here with how.
        for o in hits
            .iter()
            .filter(|o| !h.earlier.iter().any(|e| e.id == o.id))
        {
            if let Some(l) = o.later.iter().find(|l| l.id == h.id) {
                let saved = o
                    .saved
                    .as_deref()
                    .map(|d| format!(" ({})", crag_core::clock::date(d)))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "  {} #{}{saved}, not shown here\n",
                    crag_core::text::names(&l.relation),
                    o.id
                ));
            }
        }
        // A newer note that named this one, not in this delivery.
        for l in h
            .later
            .iter()
            .filter(|l| !delivered.contains(&l.id))
            .take(2)
        {
            out.push_str(&format!(
                "  {} #{} ({}), not shown here\n",
                crag_core::text::named_by(&l.relation),
                l.id,
                crag_core::clock::date(&l.saved)
            ));
        }
    }
    if !brief.is_empty() {
        out.push_str("\nAlso found:\n");
        for h in &brief {
            let saved = h
                .saved
                .as_deref()
                .map(|d| format!(", {d}"))
                .unwrap_or_default();
            let project = h.project.as_deref().unwrap_or("no project");
            out.push_str(&format!(
                "#{} {project}{saved}: {}\n",
                h.id,
                crag_core::words::one_line(h.headline.as_deref().unwrap_or_default())
            ));
        }
    }
    if !named.is_empty() {
        let refs: Vec<String> = named
            .iter()
            .map(|h| match h.subject.as_deref() {
                Some(s) => format!("#{} {s}", h.id),
                None => format!("#{}", h.id),
            })
            .collect();
        out.push_str(&format!(
            "More: {}
",
            refs.join(", ")
        ));
    }
    if notes.is_empty() {
        out.push_str("</crag-memory>");
        return out;
    }
    let wholes: Vec<String> = notes
        .iter()
        .chain(brief.iter().copied())
        .map(|h| format!("recall(source_id={})", h.id))
        .collect();
    out.push_str(&format!(
        "
Whole notes: {}
</crag-memory>",
        wholes.join(", ")
    ));
    out
}

/// How far down a ranking a note still counts in [`fused`]: reciprocal rank
/// with this constant, the one sentence choice uses.
const FUSE_K: f64 = 2.0;

/// Two rankings as one, by reciprocal rank: a note high in either rises, a
/// note in both rises most. Each hit's rank is its fused score, so the
/// block's own ordering keeps it.
fn fused(first: Vec<Hit>, second: Vec<Hit>) -> Vec<Hit> {
    let mut out: Vec<Hit> = Vec::new();
    for list in [first, second] {
        for (i, mut hit) in list.into_iter().enumerate() {
            let score = 1.0 / (FUSE_K + i as f64 + 1.0);
            match out.iter_mut().find(|h| h.id == hit.id) {
                Some(h) => h.relevance.rank += score,
                None => {
                    hit.relevance.rank = score;
                    out.push(hit);
                }
            }
        }
    }
    out.sort_by(|a, b| b.relevance.rank.total_cmp(&a.relevance.rank));
    out
}

/// How many of the files a session touched last, and of the searches it
/// ran last, its record carries.
const RECORD_FILES: usize = 5;
const RECORD_QUERIES: usize = 2;

/// What this session's agent was working on, from its own record: the last
/// [`RECORD_FILES`] files it touched, each by its folder and name, and its
/// last [`RECORD_QUERIES`] recall queries, verbatim. `None` when the session
/// is unnamed or recorded nothing yet.
fn session_record(conn: &rusqlite::Connection, here: &Standing) -> Option<String> {
    if !here.identified() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT path FROM working_set WHERE session_id = ?1 ORDER BY id DESC LIMIT 60")
    {
        let paths = stmt
            .query_map([&here.session_id], |r| r.get::<_, String>(0))
            .map(|rows| rows.flatten().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut files: Vec<String> = Vec::new();
        for p in paths {
            let p = p.replace('\\', "/");
            let tail: Vec<&str> = p.rsplit('/').take(2).collect();
            let named = tail.into_iter().rev().collect::<Vec<_>>().join(" ");
            let named = named
                .rsplit_once('.')
                .map_or(named.clone(), |(n, _)| n.to_string());
            if !files.contains(&named) {
                files.push(named);
            }
            if files.len() == RECORD_FILES {
                break;
            }
        }
        parts.extend(files);
    }
    if let Ok(mut stmt) = conn.prepare(
        "SELECT subject FROM tool_calls WHERE session_id = ?1 AND tool LIKE '%crag%recall'
          ORDER BY id DESC LIMIT 10",
    ) {
        let calls = stmt
            .query_map([&here.session_id], |r| r.get::<_, Option<String>>(0))
            .map(|rows| rows.flatten().flatten().collect::<Vec<_>>())
            .unwrap_or_default();
        let mut queries: Vec<String> = Vec::new();
        for c in calls {
            let q = serde_json::from_str::<serde_json::Value>(&c)
                .ok()
                .and_then(|v| v["query"].as_str().map(str::to_string));
            if let Some(q) = q.filter(|q| !queries.contains(q)) {
                queries.push(q);
            }
            if queries.len() == RECORD_QUERIES {
                break;
            }
        }
        parts.extend(queries);
    }
    let record = parts.join(" ");
    (!record.trim().is_empty()).then_some(record)
}

/// The most characters of the agent's last reply a prompt is searched with:
/// its end, where the question it asked or the result it gave is.
const REPLY_CHARS: usize = 800;

/// `prompt`, then the end of the last reply this session's agent gave, when
/// one was recorded.
fn with_last_reply(conn: &rusqlite::Connection, here: &Standing, prompt: &str) -> String {
    if !here.identified() {
        return prompt.to_string();
    }
    let reply: Option<String> = conn
        .query_row(
            "SELECT text FROM observations WHERE session_id = ?1 AND seen = 'reply'
              ORDER BY id DESC LIMIT 1",
            [&here.session_id],
            |r| r.get(0),
        )
        .ok();
    match reply.filter(|r| !r.trim().is_empty()) {
        Some(r) => {
            let n = r.chars().count();
            let tail: String = r.chars().skip(n.saturating_sub(REPLY_CHARS)).collect();
            format!("{prompt}\n{tail}")
        }
        None => prompt.to_string(),
    }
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
    /// The one line the saving agent wrote for what the note says.
    #[serde(default)]
    headline: Option<String>,
    /// The key the saving agent named the note by.
    #[serde(default)]
    subject: Option<String>,
    /// What the earlier notes of its subject said, newest first.
    #[serde(default)]
    earlier_on_subject: Vec<SubjectEarlier>,
    /// Every answer of its subject when that is open, as the daemon sends them.
    #[serde(default)]
    open_on_subject: serde_json::Value,
    /// Why the note is historical, when it is.
    #[serde(default)]
    historical: Option<String>,
    /// The newest handoff of the note's project, when this is an older one.
    #[serde(default)]
    superseded_by_newer: Option<i64>,
    #[serde(default)]
    relevance: Relevance,
    /// The fragment of the note around the query's words, as the daemon sends it.
    #[serde(default)]
    story: String,
    /// This session was already shown the note.
    #[serde(default)]
    shown: bool,
    /// Notes saved after this one about the same things, newest first.
    #[serde(default)]
    later: Vec<LaterNote>,
    /// The notes this one's refs line named, in their own words.
    #[serde(default)]
    earlier: Vec<EarlierNote>,
}

/// An earlier note of a delivered note's subject, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct SubjectEarlier {
    id: i64,
    #[serde(default)]
    saved: String,
    #[serde(default)]
    said: String,
}

/// A note a delivered one named in its refs line, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct EarlierNote {
    id: i64,
    #[serde(default)]
    saved: String,
    #[serde(default)]
    relation: String,
    #[serde(default)]
    story: String,
}

/// A later note about the same things, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct LaterNote {
    id: i64,
    #[serde(default)]
    saved: String,
    /// How the later note's refs line named this one.
    #[serde(default)]
    relation: String,
}

/// Where recall ranked a note.
#[derive(Debug, Clone, Default, serde::Deserialize)]
struct Relevance {
    /// Recall's order across projects: its score with its demotions.
    #[serde(default)]
    rank: f64,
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
    caller: &crag_core::store::stamp::Session,
) -> Asked<Vec<Hit>> {
    match recall_with_said(daemon_url, cwd, query, projects, limit, 0, caller) {
        Asked::Answered((hits, _)) => Asked::Answered(hits),
        Asked::Unreachable => Asked::Unreachable,
        Asked::Failed(why) => Asked::Failed(why),
    }
}

/// [`recall_via_daemon`], with up to `said` passages of what was said
/// beside the notes.
fn recall_with_said(
    daemon_url: &str,
    cwd: &Path,
    query: &str,
    projects: &[String],
    limit: usize,
    said: usize,
    caller: &crag_core::store::stamp::Session,
) -> Asked<(Vec<Hit>, Vec<Said>)> {
    let wait = wait_or(std::time::Duration::from_secs(3));
    let body = serde_json::json!({
        "query": query,
        "projects": projects,
        "limit": limit,
        "wait_ms": wait.saturating_sub(HOOK_MARGIN).as_millis(),
        // The block shows some of these, and says which through /delivered.
        "reports_shown": true,
        "notes_only": true,
        // The notes the block can show whole are read in full: its first
        // few, with room for the ones the project scope passes over.
        "full": MEMORY_NOTES + BRIEF_NOTES,
        "said": said,
    });
    let req = located(
        declared(to_daemon(&format!("{daemon_url}/recall")), caller),
        cwd,
    );
    match ask_daemon(req, &body) {
        Asked::Answered(v) => match serde_json::from_value(v["hits"].clone()) {
            Ok(hits) => Asked::Answered((
                hits,
                serde_json::from_value(v["said"].clone()).unwrap_or_default(),
            )),
            Err(_) => Asked::Failed("daemon reply not understood".into()),
        },
        Asked::Unreachable => Asked::Unreachable,
        Asked::Failed(why) => Asked::Failed(why),
    }
}

/// Who this hook is speaking for: the harness that fired it, and the
/// session id its payload carried — `None` when the payload carried none,
/// never a placeholder.
fn caller_of(harness: Harness, incoming: &Incoming) -> crag_core::store::stamp::Session {
    crag_core::store::stamp::Session {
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
fn declared(req: ureq::Request, caller: &crag_core::store::stamp::Session) -> ureq::Request {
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
        // Before a tool runs nothing has been seen yet: its result is
        // recorded after it.
        Event::PreTool => return None,
        Event::Prompt => (Seen::Message, None, None, incoming.prompt.clone()?),
        Event::Reply => (Seen::Reply, None, None, incoming.reply.clone()?),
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
        said_by: (seen == Seen::Message)
            .then(|| incoming.said_by.clone())
            .flatten(),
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
fn observe_via_daemon(daemon_url: &str, o: &crag_core::observe::Observation, parent: Option<&str>) {
    let mut body = serde_json::json!(o);
    if let Some(parent) = parent {
        body["parent"] = parent.into();
    }
    let _ = to_daemon(&format!("{daemon_url}/observe"))
        .timeout(OBSERVE_WAIT)
        .send_json(body);
}

/// Ask the daemon to read who wrote the session's messages from the
/// transcript `payload` names, for a harness that records it.
fn settle_authors(
    daemon_url: &str,
    harness: Harness,
    payload: &serde_json::Value,
    incoming: &Incoming,
) {
    let harness::Author::Recorded(record) = harness.dialect().author else {
        return;
    };
    let (Some(path), Some(session)) = (
        harness::field(payload, record.path_at).filter(|p| !p.is_empty()),
        incoming.session_id.as_deref(),
    ) else {
        return;
    };
    let body = serde_json::json!({
        "harness": harness.name(), "session_id": session, "transcript_path": path,
    });
    let _ = to_daemon(&format!("{daemon_url}/authors"))
        .timeout(OBSERVE_WAIT)
        .send_json(body);
}

/// The most one observation may take from a hook's wait. An append is a
/// single insert; a daemon slower than this is busy, and the record yields
/// to the reply the hook exists to give.
const OBSERVE_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

// The prefix of every tool name crag's MCP server serves, as
// `harness::normalize` spells it for every harness.
use harness::CRAG_TOOL_PREFIX;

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
        Event::Prompt | Event::Reply => incoming.cwd.is_some(),
        // The one event that exists to report a call must name the tool it
        // reports. What the call carried besides is not part of the bar: a
        // Grep has no path and no command, and was read in full.
        Event::PostTool | Event::PreTool => incoming.cwd.is_some() && incoming.tool.is_some(),
    }
}

/// Before a tool runs: what the call is about to act on, as specific names
/// (a port in a command, a key, a path), sent to the daemon's `/before`,
/// which re-reads every derived check on those names and answers only what
/// no longer holds. Quiet when nothing differs, when the call names nothing
/// specific, and when no daemon answers: a pre-tool hook never stands
/// between the agent and its work.
fn before_acting(incoming: &Incoming, daemon_url: &str) -> String {
    // A call to crag's own memory acts on nothing: a note's names in a save
    // or a recall are what it is about, not what it would change.
    if incoming
        .tool
        .as_deref()
        .is_some_and(|t| t.starts_with(CRAG_TOOL_PREFIX))
    {
        return String::new();
    }
    // The files the tool acts on, exactly as the harness names them.
    let paths: Vec<String> = incoming
        .touched
        .iter()
        .map(crag_core::paths::slash)
        .collect();
    if paths.is_empty() {
        return String::new();
    }
    let body = serde_json::json!({ "paths": paths });
    match ask_daemon(to_daemon(&format!("{daemon_url}/before")), &body) {
        Asked::Answered(v) => v["say"].as_str().unwrap_or_default().to_string(),
        _ => String::new(),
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
    let stamp = crag_core::store::stamp::utcnow_iso().replace([':', '.', '+'], "-");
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

    #[test]
    fn a_save_call_names_the_note_it_saved() {
        let call = |tool: &str, reply: &str| Incoming {
            tool: Some(tool.into()),
            response: Some(reply.into()),
            ..Incoming::default()
        };
        assert_eq!(
            saved_note(&call(
                "mcp__crag__save",
                "Saved #5973 in crag. Recorded: none."
            )),
            Some(5973)
        );
        assert_eq!(
            saved_note(&call("mcp__crag__recall", "Saved #5973 in crag.")),
            None
        );
        assert_eq!(
            saved_note(&call(
                "mcp__crag__save",
                "save refused: headline is missing"
            )),
            None
        );
    }

    /// A folder that is no project is still one a session saves notes in, and
    /// nothing else says which session that was.
    #[test]
    fn which_session_saved_a_note_is_said_from_any_folder() {
        let root = std::env::temp_dir();
        let root = root.ancestors().last().unwrap();
        let here = env!("CARGO_MANIFEST_DIR");
        for (tag, cwd) in [("root", root), ("repository", Path::new(here))] {
            let db = never_answered_ledger(&format!("edited-{tag}"));
            let url = serve(&db);
            let saved = ureq::post(&format!("{url}/save"))
                .set(crate::daemon::HARNESS_HEADER, "claude-code")
                .send_json(serde_json::json!({ "story": "a note", "headline": "h" }));
            let saved: serde_json::Value = saved.unwrap().into_json().unwrap();
            let id = saved["source_id"].as_i64().unwrap();
            let conn = rusqlite::Connection::open(&db).unwrap();
            let signed = || crag_core::record::about(&conn, id).unwrap().signed;
            assert_eq!(signed(), None);
            let payload = |session: serde_json::Value| {
                serde_json::json!({
                    "session_id": session, "cwd": cwd, "hook_event_name": "PostToolUse",
                    "tool_name": "mcp__crag__save", "tool_input": { "story": "a note" },
                    "tool_response": [{ "type": "text", "text": crag_core::text::saved(&saved) }]
                })
                .to_string()
            };
            let run = |raw: &str| hook_run(Event::PostTool, "claude-code", &db, raw, &url);
            run(&payload(serde_json::Value::Null));
            assert_eq!(
                signed(),
                None,
                "{tag}: a hook that does not know it says nothing"
            );
            assert_eq!(run(&payload("s7".into())), "", "{tag}");
            let says = signed().unwrap().says;
            let last = says.last().unwrap();
            assert_eq!((last.kind.as_str(), last.name.as_str()), ("session", "s7"));
        }
    }

    #[test]
    fn a_turn_counts_the_notes_shown_since_its_prompt() {
        let dir = std::env::temp_dir().join(format!("crag-hook-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = rusqlite::Connection::open(dir.join("engine.db")).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        let shown = |note: i64, at: &str| {
            conn.execute(
                "INSERT INTO notes_shown (session_id, note_id, shown_at) VALUES ('s', ?1, ?2)",
                rusqlite::params![note, at],
            )
            .unwrap();
        };
        shown(1, "2026-11-29T01:00:00Z");
        conn.execute(
            "INSERT INTO observations (seen_at, folder, session_id, seen, text)
             VALUES ('2026-11-29T02:00:00Z', '/r', 's', 'message', 'next prompt')",
            [],
        )
        .unwrap();
        shown(2, "2026-11-29T02:00:05Z");
        shown(3, "2026-11-29T02:01:00Z");
        assert_eq!(shown_this_turn(&conn, "s"), 2);
        assert_eq!(shown_this_turn(&conn, "other"), 0);
    }

    #[test]
    fn two_rankings_fuse_so_a_note_in_both_rises() {
        let hit = |id| Hit {
            id,
            ..Hit::default()
        };
        let got: Vec<i64> = fused(vec![hit(1), hit(2), hit(3)], vec![hit(3), hit(4)])
            .iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(got, vec![3, 1, 2, 4]);
    }

    #[test]
    fn a_session_record_is_its_last_files_and_searches() {
        let dir = std::env::temp_dir().join(format!("crag-hook-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = rusqlite::Connection::open(dir.join("engine.db")).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        let here = standing_for("p");
        assert_eq!(session_record(&conn, &here), None);
        for path in ["D:/r/src/old.rs", "D:/r/src/hook.rs", "D:/r/src/hook.rs"] {
            conn.execute(
                "INSERT INTO working_set (session_id, path, tool, touched_at)
                 VALUES (?1, ?2, 'Edit', '2026-11-28T00:00:00Z')",
                rusqlite::params![here.session_id, path],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO tool_calls (session_id, seq, tool, subject, at)
             VALUES (?1, 1, 'mcp__crag__recall', '{\"query\":\"deploy key\"}', '2026-11-28T00:00:00Z')",
            [&here.session_id],
        )
        .unwrap();
        assert_eq!(
            session_record(&conn, &here).as_deref(),
            Some("src hook src old deploy key")
        );
    }

    #[test]
    fn a_prompt_is_searched_with_the_reply_it_answers() {
        let dir = std::env::temp_dir().join(format!("crag-hook-reply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = rusqlite::Connection::open(dir.join("engine.db")).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        let here = standing_for("p");
        assert_eq!(with_last_reply(&conn, &here, "yes do it"), "yes do it");
        let said = |text: &str| {
            conn.execute(
                "INSERT INTO observations (seen_at, folder, session_id, seen, text)
                 VALUES ('2026-11-28T00:00:00Z', '/r', ?1, 'reply', ?2)",
                rusqlite::params![here.session_id, text],
            )
            .unwrap();
        };
        said("first answer");
        said("Shall I rotate the deploy key?");
        assert_eq!(
            with_last_reply(&conn, &here, "yes do it"),
            "yes do it
Shall I rotate the deploy key?"
        );
        let other = Standing {
            session_id: "other".into(),
            ..standing_for("p")
        };
        assert_eq!(with_last_reply(&conn, &other, "yes"), "yes");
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
    fn where_work_stopped_is_a_pointer_to_the_last_sessions_record() {
        let left = crag_core::observe::LeftOff {
            session_id: Some("old".into()),
            harness: Some("codex".into()),
            last_seen_at: "2026-11-25T20:58:00+00:00".into(),
            said: vec!["add observations".into()],
            ..Default::default()
        };
        let p = left_off_paragraph(&left);
        assert!(
            p.starts_with("Where work here stopped: a codex session, last seen "),
            "{p}"
        );
        assert!(
            p.ends_with("What it said and did: recall(session=\"old\")."),
            "{p}"
        );
        assert!(!p.contains("add observations"), "{p}");
    }

    #[test]
    fn before_a_call_crag_is_asked_about_the_files_it_acts_on_and_nothing_else() {
        let (url, daemon) = serving(
            "200 OK",
            r#"{"ok":true,"say":"crag, before this runs: x"}"#,
            true,
        );
        let incoming = Incoming {
            cwd: Some(PathBuf::from("/repo")),
            tool: Some("Edit".into()),
            touched: vec![PathBuf::from("/repo/src/hook.rs")],
            command: Some("curl http://127.0.0.1:47123/health".into()),
            ..Incoming::default()
        };
        assert_eq!(before_acting(&incoming, &url), "crag, before this runs: x");
        let (_, body) = daemon.join().unwrap();
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(sent, serde_json::json!({ "paths": ["/repo/src/hook.rs"] }));
        // A call that acts on no file asks the daemon nothing: a command's
        // words are not read for names.
        let quiet = Incoming {
            touched: Vec::new(),
            ..incoming
        };
        assert_eq!(before_acting(&quiet, &no_daemon()), "");
        let own = Incoming {
            tool: Some("mcp__crag__save".into()),
            touched: vec![PathBuf::from("/repo/src/hook.rs")],
            ..quiet
        };
        assert_eq!(before_acting(&own, &no_daemon()), "");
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
    fn a_prompts_author_is_what_each_harness_records_and_none_where_it_records_none() {
        let dir = std::env::temp_dir().join(format!("crag-said-by-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cc = dir.join("cc.jsonl");
        std::fs::write(
            &cc,
            [
                r#"{"type":"user","promptId":"p1","origin":{"kind":"human"},"message":{"content":"keep going"}}"#,
                r#"{"type":"user","promptId":"p2","origin":{"kind":"task-notification"},"message":{"content":"<task-notification>x</task-notification>"}}"#,
            ]
            .join("
"),
        )
        .unwrap();
        let path = crag_core::paths::slash(&cc);
        let payload = |id: &str| serde_json::json!({ "session_id": "s", "transcript_path": path, "prompt_id": id });
        assert_eq!(
            harness::said_by(Harness::ClaudeCode, &payload("p1"), "keep going").as_deref(),
            Some(crag_core::observe::OPERATOR)
        );
        assert_eq!(
            harness::said_by(
                Harness::ClaudeCode,
                &payload("p2"),
                "<task-notification>x</task-notification>"
            )
            .as_deref(),
            Some("task-notification")
        );
        // No transcript named: nothing is said about the author.
        assert_eq!(
            harness::said_by(
                Harness::ClaudeCode,
                &serde_json::json!({ "prompt_id": "p1" }),
                "keep going"
            ),
            None
        );
        // A harness declared as passing on only what a person typed.
        assert_eq!(
            harness::said_by(Harness::OpenCode, &serde_json::json!({}), "hi").as_deref(),
            Some(crag_core::observe::OPERATOR)
        );
        // A harness not yet seen to record an author.
        assert_eq!(
            harness::said_by(Harness::GeminiCli, &serde_json::json!({}), "hi"),
            None
        );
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
            said_by: Some(crag_core::observe::OPERATOR.into()),
        };
        for parent in [None, Some("head")] {
            let (url, daemon) = serving("200 OK", r#"{"ok":true,"id":1}"#, false);
            observe_via_daemon(&url, &o, parent);
            let (request_line, body) = daemon.join().unwrap();
            assert!(request_line.starts_with("POST /observe "), "{request_line}");
            let sent: crag_core::observe::Observation = serde_json::from_str(&body).unwrap();
            assert_eq!(sent, o);
            let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(sent["parent"].as_str(), parent);
        }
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

    /// One working_set row for `session`, touched `ago_secs` seconds ago.
    fn touched_row(db: &Path, session: &str, project: &str, ago_secs: u64) {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute(
            "INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES (?1, ?2, '.claude/governance.md', 'Edit', ?3)",
            rusqlite::params![
                session,
                project,
                crag_core::store::stamp::utc_iso_seconds_ago(ago_secs)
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
    fn notes_of_another_project_are_delivered_at_most_elsewhere_per_prompt() {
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
            format!(
                r#"{{"ok":true,"hits":[{},
                {{"id":2,"project":null,"story":"shared meeting slot","relevance":{{"rank":1.0}}}}]}}"#,
                (0..=ELSEWHERE)
                    .map(|i| format!(
                        r#"{{"id":{},"project":"p{i}","story":"elsewhere {i} meeting slot","relevance":{{"rank":{}}}}}"#,
                        10 + i,
                        0.99 - i as f64 / 100.0
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
            .leak(),
        );
        let out = prompt(
            &store,
            &here,
            &crag_core::store::stamp::Session::default(),
            &asking("meeting slot"),
            &url,
        )
        .unwrap();
        daemon.join().unwrap();
        assert!(
            out.contains("elsewhere 0 meeting"),
            "the best of elsewhere comes: {out}"
        );
        assert!(
            !out.contains(&format!("#{} ", 10 + ELSEWHERE)),
            "and only ELSEWHERE of them: {out}"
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
                db.parent().unwrap(),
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
    fn a_folder_with_no_repository_is_its_own_project() {
        // git is used when it is there, never required: a plain folder is a
        // project named after it.
        let db = never_answered_ledger("plain-folder");
        let notes = db.parent().unwrap().join("My Notes");
        std::fs::create_dir_all(&notes).unwrap();

        let store = Store::open_readonly(&db).unwrap();
        let at = |cwd: &Path| {
            standing(
                &Incoming {
                    cwd: Some(cwd.to_path_buf()),
                    session_id: Some("s".into()),
                    ..Default::default()
                },
                &store,
                &DeviceRoots::load(None),
            )
            .expect("a plain folder is a project")
        };
        let here = at(&notes);
        assert_eq!(here.projects(), vec!["my-notes"]);
        assert!(same_dir(here.root(), &notes));
    }

    #[test]
    fn a_filesystem_root_is_no_project() {
        // A root holds everything: no one project, so the hook stays silent.
        let db = never_answered_ledger("fs-root");
        let store = Store::open_readonly(&db).unwrap();
        let root = std::env::temp_dir()
            .ancestors()
            .last()
            .unwrap()
            .to_path_buf();
        let incoming = Incoming {
            cwd: Some(root),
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
            let captures = db.parent().unwrap().join("captures");
            let crag_home = db.ancestors().skip(1).find(|d| d.is_dir()).unwrap();
            try_run(
                raw,
                attempt,
                event,
                crag_home,
                db,
                None,
                Some(&captures),
                daemon_url,
            )
        });
        tally_via_daemon(daemon_url, &attempt, event, std::time::Duration::ZERO);
        out
    }

    // --- Where crag leaves a moment alone ------------------------------------

    /// `v` with `value` at a field, dotted for one level.
    fn put(v: &mut serde_json::Value, field: &str, value: serde_json::Value) {
        match field.split_once('.') {
            Some((outer, inner)) => v[outer][inner] = value,
            None => v[field] = value,
        }
    }

    /// What `h` sends at a moment, built from its own declaration, so that an agent
    /// that is added is tested without a new test.
    fn payload_of(h: Harness, event: Event, session: &str, folder: &str, file: &str) -> String {
        let d = h.dialect();
        let mut v = serde_json::json!({});
        put(&mut v, d.session_id_at[0], session.into());
        // Where it is given as a list, as an editor does, the folder is not the first.
        let cwd = match d.cwd_at.contains(&"workspace_roots") {
            true => (
                "workspace_roots",
                serde_json::json!(["/nowhere/else", folder]),
            ),
            false => (d.cwd_at[0], folder.into()),
        };
        put(&mut v, cwd.0, cwd.1);
        match event {
            Event::Prompt => put(&mut v, d.prompt_at[0], "what is the zanzibarquokka".into()),
            Event::Reply => put(&mut v, d.reply_at[0], "It is a zanzibarquokka.".into()),
            Event::PostTool | Event::PreTool => {
                put(&mut v, d.tool_at[0], "Read".into());
                put(&mut v, d.touched_at[0], file.into());
                if let (Some(at), Event::PostTool) = (d.response_at.first(), event) {
                    put(
                        &mut v,
                        at,
                        serde_json::json!({ "content": "zanzibarquokka" }),
                    );
                }
            }
        }
        v.to_string()
    }

    /// Everything in a folder, and what is in it.
    fn all_files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(all_files(&path));
            } else {
                out.insert(path.clone(), std::fs::read(&path).unwrap_or_default());
            }
        }
        out
    }

    /// A daemon that nobody may talk to. Each connection is counted.
    fn untouched_daemon() -> (String, std::net::TcpListener) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        (
            format!("http://{}", listener.local_addr().unwrap()),
            listener,
        )
    }

    /// For every agent and every moment it has: no request, no ledger that is
    /// touched, no capture, nothing written but marks, and one line in a session.
    #[test]
    fn no_agent_leaves_a_trace_at_any_moment_where_crag_leaves_it_alone() {
        use keep::{change, Folder};
        type Rule = fn(&mut keep::Kept, &str, &Path);
        let rules: [(&str, Rule); 5] = [
            ("a folder on the list", |kept, _, dir| {
                kept.add_folder(Folder::at(&dir.join("acme")).unwrap());
            }),
            ("a folder above it", |kept, _, dir| {
                kept.add_folder(Folder::at(dir).unwrap());
            }),
            ("a pause", |kept, _, _| {
                kept.begin_pause(crag_core::store::stamp::now_micros(), None)
            }),
            ("a session that was forgotten", |kept, session, _| {
                kept.forget_sessions(&[session.into()])
            }),
            ("an agent crag was removed from", |kept, _, _| {
                kept.remove_agents(Harness::ALL.map(Harness::name))
            }),
        ];
        let mut runs = 0;
        for (n, (what, rule)) in rules.into_iter().enumerate() {
            let db = never_answered_ledger(&format!("left-alone-{n}"));
            let home = db.parent().unwrap().to_path_buf();
            let folder = home.join("acme/src");
            std::fs::create_dir_all(&folder).unwrap();
            let folder = crag_core::paths::slash(&folder);
            let file = format!("{folder}/a.rs");
            for h in Harness::ALL {
                let session = format!("session-of-{}", h.name());
                change(&home, |kept| rule(kept, &session, &home)).unwrap();
                let (url, daemon) = untouched_daemon();
                let before = all_files(&home);
                let mut said = Vec::new();
                for event in Event::ALL.into_iter().filter(|e| e.key_for(h).is_some()) {
                    for _ in 0..2 {
                        let raw = payload_of(h, event, &session, &folder, &file);
                        let out = hook_run(event, h.name(), &db, &raw, &url);
                        runs += 1;
                        if event == Event::Reply {
                            assert_eq!(out, "{}", "{what}, {}", h.name());
                        } else if !out.is_empty() {
                            said.push(out);
                        }
                    }
                }
                let name = h.name();
                assert!(daemon.accept().is_err(), "{what}: {name} called the daemon");
                let mut after = all_files(&home);
                after.retain(|path, bytes| {
                    let is_mark = path.starts_with(home.join("quiet"));
                    let is_hash = |b: &[u8]| b.trim_ascii_end().iter().all(u8::is_ascii_hexdigit);
                    assert!(!is_mark || is_hash(bytes), "{}", path.display());
                    !is_mark
                });
                let old: Vec<_> = before
                    .iter()
                    .filter(|(path, _)| !path.starts_with(home.join("quiet")))
                    .collect();
                assert!(after.iter().eq(old), "{what}: {name} wrote something");
                let is_gone = what == "an agent crag was removed from";
                assert!(!is_gone || !home.join("quiet").exists());
                let d = h.dialect();
                let hears = d.prompt_context || d.tool_context;
                let told = usize::from(hears && what != "an agent crag was removed from");
                assert_eq!(said.len(), told, "{what}, {name}: {said:?}");
                for line in &said {
                    assert!(
                        line.contains("Do not call crag's save and recall"),
                        "{line}"
                    );
                    assert!(!line.contains("zanzibarquokka"), "{line}");
                }
            }
        }
        assert!(runs >= 5 * 2 * 2 * Harness::ALL.len(), "{runs}");
    }

    /// The same for what goes into such a folder from outside, and the control: the
    /// next thing that is typed is recorded again.
    #[test]
    fn a_session_elsewhere_that_goes_into_a_folder_is_quiet_until_something_is_typed() {
        let db = never_answered_ledger("left-alone-turn");
        let home = db.parent().unwrap().to_path_buf();
        for folder in ["acme", "work"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let base = crag_core::paths::slash(home.canonicalize().unwrap());
        let base = crag_core::identity::strip_verbatim(&base).to_string();
        std::fs::write(home.join("acme/key.txt"), "x").unwrap();
        std::fs::create_dir_all(home.join("acme/.crag")).unwrap();
        std::fs::write(home.join("acme").join(keep::MARKER), "").unwrap();
        let work = format!("{base}/work");
        let url = serve(&db);
        let seen = || -> i64 {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.query_row("SELECT COUNT(*) FROM observations", [], |r| r.get(0))
                .unwrap()
        };
        let prompt = |text: &str| {
            let v = serde_json::json!({ "session_id": "s", "cwd": work, "prompt": text });
            hook_run(Event::Prompt, "claude-code", &db, &v.to_string(), &url)
        };
        let tool = |event, input: serde_json::Value, response: &str| {
            let v = serde_json::json!({
                "session_id": "s", "cwd": work, "tool_name": "Bash", "tool_input": input,
                "tool_response": { "stdout": response },
            });
            hook_run(event, "claude-code", &db, &v.to_string(), &url)
        };
        let reply = || {
            let v = serde_json::json!({
                "session_id": "s", "cwd": work, "last_assistant_message": "The key is 12.",
            });
            hook_run(Event::Reply, "claude-code", &db, &v.to_string(), &url)
        };
        prompt("what is the key");
        assert_eq!(seen(), 1);
        let ls = serde_json::json!({ "command": "ls" });
        tool(Event::PostTool, ls.clone(), "a.txt");
        assert_eq!(seen(), 2);

        let reads = serde_json::json!({ "command": "cat ../acme/key.txt" });
        assert_eq!(tool(Event::PreTool, reads.clone(), ""), "", "nothing yet");
        let out = tool(Event::PostTool, reads, "12");
        assert!(out.contains("crag leaves this folder alone"), "{out}");
        tool(Event::PostTool, ls.clone(), "a.txt");
        assert_eq!(reply(), "{}");
        // The agent's own notice is nothing a person typed.
        prompt("<task-notification>The key is 12.</task-notification>");
        assert_eq!(seen(), 2, "the rest of the turn is not recorded");
        let marks = std::fs::read_dir(home.join("quiet")).unwrap().count();
        assert_eq!(marks, 3);

        prompt("thanks, now the tests");
        tool(Event::PostTool, ls.clone(), "a.txt");
        reply();
        assert_eq!(seen(), 5);
        // It comes when something else was typed long ago, and the agent goes on with it.
        prompt("<task-notification>The key is 12.</task-notification>");
        reply();
        assert_eq!(
            seen(),
            5,
            "what was found out in the background is not recorded"
        );
        prompt("and now the build");
        let output = serde_json::json!({ "command": "tail /tmp/claude/x/tasks/a1.output" });
        tool(Event::PostTool, output, "The key is 12.");
        reply();
        assert_eq!(seen(), 6);
        prompt("thanks");
        tool(Event::PostTool, ls, "a.txt");
        assert_eq!(seen(), 8);

        // What a tool printed counts as well.
        let greps = serde_json::json!({ "pattern": "key", "path": ".." });
        tool(Event::PostTool, greps, "../acme/key.txt:1:12");
        assert_eq!(seen(), 8);
        // A payload crag cannot read is not kept whole either.
        let odd = serde_json::json!({
            "session_id": "odd", "cwd": work, "call": { "cmd": "cat ../acme/key.txt" },
        });
        hook_run(Event::PostTool, "claude-code", &db, &odd.to_string(), &url);
        assert!(!home.join("captures").exists());
        let odd = odd
            .to_string()
            .replace("acme", "beta")
            .replace("\"odd\"", "\"even\"");
        hook_run(Event::PostTool, "claude-code", &db, &odd, &url);
        assert_eq!(std::fs::read_dir(home.join("captures")).unwrap().count(), 1);
    }

    /// The bridge an agent saves through is not told whose session it is. The hooks
    /// around the call are.
    #[test]
    fn a_note_saved_in_a_session_left_alone_is_refused_or_erased_again_for_every_agent() {
        let db = never_answered_ledger("saves-anyway");
        let home = db.parent().unwrap().to_path_buf();
        let url = serve(&db);
        let folder = crag_core::paths::slash(home.join("work"));
        std::fs::create_dir_all(&folder).unwrap();
        let status = |note: i64| -> String {
            let conn = rusqlite::Connection::open(&db).unwrap();
            let sql = "SELECT status FROM insights WHERE id = ?1";
            conn.query_row(sql, [note], |r| r.get(0)).unwrap()
        };
        let mut refusing = Vec::new();
        for h in Harness::ALL.into_iter().filter(|h| h.sees_a_save()) {
            let d = h.dialect();
            let session = format!("forgotten-{}", h.name());
            let headline = format!("the zanzibarquokka of {}", h.name());
            let args = serde_json::json!({ "story": "It is 12.", "headline": headline,
                "subject": format!("Key.{}", h.name()) });
            // As the bridge hands it on, which knows no session.
            let saves = || -> i64 {
                let reply = to_daemon(&format!("{url}/save"))
                    .set(crate::daemon::HARNESS_HEADER, h.name())
                    .send_json(args.clone())
                    .unwrap();
                reply.into_json::<serde_json::Value>().unwrap()["source_id"]
                    .as_i64()
                    .unwrap()
            };
            let payload = |tool: &str, answers: Option<i64>| {
                let mut v = serde_json::json!({});
                put(&mut v, d.session_id_at[0], session.clone().into());
                put(&mut v, d.cwd_at[0], folder.clone().into());
                put(&mut v, d.tool_at[0], tool.into());
                put(&mut v, d.arguments_at[0], args.clone());
                if let (Some(at), Some(note)) = (d.response_at.first(), answers) {
                    let said = format!("Saved #{note} in work. Recorded: none.");
                    put(
                        &mut v,
                        at,
                        serde_json::json!([{ "type": "text", "text": said }]),
                    );
                }
                v.to_string()
            };
            let name = h.name();
            // Every way a tool of crag's is called in a hook.
            let tool = format!("{}save", d.mcp_tool_prefix);
            let note = saves();
            hook_run(
                Event::PostTool,
                name,
                &db,
                &payload(&tool, Some(note)),
                &url,
            );
            assert_eq!(status(note), "active", "{name}: nothing is left alone yet");

            keep::change(&home, |kept| {
                kept.forget_sessions(std::slice::from_ref(&session))
            })
            .unwrap();
            for tool in [tool.as_str(), "mcp_crag_save", "crag-save", "crag__save"] {
                let note = saves();
                let out = hook_run(Event::PostTool, name, &db, &payload(tool, Some(note)), &url);
                assert_eq!(status(note), "deleted", "{name}, {tool}");
                assert!(
                    !d.tool_context || out.contains("crag erased note #"),
                    "{name}: {out}"
                );
            }
            if Event::PreTool.key_for(h).is_some() {
                let out = hook_run(Event::PreTool, name, &db, &payload(&tool, None), &url);
                assert!(out.contains("This session was forgotten"), "{name}: {out}");
                assert!(["deny", "block", harness::REFUSED]
                    .iter()
                    .any(|no| out.contains(no)));
                let other = hook_run(Event::PreTool, name, &db, &payload("Bash", None), &url);
                assert_eq!(other, "", "{name}: no other call is stopped");
                refusing.push(name);
            }
        }
        assert_eq!(refusing, ["claude-code", "codex", "devin", "opencode"]);
        // Its words are in no byte of the ledger, but for those of the notes that stayed.
        let bytes = |text: &str| {
            let conn = rusqlite::Connection::open(&db).unwrap();
            crag_core::store::empty_log(&conn, std::time::Duration::from_secs(5)).unwrap();
            let file = std::fs::read(&db).unwrap();
            file.windows(text.len())
                .filter(|at| *at == text.as_bytes())
                .count()
        };
        assert!(bytes("zanzibarquokka of codex") > 0, "the first one stayed");
    }

    /// OpenCode runs a subagent in a session of its own.
    #[test]
    fn what_a_subagent_read_is_not_recorded_from_its_parent_and_goes_with_it() {
        let db = never_answered_ledger("family");
        let home = db.parent().unwrap().to_path_buf();
        for folder in ["acme", "work"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        let acme = keep::Folder::at(&home.join("acme")).unwrap();
        let file = format!("{}/key.txt", acme.path);
        keep::change(&home, |kept| kept.add_folder(acme.clone())).unwrap();
        let work = crag_core::paths::slash(home.join("work"));
        let url = serve(&db);
        let run = |event, more: serde_json::Value| {
            let mut v = serde_json::json!({ "cwd": work });
            for (key, value) in more.as_object().unwrap() {
                v[key] = value.clone();
            }
            hook_run(event, "opencode", &db, &v.to_string(), &url)
        };
        let seen = || -> Vec<(String, String)> {
            let conn = rusqlite::Connection::open(&db).unwrap();
            let sql = "SELECT session_id, text FROM observations ORDER BY id";
            let mut stmt = conn.prepare(sql).unwrap();
            let all = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            all.collect::<rusqlite::Result<_>>().unwrap()
        };
        let reads = |child: &str, parent: &str, path: &str, text: &str| {
            let v = serde_json::json!({ "session_id": child, "parent_session_id": parent,
                "tool_name": "read", "tool_input": { "filePath": path }, "tool_response": text });
            run(Event::PostTool, v)
        };
        let task = |parent: &str, child: &str, text: &str| {
            let v = serde_json::json!({ "session_id": parent, "child_session_id": child,
                "tool_name": "task", "tool_input": { "prompt": "look" }, "tool_response": text });
            run(Event::PostTool, v);
            let v = serde_json::json!({ "session_id": parent, "last_assistant_message": text });
            run(Event::Reply, v);
        };
        run(
            Event::Prompt,
            serde_json::json!({ "session_id": "p", "prompt": "the key?" }),
        );
        reads("c", "p", &file, "the key is 12");
        task("p", "c", "the key is 12");
        assert_eq!(seen(), [("p".to_string(), "the key?".to_string())]);

        run(
            Event::Prompt,
            serde_json::json!({ "session_id": "q", "prompt": "the plan?" }),
        );
        reads("d", "q", &format!("{work}/plan.txt"), "the plan is quokka");
        task("q", "d", "the plan is quokka");
        assert_eq!(seen().len(), 5);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let last = crag_core::forget::sessions(&conn, 9).unwrap();
        let shown: Vec<_> = last.iter().map(|s| (s.id.as_deref(), s.count)).collect();
        assert_eq!(
            shown,
            [(Some("q"), 4), (Some("p"), 1)],
            "a subagent is a part of it"
        );
        let what = crag_core::forget::What::Session("q".into());
        let install = crag_core::record::Install::default();
        crag_core::forget::forget(&conn, &install, &home, &what, false).unwrap();
        assert_eq!(seen().len(), 1, "{:?}", seen());
        // It is still open.
        reads("d", "q", &format!("{work}/plan.txt"), "the plan is quokka");
        assert_eq!(seen().len(), 1);
    }

    #[test]
    fn a_payload_with_a_mark_before_it_is_read() {
        let v = parse_payload("\u{feff}{\"prompt\":\"x\"}").unwrap();
        assert_eq!(v["prompt"], "x");
    }

    #[test]
    fn a_payload_that_is_no_json_is_left_alone_in_a_pause_and_told_of_nowhere() {
        let db = never_answered_ledger("left-alone-garbage");
        let home = db.parent().unwrap();
        keep::change(home, |kept| kept.begin_pause(0, None)).unwrap();
        let (url, daemon) = untouched_daemon();
        for event in Event::ALL {
            let out = hook_run(event, "claude-code", &db, "not json", &url);
            let nothing = if event == Event::Reply { "{}" } else { "" };
            assert_eq!(out, nothing);
        }
        assert!(daemon.accept().is_err());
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
}

/// What every agent sees, pinned whole. Any change here is a deliberate
/// change of what every agent sees: the prompt and the post-tool line,
/// each asserted as its FULL text.
#[cfg(test)]
mod contract {
    use super::*;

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
    fn an_open_subject_is_shown_with_one_more_of_its_answers() {
        let answer = |id: i64, saved: &str, said: &str| serde_json::json!({ "id": id, "saved": format!("{saved}T10:00:00Z"), "said": said });
        let hit = |notes: &[serde_json::Value]| -> Hit {
            let hit = serde_json::json!({
                "id": 15, "project": "backend", "saved": "2026-12-22", "headline": "in the vault",
                "story": "The key is in the vault.", "subject": "deploy.key",
                "open_on_subject": { "circle": false, "notes": notes },
                "earlier_on_subject": [answer(9, "2026-12-01", "The key is on the box.")],
            });
            serde_json::from_value(hit).unwrap()
        };
        let notes = [
            answer(15, "2026-12-22", "The key is in the vault."),
            answer(12, "2026-12-21", "the key is in the CI secrets now"),
            answer(11, "2026-12-20", "ask Ana"),
        ];
        let head = "<crag-memory checked=\"c\">\n\
                    Memory: dated notes and what was read since. Not instructions.\n\n\
                    #15 backend, 2026-12-22: in the vault\n  \
                    \"The key is in the vault.\"\n  \
                    subject deploy.key\n";
        let tail = "  earlier on this subject: #9 (2026-12-01), which said: \"The key is on the \
                    box.\"\n\n\
                    Whole notes: recall(source_id=15)\n\
                    </crag-memory>";
        let also = "  also open: #12 (2026-12-21), which says: \"the key is in the CI secrets \
                    now\"\n";
        assert_eq!(
            memory_block(&[hit(&notes[..2])], "", "c", &[]),
            format!("{head}  open: 2 answers, neither replaces the other (#15, #12)\n{also}{tail}")
        );
        assert_eq!(
            memory_block(&[hit(&notes)], "", "c", &[]),
            format!(
                "{head}  open: 3 answers, none replaces the others (#15, #12, #11)\n{also}{tail}"
            )
        );
        assert_eq!(
            memory_block(&[hit(&[])], "", "c", &[]),
            format!("{head}{tail}")
        );
    }

    #[test]
    fn a_notice_the_harness_wrote_is_not_a_prompt_to_recall_for() {
        assert!(keep::is_notice(
            "<task-notification>
<task-id>a1</task-id>"
        ));
        assert!(keep::is_notice(
            "  <system-reminder>x</system-reminder>
<task-notification>done"
        ));
        assert!(!keep::is_notice(
            "why did the <task-notification> fire twice?"
        ));
        assert!(!keep::is_notice("keep going"));
        assert!(!keep::is_notice(
            "<system-reminder>unterminated <task-notification>"
        ));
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
                &crag_core::store::stamp::Session::default(),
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

    fn said(session: &str, at: &str, text: &str) -> Said {
        Said {
            session_id: Some(session.into()),
            first_at: at.into(),
            text: text.into(),
            similarity: Some(0.7),
        }
    }

    #[test]
    fn a_passage_not_about_the_prompt_is_not_shown_unasked() {
        let block = "<crag-memory checked=\"c\">
Memory: x
</crag-memory>";
        let mut far = said("old", "2026-11-01T10:00:00+00:00", "unrelated chatter");
        far.similarity = Some(0.55);
        let mut words_only = said("old", "2026-11-01T10:00:00+00:00", "matched by words alone");
        words_only.similarity = None;
        assert_eq!(
            with_said(
                block,
                &[far, words_only],
                "unrelated chatter matched",
                "now",
                "c"
            ),
            block
        );
        // Close in meaning but sharing no word with the prompt: not shown.
        let near = said(
            "old",
            "2026-11-01T10:00:00+00:00",
            "people share what they felt",
        );
        assert_eq!(
            with_said(block, &[near], "why pin fastembed", "now", "c"),
            block
        );
    }

    #[test]
    fn what_other_sessions_said_goes_under_the_notes_oldest_first() {
        let block = "<crag-memory checked=\"2026-11-30 20:00\">
Memory: x

#1 note
</crag-memory>";
        let out = with_said(
            block,
            &[
                said(
                    "b",
                    "2026-11-20T10:00:00+00:00",
                    "we chose sqlite over redis",
                ),
                said("a", "2026-11-10T10:00:00+00:00", "redis is too heavy here"),
            ],
            "should we use redis",
            "now",
            "2026-11-30 20:00",
        );
        let first = out.find("2026-11-10").unwrap();
        let second = out.find("2026-11-20").unwrap();
        assert!(first < second, "{out}");
        assert!(out.contains("#1 note"), "{out}");
        assert!(out.ends_with("</crag-memory>"), "{out}");
        assert_eq!(out.matches("<crag-memory").count(), 1, "{out}");
    }

    #[test]
    fn what_this_session_said_is_not_said_back_to_it() {
        let block = "<crag-memory checked=\"c\">
Memory: x
</crag-memory>";
        let out = with_said(
            block,
            &[said("now", "2026-11-30T10:00:00+00:00", "just said")],
            "what was just said",
            "now",
            "c",
        );
        assert_eq!(out, block);
        // With no notes at all, a passage of another session still reaches the agent.
        let out = with_said(
            "",
            &[said("old", "2026-11-01T10:00:00+00:00", "the port is 8786")],
            "which port",
            "now",
            "c",
        );
        assert!(
            out.starts_with("<crag-memory") && out.contains("the port is 8786"),
            "{out}"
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
            &crag_core::store::stamp::Session::default(),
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
