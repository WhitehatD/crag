//! Asking a check and recording what came back — the one loop body.
//!
//! The daemon asks a note's checks the moment it delivers that note, because
//! a story is never handed over without its checks' latest replies; it asks
//! what git woke when a checkout's HEAD moved, and every remote check on its own
//! cadence. All of them are this function. Having it once means the lane
//! discipline — one lane per check per device, found and never minted twice —
//! is decided in one place and cannot drift between the callers.

use crate::read::{self, ExecContext, ResolveRoot};
use crate::reply::{CheckResult, PreviousResult};
use crate::spec::is_local_read;
use crate::store::record::{lane_for, record_result, Grade, Recorded, Session, World};
use crate::store::{Check, Delivery, DeviceRoots, Latest, Store};
use anyhow::Result;
use rusqlite::Connection;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

/// A resolver that caches per project — fifty checks about one repository
/// must not cost fifty filesystem walks.
pub struct CachedRoots<'a> {
    store: &'a Store,
    device: DeviceRoots,
    cache: RefCell<HashMap<String, Option<PathBuf>>>,
    itself: Option<Itself<'a>>,
}

/// The process doing the asking, when it is the one an `http` check
/// addresses: the loopback port it listens on, and what it answers a `GET`
/// of a path with — `(status, body)`.
struct Itself<'a> {
    port: u16,
    answer: Box<Answer<'a>>,
}

/// What a process answers a `GET` of `path` with: `(status, body)`.
type Answer<'a> = dyn Fn(&str) -> (u16, String) + 'a;

impl<'a> CachedRoots<'a> {
    pub fn new(store: &'a Store, device: DeviceRoots) -> Self {
        Self {
            store,
            device,
            cache: RefCell::new(HashMap::new()),
            itself: None,
        }
    }

    /// Answer an `http` check addressed to this device's loopback on `port`
    /// in-process, with `answer(path)`, instead of over a socket.
    ///
    /// The daemon asks checks from inside its own request handlers. A check
    /// on its own address read over a socket would wait on the very process
    /// that is waiting for it — measured as a save timing out on its own
    /// `/health` — so the daemon answers itself.
    pub fn answering_itself(
        mut self,
        port: u16,
        answer: impl Fn(&str) -> (u16, String) + 'a,
    ) -> Self {
        self.itself = Some(Itself {
            port,
            answer: Box::new(answer),
        });
        self
    }

    /// The reading of `kind`/`spec` this process gives itself, or `None`
    /// when the check does not address it: an `http` check whose URL's host
    /// is loopback and whose port is the one this process listens on.
    fn in_process(&self, kind: crate::spec::Kind, spec: &crate::spec::Spec) -> Option<CheckResult> {
        let itself = self.itself.as_ref()?;
        if kind != crate::spec::Kind::Http {
            return None;
        }
        let url = spec.str("url")?;
        if crate::spec::loopback_port(url)? != itself.port {
            return None;
        }
        let path = url::Url::parse(url).ok()?.path().to_string();
        let (status, body) = (itself.answer)(&path);
        Some(read::http_in_process(spec, status, &body))
    }
}

impl ResolveRoot for CachedRoots<'_> {
    fn root_for(&self, project: &str) -> Option<PathBuf> {
        if let Some(hit) = self.cache.borrow().get(project) {
            return hit.clone();
        }
        let resolved = self.device.resolve(self.store, project);
        self.cache
            .borrow_mut()
            .insert(project.to_string(), resolved.clone());
        resolved
    }
}

/// The read half of asking a check: touch the world, nothing else.
///
/// `None` for a kind crag cannot read — `judged` is the agent's to answer,
/// through `report`. Never an error for those: a caller
/// iterating a note's checks should not have to pre-filter.
///
/// Split out from the ledger write (see `record` below) so a caller sharing
/// a write lock across many checks — the daemon — can do the potentially
/// slow part (a filesystem stat, a `git log` shell-out, an HTTP round trip)
/// OUTSIDE that lock, and take it only for the indivisible insert.
pub fn ask(resolver: &CachedRoots<'_>, check: &Check) -> Option<CheckResult> {
    if let Some(r) = resolver.in_process(check.kind, &check.spec) {
        return Some(r);
    }
    let ctx = ExecContext {
        resolve_root: resolver,
    };
    let mut result = read::read(check.kind, &check.spec, &ctx)?;
    result.whereabouts = whereabouts(resolver, check.kind, &check.spec, &result, || {
        resolver.store.last_whereabouts(check.id)
    });
    Some(followed(resolver, check.kind, &check.spec, result, &ctx))
}

/// A `file_contains` reading of a file git renamed, read again at its new
/// path: a note that names `observe.rs` is still right about what the file
/// says once it is `observe/mod.rs`. Found there, the reading is that one,
/// with the rename kept in its whereabouts so it is said; else `result`.
fn followed(
    resolver: &CachedRoots<'_>,
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
    result: CheckResult,
    ctx: &ExecContext<'_>,
) -> CheckResult {
    if kind != crate::spec::Kind::FileContains || result.outcome != crate::reply::Outcome::Missing {
        return result;
    }
    let Some(w) = result.whereabouts.clone() else {
        return result;
    };
    let root = spec.project().and_then(|p| resolver.root_for(p));
    let Some(moved) = crate::read::whereabouts::moved_spec(spec, &w, root.as_deref()) else {
        return result;
    };
    match read::read(kind, &moved, ctx) {
        Some(mut r)
            if r.outcome == crate::reply::Outcome::Found
                && r.reply.as_deref().is_some_and(|t| !t.trim().is_empty()) =>
        {
            r.whereabouts = Some(w);
            r
        }
        _ => result,
    }
}

/// Where the target of a failing file reading went
/// ([`crate::read::whereabouts::of_reading`]), resolving a relative path
/// under the check's project root on this device.
fn whereabouts(
    resolver: &CachedRoots<'_>,
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
    result: &CheckResult,
    previous: impl FnOnce() -> Option<crate::read::whereabouts::Whereabouts>,
) -> Option<crate::read::whereabouts::Whereabouts> {
    if !crate::read::whereabouts::wanted(kind, spec, result) {
        return None;
    }
    let root = spec.project().and_then(|p| resolver.root_for(p));
    crate::read::whereabouts::of_reading(kind, spec, result, root.as_deref(), previous)
}

