//! Reading the ledger.
//!
//! Every query here runs on a read-only connection. Writes go through the
//! connection the caller owns (the daemon's single writer, or a CLI's own),
//! which keeps the single-writer discipline visible at each call site.

pub mod ask;
pub mod record;
pub mod schema;

use crate::identity::author::derive_reads;
use crate::reply::{Outcome, PreviousResult, State};
use crate::spec::{Kind, Spec};
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};

/// One question in the ledger.
#[derive(Debug, Clone)]
pub struct Check {
    pub id: i64,
    /// The source this check belongs to — a note or an instruction file.
    pub source_id: i64,
    pub label: String,
    pub asks: String,
    pub proposition_fp: String,
    pub kind: Kind,
    pub spec: Spec,
    pub retired_at: Option<String>,
    /// The git-trigger index key: what the check reads, fingerprinted at
    /// admission from its kind, its spec and its note's project (a file read
    /// as `file:<repo anchor>:<relative path>`). Derived, never supplied by
    /// the agent, and never shown to it.
    pub substrate_fp: Option<String>,
    /// `checks.reads_json` as stored: what a `judged` check's answer depends
    /// on, declared by the agent who wrote it. Empty for every kind crag
    /// reads, whose surface comes from its spec — read it through
    /// [`Check::reads`], never directly.
    pub declared_reads: Vec<String>,
    /// `"trusted"` once a reading crag took held — at birth, at the commit
    /// its line was written in, or since — or from birth for a prohibition
    /// ([`crate::store::record::raise_trust_if_held`]). `"unproven"`
    /// otherwise.
    pub trust: String,
    /// How much of its statement the check reads, as its verdict said:
    /// `full`, `partial` or `existence`. `None` for a check born before
    /// verdicts said it, and for one never placed on a statement.
    pub covers: Option<String>,
    /// With `covers = partial`: what the check does not read of its
    /// statement.
    pub gap: Option<String>,
}

impl Check {
    pub fn is_retired(&self) -> bool {
        self.retired_at.is_some()
    }

    /// What the answer depends on. For a kind crag reads, derived from the
    /// spec ([`derive_reads`]) — `reads[0]` is the repository or project
    /// reference for a repo-level check, the tail its narrowing. For `judged`,
    /// what the agent declared when it wrote the check.
    pub fn reads(&self) -> Vec<String> {
        match self.kind {
            Kind::Path
            | Kind::FileContains
            | Kind::ConfigKey
            | Kind::GitHistory
            | Kind::Port
            | Kind::Http
            | Kind::Session => derive_reads(self.kind, &self.spec).unwrap_or_default(),
            Kind::Judged => self.declared_reads.clone(),
        }
    }

    /// What the agent runs to answer this check: the spec's `command`, for a
    /// `judged` check that names one. `None` for every kind crag reads.
    pub fn command(&self) -> Option<&str> {
        (self.kind == Kind::Judged)
            .then(|| self.spec.non_empty("command"))
            .flatten()
    }
}

/// One check's history on one device. A check has at most one lane per
/// device (`UNIQUE(check_id, device_id)`), so every answer this device gives
/// it is compared against the answer before it, in one sequence.
#[derive(Debug, Clone)]
pub struct Lane {
    pub id: i64,
    pub check_id: i64,
    pub device_id: String,
}

/// How many readings [`Store::non_holding_run`] walks back at most.
const RUN_WALK: i64 = 1000;

/// A stretch of readings that did not hold, ending at the latest one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// `ran_at` of the oldest reading of the stretch.
    pub since: String,
    /// `ran_at` of the newest reading before it that held, if any did.
    pub last_held: Option<String>,
}

/// One check as a delivery of its source finds it.
#[derive(Debug, Clone)]
pub struct Delivery {
    pub check: Check,
    /// The lane the check's standing is shown from: this device's lane, else
    /// the lowest-id lane it has on any device. `None` when it has never been
    /// asked.
    pub shown_lane: Option<i64>,
    /// `shown_lane`'s latest result.
    pub latest: Option<Latest>,
}

impl Delivery {
    /// The word crag shows for this check ([`crate::verdict::word`]), from
    /// its latest reading in the lane it is shown from and its trust.
    pub fn word(&self) -> crate::verdict::Verdict {
        let latest = self.latest.as_ref().map(|l| PreviousResult {
            outcome: l.outcome,
            reply: l.reply.clone(),
            holds: l.holds,
        });
        crate::verdict::word(
            !self.check.kind.is_readable(),
            self.check.trust == record::TRUSTED,
            crate::verdict::verdict(
                self.check.kind,
                &self.check.spec,
                latest.as_ref(),
                self.latest.as_ref().and_then(|l| l.state),
            ),
        )
    }
}

/// The latest result in one lane, as delivered beside its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    pub outcome: Outcome,
    /// How it compares with the reading before it; `None` when the stored
    /// word no longer parses.
    pub state: Option<State>,
    pub reply: Option<String>,
    /// The agent's stated conclusion, for an answer that carried one.
    pub holds: Option<bool>,
    pub ran_at: String,
    /// What was read and what came back, in one line
    /// ([`crate::reply::CheckResult::gist`]); `None` for an answer the agent
    /// gave and for a row whose outcome no longer parses.
    pub found: Option<String>,
    /// The reader's reason, as its receipt kept it; `None` when empty.
    pub reason: Option<String>,
    /// The line of the first match, for a reading that kept locations.
    pub line: Option<usize>,
    /// Where the target went, for a failing file reading that looked
    /// ([`crate::read::whereabouts`]).
    pub whereabouts: Option<crate::read::whereabouts::Whereabouts>,
}

impl Latest {
    /// This reading as [`crate::verdict::observed`] reads it, with the
    /// commit a stale claim stopped holding across when one is known.
    pub fn reading<'a>(&'a self, cause: Option<(&'a str, &'a str)>) -> crate::verdict::Reading<'a> {
        crate::verdict::Reading {
            outcome: Some(self.outcome),
            reply: self.reply.as_deref(),
            reason: self.reason.as_deref(),
            line: self.line,
            at: Some(&self.ran_at),
            whereabouts: self.whereabouts.as_ref(),
            cause,
        }
    }
}

/// What was seen of `check` in `latest`, in one sentence
/// ([`crate::verdict::observed`]); `Never answered.` / `Not read yet.` with
/// no reading.
pub fn observed_of(check: &Check, latest: Option<&Latest>, cause: Option<(&str, &str)>) -> String {
    let reading = latest.map(|l| l.reading(cause)).unwrap_or_default();
    crate::verdict::observed(check.kind, &check.spec, &reading)
}

