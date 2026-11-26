//! What was recorded after a note, about it.
//!
//! A note is a dated record, true as of its date: crag never marks one
//! wrong, expired or stale. What it can say, exactly, is that a later note
//! declared a relation to it: its refs line `supersedes`, `builds on` or
//! `see`s it ([`crate::refs`]), or, for a note saved before refs lines, the
//! ledger recorded that it replaced it. Nothing is read from the words of
//! either note: two notes that share names are not, for that, related.

use anyhow::Result;
use rusqlite::{params, Connection};

/// A later note that declared a relation to this one.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Later {
    pub id: i64,
    pub saved: String,
    /// How the later note relates to this one, as its edge says:
    /// `supersedes`, `builds on` or `see`.
    pub relation: String,
}

/// Record every edge again from what is declared: each note's refs line,
/// as written, to notes earlier than it that exist; and each replacement
/// the ledger recorded (`superseded_by`) as `supersedes`. Returns how many
/// edges were recorded. Replaces every edge recorded before.
pub fn rebuild_edges(conn: &Connection) -> Result<usize> {
    conn.execute("DELETE FROM note_refs", [])?;
    let mut put = conn.prepare(
        "INSERT OR IGNORE INTO note_refs (note_id, ref_id, relation) VALUES (?1, ?2, ?3)",
    )?;
    let mut n = 0;
    // What the ledger itself recorded: a replacement.
    {
        let mut stmt = conn.prepare(
            "SELECT superseded_by, id FROM insights
              WHERE origin = 'ledger' AND superseded_by IS NOT NULL",
        )?;
        let rows: Vec<(i64, i64)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (new, old) in rows {
            n += put.execute(params![new, old, "supersedes"])?;
        }
    }
    // What a refs line declared.
    let rows: Vec<(i64, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, content FROM insights
              WHERE origin = 'ledger' AND instr(lower(content), 'refs:') > 0",
        )?;
        let r = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        r.collect::<rusqlite::Result<_>>()?
    };
    let mut exists = conn.prepare("SELECT 1 FROM insights WHERE id = ?1 AND origin = 'ledger'")?;
    for (id, content) in &rows {
        let Ok(refs) = crate::refs::parse(content) else {
            continue;
        };
        for r in refs.iter().filter(|r| r.id < *id) {
            if exists.exists([r.id])? {
                n += put.execute(params![id, r.id, r.relation.as_str()])?;
            }
        }
    }
    Ok(n)
}