/// The birth read of a check about to be admitted: `spec` as it will be
/// stored (project stamped), read once before anything is written.
///
/// `Err` with the reason when the check must not be admitted: its spec is
/// malformed ([`crate::spec::validate`]), or the reader resolved where to
/// look and could not read what is there as this kind
/// ([`CheckResult::malformed`]) — the reader's receipt and reason, e.g.
/// `file_contains D:/repo/crates /x/ (substring): target is a directory`.
/// A reading that could not resolve where to look (no root on this device,
/// no git, no network) is `Ok` and reads `not_here` like any other.
///
/// `Ok(None)` for a kind crag does not read. `Ok(Some(reading))` is the
/// reading to record as the check's first once it is admitted.
pub fn birth(
    resolver: &CachedRoots<'_>,
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
) -> std::result::Result<Option<CheckResult>, String> {
    crate::spec::validate(kind, spec)?;
    if let Some(r) = resolver.in_process(kind, spec) {
        return Ok(Some(r));
    }
    let ctx = ExecContext {
        resolve_root: resolver,
    };
    match read::read(kind, spec, &ctx) {
        Some(r) if r.malformed => Err(match &r.error {
            Some(e) => format!("{}: {} ({e})", r.receipt, r.reason),
            None => format!("{}: {}", r.receipt, r.reason),
        }),
        Some(mut r) => {
            r.whereabouts = whereabouts(resolver, kind, spec, &r, || None);
            let ctx = ExecContext {
                resolve_root: resolver,
            };
            Ok(Some(followed(resolver, kind, spec, r, &ctx)))
        }
        None => Ok(None),
    }
}

/// The write half: find-or-mint this device's lane for the check, append the
/// result. No I/O beyond the ledger itself, so this is the only part that
/// needs the write lock.
///
/// `session` is who asked — the harness and session the caller's transport
/// declared — and is stamped onto the result exactly as given. A caller that
/// declared nothing passes `Session::default()` and the result carries
/// nothing; no harness is ever filled in on a caller's behalf.
pub fn record(
    conn: &Connection,
    device: &str,
    check: &Check,
    result: &CheckResult,
    session: &Session,
) -> Result<Recorded> {
    let lane_id = lane_for(conn, check.id, device)?;

    record_result(
        conn,
        check.id,
        lane_id,
        result,
        // crag read it itself. The observer grades; the claimant never does.
        Grade::Measured,
        &World::default(),
        session,
    )
}

/// [`record`], keeping beside the reading what its target held
/// ([`content_of`]), so a later delivery, in this process or after a
/// restart, can show it as current without reading again.
fn record_stamped(
    conn: &Connection,
    device: &str,
    check: &Check,
    result: &CheckResult,
    session: &Session,
    stamp: Option<&str>,
) -> Result<Recorded> {
    let recorded = record(conn, device, check, result, session)?;
    if let Some(stamp) = stamp {
        conn.execute(
            "UPDATE check_results SET stamp = ?1 WHERE check_lane_id = ?2 AND seq = ?3",
            rusqlite::params![stamp, recorded.lane_id, recorded.seq],
        )?;
    }
    Ok(recorded)
}

/// Ask one check crag can read itself, and append the answer to its lane.
///
/// Composes `ask` and `record` for a caller that owns its connection
/// exclusively and so has no reason to split them. The daemon, which shares
/// one connection behind a mutex across concurrent requests, uses
/// `ask_and_record_locked` instead.
pub fn ask_and_record(
    conn: &Connection,
    resolver: &CachedRoots<'_>,
    device: &str,
    check: &Check,
    session: &Session,
) -> Result<Option<Recorded>> {
    let Some(result) = ask(resolver, check) else {
        return Ok(None);
    };
    record(conn, device, check, &result, session).map(Some)
}

/// `ask_and_record`, but taking the write mutex only for the record step.
///
/// The read (`ask`) never needs the write lock: SQLite serializes writes on
/// its own, and `is_local_read` already keeps a read of another host off
/// this path, so the only cost a read can impose here is a slow disk, a slow
/// `git log` or this device's own loopback, never a round trip somewhere
/// else. Holding the mutex across that read anyway
/// would queue every other write in the daemon behind one slow filesystem
/// call for no correctness reason — the lock exists to serialize the write,
/// not to protect the read, so it is taken only around the write.
pub fn ask_and_record_locked(
    write: &std::sync::Mutex<Connection>,
    resolver: &CachedRoots<'_>,
    device: &str,
    check: &Check,
    session: &Session,
) -> Result<Option<Recorded>> {
    let Some(result) = ask(resolver, check) else {
        return Ok(None);
    };
    let conn = write.lock().unwrap_or_else(|e| e.into_inner());
    record(&conn, device, check, &result, session).map(Some)
}

/// What one check last answered, as delivered beside its note.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Standing {
    pub check_id: i64,
    pub label: String,
    pub kind: &'static str,
    /// What crag says of the statement ([`crate::fact::Fact::of`]), from the
    /// latest reading shown, the check's trust and, for an answer the agent
    /// gave, whether it is due again.
    #[serde(serialize_with = "fact_str")]
    pub fact: crate::fact::Fact,
    /// Why the fact is `not read`, when it is: `never held`, `cannot look
    /// here` or `not read yet`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown: Option<&'static str>,
    /// The latest reading's outcome — `found`, `missing`, `unreachable` —
    /// or `None` when nothing has been read or answered.
    pub outcome: Option<&'static str>,
    /// How the latest reading compares with the one before it — `first`,
    /// `same`, `changed` — or `None` when there is no reading.
    pub state: Option<&'static str>,
    /// The latest reply's first line, so a change can be read without a
    /// second round trip.
    pub reply: Option<String>,
    pub ran_at: Option<String>,
    /// The claim the check asks.
    pub claim: String,
    /// Whether crag has seen the check hold ([`crate::store::record::raise_trust_if_held`]).
    pub trusted: bool,
    /// The latest reading in one line — what was read and what came back.
    /// `None` when nothing has been read, and for a kind the agent answers.
    pub found: Option<String>,
    /// The agent's stated conclusion with its latest answer, for a kind it
    /// answers: `true` "it holds", `false` "it does not".
    pub holds: Option<bool>,
    /// The date (`YYYY-MM-DD`) the current run of readings that do not hold
    /// began; `None` when the check holds or has no reading.
    pub since: Option<String>,
    /// The commit across which a `stale` claim stopped holding, when
    /// [`crate::instruction::cause`] can attribute one.
    pub cause: Option<StandingCause>,
    /// What the agent runs to answer a `judged` check whose spec names a
    /// `command`; `None` for every other check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The statement the check verifies ([`crate::verdict::statement_text`]).
    pub statement: String,
    /// What was seen, in one sentence ([`crate::verdict::observed`]).
    pub observed: String,
    /// What the check reads, mechanically ([`crate::spec::read_of`]).
    pub reads: String,
    /// The check is crag's to read and is shown with a reading older than
    /// this delivery, which `ran_at` dates: another host's (read on the
    /// remote sweep's cadence), a session rule's (answered at a session's
    /// start or end), or a local read the delivery's budget ran out before.
    pub late: bool,
    /// Where the target of a failing file reading went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whereabouts: Option<crate::read::whereabouts::Whereabouts>,
    /// How much of its statement the check covers ([`covers_of`]); `None`
    /// when its verdict never said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub covers: Option<crate::verdict::Covers>,
    /// For a check the agent answers: why its answer is due again now
    /// ([`crate::read::reads_fp::due`]), what it reads having changed since
    /// or the answer being older than it asks. `None` when it is not, and
    /// for every check crag reads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
}

