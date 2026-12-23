//! Usage counts, per UTC day: what a report is made of, for a computer whose
//! owner said it may send one ([`crate::choice`]).
//!
//! Only what crag can count without judging: runs, failures by the reason
//! crag itself gave, times, notes delivered, searches, saves and refusals.
//! Whether a delivered note helped is not counted: a note shapes an answer
//! in ways no log shows, and a guess would be reported as a fact.
//!
//! Counted inside the one write a hook makes anyway, so it pays nothing
//! extra. Kept locally whether or not reports are sent: `crag telemetry show`
//! prints what a day's would hold.
//!
//! A report holds counts and ranges only. Never a prompt, a note's text, a
//! path, a project or repository name, or who the user is.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};

/// The report's format version.
pub const VERSION: u32 = 1;

/// The bands a hook run's time falls in, upper bound exclusive.
const BANDS: [(&str, i64); 6] = [
    ("lt100", 100),
    ("lt250", 250),
    ("lt500", 500),
    ("lt1000", 1_000),
    ("lt5000", 5_000),
    ("ge5000", i64::MAX),
];

/// Finer bands, reported beside [`BANDS`] as `ms_fine`, so a typical time
/// can be told to tens of milliseconds ("about 320 ms") rather than as a
/// range. Still counts in ranges: no single run's time leaves the machine.
const FINE: [(&str, i64); 13] = [
    ("lt50", 50),
    ("lt100", 100),
    ("lt150", 150),
    ("lt200", 200),
    ("lt250", 250),
    ("lt300", 300),
    ("lt400", 400),
    ("lt500", 500),
    ("lt750", 750),
    ("lt1000", 1_000),
    ("lt2000", 2_000),
    ("lt5000", 5_000),
    ("ge5000", i64::MAX),
];

/// The UTC day of a stored timestamp or of now: `2026-12-02`.
pub fn today() -> String {
    crate::store::stamp::utcnow_iso()[..10].to_string()
}

/// The band a run of `ms` falls in.
pub fn band(ms: i64) -> &'static str {
    BANDS
        .iter()
        .find(|(_, upper)| ms < *upper)
        .map_or("ge5000", |(name, _)| name)
}

/// The finer band a run of `ms` falls in.
pub fn fine_band(ms: i64) -> &'static str {
    FINE.iter()
        .find(|(_, upper)| ms < *upper)
        .map_or("ge5000", |(name, _)| name)
}

/// Add `n` to `key` for `day`.
pub fn add(conn: &Connection, day: &str, key: &str, n: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO usage_counts (day, key, n) VALUES (?1, ?2, ?3)
         ON CONFLICT(day, key) DO UPDATE SET n = n + ?3",
        params![day, key, n],
    )?;
    Ok(())
}

/// Why a hook run failed, as the report names it: read from the reason the
/// hook already printed, never from anything the user or agent wrote.
pub const FAIL_REASONS: [&str; 7] = [
    "timeout",
    "refused",
    "connection",
    "ledger_locked",
    "ledger_error",
    "panicked",
    "other",
];

/// The kind of a hook failure line's reason.
pub fn fail_kind(reason: &str) -> &'static str {
    if reason.contains("did not answer within") {
        "timeout"
    } else if reason.starts_with("daemon refused") || reason.starts_with("the daemon is busy") {
        "refused"
    } else if reason.contains("connection broke") || reason.contains("not understood") {
        "connection"
    } else if reason.starts_with("ledger locked") {
        "ledger_locked"
    } else if reason.starts_with("ledger error") {
        "ledger_error"
    } else if reason == "panicked" {
        "panicked"
    } else {
        "other"
    }
}

