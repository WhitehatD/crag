//! What was recorded after a note about the same things.
//!
//! A note is a dated record, true as of its date: crag never marks one
//! wrong, expired or stale. What it can say, deterministically, is that
//! something later was saved about the same subject. A later note is about
//! the same subject when it names the note's `#id`, or shares at least
//! [`SHARED`] of its RARE specific names: names that appear in at most
//! [`RARE`] notes, so a name everything mentions (a project's own name, a
//! common path) never ties two notes together.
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
    /// The later note names this one by `#id`.
    pub cites: bool,
    /// How many rare names both notes state.
    #[serde(skip)]
    pub strength: usize,
}

/// The note `story` says it replaces, in so many words: `supersedes #4993`,
/// `replaces #12`, `corrects #77`, `correction to #5747`. A note that only
/// mentions another (`see #5747`) replaces nothing. The first one named.
pub fn replaces(story: &str) -> Option<i64> {
    static RX: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let rx = RX.get_or_init(|| {
        regex::Regex::new(
            r"(?i)\b(?:supersedes|replaces|corrects|correction (?:of|to))\s+(?:note\s+)?#(\d{1,7})\b",
        )
        .expect("a valid pattern")
    });
    rx.captures(story)?.get(1)?.as_str().parse().ok()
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
                cites: false,
                strength,
            });
        }
    }
    // A later note that names this one by id is about it, whatever it shares.
    let tag = format!("#{id}");
    let mut stmt = conn.prepare(
        "SELECT id, created_at, content FROM insights
          WHERE created_at > ?1 AND id != ?2 AND instr(content, ?3) > 0
            AND status = 'active' AND superseded_by IS NULL
          ORDER BY created_at DESC LIMIT 20",
    )?;
    let rows = stmt.query_map(params![saved, id, tag], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (later, at, content) = row?;
        // `#57` inside `#5747` is not a citation of 57.
        let cited = content
            .match_indices(&tag)
            .any(|(i, _)| !content[i + tag.len()..].starts_with(|c: char| c.is_ascii_digit()));
        if !cited {
            continue;
        }
        match out.iter_mut().find(|l| l.id == later) {
            Some(l) => l.cites = true,
            None => out.push(Later {
                id: later,
                saved: at,
                shared: Vec::new(),
                cites: true,
                strength: 0,
            }),
        }
    }
    // Most clearly about this note first: one that names it, then the one
    // sharing the most rare names, then the soonest after it. A correction
    // comes right after what it corrects, not last.
    out.sort_by(|a, b| {
        b.cites
            .cmp(&a.cites)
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
        id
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
    fn a_note_replaces_another_only_when_it_says_so() {
        assert_eq!(
            replaces("FINAL numbers. Supersedes #4993, which was provisional."),
            Some(4993)
        );
        assert_eq!(
            replaces("Correction to #5747: the deadline is 7 Dec."),
            Some(5747)
        );
        assert_eq!(replaces("This replaces note #12."), Some(12));
        assert_eq!(replaces("See #5747 for the loan."), None);
        assert_eq!(replaces("supersedes nothing here"), None);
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
}
