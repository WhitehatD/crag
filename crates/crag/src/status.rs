//! `crag status`: what this machine's crag is doing, read without the agent.
//!
//! One screen, read-only: the binary, the ledger and its schema version,
//! whether the daemon answers, what the memory holds and how much of it has
//! a check, and per harness and moment how often the hooks ran, how often
//! they failed and how long they took. Nothing here writes; a ledger that
//! cannot be opened is said, and the rest still prints.

use anyhow::Result;
use std::path::Path;

/// Notes every section of which is answered.
fn accounted(conn: &rusqlite::Connection) -> anyhow::Result<i64> {
    let mut stmt = conn.prepare(
        "SELECT id, content FROM insights
          WHERE status = 'active' AND superseded_by IS NULL AND origin = 'ledger'",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut n = 0;
    for (id, text) in rows {
        let sections: Vec<_> = crag_core::instruction::section::split(&text)
            .into_iter()
            .filter(|s| !s.statements.is_empty())
            .collect();
        let done = crag_core::instruction::site::answered(conn, id, &sections)?;
        if sections.iter().all(|s| done.contains(&s.hash)) {
            n += 1;
        }
    }
    Ok(n)
}

/// Print the status of the ledger at `db` and the daemon at `daemon_url`.
pub fn run(db: &Path, daemon_url: &str) -> Result<i32> {
    print!("{}", render(db, daemon_url));
    Ok(0)
}

fn render(db: &Path, daemon_url: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("crag {}\n", env!("CARGO_PKG_VERSION")));
    out.push_str(&format!("ledger    {}\n", crag_core::paths::slash(db)));

    match daemon_health(daemon_url) {
        Some(h) => {
            let same = h["db_path"]
                .as_str()
                .map(|p| same_file(Path::new(p), db))
                .unwrap_or(false);
            out.push_str(&format!(
                "daemon    {daemon_url} answers, version {}, up {}{}\n",
                h["version"].as_str().unwrap_or("?"),
                uptime(h["uptime_seconds"].as_u64().unwrap_or(0)),
                if same {
                    String::new()
                } else {
                    format!(
                        ", serving another ledger: {}",
                        h["db_path"].as_str().unwrap_or("?")
                    )
                }
            ));
        }
        None => out.push_str(&format!(
            "daemon    {daemon_url} does not answer: memory is not delivered until it runs\n"
        )),
    }

    let conn =
        match rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        {
            Ok(c) => c,
            Err(e) => {
                out.push_str(&format!("          the ledger cannot be opened: {e}\n"));
                return out;
            }
        };
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let version = crag_core::store::schema::user_version(&conn).unwrap_or(0);
    let latest = crag_core::store::schema::latest();
    out.push_str(&format!(
        "schema    v{version}{}\n",
        if version < latest {
            format!(", v{latest} on the daemon's next start")
        } else {
            String::new()
        }
    ));

    let notes = n("SELECT COUNT(*) FROM insights
                    WHERE status = 'active' AND superseded_by IS NULL AND origin = 'ledger'");
    let checked = n("SELECT COUNT(DISTINCT c.insight_id) FROM checks c
                       JOIN insights i ON i.id = c.insight_id
                      WHERE c.retired_at IS NULL AND i.status = 'active'
                        AND i.superseded_by IS NULL AND i.origin = 'ledger'");
    let files = n("SELECT COUNT(*) FROM insights WHERE origin = 'repo' AND status = 'active'");
    let live = n("SELECT COUNT(*) FROM checks WHERE retired_at IS NULL");
    let trusted = n(
        "SELECT COUNT(*) FROM checks WHERE retired_at IS NULL AND trust = 'trusted'
                       AND kind != 'judged'",
    );
    let judged = n("SELECT COUNT(*) FROM checks WHERE retired_at IS NULL AND kind = 'judged'");
    let readable = live - judged;
    // A note is accounted for once every statement of every section of its
    // story, as it stands, has a verdict: a check or a type. Worked out from
    // the answers (`site::answered`), the rule `propose` and recall use, so
    // the count never disagrees with what is owed.
    let answered = accounted(&conn).unwrap_or(0);
    out.push_str(&format!(
        "\nmemory    {} · {} accounted for ({}) · {} with a check · {}\n",
        crag_core::verdict::plural(notes as usize, "note"),
        answered,
        percent(answered, notes),
        checked,
        crag_core::verdict::plural(files as usize, "instruction file"),
    ));
    out.push_str(&format!(
        "checks    {} live · {} of {} crag reads trusted · {} the agent answers\n",
        live, trusted, readable, judged
    ));
    // FIDELITY: whether each placed check means what its statement means
    // (crag_core::fidelity). A fault is a check that does not answer its
    // statement; a warning is said beside it.
    if let Ok(a) = crag_core::fidelity::audit(&conn) {
        out.push_str(&format!(
            "fidelity  {} placed checks · {} do not mean what their statement means · {} to look at
",
            a.placed, a.faults, a.warnings
        ));
    }
    // REVIEWED: a check an agent was shown beside its statement and kept.
    // Recorded, never judged (crag_core::store::acted::reviews).
    if let Ok(r) = crag_core::store::acted::reviews(&conn) {
        out.push_str(&format!(
            "reviewed  {} of {} live checks shown to an agent beside their statement · {} no session has needed yet
",
            r.reviewed,
            r.reviewed + r.unreviewed,
            r.unreviewed
        ));
    }
    if let Ok(store) = crag_core::store::Store::open_readonly(db) {
        if let Ok(t) = crag_core::store::acted::tally(&store, &crag_core::device_id(db)) {
            out.push_str(&loop_line(&t));
        }
    }

    out.push_str("\nhooks     harness      moment      runs   failed  mean   worst\n");
    let rows = crag_core::harness::all(&conn).unwrap_or_default();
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
    out
}

fn daemon_health(url: &str) -> Option<serde_json::Value> {
    ureq::get(&format!("{url}/health"))
        .timeout(std::time::Duration::from_secs(2))
        .call()
        .ok()?
        .into_json()
        .ok()
}

fn same_file(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        crag_core::paths::slash(p.canonicalize().unwrap_or_else(|_| p.to_path_buf())).to_lowercase()
    };
    norm(a) == norm(b)
}

fn percent(part: i64, whole: i64) -> String {
    if whole == 0 {
        "0%".into()
    } else {
        format!("{}%", part * 100 / whole)
    }
}

fn uptime(secs: u64) -> String {
    match secs {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s if s < 172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
}

/// The loop in two lines: what reached a session and what followed, and what
/// asks for action that no session has been shown.
fn loop_line(t: &crag_core::store::acted::Tally) -> String {
    let followed: Vec<String> = t
        .acted
        .iter()
        .map(|(f, n)| format!("{n} {}", f.as_str()))
        .collect();
    let mut out = format!(
        "\nloop      {} delivered · {} acted on{} · {} open\n",
        crag_core::verdict::plural(t.delivered, "fact"),
        t.acted_total(),
        if followed.is_empty() {
            String::new()
        } else {
            format!(" ({})", followed.join(", "))
        },
        t.open.len(),
    );
    out.push_str(&format!(
        "          {} asking for action, never shown to a session: `crag pending`\n",
        t.unseen.len()
    ));
    out
}

/// `crag pending`: every check whose fact asks for action, open ones first,
/// then the ones no session has heard. `--project` narrows it.
pub fn pending(db: &Path, project: Option<&str>) -> Result<i32> {
    let store = crag_core::store::Store::open_readonly(db)?;
    let t = crag_core::store::acted::tally(&store, &crag_core::device_id(db))?;
    let keep =
        |p: &crag_core::store::acted::Pending| project.is_none() || p.project.as_deref() == project;
    let mut n = 0;
    for (title, list) in [
        ("delivered, nothing followed yet", &t.open),
        ("never shown to a session", &t.unseen),
    ] {
        let rows: Vec<_> = list.iter().filter(|p| keep(p)).collect();
        if rows.is_empty() {
            continue;
        }
        println!("{title} ({})", rows.len());
        for p in rows {
            n += 1;
            println!(
                "  {:<9} #{:<5} note #{:<5} {:<14} {}",
                p.fact.heading(),
                p.check_id,
                p.source_id,
                p.project.as_deref().unwrap_or("-"),
                crag_core::verdict::clip(&crag_core::verdict::one_line(&p.claim), 90)
            );
        }
    }
    if n == 0 {
        println!("nothing asks for action");
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reads_a_ledger_and_says_when_the_daemon_is_down() {
        let dir = std::env::temp_dir().join(format!("crag-status-cmd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        crag_core::save_note(&conn, "a note", Some("p"), "decision", None, None).unwrap();
        crag_core::harness::record(
            &conn,
            "claude-code",
            "prompt",
            crag_core::harness::Reading::Understood,
            Some("/r"),
            None,
            "t",
        )
        .unwrap();
        crag_core::harness::record_elapsed(&conn, "claude-code", "prompt", 420).unwrap();
        drop(conn);
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", free.local_addr().unwrap());
        drop(free);

        let out = render(&db, &url);
        assert!(
            out.starts_with(&format!("crag {}\n", env!("CARGO_PKG_VERSION"))),
            "{out}"
        );
        assert!(
            out.contains("does not answer: memory is not delivered"),
            "{out}"
        );
        assert!(
            out.contains(&format!(
                "schema    v{}\n",
                crag_core::store::schema::latest()
            )),
            "{out}"
        );
        assert!(
            out.contains("memory    1 note · 0 accounted for (0%) · 0 with a check"),
            "{out}"
        );
        assert!(
            out.contains("          claude-code  prompt           1       0  420 ms 420 ms"),
            "{out}"
        );
    }

    #[test]
    fn status_says_what_it_could_not_open_and_still_prints_the_rest() {
        let out = render(Path::new("/nowhere/at/all/engine.db"), "http://127.0.0.1:9");
        assert!(out.contains("the ledger cannot be opened"), "{out}");
        assert!(
            out.contains("daemon    http://127.0.0.1:9 does not answer"),
            "{out}"
        );
    }
}
