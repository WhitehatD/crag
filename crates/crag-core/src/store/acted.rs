//! Whether a delivered fact was acted on: the loop, measured.
//!
//! crag's promise is not that it notices a statement went wrong; it is that
//! the agent hears it before acting and the memory ends up right. Noticing
//! is half of that. This module is the other half's evidence: every fact
//! that asked for action (`VIOLATED`, `CHANGED`, `ANSWER`) is logged as it
//! reaches a session, and whether anything followed is derived later from
//! what the ledger already records, never claimed by anyone:
//!
//! * the check was retired after it was shown;
//! * a check replacing it was admitted after it was shown;
//! * its note was superseded after it was shown;
//! * the agent answered it after it was shown;
//! * or its fact now holds: the code or the line was fixed.
//!
//! A tally of facts shown and facts closed, and the list of facts that ask
//! for action and no session was ever shown: the loop's open ends.

use crate::fact::Fact;
use crate::store::Store;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

/// Where a fact reached the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// The prompt block, before the agent answers.
    Prompt,
    /// The line after a tool call that touched what the check reads.
    PostTool,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::Prompt => "prompt",
            Surface::PostTool => "post-tool",
        }
    }
}

/// Log that `fact` of `check_id` reached `session` through `surface`: the one
/// delivery log. Every fact is logged; the loop ([`tally`]) counts only those
/// that ask for action.
pub fn record(
    conn: &Connection,
    session: &str,
    check_id: i64,
    fact: Fact,
    surface: Surface,
    now: &str,
) -> Result<bool> {
    conn.execute(
        "INSERT INTO fact_deliveries (session_id, check_id, fact, surface, delivered_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![session, check_id, fact.as_str(), surface.as_str(), now],
    )?;
    Ok(true)
}

/// The fact `check_id` was last shown to `session` as through `surface`, if
/// it ever was.
pub fn last_shown(
    conn: &Connection,
    session: &str,
    check_id: i64,
    surface: Surface,
) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached(
            "SELECT fact FROM fact_deliveries
              WHERE session_id = ?1 AND check_id = ?2 AND surface = ?3
              ORDER BY id DESC LIMIT 1",
        )?
        .query_row(params![session, check_id, surface.as_str()], |r| r.get(0))
        .optional()?)
}

/// What followed one delivered fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
    Retired,
    Replaced,
    Superseded,
    Answered,
    Fixed,
    /// Nothing yet.
    Open,
}

impl Followed {
    pub fn as_str(self) -> &'static str {
        match self {
            Followed::Retired => "retired",
            Followed::Replaced => "replaced",
            Followed::Superseded => "superseded",
            Followed::Answered => "answered",
            Followed::Fixed => "fixed",
            Followed::Open => "open",
        }
    }
}

/// One check whose fact asks for action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub check_id: i64,
    pub source_id: i64,
    pub project: Option<String>,
    pub fact: Fact,
    pub claim: String,
    /// When a session was last shown it, if one ever was.
    pub last_shown: Option<String>,
}

/// The loop, counted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    /// Checks whose action-asking fact reached a session at least once.
    pub delivered: usize,
    /// Of those, the ones something followed, by what.
    pub acted: Vec<(Followed, usize)>,
    /// Delivered, and still asking.
    pub open: Vec<Pending>,
    /// Asking for action now, and never shown to any session.
    pub unseen: Vec<Pending>,
}

impl Tally {
    pub fn acted_total(&self) -> usize {
        self.acted.iter().map(|(_, n)| n).sum()
    }
}

/// What followed the FIRST time `check_id`'s fact was shown, judged from
/// the ledger as it stands. `fact_now` is the check's fact from its latest
/// reading; `None` when the check is no longer live.
fn followed(
    conn: &Connection,
    check_id: i64,
    first_shown: &str,
    fact_now: Option<Fact>,
) -> Result<Followed> {
    let after = |sql: &str| -> Result<bool> {
        Ok(conn
            .query_row(sql, params![check_id, first_shown], |_| Ok(()))
            .optional()?
            .is_some())
    };
    if after("SELECT 1 FROM checks WHERE replaces_check_id = ?1 AND created_at > ?2")? {
        return Ok(Followed::Replaced);
    }
    if after("SELECT 1 FROM checks WHERE id = ?1 AND retired_at > ?2")? {
        return Ok(Followed::Retired);
    }
    if after(
        "SELECT 1 FROM checks c JOIN insights i ON i.id = c.insight_id
          WHERE c.id = ?1 AND i.superseded_at > ?2",
    )? {
        return Ok(Followed::Superseded);
    }
    // An answer is a result the agent reported: it carries a harness or a
    // stated conclusion, a reading crag took carries neither.
    if after(
        "SELECT 1 FROM check_results r JOIN check_lanes l ON l.id = r.check_lane_id
          JOIN checks c ON c.id = l.check_id
          WHERE l.check_id = ?1 AND c.kind = 'judged' AND r.ran_at > ?2",
    )? {
        return Ok(Followed::Answered);
    }
    Ok(match fact_now {
        Some(Fact::Holds) => Followed::Fixed,
        Some(_) => Followed::Open,
        // Gone some way the ledger does not name: counted as retired.
        None => Followed::Retired,
    })
}