/// The first line a stored `locations_json` names.
fn first_line(locations_json: Option<&str>) -> Option<usize> {
    let v: serde_json::Value = serde_json::from_str(locations_json?).ok()?;
    v.as_array()?
        .first()?
        .get("line")?
        .as_u64()
        .map(|l| l as usize)
}

/// One past reading of a check, as `recall(check_id)` lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RecentReading {
    pub at: String,
    /// The device whose lane the reading is in.
    pub lane: String,
    /// `measured` (crag read it) or `reported` (the agent answered).
    pub grade: String,
    pub outcome: String,
    pub found: Option<String>,
}

/// The `checks` columns a [`Check`] is read from, in [`CheckRow::read`]'s order.
const CHECK_COLUMNS: &str = "id, insight_id, label, asks, proposition_fp, kind, spec_json, \
     retired_at, substrate_fp, reads_json, trust, covers, gap";

/// [`CHECK_COLUMNS`] qualified by the alias `c`.
const CHECK_COLUMNS_OF_C: &str = "c.id, c.insight_id, c.label, c.asks, c.proposition_fp, \
     c.kind, c.spec_json, c.retired_at, c.substrate_fp, c.reads_json, c.trust, c.covers, c.gap";

/// The kind of check `check_id`, retired or not. `None` when there is no
/// such check or its kind no longer parses.
pub fn kind_of(conn: &Connection, check_id: i64) -> Option<Kind> {
    conn.query_row("SELECT kind FROM checks WHERE id = ?1", [check_id], |r| {
        r.get::<_, String>(0)
    })
    .ok()
    .and_then(|k| Kind::parse(&k))
}

/// The latest recorded result in one lane — what the next answer is
/// compared against. Results are sequenced PER LANE, so "latest" is the
/// highest `seq` in that lane and never a global ordering. `None` for a lane
/// with no result, or whose latest outcome no longer parses.
///
/// Takes any connection: the writer reads it inside the step that appends
/// the next result.
pub fn latest_result(conn: &Connection, lane_id: i64) -> Result<Option<PreviousResult>> {
    let mut stmt = conn.prepare_cached(
        "SELECT outcome, reply, holds FROM check_results
          WHERE check_lane_id = ?1 ORDER BY seq DESC LIMIT 1",
    )?;
    let mut rows = stmt.query([lane_id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let outcome: String = row.get(0)?;
    let Some(outcome) = Outcome::parse(&outcome) else {
        return Ok(None);
    };
    Ok(Some(PreviousResult {
        outcome,
        reply: row.get(1)?,
        holds: row.get(2)?,
    }))
}

/// [`Store::delivery`]'s one statement: `?1` the source, `?2` the device.
fn delivery_sql() -> String {
    checks_with_latest("", "", "c.insight_id = ?1 AND c.retired_at IS NULL", "c.id")
}

/// Checks with the lane each is shown from — device `?2`'s lane, else its
/// lowest-id lane anywhere — and that lane's latest result, in the columns
/// [`delivery_row`] reads, then `columns`. `joins` adds tables after the
/// lane and result.
fn checks_with_latest(columns: &str, joins: &str, predicate: &str, order: &str) -> String {
    format!(
        "SELECT {CHECK_COLUMNS_OF_C},
                l.id, r.state, r.reply, r.ran_at, r.outcome, r.receipt_json, r.holds,
                r.whereabouts, r.locations_json{columns}
           FROM checks c
           LEFT JOIN check_lanes l
             ON l.id = COALESCE(
                  (SELECT MIN(id) FROM check_lanes
                    WHERE check_id = c.id AND device_id = ?2),
                  (SELECT MIN(id) FROM check_lanes WHERE check_id = c.id))
           LEFT JOIN check_results r
             ON r.check_lane_id = l.id
            AND r.seq = (SELECT MAX(seq) FROM check_results WHERE check_lane_id = l.id)
           {joins}
          WHERE {predicate}
          ORDER BY {order}"
    )
}

/// One row of [`checks_with_latest`] as a [`Delivery`]; `None` for a check
/// whose kind or spec no longer parses — skipped, not guessed at.
fn delivery_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Delivery>> {
    let Some(check) = CheckRow::read(r, 0)?.parse() else {
        return Ok(None);
    };
    let shown_lane: Option<i64> = r.get(CheckRow::WIDTH)?;
    let state: Option<String> = r.get(CheckRow::WIDTH + 1)?;
    let reply: Option<String> = r.get(CheckRow::WIDTH + 2)?;
    let ran_at: Option<String> = r.get(CheckRow::WIDTH + 3)?;
    let outcome: Option<String> = r.get(CheckRow::WIDTH + 4)?;
    let receipt: Option<String> = r.get(CheckRow::WIDTH + 5)?;
    let holds: Option<bool> = r.get(CheckRow::WIDTH + 6)?;
    let whereabouts: Option<String> = r.get(CheckRow::WIDTH + 7)?;
    let locations: Option<String> = r.get(CheckRow::WIDTH + 8)?;
    let reason = receipt
        .as_deref()
        .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
        .and_then(|v| v["reason"].as_str().map(str::to_string))
        .filter(|r| !r.is_empty());
    // A row whose outcome no longer parses is shown as no reading rather
    // than guessed at.
    let latest = match (outcome.as_deref().and_then(Outcome::parse), ran_at) {
        (Some(parsed), Some(ran_at)) => Some(Latest {
            outcome: parsed,
            state: state.as_deref().and_then(State::parse),
            found: stored_gist(&check, outcome.as_deref(), &reply, receipt.as_deref()),
            reply,
            holds,
            ran_at,
            reason,
            line: first_line(locations.as_deref()),
            whereabouts: whereabouts
                .as_deref()
                .and_then(crate::read::whereabouts::Whereabouts::parse),
        }),
        _ => None,
    };
    Ok(Some(Delivery {
        check,
        shown_lane,
        latest,
    }))
}

/// How many columns [`delivery_row`] reads.
const DELIVERY_WIDTH: usize = CheckRow::WIDTH + 9;

/// A check a session start may list to prove or kill ([`Store::sweep`]).
#[derive(Debug, Clone)]
pub struct Swept {
    pub delivery: Delivery,
    /// When a session start last listed it; `None` when none has.
    pub shown_at: Option<String>,
}

/// [`crate::reply::CheckResult::gist`] of a stored reading of `check`: its
/// outcome, its reply, and the `read` and `reason` its receipt recorded.
/// `None` for a kind the agent answers, or an outcome that no longer parses.
fn stored_gist(
    check: &Check,
    outcome: Option<&str>,
    reply: &Option<String>,
    receipt_json: Option<&str>,
) -> Option<String> {
    if !check.kind.is_readable() {
        return None;
    }
    let outcome = Outcome::parse(outcome?)?;
    let receipt: serde_json::Value = receipt_json
        .and_then(|r| serde_json::from_str(r).ok())
        .unwrap_or_default();
    let field = |k: &str| receipt[k].as_str().unwrap_or_default().to_string();
    let result = crate::reply::CheckResult {
        outcome,
        reply: reply.clone(),
        receipt: field("read"),
        reason: field("reason"),
        duration_ms: 0,
        error: None,
        locations: None,
        holds: None,
        malformed: false,
        whereabouts: None,
    };
    Some(result.gist(check.kind, &check.spec))
}

/// One `checks` row as stored, before its kind and spec are parsed.
struct CheckRow {
    id: i64,
    source_id: i64,
    label: String,
    asks: String,
    proposition_fp: String,
    kind: String,
    spec_json: String,
    retired_at: Option<String>,
    substrate_fp: Option<String>,
    reads_json: String,
    trust: String,
    covers: Option<String>,
    gap: Option<String>,
}

impl CheckRow {
    /// How many columns [`CHECK_COLUMNS`] spans.
    const WIDTH: usize = 13;

    fn read(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(at)?,
            source_id: r.get(at + 1)?,
            label: r.get(at + 2)?,
            asks: r.get(at + 3)?,
            proposition_fp: r.get(at + 4)?,
            kind: r.get(at + 5)?,
            spec_json: r.get(at + 6)?,
            retired_at: r.get(at + 7)?,
            substrate_fp: r.get(at + 8)?,
            reads_json: r.get(at + 9)?,
            trust: r.get(at + 10)?,
            covers: r.get(at + 11)?,
            gap: r.get(at + 12)?,
        })
    }

    /// The check, or `None` for a row whose kind or spec no longer parses —
    /// SKIPPED, not guessed at. Inventing a shape for it would put a
    /// fabricated question into the loop, which is worse than one fewer
    /// question.
    fn parse(self) -> Option<Check> {
        let kind = Kind::parse(&self.kind)?;
        let spec = Spec::parse(&self.spec_json).ok()?;
        Some(Check {
            id: self.id,
            source_id: self.source_id,
            label: self.label,
            asks: self.asks,
            proposition_fp: self.proposition_fp,
            kind,
            spec,
            retired_at: self.retired_at,
            substrate_fp: self.substrate_fp,
            declared_reads: serde_json::from_str(&self.reads_json).unwrap_or_default(),
            trust: self.trust,
            covers: self.covers,
            gap: self.gap,
        })
    }
}

