//! crag cleans its own mess: a check that never read anything is retired by
//! the daemon, not handed to an agent to retire.
//!
//! A check an agent wrote against a path that never existed (a typo, a file
//! it meant to create, a project on another machine spelled as if it were
//! here) reads `missing` forever. It is never a finding, because crag never
//! saw it hold, so it is `unproven`; and before this module it was a line of
//! housekeeping some agent was asked to prove or kill, session after
//! session. Nothing an agent could say about it is worth more than what the
//! ledger already shows: it never held, and what it reads was never there.
//!
//! Run by the daemon as part of a reconcile pass, under its write lock, and
//! reachable by no call an agent can make.

use crate::reply::{Outcome, PreviousResult, State};
use crate::spec::Kind;
use crate::store::record::{utc_iso_days_ago, utcnow_iso, TRUSTED};
use anyhow::Result;
use rusqlite::{params, Connection};

/// How old a check must be before crag retires it on its own: long enough
/// for a file it names to have been created by the work that wrote it.
pub const DEAD_AFTER_DAYS: u64 = 7;

/// What `checks.retired_reason` says of a check crag retired itself.
pub const NEVER_HELD: &str = "never held, target never existed";

/// The reasons a `missing` reading gives when the file or directory a check
/// names is not there at all, as every engine that wrote the ledger spelled
/// it (`None` for a reading that kept no reason). Any other reason, `key not
/// present` or `a file, where the path names a directory` among them, says
/// the target was found.
const NOT_THERE: [&str; 2] = ["no such file or directory", "target file does not exist"];

/// The reasons an `unreachable` reading gives when crag could not look at
/// all, so the reading says nothing about the target. Any other reason (a
/// file too large to read, one that does not parse) says it was found.
const NOT_LOOKED: [&str; 1] = ["relative path and no project root on this device"];

/// Readings of one check walked at most when deciding.
const READINGS_WALKED: i64 = 1000;

/// Retire every live check that
///
/// * has never held on any lane: no reading whose verdict holds, and it is
///   not trusted (a prohibition is trusted at birth; a corroborated check
///   held at the commit its line was written in);
/// * is a `path`, `file_contains` or `config_key` check whose target no
///   reading ever found: at least one reading found no such file or
///   directory, and every other could not look ([`NOT_LOOKED`]). A
///   `config_key` whose key was absent found its file, and a
///   `file_contains` whose pattern did not match found its file: neither
///   is retired;
/// * was born at least [`DEAD_AFTER_DAYS`] days ago.
///
/// Each is retired with [`NEVER_HELD`] as its `retired_reason`. Judged
/// checks, answered or not, are never touched: crag reads none of them.
/// Returns the ids retired, oldest first.
pub fn retire_dead(conn: &Connection) -> Result<Vec<i64>> {
    let born_before = utc_iso_days_ago(DEAD_AFTER_DAYS);
    let candidates: Vec<(i64, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, kind, spec_json FROM checks
              WHERE retired_at IS NULL
                AND kind IN ('path', 'file_contains', 'config_key')
                AND trust != ?1
                AND created_at <= ?2
              ORDER BY id",
        )?;
        let rows = stmt.query_map(params![TRUSTED, born_before], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut retired = Vec::new();
    for (id, kind, spec_json) in candidates {
        let (Some(kind), Ok(spec)) = (Kind::parse(&kind), crate::spec::Spec::parse(&spec_json))
        else {
            continue;
        };
        if !never_existed_and_never_held(conn, id, kind, &spec)? {
            continue;
        }
        let n = conn.execute(
            "UPDATE checks SET retired_at = ?1, updated_at = ?1, retired_reason = ?2
              WHERE id = ?3 AND retired_at IS NULL",
            params![utcnow_iso(), NEVER_HELD, id],
        )?;
        if n > 0 {
            retired.push(id);
        }
    }
    Ok(retired)
}

/// Whether no reading of check `id`, on any lane, found its target or held,
/// and at least one found it not there.
fn never_existed_and_never_held(
    conn: &Connection,
    id: i64,
    kind: Kind,
    spec: &crate::spec::Spec,
) -> Result<bool> {
    let mut stmt = conn.prepare_cached(
        "SELECT r.outcome, r.reply, r.state, r.holds, r.receipt_json
           FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
          WHERE l.check_id = ?1
          ORDER BY r.id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![id, READINGS_WALKED], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<bool>>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })?;
    let mut absent = 0usize;
    for row in rows {
        let (outcome, reply, state, holds, receipt) = row?;
        let Some(outcome) = Outcome::parse(&outcome) else {
            return Ok(false);
        };
        let reason = receipt
            .as_deref()
            .and_then(|r| serde_json::from_str::<serde_json::Value>(r).ok())
            .and_then(|v| v["reason"].as_str().map(str::to_string))
            .filter(|r| !r.is_empty());
        let said = |known: &[&str]| reason.as_deref().is_none_or(|r| known.contains(&r));
        match outcome {
            Outcome::Missing if said(&NOT_THERE) => absent += 1,
            Outcome::Unreachable if said(&NOT_LOOKED) => {}
            _ => return Ok(false),
        }
        let reading = PreviousResult {
            outcome,
            reply,
            holds,
        };
        if crate::verdict::verdict(kind, spec, Some(&reading), State::parse(&state))
            == crate::verdict::Verdict::Holds
        {
            return Ok(false);
        }
    }
    Ok(absent > 0)
}