fn fact_str<S: serde::Serializer>(f: &crate::fact::Fact, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(f.as_str())
}

/// A commit a claim stopped holding across.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StandingCause {
    pub commit: String,
    pub subject: String,
}

/// Every live check of one note with its latest state, freshest first for
/// anything that reads locally.
///
/// This is refresh-on-delivery. Local reads — file, config, git, and a
/// socket to this device's own loopback — are asked NOW, because they cost
/// this device alone and the answer is the whole point of handing the note
/// over. Reads of another host keep their own cadence:
/// this function is called from the prompt hook's automatic recall on EVERY
/// user turn, which is exactly the load-generator case ruled
/// out: checks that reach another host are never read on delivery; the
/// daemon's sweep reads them. (An earlier version of this
/// function asked remote checks here too, reasoning that any recall was
/// "the moment someone asks"; verification measured 60 outbound requests
/// for 60 delivered turns, including live SSH probes and an unauthenticated
/// GitHub API call one session would exhaust the rate limit on, plus a
/// 6.2s block on one unreachable host that a 3s client timeout does not
/// prevent — it aborts the client while the daemon's own request keeps
/// running. Reverted.) Agent-answered kinds are reported as they last
/// stood, and named so the agent can answer.
pub fn deliver_checks(
    store: &Store,
    conn: &Connection,
    resolver: &CachedRoots<'_>,
    device: &str,
    source_id: i64,
    session: &Session,
) -> Result<Vec<Standing>> {
    deliver(
        store,
        resolver,
        device,
        source_id,
        None,
        None,
        |d, result, stamp| record_stamped(conn, device, &d.check, result, session, stamp),
    )
}

/// `deliver_checks`, but for a caller sharing the daemon's write mutex.
///
/// What the source's checks last said is read once, up front, on `store`'s
/// own read-only connection — a plain SELECT with no sequencing requirement,
/// so it never needs the lock. Only each check's record step takes it, and
/// only for that step.
pub fn deliver_checks_locked(
    store: &Store,
    write: &std::sync::Mutex<Connection>,
    resolver: &CachedRoots<'_>,
    device: &str,
    source_id: i64,
    session: &Session,
) -> Result<Vec<Standing>> {
    deliver_checks_until(store, write, resolver, device, source_id, session, None)
}

/// [`deliver_checks_locked`], asking no check once `until` has passed: a
/// check not asked in time is delivered with its last reading, dated, and
/// `fresh: false`. One recall shares one `until` across every note it
/// delivers, so the whole re-read is bounded, not each note's.
pub fn deliver_checks_until(
    store: &Store,
    write: &std::sync::Mutex<Connection>,
    resolver: &CachedRoots<'_>,
    device: &str,
    source_id: i64,
    session: &Session,
    until: Option<std::time::Instant>,
) -> Result<Vec<Standing>> {
    deliver(
        store,
        resolver,
        device,
        source_id,
        until,
        None,
        |d, result, stamp| {
            let conn = write.lock().unwrap_or_else(|e| e.into_inner());
            record_stamped(&conn, device, &d.check, result, session, stamp)
        },
    )
}

/// One check's standing from what the ledger already holds, read nothing:
/// what a caller that just recorded a reading shows for it. `None` when the
/// source has no such live check.
pub fn standing_now(
    store: &Store,
    resolver: &CachedRoots<'_>,
    device: &str,
    source_id: i64,
    check_id: i64,
) -> Result<Option<Standing>> {
    for d in store.delivery(source_id, device)? {
        if d.check.id != check_id {
            continue;
        }
        let trusted = d.check.trust == crate::store::record::TRUSTED;
        let lane = d.latest.as_ref().and(d.shown_lane);
        let root = SourceRoot::new(store, resolver, source_id);
        return Ok(Some(standing_of(
            store,
            resolver,
            &d.check,
            d.latest.clone(),
            trusted,
            lane,
            &root,
        )));
    }
    Ok(None)
}

/// One check of a source, asked now if crag reads it locally, with its
/// standing: what `recall(check_id)` shows. `None` when the source has no
/// such live check.
pub fn deliver_check_locked(
    store: &Store,
    write: &std::sync::Mutex<Connection>,
    resolver: &CachedRoots<'_>,
    device: &str,
    source_id: i64,
    check_id: i64,
    session: &Session,
) -> Result<Option<Standing>> {
    Ok(deliver(
        store,
        resolver,
        device,
        source_id,
        None,
        Some(check_id),
        |d, result, stamp| {
            let conn = write.lock().unwrap_or_else(|e| e.into_inner());
            record_stamped(&conn, device, &d.check, result, session, stamp)
        },
    )?
    .into_iter()
    .next())
}

/// The one delivery loop: read every check of the source with its lanes and
/// latest result in one query ([`Store::delivery`]), ask the local reads,
/// record each answer through `record`, and report each check's standing.
///
/// A check asked now is shown with the answer just recorded when that answer
/// landed in the lane it is shown from; otherwise with what the read found.
/// A check whose delivery takes this long is named in the daemon's log, with
/// how much of it was the read and how much the judging after it.
const SLOW_CHECK: std::time::Duration = std::time::Duration::from_millis(50);

