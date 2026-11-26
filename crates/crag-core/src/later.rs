//! What was recorded after a note about the same things.
//!
//! A note is a dated record, true as of its date: crag never marks one
//! wrong, expired or stale. What it can say, deterministically, is that
//! something later was saved about the same subject. A later note is about
//! it, first and exactly, when its refs line names it ([`crate::refs`]), or
//! (a note saved before refs lines) its story names its `#id`. Else, more
//! weakly, when it shares at least [`SHARED`] of its RARE specific names:
//! names that appear in at most [`RARE`] notes, so a name everything
//! mentions (a project's own name, a common path) never ties two notes
//! together.
//!
//! Measured on a real ledger of 4,780 notes (study/replay/subject.py): this
//! finds the correcting note for 81% of the 338 notes later corrected, and
//! the median note has no later note at all.

use anyhow::Result;
use rusqlite::{params, Connection};

/// The most notes a name may appear in and still tie two notes together.
pub const RARE: i64 = 25;
/// How many rare names two notes must share to be about the same subject.
pub const SHARED: i64 = 2;

/// A later note about the same subject.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Later {
    pub id: i64,
    pub saved: String,
    /// The rare names both notes state, at most three.
    pub shared: Vec<String>,
    /// How the later note relates to this one, as its edge says:
    /// `supersedes`, `builds on`, `see`, or `cites` (a note saved before
    /// refs lines that names this one by `#id`). `None` for a later note
    /// found by shared names alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    /// How many rare names both notes state.
    #[serde(skip)]
    pub strength: usize,
}

/// Record the specific names `content` states for note `id`, lower-cased,
/// replacing any recorded before.
pub fn index_names(conn: &Connection, id: i64, content: &str) -> Result<()> {
    conn.execute("DELETE FROM note_names WHERE note_id = ?1", [id])?;
    let mut stmt =
        conn.prepare("INSERT OR IGNORE INTO note_names (note_id, name) VALUES (?1, ?2)")?;
    for n in crate::observe::specific_names(content) {
        stmt.execute(params![id, n.to_lowercase()])?;
    }
    Ok(())
}

/// Index every ledger note that has no names recorded yet. Returns how many.
pub fn backfill(conn: &Connection) -> Result<usize> {
    let rows: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, content FROM insights
              WHERE origin = 'ledger'
                AND id NOT IN (SELECT DISTINCT note_id FROM note_names)",
        )?;
        let r = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        r.collect::<rusqlite::Result<_>>()?
    };
    for (id, content) in &rows {
        index_names(conn, *id, content)?;
    }
    Ok(rows.len())
}