/// Why crag retired check `id` itself, and when: `(retired_at,
/// retired_reason)`. `None` for a live check, or one an agent retired.
pub fn retired_by_crag(conn: &Connection, id: i64) -> Result<Option<(String, String)>> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT retired_at, retired_reason FROM checks
              WHERE id = ?1 AND retired_at IS NOT NULL AND retired_reason IS NOT NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::{save_note, CheckDraft};
    use crate::spec::Spec;
    use serde_json::json;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    /// A note with one check of `kind`, born `days` ago, with `readings`
    /// recorded against it on one lane, each `(outcome, reply, reason)`.
    fn check_with(
        conn: &Connection,
        kind: Kind,
        spec: serde_json::Value,
        days: i64,
        readings: &[(&str, Option<&str>, &str)],
    ) -> i64 {
        let note = save_note(conn, "a story", None, "decision", None, None).unwrap();
        let draft = CheckDraft {
            claim: format!("claim {}", spec),
            kind,
            spec: Spec(spec),
            label: None,
            reads: Vec::new(),
        };
        let id = crate::recall::attach(conn, note, &draft, &|_| None, None).unwrap();
        let born = utc_iso_days_ago(days as u64);
        conn.execute(
            "UPDATE checks SET created_at = ?1 WHERE id = ?2",
            params![born, id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO check_lanes (check_id, device_id, created_at) VALUES (?1, 'here', ?2)",
            params![id, born],
        )
        .unwrap();
        let lane = conn.last_insert_rowid();
        for (seq, (outcome, reply, reason)) in readings.iter().enumerate() {
            conn.execute(
                "INSERT INTO check_results
                     (check_lane_id, seq, outcome, reply, state, grade, receipt_json, ran_at)
                 VALUES (?1, ?2, ?3, ?4, 'first', 'measured', ?5, ?6)",
                params![
                    lane,
                    seq as i64 + 1,
                    outcome,
                    reply,
                    json!({ "read": "r", "reason": reason }).to_string(),
                    born
                ],
            )
            .unwrap();
        }
        id
    }

    fn reason_of(conn: &Connection, id: i64) -> Option<String> {
        conn.query_row(
            "SELECT retired_reason FROM checks WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn a_week_old_check_that_never_found_its_file_is_retired_and_the_others_are_kept() {
        let conn = ledger();
        let missing = ("missing", None, NOT_THERE[0]);
        let dead = check_with(
            &conn,
            Kind::Path,
            json!({ "path": "/nowhere/src/gone.rs" }),
            9,
            &[
                ("unreachable", None, NOT_LOOKED[0]),
                ("missing", None, NOT_THERE[1]),
                missing,
            ],
        );
        let young = check_with(
            &conn,
            Kind::Path,
            json!({ "path": "/nowhere/src/young.rs" }),
            2,
            &[missing],
        );
        let held_once = check_with(
            &conn,
            Kind::Path,
            json!({ "path": "/somewhere/src/main.rs" }),
            30,
            &[("found", Some("file"), ""), missing],
        );
        let pattern_missing = check_with(
            &conn,
            Kind::FileContains,
            json!({ "path": "/somewhere/README.md", "pattern": "never written" }),
            30,
            &[("found", Some(""), ""), ("found", Some(""), "")],
        );
        let key_missing = check_with(
            &conn,
            Kind::ConfigKey,
            json!({ "path": "/somewhere/settings.toml", "key": "server.port" }),
            30,
            &[("missing", None, "key not present")],
        );
        let prohibition = check_with(
            &conn,
            Kind::Path,
            json!({ "path": "/somewhere/.env", "expect": "absent" }),
            30,
            &[missing],
        );
        let never_read = check_with(
            &conn,
            Kind::Path,
            json!({ "path": "/nowhere/never-read.rs" }),
            30,
            &[],
        );
        let too_large = check_with(
            &conn,
            Kind::FileContains,
            json!({ "path": "/somewhere/huge.log", "pattern": "x" }),
            30,
            &[
                ("unreachable", None, "too large: 16 MB > 8 MB cap"),
                missing,
            ],
        );
        let elsewhere = check_with(
            &conn,
            Kind::Path,
            json!({ "path": "/another/machine.rs" }),
            30,
            &[("unreachable", None, "project root not on this device")],
        );

        assert_eq!(retire_dead(&conn).unwrap(), vec![dead]);
        assert_eq!(reason_of(&conn, dead).as_deref(), Some(NEVER_HELD));
        for kept in [
            young,
            held_once,
            pattern_missing,
            key_missing,
            prohibition,
            never_read,
            too_large,
            elsewhere,
        ] {
            let retired: Option<String> = conn
                .query_row("SELECT retired_at FROM checks WHERE id = ?1", [kept], |r| {
                    r.get(0)
                })
                .unwrap();
            assert!(retired.is_none(), "check {kept} must be kept");
        }
        let (at, why) = retired_by_crag(&conn, dead).unwrap().unwrap();
        assert!(!at.is_empty());
        assert_eq!(why, NEVER_HELD);
        assert_eq!(retired_by_crag(&conn, young).unwrap(), None);
        // A second pass finds nothing more to do.
        assert!(retire_dead(&conn).unwrap().is_empty());
    }

    #[test]
    fn a_judged_check_is_never_retired_by_crag() {
        let conn = ledger();
        let note = save_note(&conn, "a story", None, "decision", None, None).unwrap();
        let draft = CheckDraft {
            claim: "the release build passes".into(),
            kind: Kind::Judged,
            spec: Spec(json!({})),
            label: None,
            reads: vec!["Cargo.toml".into()],
        };
        let id = crate::recall::attach(&conn, note, &draft, &|_| None, None).unwrap();
        conn.execute(
            "UPDATE checks SET created_at = ?1 WHERE id = ?2",
            params![utc_iso_days_ago(60), id],
        )
        .unwrap();
        assert!(retire_dead(&conn).unwrap().is_empty());
    }

    /// The real ledger, through a COPY: set `CRAG_RETIRE_DB` to a copied
    /// `engine.db` (never the live file) and this migrates it and prints how
    /// many checks auto-retire clears.
    #[test]
    #[ignore]
    fn dry_run_retires_the_dead_checks_of_a_ledger_copy() {
        let Ok(path) = std::env::var("CRAG_RETIRE_DB") else {
            eprintln!("CRAG_RETIRE_DB not set; nothing to dry-run");
            return;
        };
        let conn = Connection::open(&path).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let live = |conn: &Connection| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM checks WHERE retired_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let before = live(&conn);
        let retired = retire_dead(&conn).unwrap();
        let after = live(&conn);
        eprintln!(
            "auto-retire on {path}: {} retired, live checks {before} -> {after}",
            retired.len()
        );
        assert_eq!(before - after, retired.len() as i64);
    }
}
