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
    // An edge declared at save is a record of its own, not read from any
    // note's words: only what was derived from text is derived again.
    conn.execute("DELETE FROM note_refs WHERE declared_at IS NULL", [])?;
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
          WHERE r.ref_id = ?1 AND r.note_id != ?1 AND r.relation != 'unrelated'
            AND i.status = 'active' AND i.superseded_by IS NULL
          ORDER BY CASE r.relation WHEN 'supersedes' THEN 0 WHEN 'builds on' THEN 1 ELSE 2 END,
                   i.created_at ASC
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

/// A note this one's refs line named, with what it says, verbatim.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Earlier {
    pub id: i64,
    pub saved: String,
    /// How this note relates to it: `supersedes`, `builds on` or `see`.
    pub relation: String,
    /// The earlier note's headline and the part of its story, without its refs
    /// line, that carries the most of the query's words
    /// ([`crate::words::headed`]), at most `chars` long.
    pub story: String,
}

/// The at most `n` characters of `text`, on one line, that carry the most
/// of `query`'s words, each counted once and weighted by how rare it is in
/// `text`, so a word the whole note repeats moves nothing. With no query, or
/// none of its words in `text`, the opening. `...` marks each side cut.
pub fn window(text: &str, query: Option<&str>, n: usize) -> String {
    let flat = crate::words::one_line(text);
    if flat.chars().count() <= n {
        return flat;
    }
    let words: Vec<&str> = flat.split(' ').collect();
    let key = |w: &str| -> String {
        w.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let keys: Vec<String> = words.iter().map(|w| key(w)).collect();
    let terms: Vec<String> = query
        .unwrap_or_default()
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    let weight = |t: &str| -> f64 {
        let k = keys.iter().filter(|k| k.as_str() == t).count();
        if k == 0 || !terms.iter().any(|q| q == t) {
            0.0
        } else {
            1.0 / k as f64
        }
    };
    // Each start word; the window runs as far as `n` allows.
    let mut best = (0.0, 0, words.len());
    for start in 0..words.len() {
        let (mut len, mut end) = (0, start);
        while end < words.len() && len + words[end].chars().count() < n.saturating_sub(6) {
            len += words[end].chars().count() + 1;
            end += 1;
        }
        let mut seen: Vec<&str> = Vec::new();
        let mut score = 0.0;
        for k in &keys[start..end] {
            if !seen.contains(&k.as_str()) {
                seen.push(k);
                score += weight(k);
            }
        }
        if score > best.0 {
            best = (score, start, end);
        }
    }
    if best.0 == 0.0 {
        return crate::words::clip(&flat, n);
    }
    let (_, start, end) = best;
    let mut out = words[start..end].join(" ");
    if start > 0 {
        out = format!("...{out}");
    }
    if end < words.len() {
        out.push_str("...");
    }
    out
}

/// The notes `id` declared a relation to, the ones it replaces first, then
/// the newest; at most `limit`, each with what it says in up to `chars`
/// ([`Earlier::story`]). A replaced note is never delivered alone, so the note that
/// replaced it carries what it said: the old value stays in front of the
/// agent with its date, under the new one. A note the record does not count
/// ([`crate::record`]) is never quoted, and one whose words were erased has
/// nothing to quote.
pub fn earlier(
    conn: &Connection,
    id: i64,
    limit: usize,
    chars: usize,
    query: Option<&str>,
) -> Result<Vec<Earlier>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE chain(ref_id, relation, depth) AS (
             SELECT ref_id, relation, 0 FROM note_refs
              WHERE note_id = ?1 AND ref_id != ?1 AND relation != 'unrelated'
             UNION
             SELECT r.ref_id, 'supersedes', c.depth + 1 FROM note_refs r
               JOIN chain c ON r.note_id = c.ref_id
              WHERE c.relation = 'supersedes' AND r.relation = 'supersedes'
                AND r.ref_id != ?1 AND c.depth < 8
         )
         SELECT c.ref_id, i.created_at, c.relation, i.content, i.headline FROM chain c
           JOIN insights i ON i.id = c.ref_id
          WHERE COALESCE(i.status, '') NOT IN ('waiting', 'refused', 'deleted')
          GROUP BY c.ref_id
          ORDER BY c.depth ASC,
                   CASE c.relation WHEN 'supersedes' THEN 0 WHEN 'builds on' THEN 1 ELSE 2 END,
                   i.created_at DESC
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![id, limit as i64], |r| {
        let content: String = r.get(3)?;
        let headline: Option<String> = r.get(4)?;
        let body: String = content
            .lines()
            .filter(|l| crate::refs::body_of(l).is_none())
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Earlier {
            id: r.get(0)?,
            saved: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            relation: r.get(2)?,
            story: crate::words::clip(
                &crate::words::headed(headline.as_deref(), &window(&body, query, chars)),
                chars,
            ),
        })
    })?;
    rows.map(|earlier| {
        let mut earlier = earlier?;
        earlier.story = crate::record::as_signed(conn, earlier.id, earlier.story)?;
        Ok(earlier)
    })
    .collect()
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
    fn a_relation_that_says_something_about_a_fact_comes_before_one_that_only_shares_a_subject() {
        let conn = ledger();
        let base = note(
            &conn,
            "2026-11-01",
            "ratio 6 oz
refs: none",
        );
        let seen = note(
            &conn,
            "2026-11-02",
            &format!(
                "same subject
refs: see #{base}"
            ),
        );
        let built = note(
            &conn,
            "2026-11-03",
            &format!(
                "adds to it
refs: builds on #{base}"
            ),
        );
        rebuild_edges(&conn).unwrap();
        let ids: Vec<i64> = later(&conn, base, 2)
            .unwrap()
            .iter()
            .map(|l| l.id)
            .collect();
        assert_eq!(ids, [built, seen]);
        let only: Vec<i64> = later(&conn, base, 1)
            .unwrap()
            .iter()
            .map(|l| l.id)
            .collect();
        assert_eq!(only, [built]);
    }

    #[test]
    fn a_chain_of_replacements_is_carried_to_its_oldest_value() {
        let conn = ledger();
        let a = note(
            &conn,
            "2026-11-01",
            "ratio 6 oz
refs: none",
        );
        let b = note(
            &conn,
            "2026-11-02",
            &format!(
                "ratio 8 oz
refs: supersedes #{a}"
            ),
        );
        let c = note(
            &conn,
            "2026-11-03",
            &format!(
                "ratio 10 oz
refs: supersedes #{b}"
            ),
        );
        rebuild_edges(&conn).unwrap();
        let ids: Vec<i64> = earlier(&conn, c, 5, 200, None)
            .unwrap()
            .iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids, [b, a]);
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
        let got = earlier(&conn, new, 5, 200, None).unwrap();
        assert_eq!(got.len(), 2);
        // The replaced one first, though replaced, with its own words.
        assert_eq!(got[0].id, old);
        assert_eq!(got[0].relation, "supersedes");
        assert_eq!(got[0].story, "one tablespoon per 6 oz of water");
        assert_eq!(got[1].id, ctx);
        assert!(earlier(&conn, old, 5, 200, None).unwrap().is_empty());
        // Its headline says what it held, whatever of its story was asked for.
        conn.execute(
            "UPDATE insights SET headline = 'a spoon per 6 oz' WHERE id = ?1",
            [old],
        )
        .unwrap();
        let got = earlier(&conn, new, 5, 200, Some("tablespoon water")).unwrap();
        assert_eq!(
            got[0].story,
            "a spoon per 6 oz. one tablespoon per 6 oz of water"
        );
    }

    #[test]
    fn a_note_that_does_not_count_is_not_quoted_under_another() {
        let conn = ledger();
        let ids = ["active", "superseded", "waiting", "refused"].map(|status| {
            let id = note(&conn, "2026-11-01", status);
            conn.execute(
                "UPDATE insights SET status = ?1 WHERE id = ?2",
                params![status, id],
            )
            .unwrap();
            id
        });
        let new = note(&conn, "2026-11-02", "the new value");
        let refs = ids.map(|id| crate::refs::Ref {
            relation: crate::refs::Relation::See,
            id,
        });
        crate::refs::declare_on(&conn, new, &refs).unwrap();
        let got = earlier(&conn, new, 9, 200, None).unwrap();
        let mut said: Vec<&str> = got.iter().map(|e| e.story.as_str()).collect();
        said.sort();
        assert_eq!(said, ["active", "superseded"]);
    }

    #[test]
    fn the_window_is_where_the_query_is_not_the_opening() {
        let text = format!(
            "{} the French press ratio was one tablespoon per 6 oz of water. {}",
            "Weekend notes on hiking, the car, the garden and the plans. ".repeat(4),
            "Then more about the trip and the weather and the hotel. ".repeat(4)
        );
        let got = window(&text, Some("French press water ratio"), 80);
        assert!(got.contains("6 oz of water"), "{got}");
        assert!(got.starts_with("...") && got.ends_with("..."), "{got}");
        assert!(got.chars().count() <= 80, "{got}");
        // No query: the opening, as before.
        assert!(window(&text, None, 80).starts_with("Weekend notes"));
        // A word the note repeats everywhere does not pull the window.
        assert!(window(&text, Some("the"), 80).starts_with("Weekend notes"));
    }
}
