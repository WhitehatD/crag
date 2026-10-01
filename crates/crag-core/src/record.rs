//! Appending an answer to a lane.
//!
//! Results are never edited. Each is appended once and belongs permanently to
//! one check and one lane, with a sequence number allocated INSIDE that lane at
//! the moment of measurement. `same`/`different` compares `reply[n]` with
//! `reply[n-1]` in one lane and nothing else — not wall clocks, not sync
//! arrival, not git order — so ingestion order never decides anything, by
//! construction.
//!
//! The state is DERIVED here, from the result and the lane's own previous row.
//! A caller may not supply it: a state is a view over the ledger, not an input
//! to it.
//!
//! And provenance is never the agent's. If the agent could state where a reply
//! came from, the receipt would be its word for it. The agent hands over one
//! thing — the reply — and crag stamps the lane, the world, the session and the
//! grade itself.
//!
//! > Content may be testimony. Provenance never is.

use crate::reply::{derive_state, CheckResult, Outcome, PreviousResult, State};
use anyhow::Result;
use rusqlite::{params, Connection};

/// How an answer was obtained. The observer grades; the claimant never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    /// crag read it itself.
    Measured,
    /// The harness witnessed the agent obtain it.
    Witnessed,
    /// The agent reported it, unwitnessed.
    Reported,
}

impl Grade {
    pub fn as_str(self) -> &'static str {
        match self {
            Grade::Measured => "measured",
            Grade::Witnessed => "witnessed",
            Grade::Reported => "reported",
        }
    }
}

/// The commit and cleanliness at the moment a reply was obtained.
///
/// A LANE is where comparability lives; a WORLD is what one answer was taken
/// in. Two results in one lane are comparable whatever their worlds.
#[derive(Debug, Clone, Default)]
pub struct World {
    pub commit: Option<String>,
    pub dirty: Option<bool>,
}

/// Who was in the room. Stamped by crag and the harness, never by the agent.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub session_id: Option<String>,
    pub harness: Option<String>,
    pub answering_model: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Recorded {
    pub check_id: i64,
    pub lane_id: i64,
    pub seq: i64,
    pub state: State,
    pub outcome: Outcome,
}

/// Canonical TEXT timestamp: offset-aware UTC, ISO-8601 with a `T` separator.
///
/// Never SQLite's `datetime('now')`, whose space-separated form sorts BEFORE
/// ISO-T lexically and silently corrupts same-day ordering.
pub fn utcnow_iso() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let (secs, nanos) = (now.as_secs() as i64, now.subsec_nanos());
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!(
        "{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{:06}+00:00",
        nanos / 1000
    )
}

/// The [`utcnow_iso`] form of the instant `days` before now — a cutoff that
/// compares lexically against stored timestamps.
pub fn utc_iso_days_ago(days: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs().saturating_sub(days * 86_400) as i64;
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.000000+00:00")
}