pub struct Store {
    conn: Connection,
    path: PathBuf,
}

impl Store {
    /// Open the ledger read-only.
    pub fn open_readonly(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .with_context(|| format!("opening ledger at {}", path.display()))?;
        Ok(Self { conn, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The read-only handle, for callers that need to run a query this type
    /// does not wrap. Read-only by construction — a caller that needs to write
    /// must open its own connection, which is what keeps the single-writer
    /// discipline visible at every call site rather than assumed.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Every check that has not been retired. A retired check is never offered
    /// again, but every result it ever recorded stays exactly where it is —
    /// retiring is not a delete.
    pub fn live_checks(&self) -> Result<Vec<Check>> {
        self.checks_where("retired_at IS NULL", [])
    }

    /// The live checks of ONE source — what gets asked when that source is
    /// delivered. One indexed query (`idx_checks_live`), never a filter over
    /// every live check in the ledger.
    pub fn live_checks_for(&self, source_id: i64) -> Result<Vec<Check>> {
        self.checks_where("insight_id = ?1 AND retired_at IS NULL", [source_id])
    }

    /// The retired checks of ONE source — the questions someone said to stop
    /// asking, which an extraction must not admit again.
    pub fn retired_checks_for(&self, source_id: i64) -> Result<Vec<Check>> {
        self.checks_where("insight_id = ?1 AND retired_at IS NOT NULL", [source_id])
    }

    fn checks_where(&self, predicate: &str, params: impl rusqlite::Params) -> Result<Vec<Check>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {CHECK_COLUMNS}
               FROM checks
              WHERE {predicate}
              ORDER BY id"
        ))?;
        let rows = stmt.query_map(params, |r| CheckRow::read(r, 0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Some(check) = row?.parse() {
                out.push(check);
            }
        }
        Ok(out)
    }

    /// Everything one delivery of a source reads, in ONE query: each live
    /// check and the lane it is shown from — this device's lane, else its
    /// lowest-id lane anywhere — with that lane's latest result.
    ///
    /// The lane is found through the `UNIQUE(check_id, device_id)` index and
    /// the latest result through `idx_check_results_lane`, so the cost is one
    /// statement per delivered source however many checks it carries.
    pub fn delivery(&self, source_id: i64, device: &str) -> Result<Vec<Delivery>> {
        let mut stmt = self.conn.prepare(&delivery_sql())?;
        let rows = stmt.query_map(rusqlite::params![source_id, device], delivery_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.extend(row?);
        }
        Ok(out)
    }

    /// Every check of `projects` that needs proving or killing, oldest
    /// first, in ONE statement: the live checks on active, current ledger
    /// notes of those projects that crag reads and never saw hold (`trust =
    /// unproven`), and those only the agent answers that have no answer —
    /// a judged check by its answer alone, never by its trust column.
    /// Each carries its latest reading from its lowest-id lane, and when a
    /// session start last listed it.
    pub fn sweep(&self, projects: &[&str]) -> Result<Vec<Swept>> {
        if projects.is_empty() {
            return Ok(Vec::new());
        }
        let marks: Vec<String> = (0..projects.len()).map(|n| format!("?{}", n + 3)).collect();
        let sql = checks_with_latest(
            ", s.shown_at",
            "JOIN insights i ON i.id = c.insight_id
             LEFT JOIN sweep_shown s ON s.check_id = c.id",
            &format!(
                "c.retired_at IS NULL
                 AND i.origin = 'ledger' AND i.status = 'active' AND i.superseded_by IS NULL
                 AND i.project IN ({})
                 AND (c.trust = ?1 OR r.id IS NULL)",
                marks.join(",")
            ),
            "c.created_at, c.id",
        );
        let mut args: Vec<rusqlite::types::Value> = vec![
            record::UNPROVEN.to_string().into(),
            // No device: every check is shown from its lowest-id lane.
            String::new().into(),
        ];
        args.extend(projects.iter().map(|p| p.to_string().into()));
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            let shown_at: Option<String> = r.get(DELIVERY_WIDTH)?;
            Ok(delivery_row(r)?.map(|delivery| Swept { delivery, shown_at }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let Some(swept) = row? else {
                continue;
            };
            let d = &swept.delivery;
            // Kept together so a kind that joins either side moves with them.
            let needs = match d.check.kind {
                crate::Kind::Judged => d.latest.is_none(),
                _ => d.check.trust == record::UNPROVEN,
            };
            if needs {
                out.push(swept);
            }
        }
        Ok(out)
    }

    /// Every lane bound to a check.
    pub fn lanes_for(&self, check_id: i64) -> Result<Vec<Lane>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, check_id, device_id
               FROM check_lanes WHERE check_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([check_id], |r| {
            Ok(Lane {
                id: r.get(0)?,
                check_id: r.get(1)?,
                device_id: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// [`latest_result`] on this store's connection.
    pub fn latest_result(&self, lane_id: i64) -> Result<Option<PreviousResult>> {
        latest_result(&self.conn, lane_id)
    }

    /// The newest result for a check across every lane this device holds for
    /// it, with the drift state recorded beside it. `None` when this device
    /// has never asked. Ordered by when the answer was obtained, because
    /// `seq` is only comparable within one lane.
    pub fn latest_on_device(
        &self,
        check_id: i64,
        device: &str,
    ) -> Result<Option<(PreviousResult, State)>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.outcome, r.reply, r.state, r.holds
               FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
              WHERE l.check_id = ?1 AND l.device_id = ?2
              ORDER BY r.ran_at DESC, r.id DESC LIMIT 1",
        )?;
        let mut rows = stmt.query(rusqlite::params![check_id, device])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let (outcome, reply, state, holds): (String, Option<String>, String, Option<bool>) =
            (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
        let (Some(outcome), Some(state)) = (Outcome::parse(&outcome), State::parse(&state)) else {
            return Ok(None);
        };
        Ok(Some((
            PreviousResult {
                outcome,
                reply,
                holds,
            },
            state,
        )))
    }

    /// When a check was last answered, on any device — for a check only the
    /// agent answers, the answer is the agent's wherever it was given.
    pub fn latest_answer_at(&self, check_id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT MAX(r.ran_at) FROM check_results r
                   JOIN check_lanes l ON l.id = r.check_lane_id
                  WHERE l.check_id = ?1",
                [check_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .unwrap_or(None))
    }

    /// When this device last read the check and the claim held, if it ever
    /// did. Walks readings newest first and stops at the first that holds.
    pub fn last_held_on_device(&self, check: &Check, device: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.outcome, r.reply, r.state, r.ran_at, r.holds
               FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
              WHERE l.check_id = ?1 AND l.device_id = ?2
              ORDER BY r.ran_at DESC, r.id DESC LIMIT 200",
        )?;
        let rows = stmt.query_map(rusqlite::params![check.id, device], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<bool>>(4)?,
            ))
        })?;
        for row in rows {
            let (outcome, reply, state, ran_at, holds) = row?;
            let (Some(outcome), Some(state)) = (Outcome::parse(&outcome), State::parse(&state))
            else {
                continue;
            };
            let reading = PreviousResult {
                outcome,
                reply,
                holds,
            };
            if crate::reply::verdict(check.kind, &check.spec, Some(&reading), Some(state))
                == crate::reply::Verdict::Holds
            {
                return Ok(Some(ran_at));
            }
        }
        Ok(None)
    }

    /// The run of readings that do not hold which the lane's latest reading
    /// ends, or `None` when it holds (or the lane has no reading): where the
    /// run began, and when the claim last held before it.
    ///
    /// Walks readings newest first, each judged by [`crate::reply::verdict`]
    /// against its own drift, and stops at the first that holds. A claim that
    /// never held has `last_held: None` and its run begins at its first
    /// reading. At most [`RUN_WALK`] readings are walked: a longer run is
    /// dated by the oldest one seen.
    pub fn non_holding_run(&self, check: &Check, lane_id: i64) -> Result<Option<Run>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT outcome, reply, state, ran_at, holds FROM check_results
              WHERE check_lane_id = ?1 ORDER BY seq DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(rusqlite::params![lane_id, RUN_WALK], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<bool>>(4)?,
            ))
        })?;
        let mut since: Option<String> = None;
        for row in rows {
            let (outcome, reply, state, ran_at, holds) = row?;
            let Some(outcome) = Outcome::parse(&outcome) else {
                continue;
            };
            let reading = PreviousResult {
                outcome,
                reply,
                holds,
            };
            let verdict = crate::verdict::verdict(
                check.kind,
                &check.spec,
                Some(&reading),
                State::parse(&state),
            );
            if verdict == crate::verdict::Verdict::Holds {
                return Ok(since.map(|since| Run {
                    since,
                    last_held: Some(ran_at),
                }));
            }
            since = Some(ran_at);
        }
        Ok(since.map(|since| Run {
            since,
            last_held: None,
        }))
    }

    /// The whereabouts the latest reading of `check_id` on any device kept,
    /// when it kept any: what a failing reading at the same HEAD reuses
    /// instead of searching again.
    pub fn last_whereabouts(&self, check_id: i64) -> Option<crate::read::whereabouts::Whereabouts> {
        self.conn
            .query_row(
                "SELECT r.whereabouts FROM check_results r
                   JOIN check_lanes l ON l.id = r.check_lane_id
                  WHERE l.check_id = ?1
                  ORDER BY r.id DESC LIMIT 1",
                [check_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .ok()
            .flatten()
            .as_deref()
            .and_then(crate::read::whereabouts::Whereabouts::parse)
    }

    /// The last `n` readings of a check on every device, newest first.
    pub fn recent_readings(&self, check: &Check, n: usize) -> Result<Vec<RecentReading>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.ran_at, l.device_id, r.grade, r.outcome, r.reply, r.receipt_json
               FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
              WHERE l.check_id = ?1
              ORDER BY r.ran_at DESC, r.id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(rusqlite::params![check.id, n as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (at, lane, grade, outcome, reply, receipt) = row?;
            let found = stored_gist(check, Some(&outcome), &reply, receipt.as_deref());
            out.push(RecentReading {
                at,
                lane,
                grade,
                outcome,
                found,
            });
        }
        Ok(out)
    }

    /// When crag first saw the check hold: the oldest reading crag took
    /// itself that gives the verdict `holds`. `None` for a check trusted
    /// from birth (a prohibition, a judged question) or never seen to hold.
    pub fn trusted_since(&self, check: &Check) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.outcome, r.reply, r.state, r.ran_at, r.holds
               FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
              WHERE l.check_id = ?1 AND r.grade = 'measured'
              ORDER BY r.ran_at, r.id LIMIT 1000",
        )?;
        let rows = stmt.query_map([check.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<bool>>(4)?,
            ))
        })?;
        for row in rows {
            let (outcome, reply, state, ran_at, holds) = row?;
            let Some(outcome) = Outcome::parse(&outcome) else {
                continue;
            };
            let reading = PreviousResult {
                outcome,
                reply,
                holds,
            };
            let verdict = crate::verdict::verdict(
                check.kind,
                &check.spec,
                Some(&reading),
                State::parse(&state),
            );
            if verdict == crate::verdict::Verdict::Holds {
                return Ok(Some(ran_at));
            }
        }
        Ok(None)
    }

    /// Count of every result ever recorded in a lane.
    pub fn result_count(&self, lane_id: i64) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM check_results WHERE check_lane_id = ?1",
            [lane_id],
            |r| r.get(0),
        )?)
    }

    /// Every project slug the ledger has seen.
    pub fn projects(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT project FROM insights WHERE project IS NOT NULL AND project != ''
             UNION
             SELECT DISTINCT project FROM session_meta WHERE project IS NOT NULL AND project != ''",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

/// The most recently seen working directories for a project, newest first.
/// These are candidates, not answers: each still has to be a directory on
/// this device before it counts as a root.
fn recent_cwds(conn: &Connection, project: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT cwd FROM session_meta
          WHERE project = ?1 AND cwd IS NOT NULL AND cwd != ''
          ORDER BY last_seen_at DESC LIMIT 8",
    ) else {
        return Vec::new();
    };
    stmt.query_map([project], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(std::result::Result::ok).collect())
        .unwrap_or_default()
}