/// The live notes saved after `id` that declared a relation to it, one that
/// replaces it first, then the soonest after it; at most `limit`.
pub fn later(conn: &Connection, id: i64, limit: usize) -> Result<Vec<Later>> {
    let mut stmt = conn.prepare(
        "SELECT r.note_id, i.created_at, r.relation FROM note_refs r
           JOIN insights i ON i.id = r.note_id
          WHERE r.ref_id = ?1 AND r.note_id != ?1
            AND i.status = 'active' AND i.superseded_by IS NULL
          ORDER BY (r.relation = 'supersedes') DESC, i.created_at ASC
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![id, limit as i64], |r| {
        Ok(Later {
            id: r.get(0)?,
            saved: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            relation: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// A note this one's refs line named, with how it opens, verbatim.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Earlier {
    pub id: i64,
    pub saved: String,
    /// How this note relates to it: `supersedes`, `builds on` or `see`.
    pub relation: String,
    /// The earlier note's story without its refs line, cut at `chars`.
    pub story: String,
}

/// The notes `id` declared a relation to, the ones it replaces first, then
/// the newest; at most `limit`, each opening with up to `chars` of its own
/// words. A replaced note is never delivered alone, so the note that
/// replaced it carries what it said: the old value stays in front of the
/// agent with its date, under the new one.
pub fn earlier(conn: &Connection, id: i64, limit: usize, chars: usize) -> Result<Vec<Earlier>> {
    let mut stmt = conn.prepare(
        "SELECT r.ref_id, i.created_at, r.relation, i.content FROM note_refs r
           JOIN insights i ON i.id = r.ref_id
          WHERE r.note_id = ?1 AND r.ref_id != ?1
          ORDER BY (r.relation = 'supersedes') DESC, i.created_at DESC
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![id, limit as i64], |r| {
        let content: String = r.get(3)?;
        let body: String = content
            .lines()
            .filter(|l| crate::refs::body_of(l).is_none())
            .collect::<Vec<_>>()
            .join(" ");
        let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
        Ok(Earlier {
            id: r.get(0)?,
            saved: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            relation: r.get(2)?,
            story: crate::verdict::clip(&body, chars),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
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
        conn.last_insert_rowid()
    }

    #[test]
    fn a_later_note_is_one_that_declared_a_relation_and_nothing_else() {
        let conn = ledger();
        let old = note(
            &conn,
            "2026-11-01",
            "pay LOAN_LEDGER.md ref 551203 by 3 Dec",
        );
        // Same rare names, no declared relation: not later on this.
        let alike = note(
            &conn,
            "2026-11-02",
            "LOAN_LEDGER.md ref 551203 moved to 7 Dec\nrefs: none",
        );
        // Names the note in prose only: not a relation either.
        let prose = note(
            &conn,
            "2026-11-03",
            &format!("insight #{old} was wrong\nrefs: none"),
        );
        let see = note(&conn, "2026-11-04", &format!("the bank\nrefs: see #{old}"));
        let fix = note(
            &conn,
            "2026-11-05",
            &format!("the deadline is 9 Dec\nrefs: supersedes #{old}"),
        );
        // A ref to a later note, or to none that exists, is no edge.
        note(&conn, "2026-11-06", "x\nrefs: see #999999");
        rebuild_edges(&conn).unwrap();
        let got = later(&conn, old, 5).unwrap();
        let ids: Vec<i64> = got.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![fix, see], "not {alike} or {prose}");
        assert_eq!(got[0].relation, "supersedes");
    }

    #[test]
    fn a_replacement_the_ledger_recorded_is_an_edge() {
        let conn = ledger();
        let old = note(&conn, "2026-11-01", "old");
        let new = note(&conn, "2026-11-02", "new");
        conn.execute(
            "UPDATE insights SET superseded_by = ?1, status = 'superseded' WHERE id = ?2",
            params![new, old],
        )
        .unwrap();
        assert_eq!(rebuild_edges(&conn).unwrap(), 1);
        assert_eq!(later(&conn, old, 5).unwrap()[0].id, new);
    }

    #[test]
    fn a_replacing_note_carries_the_words_of_the_one_it_replaced() {
        let conn = ledger();
        let old = note(
            &conn,
            "2026-11-01",
            "one tablespoon per 6 oz of water
refs: none",
        );
        let ctx = note(
            &conn,
            "2026-11-02",
            "the French press is a Bodum
refs: none",
        );
        let new = note(
            &conn,
            "2026-11-05",
            &format!(
                "one tablespoon per 8 oz now
refs: supersedes #{old} · see #{ctx}"
            ),
        );
        conn.execute(
            "UPDATE insights SET superseded_by = ?1, status = 'superseded' WHERE id = ?2",
            params![new, old],
        )
        .unwrap();
        rebuild_edges(&conn).unwrap();
        let got = earlier(&conn, new, 5, 200).unwrap();
        assert_eq!(got.len(), 2);
        // The replaced one first, though replaced, with its own words.
        assert_eq!(got[0].id, old);
        assert_eq!(got[0].relation, "supersedes");
        assert_eq!(got[0].story, "one tablespoon per 6 oz of water");
        assert_eq!(got[1].id, ctx);
        assert!(earlier(&conn, old, 5, 200).unwrap().is_empty());
    }
}
