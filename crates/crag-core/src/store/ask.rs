//! Asking a check and recording what came back — the one loop body.
//!
//! `crag refresh` asks every readable check on demand. The daemon asks a
//! note's checks the moment it delivers that note, because a story is never
//! handed over without its checks' latest replies. Both are this function.
//! Having it once means the lane discipline — FIND the existing lane, never
//! mint a second one beside it — is decided in one place and cannot drift
//! between the two callers.

use crate::read::{self, ExecContext, ResolveRoot};
use crate::reply::{CheckResult, State};
use crate::spec::is_local_read;
use crate::store::record::{lane_for, record_result, Binding, Grade, Recorded, Session, World};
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
}

impl<'a> CachedRoots<'a> {
    pub fn new(store: &'a Store, device: DeviceRoots) -> Self {
        Self {
            store,
            device,
            cache: RefCell::new(HashMap::new()),
        }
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
/// `None` for a kind crag cannot read — `command_output` and `judged` are the
/// agent's to answer, through `report`. Never an error for those: a caller
/// iterating a note's checks should not have to pre-filter.
///
/// Split out from the ledger write (see `record` below) so a caller sharing
/// a write lock across many checks — the daemon — can do the potentially
/// slow part (a filesystem stat, a `git log` shell-out, an HTTP round trip)
/// OUTSIDE that lock, and take it only for the indivisible insert.
pub fn ask(resolver: &CachedRoots<'_>, check: &Check) -> Option<CheckResult> {
    let ctx = ExecContext {
        resolve_root: resolver,
    };
    read::read(check.kind, &check.spec, &ctx)
}

/// The write half: find-or-mint the lane, append the result. No I/O beyond
/// the ledger itself, so this is the only part that needs the write lock.
///
/// `session` is who asked — the harness and session the caller's transport
/// declared — and is stamped onto the result exactly as given. A caller that
/// declared nothing passes `Session::default()` and the result carries
/// nothing; no harness is ever filled in on a caller's behalf.
pub fn record(
    store: &Store,
    conn: &Connection,
    resolver: &CachedRoots<'_>,
    device: &str,
    check: &Check,
    result: &CheckResult,
    session: &Session,
) -> Result<Recorded> {
    let existing = store.lanes_for(check.id)?.first().map(|l| l.id);
    record_in(conn, resolver, device, check, existing, result, session)
}

/// [`record`] for a caller that already knows the check's first lane.
///
/// The existing lane, whatever its binding is called. A lane is minted once
/// and then found: recomputing a binding would mint a second lane beside the
/// first and restart the comparison at a first look. Only a check with no
/// lane at all (`existing` is `None`) gets one, bound to the checkout its
/// project resolves to.
fn record_in(
    conn: &Connection,
    resolver: &CachedRoots<'_>,
    device: &str,
    check: &Check,
    existing: Option<i64>,
    result: &CheckResult,
    session: &Session,
) -> Result<Recorded> {
    let binding = Binding {
        existing,
        desc: crate::standing_binding(
            check
                .spec
                .project()
                .and_then(|p| resolver.root_for(p))
                .as_deref(),
        ),
    };
    let lane_id = lane_for(conn, check.id, device, &binding)?;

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

/// Ask one check crag can read itself, and append the answer to its lane.
///
/// Composes `ask` and `record` for every caller that owns its connection
/// exclusively (the CLI: `crag refresh`, `crag repair`) and so has no reason
/// to split them. The daemon, which shares one connection behind a mutex
/// across concurrent requests, uses `ask_and_record_locked` instead.
pub fn ask_and_record(
    store: &Store,
    conn: &Connection,
    resolver: &CachedRoots<'_>,
    device: &str,
    check: &Check,
    session: &Session,
) -> Result<Option<Recorded>> {
    let Some(result) = ask(resolver, check) else {
        return Ok(None);
    };
    record(store, conn, resolver, device, check, &result, session).map(Some)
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
    store: &Store,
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
    record(store, &conn, resolver, device, check, &result, session).map(Some)
}

/// What one check last answered, as delivered beside its note.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Standing {
    pub check_id: i64,
    pub label: String,
    pub kind: &'static str,
    /// The derived state of the latest result in this device's lane, or
    /// `needs_the_agent` for a kind crag cannot read that has no result yet.
    pub state: &'static str,
    /// The latest reply's first line, so a `different` can be read without a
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
}

/// Every live check of one note with its latest state, freshest first for
/// anything that reads locally.
///
/// This is refresh-on-delivery. Local reads — file, config, git, and a
/// socket to this device's own loopback — are asked NOW, because they cost
/// this device alone and the answer is the whole point of handing the note
/// over. Reads of another host keep their own cadence:
/// this function is called from the prompt hook's automatic recall on EVERY
/// user turn, which is exactly the load-generator case THE-LOOP §5 and §12
/// warn against — "the moment someone asks" names a deliberate, explicit
/// recall, not an unattended per-turn one. (An earlier version of this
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
    deliver(store, resolver, device, source_id, |d, result| {
        record_in(
            conn,
            resolver,
            device,
            &d.check,
            d.first_lane,
            result,
            session,
        )
    })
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
    deliver(store, resolver, device, source_id, |d, result| {
        let conn = write.lock().unwrap_or_else(|e| e.into_inner());
        record_in(
            &conn,
            resolver,
            device,
            &d.check,
            d.first_lane,
            result,
            session,
        )
    })
}

/// The one delivery loop: read every check of the source with its lanes and
/// latest result in one query ([`Store::delivery`]), ask the local reads,
/// record each answer through `record`, and report each check's standing.
///
/// A check asked now is shown with the answer just recorded when that answer
/// landed in the lane it is shown from; otherwise with what the read found.
fn deliver(
    store: &Store,
    resolver: &CachedRoots<'_>,
    device: &str,
    source_id: i64,
    record: impl Fn(&Delivery, &CheckResult) -> Result<Recorded>,
) -> Result<Vec<Standing>> {
    let mut out = Vec::new();
    for d in store.delivery(source_id, device)? {
        let mut latest = d.latest.clone();
        let mut trusted = d.check.trust == crate::store::record::TRUSTED;
        if is_local_read(d.check.kind, &d.check.spec) {
            if let Some(result) = ask(resolver, &d.check) {
                let recorded = record(&d, &result)?;
                trusted = recorded.trusted;
                // A check with no lane before this answer is shown from the
                // lane the answer minted.
                if d.shown_lane.is_none_or(|l| l == recorded.lane_id) {
                    latest = Some(Latest {
                        state: recorded.state.as_str(),
                        reply: result.reply.clone(),
                        ran_at: recorded.ran_at,
                        found: Some(result.gist(d.check.kind, &d.check.spec)),
                    });
                }
            }
        }
        out.push(standing_of(&d.check, latest, trusted));
    }
    Ok(out)
}

fn standing_of(check: &Check, latest: Option<Latest>, trusted: bool) -> Standing {
    let (state, reply, ran_at, found) = match latest {
        Some(l) => (l.state, l.reply, Some(l.ran_at), l.found),
        None if check.kind.is_readable() => (State::FirstLook.as_str(), None, None, None),
        None => (State::Unanswered.as_str(), None, None, None),
    };
    Standing {
        check_id: check.id,
        label: check.label.clone(),
        kind: check.kind.as_str(),
        claim: check.asks.clone(),
        trusted,
        found,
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
            Some("dev"),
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
            first[0].state, "first_look",
            "first delivery establishes the baseline"
        );
        assert!(first[0].reply.as_deref().unwrap().contains("loopback"));

        // Deliver again with the world unchanged: the promise is being kept.
        assert_eq!(ask_all(&bed, id)[0].state, "same");

        // Now the world moves, and the very next delivery says so — not the
        // next scheduled sweep, not the next session.
        std::fs::write(&bed.file, "the daemon binds 0.0.0.0\n").unwrap();
        let after = ask_all(&bed, id);
        // `different`, not `gone`: the file is right there and answered, it
        // just answered nothing. `gone` is reserved for positive evidence of
        // ABSENCE — the file itself not existing — and conflating the two
        // would report an edit as a disappearance.
        assert_eq!(after[0].state, "changed");

        std::fs::remove_file(&bed.file).unwrap();
        assert_eq!(
            ask_all(&bed, id)[0].state,
            "gone",
            "now it is actually absent"
        );

        // And back: the first reply after an absence is a BASELINE, never a
        // `same`. Comparing across the gap would assert a continuity nobody
        // observed.
        std::fs::write(&bed.file, "the daemon binds loopback only\n").unwrap();
        assert_eq!(ask_all(&bed, id)[0].state, "first_look");
    }