/// Where one checkout last looked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watermark {
    pub commit: String,
    pub at: String,
    pub repo_path: Option<String>,
}

impl Store {
    /// The last-recorded watermark for a lane, or `None` if this checkout has
    /// never been reconciled — the ordinary shape of a first-ever session start.
    ///
    /// KEYED BY LANE, NEVER BY PROJECT OR PATH. Two worktrees of one project
    /// are different vantages that can be checked out at different revisions
    /// entirely, so "since when" is inherently a fact about ONE checkout. A
    /// renamed directory keeps its watermark, exactly as it keeps its lane.
    /// Record where this checkout has now been looked at, so the same commit
    /// range is never reported twice.
    ///
    /// Takes its OWN connection rather than the read-only one this type holds,
    /// which keeps every write in crag visible at its call site instead of
    /// hidden behind a reader. Idempotent: one row per lane, replaced.
    ///
    /// Advancing is the half of the trigger that makes it a trigger. Without
    /// it, "what moved since we last looked" is answered against a watermark
    /// that never moves, so every session re-reports the same files forever
    /// and the report stops meaning anything.
    pub fn set_watermark(
        conn: &Connection,
        lane_id: &str,
        repo_path: &Path,
        commit: &str,
    ) -> Result<()> {
        if lane_id.is_empty() || commit.is_empty() {
            return Ok(());
        }
        conn.execute(
            "INSERT INTO git_watermarks (lane_id, repo_path, commit_sha, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(lane_id) DO UPDATE SET
                 repo_path  = excluded.repo_path,
                 commit_sha = excluded.commit_sha,
                 updated_at = excluded.updated_at",
            rusqlite::params![
                lane_id,
                crate::paths::slash(repo_path),
                commit,
                crate::store::record::utcnow_iso(),
            ],
        )?;
        Ok(())
    }

