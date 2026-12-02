//! Usage counts, per UTC day: what an opt-in report is made of.
//!
//! Counted inside writes the daemon already makes (a hook's tally, a
//! prompt's delivery), so a hook pays nothing extra. Kept locally whether or
//! not reports are shared: `crag telemetry show` prints the report a day
//! would send, and nothing leaves the machine unless its owner said yes.
//!
//! A report holds counts and ranges only. Never a prompt, a note's text, a
//! path, a project or repository name, or who the user is.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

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

/// Add `n` to `key` for `day`.
pub fn add(conn: &Connection, day: &str, key: &str, n: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO usage_counts (day, key, n) VALUES (?1, ?2, ?3)
         ON CONFLICT(day, key) DO UPDATE SET n = n + ?3",
        params![day, key, n],
    )?;
    Ok(())
}

/// One hook run: its harness and moment, whether it failed, and its time.
pub fn hook_run(
    conn: &Connection,
    harness: &str,
    event: &str,
    failed: bool,
    ms: Option<i64>,
) -> Result<()> {
    let day = today();
    let h = format!("hook\t{harness}\t{event}");
    add(conn, &day, &format!("{h}\truns"), 1)?;
    if failed {
        add(conn, &day, &format!("{h}\tfailed"), 1)?;
    }
    if let Some(ms) = ms {
        add(conn, &day, &format!("{h}\t{}", band(ms)), 1)?;
    }
    Ok(())
}

/// A prompt that put at least one note in front of the agent.
pub fn prompt_with_memory(conn: &Connection) -> Result<()> {
    add(conn, &today(), "memory\twith_memory", 1)
}

/// Whether anything at all was counted for `day`.
pub fn any(conn: &Connection, day: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM usage_counts WHERE day = ?1 LIMIT 1",
            [day],
            |_| Ok(()),
        )
        .optional()
        .unwrap_or(None)
        .is_some())
}

/// Who is reporting: fixed per install, not read from the ledger.
pub struct Reporter<'a> {
    pub install: &'a str,
    pub crag: &'a str,
    pub os: &'a str,
}

/// The report for `day`, exactly as it would be sent.
pub fn report(conn: &Connection, day: &str, who: &Reporter) -> Result<Value> {
    let mut hooks: Map<String, Value> = Map::new();
    let mut with_memory = 0i64;
    let mut prompts = 0i64;
    // A ledger the daemon has not migrated yet has no counts: empty, not an error.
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
                    "runs" | "failed" => e[*what] = json!(n),
                    b if BANDS.iter().any(|(name, _)| *name == b) => e["ms"][b] = json!(n),
                    _ => {}
                }
                if *event == "prompt" && *what == "runs" {
                    prompts += n;
                }
            }
            ["memory", "with_memory"] => with_memory = n,
            _ => {}
        }
    }
    let (shown, used) = notes_shown_and_used(conn, day)?;
    let saves =
        |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [day], |r| r.get(0)).unwrap_or(0)) };
    let ok = saves(
        "SELECT COUNT(*) FROM save_attempts WHERE substr(at, 1, 10) = ?1 AND outcome NOT LIKE 'refused%'",
    )?;
    let refused = saves(
        "SELECT COUNT(*) FROM save_attempts WHERE substr(at, 1, 10) = ?1 AND outcome LIKE 'refused%'",
    )?;
    let replaces = saves(
        "SELECT COUNT(*) FROM note_refs WHERE substr(declared_at, 1, 10) = ?1 AND relation = 'supersedes'",
    )?;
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
        "memory": {
            "prompts": prompts,
            "with_memory": with_memory.min(prompts),
            "notes_shown": shown,
            "notes_used": used,
        },
        "saves": { "ok": ok, "refused": refused, "replaces": replaces },
        "size": { "notes": notes_band(notes), "projects": projects_band(projects) },
    }))
}

fn empty_hook() -> Value {
    let ms: Map<String, Value> = BANDS
        .iter()
        .map(|(b, _)| (b.to_string(), json!(0)))
        .collect();
    json!({ "runs": 0, "failed": 0, "ms": ms })
}

fn known_event(e: &str) -> bool {
    matches!(e, "prompt" | "post-tool")
}