/// Every live check of an active note, with its note, project, current fact
/// and statement: `(source, project, fact, claim)` by check id.
type Facts = std::collections::HashMap<i64, (i64, Option<String>, Fact, String)>;

/// What a check's fact is worked out from, as one string: its trust and
/// update time, its latest reading on any lane, and the statement it is
/// placed on. Equal signatures mean an equal fact.
const SIGNATURE: &str = "c.trust || '|' || COALESCE(c.updated_at, '') || '|' ||
       COALESCE((SELECT MAX(r.id) FROM check_lanes l JOIN check_results r
                  ON r.check_lane_id = l.id WHERE l.check_id = c.id), 0) || '|' ||
       COALESCE((SELECT MAX(s.rowid) FROM check_sites s WHERE s.check_id = c.id), 0)";

/// Every live check's current fact, working out again only the checks whose
/// [`SIGNATURE`] moved since `fact_cache` last saw them. With `persist` (the
/// write connection), what was worked out is kept and rows of checks no longer
/// live are dropped; without it the cache is only read.
pub fn facts_now(store: &Store, device: &str, persist: Option<&Connection>) -> Result<Facts> {
    let conn = store.conn();
    let cached = crate::store::schema::has_table(conn, "fact_cache")?;
    let sql = format!(
        "SELECT c.id, i.id, i.project, {SIGNATURE}, {}
           FROM checks c JOIN insights i ON i.id = c.insight_id
           {}
          WHERE c.retired_at IS NULL AND i.status = 'active' AND i.superseded_by IS NULL",
        if cached {
            "f.sig, f.fact, f.claim"
        } else {
            "NULL, NULL, NULL"
        },
        if cached {
            "LEFT JOIN fact_cache f ON f.check_id = c.id"
        } else {
            ""
        },
    );
    type Row = (
        i64,
        i64,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = conn
        .prepare(&sql)?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut now = Facts::new();
    let mut fresh: Vec<(i64, String, Fact, String)> = Vec::new();
    for (id, source, project, sig, old_sig, old_fact, old_claim) in rows {
        let kept = if old_sig.as_deref() == Some(sig.as_str()) {
            old_fact.as_deref().and_then(Fact::parse).zip(old_claim)
        } else {
            None
        };
        let (fact, claim) = match kept {
            Some(k) => k,
            None => {
                let Some(d) = store.delivery_of(id, device)? else {
                    continue;
                };
                let claim = crate::verdict::statement_text(&d.check).to_string();
                let fact = d.fact();
                fresh.push((id, sig, fact, claim.clone()));
                (fact, claim)
            }
        };
        now.insert(id, (source, project, fact, claim));
    }
    if let (Some(w), true) = (persist, cached) {
        let tx = w.unchecked_transaction()?;
        for (id, sig, fact, claim) in &fresh {
            tx.execute(
                "INSERT INTO fact_cache (check_id, sig, fact, claim) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(check_id) DO UPDATE SET
                     sig = excluded.sig, fact = excluded.fact, claim = excluded.claim",
                params![id, sig, fact.as_str(), claim],
            )?;
        }
        tx.execute(
            "DELETE FROM fact_cache WHERE check_id IN
               (SELECT id FROM checks WHERE retired_at IS NOT NULL)",
            [],
        )?;
        tx.commit()?;
    }
    Ok(now)
}

/// How many live checks of `project` (every project when `None`) ask for
/// action now, from the fact cache: what a reply that changed one says is
/// still owed, so the agent knows where it stands without asking again.
pub fn owed_in(
    store: &Store,
    device: &str,
    project: Option<&str>,
    write: &Connection,
) -> Result<usize> {
    Ok(facts_now(store, device, Some(write))?
        .values()
        .filter(|(_, p, fact, _)| {
            fact.asks_for_action() && (project.is_none() || p.as_deref() == project)
        })
        .count())
}

/// Count the loop over the whole ledger, from each live check's latest
/// reading on `device`. Reads nothing new: this is what is recorded.
pub fn tally(store: &Store, device: &str) -> Result<Tally> {
    tally_with(store, facts_now(store, device, None)?)
}

/// Whether a check was reviewed: an agent was shown it beside its statement
/// and kept it. Recorded, never judged: a check is reviewed once a session
/// was delivered it (any surface), or when it replaced a check a session was
/// delivered before it was written, since the agent that wrote it had both
/// in front of it. The only check never reviewed is one no session needed.
const REVIEWED: &str = "(EXISTS (SELECT 1 FROM fact_deliveries f WHERE f.check_id = c.id)
     OR EXISTS (SELECT 1 FROM fact_deliveries f
                 WHERE f.check_id = c.replaces_check_id AND f.delivered_at < c.created_at))";

