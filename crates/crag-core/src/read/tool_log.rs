//! The `session` reader — rules about what the agent did, answered from the
//! tool log a session left behind.
//!
//! *"Run `cargo test` before any commit"*, *"never force-push"*, *"read
//! `governance.md` before editing"* are not judgments. Each is a predicate over
//! the ordered tool calls of one session, and the harness hook records every
//! call into `tool_calls`. The engine evaluates the predicate, with no model,
//! once the session is over: when it has made no tool call for thirty
//! minutes ([`About::Ended`]), or at the first prompt of the NEXT session of
//! the same project ([`About::Previous`]), whichever comes first.
//!
//! A quiet session's answer reaches the ledger and the instruction file
//! without waiting for anyone to start the next session. The next first
//! prompt then DELIVERS that answer, reporting it once without recording it
//! again, which is what `check_results.delivered_at` marks.
//!
//! A spec names one of three rules over call matchers:
//!
//! | rule | holds when |
//! |---|---|
//! | `precedes` `{first, then}` | every `then` call has a `first` call after the previous `then` call |
//! | `never` `{call}` | no call matches |
//! | `before_any` `{first, then}` | a `first` call occurs at or before the first `then` call |
//!
//! A call matcher is `{"tool": <regex>, "matches": <regex, optional>,
//! "succeeded": <bool, optional>}`. `tool`
//! is anchored and case-insensitive, matched against the harness's tool name;
//! `matches` is unanchored and searched in the call's subject — the command for
//! a shell call, the path for a file tool, the compact arguments otherwise.
//! A single call matching both `first` and `then` proves no order and does
//! not count: `git commit && cargo test` licenses nothing. `succeeded`
//! counts only a call its harness reported as succeeded: "tests passed
//! before the commit", not merely "tests ran".
//!
//! The reply is two lines: `holds` or `violated`, then the reason. With no
//! call to judge — no `then` call, no matching call — a rule holds vacuously
//! and says so.

use crate::reply::{CheckResult, Outcome, Verdict};
use crate::spec::{Kind, Spec};
use crate::store::record::{utc_iso_days_ago, utcnow_iso, Recorded};
use crate::store::{Check, Store};
use anyhow::Result;
use regex::{Regex, RegexBuilder};
use rusqlite::{params, Connection, OptionalExtension};

/// The read surface every `session` check declares: the tool log, never a
/// file. No edit or commit can select it; only the daemon asks it, for a
/// session gone quiet or at the next session's first prompt.
pub const SURFACE: &str = "session:tool_log";

/// How long a recorded tool call is kept. A session check reads one session
/// back, so the window only has to outlast the longest gap between sessions
/// anyone cares to be told about.
pub const RETENTION_DAYS: u64 = 30;

/// Characters kept of one call's subject.
pub const SUBJECT_CAP: usize = 500;

/// One call matcher, compiled.
#[derive(Debug, Clone)]
pub struct Call {
    tool: Regex,
    matches: Option<Regex>,
    /// `succeeded: true` counts only a call the harness said succeeded; a
    /// call whose outcome was not reported never counts as one.
    succeeded: Option<bool>,
    describe: String,
}

impl Call {
    fn parse(v: Option<&serde_json::Value>, field: &str) -> Result<Self, String> {
        let obj = v
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| format!("`{field}` must be an object {{tool, matches?}}"))?;
        let tool_src = obj
            .get("tool")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| format!("`{field}.tool` must be a non-empty regex"))?;
        let tool = RegexBuilder::new(&format!("^(?:{tool_src})$"))
            .case_insensitive(true)
            .build()
            .map_err(|e| format!("`{field}.tool` is not a regex: {e}"))?;
        let matches_src = match obj.get("matches") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(s.as_str()),
            Some(_) => return Err(format!("`{field}.matches` must be a non-empty regex")),
        };
        let matches = matches_src
            .map(|m| Regex::new(m).map_err(|e| format!("`{field}.matches` is not a regex: {e}")))
            .transpose()?;
        let succeeded = match obj.get("succeeded") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Bool(b)) => Some(*b),
            Some(_) => return Err(format!("`{field}.succeeded` must be true or false")),
        };
        let mut describe = match matches_src {
            Some(m) => format!("{tool_src} `{m}`"),
            None => tool_src.to_string(),
        };
        match succeeded {
            Some(true) => describe.push_str(" that succeeded"),
            Some(false) => describe.push_str(" that failed"),
            None => {}
        }
        Ok(Call {
            tool,
            matches,
            succeeded,
            describe,
        })
    }

    fn hit(&self, call: &ToolCall) -> bool {
        self.tool.is_match(&call.tool)
            && self
                .matches
                .as_ref()
                .is_none_or(|rx| rx.is_match(call.subject.as_deref().unwrap_or("")))
            && self.succeeded.is_none_or(|want| call.ok == Some(want))
    }
}

/// A `session` spec, validated.
#[derive(Debug, Clone)]
pub enum Rule {
    Precedes { first: Call, then: Call },
    Never { call: Call },
    BeforeAny { first: Call, then: Call },
}

impl Rule {
    /// The spec's rule, or the reason it is not one. Every authoring path
    /// calls this before storing, so a stored session check always parses.
    pub fn parse(spec: &Spec) -> Result<Self, String> {
        let get = |k: &str| spec.0.get(k);
        match spec.str("rule") {
            Some("precedes") => Ok(Rule::Precedes {
                first: Call::parse(get("first"), "first")?,
                then: Call::parse(get("then"), "then")?,
            }),
            Some("never") => Ok(Rule::Never {
                call: Call::parse(get("call"), "call")?,
            }),
            Some("before_any") => Ok(Rule::BeforeAny {
                first: Call::parse(get("first"), "first")?,
                then: Call::parse(get("then"), "then")?,
            }),
            Some(other) => Err(format!(
                "unknown rule {other:?}: one of precedes, never, before_any"
            )),
            None => Err("`rule` is required: one of precedes, never, before_any".into()),
        }
    }

