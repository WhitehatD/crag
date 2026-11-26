//! `crag replay`: run the whole model over a ledger's history and say how
//! it does, on a COPY of the ledger so nothing live is touched.
//!
//! 1. Every Claude Code transcript under `--transcripts` is imported into the
//!    copy's observation stream at the times its events were seen.
//! 2. Every note is given the checks its names earn from what was read or
//!    written in its folder in the days before it was saved
//!    ([`crag_core::observe::derive`]), exactly as `save` derives them now.
//! 3. Each derived check is read again today, through the same reader every
//!    delivery uses.
//! 4. The outcome is set against what the ledger itself says went wrong: a
//!    note replaced by a newer one, or named by a later note as corrected.
//!
//! Read-only for the live ledger: the copy is made with `VACUUM INTO`
//! and every write goes to it.

use anyhow::{bail, Result};
use crag_core::spec::{Kind, Spec};
use std::collections::{BTreeMap, HashSet};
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

    // 2. Derive, as of each note's save.
    let notes: Vec<(i64, String, String, Option<i64>)> = {
        let mut stmt = conn.prepare(
            "SELECT id, created_at, content, superseded_by FROM insights
              WHERE origin = 'ledger' ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let wrong = went_wrong(&notes);
    let mut per_note: BTreeMap<i64, Vec<(String, String, Outcome)>> = BTreeMap::new();
    let mut considered = 0usize;
    for (id, created, content, _) in &notes {
        if first_seen.as_deref().is_none_or(|f| created.as_str() < f) {
            continue;
        }
        considered += 1;
        // The folder the note was saved from: the newest folder the stream
        // saw a message in before the save. Notes carry no folder of their
        // own; the session that saved them does.
        let folder: Option<String> = conn
            .query_row(
                "SELECT folder FROM observations WHERE seen = 'message' AND seen_at <= ?1
                  ORDER BY seen_at DESC LIMIT 1",
                [created],
                |r| r.get(0),
            )
            .ok();
        let found = crag_core::observe::derive(&conn, content, folder.as_deref(), Some(created))?;
        for d in found {
            // The same rule `save` applies: evidence is the file where it
            // lasts, and a file with no lasting home is no evidence.
            let Some(home) = crag_core::observe::anchored(&d.path) else {
                continue;
            };
            let outcome = read_now(&crag_core::paths::slash(home.path()), &d.name);
            per_note
                .entry(*id)
                .or_default()
                .push((d.name, d.path, outcome));
        }
    }

    // Every derived check, for an outside look at its history.
    let dump: Vec<serde_json::Value> = per_note
        .iter()
        .flat_map(|(id, l)| {
            l.iter().map(move |(name, path, o)| {
                serde_json::json!({ "note": id, "name": name, "path": path, "now": o.words() })
            })
        })
        .collect();
    std::fs::write(work.join("derived.json"), serde_json::to_string(&dump)?)?;

    // 3 and 4. Score.
    let mut checks = BTreeMap::<Outcome, usize>::new();
    for list in per_note.values() {
        for (_, _, o) in list {
            *checks.entry(*o).or_default() += 1;
        }
    }
    let flagged = |id: &i64| {
        per_note
            .get(id)
            .is_some_and(|l| l.iter().any(|(_, _, o)| o.flags()))
    };
    let with: Vec<i64> = per_note.keys().copied().collect();
    let bad: Vec<&i64> = with.iter().filter(|i| wrong.contains(i)).collect();
    let good: Vec<&i64> = with.iter().filter(|i| !wrong.contains(i)).collect();
    let bad_flagged = bad.iter().filter(|i| flagged(i)).count();
    let good_flagged = good.iter().filter(|i| flagged(i)).count();
    let authored: HashSet<i64> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT insight_id FROM checks WHERE retired_at IS NULL AND authored_by != 'derived'",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let considered_ids: Vec<i64> = notes
        .iter()
        .filter(|(_, c, _, _)| first_seen.as_deref().is_some_and(|f| c.as_str() >= f))
        .map(|(i, _, _, _)| *i)
        .collect();
    let authored_n = considered_ids
        .iter()
        .filter(|i| authored.contains(i))
        .count();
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
    println!("  notes saved since then: {considered}");
    println!();
    println!("COVERAGE");
    println!(
        "  notes with a derived check: {} ({:.0}%)",
        with.len(),
        pct(with.len(), considered)
    );
    println!(
        "  notes with a check an agent wrote: {authored_n} ({:.0}%)",
        pct(authored_n, considered)
    );
    println!();
    println!("DERIVED CHECKS, READ AGAIN NOW");
    for (o, n) in &checks {
        println!("  {:<40} {n}", o.words());
    }
    println!();
    println!("AGAINST WHAT WENT WRONG (replaced, or named as corrected by a later note)");
    println!(
        "  went wrong:   {:>4} notes, flagged now {:>4} ({:.0}%)",
        bad.len(),
        bad_flagged,
        pct(bad_flagged, bad.len())
    );
    println!(
        "  never wrong:  {:>4} notes, flagged now {:>4} ({:.0}%)",
        good.len(),
        good_flagged,
        pct(good_flagged, good.len())
    );
    let precision = pct(bad_flagged, bad_flagged + good_flagged);
    let base = pct(bad.len(), with.len());
    println!(
        "  a flag lands on a note that went wrong {precision:.0}% of the time          (base rate {base:.0}%: {:.2}x)",
        if base == 0.0 { 0.0 } else { precision / base }
    );
    for o in [Outcome::NameGone, Outcome::FileGone] {
        let has = |i: &i64| {
            per_note
                .get(i)
                .is_some_and(|l| l.iter().any(|(_, _, x)| *x == o))
        };
        let b = bad.iter().filter(|i| has(i)).count();
        let g = good.iter().filter(|i| has(i)).count();
        println!(
            "    {:<36} went wrong {b:>4} · never wrong {g:>4} · {:.0}% precision",
            o.words(),
            pct(b, b + g)
        );
    }

    // What crag says about time: what was recorded after a note on the
    // same subject. Scored against the notes the ledger shows were followed
    // by a correction: is the correcting note among what crag surfaces?
    crag_core::later::backfill(&conn)?;
    let fixes = corrected_by(&notes);
    let mut found = 0usize;
    let mut by_edge = 0usize;
    let mut surfaced = Vec::new();
    for (old, fix) in &fixes {
        let later = crag_core::later::later(&conn, *old, 3)?;
        if let Some(l) = later.iter().find(|l| l.id == *fix) {
            found += 1;
            by_edge += usize::from(l.relation.is_some());
        }
    }
    for (i, (id, created, _, _)) in notes.iter().enumerate() {
        if i % 10 == 0 && first_seen.as_deref().is_some_and(|f| created.as_str() >= f) {
            surfaced.push(crag_core::later::later(&conn, *id, 3)?.len());
        }
    }
    surfaced.sort_unstable();
    let quiet = surfaced.iter().filter(|n| **n == 0).count();
    println!();
    println!("LATER NOTES ON THE SAME SUBJECT (said as \"later: #id\", never as a verdict)");
    println!(
        "  of {} notes followed by a correction, the correcting note is surfaced for {found} ({:.0}%)",
        fixes.len(),
        pct(found, fixes.len())
    );
    println!(
        "    by an edge (refs line or citation) {by_edge} · by shared names alone {}",
        found - by_edge
    );
    println!(
        "  notes with nothing later on their subject: {:.0}%",
        pct(quiet, surfaced.len())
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

/// What one derived check reads today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Holds,
    NameGone,
    FileGone,
}

impl Outcome {
    fn flags(self) -> bool {
        self != Outcome::Holds
    }
    fn words(self) -> &'static str {
        match self {
            Outcome::Holds => "the file still says it",
            Outcome::NameGone => "the file no longer says it (now:)",
            Outcome::FileGone => "the file is gone (now:)",
        }
    }
}

/// The derived check `path` contains `name`, read now through the
/// `file_contains` reader every delivery uses.
fn read_now(path: &str, name: &str) -> Outcome {
    let spec = Spec(serde_json::json!({ "path": path, "pattern": name }));
    let roots = |_: &str| None;
    let ctx = crag_core::read::ExecContext {
        resolve_root: &roots,
    };
    match crag_core::read::read(Kind::FileContains, &spec, &ctx) {
        Some(r) if r.outcome == crag_core::Outcome::Found => {
            if r.reply.as_deref().is_some_and(|t| !t.is_empty()) {
                Outcome::Holds
            } else {
                Outcome::NameGone
            }
        }
        _ => Outcome::FileGone,
    }
}

/// Notes the ledger itself says went wrong: replaced by a newer note, or
/// named by a later note as corrected, wrong or superseded.
fn went_wrong(notes: &[(i64, String, String, Option<i64>)]) -> HashSet<i64> {
    let created: std::collections::HashMap<i64, &str> =
        notes.iter().map(|(i, c, _, _)| (*i, c.as_str())).collect();
    let mut out: HashSet<i64> = notes
        .iter()
        .filter(|(_, _, _, s)| s.is_some())
        .map(|(i, _, _, _)| *i)
        .collect();
    let rx = regex::Regex::new(
        r"(?i)(?:correction|correct(?:s|ed|ing)?|supersed\w*|was wrong|is wrong|no longer)[^.\n]{0,60}#(\d{3,5})|#(\d{3,5})[^.\n]{0,40}(?:was wrong|is wrong|superseded|corrected)",
    )
    .expect("a valid pattern");
    for (_, at, content, _) in notes {
        for c in rx.captures_iter(content) {
            let Some(id) = c
                .get(1)
                .or_else(|| c.get(2))
                .and_then(|m| m.as_str().parse::<i64>().ok())
            else {
                continue;
            };
            if created.get(&id).is_some_and(|c| *c < at.as_str()) {
                out.insert(id);
            }
        }
    }
    out
}

/// `(note, the note that corrected it)`: replaced by it, or named by it
/// with words of correction. The first correction of each note.
fn corrected_by(notes: &[(i64, String, String, Option<i64>)]) -> Vec<(i64, i64)> {
    let created: std::collections::HashMap<i64, &str> =
        notes.iter().map(|(i, c, _, _)| (*i, c.as_str())).collect();
    let mut out: BTreeMap<i64, (String, i64)> = BTreeMap::new();
    for (id, _, _, sup) in notes {
        if let Some(s) = sup.filter(|s| created.contains_key(s)) {
            out.insert(*id, (created[&s].to_string(), s));
        }
    }
    let rx = regex::Regex::new(
        r"(?i)(?:correction|correct(?:s|ed|ing)?|supersed\w*|was wrong|is wrong|no longer)[^.
]{0,60}#(\d{3,5})|#(\d{3,5})[^.
]{0,40}(?:was wrong|is wrong|superseded|corrected)",
    )
    .expect("a valid pattern");
    for (fix, at, content, _) in notes {
        for c in rx.captures_iter(content) {
            let Some(old) = c
                .get(1)
                .or_else(|| c.get(2))
                .and_then(|m| m.as_str().parse::<i64>().ok())
            else {
                continue;
            };
            if created.get(&old).is_some_and(|c| *c < at.as_str())
                && out.get(&old).is_none_or(|(when, _)| at < when)
            {
                out.insert(old, (at.clone(), *fix));
            }
        }
    }
    out.into_iter().map(|(old, (_, fix))| (old, fix)).collect()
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