fn deliver(
    store: &Store,
    resolver: &CachedRoots<'_>,
    device: &str,
    source_id: i64,
    until: Option<std::time::Instant>,
    only: Option<i64>,
    record: impl Fn(&Delivery, &CheckResult, Option<&str>) -> Result<Recorded>,
) -> Result<Vec<Standing>> {
    let mut out = Vec::new();
    let root = SourceRoot::new(store, resolver, source_id);
    for d in store.delivery(source_id, device)? {
        if only.is_some_and(|id| id != d.check.id) {
            continue;
        }
        let started = std::time::Instant::now();
        let mut latest = d.latest.clone();
        let mut recorded_lane = None;
        let mut trusted = d.check.trust == crate::store::record::TRUSTED;
        let in_time = until.is_none_or(|u| std::time::Instant::now() < u);
        let mut read_now = false;
        // The file this check reads is byte for byte what it was at the
        // reading shown: that reading is exact now, so it is not taken again.
        let content = content_of(resolver, &d.check);
        let stamp = content
            .as_ref()
            .map(|(p, h)| format!("{}|{h}", p.display()));
        let key = (store.path().to_path_buf(), d.check.id);
        // A target git renamed is read at its new path ([`followed`]), which
        // this stamp of the old one does not see change: always read again.
        let moved = d
            .latest
            .as_ref()
            .and_then(|l| l.whereabouts.as_ref())
            .is_some_and(|w| w.renamed_to.is_some());
        let stamped = !moved
            && stamp.is_some()
            && d.latest.as_ref().and_then(|l| l.stamp.as_deref()) == stamp.as_deref();
        if d.latest.is_some()
            && !moved
            && (stamped || (content.is_some() && unchanged(&key, content.as_ref())))
        {
            read_now = true;
        } else if in_time && is_local_read(d.check.kind, &d.check.spec) {
            if let Some(result) = ask(resolver, &d.check) {
                let recorded = record(&d, &result, stamp.as_deref())?;
                remember(key, content);
                trusted = recorded.trusted;
                recorded_lane = Some(recorded.lane_id);
                // A check with no lane before this answer is shown from the
                // lane the answer minted.
                if d.shown_lane.is_none_or(|l| l == recorded.lane_id) {
                    read_now = true;
                    latest = Some(Latest {
                        outcome: result.outcome,
                        state: Some(recorded.state),
                        reply: result.reply.clone(),
                        holds: result.holds,
                        ran_at: recorded.ran_at,
                        found: Some(result.gist(d.check.kind, &d.check.spec)),
                        reason: Some(result.reason.clone()).filter(|r| !r.is_empty()),
                        line: result
                            .locations
                            .as_ref()
                            .and_then(|ls| ls.first())
                            .map(|l| l.line),
                        whereabouts: result.whereabouts.clone(),
                        reads_fp: None,
                        stamp: stamp.clone(),
                    });
                }
            }
        }
        let lane = latest.as_ref().and(d.shown_lane.or(recorded_lane));
        let judged_at = std::time::Instant::now();
        let mut standing = standing_of(store, resolver, &d.check, latest, trusted, lane, &root);
        let total = started.elapsed();
        if total >= SLOW_CHECK {
            eprintln!(
                "crag: slow check #{} {} read_ms={} judge_ms={}",
                d.check.id,
                d.check.kind.as_str(),
                (judged_at - started).as_millis(),
                judged_at.elapsed().as_millis()
            );
        }
        // Shown with a reading older than this delivery: one crag reads but
        // did not read now (another host's, a session rule's, or one past
        // the budget). An answer the agent gave dates itself.
        standing.late = d.check.kind.is_readable() && !read_now && standing.ran_at.is_some();
        out.push(standing);
    }
    Ok(out)
}

/// What a `path`, `file_contains` (one file) or `config_key` check's target
/// holds now: the target's absolute path with a hash of its bytes, or
/// `missing`, or a directory. `None` for every other check, and for one whose
/// target cannot be located here: those are always read again.
fn content_of(resolver: &CachedRoots<'_>, check: &Check) -> Option<(PathBuf, String)> {
    if !check.kind.reads_a_path() || check.spec.glob().is_some() {
        return None;
    }
    let raw = crate::read::file::spec_path(&check.spec)?;
    let p = std::path::Path::new(raw);
    let abs = if p.is_absolute() || raw.as_bytes().get(1) == Some(&b':') {
        p.to_path_buf()
    } else {
        resolver
            .root_for(check.spec.project()?)?
            .join(raw.trim_start_matches("./"))
    };
    let stamp = match std::fs::metadata(&abs) {
        Err(_) => "missing".to_string(),
        Ok(m) if m.is_dir() => "directory".to_string(),
        Ok(_) => {
            let bytes = std::fs::read(&abs).ok()?;
            crate::identity::author::hex(&crate::identity::author::sha256(&bytes))
        }
    };
    Some((abs, stamp))
}

/// What each check's target held at the reading this process last recorded
/// for it.
type Seen = HashMap<(PathBuf, i64), (PathBuf, String)>;

fn seen() -> &'static std::sync::Mutex<Seen> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<Seen>> = std::sync::OnceLock::new();
    SEEN.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Whether a check's target holds what it held at its last recorded
/// reading, in this process.
fn unchanged(key: &(PathBuf, i64), now: Option<&(PathBuf, String)>) -> bool {
    let Some(now) = now else { return false };
    seen()
        .lock()
        .ok()
        .and_then(|m| m.get(key).cloned())
        .is_some_and(|was| &was == now)
}

/// Remember what a check's target held at the reading just recorded.
fn remember(key: (PathBuf, i64), content: Option<(PathBuf, String)>) {
    if let Ok(mut m) = seen().lock() {
        match content {
            Some(c) => {
                m.insert(key, c);
            }
            None => {
                m.remove(&key);
            }
        }
    }
}

/// The root of the repository a source's project resolves to on this
/// device, where a judged check's relative reads are looked at. Resolved
/// once, and only when a check asks: a delivery of checks crag reads itself
/// costs no read for it.
struct SourceRoot<'a> {
    store: &'a Store,
    resolver: &'a CachedRoots<'a>,
    source_id: i64,
    root: std::cell::OnceCell<Option<PathBuf>>,
}

impl<'a> SourceRoot<'a> {
    fn new(store: &'a Store, resolver: &'a CachedRoots<'a>, source_id: i64) -> Self {
        Self {
            store,
            resolver,
            source_id,
            root: std::cell::OnceCell::new(),
        }
    }

    fn get(&self) -> Option<&std::path::Path> {
        self.root
            .get_or_init(|| {
                let project = crate::source::head(self.store.conn(), self.source_id)
                    .ok()
                    .flatten()
                    .and_then(|s| s.project)?;
                self.resolver.root_for(&project)
            })
            .as_deref()
    }
}