/// The `#id`s `story` names as notes: each right after a word that says it
/// is one (`note #12`, `insight #12`, `supersedes #12`, `see gotcha #12`,
/// `same as #12`), and each listed straight after one (`insights #12, #13
/// and #14`). Also each a correction names in the same clause, before or
/// after its verb (`supersedes the inbound section of #2324`, `#3158's
/// guidance is superseded`). A bare `#12` is not: on a real ledger most are
/// pull requests, issues, tasks and runs (`PR #102`), and a wrong edge is
/// worse than none. Nor is one inside a code span: `` `refs: see #12` `` is
/// an example of a refs line, not a reference.
pub fn cited(story: &str) -> Vec<i64> {
    // Each code span blanked to spaces of its length, so offsets hold.
    let mut open = false;
    let blanked: String = story
        .chars()
        .map(|c| {
            if c == '`' {
                open = !open;
                ' '
            } else if open && c != '\n' {
                ' '
            } else {
                if c == '\n' {
                    open = false;
                }
                c
            }
        })
        .collect();
    let story = blanked.as_str();
    static RX: std::sync::OnceLock<[regex::Regex; 3]> = std::sync::OnceLock::new();
    let rx = RX.get_or_init(|| {
        [
            r"(?i)\b(?:(?:note|insight|principle|gotcha|decision|handoff)s?|supersedes|superseded\s+by|replaces|corrects|correction\s+(?:to|of)|see(?:\s+also)?|same\s+as|extends|builds\s+on)\s+(?:(?:note|insight|principle|gotcha|decision)s?\s+)?(#\d{1,7}\b(?:\s*(?:,|and|&|/)\s*#\d{1,7}\b)*)",
            r"(?i)\b(?:correct(?:s|ed|ing|ion)?|supersed(?:es|ed|ing)|replac(?:es|ed|ing))\b[^.;:\n#]{0,60}(#\d{1,7}\b)",
            r"(?i)(#\d{1,7}\b)[^.;:\n#]{0,40}\b(?:(?:is|was|are|were)\s+(?:superseded|wrong|corrected|replaced))\b",
        ]
        .map(|p| regex::Regex::new(p).expect("a valid pattern"))
    });
    let mut out = Vec::new();
    // `#87` right after one of these is that thing's number, whatever verb
    // stands earlier in the clause.
    const NOT_NOTES: [&str; 8] = [
        "pr", "prs", "issue", "issues", "task", "run", "ticket", "step",
    ];
    for cap in rx.iter().flat_map(|rx| rx.captures_iter(story)) {
        let at = cap.get(1).map_or(0, |m| m.start());
        let before = story[..at].split_whitespace().last().unwrap_or_default();
        let before = before
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_lowercase();
        if NOT_NOTES.contains(&before.as_str()) {
            continue;
        }
        for n in cap[1].split('#').skip(1) {
            let digits: String = n.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(id) = digits.parse::<i64>() {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
    }
    out
}

/// Record, as edges, what a note saved before refs lines says of earlier
/// notes: `supersedes` for each note it replaced, `cites` for each it names
/// as a note ([`cited`]). Only an earlier note (ids only grow) that exists,
/// never itself. A note with a refs line gets exactly the edges it declares.
/// Returns how many edges were recorded.
pub fn backfill_citations(conn: &Connection) -> Result<usize> {
    let rows: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, content FROM insights
              WHERE origin = 'ledger'
                AND (instr(content, '#') > 0
                     OR id IN (SELECT superseded_by FROM insights WHERE superseded_by IS NOT NULL))
                AND id NOT IN (SELECT DISTINCT note_id FROM note_refs)",
        )?;
        let r = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        r.collect::<rusqlite::Result<_>>()?
    };
    let mut cited_note =
        conn.prepare("SELECT 1 FROM insights WHERE id = ?1 AND origin = 'ledger'")?;
    let mut replaced_by =
        conn.prepare("SELECT id FROM insights WHERE superseded_by = ?1 AND origin = 'ledger'")?;
    let mut put = conn.prepare(
        "INSERT OR IGNORE INTO note_refs (note_id, ref_id, relation) VALUES (?1, ?2, ?3)",
    )?;
    let mut n = 0;
    for (id, content) in &rows {
        // A refs line saved where nothing recorded it (a daemon from before
        // refs lines) is recorded as it declares, each ref to an earlier note.
        if let Ok(refs) = crate::refs::parse(content) {
            for r in refs.iter().filter(|r| r.id < *id) {
                if cited_note.exists([r.id])? {
                    n += put.execute(params![id, r.id, r.relation.as_str()])?;
                }
            }
            continue;
        }
        let replaced: Vec<i64> = replaced_by
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for old in &replaced {
            n += put.execute(params![id, old, "supersedes"])?;
        }
        for old in cited(content) {
            if old < *id && cited_note.exists([old])? {
                n += put.execute(params![id, old, "cites"])?;
            }
        }
    }
    Ok(n)
}