/// One hook run: its harness and moment, why it failed if it did, and its time.
pub fn hook_run(
    conn: &Connection,
    harness: &str,
    event: &str,
    failed: Option<&str>,
    ms: Option<i64>,
) -> Result<()> {
    let day = today();
    let h = format!("hook\t{harness}\t{event}");
    add(conn, &day, &format!("{h}\truns"), 1)?;
    if let Some(why) = failed {
        let why = FAIL_REASONS
            .iter()
            .find(|r| **r == why)
            .copied()
            .unwrap_or("other");
        add(conn, &day, &format!("{h}\tfail:{why}"), 1)?;
    }
    if let Some(ms) = ms {
        add(conn, &day, &format!("{h}\t{}", band(ms)), 1)?;
        add(conn, &day, &format!("{h}\tfine:{}", fine_band(ms)), 1)?;
    }
    Ok(())
}

/// A prompt that put at least one note in front of the agent.
pub fn prompt_with_memory(conn: &Connection) -> Result<()> {
    add(conn, &today(), "memory\twith_memory", 1)
}

/// A session's first prompt reached crag.
pub fn session_started(conn: &Connection) -> Result<()> {
    add(conn, &today(), "session\tstarted", 1)
}

/// A session's first prompt opened with memory: where the work stood, or
/// notes on what was asked.
pub fn session_with_memory(conn: &Connection) -> Result<()> {
    add(conn, &today(), "session\twith_memory", 1)
}

/// Notes delivered to one agent that another agent saved.
pub fn notes_crossed(conn: &Connection, n: i64) -> Result<()> {
    add(conn, &today(), "notes\tcrossed", n)
}

/// Recalls counted in memory, so a recall never waits on the ledger's
/// writer: by a hook (it gives a deadline) or by the agent (it chose to
/// search), and how many were ranked by words alone because meaning was not
/// ready. Written to the ledger by [`RecallTally::write`].
#[derive(Default, Debug)]
pub struct RecallTally {
    hook: AtomicI64,
    agent: AtomicI64,
    words_only: AtomicI64,
}

/// What [`RecallTally::write`] wrote, still to be taken off the tally.
#[must_use = "counts written and not taken off the tally are written again"]
#[derive(Debug)]
pub struct Counted([i64; 3]);

impl RecallTally {
    pub fn add(&self, by_hook: bool, words_only: bool) {
        let who = if by_hook { &self.hook } else { &self.agent };
        who.fetch_add(1, Ordering::Relaxed);
        if words_only {
            self.words_only.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn counters(&self) -> [&AtomicI64; 3] {
        [&self.hook, &self.agent, &self.words_only]
    }

    /// Add what was counted to today's counts, in the caller's transaction.
    /// The tally keeps it until [`RecallTally::written`] says that the
    /// transaction was committed, so one that is undone loses no count.
    pub fn write(&self, conn: &Connection) -> Result<Counted> {
        let day = today();
        let counted = self.counters().map(|n| n.load(Ordering::Relaxed));
        for (what, n) in ["hook", "agent", "words_only"].iter().zip(counted) {
            if n > 0 {
                add(conn, &day, &format!("recall\t{what}"), n)?;
            }
        }
        Ok(Counted(counted))
    }

    /// What `counted` holds is in the ledger: take it off the tally.
    pub fn written(&self, counted: Counted) {
        for (n, v) in self.counters().iter().zip(counted.0) {
            n.fetch_sub(v, Ordering::Relaxed);
        }
    }
}

/// Count one hook run whose moment could not be kept, so that nothing in the
/// ledger tells of it: a byte appended to `<home>/telemetry/unreached/<day>`,
/// whose length is the count. Read back by [`unkept`]. The folder has the name an
/// older crag gave it, when what could not be reached was its daemon.
pub fn count_unkept(home: &Path) {
    let dir = home.join("telemetry").join("unreached");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(today()))
    {
        let _ = f.write_all(b".");
    }
}

/// Hook runs on `day` whose moment was not kept.
pub fn unkept(home: &Path, day: &str) -> i64 {
    std::fs::metadata(home.join("telemetry").join("unreached").join(day))
        .map_or(0, |m| m.len() as i64)
}

/// Whether a report of `day` would have anything to say: every table [`report`]
/// counts by day, so an agent that saves notes and runs no hook counts too.
pub fn any(conn: &Connection, day: &str) -> bool {
    [
        ("usage_counts", "day"),
        ("save_attempts", "at"),
        ("notes_shown", "shown_at"),
        ("note_refs", "declared_at"),
    ]
    .iter()
    .any(|(table, column)| {
        let sql = format!("SELECT 1 FROM {table} WHERE substr({column}, 1, 10) = ?1 LIMIT 1");
        conn.query_row(&sql, [day], |_| Ok(()))
            .optional()
            .is_ok_and(|found| found.is_some())
    })
}

/// Who is reporting, and what was counted outside the ledger.
pub struct Reporter<'a> {
    pub install: &'a str,
    pub crag: &'a str,
    pub os: &'a str,
    /// Hook runs whose moment was not kept ([`unkept`]). The report has always
    /// called them `unreached`.
    pub unreached: i64,
}

