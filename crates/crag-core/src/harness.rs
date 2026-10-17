//! Whether the attachment is still working.
//!
//! crag lives inside three products it does not control. Any of them can ship
//! an update that renames an event or moves a payload field, and neither shows
//! up as an error: the config file still holds a well-formed entry, the binary
//! still exists, the hook still exits zero. crag simply stops being called, or
//! starts being called with a payload it can no longer read.
//!
//! So every hook leaves a mark. Three counters per (harness, event):
//!
//! * **seen** — the hook ran. Zero for an event that is installed means the
//!   harness is not dispatching it, which is what a rename looks like from the
//!   inside.
//! * **understood** — the payload carried what that event needs: a working
//!   directory, and for a post-tool call the name of the tool. Seen climbing
//!   while understood stays flat is what a MOVED FIELD looks like, and it is a
//!   different repair: the declaration changes, not the event name.
//! * **subjectless** — post-tool runs that were understood and carried no
//!   command, no path and no project: a Grep, a TodoWrite, a Task call. Such a
//!   call has nothing for the working set, which is not the same as a payload
//!   crag could not read, so it is counted here and not subtracted from
//!   `understood`.
//! * **errored** — the hook printed `crag: <event> hook failed — <reason>`
//!   instead of doing its job: a ledger it could not open, a payload it could
//!   not read, a daemon that was reached and failed, a panic. Not a daemon
//!   that was down: the hook does that work itself, by design.
//!
//! A tally, never a log. One row per pair, forever, so this costs a bounded
//! dozen rows regardless of how many sessions run — and it is crag counting
//! its own failures (THE-LOOP §4, "When a hook fails"), never observing the
//! user's work.

use anyhow::Result;
use rusqlite::{params, Connection};

/// One (harness, event) pair as the ledger has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sighting {
    pub harness: String,
    pub event: String,
    pub seen: i64,
    pub understood: i64,
    pub subjectless: i64,
    pub errored: i64,
    pub first_seen_at: String,
    pub last_seen_at: String,
    pub last_cwd: Option<String>,
    pub last_session: Option<String>,
    /// Milliseconds every timed run took, summed.
    pub elapsed_ms: i64,
    /// The longest timed run, in milliseconds.
    pub elapsed_max_ms: i64,
    /// How many runs were timed.
    pub elapsed_runs: i64,
}

impl Sighting {
    /// The mean run, in milliseconds; `None` before any run was timed.
    pub fn elapsed_mean_ms(&self) -> Option<i64> {
        (self.elapsed_runs > 0).then(|| self.elapsed_ms / self.elapsed_runs)
    }

    /// A sighting where nothing has ever been understood, though the hook has
    /// run. The payload contract has drifted; the event name has not.
    pub fn is_unreadable(&self) -> bool {
        self.seen > 0 && self.understood == 0
    }
}

/// How much of a payload crag read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// The payload lacked what its event needs.
    NotUnderstood,
    /// The payload carried what its event needs.
    Understood,
    /// Understood, and a tool call with no command, path or project in it.
    Subjectless,
}

/// Record that a hook ran, and how much of what it was handed crag read.
///
/// Best-effort by construction: this returns `Result` so a caller MAY log a
/// failure, but no hook should ever fail because a tally could not be written.
pub fn record(
    conn: &Connection,
    harness: &str,
    event: &str,
    reading: Reading,
    cwd: Option<&str>,
    session: Option<&str>,
    now: &str,
) -> Result<()> {
    let understood = i64::from(reading != Reading::NotUnderstood);
    let subjectless = i64::from(reading == Reading::Subjectless);
    conn.execute(
        "INSERT INTO harness_sightings
             (harness, event, seen, understood, subjectless, first_seen_at, last_seen_at,
              last_cwd, last_session)
         VALUES (?1, ?2, 1, ?3, ?7, ?4, ?4, ?5, ?6)
         ON CONFLICT(harness, event) DO UPDATE SET
             seen         = seen + 1,
             understood   = understood + ?3,
             subjectless  = subjectless + ?7,
             last_seen_at = ?4,
             -- A cwd is only worth overwriting with another cwd: the last
             -- place this event was seen from should not be erased by a
             -- payload that happened to omit it.
             last_cwd     = COALESCE(?5, last_cwd),
             last_session = COALESCE(?6, last_session)",
        params![harness, event, understood, now, cwd, session, subjectless],
    )?;
    Ok(())
}

/// Record that a hook printed its failure line. `first` when the same run's
/// [`record`] never landed — the failure came before it, or writing it failed
/// — so the run is counted as seen here, and as not understood.
pub fn record_error(
    conn: &Connection,
    harness: &str,
    event: &str,
    first: bool,
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO harness_sightings
             (harness, event, seen, understood, errored, first_seen_at, last_seen_at)
         VALUES (?1, ?2, ?3, 0, 1, ?4, ?4)
         ON CONFLICT(harness, event) DO UPDATE SET
             seen         = seen + ?3,
             errored      = errored + 1,
             last_seen_at = ?4",
        params![harness, event, i64::from(first), now],
    )?;
    Ok(())
}

