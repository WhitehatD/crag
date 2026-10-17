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
use rusqlite::{params, Connection, OptionalExtension};

/// How an answer was obtained. The observer grades; the claimant never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    /// crag read it itself.
    Measured,
    /// The agent reported it.
    Reported,
}

impl Grade {
    pub fn as_str(self) -> &'static str {
        match self {
            Grade::Measured => "measured",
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
    /// For an answer the agent gave: the fingerprint of what the check
    /// declared it reads, at the moment of the answer
    /// ([`crate::read::reads_fp::fingerprint`]). What a later delivery
    /// compares the content now against to say the question is due again.
    pub reads_fp: Option<String>,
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
    /// When the result was recorded, as stored in `check_results.ran_at`.
    pub ran_at: String,
    /// Whether the check is `trusted` once this result is in — already, or
    /// raised by this very result ([`raise_trust_if_held`]).
    pub trusted: bool,
    /// The verdict this result gives the check; `unproven` when the check's
    /// kind or spec no longer parses.
    pub verdict: crate::verdict::Verdict,
    /// What was read and what came back, in one line
    /// ([`CheckResult::gist`]); `None` when the kind or spec no longer
    /// parses.
    pub found: Option<String>,
}

/// `checks.trust` for a check crag has seen read its line.
pub const TRUSTED: &str = "trusted";
/// `checks.trust` for every other check.
pub const UNPROVEN: &str = "unproven";

/// The trust a check is stored with when it is admitted: a prohibition
/// (`expect: absent`) is `trusted` from birth — the forbidden thing need not
/// exist for the check to read its line — and every other check `unproven`
/// until [`raise_trust_if_held`] sees it hold.
///
/// A `judged` check is stored `trusted` too: crag never reads it, so there
/// is no reading of its line to establish, and its standing is the agent's
/// last answer — never `unproven`. Without this the column would say
/// `unproven` forever about a check trust says nothing of.
pub fn trust_at_birth(kind: crate::spec::Kind, spec: &crate::spec::Spec) -> &'static str {
    if kind == crate::spec::Kind::Judged || spec.expect() == crate::spec::Expect::Absent {
        TRUSTED
    } else {
        UNPROVEN
    }
}

/// THE trust rule, and the only place `checks.trust` is raised: a check is
/// `trusted` from the first MEASURED reading — crag read it itself — whose
/// verdict is HOLDS. The birth read, the corroboration read at the commit the
/// line was written in, and every later read all come through here. A
/// reported answer never raises trust: the agent's word that a claim holds is
/// not crag seeing it hold. Trust once raised is never lowered by a reading.
///
/// Returns whether the check is trusted afterwards.
pub fn raise_trust_if_held(
    conn: &Connection,
    check_id: i64,
    verdict: crate::verdict::Verdict,
    grade: Grade,
) -> Result<bool> {
    if grade == Grade::Measured && verdict == crate::verdict::Verdict::Holds {
        conn.execute(
            "UPDATE checks SET trust = ?1, updated_at = ?2 WHERE id = ?3 AND trust != ?1",
            params![TRUSTED, utcnow_iso(), check_id],
        )?;
        return Ok(true);
    }
    Ok(conn
        .query_row("SELECT trust FROM checks WHERE id = ?1", [check_id], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .is_some_and(|t| t == TRUSTED))
}

/// The verdict `result` gives the check `check_id` and its one-line gist,
/// read from the check's stored kind and spec; `None` when the check's kind
/// or spec no longer parses.
fn verdict_of(
    conn: &Connection,
    check_id: i64,
    result: &CheckResult,
    state: State,
) -> Result<Option<(crate::verdict::Verdict, String)>> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT kind, spec_json FROM checks WHERE id = ?1",
            [check_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((kind, spec)) = row else {
        return Ok(None);
    };
    let (Some(kind), Ok(spec)) = (
        crate::spec::Kind::parse(&kind),
        crate::spec::Spec::parse(&spec),
    ) else {
        return Ok(None);
    };
    let reading = PreviousResult {
        outcome: result.outcome,
        reply: result.reply.clone(),
        holds: result.holds,
    };
    Ok(Some((
        crate::verdict::verdict(kind, &spec, Some(&reading), Some(state)),
        result.gist(kind, &spec),
    )))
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
    utc_iso_seconds_ago(days * 86_400)
}

/// The [`utcnow_iso`] form of the instant `seconds` before now, to the second.
pub fn utc_iso_seconds_ago(seconds: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs().saturating_sub(seconds) as i64;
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
    let previous: Option<PreviousResult> =
        crate::store::latest_result(conn, lane_id).ok().flatten();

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
    let ran_at = utcnow_iso();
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
            ran_at, duration_ms, locations_json, holds, whereabouts, reads_fp)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18)",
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
            ran_at,
            result.duration_ms as i64,
            locations_json,
            result.holds.map(i64::from),
            result.whereabouts.as_ref().and_then(|w| w.to_json()),
            world.reads_fp,
        ],
    )?;

    // A reading crag took that holds raises trust; anything else leaves it.
    let (verdict, found) = match verdict_of(conn, check_id, result, state)? {
        Some((verdict, found)) => (verdict, Some(found)),
        None => (crate::verdict::Verdict::Unproven, None),
    };
    let trusted = raise_trust_if_held(conn, check_id, verdict, grade)?;

    Ok(Recorded {
        check_id,
        lane_id,
        seq,
        state,
        outcome: result.outcome,
        ran_at,
        trusted,
        verdict,
        found,
    })
}