/// The save refusals a report names, as `save_attempts` records them.
const REFUSALS: [(&str, &str); 5] = [
    ("refused_malformed", "malformed"),
    ("refused_no_line", "no_refs_line"),
    ("refused_bad_ref", "bad_ref"),
    ("refused_bad_file", "bad_file"),
    ("refused_undeclared", "undeclared"),
];

/// The report for `day`, exactly as it would be sent. Every number is a
/// count of something crag did or recorded; nothing is inferred from what
/// anyone wrote.
pub fn report(conn: &Connection, day: &str, who: &Reporter) -> Result<Value> {
    let mut hooks: Map<String, Value> = Map::new();
    let mut with_memory = 0i64;
    let mut prompts = 0i64;
    let (mut sessions, mut sessions_with_memory, mut crossed) = (0i64, 0i64, 0i64);
    let mut recall = json!({ "hook": 0, "agent": 0, "words_only": 0 });
    // A ledger that is not brought up to date yet has no counts: empty, not an error.
    let rows = match conn.prepare("SELECT key, n FROM usage_counts WHERE day = ?1 ORDER BY key") {
        Ok(mut stmt) => stmt
            .query_map([day], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?,
        Err(_) => Vec::new(),
    };
    for (key, n) in rows {
        let parts: Vec<&str> = key.split('\t').collect();
        match parts.as_slice() {
            ["hook", harness, event, what] if known_event(event) && safe_name(harness) => {
                let e = hooks
                    .entry(harness.to_string())
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .expect("built as an object")
                    .entry(event.to_string())
                    .or_insert_with(empty_hook);
                match *what {
                    "runs" => e["runs"] = json!(n),
                    b if BANDS.iter().any(|(name, _)| *name == b) => e["ms"][b] = json!(n),
                    f if f
                        .strip_prefix("fine:")
                        .is_some_and(|b| FINE.iter().any(|(name, _)| *name == b)) =>
                    {
                        e["ms_fine"][&f[5..]] = json!(n)
                    }
                    f => {
                        if let Some(r) =
                            f.strip_prefix("fail:").filter(|r| FAIL_REASONS.contains(r))
                        {
                            e["failed"][r] = json!(n);
                        }
                    }
                }
                if *event == "prompt" && *what == "runs" {
                    prompts += n;
                }
            }
            ["memory", "with_memory"] => with_memory = n,
            ["session", "started"] => sessions = n,
            ["session", "with_memory"] => sessions_with_memory = n,
            ["notes", "crossed"] => crossed = n,
            ["recall", k @ ("hook" | "agent" | "words_only")] => recall[*k] = json!(n),
            _ => {}
        }
    }
    let count = |sql: &str| -> i64 { conn.query_row(sql, [day], |r| r.get(0)).unwrap_or(0) };
    let shown = count(
        "SELECT COUNT(*) FROM notes_shown WHERE note_id > 0 AND substr(shown_at, 1, 10) = ?1",
    );
    let mut refused = Map::new();
    for (outcome, name) in REFUSALS {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM save_attempts WHERE substr(at, 1, 10) = ?1 AND outcome = ?2",
                params![day, outcome],
                |r| r.get(0),
            )
            .unwrap_or(0);
        refused.insert(name.to_string(), json!(n));
    }
    let saved = count(
        "SELECT COUNT(*) FROM save_attempts WHERE substr(at, 1, 10) = ?1 AND outcome NOT LIKE 'refused%'",
    );
    let replaces = count(
        "SELECT COUNT(*) FROM note_refs WHERE substr(declared_at, 1, 10) = ?1 AND relation = 'supersedes'",
    );
    let notes: i64 = conn.query_row(
        "SELECT COUNT(*) FROM insights
          WHERE status = 'active' AND superseded_by IS NULL AND origin = 'ledger'",
        [],
        |r| r.get(0),
    )?;
    let projects: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT project) FROM insights
          WHERE origin = 'ledger' AND project IS NOT NULL AND project != ''",
        [],
        |r| r.get(0),
    )?;
    Ok(json!({
        "v": VERSION,
        "install": who.install,
        "day": day,
        "crag": who.crag,
        "os": who.os,
        "hooks": hooks,
        "unreached": who.unreached,
        "memory": {
            "prompts": prompts,
            "with_memory": with_memory.min(prompts),
            "notes_shown": shown,
            "sessions": sessions,
            "sessions_with_memory": sessions_with_memory.min(sessions),
            "crossed": crossed.min(shown),
        },
        "recall": recall,
        "saves": { "saved": saved, "replaces": replaces, "refused": refused },
        "size": { "notes": notes_band(notes), "projects": projects_band(projects) },
    }))
}