/// Record how long one hook run took, start to finish, against its pair.
/// The row exists by now ([`record`] or [`record_error`] ran first); a run
/// whose row does not is tallied as seen once so the time is not lost.
pub fn record_elapsed(conn: &Connection, harness: &str, event: &str, ms: i64) -> Result<()> {
    let now = crate::store::record::utcnow_iso();
    conn.execute(
        "INSERT INTO harness_sightings
             (harness, event, seen, understood, first_seen_at, last_seen_at,
              elapsed_ms, elapsed_max_ms, elapsed_runs)
         VALUES (?1, ?2, 1, 0, ?4, ?4, ?3, ?3, 1)
         ON CONFLICT(harness, event) DO UPDATE SET
             elapsed_ms     = elapsed_ms + ?3,
             elapsed_max_ms = MAX(elapsed_max_ms, ?3),
             elapsed_runs   = elapsed_runs + 1",
        params![harness, event, ms.max(0), now],
    )?;
    Ok(())
}

/// Every pair the ledger has ever seen, newest activity first.
pub fn all(conn: &Connection) -> Result<Vec<Sighting>> {
    let mut stmt = conn.prepare(
        "SELECT harness, event, seen, understood, subjectless, errored, first_seen_at,
                last_seen_at, last_cwd, last_session, elapsed_ms, elapsed_max_ms, elapsed_runs
           FROM harness_sightings
          ORDER BY last_seen_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Sighting {
            harness: r.get(0)?,
            event: r.get(1)?,
            seen: r.get(2)?,
            understood: r.get(3)?,
            subjectless: r.get(4)?,
            errored: r.get(5)?,
            first_seen_at: r.get(6)?,
            last_seen_at: r.get(7)?,
            last_cwd: r.get(8)?,
            last_session: r.get(9)?,
            elapsed_ms: r.get(10)?,
            elapsed_max_ms: r.get(11)?,
            elapsed_runs: r.get(12)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One pair, or `None` if that event has never been seen from that harness.
pub fn find<'a>(all: &'a [Sighting], harness: &str, event: &str) -> Option<&'a Sighting> {
    all.iter()
        .find(|s| s.harness == harness && s.event == event)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn a_first_sighting_starts_the_tally() {
        let conn = ledger();
        record(
            &conn,
            "cursor",
            "prompt",
            Reading::Understood,
            Some("/repo"),
            Some("s1"),
            "2026-09-05T00:00:00Z",
        )
        .unwrap();
        let got = all(&conn).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].seen, 1);
        assert_eq!(got[0].understood, 1);
        assert_eq!(got[0].first_seen_at, "2026-09-05T00:00:00Z");
        assert_eq!(got[0].last_cwd.as_deref(), Some("/repo"));
    }

    #[test]
    fn a_run_is_timed_and_the_tally_keeps_the_sum_and_the_worst() {
        let conn = ledger();
        record(
            &conn,
            "claude-code",
            "prompt",
            Reading::Understood,
            Some("/r"),
            None,
            "t",
        )
        .unwrap();
        record_elapsed(&conn, "claude-code", "prompt", 300).unwrap();
        record_elapsed(&conn, "claude-code", "prompt", 2_700).unwrap();
        record_elapsed(&conn, "claude-code", "prompt", 600).unwrap();
        let got = all(&conn).unwrap();
        assert_eq!(got.len(), 1, "a tally, not a log");
        assert_eq!(got[0].seen, 1, "timing a run does not count it twice");
        assert_eq!((got[0].elapsed_runs, got[0].elapsed_max_ms), (3, 2_700));
        assert_eq!(got[0].elapsed_mean_ms(), Some(1_200));

        // A run timed before its sighting landed still counts, once.
        record_elapsed(&conn, "codex", "post-tool", 40).unwrap();
        let codex = find(&all(&conn).unwrap(), "codex", "post-tool")
            .cloned()
            .unwrap();
        assert_eq!(
            (codex.seen, codex.elapsed_runs, codex.elapsed_ms),
            (1, 1, 40)
        );
    }

    #[test]
    fn a_pair_stays_one_row_however_often_it_is_seen() {
        // A tally, not a log: a thousand sessions must not be a thousand rows.
        let conn = ledger();
        for i in 0..50 {
            record(
                &conn,
                "codex",
                "post-tool",
                Reading::Understood,
                Some("/r"),
                None,
                &format!("t{i:02}"),
            )
            .unwrap();
        }
        let got = all(&conn).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].seen, 50);
        assert_eq!(
            got[0].first_seen_at, "t00",
            "the first sighting is never overwritten"
        );
        assert_eq!(got[0].last_seen_at, "t49");
    }

    #[test]
    fn a_moved_payload_field_reads_as_seen_but_never_understood() {
        // The whole reason the second counter exists. The event still fires,
        // so nothing about the config looks wrong — but crag has been handed
        // something it cannot read, every single time.
        let conn = ledger();
        for _ in 0..7 {
            record(
                &conn,
                "cursor",
                "post-tool",
                Reading::NotUnderstood,
                Some("/r"),
                None,
                "t",
            )
            .unwrap();
        }
        let got = all(&conn).unwrap();
        assert_eq!((got[0].seen, got[0].understood), (7, 0));
        assert!(got[0].is_unreadable());
    }

    #[test]
    fn a_working_attachment_is_not_reported_as_drifted() {
        let conn = ledger();
        record(
            &conn,
            "claude-code",
            "prompt",
            Reading::Understood,
            None,
            None,
            "t",
        )
        .unwrap();
        record(
            &conn,
            "claude-code",
            "prompt",
            Reading::NotUnderstood,
            None,
            None,
            "t",
        )
        .unwrap();
        let got = all(&conn).unwrap();
        // One unreadable payload among many is a payload, not a drift.
        assert_eq!((got[0].seen, got[0].understood), (2, 1));
        assert!(!got[0].is_unreadable());
    }

    #[test]
    fn a_later_payload_without_a_cwd_does_not_erase_the_last_one() {
        let conn = ledger();
        record(
            &conn,
            "codex",
            "prompt",
            Reading::Understood,
            Some("/repo"),
            Some("s1"),
            "t1",
        )
        .unwrap();
        record(
            &conn,
            "codex",
            "prompt",
            Reading::Understood,
            None,
            None,
            "t2",
        )
        .unwrap();
        let got = all(&conn).unwrap();
        assert_eq!(got[0].last_cwd.as_deref(), Some("/repo"));
        assert_eq!(got[0].last_session.as_deref(), Some("s1"));
        assert_eq!(got[0].last_seen_at, "t2");
    }

    #[test]
    fn a_failure_is_tallied_beside_the_sighting_of_the_same_run() {
        let conn = ledger();
        // The run was sighted, then failed: seen once, errored once.
        record(
            &conn,
            "codex",
            "prompt",
            Reading::Understood,
            None,
            None,
            "t1",
        )
        .unwrap();
        record_error(&conn, "codex", "prompt", false, "t2").unwrap();
        // A run that failed before its sighting landed still counts as seen.
        record_error(&conn, "codex", "prompt", true, "t3").unwrap();
        let got = all(&conn).unwrap();
        assert_eq!((got[0].seen, got[0].understood, got[0].errored), (2, 1, 2));
        assert_eq!(got[0].last_seen_at, "t3");
    }

    #[test]
    fn a_failure_with_no_sighting_yet_starts_the_row() {
        let conn = ledger();
        record_error(&conn, "cursor", "session-start", true, "t").unwrap();
        let got = all(&conn).unwrap();
        assert_eq!((got[0].seen, got[0].understood, got[0].errored), (1, 0, 1));
        assert_eq!(got[0].first_seen_at, "t");
    }

    #[test]
    fn a_call_with_nothing_to_log_is_understood_and_counted_as_subjectless() {
        // A Grep names its tool and nothing else. That is a payload read in
        // full, not a moved field: understood climbs with seen, and the
        // subjectless count says how many of them had nothing to log.
        let conn = ledger();
        record(
            &conn,
            "claude-code",
            "post-tool",
            Reading::Subjectless,
            None,
            None,
            "t",
        )
        .unwrap();
        record(
            &conn,
            "claude-code",
            "post-tool",
            Reading::Understood,
            None,
            None,
            "t",
        )
        .unwrap();
        record(
            &conn,
            "claude-code",
            "post-tool",
            Reading::NotUnderstood,
            None,
            None,
            "t",
        )
        .unwrap();
        let got = all(&conn).unwrap();
        assert_eq!(
            (got[0].seen, got[0].understood, got[0].subjectless),
            (3, 2, 1)
        );
    }

    #[test]
    fn each_event_of_each_harness_is_tallied_apart() {
        let conn = ledger();
        record(
            &conn,
            "cursor",
            "prompt",
            Reading::Understood,
            None,
            None,
            "t",
        )
        .unwrap();
        record(
            &conn,
            "cursor",
            "post-tool",
            Reading::Understood,
            None,
            None,
            "t",
        )
        .unwrap();
        record(
            &conn,
            "codex",
            "prompt",
            Reading::Understood,
            None,
            None,
            "t",
        )
        .unwrap();
        let got = all(&conn).unwrap();
        assert_eq!(got.len(), 3);
        assert!(find(&got, "cursor", "post-tool").is_some());
        assert!(find(&got, "codex", "post-tool").is_none());
    }
}