    pub fn watermark(&self, lane_id: &str) -> Result<Option<Watermark>> {
        if lane_id.is_empty() {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare(
            "SELECT commit_sha, updated_at, repo_path FROM git_watermarks WHERE lane_id = ?1",
        )?;
        let mut rows = stmt.query([lane_id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(Watermark {
            commit: row.get(0)?,
            at: row.get(1)?,
            repo_path: row.get(2)?,
        }))
    }
}

/// Map a stored cwd string to a real directory on THIS filesystem, or `None`.
///
/// The device check is the whole point: a path that does not resolve here means
/// `unreachable`, and a check bound to it must stay silent rather than report an
/// absence it has no standing to report.
pub fn normalize_root(raw: &str) -> Option<PathBuf> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let p = PathBuf::from(msys_to_native(s));
    p.is_dir().then_some(p)
}

/// git-bash writes `/d/playground/crag` for `D:/playground/crag`. A cwd
/// recorded from a bash session has to resolve on the same machine's native
/// filesystem, so the rewrite happens here rather than at every call site.
#[cfg(windows)]
fn msys_to_native(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
        format!("{}:/{}", (b[1] as char).to_ascii_uppercase(), &s[3..])
    } else {
        s.to_string()
    }
}

#[cfg(not(windows))]
fn msys_to_native(s: &str) -> String {
    s.to_string()
}

/// Resolves a project slug to a directory on this device.
///
/// Precedence: an explicit device-local override file, then the most recent
/// working directory the engine actually saw for that project. Both are
/// device-local by construction — a root is never stored in the shared ledger,
/// because "where this project lives" is true of one machine and nowhere else.
#[derive(Clone)]
pub struct DeviceRoots {
    overrides: std::collections::HashMap<String, String>,
}

