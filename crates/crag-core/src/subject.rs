//! A note's subject: a short key the saving agent writes for what the note is
//! about (`user.wearable_device`, `deploy.restart-procedure`). It is the
//! agent's declaration, never derived from the note's words. Notes with the
//! same key in the same project are about the same thing, so the earlier ones
//! are found exactly, not searched for: at save each must have a declared
//! relation, and at delivery the newest is named beside an older one.

use anyhow::Result;
use rusqlite::{params, Connection};

/// Longest subject key, in characters.
pub const MAX_CHARS: usize = 80;

/// The key as stored: trimmed and lower-cased, so `User.Wearable_Device` and
/// `user.wearable_device` are one key. `Err` with the reason when it is empty,
/// too long, or has a character other than letters, digits, `.`, `_`, `-`
/// and `/`.
pub fn normalise(raw: &str) -> std::result::Result<String, String> {
    let s = raw.trim().to_lowercase();
    if s.is_empty() {
        return Err(
            "subject is empty: name what the note is about, e.g. user.wearable_device".into(),
        );
    }
    if s.chars().count() > MAX_CHARS {
        return Err(format!(
            "subject is {} characters; keep it to {MAX_CHARS}",
            s.chars().count()
        ));
    }
    if let Some(c) = s
        .chars()
        .find(|c| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')))
    {
        return Err(format!(
            "subject has {c:?}: use letters, digits and . _ - / only, e.g. user.wearable_device"
        ));
    }
    Ok(s)
}

/// One live note of a subject.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Same {
    pub id: i64,
    pub saved: String,
    pub headline: Option<String>,
}