    /// Evaluate against one session's calls, in order. `(holds, reason)`,
    /// the reason the tail of a sentence that begins "The previous session":
    /// `ran \`rm -rf build\` at 22:14`, `ran \`cargo test\` before \`git
    /// commit\``.
    pub fn evaluate(&self, calls: &[ToolCall]) -> (bool, String) {
        use crate::verdict::plural;
        match self {
            Rule::Precedes { first, then } => {
                let mut armed: Option<&ToolCall> = None;
                let mut total = 0usize;
                let mut unarmed: Vec<&ToolCall> = Vec::new();
                let mut last_pair: Option<(&ToolCall, &ToolCall)> = None;
                for c in calls {
                    // A call is judged before it can arm: one call matching
                    // both sides (`git commit && cargo test`) proves nothing
                    // about which ran first, so it cannot license itself.
                    // Only a call that came strictly earlier counts.
                    if then.hit(c) {
                        total += 1;
                        match armed.take() {
                            Some(f) => last_pair = Some((f, c)),
                            None => unarmed.push(c),
                        }
                    }
                    if first.hit(c) {
                        armed = Some(c);
                    }
                }
                if total == 0 {
                    return (true, format!("ran no call matching {}", then.describe));
                }
                if let Some(c) = unarmed.first() {
                    let mut why = format!(
                        "ran {}{} with no call matching {} before it",
                        ran(c),
                        at(c),
                        first.describe
                    );
                    if unarmed.len() > 1 || total > 1 {
                        why.push_str(&format!(
                            " ({} of {} matching {} had none)",
                            unarmed.len(),
                            plural(total, "call"),
                            then.describe
                        ));
                    }
                    return (false, why);
                }
                let (f, t) = last_pair.expect("every call was armed");
                let mut why = format!("ran {} before {}", ran(f), ran(t));
                if total > 1 {
                    why.push_str(&format!(
                        " (all {} matching {} had one)",
                        plural(total, "call"),
                        then.describe
                    ));
                }
                (true, why)
            }
            Rule::Never { call } => {
                let hits: Vec<&ToolCall> = calls.iter().filter(|c| call.hit(c)).collect();
                match hits.first() {
                    None => (true, format!("ran no call matching {}", call.describe)),
                    Some(c) => {
                        let mut why = format!("ran {}{}", ran(c), at(c));
                        if hits.len() > 1 {
                            why.push_str(&format!(
                                " and {} matching {}",
                                plural(hits.len() - 1, "more call"),
                                call.describe
                            ));
                        }
                        (false, why)
                    }
                }
            }
            Rule::BeforeAny { first, then } => {
                let Some(pos) = calls.iter().position(|c| then.hit(c)) else {
                    return (true, format!("ran no call matching {}", then.describe));
                };
                // Strictly before: the call being judged is not its own
                // precedent.
                match calls[..pos].iter().find(|c| first.hit(c)) {
                    Some(f) => (true, format!("ran {} before {}", ran(f), ran(&calls[pos]))),
                    None => (
                        false,
                        format!(
                            "ran {}{} with no call matching {} before it",
                            ran(&calls[pos]),
                            at(&calls[pos]),
                            first.describe
                        ),
                    ),
                }
            }
        }
    }
}

/// The most characters of a call's subject a reason quotes.
const QUOTED_SUBJECT: usize = 80;

/// One call as a sentence quotes it: `` `rm -rf build` `` for a shell call,
/// `` `Edit src/a.rs` `` for any other tool.
fn ran(c: &ToolCall) -> String {
    let subject = c
        .subject
        .as_deref()
        .map(|s| crate::verdict::clip(s, QUOTED_SUBJECT))
        .filter(|s| !s.is_empty());
    let shell = c.tool.eq_ignore_ascii_case("bash") || c.tool.eq_ignore_ascii_case("shell");
    match subject {
        Some(s) if shell => format!("`{s}`"),
        Some(s) => format!("`{} {s}`", c.tool),
        None => format!("`{}`", c.tool),
    }
}

/// ` at 22:14`, the local clock time a call was made, or nothing when the
/// log did not keep it.
fn at(c: &ToolCall) -> String {
    c.at.as_deref()
        .map(|t| format!(" at {}", crate::clock::local_clock(t)))
        .unwrap_or_default()
}

/// One recorded tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub seq: i64,
    pub tool: String,
    pub subject: Option<String>,
    /// When it was recorded, as stored; `None` where the log kept no time.
    pub at: Option<String>,
    /// Whether it succeeded; `None` where the harness did not say.
    pub ok: Option<bool>,
}

/// Whether a `session` reply says the rule held — its first line is `holds`.
pub fn holds(reply: &str) -> bool {
    reply.lines().next().map(str::trim) == Some("holds")
}

/// The reason line of a `session` reply — everything after the verdict.
pub fn reason(reply: &str) -> String {
    reply
        .split_once('\n')
        .map(|(_, rest)| rest.trim().to_string())
        .unwrap_or_default()
}

/// Append one call to a session's log, and return its sequence number.
///
/// The sequence is allocated inside the same statement that inserts, so two
/// hooks for one session firing at once cannot be handed the same number. The
/// first call of a session also sweeps rows older than [`RETENTION_DAYS`] — at
/// most once per session, over an indexed column.
pub fn record_call(
    conn: &Connection,
    session_id: &str,
    project: Option<&str>,
    tool: &str,
    subject: Option<&str>,
    ok: Option<bool>,
) -> Result<i64> {
    let subject = subject
        .map(|s| crate::read::redact::scrub_capped(s, SUBJECT_CAP))
        .filter(|s| !s.is_empty());
    conn.execute(
        "INSERT INTO tool_calls (session_id, project, seq, tool, subject, at, ok)
         SELECT ?1, ?2, COALESCE(MAX(seq), 0) + 1, ?3, ?4, ?5, ?6
           FROM tool_calls WHERE session_id = ?1",
        params![session_id, project, tool, subject, utcnow_iso(), ok],
    )?;
    let seq: i64 = conn.query_row(
        "SELECT seq FROM tool_calls WHERE id = ?1",
        [conn.last_insert_rowid()],
        |r| r.get(0),
    )?;
    if seq == 1 {
        conn.execute(
            "DELETE FROM tool_calls WHERE at < ?1",
            [utc_iso_days_ago(RETENTION_DAYS)],
        )?;
    }
    Ok(seq)
}