/// A whole report with made-up numbers, for a person who is asked whether
/// reports may go. It is counted and put together the way a real one is, from
/// a small ledger in memory, so it has every field a real one has.
pub fn example(who: &Reporter) -> Result<Value> {
    let conn = Connection::open_in_memory()?;
    crate::store::schema::ensure(&conn)?;
    for ms in [90, 120, 180, 180, 240, 320, 410] {
        hook_run(&conn, "claude-code", "prompt", None, Some(ms))?;
    }
    hook_run(&conn, "claude-code", "prompt", Some("timeout"), Some(5_200))?;
    for ms in [20, 30, 30, 40, 60] {
        hook_run(&conn, "claude-code", "pre-tool", None, Some(ms))?;
        hook_run(&conn, "claude-code", "post-tool", None, Some(ms))?;
    }
    for _ in 0..2 {
        session_started(&conn)?;
        session_with_memory(&conn)?;
    }
    for _ in 0..5 {
        prompt_with_memory(&conn)?;
    }
    notes_crossed(&conn, 2)?;
    add(&conn, &today(), "recall	hook", 8)?;
    add(&conn, &today(), "recall	agent", 3)?;
    let at = crate::store::stamp::utcnow_iso();
    for note in 1..=6 {
        conn.execute(
            "INSERT INTO notes_shown (session_id, note_id, shown_at) VALUES ('example', ?1, ?2)",
            params![note, at],
        )?;
    }
    for outcome in ["refs", "none", "refused_malformed"] {
        conn.execute(
            "INSERT INTO save_attempts (at, outcome) VALUES (?1, ?2)",
            params![at, outcome],
        )?;
    }
    conn.execute(
        "INSERT INTO note_refs (note_id, ref_id, relation, declared_at)
         VALUES (2, 1, 'supersedes', ?1)",
        [&at],
    )?;
    let mut example = report(&conn, &today(), who)?;
    // The ledger in memory holds no notes; the ranges are those of one that does.
    example["size"]["notes"] = json!(notes_band(40));
    example["size"]["projects"] = json!(projects_band(3));
    Ok(example)
}