/// One check's standing: its latest reading judged, and — when it does not
/// hold — since when, and across which commit. `root` is where a judged
/// check's relative reads resolve, to say whether its answer is due again.
fn standing_of(
    store: &Store,
    resolver: &CachedRoots<'_>,
    check: &Check,
    latest: Option<Latest>,
    trusted: bool,
    lane: Option<i64>,
    root: &SourceRoot<'_>,
) -> Standing {
    let verdict = crate::verdict::verdict(
        check.kind,
        &check.spec,
        latest
            .as_ref()
            .map(|l| PreviousResult {
                outcome: l.outcome,
                reply: l.reply.clone(),
                holds: l.holds,
            })
            .as_ref(),
        latest.as_ref().and_then(|l| l.state),
    );
    use crate::verdict::Verdict;
    let run = lane
        .filter(|_| {
            matches!(
                verdict,
                Verdict::Stale | Verdict::Violated | Verdict::NotHere
            )
        })
        .and_then(|lane| store.non_holding_run(check, lane).ok().flatten());
    let since = run
        .as_ref()
        .map(|r| r.since.chars().take(10).collect::<String>());
    let cause = run
        .as_ref()
        .filter(|_| verdict == Verdict::Stale && trusted)
        .and_then(|run| cause_of(resolver, check, run));
    let observed = crate::store::observed_of(
        check,
        latest.as_ref(),
        cause
            .as_ref()
            .map(|c| (c.commit.as_str(), c.subject.as_str())),
    );
    let whereabouts = latest
        .as_ref()
        .and_then(|l| l.whereabouts.clone())
        .filter(|w| w.says_something());
    // A judged answer that holds may still be due again: what it read
    // changed, or it is older than the check asks to be re-asked after.
    let due = latest
        .as_ref()
        .filter(|_| verdict == Verdict::Holds && !check.kind.is_readable())
        .and_then(|l| {
            crate::read::reads_fp::due(
                check,
                &l.ran_at,
                l.reads_fp.as_deref(),
                root.get(),
                crate::read::reads_fp::now_unix(),
            )
        });
    let due_now = due.is_some();
    let (outcome, state, reply, ran_at, found, holds) = match latest {
        Some(l) => (
            Some(l.outcome.as_str()),
            l.state.map(|s| s.as_str()),
            l.reply,
            Some(l.ran_at),
            l.found,
            l.holds,
        ),
        None => (None, None, None, None, None, None),
    };
    Standing {
        check_id: check.id,
        label: check.label.clone(),
        kind: check.kind.as_str(),
        claim: check.asks.clone(),
        trusted,
        found,
        holds,
        since,
        cause,
        command: check.command().map(str::to_string),
        statement: crate::verdict::statement_text(check).to_string(),
        observed,
        reads: crate::spec::read_of(check.kind, &check.spec),
        late: false,
        whereabouts,
        covers: covers_of(check),
        due,
        fact: crate::fact::Fact::of(
            !check.kind.is_readable(),
            check.anchored(),
            trusted,
            verdict,
            due_now,
        ),
        unknown: crate::fact::Unknown::of(
            !check.kind.is_readable(),
            check.anchored(),
            trusted,
            verdict,
        )
        .map(crate::fact::Unknown::as_str),
        outcome,
        state,
        reply: reply.map(|r| {
            r.lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(120)
                .collect()
        }),
        ran_at,
    }
}

/// How much of its statement `check` reads, as its verdict said
/// (`checks.covers`): `full` and `existence` cover the whole statement,
/// `partial` covers part of it and carries its gap. `None` for a check whose
/// verdict never said.
pub fn covers_of(check: &Check) -> Option<crate::verdict::Covers> {
    let covers = check.covers.as_deref()?;
    let partial = covers == "partial";
    Some(crate::verdict::Covers {
        whole: !partial,
        gap: check
            .gap
            .clone()
            .filter(|g| partial && !g.trim().is_empty()),
    })
}

/// The commit a stale claim stopped holding across, for a check that reads a
/// path in a repository this device has: the commit the claim last held at —
/// the repository as it stood when the last holding reading was taken — is
/// where the search starts ([`crate::instruction::cause::attribute`]).
fn cause_of(
    resolver: &CachedRoots<'_>,
    check: &Check,
    run: &crate::store::Run,
) -> Option<StandingCause> {
    let last_held = run.last_held.as_deref()?;
    if !check.kind.reads_the_past() {
        return None;
    }
    let root = resolver.root_for(check.spec.project()?)?;
    // Which commit a stretch of failures began across is history: it is the
    // same answer on every delivery of the stretch, so git is walked for it
    // once per process, not on every prompt.
    type Causes = std::sync::Mutex<HashMap<(PathBuf, i64, String), Option<StandingCause>>>;
    static CAUSES: std::sync::OnceLock<Causes> = std::sync::OnceLock::new();
    let key = (root.clone(), check.id, last_held.to_string());
    let causes = CAUSES.get_or_init(Default::default);
    if let Some(known) = causes.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return known;
    }
    let found = attributed(&root, check, last_held);
    if let Ok(mut m) = causes.lock() {
        m.insert(key, found.clone());
    }
    found
}

