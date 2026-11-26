//! `crag replay`: run the whole model over a ledger's history and say how
//! it does, on a COPY of the ledger so nothing live is touched.
//!
//! 1. Every Claude Code transcript under `--transcripts` is imported into the
//!    copy's observation stream at the times its events were seen.
//! 2. What crag says about time, `later:` lines from declared links, is set
//!    against what the ledger recorded: each note replaced by a newer one.
//! 3. How agents use the refs line, from every save attempt.
//!
//! Read-only for the live ledger: the copy is made with `VACUUM INTO`
//! and every write goes to it.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

pub fn run(args: &[String]) -> Result<i32> {
    let flag = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let Some(from) = flag("--db").map(PathBuf::from) else {
        bail!("crag replay: --db <ledger> is required (it is copied, never written)");
    };
    let Some(work) = flag("--work").map(PathBuf::from) else {
        bail!("crag replay: --work <dir> is required (the copy goes there)");
    };
    let transcripts = flag("--transcripts").map(PathBuf::from);
    std::fs::create_dir_all(&work)?;
    let copy = work.join("replay.db");
    // `--keep` reuses a copy already made and its imported history: the
    // derivation and the scoring write nothing, so a second run is cheap.
    let keep = args.iter().any(|a| a == "--keep") && copy.exists();
    if !keep {
        let _ = std::fs::remove_file(&copy);
    }
    if !keep {
        // A consistent snapshot, even while the daemon writes the original.
        let src = rusqlite::Connection::open_with_flags(
            &from,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        src.execute("VACUUM INTO ?1", [crag_core::paths::slash(&copy)])?;
    }
    let conn = rusqlite::Connection::open(&copy)?;
    crag_core::store::schema::ensure(&conn)?;
    let started = std::time::Instant::now();

    // 1. History into the stream.
    let mut files = 0usize;
    let mut imported = 0usize;
    if let Some(dir) = &transcripts {
        for path in jsonl_under(dir) {
            let session = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if crag_core::observe::import::imported_before(&conn, &session)? {
                continue;
            }
            let got = crag_core::observe::import::transcript(&conn, &path)?;
            files += 1;
            imported += got.observations;
        }
    }
    let first_seen: Option<String> = conn
        .query_row("SELECT MIN(seen_at) FROM observations", [], |r| r.get(0))
        .ok()
        .flatten();
    eprintln!(
        "imported {imported} observations from {files} transcripts in {:.0}s",
        started.elapsed().as_secs_f64()
    );

    // 2. What crag delivers about time, scored against what the ledger
    //    recorded: each replaced note, and the note that replaced it. Is the
    //    replacing note among the first three `later:` lines of the old one?
    let replaced: Vec<(i64, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT id, superseded_by FROM insights
              WHERE origin = 'ledger' AND superseded_by IS NOT NULL ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut found = 0usize;
    for (old, new) in &replaced {
        // `later` delivers only live notes; a replacing note replaced again
        // is followed to the one that is live.
        let mut live = *new;
        for _ in 0..64 {
            match conn.query_row(
                "SELECT superseded_by FROM insights WHERE id = ?1",
                [live],
                |r| r.get::<_, Option<i64>>(0),
            ) {
                Ok(Some(next)) => live = next,
                _ => break,
            }
        }
        let later = crag_core::later::later(&conn, *old, 3)?;
        found += usize::from(later.iter().any(|l| l.id == *new || l.id == live));
    }
    let edges: Vec<(String, i64)> = conn
        .prepare("SELECT relation, COUNT(*) FROM note_refs GROUP BY relation ORDER BY relation")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let declared_files: i64 =
        conn.query_row("SELECT COUNT(*) FROM note_files", [], |r| r.get(0))?;
    let pct = |a: usize, b: usize| {
        if b == 0 {
            0.0
        } else {
            100.0 * a as f64 / b as f64
        }
    };

    println!("crag replay over {}", from.display());
    println!(
        "  history: {imported} observations from {files} transcripts, from {}",
        first_seen
            .as_deref()
            .map(crag_core::clock::date)
            .unwrap_or("-")
    );
    println!();
    println!("DECLARED LINKS (refs lines, and replacements the ledger recorded)");
    for (relation, n) in &edges {
        println!("  {relation:<12} {n}");
    }
    println!("  files declared: {declared_files}");
    println!();
    println!("LATER NOTES (only what was declared; nothing read from words)");
    println!(
        "  of {} replaced notes, the replacing note is among the first three later lines for {found} ({:.0}%)",
        replaced.len(),
        pct(found, replaced.len())
    );
    println!();

    // How agents use the refs line, from every save attempt since it was
    // required: refusals leave no note, so they are counted from the log.
    let attempts: Vec<(String, i64, i64, i64, i64)> = conn
        .prepare(
            "SELECT outcome, COUNT(*), SUM(refs), SUM(unshown > 0), SUM(unreferenced > 0)
               FROM save_attempts GROUP BY outcome ORDER BY outcome",
        )?
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let total: i64 = attempts.iter().map(|a| a.1).sum();
    println!("REFS LINES ON SAVE (every attempt since the line was required)");
    if total == 0 {
        println!("  no save attempted yet");
    }
    for (outcome, n, refs, unshown, unreferenced) in &attempts {
        let tail = match outcome.as_str() {
            "refs" => format!(
                " · {refs} refs · {unshown} naming a note not shown there (a number to check)"
            ),
            "none" => format!(" · {unreferenced} after being shown a note on the same names"),
            _ => String::new(),
        };
        println!(
            "  {outcome:<20} {n:>4} ({:.0}%){tail}",
            pct(*n as usize, total as usize)
        );
    }
    println!();
    println!(
        "{:.0}s · copy at {}",
        started.elapsed().as_secs_f64(),
        copy.display()
    );
    Ok(0)
}

fn jsonl_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "jsonl") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}