/// A harness name the report may carry: crag's own names are short and
/// plain; anything else (an MCP client's free-form name) is left out.
fn safe_name(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 32
        && h.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The notes first shown to a session on `day`, and how many of them the
/// agent then used in that session: it opened the note whole, saved a note
/// naming it in its refs, or touched a file the note declares.
fn notes_shown_and_used(conn: &Connection, day: &str) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(
                  EXISTS (SELECT 1 FROM tool_calls t
                           WHERE t.session_id = ns.session_id AND t.at >= ns.shown_at
                             AND t.tool LIKE '%crag%'
                             AND (t.subject LIKE '%\"source_id\":' || ns.note_id || '}%'
                               OR t.subject LIKE '%\"source_id\":' || ns.note_id || ',%'
                               OR t.subject LIKE '%\"note\":' || ns.note_id || ',%'
                               OR t.subject LIKE '%\"note\":' || ns.note_id || '}%'))
                  OR EXISTS (SELECT 1 FROM working_set w
                               JOIN note_files f ON f.note_id = ns.note_id AND f.rel = w.path
                              WHERE w.session_id = ns.session_id
                                AND w.touched_at >= ns.shown_at)
                ), 0)
           FROM notes_shown ns
          WHERE substr(ns.shown_at, 1, 10) = ?1",
        [day],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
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
        crag: "1.0.0",
        os: "windows",
    };

    #[test]
    fn a_run_falls_in_one_band() {
        assert_eq!(band(0), "lt100");
        assert_eq!(band(99), "lt100");
        assert_eq!(band(100), "lt250");
        assert_eq!(band(4_999), "lt5000");
        assert_eq!(band(5_000), "ge5000");
    }

    #[test]
    fn a_day_reports_its_hook_runs_bands_and_failures() {
        let conn = ledger();
        hook_run(&conn, "claude-code", "prompt", false, Some(320)).unwrap();
        hook_run(&conn, "claude-code", "prompt", true, Some(6_000)).unwrap();
        hook_run(&conn, "codex", "post-tool", false, Some(40)).unwrap();
        prompt_with_memory(&conn).unwrap();
        let r = report(&conn, &today(), &WHO).unwrap();
        let p = &r["hooks"]["claude-code"]["prompt"];
        assert_eq!(
            (p["runs"].as_i64(), p["failed"].as_i64()),
            (Some(2), Some(1))
        );
        assert_eq!(p["ms"]["lt500"], 1);
        assert_eq!(p["ms"]["ge5000"], 1);
        assert_eq!(p["ms"]["lt100"], 0);
        assert_eq!(r["hooks"]["codex"]["post-tool"]["ms"]["lt100"], 1);
        assert_eq!(r["memory"]["prompts"], 2);
        assert_eq!(r["memory"]["with_memory"], 1);
        assert_eq!(r["size"]["notes"], "0");
    }

    #[test]
    fn a_report_carries_no_free_text() {
        let conn = ledger();
        hook_run(
            &conn,
            "Some Client/1.2 (my laptop)",
            "prompt",
            false,
            Some(10),
        )
        .unwrap();
        let r = report(&conn, &today(), &WHO).unwrap();
        assert!(r["hooks"].as_object().unwrap().is_empty());
        let keys: Vec<&String> = r.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["crag", "day", "hooks", "install", "memory", "os", "saves", "size", "v"]
        );
    }

    #[test]
    fn a_shown_note_counts_as_used_when_its_file_is_touched_or_it_is_opened() {
        let conn = ledger();
        let day = today();
        let at = format!("{day}T10:00:00Z");
        let later = format!("{day}T11:00:00Z");
        for id in [1, 2, 3] {
            conn.execute(
                "INSERT INTO notes_shown (session_id, note_id, shown_at) VALUES ('s', ?1, ?2)",
                params![id, at],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO note_files (note_id, path, rel) VALUES (1, 'D:/r/src/a.rs', 'src/a.rs')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO working_set (session_id, path, tool, touched_at) VALUES ('s', 'src/a.rs', 'Edit', ?1)",
            [&later],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tool_calls (session_id, seq, tool, subject, at)
             VALUES ('s', 1, 'mcp__crag__recall', '{\"source_id\":2}', ?1)",
            [&later],
        )
        .unwrap();
        let r = report(&conn, &day, &WHO).unwrap();
        assert_eq!(r["memory"]["notes_shown"], 3);
        assert_eq!(r["memory"]["notes_used"], 2);
    }
}