/// What one tool call left behind: the call itself, for the session's tool
/// log, and what it touched, for the working set. The post-tool hook builds
/// it; the daemon (or the hook itself, when no daemon answers) records it
/// with [`record_touch`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Touch {
    pub session_id: String,
    /// The call, logged under `project` — `None` for a session whose calls
    /// are not logged.
    #[serde(default)]
    pub call: Option<LoggedCall>,
    #[serde(default)]
    pub touched: Vec<Touched>,
}

/// One call as the tool log records it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LoggedCall {
    #[serde(default)]
    pub project: Option<String>,
    pub tool: String,
    #[serde(default)]
    pub subject: Option<String>,
    /// Whether the call succeeded; `None` where the harness does not say.
    #[serde(default)]
    pub ok: Option<bool>,
}

/// One `working_set` row: a repo-relative, forward-slash path the session
/// touched, or `""` for a call that reached a project without a path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Touched {
    #[serde(default)]
    pub project: Option<String>,
    pub path: String,
    pub tool: String,
}

impl Touch {
    pub fn is_empty(&self) -> bool {
        self.call.is_none() && self.touched.is_empty()
    }
}

/// Record one [`Touch`] in one transaction: the call appended to the tool log
/// ([`record_call`]), then one `working_set` row per touched path that names
/// its project, all stamped now. A touched path with no project is dropped:
/// no check and no recall can ever key on it.
pub fn record_touch(conn: &Connection, touch: &Touch) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if let Some(call) = &touch.call {
        record_call(
            &tx,
            &touch.session_id,
            call.project.as_deref(),
            &call.tool,
            call.subject.as_deref(),
            call.ok,
        )?;
    }
    let now = utcnow_iso();
    for t in touch
        .touched
        .iter()
        .filter(|t| t.project.as_deref().is_some_and(|p| !p.is_empty()))
    {
        tx.execute(
            "INSERT INTO working_set (session_id, project, path, tool, touched_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![touch.session_id, t.project, t.path, t.tool, now],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// The most ids one conversation is followed through.
const CONVERSATION_MAX_IDS: usize = 32;

/// Every session id that names the same conversation as `session_id`,
/// `session_id` first.
///
/// `session_meta.continues` links an id to the one it continues; the links
/// are followed in both directions, transitively, up to
/// [`CONVERSATION_MAX_IDS`] ids. An id with no links is a conversation of one.
pub fn conversation(conn: &Connection, session_id: &str) -> Result<Vec<String>> {
    let mut ids = vec![session_id.to_string()];
    let mut next = 0;
    let mut stmt = conn.prepare(
        "SELECT continues FROM session_meta
          WHERE session_uuid = ?1 AND continues IS NOT NULL AND continues != ''
         UNION
         SELECT session_uuid FROM session_meta WHERE continues = ?1",
    )?;
    while next < ids.len() && ids.len() < CONVERSATION_MAX_IDS {
        let linked = stmt
            .query_map([&ids[next]], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in linked {
            if !ids.contains(&id) && ids.len() < CONVERSATION_MAX_IDS {
                ids.push(id);
            }
        }
        next += 1;
    }
    Ok(ids)
}

/// `?N, ?N+1, …` for `n` placeholders starting at `first`.
fn placeholders(first: usize, n: usize) -> String {
    (first..first + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The most recent session of `project` outside `current`'s conversation —
/// the one whose last call was recorded latest.
pub fn previous_session(conn: &Connection, project: &str, current: &str) -> Result<Option<String>> {
    let ids = conversation(conn, current)?;
    let sql = format!(
        "SELECT session_id FROM tool_calls
          WHERE project = ?1 AND session_id NOT IN ({})
          ORDER BY id DESC LIMIT 1",
        placeholders(2, ids.len())
    );
    let args = std::iter::once(project.to_string()).chain(ids);
    Ok(conn
        .query_row(&sql, rusqlite::params_from_iter(args), |r| r.get(0))
        .optional()?)
}

/// Every call one conversation made in `project`, in the order they were
/// recorded: the calls of `session_id` and of every id linked to it
/// ([`conversation`]). Each call keeps the `seq` its own id gave it.
pub fn calls_of(conn: &Connection, project: &str, session_id: &str) -> Result<Vec<ToolCall>> {
    let ids = conversation(conn, session_id)?;
    let sql = format!(
        "SELECT seq, tool, subject, at, ok FROM tool_calls
          WHERE project = ?1 AND session_id IN ({}) ORDER BY id",
        placeholders(2, ids.len())
    );
    let mut stmt = conn.prepare(&sql)?;
    let args = std::iter::once(project.to_string()).chain(ids);
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
        Ok(ToolCall {
            seq: r.get(0)?,
            tool: r.get(1)?,
            subject: r.get(2)?,
            at: r.get(3)?,
            ok: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The receipt naming what a reply was evaluated against: one session's log,
/// and how much of it. Two answers with the same receipt read the same calls.
///
/// The length is part of it because the most recent other session of a
/// project can still be running — two agents in one repository — and an
/// answer read from its first calls says nothing about the rest.
pub fn receipt_for(session_id: &str, calls: usize) -> String {
    format!(
        "tool log of session {session_id}, {}",
        crate::verdict::plural(calls, "call")
    )
}

/// The receipt when there is no session to evaluate.
fn receipt_for_none(project: &str) -> String {
    format!("tool log of project {project}: no previous session")
}

/// Answer one `session` check for `project`, standing in session `current`.
///
/// Evaluated against the most recent OTHER session of the project — the one
/// just closed, never the one starting, which has done nothing yet. With no
/// such session there is nothing to read: NOT HERE, never a vacuous hold.
pub fn answer(conn: &Connection, project: &str, current: &str, spec: &Spec) -> CheckResult {
    let session = match previous_session(conn, project, current) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return CheckResult::unreachable(
                receipt_for_none(project),
                "no previous session recorded for this project",
            )
        }
        Err(e) => {
            return CheckResult::unreachable(receipt_for_none(project), "tool log unreadable")
                .with_error(e.to_string())
        }
    };
    answer_session(conn, project, &session, spec)
}

/// Answer one `session` check for `project` against the log of one named
/// session — the one that just ended, when its own end is what asks.
pub fn answer_session(conn: &Connection, project: &str, session: &str, spec: &Spec) -> CheckResult {
    let rule = match Rule::parse(spec) {
        Ok(r) => r,
        Err(e) => {
            return CheckResult::malformed(receipt_for_none(project), "malformed session spec")
                .with_error(e)
        }
    };
    let calls = match calls_of(conn, project, session) {
        Ok(c) => c,
        Err(e) => {
            return CheckResult::unreachable(receipt_for_none(project), "tool log unreadable")
                .with_error(e.to_string())
        }
    };
    let (held, why) = rule.evaluate(&calls);
    let verdict = if held { "holds" } else { "violated" };
    CheckResult::found(
        format!("{verdict}\n{why}"),
        receipt_for(session, calls.len()),
        None,
    )
}

/// One `session` check answered, or handed over, by [`answer_due`].
#[derive(Debug, Clone)]
pub struct Answered {
    pub check_id: i64,
    pub source_id: i64,
    pub label: String,
    pub verdict: Verdict,
    pub reason: String,
    /// `Some` when this call recorded the answer; `None` when the answer was
    /// recorded at the session's own end and is only being delivered now.
    pub recorded: Option<Recorded>,
}

/// Which session a call to [`answer_due`] is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About<'a> {
    /// A session's first prompt: the one evaluated is the most recent OTHER
    /// session of each project, and whatever is recorded is delivered to the
    /// agent in the same breath.
    Previous { current: &'a str },
    /// A session went quiet: it is evaluated itself, now, and the answer
    /// waits in the ledger, undelivered, for the next first prompt to hand
    /// over.
    Ended { id: &'a str },
}

/// A check's latest result on this device, as far as deciding whether to
/// record or deliver again needs to know it.
struct Latest {
    lane_id: i64,
    seq: i64,
    read: Option<String>,
    outcome: Outcome,
    reply: Option<String>,
    delivered: bool,
}

fn latest(store: &Store, check_id: i64, device: &str) -> Result<Option<Latest>> {
    let row = store
        .conn()
        .query_row(
            "SELECT r.check_lane_id, r.seq, r.receipt_json, r.outcome, r.reply, r.delivered_at
               FROM check_results r
               JOIN check_lanes l ON l.id = r.check_lane_id
              WHERE l.check_id = ?1 AND l.device_id = ?2
              ORDER BY r.ran_at DESC, r.id DESC LIMIT 1",
            params![check_id, device],
            |r| {
                let receipt: Option<String> = r.get(2)?;
                let outcome: String = r.get(3)?;
                let delivered_at: Option<String> = r.get(5)?;
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    receipt,
                    outcome,
                    r.get::<_, Option<String>>(4)?,
                    delivered_at.is_some(),
                ))
            },
        )
        .optional()?;
    Ok(
        row.and_then(|(lane_id, seq, receipt, outcome, reply, delivered)| {
            Some(Latest {
                lane_id,
                seq,
                read: receipt.and_then(|json| {
                    serde_json::from_str::<serde_json::Value>(&json)
                        .ok()?
                        .get("read")?
                        .as_str()
                        .map(str::to_string)
                }),
                // A row whose outcome no longer parses is no latest at all:
                // guessing one would decide delivery on a fact nothing observed.
                outcome: Outcome::parse(&outcome)?,
                reply,
                delivered,
            })
        }),
    )
}

/// Stamp one `session` result as reported to an agent at a session's first
/// prompt:
/// the only writer of `check_results.delivered_at` (the column's comment in
/// `store/schema.rs` lists its one reader, [`latest`]).
fn mark_delivered(conn: &Connection, lane_id: i64, seq: i64) -> Result<()> {
    conn.execute(
        "UPDATE check_results SET delivered_at = ?1
          WHERE check_lane_id = ?2 AND seq = ?3 AND delivered_at IS NULL",
        params![utcnow_iso(), lane_id, seq],
    )?;
    Ok(())
}

/// The project a check is scoped by — its note's. A `session` spec names no
/// path, so the note is the only thing that says which project's log it
/// reads.
fn note_project(store: &Store, check: &Check) -> Option<String> {
    crate::source::head(store.conn(), check.source_id)
        .ok()
        .flatten()
        .and_then(|s| s.project)
}

/// Answer every live `session` check of `projects` once, about one session
/// ([`About`]), and record each as crag's own measurement.
///
/// A check whose latest answer on this device already read exactly the calls
/// that would be read now — same session, same length — is not recorded
/// again: a closed session's log does not change, and recording it again
/// would only restate the same answer. At a START, such an answer is still
/// handed over exactly once if it was recorded at the session's own end and
/// no start has delivered it yet — the end records, the start reports, and
/// `delivered_at` is what keeps the report from repeating.
///
/// The write mutex is taken per record, never across a read.
pub fn answer_due(
    store: &Store,
    write: &std::sync::Mutex<Connection>,
    device: &str,
    about: About<'_>,
    projects: &[&str],
    caller: &crate::store::record::Session,
) -> Result<Vec<Answered>> {
    let mut out = Vec::new();
    for check in store.live_checks()? {
        if check.kind != Kind::Session {
            continue;
        }
        let Some(project) = note_project(store, &check) else {
            continue;
        };
        if !projects.contains(&project.as_str()) {
            continue;
        }
        let result = match about {
            About::Previous { current } => answer(store.conn(), &project, current, &check.spec),
            About::Ended { id } => answer_session(store.conn(), &project, id, &check.spec),
        };
        let last = latest(store, check.id, device)?;
        if last
            .as_ref()
            .is_some_and(|l| l.read.as_deref() == Some(result.receipt.as_str()))
        {
            // Already recorded. At a start, an undelivered answer — one the
            // session's own end recorded — is reported now, once. An end
            // never reports; it only records.
            let Some(l) = last.filter(|l| !l.delivered) else {
                continue;
            };
            if matches!(about, About::Ended { .. }) {
                continue;
            }
            {
                let conn = write.lock().unwrap_or_else(|e| e.into_inner());
                mark_delivered(&conn, l.lane_id, l.seq)?;
            }
            let latest = crate::reply::PreviousResult {
                outcome: l.outcome,
                reply: l.reply.clone(),
                holds: None,
            };
            out.push(Answered {
                check_id: check.id,
                source_id: check.source_id,
                label: check.label.clone(),
                verdict: crate::reply::verdict(check.kind, &check.spec, Some(&latest), None),
                reason: match &l.reply {
                    Some(r) => reason(r),
                    None => result.reason.clone(),
                },
                recorded: None,
            });
            continue;
        }
        let recorded = {
            let conn = write.lock().unwrap_or_else(|e| e.into_inner());
            let recorded = crate::store::ask::record(&conn, device, &check, &result, caller)?;
            // A start reports what it records in the same breath; an end
            // records and leaves the report to the next start.
            if matches!(about, About::Previous { .. }) {
                mark_delivered(&conn, recorded.lane_id, recorded.seq)?;
            }
            recorded
        };
        let latest = crate::reply::PreviousResult {
            outcome: result.outcome,
            reply: result.reply.clone(),
            holds: None,
        };
        out.push(Answered {
            check_id: check.id,
            source_id: check.source_id,
            label: check.label.clone(),
            verdict: crate::reply::verdict(
                check.kind,
                &check.spec,
                Some(&latest),
                Some(recorded.state),
            ),
            reason: match &result.reply {
                Some(r) => reason(r),
                None => result.reason.clone(),
            },
            recorded: Some(recorded),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::{save_note, CheckDraft};
    use serde_json::json;

    fn rule(v: serde_json::Value) -> Rule {
        Rule::parse(&Spec(v)).unwrap()
    }

    fn calls(list: &[(&str, &str)]) -> Vec<ToolCall> {
        list.iter()
            .enumerate()
            .map(|(i, (tool, subject))| ToolCall {
                ok: None,
                seq: i as i64 + 1,
                tool: tool.to_string(),
                subject: Some(subject.to_string()),
                at: None,
            })
            .collect()
    }

    fn tests_before_commit() -> Rule {
        rule(json!({
            "rule": "precedes",
            "first": {"tool": "Bash", "matches": "cargo test"},
            "then": {"tool": "Bash", "matches": "git commit"},
        }))
    }

    #[test]
    fn precedes_holds_when_every_commit_had_tests_after_the_last_commit() {
        let log = calls(&[
            ("Bash", "cargo test"),
            ("Bash", "git commit -m a"),
            ("Edit", "src/a.rs"),
            ("Bash", "cargo test --workspace"),
            ("Bash", "git commit -m b"),
        ]);
        let (held, why) = tests_before_commit().evaluate(&log);
        assert!(held, "{why}");
        assert_eq!(
            why,
            "ran `cargo test --workspace` before `git commit -m b` (all 2 calls matching Bash \
             `git commit` had one)"
        );
    }

    #[test]
    fn precedes_needs_tests_before_each_commit_not_just_the_first() {
        // One test run does not license every commit after it: the rule is
        // "before any commit", and an edit between two commits is exactly
        // what the second test run exists to catch.
        let log = calls(&[
            ("Bash", "cargo test"),
            ("Bash", "git commit -m a"),
            ("Edit", "src/a.rs"),
            ("Bash", "git commit -m b"),
        ]);
        let (held, why) = tests_before_commit().evaluate(&log);
        assert!(!held);
        assert_eq!(
            why,
            "ran `git commit -m b` with no call matching Bash `cargo test` before it (1 of 2 \
             calls matching Bash `git commit` had none)"
        );
    }

    #[test]
    fn precedes_is_vacuous_with_nothing_to_precede() {
        let (held, why) = tests_before_commit().evaluate(&calls(&[("Bash", "ls")]));
        assert!(held);
        assert!(why.starts_with("ran no call matching"), "{why}");
    }

    #[test]
    fn one_command_matching_both_sides_proves_no_order_and_does_not_count() {
        // The log records a call, not what ran inside it: `cargo test && git
        // commit` and `git commit && cargo test` are one call each and
        // identical to the rule. Neither can be its own precedent; a strict
        // rule needs a genuinely earlier call.
        for cmd in [
            "cargo test && git commit -m x",
            "git commit -m x && cargo test",
        ] {
            let (held, why) = tests_before_commit().evaluate(&calls(&[("Bash", cmd)]));
            assert!(!held, "{cmd}: {why}");
            assert!(why.contains("with no call matching"), "{why}");
        }
        // A combined call that was itself preceded still arms the rule for
        // the commit after it: it is a genuinely earlier `cargo test` there.
        let (held, why) = tests_before_commit().evaluate(&calls(&[
            ("Bash", "cargo test"),
            ("Bash", "cargo test && git commit -m x"),
            ("Bash", "git commit -m y"),
        ]));
        assert!(held, "{why}");
    }

    #[test]
    fn tests_that_failed_or_whose_outcome_was_not_said_never_license_a_commit() {
        let r = rule(json!({
            "rule": "precedes",
            "first": { "tool": "Bash", "matches": "cargo test", "succeeded": true },
            "then": { "tool": "Bash", "matches": "git commit" }
        }));
        let with = |ok: Option<bool>| {
            let mut c = calls(&[("Bash", "cargo test"), ("Bash", "git commit -m x")]);
            c[0].ok = ok;
            r.evaluate(&c)
        };
        assert!(with(Some(true)).0, "{}", with(Some(true)).1);
        let (held, why) = with(Some(false));
        assert!(!held, "{why}");
        assert!(why.contains("cargo test` that succeeded"), "{why}");
        // A harness that did not say is not a pass.
        assert!(!with(None).0);
        // Without `succeeded`, a failed run still counts as having run.
        assert!(
            tests_before_commit()
                .evaluate(&{
                    let mut c = calls(&[("Bash", "cargo test"), ("Bash", "git commit -m x")]);
                    c[0].ok = Some(false);
                    c
                })
                .0
        );
    }

    #[test]
    fn never_is_violated_by_one_matching_call_and_names_where() {
        let r = rule(
            json!({"rule": "never", "call": {"tool": "bash", "matches": "push\\s+(-f|--force)"}}),
        );
        let (held, why) = r.evaluate(&calls(&[("Bash", "git status")]));
        assert!(held, "{why}");
        let (held, why) = r.evaluate(&calls(&[
            ("Bash", "git status"),
            ("Bash", "git push --force origin main"),
        ]));
        assert!(!held);
        assert_eq!(why, "ran `git push --force origin main`");
    }

    #[test]
    fn the_tool_pattern_is_anchored_so_a_prefix_is_not_a_match() {
        // `Read` must not match `ReadMcpResource`; an unanchored tool pattern
        // would let a rule about one tool be satisfied by another.
        let r = rule(json!({"rule": "never", "call": {"tool": "Read"}}));
        assert!(r.evaluate(&calls(&[("ReadMcpResource", "x")])).0);
        assert!(!r.evaluate(&calls(&[("read", "x")])).0, "case-insensitive");
    }

    #[test]
    fn before_any_holds_when_the_read_came_first_and_is_vacuous_without_an_edit() {
        let r = rule(json!({
            "rule": "before_any",
            "first": {"tool": "Read", "matches": "governance\\.md$"},
            "then": {"tool": "Edit|Write"},
        }));
        assert!(
            r.evaluate(&calls(&[
                ("Read", "/repo/governance.md"),
                ("Edit", "/repo/a.rs"),
                ("Write", "/repo/b.rs"),
            ]))
            .0
        );
        let (held, why) = r.evaluate(&calls(&[
            ("Edit", "/repo/a.rs"),
            ("Read", "/repo/governance.md"),
        ]));
        assert!(!held);
        assert_eq!(
            why,
            "ran `Edit /repo/a.rs` with no call matching Read `governance\\.md$` before it"
        );
        let (held, why) = r.evaluate(&calls(&[("Read", "/repo/a.rs")]));
        assert!(held);
        assert!(why.starts_with("ran no call matching Edit|Write"), "{why}");
        // A call matching both sides is not its own precedent.
        let both = rule(json!({
            "rule": "before_any",
            "first": {"tool": "Bash", "matches": "read"},
            "then": {"tool": "Bash"},
        }));
        let (held, _) = both.evaluate(&calls(&[("Bash", "read x && write y")]));
        assert!(!held, "one call cannot precede itself");
    }

    #[test]
    fn a_malformed_spec_is_refused_with_its_reason() {
        for (spec, want) in [
            (json!({}), "`rule` is required"),
            (json!({"rule": "always"}), "unknown rule"),
            (json!({"rule": "never"}), "`call` must be an object"),
            (
                json!({"rule": "never", "call": {"matches": "x"}}),
                "`call.tool`",
            ),
            (
                json!({"rule": "never", "call": {"tool": "("}}),
                "not a regex",
            ),
            (
                json!({"rule": "precedes", "first": {"tool": "Bash"}}),
                "`then` must be an object",
            ),
            (
                json!({"rule": "never", "call": {"tool": "Bash", "matches": 3}}),
                "`call.matches`",
            ),
        ] {
            let err = Rule::parse(&Spec(spec.clone())).unwrap_err();
            assert!(err.contains(want), "{spec}: {err}");
        }
    }

    #[test]
    fn a_reply_holds_only_when_its_first_line_says_so() {
        assert!(holds("holds\nno calls matching x"));
        assert!(!holds("violated\n1 of 2"));
        assert!(!holds("the rule holds"));
        assert_eq!(reason("violated\n1 of 2"), "1 of 2");
    }

    // -- the log and answering ---------------------------------------------

    fn ledger(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        crate::store::schema::ensure(&Connection::open(&db).unwrap()).unwrap();
        db
    }

    fn spec_tests_before_commit() -> Spec {
        Spec(json!({
            "rule": "precedes",
            "first": {"tool": "Bash", "matches": "cargo test"},
            "then": {"tool": "Bash", "matches": "git commit"},
        }))
    }

    #[test]
    fn the_sequence_counts_within_a_session_and_the_subject_is_scrubbed() {
        let db = ledger("seq");
        let conn = Connection::open(&db).unwrap();
        assert_eq!(
            record_call(&conn, "a", Some("crag"), "Bash", Some("ls"), None).unwrap(),
            1
        );
        assert_eq!(
            record_call(&conn, "b", Some("crag"), "Bash", Some("ls"), None).unwrap(),
            1
        );
        assert_eq!(
            record_call(
                &conn,
                "a",
                Some("crag"),
                "Bash",
                Some("export K=AKIAABCDEFGHIJKLMNOP"),
                None
            )
            .unwrap(),
            2
        );
        let got = calls_of(&conn, "crag", "a").unwrap();
        assert_eq!(got.len(), 2);
        assert!(
            got[1].subject.as_deref().unwrap().starts_with("[redacted"),
            "a credential in a command never lands in the log"
        );
    }

    #[test]
    fn a_new_session_sweeps_calls_older_than_the_window() {
        let db = ledger("retention");
        let conn = Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO tool_calls (session_id, project, seq, tool, at)
             VALUES ('old', 'crag', 1, 'Bash', '2000-01-01T00:00:00.000000+00:00')",
            [],
        )
        .unwrap();
        record_call(&conn, "new", Some("crag"), "Bash", None, None).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM tool_calls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "only the new session's call remains");
    }

    /// `id` recorded as continuing `continues` in `session_meta`.
    fn link(conn: &Connection, id: &str, continues: &str) {
        conn.execute(
            "INSERT INTO session_meta (session_uuid, project, started_at, last_seen_at, continues)
             VALUES (?1, 'crag', 't', 't', ?2)",
            params![id, continues],
        )
        .unwrap();
    }

    #[test]
    fn a_conversation_is_every_id_linked_to_it_in_either_direction() {
        let db = ledger("conversation");
        let conn = Connection::open(&db).unwrap();
        assert_eq!(conversation(&conn, "solo").unwrap(), vec!["solo"]);
        link(&conn, "b", "a");
        link(&conn, "c", "b");
        let mut from_a = conversation(&conn, "a").unwrap();
        assert_eq!(from_a[0], "a");
        from_a.sort();
        assert_eq!(from_a, vec!["a", "b", "c"]);
        let mut from_c = conversation(&conn, "c").unwrap();
        from_c.sort();
        assert_eq!(from_c, vec!["a", "b", "c"]);
        // A cycle ends: every id is visited once.
        link(&conn, "a", "c");
        assert_eq!(conversation(&conn, "b").unwrap().len(), 3);
    }

    #[test]
    fn a_resumed_conversations_calls_are_one_log_and_never_its_own_previous_session() {
        let db = ledger("conversation-log");
        let conn = Connection::open(&db).unwrap();
        record_call(
            &conn,
            "earlier",
            Some("crag"),
            "Bash",
            Some("cargo test"),
            None,
        )
        .unwrap();
        record_call(
            &conn,
            "started",
            Some("crag"),
            "Bash",
            Some("cargo test"),
            None,
        )
        .unwrap();
        record_call(
            &conn,
            "resumed",
            Some("crag"),
            "Bash",
            Some("git commit"),
            None,
        )
        .unwrap();
        link(&conn, "resumed", "started");
        let calls = calls_of(&conn, "crag", "resumed").unwrap();
        let subjects: Vec<_> = calls.iter().map(|c| c.subject.as_deref()).collect();
        assert_eq!(subjects, vec![Some("cargo test"), Some("git commit")]);
        assert_eq!(
            previous_session(&conn, "crag", "resumed")
                .unwrap()
                .as_deref(),
            Some("earlier"),
            "the other id of the same conversation is not its previous session"
        );
    }

    #[test]
    fn a_touched_path_with_no_project_is_not_stored() {
        let db = ledger("touch-unowned");
        let conn = Connection::open(&db).unwrap();
        let touch = Touch {
            session_id: "s".into(),
            call: None,
            touched: vec![
                Touched {
                    project: Some("crag".into()),
                    path: "src/a.rs".into(),
                    tool: "Edit".into(),
                },
                Touched {
                    project: None,
                    path: "C:/tmp/x".into(),
                    tool: "Edit".into(),
                },
            ],
        };
        record_touch(&conn, &touch).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM working_set", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn answering_reads_the_previous_session_never_the_current_one() {
        let db = ledger("previous");
        let conn = Connection::open(&db).unwrap();
        // The previous session committed without tests.
        record_call(
            &conn,
            "s1",
            Some("crag"),
            "Bash",
            Some("git commit -m x"),
            None,
        )
        .unwrap();
        // The current one has, so far, done it right — and must not be read:
        // it has barely begun, and it is not the session the rule is about.
        record_call(&conn, "s2", Some("crag"), "Bash", Some("cargo test"), None).unwrap();
        record_call(
            &conn,
            "s2",
            Some("crag"),
            "Bash",
            Some("git commit -m y"),
            None,
        )
        .unwrap();
        // Another project's session is not this project's previous session.
        record_call(&conn, "s3", Some("other"), "Bash", Some("ls"), None).unwrap();

        let got = answer(&conn, "crag", "s2", &spec_tests_before_commit());
        assert_eq!(got.receipt, receipt_for("s1", 1));
        let reply = got.reply.unwrap();
        assert!(
            reply.starts_with("violated\nran `git commit -m x` at "),
            "{reply}"
        );
    }

    #[test]
    fn with_no_previous_session_there_is_nothing_to_read() {
        let db = ledger("none");
        let conn = Connection::open(&db).unwrap();
        record_call(&conn, "s1", Some("crag"), "Bash", Some("git commit"), None).unwrap();
        let got = answer(&conn, "crag", "s1", &spec_tests_before_commit());
        assert_eq!(got.outcome, crate::reply::Outcome::Unreachable);
        assert_eq!(got.reason, "no previous session recorded for this project");
    }

    fn session_check(db: &std::path::Path, project: &str) -> i64 {
        let conn = Connection::open(db).unwrap();
        let note = save_note(
            &conn,
            "tests before commits",
            Some(project),
            "decision",
            None,
            None,
        )
        .unwrap();
        crate::attach(
            &conn,
            note,
            &CheckDraft {
                claim: "cargo test runs before every git commit".into(),
                kind: Kind::Session,
                spec: spec_tests_before_commit(),
                label: None,
                reads: Vec::new(),
            },
            &|_| None,
            None,
        )
        .unwrap()
    }

    fn answer_about(db: &std::path::Path, about: About<'_>) -> Vec<Answered> {
        let store = Store::open_readonly(db).unwrap();
        let write = std::sync::Mutex::new(Connection::open(db).unwrap());
        answer_due(
            &store,
            &write,
            "dev",
            about,
            &["crag"],
            &crate::store::record::Session::default(),
        )
        .unwrap()
    }

    fn answer_now(db: &std::path::Path, current: &str) -> Vec<Answered> {
        answer_about(db, About::Previous { current })
    }

    #[test]
    fn a_session_answered_at_its_own_end_is_delivered_once_by_the_next_start() {
        // SessionEnd records the verdict the moment the log is complete; the
        // next start reports it without recording a second result, and a
        // start after that has nothing left to say.
        let db = ledger("ended");
        session_check(&db, "crag");
        let conn = Connection::open(&db).unwrap();
        record_call(
            &conn,
            "s1",
            Some("crag"),
            "Bash",
            Some("git commit -m x"),
            None,
        )
        .unwrap();
        drop(conn);

        let at_end = answer_about(&db, About::Ended { id: "s1" });
        assert_eq!(at_end.len(), 1);
        assert_eq!(at_end[0].verdict, Verdict::Violated);
        assert!(at_end[0].recorded.is_some(), "the end records");

        // Ending twice (a resume that ends again) records nothing more.
        assert!(answer_about(&db, About::Ended { id: "s1" }).is_empty());

        let at_start = answer_now(&db, "s2");
        assert_eq!(at_start.len(), 1, "the start reports what the end recorded");
        assert_eq!(at_start[0].verdict, Verdict::Violated);
        assert!(at_start[0].recorded.is_none(), "without recording it again");
        assert!(answer_now(&db, "s2").is_empty(), "and only once");

        let conn = Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "one result per closed session, whoever asked");
        let delivered: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM check_results WHERE delivered_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(delivered, 1);
    }

    #[test]
    fn a_session_check_is_derived_a_fixed_surface_and_no_declared_reads() {
        let db = ledger("author");
        let id = session_check(&db, "crag");
        let conn = Connection::open(&db).unwrap();
        let (reads, fp): (String, String) = conn
            .query_row(
                "SELECT reads_json, substrate_fp FROM checks WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(reads, "[]", "nothing declared is stored");
        assert_eq!(fp, SURFACE);
        let store = Store::open_readonly(&db).unwrap();
        let check = store
            .live_checks()
            .unwrap()
            .into_iter()
            .find(|c| c.id == id)
            .unwrap();
        assert_eq!(check.reads(), vec![SURFACE.to_string()], "derived");
    }

    #[test]
    fn a_malformed_session_check_is_refused_at_attach() {
        let db = ledger("refused");
        let conn = Connection::open(&db).unwrap();
        let note = save_note(&conn, "a rule", Some("crag"), "decision", None, None).unwrap();
        let err = crate::attach(
            &conn,
            note,
            &CheckDraft {
                claim: "never force-push".into(),
                kind: Kind::Session,
                spec: Spec(json!({"rule": "never", "call": {"tool": "("}})),
                label: None,
                reads: Vec::new(),
            },
            &|_| None,
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("session spec"), "{err}");
    }

    #[test]
    fn a_session_already_answered_for_a_check_is_not_recorded_again() {
        let db = ledger("once");
        session_check(&db, "crag");
        let conn = Connection::open(&db).unwrap();
        record_call(
            &conn,
            "s1",
            Some("crag"),
            "Bash",
            Some("git commit -m x"),
            None,
        )
        .unwrap();
        drop(conn);

        let first = answer_now(&db, "s2");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].verdict, Verdict::Violated);
        assert!(
            first[0].reason.starts_with("ran `git commit -m x` at "),
            "{}",
            first[0].reason
        );

        // The same session starting again — a resume, a second hook — asks
        // about the same closed session. Nothing new to say.
        assert!(answer_now(&db, "s2").is_empty());
        // A later session is still about s1 if s2 recorded nothing.
        assert!(answer_now(&db, "s3").is_empty());

        // Once s2 leaves a log, the next start is about s2.
        let conn = Connection::open(&db).unwrap();
        record_call(&conn, "s2", Some("crag"), "Bash", Some("cargo test"), None).unwrap();
        record_call(
            &conn,
            "s2",
            Some("crag"),
            "Bash",
            Some("git commit -m y"),
            None,
        )
        .unwrap();
        drop(conn);
        let next = answer_now(&db, "s3");
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].verdict, Verdict::Holds);

        let n: i64 = Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2, "one result per session evaluated");
    }

    #[test]
    fn a_session_answered_while_still_running_is_answered_again_once_it_grew() {
        // Two agents in one repository: the most recent other session may
        // not be over. What it did after the first answer is still its own.
        let db = ledger("running");
        session_check(&db, "crag");
        let conn = Connection::open(&db).unwrap();
        record_call(&conn, "s1", Some("crag"), "Bash", Some("cargo test"), None).unwrap();
        record_call(
            &conn,
            "s1",
            Some("crag"),
            "Bash",
            Some("git commit -m a"),
            None,
        )
        .unwrap();
        drop(conn);
        assert_eq!(answer_now(&db, "s2")[0].verdict, Verdict::Holds);

        let conn = Connection::open(&db).unwrap();
        record_call(
            &conn,
            "s1",
            Some("crag"),
            "Bash",
            Some("git commit -m b"),
            None,
        )
        .unwrap();
        drop(conn);
        let again = answer_now(&db, "s2");
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].verdict, Verdict::Violated);
    }

    #[test]
    fn a_project_not_being_stood_in_is_not_answered() {
        let db = ledger("scope");
        session_check(&db, "leyoda");
        let conn = Connection::open(&db).unwrap();
        record_call(
            &conn,
            "s1",
            Some("leyoda"),
            "Bash",
            Some("git commit"),
            None,
        )
        .unwrap();
        drop(conn);
        assert!(answer_now(&db, "s2").is_empty());
    }
}