fn empty_hook() -> Value {
    let ms: Map<String, Value> = BANDS
        .iter()
        .map(|(b, _)| (b.to_string(), json!(0)))
        .collect();
    let failed: Map<String, Value> = FAIL_REASONS
        .iter()
        .map(|r| (r.to_string(), json!(0)))
        .collect();
    let ms_fine: Map<String, Value> = FINE
        .iter()
        .map(|(b, _)| (b.to_string(), json!(0)))
        .collect();
    json!({ "runs": 0, "failed": failed, "ms": ms, "ms_fine": ms_fine })
}

fn known_event(e: &str) -> bool {
    matches!(e, "prompt" | "pre-tool" | "post-tool")
}

/// A harness name the report may carry: crag's own names are short and
/// plain; anything else (an MCP client's free-form name) is left out.
fn safe_name(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 32
        && h.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn notes_band(n: i64) -> &'static str {
    match n {
        0 => "0",
        1..=9 => "1-9",
        10..=99 => "10-99",
        100..=999 => "100-999",
        1_000..=9_999 => "1000-9999",
        _ => "10000+",
    }
}

fn projects_band(n: i64) -> &'static str {
    match n {
        0 => "0",
        1 => "1",
        2..=5 => "2-5",
        6..=20 => "6-20",
        _ => "21+",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    const WHO: Reporter<'static> = Reporter {
        install: "0123456789abcdef0123456789abcdef",
        crag: "1.0.6",
        os: "windows",
        unreached: 3,
    };

    #[test]
    fn a_run_falls_in_one_band() {
        assert_eq!(band(0), "lt100");
        assert_eq!(band(99), "lt100");
        assert_eq!(band(100), "lt250");
        assert_eq!(band(4_999), "lt5000");
        assert_eq!(band(5_000), "ge5000");
        assert_eq!(fine_band(0), "lt50");
        assert_eq!(fine_band(299), "lt300");
        assert_eq!(fine_band(300), "lt400");
        assert_eq!(fine_band(1_999), "lt2000");
        assert_eq!(fine_band(5_000), "ge5000");
    }

    #[test]
    fn a_failure_is_named_by_the_reason_crag_gave() {
        assert_eq!(fail_kind("the daemon did not answer within 5 s"), "timeout");
        assert_eq!(fail_kind("daemon refused: no such ledger"), "refused");
        assert_eq!(fail_kind("the daemon connection broke (Io)"), "connection");
        assert_eq!(fail_kind("ledger locked"), "ledger_locked");
        assert_eq!(fail_kind("ledger error: disk I/O error"), "ledger_error");
        assert_eq!(fail_kind("panicked"), "panicked");
        assert_eq!(fail_kind("something new"), "other");
    }

    #[test]
    fn a_day_reports_runs_bands_failures_by_reason_and_recalls() {
        let conn = ledger();
        hook_run(&conn, "claude-code", "prompt", None, Some(320)).unwrap();
        hook_run(&conn, "claude-code", "prompt", Some("timeout"), Some(6_000)).unwrap();
        hook_run(&conn, "claude-code", "prompt", Some("made up"), None).unwrap();
        hook_run(&conn, "codex", "post-tool", None, Some(40)).unwrap();
        prompt_with_memory(&conn).unwrap();
        let tally = RecallTally::default();
        tally.add(true, false);
        tally.add(false, true);
        tally.add(false, false);
        // One written in a transaction that is then undone is not lost.
        let undone = conn.unchecked_transaction().unwrap();
        let _ = tally.write(&undone).unwrap();
        drop(undone);
        let counted = tally.write(&conn).unwrap();
        tally.written(counted);
        let counted = tally.write(&conn).unwrap();
        tally.written(counted);
        let r = report(&conn, &today(), &WHO).unwrap();
        let p = &r["hooks"]["claude-code"]["prompt"];
        assert_eq!(p["runs"], 3);
        assert_eq!(p["failed"]["timeout"], 1);
        assert_eq!(p["failed"]["other"], 1);
        assert_eq!(p["failed"]["panicked"], 0);
        assert_eq!(p["ms"]["lt500"], 1);
        assert_eq!(p["ms"]["ge5000"], 1);
        assert_eq!(p["ms_fine"]["lt400"], 1);
        assert_eq!(p["ms_fine"]["ge5000"], 1);
        assert_eq!(p["ms_fine"]["lt300"], 0);
        assert_eq!(r["hooks"]["codex"]["post-tool"]["ms"]["lt100"], 1);
        assert_eq!(r["memory"]["prompts"], 3);
        assert_eq!(r["memory"]["with_memory"], 1);
        assert_eq!(
            r["recall"],
            json!({ "hook": 1, "agent": 2, "words_only": 1 })
        );
        assert_eq!(r["unreached"], 3);
        assert_eq!(r["size"]["notes"], "0");
    }

    #[test]
    fn a_report_carries_no_free_text() {
        let conn = ledger();
        hook_run(
            &conn,
            "Some Client/1.2 (my laptop)",
            "prompt",
            None,
            Some(10),
        )
        .unwrap();
        let r = report(&conn, &today(), &WHO).unwrap();
        assert!(r["hooks"].as_object().unwrap().is_empty());
        // Which keys, not their order.
        let mut keys: Vec<&String> = r.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "crag",
                "day",
                "hooks",
                "install",
                "memory",
                "os",
                "recall",
                "saves",
                "size",
                "unreached",
                "v"
            ]
        );
    }

    #[test]
    fn the_example_has_every_field_a_report_can_have() {
        let example = example(&WHO).unwrap();
        for event in ["prompt", "pre-tool", "post-tool"] {
            let hook = &example["hooks"]["claude-code"][event];
            assert_eq!(keys(hook), keys(&empty_hook()), "{event}");
            assert!(hook["runs"].as_i64() > Some(0), "{event}");
        }
        let mut real = report(&ledger(), &today(), &WHO).unwrap();
        real["hooks"] = example["hooks"].clone();
        assert_eq!(keys(&example), keys(&real));
        assert_eq!(example["memory"]["notes_shown"], 6);
        assert_eq!(example["saves"]["saved"], 2);
    }

    /// The path of every field, at any depth.
    fn keys(v: &Value) -> Vec<String> {
        let Some(map) = v.as_object() else {
            return vec![String::new()];
        };
        let below = |(k, v)| keys(v).into_iter().map(move |rest| format!("{k}/{rest}"));
        map.iter().flat_map(below).collect()
    }

    #[test]
    fn a_day_with_only_a_save_has_something_to_say() {
        let conn = ledger();
        assert!(!any(&conn, "2026-12-20"));
        conn.execute(
            "INSERT INTO save_attempts (at, outcome) VALUES ('2026-12-20T10:00:00Z', 'none')",
            [],
        )
        .unwrap();
        assert!(any(&conn, "2026-12-20") && !any(&conn, "2026-12-21"));
        assert!(!any(&Connection::open_in_memory().unwrap(), "2026-12-20"));
    }

    #[test]
    fn saves_are_counted_by_outcome() {
        let conn = ledger();
        let at = format!("{}T10:00:00Z", today());
        for o in [
            "refs",
            "none",
            "refused_malformed",
            "refused_bad_file",
            "refused_bad_file",
        ] {
            conn.execute(
                "INSERT INTO save_attempts (at, outcome) VALUES (?1, ?2)",
                params![at, o],
            )
            .unwrap();
        }
        let r = report(&conn, &today(), &WHO).unwrap();
        assert_eq!(r["saves"]["saved"], 2);
        assert_eq!(r["saves"]["refused"]["malformed"], 1);
        assert_eq!(r["saves"]["refused"]["bad_file"], 2);
        assert_eq!(r["saves"]["refused"]["no_refs_line"], 0);
    }

    #[test]
    fn a_run_with_no_daemon_is_counted_in_a_file() {
        let home = std::env::temp_dir().join(format!("crag-unreached-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(unkept(&home, &today()), 0);
        count_unkept(&home);
        count_unkept(&home);
        assert_eq!(unkept(&home, &today()), 2);
        let _ = std::fs::remove_dir_all(&home);
    }
}