/// The commit `check`'s claim stopped holding across, walking git from
/// `last_held`, the last reading that held.
fn attributed(root: &std::path::Path, check: &Check, last_held: &str) -> Option<StandingCause> {
    use crate::instruction::cause::{attribute, commit_at, Cause};
    let root = root.to_path_buf();
    let held_at = commit_at(&root, last_held)?;
    match attribute(
        &root,
        check.kind,
        &check.spec,
        Some(&held_at),
        Some(last_held),
    ) {
        Cause::Likely { commit, subject } => Some(StandingCause { commit, subject }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::{save_note, CheckDraft};
    use crate::spec::Spec;
    use crate::Kind;

    struct Bed {
        dir: std::path::PathBuf,
        db: std::path::PathBuf,
        file: std::path::PathBuf,
    }

    fn bed(tag: &str) -> Bed {
        let dir = std::env::temp_dir().join(format!("crag-ask-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = Connection::open(&db).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        drop(conn);
        let file = dir.join("subject.txt");
        std::fs::write(&file, "the daemon binds loopback only\n").unwrap();
        Bed { dir, db, file }
    }

    /// This bed's checks name absolute paths, so nothing needs resolving.
    fn no_roots(_: &str) -> Option<std::path::PathBuf> {
        None
    }

    fn draft(bed: &Bed, claim: &str) -> CheckDraft {
        CheckDraft {
            claim: claim.into(),
            kind: Kind::FileContains,
            spec: Spec::parse(
                &serde_json::json!({
                    "path": bed.file.to_string_lossy().replace('\\', "/"),
                    "pattern": "loopback",
                })
                .to_string(),
            )
            .unwrap(),
            label: None,
            reads: Vec::new(),
        }
    }

    /// Everything a caller needs to ask: a read handle, a write handle and a
    /// resolver. Rebuilt per call because the read handle must see writes the
    /// previous call made.
    fn ask_all(bed: &Bed, insight: i64) -> Vec<Standing> {
        let store = Store::open_readonly(&bed.db).unwrap();
        let conn = Connection::open(&bed.db).unwrap();
        let resolver = CachedRoots::new(&store, DeviceRoots::load(None));
        deliver_checks(
            &store,
            &conn,
            &resolver,
            "dev",
            insight,
            &Session::default(),
        )
        .unwrap()
    }

    #[test]
    fn a_delivery_past_its_budget_shows_the_last_reading_dated_and_reads_nothing() {
        let bed = bed("budget");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "loopback only", Some("crag"), "decision", None, None).unwrap();
        crate::attach(&conn, id, &draft(&bed, "says loopback"), &no_roots, None).unwrap();
        drop(conn);
        let first = ask_all(&bed, id);
        assert_eq!(first[0].fact.as_str(), "holds");
        assert!(!first[0].late, "read just now");
        assert!(
            first[0].observed.ends_with(" contains \"loopback\"."),
            "{}",
            first[0].observed
        );
        // The statement is the note's sentence, not the check's claim.
        assert_eq!(first[0].statement, "loopback only");

        // The world moves, and the budget is already spent: the check is
        // shown with the reading it had, marked late, and nothing is read.
        std::fs::write(&bed.file, "the daemon binds 0.0.0.0\n").unwrap();
        let store = Store::open_readonly(&bed.db).unwrap();
        let write = std::sync::Mutex::new(Connection::open(&bed.db).unwrap());
        let resolver = CachedRoots::new(&store, DeviceRoots::load(None));
        let spent = deliver_checks_until(
            &store,
            &write,
            &resolver,
            "dev",
            id,
            &Session::default(),
            Some(std::time::Instant::now()),
        )
        .unwrap();
        assert_eq!(
            spent[0].fact.as_str(),
            "holds",
            "the last reading, not a new one"
        );
        assert!(spent[0].late);
        assert_eq!(
            spent[0].ran_at, first[0].ran_at,
            "dated by the reading shown"
        );
        let n: i64 = Connection::open(&bed.db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "nothing was read past the budget");
    }

    #[test]
    fn delivering_a_story_asks_its_local_checks_right_then() {
        // THE invariant. A note handed over with a stale answer beside it
        // reads as verified and is not, which is the exact failure crag
        // exists to prevent.
        let bed = bed("delivery");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(
            &conn,
            "the daemon is loopback only",
            Some("crag"),
            "decision",
            None,
            None,
        )
        .unwrap();
        crate::attach(
            &conn,
            id,
            &draft(&bed, "does it still say loopback"),
            &no_roots,
            None,
        )
        .unwrap();
        drop(conn);

        // Nothing has ever been asked, so no result exists yet.
        let n: i64 = Connection::open(&bed.db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);

        let first = ask_all(&bed, id);
        assert_eq!(first.len(), 1);
        assert_eq!(
            (first[0].state, first[0].outcome, first[0].fact.as_str()),
            (Some("first"), Some("found"), "holds"),
            "the first delivery is the first reading"
        );
        assert!(first[0].reply.as_deref().unwrap().contains("loopback"));

        // Deliver again with the world unchanged: the reading shown is still
        // exact, so it is shown again and nothing is read or recorded.
        let again = ask_all(&bed, id);
        assert_eq!(
            (again[0].state, again[0].fact.as_str()),
            (Some("first"), "holds")
        );
        assert!(!again[0].late, "an exact reading is current, not late");

        // Now the world moves, and the very next delivery says so — not the
        // next scheduled sweep, not the next session.
        std::fs::write(&bed.file, "the daemon binds 0.0.0.0\n").unwrap();
        let after = ask_all(&bed, id);
        // `found`, not `missing`: the file is right there and answered, it
        // just answered nothing. `missing` is reserved for positive evidence
        // of absence — the file itself not existing — and conflating the two
        // would report an edit as a disappearance.
        assert_eq!(
            (after[0].state, after[0].outcome, after[0].fact.as_str()),
            (Some("changed"), Some("found"), "changed")
        );

        std::fs::remove_file(&bed.file).unwrap();
        let gone = ask_all(&bed, id);
        assert_eq!(
            (gone[0].state, gone[0].outcome, gone[0].fact.as_str()),
            (Some("changed"), Some("missing"), "changed"),
            "now it is actually absent"
        );

        // And back: the first `found` after an absence is `first`, never
        // `same`. Comparing across the gap would assert a continuity nobody
        // observed.
        std::fs::write(&bed.file, "the daemon binds loopback only\n").unwrap();
        assert_eq!(ask_all(&bed, id)[0].state, Some("first"));
    }

    #[test]
    fn a_stale_claim_carries_since_when_and_the_commit_it_stopped_holding_across() {
        use std::process::Command;
        let bed = bed("since-cause");
        let repo = bed.dir.join("repo");
        std::fs::create_dir_all(repo.join("bin")).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("bin/tool.js"), "x").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "add the tool"]);
        let roots = bed.dir.join("roots.toml");
        std::fs::write(
            &roots,
            format!(
                "[roots]\nwidget = \"{}\"\n",
                repo.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();

        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(
            &conn,
            "the tool is there, in bin/tool.js",
            Some("widget"),
            "decision",
            None,
            None,
        )
        .unwrap();
        let draft = CheckDraft {
            claim: "bin/tool.js exists".into(),
            kind: Kind::Path,
            spec: Spec::parse(r#"{"path":"bin/tool.js"}"#).unwrap(),
            label: None,
            reads: Vec::new(),
        };
        crate::attach(&conn, id, &draft, &|_| Some(repo.clone()), None).unwrap();
        drop(conn);

        let deliver = || {
            let store = Store::open_readonly(&bed.db).unwrap();
            let conn = Connection::open(&bed.db).unwrap();
            let resolver = CachedRoots::new(&store, DeviceRoots::load(Some(&roots)));
            deliver_checks(&store, &conn, &resolver, "dev", id, &Session::default())
                .unwrap()
                .remove(0)
        };
        let held = deliver();
        assert_eq!(
            (held.fact.as_str(), held.since, held.cause),
            ("holds", None, None)
        );

        // Commit times have whole-second resolution: keep the removal clear
        // of the reading that saw the file there.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::remove_file(repo.join("bin/tool.js")).unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "retire the tool"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));

        let stale = deliver();
        assert_eq!(
            (stale.fact.as_str(), stale.outcome),
            ("changed", Some("missing"))
        );
        assert_eq!(
            stale.since.as_deref(),
            stale.ran_at.as_deref().map(|t| &t[..10]),
            "the run began with this reading"
        );
        let cause = stale.cause.expect("the removal is attributed");
        assert_eq!(cause.subject, "retire the tool");
    }

    #[test]
    fn a_delivered_check_carries_its_claim_its_trust_and_what_was_found() {
        let bed = bed("trust-found");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        let mut never = draft(&bed, "does it say 0.0.0.0");
        never.spec.0["pattern"] = "0.0.0.0".into();
        crate::attach(&conn, id, &never, &no_roots, None).unwrap();
        crate::attach(
            &conn,
            id,
            &draft(&bed, "does it say loopback"),
            &no_roots,
            None,
        )
        .unwrap();
        drop(conn);

        let got = ask_all(&bed, id);
        let path = bed.file.to_string_lossy().replace('\\', "/");
        assert_eq!(got[0].claim, "does it say 0.0.0.0");
        assert!(!got[0].trusted, "never seen to hold");
        assert_eq!(
            got[0].found.as_deref(),
            Some(format!("not found in {path}: \"0.0.0.0\"").as_str())
        );
        assert!(got[1].trusted, "held when it was just read");

        // Read back from the ledger rather than from this delivery's read.
        std::fs::remove_file(&bed.file).unwrap();
        let store = Store::open_readonly(&bed.db).unwrap();
        let stored = store.delivery(id, "dev").unwrap();
        assert_eq!(
            stored[0].latest.as_ref().unwrap().found.as_deref(),
            Some(format!("not found in {path}: \"0.0.0.0\"").as_str())
        );
    }

    #[test]
    fn a_remote_read_is_never_asked_by_an_unattended_delivery() {
        // A prompt hook's automatic recall fires on every user turn with no
        // human deciding to ask — the load-generator case ruled
        // out: a remote check is read by the daemon's sweep, never on
        // delivery. An earlier version of this function
        // asked remote checks here too, reasoning that any delivery through
        // `recall` qualified; verification measured 60 outbound requests for
        // 60 delivered turns against the real corpus, including live SSH
        // probes and a rate-limited GitHub API call, plus a multi-second
        // block on one unreachable host. Reverted. This guards the revert.
        //
        // The host is RFC 5737 TEST-NET-1: another machine by every rule,
        // routable by none, so a delivery that wrongly asked it would record
        // an `unreachable` result and fail the count below without reaching
        // anything. (It was loopback once; loopback is a local read now, and
        // the sibling test below covers it.)
        let port = 9;

        let bed = bed("remote-delivery");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(
            &conn,
            "the daemon is up",
            Some("crag"),
            "decision",
            None,
            None,
        )
        .unwrap();
        let draft = CheckDraft {
            claim: "is the daemon's port open".into(),
            kind: Kind::Port,
            spec: Spec::parse(
                &serde_json::json!({ "host": "192.0.2.1", "port": port }).to_string(),
            )
            .unwrap(),
            label: None,
            reads: vec!["192.0.2.1".to_string()],
        };
        crate::attach(&conn, id, &draft, &no_roots, None).unwrap();
        drop(conn);

        let delivered = ask_all(&bed, id);
        assert_eq!(delivered.len(), 1);
        // Never read: no outcome, no state, and the verdict `unproven`.
        assert_eq!(
            (
                delivered[0].outcome,
                delivered[0].state,
                delivered[0].fact.as_str()
            ),
            (None, None, "unknown")
        );
        assert_eq!(delivered[0].reply, None);

        let n: i64 = Connection::open(&bed.db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "delivery must not have touched the network at all");
    }

    #[test]
    fn a_loopback_read_is_asked_by_a_delivery_like_a_file_is() {
        // crag counts a socket to this device's own loopback as a local
        // read — it costs nobody else's latency, rate limit or audit log —
        // so it refreshes on delivery like a file does.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // One request, one answer, then the thread ends.
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let mut got = Vec::new();
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = sock.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
            }
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
            )
            .unwrap();
        });

        let bed = bed("loopback-delivery");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(
            &conn,
            "the daemon answers /health",
            Some("crag"),
            "decision",
            None,
            None,
        )
        .unwrap();
        let draft = CheckDraft {
            claim: "does the daemon still answer /health".into(),
            kind: Kind::Http,
            spec: Spec::parse(
                &serde_json::json!({
                    "url": format!("http://127.0.0.1:{port}/health"),
                    "expect_status": 200,
                })
                .to_string(),
            )
            .unwrap(),
            label: None,
            reads: vec!["127.0.0.1".to_string()],
        };
        crate::attach(&conn, id, &draft, &no_roots, None).unwrap();
        drop(conn);

        let delivered = ask_all(&bed, id);
        server.join().unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].state, Some("first"));
        assert_eq!(delivered[0].reply.as_deref(), Some("status 200"));

        let n: i64 = Connection::open(&bed.db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "one delivery, one loopback read, one result");
    }

    #[test]
    fn every_delivery_appends_exactly_one_result_to_the_one_lane() {
        // Refresh-on-delivery must not mint a lane per delivery: that would
        // restart the comparison every time and the state would never leave
        // `first`.
        let bed = bed("one-lane");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        crate::attach(&conn, id, &draft(&bed, "claim"), &no_roots, None).unwrap();
        drop(conn);

        // A file that does not change is read once: the reading shown is
        // exact while its bytes are the same. Each change is read again.
        for i in 0..5 {
            ask_all(&bed, id);
            ask_all(&bed, id);
            std::fs::write(
                &bed.file,
                format!(
                    "the daemon binds loopback only
{i}
"
                ),
            )
            .unwrap();
        }
        let conn = Connection::open(&bed.db).unwrap();
        let lanes: i64 = conn
            .query_row("SELECT COUNT(*) FROM check_lanes", [], |r| r.get(0))
            .unwrap();
        let results: i64 = conn
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        let seqs: i64 = conn
            .query_row("SELECT COUNT(DISTINCT seq) FROM check_results", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(lanes, 1, "one lane, however often it is delivered");
        assert_eq!(results, 5);
        assert_eq!(seqs, 5, "sequence numbers are consecutive, never reused");
    }

    #[test]
    fn a_kind_crag_cannot_read_is_named_but_never_answered_for_the_agent() {
        // judged belongs to the agent, with or without a command to run.
        // Delivering it means saying it is outstanding, never inventing a
        // reply.
        let bed = bed("agent-kinds");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        crate::attach(
            &conn,
            id,
            &CheckDraft {
                claim: "does the suite pass".into(),
                kind: Kind::Judged,
                spec: Spec::parse(r#"{"command":"cargo test"}"#).unwrap(),
                label: None,
                reads: vec!["crates/".into()],
            },
            &no_roots,
            None,
        )
        .unwrap();
        drop(conn);

        let got = ask_all(&bed, id);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, "judged");
        assert_eq!(got[0].command.as_deref(), Some("cargo test"));
        assert_eq!(
            (got[0].outcome, got[0].state, got[0].fact.as_str()),
            (None, None, "answer"),
            "never answered: no reading at all"
        );
        assert!(got[0].reply.is_none());
        let n: i64 = Connection::open(&bed.db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "crag answered nothing on the agent's behalf");
    }

    #[test]
    fn the_callers_session_is_stamped_on_the_result_and_silence_stays_silent() {
        // The harness column is what shows a harness going dark: a result
        // row that says who asked. It carries what the caller declared and
        // nothing more — a caller that declared nothing is recorded as NULL,
        // never as a default harness.
        let bed = bed("session");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        crate::attach(&conn, id, &draft(&bed, "claim"), &no_roots, None).unwrap();
        drop(conn);

        let store = Store::open_readonly(&bed.db).unwrap();
        let conn = Connection::open(&bed.db).unwrap();
        let resolver = CachedRoots::new(&store, DeviceRoots::load(None));
        let check = store.live_checks_for(id).unwrap().remove(0);
        let declared = Session {
            session_id: Some("s1".into()),
            harness: Some("claude-code".into()),
            answering_model: None,
        };
        ask_and_record(&conn, &resolver, "dev", &check, &declared)
            .unwrap()
            .unwrap();
        ask_and_record(&conn, &resolver, "dev", &check, &Session::default())
            .unwrap()
            .unwrap();

        let rows: Vec<(Option<String>, Option<String>)> = conn
            .prepare("SELECT harness, session_id FROM check_results ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (Some("claude-code".into()), Some("s1".into())),
                (None, None),
            ]
        );
    }

    #[test]
    fn a_note_with_no_checks_delivers_nothing_and_does_not_fail() {
        let bed = bed("bare");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(
            &conn,
            "a story nobody wrote a question about",
            Some("crag"),
            "decision",
            None,
            None,
        )
        .unwrap();
        drop(conn);
        assert!(ask_all(&bed, id).is_empty());
    }

    #[test]
    fn a_retired_check_stops_being_delivered_and_keeps_its_history() {
        let bed = bed("retired");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        let check = crate::attach(&conn, id, &draft(&bed, "claim"), &no_roots, None).unwrap();
        drop(conn);

        ask_all(&bed, id);
        let conn = Connection::open(&bed.db).unwrap();
        crate::retire_check(&conn, check).unwrap();
        drop(conn);

        assert!(
            ask_all(&bed, id).is_empty(),
            "retired is never offered again"
        );
        let n: i64 = Connection::open(&bed.db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "retiring is not a delete");
    }

    /// Every statement a connection runs, by its SQL text, recorded through
    /// SQLite's own statement trace so nothing a caller does is missed. The
    /// log is leaked so it outlives the connection whatever the drop order.
    struct Traced(&'static std::sync::Mutex<Vec<String>>);

    impl Traced {
        fn on(conn: &Connection) -> Self {
            use rusqlite::ffi;
            use std::os::raw::{c_int, c_uint, c_void};
            unsafe extern "C" fn seen(
                _: c_uint,
                ctx: *mut c_void,
                _: *mut c_void,
                sql: *mut c_void,
            ) -> c_int {
                // SAFETY: `ctx` is the leaked mutex this trace was installed
                // with; `sql` is SQLite's NUL-terminated statement text.
                let log = &*(ctx as *const std::sync::Mutex<Vec<String>>);
                let text = std::ffi::CStr::from_ptr(sql as *const std::os::raw::c_char);
                log.lock()
                    .unwrap()
                    .push(text.to_string_lossy().trim().to_string());
                0
            }
            let log: &'static std::sync::Mutex<Vec<String>> =
                Box::leak(Box::new(std::sync::Mutex::new(Vec::new())));
            // SAFETY: the handle is this live connection's; the context
            // pointer is 'static.
            unsafe {
                ffi::sqlite3_trace_v2(
                    conn.handle(),
                    ffi::SQLITE_TRACE_STMT as c_uint,
                    Some(seen),
                    log as *const _ as *mut c_void,
                );
            }
            Traced(log)
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    #[test]
    fn one_delivery_reads_the_source_in_a_bounded_number_of_statements() {
        // Delivery runs on every user turn for every recalled note, so its
        // reads are counted, not timed: a source with ten checks costs the
        // same handful of reads as a source with one, and only the per-check
        // writes grow with it.
        let bed = bed("statements");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        for i in 0..10 {
            crate::attach(
                &conn,
                id,
                &draft(&bed, &format!("claim {i}")),
                &no_roots,
                None,
            )
            .unwrap();
        }
        drop(conn);

        let deliver = |traced_reads: &mut Vec<String>, traced_writes: &mut Vec<String>| {
            let store = Store::open_readonly(&bed.db).unwrap();
            let write = std::sync::Mutex::new(Connection::open(&bed.db).unwrap());
            let reads = Traced::on(store.conn());
            let writes = Traced::on(&write.lock().unwrap());
            let resolver = CachedRoots::new(&store, DeviceRoots::load(None));
            let got =
                deliver_checks_locked(&store, &write, &resolver, "dev", id, &Session::default())
                    .unwrap();
            *traced_reads = reads.take();
            *traced_writes = writes.take();
            got
        };

        let (mut reads, mut writes) = (Vec::new(), Vec::new());
        let first = deliver(&mut reads, &mut writes);
        assert_eq!(first.len(), 10);
        assert!(first.iter().all(|s| s.state == Some("first")));
        let unchanged = deliver(&mut reads, &mut writes);
        assert!(
            unchanged.iter().all(|s| s.state == Some("first")),
            "not read again: {unchanged:?}"
        );
        assert!(
            writes.is_empty(),
            "nothing recorded for an unchanged file: {writes:?}"
        );
        // A restarted daemon has no memory of this process: the stamp kept
        // beside each reading is what says the file is unchanged.
        seen().lock().unwrap().clear();
        let restarted = deliver(&mut reads, &mut writes);
        assert!(
            restarted.iter().all(|s| s.state == Some("first")) && writes.is_empty(),
            "read again after a restart: {writes:?}"
        );
        std::fs::write(
            &bed.file,
            "the daemon binds loopback only
and more
",
        )
        .unwrap();
        let second = deliver(&mut reads, &mut writes);
        assert!(second.iter().all(|s| s.state == Some("same")), "{second:?}");
        eprintln!(
            "one delivery of 10 checks: {} reads, {} write-path statements",
            reads.len(),
            writes.len()
        );
        assert!(
            reads.len() <= 3,
            "{} reads for one source: {reads:#?}",
            reads.len()
        );
        assert!(
            reads[0].contains("check_lanes") && reads[0].contains("check_results"),
            "the one read joins each check to its lane and latest result: {}",
            reads[0]
        );
    }

    #[test]
    fn only_the_first_line_of_a_reply_rides_along() {
        // What is delivered beside a story is a glance, not the file. A reply
        // that pasted a whole matched region into a prompt would bury the note
        // it was meant to qualify.
        let bed = bed("first-line");
        std::fs::write(
            &bed.file,
            "loopback here\n".to_string() + &"x\n".repeat(500),
        )
        .unwrap();
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        crate::attach(&conn, id, &draft(&bed, "claim"), &no_roots, None).unwrap();
        drop(conn);

        let got = ask_all(&bed, id);
        let reply = got[0].reply.as_deref().unwrap();
        assert!(!reply.contains('\n'));
        assert!(reply.chars().count() <= 120);
        let _ = &bed.dir;
    }
}
