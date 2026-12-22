//! `crag status`: what this machine's crag is doing, read without the agent.
//!
//! One screen, read-only: the binary, the ledger, its size and its schema
//! version, what waits to be put in its place, what the memory holds and what
//! relations agents declared on it, and per harness and moment how often the
//! hooks ran, how often they failed and how long they took. Nothing runs
//! between two calls, so there is nothing to ask but the files. Nothing here
//! writes; a ledger that cannot be opened is said, and the rest still prints.

use anyhow::Result;
use crag_core::store::open;
use std::path::Path;
use std::time::Duration;

/// Print the status of the ledger at `db`.
pub fn run(db: &Path) -> Result<i32> {
    print!("{}", render(db));
    Ok(0)
}

fn render(db: &Path) -> String {
    let mut out = String::new();
    out.push_str(&format!("crag {}\n", env!("CARGO_PKG_VERSION")));
    out.push_str(&format!("ledger    {}\n", crag_core::paths::slash(db)));
    if !db.exists() {
        out.push_str("          not there yet: the first session makes it\n");
        return out;
    }
    let ledger = match open::open(db, open::Who::Hook) {
        Ok(o) => o,
        Err(e) => {
            out.push_str(&format!("          it cannot be opened: {e:#}\n"));
            return out;
        }
    };
    let conn = &ledger.conn;
    let bytes = std::fs::metadata(db).map_or(0, |m| m.len());
    out.push_str(&format!(
        "          {} MB{}\n",
        bytes.div_ceil(1 << 20),
        match ledger.keeps {
            true => "",
            false => "; it can only be read, so nothing new is kept",
        }
    ));
    out.push_str(&format!("running   {}\n", at_work(conn, db)));
    let today = crag_core::usage::today();
    match crag_core::usage::unkept(&crate::crag_home(), &today) {
        0 => {}
        n => out.push_str(&format!(
            "          {} today could not be kept: the ledger was not to be written to in time\n",
            crag_core::words::plural(n as usize, "moment")
        )),
    }
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let version = crag_core::store::schema::user_version(conn).unwrap_or(0);
    let latest = crag_core::store::schema::latest();
    out.push_str(&format!(
        "schema    v{version}{}\n",
        if version < latest {
            format!(", v{latest} once `crag tidy` has run")
        } else {
            String::new()
        }
    ));
    if let Some(line) = crate::moving::said(&conn, db) {
        out.push_str(&format!("moving    {line}\n"));
    }

    let notes = n("SELECT COUNT(*) FROM insights
                    WHERE status = 'active' AND superseded_by IS NULL AND origin = 'ledger'");
    let replaced = n("SELECT COUNT(*) FROM insights WHERE superseded_by IS NOT NULL");
    let declared = n("SELECT COUNT(*) FROM note_refs WHERE declared_at IS NOT NULL");
    let replaces = n(
        "SELECT COUNT(*) FROM note_refs WHERE declared_at IS NOT NULL
                       AND relation = 'supersedes'",
    );
    let with_files = n("SELECT COUNT(DISTINCT note_id) FROM note_files");
    out.push_str(&format!(
        "\nmemory    {} · {} replaced · {} with declared files\n",
        crag_core::words::plural(notes as usize, "note"),
        replaced,
        with_files
    ));
    out.push_str(&format!(
        "relations {} declared by agents · {} of them replace a note\n",
        declared, replaces
    ));

    out.push_str("\nhooks     harness      moment      runs   failed  mean   worst\n");
    let rows = crag_core::harness::all(conn).unwrap_or_default();
    let mut any = false;
    for s in rows
        .iter()
        .filter(|s| s.event == "prompt" || s.event == "post-tool")
    {
        any = true;
        let (mean, worst) = match s.elapsed_mean_ms() {
            Some(m) => (format!("{m} ms"), format!("{} ms", s.elapsed_max_ms)),
            None => ("-".into(), "-".into()),
        };
        out.push_str(&format!(
            "          {:<12} {:<11} {:>6} {:>7}  {:<6} {}\n",
            s.harness, s.event, s.seen, s.errored, mean, worst
        ));
    }
    if !any {
        out.push_str("          no hook has run yet: run `crag init`, then start a session\n");
    }

    // Per agent: what its own files say about running crag (read, not
    // guessed: crate::gates), and when crag's prompt hook last ran from it.
    let home = crate::home_dir();
    let mut header = false;
    for h in crate::harness::Harness::ALL {
        if !h.is_present(&home) || !hooked(h, &home) {
            continue;
        }
        if !header {
            out.push_str(
                "\nagents    what each agent's own settings say, and when crag last ran in it\n",
            );
            header = true;
        }
        let folders = recent_folders(conn, h.name());
        let last = rows
            .iter()
            .find(|s| s.harness == h.name() && s.event == "prompt")
            .map(|s| s.last_seen_at.clone());
        let ran = match &last {
            Some(at) => format!(
                "prompt hook last ran {}",
                at[..16.min(at.len())].replace('T', " ")
            ),
            None => "prompt hook has never run".to_string(),
        };
        let saved = last_save(conn, h.name())
            .map(|at| {
                format!(
                    ", last save through MCP {}",
                    at[..16.min(at.len())].replace('T', " ")
                )
            })
            .unwrap_or_default();
        out.push_str(&format!("  {:<14} {ran}{saved}\n", h.name()));
        for f in crate::gates::check(h.name(), &home, &folders) {
            out.push_str(&format!(
                "  {:<14} {} {}\n",
                "",
                if f.ok { "ok " } else { "!! " },
                f.line
            ));
        }
    }
    out
}

/// The connected agents and what their own settings say, as a report sends
/// it: `{agent: {blocked: {code: count}}}`.
pub(crate) fn agent_checks(conn: &rusqlite::Connection) -> serde_json::Value {
    let home = crate::home_dir();
    let agents: Vec<(&str, Vec<String>)> = crate::harness::Harness::ALL
        .into_iter()
        .filter(|h| h.is_present(&home) && hooked(*h, &home))
        .map(|h| (h.name(), recent_folders(conn, h.name())))
        .collect();
    crate::gates::report(&home, &agents)
}

/// Whether crag's hooks are written in `h`'s hook config.
fn hooked(h: crate::harness::Harness, home: &Path) -> bool {
    std::fs::read_to_string(h.config_path(home))
        .is_ok_and(|t| t.contains("crag") && t.contains(" hook "))
}

/// When `harness` last saved a note through crag's MCP server: proof the
/// agent loaded and may call it. MCP clients name themselves; Codex's says
/// codex-mcp-client.
fn last_save(conn: &rusqlite::Connection, harness: &str) -> Option<String> {
    conn.query_row(
        "SELECT max(at) FROM save_attempts WHERE harness = ?1 OR harness LIKE ?1 || '-%'",
        [harness],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

/// The working folders crag saw `harness` in over the last 14 days, most
/// recent first, at most five: where per-folder trust matters.
fn recent_folders(conn: &rusqlite::Connection, harness: &str) -> Vec<String> {
    let since = crag_core::store::stamp::utc_iso_days_ago(14);
    crag_core::observe::folders_of(conn, harness, &since, 5).unwrap_or_default()
}

/// What runs on this machine: nothing between two calls, but for `crag tidy` now
/// and then. When it last did, what went wrong, and what waits for it.
fn at_work(conn: &rusqlite::Connection, db: &Path) -> String {
    let (now, failure) = crate::tidy::last_failure(db);
    if now {
        return "`crag tidy`, at low priority; nothing else between calls".into();
    }
    let mut said = String::from("nothing between calls");
    match crate::tidy::since_last(db) {
        Some(ago) => said.push_str(&format!("; tidied {} ago", ago_words(ago))),
        None => said.push_str("; never tidied yet"),
    }
    let unread = crag_core::index::notes::unread_count(conn).unwrap_or(0);
    if unread > 0 {
        said.push_str(&format!(
            "; the encoder has yet to read {}",
            crag_core::words::plural(unread as usize, "note")
        ));
    }
    if !failure.is_empty() {
        said.push_str(&format!("\n          {failure}"));
    }
    said
}

fn ago_words(ago: Duration) -> String {
    match ago.as_secs() {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s if s < 172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ledger_is_told_of_without_asking_any_process() {
        let dir = std::env::temp_dir().join(format!("crag-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        assert!(render(&db).contains("not there yet"));
        assert!(!db.exists(), "looking makes nothing");
        let o = open::open(&db, open::Who::Bridge).unwrap();
        crag_core::save_note(&o.conn, "the kettle is blue", None, "decision", None, None).unwrap();
        crag_core::index::settle(&o.conn).unwrap();
        let said = render(&db);
        assert!(
            said.contains("nothing between calls; never tidied yet; the encoder has yet to read 1"),
            "{said}"
        );
        assert!(said.contains("memory    1 note"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