    #[test]
    fn a_delivered_check_carries_its_claim_its_trust_and_what_was_found() {
        let bed = bed("trust-found");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        let mut never = draft(&bed, "does it say 0.0.0.0");
        never.spec.0["pattern"] = "0.0.0.0".into();
        crate::attach(&conn, id, &never, Some("dev"), &no_roots, None).unwrap();
        crate::attach(
            &conn,
            id,
            &draft(&bed, "does it say loopback"),
            Some("dev"),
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
        // human deciding to ask — it is the load-generator case THE-LOOP §5
        // and §12 warn against, not an instance of the "explicit recall" the
        // remote cadence is scoped to. An earlier version of this function
        // asked remote checks here too, reasoning that any delivery through
        // `recall` qualified; verification measured 60 outbound requests for
        // 60 delivered turns against the real corpus, including live SSH
        // probes and a rate-limited GitHub API call, plus a multi-second
        // block on one unreachable host. Reverted. This guards the revert.
        //
        // The host is RFC 5737 TEST-NET-1: another machine by every rule,
        // routable by none, so a delivery that wrongly asked it would record
        // an UNREACHABLE result and fail the count below without reaching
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
        crate::attach(&conn, id, &draft, Some("dev"), &no_roots, None).unwrap();
        drop(conn);

        let delivered = ask_all(&bed, id);
        assert_eq!(delivered.len(), 1);
        // `first_look` here is the "readable, no result yet" default a
        // never-asked readable check renders as — it does NOT mean this
        // delivery asked it. The result-count assertion below is what
        // actually proves that.
        assert_eq!(delivered[0].state, "first_look");
        assert_eq!(delivered[0].reply, None);

        let n: i64 = Connection::open(&bed.db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "delivery must not have touched the network at all");
    }

    #[test]
    fn a_loopback_read_is_asked_by_a_delivery_like_a_file_is() {
        // THE-LOOP counts a socket to this device's own loopback as a local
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
        crate::attach(&conn, id, &draft, Some("dev"), &no_roots, None).unwrap();
        drop(conn);

        let delivered = ask_all(&bed, id);
        server.join().unwrap();
        assert_eq!(delivered.len(), 1);
        // `first_look` is also what a never-asked check renders as; the reply
        // and the result count are what prove this delivery asked.
        assert_eq!(delivered[0].state, "first_look");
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
        // restart the comparison at baseline every time and the state would
        // never leave `baseline`.
        let bed = bed("one-lane");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        crate::attach(
            &conn,
            id,
            &draft(&bed, "claim"),
            Some("dev"),
            &no_roots,
            None,
        )
        .unwrap();
        drop(conn);

        for _ in 0..5 {
            ask_all(&bed, id);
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
        // command_output and judged belong to the agent. Delivering them means
        // saying they are outstanding, never inventing a reply.
        let bed = bed("agent-kinds");
        let conn = Connection::open(&bed.db).unwrap();
        let id = save_note(&conn, "a note", Some("crag"), "decision", None, None).unwrap();
        crate::attach(
            &conn,
            id,
            &CheckDraft {
                claim: "does the suite pass".into(),
                kind: Kind::CommandOutput,
                spec: Spec::parse(r#"{"argv":["cargo","test"]}"#).unwrap(),
                label: None,
                reads: vec!["crates/".into()],
            },
            Some("dev"),
            &no_roots,
            None,
        )
        .unwrap();
        drop(conn);

        let got = ask_all(&bed, id);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, "command_output");
        assert_eq!(got[0].state, "unanswered");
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
        crate::attach(
            &conn,
            id,
            &draft(&bed, "claim"),
            Some("dev"),
            &no_roots,
            None,
        )
        .unwrap();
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
        ask_and_record(&store, &conn, &resolver, "dev", &check, &declared)
            .unwrap()
            .unwrap();
        ask_and_record(&store, &conn, &resolver, "dev", &check, &Session::default())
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
        let check = crate::attach(
            &conn,
            id,
            &draft(&bed, "claim"),
            Some("dev"),
            &no_roots,
            None,
        )
        .unwrap();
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
                Some("dev"),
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
        assert!(first.iter().all(|s| s.state == "first_look"));
        let second = deliver(&mut reads, &mut writes);
        assert!(second.iter().all(|s| s.state == "same"), "{second:?}");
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
        crate::attach(
            &conn,
            id,
            &draft(&bed, "claim"),
            Some("dev"),
            &no_roots,
            None,
        )
        .unwrap();
        drop(conn);

        let got = ask_all(&bed, id);
        let reply = got[0].reply.as_deref().unwrap();
        assert!(!reply.contains('\n'));
        assert!(reply.chars().count() <= 120);
        let _ = &bed.dir;
    }
}