impl DeviceRoots {
    /// Load `[roots]` from the override TOML, if there is one. A missing or
    /// malformed file is not an error — it means no overrides, and resolution
    /// falls through to observed working directories.
    pub fn load(override_file: Option<&Path>) -> Self {
        let mut overrides = std::collections::HashMap::new();
        if let Some(text) = override_file.and_then(|p| std::fs::read_to_string(p).ok()) {
            // Deliberately a 12-line scanner rather than a TOML dependency:
            // the shape is `slug = "path"` under a `[roots]` header and nothing
            // else is read from this file, ever.
            let mut in_roots = false;
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    in_roots = line == "[roots]";
                    continue;
                }
                if !in_roots || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    let k = k.trim().trim_matches(['"', '\'']);
                    let v = v.trim().trim_matches(['"', '\'']);
                    if !k.is_empty() && !v.is_empty() {
                        overrides.insert(k.to_string(), v.to_string());
                    }
                }
            }
        }
        Self { overrides }
    }

    pub fn resolve(&self, store: &Store, project: &str) -> Option<PathBuf> {
        self.resolve_on(store.conn(), project)
    }

    /// [`DeviceRoots::resolve`] over any connection to the ledger, for a
    /// caller holding no [`Store`] (a migration).
    pub fn resolve_on(&self, conn: &Connection, project: &str) -> Option<PathBuf> {
        let project = project.trim();
        if project.is_empty() {
            return None;
        }
        if let Some(root) = self.overrides.get(project).and_then(|r| normalize_root(r)) {
            return Some(root);
        }
        recent_cwds(conn, project)
            .iter()
            .find_map(|c| normalize_root(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ledger of its own per test. Tests run in parallel THREADS of one
    /// process, so a shared directory keyed only on the pid has every test
    /// wiping every other test's ledger out from under it.
    fn ledger(tag: &str) -> (std::path::PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("crag-watermark-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = Connection::open(&db).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        (db, conn)
    }

    /// A check row on `source`, live unless retired.
    fn insert_check(conn: &Connection, source: i64, label: &str, retired: bool) -> i64 {
        conn.execute(
            "INSERT INTO checks (insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, retired_at, created_at, updated_at)
             VALUES (?1, ?2, ?2, ?2, 'path', '{\"path\":\"a\"}', '[]', ?3, 't', 't')",
            rusqlite::params![source, label, retired.then_some("t")],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn kind_of_reads_a_checks_kind_live_or_retired_and_nothing_for_no_check() {
        let (_db, write) = ledger("kind-of");
        let live = insert_check(&write, 1, "live", false);
        let retired = insert_check(&write, 1, "retired", true);
        assert_eq!(kind_of(&write, live), Some(Kind::Path));
        assert_eq!(kind_of(&write, retired), Some(Kind::Path));
        assert_eq!(kind_of(&write, 9_999), None);
        write
            .execute(
                "UPDATE checks SET kind = 'no_such_kind' WHERE id = ?1",
                [live],
            )
            .unwrap();
        assert_eq!(kind_of(&write, live), None);
    }

    #[test]
    fn live_checks_for_returns_only_that_sources_live_checks() {
        let (db, write) = ledger("live-for");
        let a1 = insert_check(&write, 1, "a1", false);
        let a2 = insert_check(&write, 1, "a2", false);
        insert_check(&write, 1, "a-retired", true);
        let b1 = insert_check(&write, 2, "b1", false);
        let store = Store::open_readonly(&db).unwrap();

        let ids = |source| -> Vec<i64> {
            store
                .live_checks_for(source)
                .unwrap()
                .iter()
                .map(|c| c.id)
                .collect()
        };
        assert_eq!(ids(1), vec![a1, a2], "its live checks, in id order");
        assert_eq!(ids(2), vec![b1]);
        assert!(ids(3).is_empty());
        assert!(store
            .live_checks_for(1)
            .unwrap()
            .iter()
            .all(|c| c.source_id == 1 && !c.is_retired()));
    }

    fn insert_lane(conn: &Connection, check: i64, device: &str) -> i64 {
        conn.execute(
            "INSERT INTO check_lanes (check_id, device_id, created_at)
             VALUES (?1, ?2, 't')",
            rusqlite::params![check, device],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn insert_result(conn: &Connection, lane: i64, seq: i64, state: &str, reply: &str) {
        conn.execute(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (?1, ?2, 'found', ?3, ?4, 'measured', ?5)",
            rusqlite::params![lane, seq, reply, state, format!("t{seq}")],
        )
        .unwrap();
    }

    #[test]
    fn delivery_joins_each_live_check_to_this_devices_lane_and_its_latest_result() {
        let (db, write) = ledger("delivery");
        let never = insert_check(&write, 1, "never asked", false);
        let here = insert_check(&write, 1, "asked here", false);
        let away = insert_check(&write, 1, "asked elsewhere only", false);
        let both = insert_check(&write, 1, "asked on both", false);
        insert_check(&write, 1, "retired", true);
        insert_check(&write, 2, "another source", false);

        let l_here = insert_lane(&write, here, "dev");
        insert_result(&write, l_here, 1, "first", "first");
        insert_result(&write, l_here, 2, "same", "second");
        let l_away = insert_lane(&write, away, "other");
        insert_result(&write, l_away, 1, "first", "theirs");
        let l_both_other = insert_lane(&write, both, "other");
        insert_result(&write, l_both_other, 1, "first", "other device");
        let l_both_here = insert_lane(&write, both, "dev");
        insert_result(&write, l_both_here, 1, "changed", "this device");

        let store = Store::open_readonly(&db).unwrap();
        let rows = store.delivery(1, "dev").unwrap();
        let by = |id: i64| rows.iter().find(|d| d.check.id == id).unwrap();
        assert_eq!(rows.len(), 4, "live checks of this source only");

        assert_eq!(by(never).shown_lane, None);
        assert_eq!(by(never).latest, None);

        assert_eq!(by(here).shown_lane, Some(l_here));
        let latest = by(here).latest.clone().unwrap();
        assert_eq!(
            (
                latest.state,
                latest.reply.as_deref(),
                latest.ran_at.as_str()
            ),
            (Some(State::Same), Some("second"), "t2"),
            "the highest seq of the lane"
        );

        // Answered only on another device: still an answer worth showing.
        assert_eq!(by(away).shown_lane, Some(l_away));
        assert_eq!(
            by(away).latest.clone().unwrap().reply.as_deref(),
            Some("theirs")
        );

        // On both: shown from this device's lane, not the other device's.
        assert_ne!(l_both_other, l_both_here);
        assert_eq!(by(both).shown_lane, Some(l_both_here));
        assert_eq!(by(both).latest.clone().unwrap().state, Some(State::Changed));
    }

    #[test]
    fn a_readable_check_reads_its_spec_and_a_judged_check_what_it_declared() {
        use crate::recall::{attach, save_note, CheckDraft};
        let (db, write) = ledger("reads");
        let note = save_note(&write, "a note", Some("crag"), "decision", None, None).unwrap();
        let contains = attach(
            &write,
            note,
            &CheckDraft {
                claim: "a.rs says x".into(),
                kind: Kind::FileContains,
                spec: Spec(serde_json::json!({"path": "src/a.rs", "pattern": "x"})),
                label: None,
                // Ignored for a kind crag reads: its spec names what it reads.
                reads: vec!["somewhere/else".into()],
            },
            &|_| None,
            None,
        )
        .unwrap();
        let judged = attach(
            &write,
            note,
            &CheckDraft {
                claim: "the suite passes".into(),
                kind: Kind::Judged,
                spec: Spec(serde_json::json!({"command": "cargo test"})),
                label: None,
                reads: vec!["crates/".into()],
            },
            &|_| None,
            None,
        )
        .unwrap();
        let stored = |id: i64| -> String {
            write
                .query_row("SELECT reads_json FROM checks WHERE id = ?1", [id], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        assert_eq!(stored(contains), "[]", "nothing stored for a readable kind");
        assert_eq!(stored(judged), r#"["crates/"]"#);

        let store = Store::open_readonly(&db).unwrap();
        let by = |id: i64| {
            store
                .live_checks_for(note)
                .unwrap()
                .into_iter()
                .find(|c| c.id == id)
                .unwrap()
        };
        assert_eq!(by(contains).reads(), vec!["src/a.rs".to_string()]);
        assert_eq!(by(judged).reads(), vec!["crates/".to_string()]);
        assert_eq!(by(judged).command(), Some("cargo test"));
        assert_eq!(by(contains).command(), None);
    }

    #[test]
    fn a_run_of_readings_that_do_not_hold_is_dated_by_its_oldest_and_its_last_holder() {
        let (db, write) = ledger("run");
        let check = insert_check(&write, 1, "c", false);
        let lane = insert_lane(&write, check, "dev");
        let results = [
            (1, "found", "x here"),
            (2, "found", "x here"),
            (3, "found", ""),
            (4, "missing", ""),
            (5, "found", ""),
        ];
        for (seq, outcome, reply) in results {
            write
                .execute(
                    "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, ran_at)
                     VALUES (?1, ?2, ?3, ?4, 'same', 'measured', ?5)",
                    rusqlite::params![lane, seq, outcome, reply, format!("t{seq}")],
                )
                .unwrap();
        }
        let store = Store::open_readonly(&db).unwrap();
        // The claim reads `x` in a file: rows 1-2 hold, 3-5 do not.
        let mut c = store.live_checks_for(1).unwrap().remove(0);
        c.kind = Kind::FileContains;
        c.spec = Spec(serde_json::json!({"path": "a", "pattern": "x"}));
        assert_eq!(
            store.non_holding_run(&c, lane).unwrap(),
            Some(Run {
                since: "t3".into(),
                last_held: Some("t2".into())
            })
        );
        // A claim that never held is dated by its first reading.
        write
            .execute("UPDATE check_results SET reply = '' WHERE seq < 3", [])
            .unwrap();
        assert_eq!(
            store.non_holding_run(&c, lane).unwrap(),
            Some(Run {
                since: "t1".into(),
                last_held: None
            })
        );
        // A latest reading that holds has no run; a lane with no reading none.
        write
            .execute("UPDATE check_results SET reply = 'x' WHERE seq = 5", [])
            .unwrap();
        assert_eq!(store.non_holding_run(&c, lane).unwrap(), None);
        assert_eq!(store.non_holding_run(&c, lane + 1).unwrap(), None);
    }

    #[test]
    fn delivery_searches_its_indexes_and_scans_nothing() {
        let (_db, write) = ledger("delivery-plan");
        let plan: Vec<String> = write
            .prepare(&format!("EXPLAIN QUERY PLAN {}", delivery_sql()))
            .unwrap()
            .query_map(rusqlite::params![1, "dev"], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let uses = |index: &str| plan.iter().any(|d| d.contains(index));
        assert!(uses("idx_checks_live"), "{plan:#?}");
        assert!(uses("sqlite_autoindex_check_lanes_1"), "{plan:#?}");
        assert!(uses("idx_check_results_lane"), "{plan:#?}");
        assert!(
            !plan.iter().any(|d| d.starts_with("SCAN")),
            "no table is scanned: {plan:#?}"
        );
    }

    #[test]
    fn the_sweep_is_one_statement_over_the_projects_unproven_and_unanswered_checks() {
        let (db, conn) = ledger("sweep");
        let note = |project: &str| {
            crate::recall::save_note(&conn, "a story", Some(project), "decision", None, None)
                .unwrap()
        };
        let path = |source: i64, p: &str| {
            crate::attach(
                &conn,
                source,
                &crate::CheckDraft {
                    claim: format!("{p} exists"),
                    kind: Kind::Path,
                    spec: Spec(serde_json::json!({ "path": format!("/nowhere/{p}") })),
                    label: None,
                    reads: Vec::new(),
                },
                &|_| None,
                None,
            )
            .unwrap()
        };
        let here = note("crag");
        let unproven = path(here, "a");
        let trusted = path(here, "b");
        conn.execute(
            "UPDATE checks SET trust = 'trusted' WHERE id = ?1",
            [trusted],
        )
        .unwrap();
        let judged = crate::attach(
            &conn,
            here,
            &crate::CheckDraft {
                claim: "is it fine".into(),
                kind: Kind::Judged,
                spec: Spec(serde_json::json!({})),
                label: None,
                reads: vec!["the story".into()],
            },
            &|_| None,
            None,
        )
        .unwrap();
        // A judged question an older engine stored `unproven`, answered: it
        // needs nothing, whatever its trust column says.
        let answered = crate::attach(
            &conn,
            here,
            &crate::CheckDraft {
                claim: "is it still fine".into(),
                kind: Kind::Judged,
                spec: Spec(serde_json::json!({})),
                label: None,
                reads: vec!["the story".into()],
            },
            &|_| None,
            None,
        )
        .unwrap();
        conn.execute(
            "UPDATE checks SET trust = 'unproven' WHERE id = ?1",
            [answered],
        )
        .unwrap();
        let lane = crate::store::record::lane_for(&conn, answered, "dev").unwrap();
        crate::store::record::record_result(
            &conn,
            answered,
            lane,
            &crate::CheckResult::found("yes".into(), "report".into(), None).with_holds(Some(true)),
            crate::store::record::Grade::Reported,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        path(note("leyoda"), "c");
        let superseded = note("crag");
        path(superseded, "d");
        conn.execute(
            "UPDATE insights SET superseded_by = ?1 WHERE id = ?2",
            [here, superseded],
        )
        .unwrap();
        drop(conn);

        let store = Store::open_readonly(&db).unwrap();
        static RAN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        unsafe extern "C" fn count(
            _: std::os::raw::c_uint,
            _: *mut std::os::raw::c_void,
            _: *mut std::os::raw::c_void,
            sql: *mut std::os::raw::c_void,
        ) -> std::os::raw::c_int {
            // SAFETY: `sql` is SQLite's NUL-terminated statement text. The
            // index's own reads inside a MATCH arrive prefixed `-- `.
            let text = std::ffi::CStr::from_ptr(sql as *const std::os::raw::c_char);
            if !text.to_bytes().starts_with(b"--") {
                RAN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            0
        }
        let traced = Store::open_readonly(&db).unwrap();
        // SAFETY: the handle is this live connection's.
        unsafe {
            rusqlite::ffi::sqlite3_trace_v2(
                traced.conn.handle(),
                rusqlite::ffi::SQLITE_TRACE_STMT as std::os::raw::c_uint,
                Some(count),
                std::ptr::null_mut(),
            );
        }
        let got: Vec<i64> = traced
            .sweep(&["crag"])
            .unwrap()
            .iter()
            .map(|s| s.delivery.check.id)
            .collect();
        assert_eq!(got, vec![unproven, judged]);
        assert_eq!(RAN.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert!(store.sweep(&[]).unwrap().is_empty());
    }

    #[test]
    fn live_checks_for_is_one_search_of_the_live_index() {
        // The plan, not the timing: a lookup of one source's checks must never
        // scan every check in the ledger.
        let (_db, write) = ledger("live-plan");
        let plan: Vec<String> = write
            .prepare(
                "EXPLAIN QUERY PLAN SELECT id FROM checks
                  WHERE insight_id = ?1 AND retired_at IS NULL ORDER BY id",
            )
            .unwrap()
            .query_map([1], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter()
                .any(|d| d.contains("SEARCH") && d.contains("idx_checks_live")),
            "{plan:?}"
        );
    }

    #[test]
    fn a_fresh_lane_has_no_watermark() {
        let (db, _write) = ledger("fresh");
        let store = Store::open_readonly(&db).unwrap();
        assert_eq!(store.watermark("some-lane").unwrap(), None);
        assert_eq!(store.watermark("").unwrap(), None);
    }

    #[test]
    fn setting_the_watermark_is_what_makes_it_readable() {
        // The whole point: nothing advances a lane's watermark except this
        // call. Without it, `changed_since` is asked against a commit that
        // never moves and the same range is reported every session forever.
        let (db, write) = ledger("set");
        Store::set_watermark(&write, "lane-a", Path::new("/repo"), "abc123").unwrap();
        let store = Store::open_readonly(&db).unwrap();
        let w = store.watermark("lane-a").unwrap().unwrap();
        assert_eq!(w.commit, "abc123");
        assert_eq!(w.repo_path.as_deref(), Some("/repo"));
    }

    #[test]
    fn setting_it_again_replaces_rather_than_accumulates() {
        let (_db, write) = ledger("replace");
        Store::set_watermark(&write, "lane-a", Path::new("/repo"), "commit-1").unwrap();
        Store::set_watermark(&write, "lane-a", Path::new("/repo"), "commit-2").unwrap();
        let n: i64 = write
            .query_row("SELECT COUNT(*) FROM git_watermarks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "one row per lane, not a history");
        let commit: String = write
            .query_row(
                "SELECT commit_sha FROM git_watermarks WHERE lane_id = 'lane-a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(commit, "commit-2");
    }

    #[test]
    fn two_lanes_advance_independently() {
        // Two checkouts of one project are different vantages that can sit at
        // different revisions entirely — advancing one must never touch the
        // other's watermark.
        let (_db, write) = ledger("two-lanes");
        Store::set_watermark(&write, "lane-a", Path::new("/a"), "commit-a").unwrap();
        Store::set_watermark(&write, "lane-b", Path::new("/b"), "commit-b").unwrap();
        let n: i64 = write
            .query_row("SELECT COUNT(*) FROM git_watermarks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
    }

    #[test]
    fn a_blank_lane_or_commit_is_never_written() {
        // A caller that could not resolve a lane or a HEAD must not be able to
        // silently mint a watermark for an empty key — that key would then
        // match nothing real and sit in the table forever, answering nothing.
        let (_db, write) = ledger("blank");
        Store::set_watermark(&write, "", Path::new("/repo"), "abc").unwrap();
        Store::set_watermark(&write, "lane-a", Path::new("/repo"), "").unwrap();
        let n: i64 = write
            .query_row("SELECT COUNT(*) FROM git_watermarks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn a_windows_repo_path_is_stored_forward_slash() {
        let (_db, write) = ledger("winpath");
        Store::set_watermark(&write, "lane-a", Path::new(r"D:\playground\crag"), "abc").unwrap();
        let path: String = write
            .query_row(
                "SELECT repo_path FROM git_watermarks WHERE lane_id = 'lane-a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(path, "D:/playground/crag");
    }

    #[test]
    fn a_root_that_is_not_a_directory_here_does_not_resolve() {
        assert_eq!(normalize_root("/definitely/not/here/at/all"), None);
        assert_eq!(normalize_root("   "), None);
        assert_eq!(normalize_root(""), None);
    }

    #[test]
    fn an_existing_directory_resolves() {
        let tmp = std::env::temp_dir();
        assert!(normalize_root(&tmp.display().to_string()).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn a_git_bash_path_rewrites_to_native() {
        assert_eq!(msys_to_native("/d/playground/crag"), "D:/playground/crag");
        assert_eq!(msys_to_native("D:/playground/crag"), "D:/playground/crag");
        // Not an MSYS path — a single-letter directory under root stays put on
        // platforms where that is meaningful, and the shape is preserved here.
        assert_eq!(msys_to_native("/usr/local"), "/usr/local");
    }

    #[test]
    fn overrides_parse_only_the_roots_table() {
        let dir = std::env::temp_dir().join(format!("crag-roots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(".project-roots.toml");
        let tmp = std::env::temp_dir();
        std::fs::write(
            &file,
            format!(
                "[other]\ncrag = \"/ignored\"\n\n[roots]\n# a comment\ncrag = \"{}\"\n",
                tmp.display().to_string().replace('\\', "/")
            ),
        )
        .unwrap();

        let roots = DeviceRoots::load(Some(&file));
        assert!(roots.overrides.contains_key("crag"));
        // The key under [other] must not have leaked in as an override.
        assert_eq!(roots.overrides.len(), 1);
    }

    #[test]
    fn a_missing_override_file_is_not_an_error() {
        let roots = DeviceRoots::load(Some(Path::new("/no/such/file.toml")));
        assert!(roots.overrides.is_empty());
        let roots = DeviceRoots::load(None);
        assert!(roots.overrides.is_empty());
    }
}