/// Find or mint this device's lane for a check.
///
/// A lane is a check's history on one device: `UNIQUE(check_id, device_id)`
/// makes the lane minted the first time this device answers a check the one
/// every later answer is found in, so each answer is compared against the
/// previous answer in one sequence.
pub fn lane_for(conn: &Connection, check_id: i64, device_id: &str) -> Result<i64> {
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

    conn.execute(
        "INSERT INTO check_lanes (check_id, device_id, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (check_id, device_id) DO NOTHING",
        params![check_id, device_id, utcnow_iso()],
    )?;
    Ok(conn.query_row(
        "SELECT id FROM check_lanes WHERE check_id = ?1 AND device_id = ?2",
        params![check_id, device_id],
        |r| r.get(0),
    )?)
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
                                       device_id TEXT, created_at TEXT,
                                       UNIQUE(check_id, device_id));
             CREATE TABLE check_results (id INTEGER PRIMARY KEY AUTOINCREMENT,
                                         check_lane_id INTEGER, seq INTEGER);
             INSERT INTO checks (id, insight_id) VALUES (1, 100);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn a_lane_is_never_minted_for_a_question_that_does_not_exist() {
        // The schema carries no foreign keys, so an orphan lane would sit in
        // the ledger as a vantage on nothing and nothing downstream would
        // notice.
        let conn = scratch_ledger();
        assert!(lane_for(&conn, 1, "dev").is_ok());
        let err = lane_for(&conn, 999_999, "dev").unwrap_err().to_string();
        assert!(err.contains("999999"), "{err}");
        assert!(err.contains("not found"), "{err}");
    }

    #[test]
    fn a_retired_question_is_not_asked_again_even_where_it_already_has_a_lane() {
        // Retiring means the agent decided this is no longer a question it
        // wants asked. The guard has to run BEFORE the existing lane is
        // reached for — otherwise a check that had answered before could keep
        // taking reports after retirement, which is precisely the case
        // retirement exists to stop.
        let conn = scratch_ledger();
        let lane = lane_for(&conn, 1, "dev").unwrap();
        assert!(retire_check(&conn, 1).unwrap());
        assert!(lane_for(&conn, 1, "dev").is_err());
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
    fn one_check_on_one_device_is_one_lane_however_often_it_is_asked_for() {
        let conn = scratch_ledger();
        let a = lane_for(&conn, 1, "dev").unwrap();
        let b = lane_for(&conn, 1, "dev").unwrap();
        assert_eq!(a, b, "a lane is minted once and then found");
        // Another device is another lane.
        let c = lane_for(&conn, 1, "other-device").unwrap();
        assert_ne!(a, c);
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM check_lanes", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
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

    /// A full ledger with one note and one check of `kind` and `spec`, and
    /// that check's lane on `dev`.
    fn ledger_with(kind: crate::Kind, spec: serde_json::Value) -> (Connection, i64, i64) {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let note = crate::save_note(&conn, "a note", Some("p"), "decision", None, None).unwrap();
        let draft = crate::CheckDraft {
            claim: "a claim".into(),
            kind,
            spec: crate::spec::Spec(spec),
            label: None,
            reads: vec!["src/".into()],
        };
        let check = crate::attach(&conn, note, &draft, &|_| None, None).unwrap();
        let lane = lane_for(&conn, check, "dev").unwrap();
        (conn, check, lane)
    }

    fn stored_trust(conn: &Connection, check: i64) -> String {
        conn.query_row("SELECT trust FROM checks WHERE id = ?1", [check], |r| {
            r.get(0)
        })
        .unwrap()
    }

    fn put(conn: &Connection, check: i64, lane: i64, result: &CheckResult, grade: Grade) -> bool {
        record_result(
            conn,
            check,
            lane,
            result,
            grade,
            &World::default(),
            &Session::default(),
        )
        .unwrap()
        .trusted
    }

    #[test]
    fn a_measured_reading_that_holds_raises_trust_and_nothing_lowers_it() {
        let (conn, check, lane) = ledger_with(
            crate::Kind::FileContains,
            serde_json::json!({"path": "a.rs", "pattern": "x"}),
        );
        assert_eq!(stored_trust(&conn, check), UNPROVEN, "born unproven");
        let missed = CheckResult::found(String::new(), "r".into(), None);
        assert!(!put(&conn, check, lane, &missed, Grade::Measured));
        assert_eq!(
            stored_trust(&conn, check),
            UNPROVEN,
            "a miss raises nothing"
        );
        let held = CheckResult::found("x here".into(), "r".into(), None);
        assert!(put(&conn, check, lane, &held, Grade::Measured));
        assert_eq!(stored_trust(&conn, check), TRUSTED);
        let gone = CheckResult::missing("r".into(), "no such file");
        assert!(put(&conn, check, lane, &gone, Grade::Measured));
        assert_eq!(stored_trust(&conn, check), TRUSTED, "held once is enough");
    }

    #[test]
    fn a_reported_answer_that_holds_never_raises_trust() {
        let (conn, check, lane) = ledger_with(
            crate::Kind::FileContains,
            serde_json::json!({"path": "a.rs", "pattern": "x"}),
        );
        let answer = CheckResult::found("x".into(), "report".into(), None).with_holds(Some(true));
        assert!(!put(&conn, check, lane, &answer, Grade::Reported));
        assert_eq!(stored_trust(&conn, check), UNPROVEN);
    }

    #[test]
    fn a_judged_check_is_trusted_at_birth_because_trust_says_nothing_of_it() {
        let (conn, check, lane) = ledger_with(crate::Kind::Judged, serde_json::json!({}));
        assert_eq!(stored_trust(&conn, check), TRUSTED, "never unproven");
        let no = CheckResult::found("no".into(), "report".into(), None).with_holds(Some(false));
        put(&conn, check, lane, &no, Grade::Reported);
        assert_eq!(
            stored_trust(&conn, check),
            TRUSTED,
            "an answer lowers nothing"
        );
    }

    #[test]
    fn a_prohibition_is_trusted_at_birth() {
        let (conn, check, _) = ledger_with(
            crate::Kind::Path,
            serde_json::json!({"path": "pages/api/", "expect": "absent"}),
        );
        assert_eq!(stored_trust(&conn, check), TRUSTED);
    }
}