/// Days-from-civil, inverted — Howard Hinnant's algorithm, valid for any date
/// this will ever see and free of a date-library dependency.
fn civil_from_unix(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

/// Append one result to one lane and return its derived state.
pub fn record_result(
    conn: &Connection,
    check_id: i64,
    lane_id: i64,
    result: &CheckResult,
    grade: Grade,
    world: &World,
    session: &Session,
) -> Result<Recorded> {
    let previous: Option<PreviousResult> = conn
        .query_row(
            "SELECT outcome, reply FROM check_results WHERE check_lane_id = ?1
              ORDER BY seq DESC LIMIT 1",
            [lane_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .ok()
        .and_then(|(outcome, reply)| {
            // Drift compares replies alone; the conclusion is not read here.
            Outcome::parse(&outcome).map(|outcome| PreviousResult {
                outcome,
                reply,
                holds: None,
            })
        });

    let state = derive_state(result.outcome, result.reply.as_deref(), previous.as_ref());

    let seq: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM check_results WHERE check_lane_id = ?1",
        [lane_id],
        |r| r.get(0),
    )?;

    // The receipt carries everything ABOUT the read that is not the answer.
    // Keys are sorted so the stored JSON is byte-stable.
    let mut receipt = serde_json::Map::new();
    receipt.insert("read".into(), result.receipt.clone().into());
    receipt.insert("reason".into(), result.reason.clone().into());
    if let Some(error) = &result.error {
        receipt.insert("error".into(), error.clone().into());
    }
    let receipt_json = canonical_json(&serde_json::Value::Object(receipt));

    // `locations` rides in its OWN column, never folded into `reply`. Proof of
    // place beside proof of content. The state above was decided from the reply
    // alone, so there is no path by which a location could have reached it.
    let locations_json = result.locations.as_ref().map(|ls| {
        canonical_json(&serde_json::Value::Array(
            ls.iter()
                .map(|l| serde_json::json!({ "line": l.line }))
                .collect(),
        ))
    });

    conn.execute(
        "INSERT INTO check_results
           (check_lane_id, seq, outcome, reply, state, grade, receipt_json,
            world_commit, world_dirty, session_id, harness, answering_model,
            ran_at, duration_ms, locations_json, holds)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            lane_id,
            seq,
            result.outcome.as_str(),
            result.reply,
            state.as_str(),
            grade.as_str(),
            receipt_json,
            world.commit,
            world.dirty.map(i64::from),
            session.session_id,
            session.harness,
            session.answering_model,
            utcnow_iso(),
            result.duration_ms as i64,
            locations_json,
            result.holds.map(i64::from),
        ],
    )?;

    Ok(Recorded {
        check_id,
        lane_id,
        seq,
        state,
        outcome: result.outcome,
    })
}

/// Find or mint the lane a check answers in on this vantage.
///
/// Lanes are minted at binding and never inferred, so this looks one up by its
/// exact triple and creates it only when the binding is genuinely new.
/// Where an answer to this check belongs on this device.
///
/// `existing` is the lane it already answers in, if any — a lane is minted once
/// and then FOUND, and its binding is whatever was recorded when the check was
/// first bound, including labels an older engine used. `desc` binds a brand-new
/// lane only.
#[derive(Debug, Clone, Default)]
pub struct Binding {
    pub existing: Option<i64>,
    pub desc: String,
}

pub fn lane_for(
    conn: &Connection,
    check_id: i64,
    device_id: &str,
    binding: &Binding,
) -> Result<i64> {
    let binding_desc = Some(binding.desc.as_str());
    // Never NULL. SQLite's UNIQUE treats every NULL as distinct, so two
    // get-or-mint calls racing on a NULL binding would each insert a fresh
    // lane instead of sharing one — and two lanes for one vantage means the
    // comparison silently restarts at baseline.
    let binding_desc = binding_desc
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or("default");

    // A lane is a vantage ON A QUESTION. Minting one for a check that does not
    // exist creates a vantage on nothing, and since the schema carries no
    // foreign keys nothing downstream would ever notice. A retired check is
    // refused for the same reason it stops being offered: the agent said this
    // is no longer a question it wants asked.
    let askable: i64 = conn.query_row(
        "SELECT COUNT(*) FROM checks WHERE id = ?1 AND retired_at IS NULL",
        [check_id],
        |r| r.get(0),
    )?;
    if askable == 0 {
        anyhow::bail!("check {check_id} not found (or retired)");
    }

    // Found, not recomputed: reuse whatever lane this check already answers in.
    if let Some(id) = binding.existing {
        return Ok(id);
    }

    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM check_lanes
              WHERE check_id = ?1 AND device_id = ?2 AND binding_desc = ?3",
            params![check_id, device_id, binding_desc],
            |r| r.get(0),
        )
        .ok();
    if let Some(id) = existing {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO check_lanes (check_id, device_id, binding_desc, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![check_id, device_id, binding_desc, utcnow_iso()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Stop offering a check. Never a delete: every result it ever recorded stays
/// exactly where it is, and retiring only stops future offers.
pub fn retire_check(conn: &Connection, check_id: i64) -> Result<bool> {
    let n = conn.execute(
        "UPDATE checks SET retired_at = ?1, updated_at = ?1
          WHERE id = ?2 AND retired_at IS NULL",
        params![utcnow_iso(), check_id],
    )?;
    Ok(n > 0)
}

/// The only way a check becomes `trusted`: Corroborate found it held at the
/// commit its rule was written, or a person accepted it.
pub fn mark_trusted(conn: &Connection, check_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE checks SET trust = 'trusted', updated_at = ?1 WHERE id = ?2",
        params![utcnow_iso(), check_id],
    )?;
    Ok(())
}

/// `json.dumps(..., sort_keys=True)` — the exact form already stored.
fn canonical_json(v: &serde_json::Value) -> String {
    let mut out = String::new();
    write_canonical(v, &mut out);
    out
}

fn write_canonical(v: &serde_json::Value, out: &mut String) {
    match v {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push_str(": ");
                write_canonical(&map[*k], out);
            }
            out.push('}');
        }
        serde_json::Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timestamp_sorts_lexically_in_chronological_order() {
        // The whole reason this is not SQLite's datetime('now'): a
        // space-separated form sorts BEFORE the ISO-T form, so a mixed column
        // silently misorders same-day rows.
        let ts = utcnow_iso();
        assert!(ts.contains('T'), "{ts}");
        assert!(ts.ends_with("+00:00"), "{ts}");
        assert_eq!(&ts[4..5], "-");
        assert!(ts.as_str() > "2026-01-01T00:00:00.000000+00:00");
        assert!(ts.as_str() < "2100-01-01T00:00:00.000000+00:00");
    }

    #[test]
    fn civil_dates_convert_at_known_boundaries() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil_from_unix(86_399), (1970, 1, 1, 23, 59, 59));
        assert_eq!(civil_from_unix(86_400), (1970, 1, 2, 0, 0, 0));
        // A leap day, which is where a hand-rolled calendar usually breaks.
        assert_eq!(civil_from_unix(1_709_164_800), (2024, 2, 29, 0, 0, 0));
        assert_eq!(civil_from_unix(1_756_944_000), (2025, 9, 4, 0, 0, 0));
        assert_eq!(civil_from_unix(1_788_480_000), (2026, 9, 4, 0, 0, 0));
    }

    /// A ledger with just enough schema to exercise the guards. Deliberately
    /// WITHOUT foreign keys, matching the real one — the guards have to hold on
    /// their own, because there is nothing underneath them.
    fn scratch_ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE checks (id INTEGER PRIMARY KEY AUTOINCREMENT, insight_id INTEGER,
                                  retired_at TEXT, updated_at TEXT);
             CREATE TABLE check_lanes (id INTEGER PRIMARY KEY AUTOINCREMENT, check_id INTEGER,
                                       device_id TEXT, binding_desc TEXT, created_at TEXT);
             CREATE TABLE check_results (id INTEGER PRIMARY KEY AUTOINCREMENT,
                                         check_lane_id INTEGER, seq INTEGER);
             INSERT INTO checks (id, insight_id) VALUES (1, 100);",
        )
        .unwrap();
        conn
    }

    fn fresh(desc: &str) -> Binding {
        Binding {
            existing: None,
            desc: desc.into(),
        }
    }

    #[test]
    fn a_lane_is_never_minted_for_a_question_that_does_not_exist() {
        // The schema carries no foreign keys, so an orphan lane would sit in
        // the ledger as a vantage on nothing and nothing downstream would
        // notice.
        let conn = scratch_ledger();
        assert!(lane_for(&conn, 1, "dev", &fresh("local")).is_ok());
        let err = lane_for(&conn, 999_999, "dev", &fresh("local"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("999999"), "{err}");
        assert!(err.contains("not found"), "{err}");
    }

    #[test]
    fn a_retired_question_is_not_asked_again_even_where_it_already_has_a_lane() {
        // Retiring means the agent decided this is no longer a question it
        // wants asked. The guard has to run BEFORE any existing lane is
        // reached for — otherwise a check that had answered before could keep
        // taking reports after retirement, which is precisely the case
        // retirement exists to stop.
        let conn = scratch_ledger();
        let lane = lane_for(&conn, 1, "dev", &fresh("local")).unwrap();
        assert!(retire_check(&conn, 1).unwrap());
        let with_existing = Binding {
            existing: Some(lane),
            desc: "local".into(),
        };
        assert!(lane_for(&conn, 1, "dev", &with_existing).is_err());
        assert!(lane_for(&conn, 1, "dev", &fresh("local")).is_err());
        // And retiring is not a delete: the lane and its history are untouched.
        let still_there: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM check_lanes WHERE id = ?1",
                [lane],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(still_there, 1);
        assert!(
            !retire_check(&conn, 1).unwrap(),
            "retiring twice is honest about it"
        );
    }

    #[test]
    fn an_existing_lane_is_found_whatever_it_was_called() {
        // A lane is minted once and then FOUND. Its binding is whatever was
        // recorded when the check was first bound — including the labels an
        // older engine used — and recomputing one from the project instead
        // mints a second lane beside the first and restarts the comparison at
        // baseline. Measured on the live ledger: 129 new lanes and 43 extra
        // baselines across 200 checks.
        let conn = scratch_ledger();
        conn.execute(
            "INSERT INTO check_lanes (id, check_id, device_id, binding_desc)              VALUES (77, 1, 'dev', 'migrated from v2 assertions substrate')",
            [],
        )
        .unwrap();
        let b = Binding {
            existing: Some(77),
            desc: "225202b9ff0b4e7887c6eadf834e9642".into(),
        };
        assert_eq!(lane_for(&conn, 1, "dev", &b).unwrap(), 77);
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM check_lanes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1, "no second lane");
    }

    #[test]
    fn one_binding_is_one_lane_however_often_it_is_asked_for() {
        let conn = scratch_ledger();
        let a = lane_for(&conn, 1, "dev", &fresh("local")).unwrap();
        let b = lane_for(&conn, 1, "dev", &fresh("local")).unwrap();
        assert_eq!(a, b, "a lane is minted once and then found");
        // A different binding on the same machine is a different vantage.
        let c = lane_for(&conn, 1, "dev", &fresh("other-worktree")).unwrap();
        assert_ne!(a, c);
        // An empty binding never becomes NULL — SQLite treats every NULL as
        // distinct under UNIQUE, so two racing mints would each succeed.
        let d = lane_for(&conn, 1, "dev", &fresh("")).unwrap();
        let e = lane_for(&conn, 1, "dev", &fresh("   ")).unwrap();
        assert_eq!(d, e);
    }

    #[test]
    fn canonical_json_matches_the_form_already_stored() {
        let v = serde_json::json!({"read": "x", "reason": "", "error": "e"});
        assert_eq!(
            canonical_json(&v),
            r#"{"error": "e", "read": "x", "reason": ""}"#
        );
        let locs = serde_json::json!([{"line": 3}, {"line": 9}]);
        assert_eq!(canonical_json(&locs), r#"[{"line": 3}, {"line": 9}]"#);
    }
}