/// The live notes of `subject` in `project` other than `except`, newest
/// first.
pub fn live(
    conn: &Connection,
    project: Option<&str>,
    subject: &str,
    except: Option<i64>,
) -> Result<Vec<Same>> {
    let mut stmt = conn.prepare(
        "SELECT id, created_at, headline FROM insights
          WHERE subject = ?1 AND COALESCE(project, '') = COALESCE(?2, '')
            AND origin = 'ledger' AND status = 'active' AND superseded_by IS NULL
            AND id != COALESCE(?3, -1)
          ORDER BY created_at DESC, id DESC",
    )?;
    let rows = stmt.query_map(params![subject, project, except], |r| {
        Ok(Same {
            id: r.get(0)?,
            saved: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            headline: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The note saved after `id` with the same subject and project, the newest,
/// when there is one: what a reader of `id` sees beside it, so an update
/// nobody declared still cannot hide behind an older value.
pub fn newer(conn: &Connection, id: i64) -> Result<Option<Same>> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT subject, project, created_at FROM insights WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((Some(subject), project, Some(at))) = row else {
        return Ok(None);
    };
    Ok(live(conn, project.as_deref(), &subject, Some(id))?
        .into_iter()
        .find(|s| s.saved > at))
}

/// A note's place on its subject: the key, the newest live note when it is
/// not this one, the earlier ones with their words (at most `n`), and the
/// notes saved without seeing each other, when there are any.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Slot {
    pub subject: String,
    pub current: Option<Same>,
    pub earlier: Vec<Earlier>,
    pub unresolved: Vec<Unresolved>,
}

/// A live note of a subject that the newest one was saved without seeing,
/// or the newest itself when there is such a note.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Unresolved {
    pub id: i64,
    pub saved: String,
    pub machine: Option<String>,
    pub harness: Option<String>,
}

/// The live notes of `subject` in `project` that were saved without seeing
/// each other, newest first; empty when there are none.
///
/// Each note records which notes on its subject its machine held when it
/// was saved ([`crate::origin::record_follows`]). Following those links back
/// from the newest live note reaches every note it was written over, and
/// those are its earlier values. A live note it never reached was saved
/// elsewhere before the machines synced: the subject has two values and
/// nothing says which stands, until a note saved over both settles it. Only
/// notes saved since the links were recorded can say this; for an older
/// newest note, nothing is reported.
pub fn unresolved(
    conn: &Connection,
    project: Option<&str>,
    subject: &str,
) -> Result<Vec<Unresolved>> {
    let all = live(conn, project, subject, None)?;
    if all.len() < 2 {
        return Ok(Vec::new());
    }
    let newest = all[0].id;
    let known: i64 = conn
        .query_row(
            "SELECT follows_known FROM note_origin WHERE note_id = ?1",
            [newest],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if known == 0 {
        return Ok(Vec::new());
    }
    let key_of = |id: i64| crate::origin::key_for(conn, id).ok().flatten();
    let mut reached = std::collections::HashSet::new();
    let mut todo: Vec<String> = key_of(newest).into_iter().collect();
    let mut follows =
        conn.prepare_cached("SELECT follows FROM note_follows WHERE note_key = ?1")?;
    while let Some(k) = todo.pop() {
        let next: Vec<String> = follows
            .query_map([&k], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for f in next {
            if reached.insert(f.clone()) {
                todo.push(f);
            }
        }
    }
    let unseen: Vec<&Same> = all[1..]
        .iter()
        .filter(|s| key_of(s.id).is_some_and(|k| !reached.contains(&k)))
        .collect();
    if unseen.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for s in std::iter::once(&all[0]).chain(unseen) {
        let o = crate::origin::of(conn, s.id)?;
        out.push(Unresolved {
            id: s.id,
            saved: s.saved.clone(),
            machine: o.as_ref().and_then(|o| o.machine.clone()),
            harness: o.and_then(|o| o.harness),
        });
    }
    Ok(out)
}

/// An earlier note of a subject, with what it said.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Earlier {
    pub id: i64,
    pub saved: String,
    pub said: String,
}

/// `id`'s slot, or `None` for a note with no subject. The newest note of a
/// subject is current: a rule on the key the agent wrote and the time it
/// was saved, never on the words.
pub fn slot(conn: &Connection, id: i64, n: usize) -> Result<Option<Slot>> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT subject, project, created_at FROM insights WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    let Some((Some(subject), project, at)) = row else {
        return Ok(None);
    };
    let at = at.unwrap_or_default();
    let all = live(conn, project.as_deref(), &subject, Some(id))?;
    let current = all.iter().find(|s| s.saved > at).cloned();
    let earlier = all
        .iter()
        .filter(|s| s.saved <= at)
        .take(n)
        .map(|s| Earlier {
            id: s.id,
            saved: s.saved.clone(),
            said: conn
                .query_row("SELECT content FROM insights WHERE id = ?1", [s.id], |r| {
                    r.get::<_, String>(0)
                })
                .map(|c| crate::words::clip(&crate::recall::sentences::flat_body(&c), 240))
                .unwrap_or_default(),
        })
        .collect();
    let unresolved = unresolved(conn, project.as_deref(), &subject)?;
    Ok(Some(Slot {
        subject,
        current,
        earlier,
        unresolved,
    }))
}

/// The subjects used in `project`, most used first, at most `n`: what a
/// saving agent reuses instead of inventing a second name for one thing.
pub fn used(conn: &Connection, project: Option<&str>, n: usize) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT subject FROM insights
          WHERE subject IS NOT NULL AND COALESCE(project, '') = COALESCE(?1, '')
            AND status = 'active' AND superseded_by IS NULL
          GROUP BY subject ORDER BY COUNT(*) DESC, MAX(created_at) DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![project, n as i64], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subject_is_one_key_whatever_its_case_and_refuses_prose() {
        assert_eq!(
            normalise(" User.Wearable_Device ").unwrap(),
            "user.wearable_device"
        );
        assert!(normalise("").is_err());
        assert!(normalise("what the user wears")
            .unwrap_err()
            .contains("' '"));
        assert!(normalise(&"a".repeat(81)).is_err());
    }

    #[test]
    fn the_newest_live_note_of_a_subject_is_found_exactly() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let put = |story: &str, subject: &str, at: &str| -> i64 {
            let id =
                crate::recall::save_note(&conn, story, Some("p"), "decision", None, None).unwrap();
            conn.execute(
                "UPDATE insights SET subject = ?1, created_at = ?2 WHERE id = ?3",
                params![subject, at, id],
            )
            .unwrap();
            id
        };
        let old = put(
            "wears a smartwatch daily",
            "user.wearable_device",
            "2026-01-01T00:00:00Z",
        );
        let other = put("owns a cat", "user.pets", "2026-02-01T00:00:00Z");
        let new = put(
            "switched to a ring tracker",
            "user.wearable_device",
            "2026-03-01T00:00:00Z",
        );
        let same: Vec<i64> = live(&conn, Some("p"), "user.wearable_device", None)
            .unwrap()
            .iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(same, [new, old]);
        assert_eq!(newer(&conn, old).unwrap().unwrap().id, new);
        assert!(newer(&conn, new).unwrap().is_none());
        assert!(newer(&conn, other).unwrap().is_none());
        assert_eq!(
            used(&conn, Some("p"), 5).unwrap()[0],
            "user.wearable_device"
        );
    }
}
