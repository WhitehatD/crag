//! A note's subject: a short key the saving agent writes for what the note is
//! about (`user.wearable_device`, `deploy.restart-procedure`). It is the
//! agent's declaration, never derived from the note's words. Notes with the
//! same key in the same project are about the same thing, so the earlier ones
//! are found exactly, not searched for: at save each must have a declared
//! relation, and at delivery the newest is named beside an older one.

use crate::store::stamp;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};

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

impl Same {
    /// Whether this note is newer than the one saved at `at` as number `id`:
    /// the later one, and of two saved at one moment the one numbered later.
    fn newer_than(&self, at: &str, id: i64) -> bool {
        (self.saved.as_str(), self.id) > (at, id)
    }
}

/// The live notes of `subject` in `project` other than `except`, newest
/// first.
pub fn live(
    conn: &Connection,
    project: Option<&str>,
    subject: &str,
    except: Option<i64>,
) -> Result<Vec<Same>> {
    let mut stmt = conn.prepare_cached(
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

/// The note that answers for note `id`: itself when it is live and has no
/// subject or is the newest on it, the newest one when that is another, and
/// none when `id` was replaced, deleted or never a note. The one place that
/// says which note of a subject stands.
pub fn current(conn: &Connection, id: i64) -> Result<Option<i64>> {
    const LIVE: &str = "origin = 'ledger' AND status = 'active' AND superseded_by IS NULL";
    let row: Option<(Option<String>, Option<String>)> = conn
        .prepare_cached(&format!(
            "SELECT subject, project FROM insights WHERE id = ?1 AND {LIVE}"
        ))?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((subject, project)) = row else {
        return Ok(None);
    };
    let Some(subject) = subject.filter(|s| !s.is_empty()) else {
        return Ok(Some(id));
    };
    let newest = conn
        .prepare_cached(&format!(
            "SELECT id FROM insights
              WHERE subject = ?1 AND COALESCE(project, '') = COALESCE(?2, '') AND {LIVE}
              ORDER BY created_at DESC, id DESC LIMIT 1"
        ))?
        .query_row(params![subject, project], |r| r.get(0))?;
    Ok(Some(newest))
}

/// The date of a note saved on `subject` when the clock says `now`: `now`, or
/// just after the newest note of the subject when that one is dated later. A
/// clock that was set back does not make the newest value an old one.
pub fn dated(conn: &Connection, project: Option<&str>, subject: &str, now: &str) -> Result<String> {
    let newest = live(conn, project, subject, None)?.into_iter().next();
    let after = newest.filter(|n| n.saved.as_str() >= now).and_then(|n| {
        let at = stamp::parse_iso_micros(&n.saved)?;
        // A date written to the second sorts after the same second with a
        // fraction, so there the next second is the one that follows it.
        let next = [1, 1_000_000].map(|us| stamp::iso(std::time::Duration::from_micros(at + us)));
        next.into_iter().find(|t| *t > n.saved)
    });
    Ok(after.unwrap_or_else(|| now.to_string()))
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
        .find(|s| s.newer_than(&at, id)))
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
    unresolved_among(conn, &live(conn, project, subject, None)?)
}

/// [`unresolved`], of `all` the live notes of a subject, newest first.
fn unresolved_among(conn: &Connection, all: &[Same]) -> Result<Vec<Unresolved>> {
    if all.len() < 2 {
        return Ok(Vec::new());
    }
    let newest = all[0].id;
    let known: i64 = conn
        .prepare_cached("SELECT follows_known FROM note_origin WHERE note_id = ?1")?
        .query_row([newest], |r| r.get(0))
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

/// An earlier note of a subject, with what it said ([`crate::words::headed`]).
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
        .prepare_cached("SELECT subject, project, created_at FROM insights WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .ok();
    let Some((Some(subject), project, at)) = row else {
        return Ok(None);
    };
    let at = at.unwrap_or_default();
    let all = live(conn, project.as_deref(), &subject, None)?;
    let others = || all.iter().filter(|s| s.id != id);
    let current = others().find(|s| s.newer_than(&at, id)).cloned();
    let mut words = conn.prepare_cached("SELECT headline, content FROM insights WHERE id = ?1")?;
    let earlier = others()
        .filter(|s| !s.newer_than(&at, id))
        .take(n)
        .map(|s| Earlier {
            id: s.id,
            saved: s.saved.clone(),
            said: words
                .query_row([s.id], |r| {
                    Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
                })
                .map(|(headline, story)| {
                    let story = crate::recall::sentences::flat_body(&story);
                    crate::words::clip(&crate::words::headed(headline.as_deref(), &story), 240)
                })
                .unwrap_or_default(),
        })
        .collect();
    let unresolved = unresolved_among(conn, &all)?;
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
        let speaks = |id| current(&conn, id).unwrap();
        assert_eq!(
            [speaks(old), speaks(new), speaks(other), speaks(99)],
            [Some(new), Some(new), Some(other), None]
        );
        assert!(newer(&conn, other).unwrap().is_none());
        assert_eq!(
            used(&conn, Some("p"), 5).unwrap()[0],
            "user.wearable_device"
        );
        crate::source::supersede(&conn, other, new).unwrap();
        assert_eq!(
            [speaks(old), speaks(new)],
            [Some(old), None],
            "what replaced the newest leaves the one before it"
        );
    }

    #[test]
    fn of_two_notes_saved_at_one_moment_the_later_number_stands() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        for id in [1, 2] {
            conn.execute(
                "INSERT INTO insights (id, project, type, content, subject, created_at)
                 VALUES (?1, 'p', 'decision', 'a port', 'port', '2026-01-01T00:00:00.000000+00:00')",
                [id],
            )
            .unwrap();
        }
        assert_eq!(current(&conn, 1).unwrap(), Some(2));
        assert_eq!(newer(&conn, 1).unwrap().unwrap().id, 2);
        assert!(newer(&conn, 2).unwrap().is_none());
        let first = slot(&conn, 1, 3).unwrap().unwrap();
        assert_eq!((first.current.unwrap().id, first.earlier.len()), (2, 0));
        let second = slot(&conn, 2, 3).unwrap().unwrap();
        assert_eq!((second.current.is_none(), second.earlier[0].id), (true, 1));
    }

    #[test]
    fn the_older_value_is_said_first_however_its_story_opens() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let story = "When a van is loaded or a round is planned: at most 40 crates go in it.";
        for (id, headline) in [
            (1, None),
            (2, Some("40 crates a van")),
            (3, Some("36 a van")),
        ] {
            conn.execute(
                "INSERT INTO insights (id, project, type, content, headline, subject, created_at)
                 VALUES (?1, 'p', 'decision', ?2, ?3, 'van.load', '2026-01-01T00:00:00Z')",
                params![id, story, headline],
            )
            .unwrap();
        }
        let said: Vec<String> = slot(&conn, 3, 3)
            .unwrap()
            .unwrap()
            .earlier
            .into_iter()
            .map(|e| e.said)
            .collect();
        assert_eq!(said, [format!("40 crates a van. {story}"), story.into()]);
    }

    #[test]
    fn a_note_is_dated_after_the_one_it_follows_whatever_the_clock_says() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let at = |saved: &str, now: &str| {
            conn.execute("DELETE FROM insights", []).unwrap();
            conn.execute(
                "INSERT INTO insights (project, type, content, subject, created_at)
                 VALUES ('p', 'decision', 'a port', 'port', ?1)",
                [saved],
            )
            .unwrap();
            dated(&conn, Some("p"), "port", now).unwrap()
        };
        let (then, later) = (
            "2026-12-22T10:00:00.999999+00:00",
            "2026-12-22T10:00:01.000000+00:00",
        );
        assert_eq!(at(then, "1999-12-31T00:00:00.000000+00:00"), later);
        assert_eq!(at(then, then), later);
        assert_eq!(
            at(then, "2027-01-01T00:00:00.000000+00:00"),
            "2027-01-01T00:00:00.000000+00:00"
        );
        let got = at("2026-12-22T10:00:00Z", "1999-12-31T00:00:00.000000+00:00");
        assert_eq!(got, later, "a date written to the second");
        assert_eq!(
            at("no date", "1999-12-31T00:00:00.000000+00:00"),
            "1999-12-31T00:00:00.000000+00:00"
        );
        assert_eq!(
            dated(&conn, None, "port", then).unwrap(),
            then,
            "another project's"
        );
    }
}