/// Live checks, reviewed and not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reviews {
    pub reviewed: usize,
    pub unreviewed: usize,
}

/// [`REVIEWED`], counted over every live check.
pub fn reviews(conn: &Connection) -> Result<Reviews> {
    let live: i64 = conn.query_row(
        "SELECT COUNT(*) FROM checks WHERE retired_at IS NULL",
        [],
        |r| r.get(0),
    )?;
    if !crate::store::schema::has_table(conn, "fact_deliveries")? {
        return Ok(Reviews {
            reviewed: 0,
            unreviewed: live as usize,
        });
    }
    let reviewed: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM checks c WHERE c.retired_at IS NULL AND {REVIEWED}"),
        [],
        |r| r.get(0),
    )?;
    Ok(Reviews {
        reviewed: reviewed as usize,
        unreviewed: (live - reviewed) as usize,
    })
}

/// When `check_id` was first reviewed ([`REVIEWED`]), if it was.
pub fn reviewed_at(conn: &Connection, check_id: i64) -> Result<Option<String>> {
    if !crate::store::schema::has_table(conn, "fact_deliveries")? {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT MIN(at) FROM (
               SELECT f.delivered_at AS at FROM fact_deliveries f WHERE f.check_id = ?1
               UNION ALL
               SELECT c.created_at FROM checks c
                WHERE c.id = ?1 AND EXISTS (SELECT 1 FROM fact_deliveries f
                       WHERE f.check_id = c.replaces_check_id AND f.delivered_at < c.created_at))",
            [check_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// [`tally`], keeping what it worked out in `fact_cache` through `write`.
pub fn tally_cached(store: &Store, device: &str, write: &Connection) -> Result<Tally> {
    tally_with(store, facts_now(store, device, Some(write))?)
}

fn tally_with(store: &Store, now: Facts) -> Result<Tally> {
    let conn = store.conn();

    // A ledger an older daemon has not migrated has no log yet: nothing
    // has been delivered that the log could have seen.
    let logged = crate::store::schema::has_table(conn, "fact_deliveries")?;
    let shown: Vec<(i64, String, String)> = if !logged {
        Vec::new()
    } else {
        let mut stmt = conn.prepare(
            "SELECT check_id, MIN(delivered_at), MAX(delivered_at)
               FROM fact_deliveries WHERE fact IN ('violated', 'changed', 'answer')
              GROUP BY check_id ORDER BY check_id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut tally = Tally {
        delivered: shown.len(),
        ..Tally::default()
    };
    let mut counts: std::collections::BTreeMap<&'static str, (Followed, usize)> =
        std::collections::BTreeMap::new();
    for (check_id, first, last) in &shown {
        let current = now.get(check_id);
        match followed(conn, *check_id, first, current.map(|c| c.2))? {
            Followed::Open => {
                if let Some((source, project, fact, claim)) = current {
                    tally.open.push(Pending {
                        check_id: *check_id,
                        source_id: *source,
                        project: project.clone(),
                        fact: *fact,
                        claim: claim.clone(),
                        last_shown: Some(last.clone()),
                    });
                }
            }
            f => counts.entry(f.as_str()).or_insert((f, 0)).1 += 1,
        }
    }
    tally.acted = counts.into_values().collect();
    let seen: std::collections::HashSet<i64> = shown.iter().map(|s| s.0).collect();
    let mut unseen: Vec<Pending> = now
        .into_iter()
        .filter(|(id, (_, _, fact, _))| fact.asks_for_action() && !seen.contains(id))
        .map(|(check_id, (source_id, project, fact, claim))| Pending {
            check_id,
            source_id,
            project,
            fact,
            claim,
            last_shown: None,
        })
        .collect();
    unseen.sort_by(|a, b| {
        (a.fact, a.project.as_deref(), a.check_id).cmp(&(b.fact, b.project.as_deref(), b.check_id))
    });
    tally.unseen = unseen;
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recall::{attach, save_note, CheckDraft};
    use crate::spec::{Kind, Spec};
    use serde_json::json;

    fn ledger(tag: &str) -> (std::path::PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("crag-acted-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = Connection::open(&db).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        (db, conn)
    }

    /// A trusted check on its own note whose one reading is `reply` on lane
    /// `here`: an empty reply is a file read with no match, so `CHANGED`.
    fn check(conn: &Connection, claim: &str, readings: &[&str]) -> i64 {
        let story = format!("a.rs holds {claim}");
        let note = save_note(conn, &story, Some("p"), "decision", None, None).unwrap();
        let draft = CheckDraft {
            claim: format!("{claim} in a.rs"),
            kind: Kind::FileContains,
            spec: Spec(json!({ "path": "a.rs", "pattern": claim })),
            label: None,
            reads: Vec::new(),
        };
        let id = attach(conn, note, &draft, &|_| None, None).unwrap();
        conn.execute("UPDATE checks SET trust = 'trusted' WHERE id = ?1", [id])
            .unwrap();
        conn.execute(
            "INSERT INTO check_lanes (check_id, device_id, created_at) VALUES (?1, 'here', 't0')",
            [id],
        )
        .unwrap();
        let lane = conn.last_insert_rowid();
        for (seq, reply) in readings.iter().enumerate() {
            conn.execute(
                "INSERT INTO check_results
                     (check_lane_id, seq, outcome, reply, state, grade, receipt_json, ran_at)
                 VALUES (?1, ?2, 'found', ?3, 'first', 'measured', '{}', ?4)",
                params![
                    lane,
                    seq as i64 + 1,
                    reply,
                    format!("2026-10-1{seq}T00:00:00Z")
                ],
            )
            .unwrap();
        }
        id
    }

    #[test]
    fn a_fact_nobody_was_shown_is_unseen_and_one_shown_is_open_until_something_follows() {
        let (db, conn) = ledger("unseen");
        let changed = check(&conn, "fn alpha", &["a.rs: fn alpha", ""]);
        let holds = check(&conn, "fn beta", &["a.rs: fn beta"]);
        let store = Store::open_readonly(&db).unwrap();

        let t = tally(&store, "here").unwrap();
        assert_eq!(t.delivered, 0);
        assert_eq!(
            t.unseen.iter().map(|p| p.check_id).collect::<Vec<_>>(),
            vec![changed]
        );
        assert_eq!(t.unseen[0].fact, Fact::Changed);

        // A HOLDS reaching a session is logged, and the loop does not count
        // it: it asks nothing.
        assert!(record(
            &conn,
            "s1",
            holds,
            Fact::Holds,
            Surface::Prompt,
            "2026-10-15T00:00:00Z"
        )
        .unwrap());
        assert!(record(
            &conn,
            "s1",
            changed,
            Fact::Changed,
            Surface::Prompt,
            "2026-10-15T00:00:00Z"
        )
        .unwrap());
        let t = tally(&store, "here").unwrap();
        assert_eq!(
            (t.delivered, t.acted_total(), t.open.len(), t.unseen.len()),
            (1, 0, 1, 0)
        );
    }

    #[test]
    fn a_check_is_reviewed_once_delivered_or_written_to_replace_a_delivered_one() {
        let (_db, conn) = ledger("reviewed");
        let shown = check(&conn, "fn a", &["a.rs: fn a"]);
        let never = check(&conn, "fn b", &["a.rs: fn b"]);
        assert_eq!(
            reviews(&conn).unwrap(),
            Reviews {
                reviewed: 0,
                unreviewed: 2
            }
        );
        record(
            &conn,
            "s",
            shown,
            Fact::Holds,
            Surface::Prompt,
            "2026-10-15T00:00:00Z",
        )
        .unwrap();
        assert_eq!(
            reviews(&conn).unwrap(),
            Reviews {
                reviewed: 1,
                unreviewed: 1
            }
        );
        assert_eq!(
            reviewed_at(&conn, shown).unwrap().as_deref(),
            Some("2026-10-15T00:00:00Z")
        );
        assert_eq!(reviewed_at(&conn, never).unwrap(), None);
        // The agent that replaced a delivered check had both in front of it:
        // the replacement is reviewed from the moment it was written.
        let note: i64 = conn
            .query_row(
                "SELECT insight_id FROM checks WHERE id = ?1",
                [shown],
                |r| r.get(0),
            )
            .unwrap();
        let draft = CheckDraft {
            claim: "fn a2 in a.rs".into(),
            kind: Kind::FileContains,
            spec: Spec(json!({ "path": "a.rs", "pattern": "fn a2" })),
            label: None,
            reads: Vec::new(),
        };
        let better = attach(&conn, note, &draft, &|_| None, Some(shown)).unwrap();
        assert!(reviewed_at(&conn, better).unwrap().is_some());
        assert_eq!(
            reviews(&conn).unwrap(),
            Reviews {
                reviewed: 1,
                unreviewed: 1
            }
        );
    }

    #[test]
    fn retiring_replacing_or_fixing_after_delivery_counts_as_acted_on() {
        let (db, conn) = ledger("acted");
        let retired = check(&conn, "fn a", &["x", ""]);
        let replaced = check(&conn, "fn b", &["x", ""]);
        let fixed = check(&conn, "fn c", &["x", ""]);
        for id in [retired, replaced, fixed] {
            record(
                &conn,
                "s",
                id,
                Fact::Changed,
                Surface::PostTool,
                "2026-10-15T00:00:00Z",
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE checks SET retired_at = '2026-10-16T00:00:00Z' WHERE id = ?1",
            [retired],
        )
        .unwrap();
        let note: i64 = conn
            .query_row(
                "SELECT insight_id FROM checks WHERE id = ?1",
                [replaced],
                |r| r.get(0),
            )
            .unwrap();
        let draft = CheckDraft {
            claim: "fn b2 in a.rs".into(),
            kind: Kind::FileContains,
            spec: Spec(json!({ "path": "a.rs", "pattern": "fn b2" })),
            label: None,
            reads: Vec::new(),
        };
        let new = attach(&conn, note, &draft, &|_| None, Some(replaced)).unwrap();
        conn.execute(
            "UPDATE checks SET created_at = '2026-10-16T00:00:00Z' WHERE id = ?1",
            [new],
        )
        .unwrap();
        // The line was fixed: the latest reading matches again.
        let lane: i64 = conn
            .query_row(
                "SELECT id FROM check_lanes WHERE check_id = ?1",
                [fixed],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade, receipt_json, ran_at)
             VALUES (?1, 3, 'found', 'a.rs: fn c', 'changed', 'measured', '{}', '2026-10-16T00:00:00Z')",
            [lane],
        )
        .unwrap();

        let store = Store::open_readonly(&db).unwrap();
        let t = tally(&store, "here").unwrap();
        let by: std::collections::HashMap<&str, usize> =
            t.acted.iter().map(|(f, n)| (f.as_str(), *n)).collect();
        assert_eq!(by.get("retired"), Some(&1), "{t:?}");
        assert_eq!(by.get("replaced"), Some(&1), "{t:?}");
        assert_eq!(by.get("fixed"), Some(&1), "{t:?}");
        assert_eq!((t.delivered, t.open.len()), (3, 0));
    }

    /// The cache never changes an answer: facts read through a warm cache
    /// equal facts worked out from scratch, and a new reading moves only the
    /// check it belongs to.
    #[test]
    fn the_fact_cache_gives_the_facts_worked_out_from_scratch() {
        let (db, conn) = ledger("cache");
        let a = check(&conn, "fn alpha", &["a.rs: fn alpha", ""]);
        let b = check(&conn, "fn beta", &["a.rs: fn beta"]);
        let store = Store::open_readonly(&db).unwrap();
        let scratch = facts_now(&store, "here", None).unwrap();
        let warm = facts_now(&store, "here", Some(&conn)).unwrap();
        assert_eq!(scratch, warm);
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM fact_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
        assert_eq!(facts_now(&store, "here", Some(&conn)).unwrap(), scratch);

        // b's file loses its text: only b's signature moves, and its fact
        // follows the new reading.
        let lane: i64 = conn
            .query_row("SELECT id FROM check_lanes WHERE check_id = ?1", [b], |r| {
                r.get(0)
            })
            .unwrap();
        conn.execute(
            "INSERT INTO check_results (check_lane_id, seq, outcome, reply, state, grade,
                                        receipt_json, ran_at)
             VALUES (?1, 99, 'found', '', 'stale', 'measured', '{}', 't9')",
            [lane],
        )
        .unwrap();
        let after = facts_now(&store, "here", Some(&conn)).unwrap();
        assert_eq!(after[&a], scratch[&a]);
        assert_eq!(after[&b].2, Fact::Changed);
        assert_eq!(after, facts_now(&store, "here", None).unwrap());
    }
}