/// The live notes saved after `id` about the same subject, newest first, at
/// most `limit`.
pub fn later(conn: &Connection, id: i64, limit: usize) -> Result<Vec<Later>> {
    let saved: Option<String> = conn
        .query_row("SELECT created_at FROM insights WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .ok();
    let Some(saved) = saved else {
        return Ok(Vec::new());
    };
    let mut out: Vec<Later> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "WITH mine AS (
                 SELECT n.name FROM note_names n
                  WHERE n.note_id = ?1
                    AND (SELECT COUNT(*) FROM note_names d WHERE d.name = n.name) <= ?2
             )
             SELECT o.note_id, i.created_at, group_concat(o.name, char(31))
               FROM note_names o
               JOIN mine ON mine.name = o.name
               JOIN insights i ON i.id = o.note_id
              WHERE o.note_id != ?1 AND i.created_at > ?3
                AND i.status = 'active' AND i.superseded_by IS NULL
              GROUP BY o.note_id
             HAVING COUNT(*) >= ?4
              ORDER BY COUNT(*) DESC, i.created_at ASC
              LIMIT 50",
        )?;
        let rows = stmt.query_map(params![id, RARE, saved, SHARED], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (later, at, names) = row?;
            let mut shared: Vec<String> = names.split('\u{1f}').map(str::to_string).collect();
            let strength = shared.len();
            shared.sort();
            shared.truncate(3);
            out.push(Later {
                id: later,
                saved: at,
                shared,
                relation: None,
                strength,
            });
        }
    }
    // A later note whose edge names this one is about it, whatever it shares.
    let mut stmt = conn.prepare(
        "SELECT r.note_id, i.created_at, r.relation FROM note_refs r
           JOIN insights i ON i.id = r.note_id
          WHERE r.ref_id = ?1 AND r.note_id != ?1
            AND i.status = 'active' AND i.superseded_by IS NULL
          ORDER BY i.created_at DESC LIMIT 20",
    )?;
    let rows = stmt.query_map(params![id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (later, at, relation) = row?;
        match out.iter_mut().find(|l| l.id == later) {
            Some(l) => l.relation = Some(relation),
            None => out.push(Later {
                id: later,
                saved: at,
                shared: Vec::new(),
                relation: Some(relation),
                strength: 0,
            }),
        }
    }
    // Most clearly about this note first: one whose edge names it (one that
    // replaces it before any other), then the one sharing the most rare
    // names, then the soonest after it. A correction comes right after what
    // it corrects, not last.
    let order = |l: &Later| match l.relation.as_deref() {
        Some("supersedes") => 0,
        Some(_) => 1,
        None => 2,
    };
    out.sort_by(|a, b| {
        order(a)
            .cmp(&order(b))
            .then(b.strength.cmp(&a.strength))
            .then(a.saved.cmp(&b.saved))
    });
    out.truncate(limit);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn note(conn: &Connection, at: &str, content: &str) -> i64 {
        conn.execute(
            "INSERT INTO insights (project, type, content, created_at, status, origin)
             VALUES ('p', 'decision', ?1, ?2, 'active', 'ledger')",
            params![content, at],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        index_names(conn, id, content).unwrap();
        if let Ok(refs) = crate::refs::parse(content) {
            crate::refs::record(conn, id, &refs).unwrap();
        }
        backfill_citations(conn).unwrap();
        id
    }

    #[test]
    fn a_refs_edge_comes_before_any_shared_name_and_a_replacement_first() {
        let conn = ledger();
        let old = note(
            &conn,
            "2026-11-01",
            "Loan: pay via LOAN_LEDGER.md before 2026-12-03, ref 551203.",
        );
        let named = note(
            &conn,
            "2026-11-02",
            "Per LOAN_LEDGER.md the deadline ref 551203 moved to 7 Dec.\nrefs: none",
        );
        let see = note(&conn, "2026-11-03", &format!("the bank\nrefs: see #{old}"));
        let fix = note(
            &conn,
            "2026-11-04",
            &format!("the deadline is 9 Dec\nrefs: supersedes #{old}"),
        );
        let got = later(&conn, old, 5).unwrap();
        let ids: Vec<i64> = got.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![fix, see, named]);
        assert_eq!(got[0].relation.as_deref(), Some("supersedes"));
        assert_eq!(got[2].relation, None);
    }

    #[test]
    fn a_later_note_sharing_rare_names_or_citing_the_id_is_found() {
        let conn = ledger();
        let old = note(
            &conn,
            "2026-11-01",
            "Loan: pay 0.08 per share via LOAN_LEDGER.md before 2026-12-03, ref 551203.",
        );
        let newer = note(
            &conn,
            "2026-11-05",
            "Per LOAN_LEDGER.md the deadline ref 551203 moved to 7 Dec.",
        );
        let cites = note(
            &conn,
            "2026-11-06",
            &format!("Correction to #{old}: see the bank."),
        );
        let unrelated = note(&conn, "2026-11-07", "LOAN_LEDGER.md was renamed.");
        let got: Vec<i64> = later(&conn, old, 5).unwrap().iter().map(|l| l.id).collect();
        assert_eq!(
            got,
            vec![cites, newer],
            "one shared name is not enough: {unrelated}"
        );
        // Nothing earlier, and nothing about itself.
        assert!(later(&conn, cites, 5).unwrap().is_empty());
    }

    #[test]
    fn a_year_ties_nothing_together() {
        let conn = ledger();
        let a = note(
            &conn,
            "2026-11-01",
            "Sammy Ofer, born 1920, ran ships in 2021 and 2022.",
        );
        note(&conn, "2026-11-02", "The CRM rewrite of 2021 and 2022.");
        assert!(later(&conn, a, 5).unwrap().is_empty());
    }

    #[test]
    fn a_name_in_many_notes_ties_nothing_together() {
        let conn = ledger();
        for i in 0..=RARE {
            note(
                &conn,
                &format!("2026-10-{:02}", 1 + i % 28),
                "crates/crag/src/hook.rs and DAEMON_URL",
            );
        }
        let first = note(
            &conn,
            "2026-09-01",
            "crates/crag/src/hook.rs and DAEMON_URL",
        );
        assert!(later(&conn, first, 5).unwrap().is_empty());
    }

    #[test]
    fn a_citation_of_another_id_that_starts_the_same_is_not_one() {
        let conn = ledger();
        let a = note(&conn, "2026-11-01", "first");
        let b = format!("#{a}9 is a different note");
        note(&conn, "2026-11-02", &b);
        assert!(later(&conn, a, 5).unwrap().is_empty());
    }

    #[test]
    fn an_id_is_a_note_only_after_a_word_that_says_so() {
        assert_eq!(
            cited("Supersedes insight #3033 (and #3034). See gotcha #1146, #1147 and #1148."),
            vec![3033, 1146, 1147, 1148]
        );
        assert_eq!(
            cited("Note #4947 opens the plan; same as #3162."),
            vec![4947, 3162]
        );
        assert!(cited("PR #102 merged; PRs #66, #85; task #22; run (#329); #19 bounce").is_empty());
        assert_eq!(
            cited("This supersedes the inbound section of #2324. #3158's guidance is superseded."),
            vec![2324, 3158]
        );
        // A correction's clause ends at its sentence: `fixed in PR #87` is
        // not named by the `corrected` before the full stop.
        assert!(cited("Corrected the deploy. Fixed in PR #87.").is_empty());
        assert!(cited("Corrected the bug in PR #87, see task #22.").is_empty());
        assert_eq!(
            cited("for example `refs: supersedes #4993 · see #5747`; supersedes #5841."),
            vec![5841]
        );
    }

    #[test]
    fn a_citation_is_an_edge_only_to_an_earlier_note_and_only_without_a_refs_line() {
        let conn = ledger();
        let a = note(&conn, "2026-11-01", "first");
        let b = note(
            &conn,
            "2026-11-02",
            &format!("builds on #{a}, and note #999 is nothing; PR #{a} is a PR"),
        );
        let c = note(&conn, "2026-11-03", &format!("prose #{a}\nrefs: none"));
        let edges: Vec<(i64, i64, String)> = conn
            .prepare("SELECT note_id, ref_id, relation FROM note_refs ORDER BY note_id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(edges, vec![(b, a, "cites".to_string())], "not {c}");
    }

    #[test]
    fn a_refs_line_nothing_recorded_is_recorded_as_it_declares() {
        let conn = ledger();
        let a = note(&conn, "2026-11-01", "first");
        // Saved by a daemon from before refs lines: the line is only text.
        conn.execute(
            "INSERT INTO insights (project, type, content, created_at, status, origin)
             VALUES ('p', 'decision', ?1, '2026-11-02', 'active', 'ledger')",
            [format!(
                "second, insight #{a} in prose\nrefs: builds on #{a} · see #999"
            )],
        )
        .unwrap();
        let b = conn.last_insert_rowid();
        backfill_citations(&conn).unwrap();
        let edges: Vec<(i64, i64, String)> = conn
            .prepare("SELECT note_id, ref_id, relation FROM note_refs")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(edges, vec![(b, a, "builds on".to_string())]);
    }
}
