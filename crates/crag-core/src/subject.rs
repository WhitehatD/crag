//! A note's subject: a short key the saving agent writes for what the note is
//! about (`user.wearable_device`, `deploy.restart-procedure`). It is the
//! agent's declaration, never derived from the note's words. Notes with the
//! same key in the same project are about the same thing, so the earlier ones
//! are found exactly, not searched for. Each is saved over the ones there are,
//! which is what says that it is newer. When two were saved without seeing each
//! other the subject is open, and both are shown until a later note settles it.

use crate::record::{self, Placed, Places};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::Serialize;
use std::collections::HashMap;
use std::rc::Rc;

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

/// Longest headline a note carries, in characters.
pub const HEADLINE_CHARS: usize = 200;

/// Why a headline is refused, or `None`: it is there, one line, not longer
/// than [`HEADLINE_CHARS`].
pub fn headline_refusal(headline: Option<&str>) -> Option<String> {
    let h = headline.map(str::trim).unwrap_or_default();
    if h.is_empty() {
        return Some(
            "headline is missing: say in one line what this note decides, approves or finds".into(),
        );
    }
    if h.contains('\n') {
        return Some("headline is one line: no line breaks".into());
    }
    if h.chars().count() > HEADLINE_CHARS {
        return Some(format!(
            "headline is {} characters; keep it to {HEADLINE_CHARS}: the full account is the story",
            h.chars().count()
        ));
    }
    None
}

/// The heads of a subject in core `core`: its live notes that no other live note
/// stands over ([`crag_record::heads`]), newest first. One is the current value.
/// Two or more mean that nobody has said which of them holds, and nothing here
/// picks one. An absent project is the same as an empty one.
///
/// A note that is not signed yet stands over the notes it was saved over. One
/// from before the record is placed by the date it was saved, as it will be
/// signed: the newest of those is a head when nothing live is newer. So the
/// answer is the same before a note is signed and after.
pub fn heads(
    conn: &Connection,
    core: i64,
    project: Option<&str>,
    subject: &str,
) -> Result<Vec<i64>> {
    crate::record::heads(conn, core, project, subject)
}

/// What a subject is told apart by. The same key in another project or another
/// core is another subject.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    core: i64,
    /// Empty for a note of no project.
    project: String,
    subject: String,
}

/// A note's place on its subject.
#[derive(Debug, Clone, Serialize)]
pub struct Slot {
    pub subject: String,
    /// The newest head that stands over the note. `None` for a head, also when
    /// there is a newer one: that was saved without it, and does not stand in
    /// for it.
    pub current: Option<Same>,
    /// The live notes under it, newest first, at most as many as were asked for.
    /// Another head is never one of them.
    pub earlier: Vec<Quoted>,
    /// The subject's heads, when there is more than one.
    pub open: Option<Open>,
}

/// A note that is current on a subject.
#[derive(Debug, Clone, Serialize)]
pub struct Same {
    pub id: i64,
    pub saved: String,
    pub headline: Option<String>,
}

/// A note of a subject, with how it opens ([`crate::words::headed`]).
#[derive(Debug, Clone, Serialize)]
pub struct Quoted {
    pub id: i64,
    pub saved: String,
    pub said: String,
}

/// A subject with more than one answer.
#[derive(Debug, Clone, Serialize)]
pub struct Open {
    /// Whether each of them is said to be replaced by another.
    pub circle: bool,
    /// How many there are.
    pub count: usize,
    /// The newest of them, newest first, at most [`NAMED`].
    pub notes: Vec<Quoted>,
}

/// The most answers of an open subject that are named one by one. Whoever writes
/// to a core can put any number of them on a subject, and every prompt that finds
/// one of them says that it is open.
pub const NAMED: usize = 8;

/// How much of a note is quoted under another one of its subject.
const SAID_CHARS: usize = 240;

/// The live notes of one subject.
struct Standing {
    /// Newest first.
    live: Vec<Placed>,
    /// Newest first.
    heads: Vec<Placed>,
    /// The notes nothing links to yet, with the heads they are shown under
    /// ([`Places::loose`]). Asked only when there are several heads.
    loose: HashMap<i64, Vec<i64>>,
    open: Option<Open>,
}

/// What one recall has worked out about subjects. It asks for the same ones many
/// times, and all of its answers are of one moment: a note can be signed, or
/// saved, while it runs. Nothing is kept for the next one.
pub struct Slots<'c> {
    conn: &'c Connection,
    places: Places<'c>,
    keys: HashMap<i64, Option<Key>>,
    subjects: HashMap<Key, Rc<Standing>>,
    /// Held so that everything read through `conn` is of one moment.
    _moment: Option<Transaction<'c>>,
}

impl<'c> Slots<'c> {
    pub fn new(conn: &'c Connection) -> Result<Slots<'c>> {
        Ok(Slots {
            conn,
            places: Places::new(conn),
            keys: HashMap::new(),
            subjects: HashMap::new(),
            _moment: record::one_moment(conn)?,
        })
    }

    /// The subject of note `id`, or `None` for a note without one.
    pub fn key(&mut self, id: i64) -> Result<Option<Key>> {
        if let Some(key) = self.keys.get(&id) {
            return Ok(key.clone());
        }
        let key = self
            .conn
            .prepare_cached(
                "SELECT COALESCE(o.core, 1), COALESCE(i.project, ''), i.subject
                   FROM insights i LEFT JOIN note_origin o ON o.note_id = i.id
                  WHERE i.id = ?1 AND i.subject IS NOT NULL",
            )?
            .query_row([id], |r| {
                Ok(Key {
                    core: r.get(0)?,
                    project: r.get(1)?,
                    subject: r.get(2)?,
                })
            })
            .optional()?;
        self.keys.insert(id, key.clone());
        Ok(key)
    }

    fn standing(&mut self, key: &Key) -> Result<Rc<Standing>> {
        if let Some(standing) = self.subjects.get(key) {
            return Ok(Rc::clone(standing));
        }
        let mut live = record::live(self.conn, key.core, Some(&key.project), &key.subject)?;
        let mut heads = self.places.heads(&live)?;
        let loose = match heads.len() {
            0 | 1 => HashMap::new(),
            _ => self.places.loose(&live, &heads)?,
        };
        live.reverse();
        heads.reverse();
        let open = if heads.len() > 1 {
            let ids: Vec<i64> = heads.iter().map(|head| head.id).collect();
            let named = ids.iter().take(NAMED).map(|id| self.quoted(*id));
            Some(Open {
                circle: record::is_circle(self.conn, &ids)?,
                count: ids.len(),
                notes: named.collect::<Result<_>>()?,
            })
        } else {
            None
        };
        let standing = Rc::new(Standing {
            live,
            heads,
            loose,
            open,
        });
        self.subjects.insert(key.clone(), Rc::clone(&standing));
        Ok(standing)
    }

    /// The live notes that are earlier values of a head. Each head is asked about
    /// only when a note is: a subject can have thousands.
    fn values_of(&mut self, head: &Placed, on: &Standing) -> Result<Vec<Placed>> {
        if on.heads.len() == 1 {
            let others = on.live.iter().filter(|note| *note != head);
            return Ok(others.copied().collect());
        }
        let mut under = self.places.under(head.at(), &on.live)?;
        let is_its_own = |note: &&Placed| {
            let above = on.loose.get(&note.id);
            above.is_some_and(|above| above.contains(&head.id))
        };
        under.extend(on.live.iter().filter(is_its_own));
        Ok(under)
    }

    /// The newest head a live note is an earlier value of.
    fn head_over(&mut self, note: &Placed, on: &Standing) -> Result<Option<i64>> {
        for head in &on.heads {
            let is_over = match on.loose.get(&note.id) {
                _ if on.heads.len() == 1 => true,
                Some(above) => above.contains(&head.id),
                None => self.places.stands_over(head.at(), note.at())?,
            };
            if is_over {
                return Ok(Some(head.id));
            }
        }
        Ok(None)
    }

    /// The note that answers for note `id`: itself when it is live and has no
    /// subject or is a head on it, the head it is an earlier value of when it is
    /// not, and none when `id` was replaced, deleted or never a note. The one
    /// place that says which note of a subject stands.
    pub fn current(&mut self, id: i64) -> Result<Option<i64>> {
        let is_live = self
            .conn
            .prepare_cached(
                "SELECT 1 FROM insights WHERE id = ?1 AND origin = 'ledger'
                    AND status = 'active' AND superseded_by IS NULL",
            )?
            .exists([id])?;
        if !is_live {
            return Ok(None);
        }
        let Some(key) = self.key(id)?.filter(|key| !key.subject.is_empty()) else {
            return Ok(Some(id));
        };
        let on = self.standing(&key)?;
        if on.heads.iter().any(|head| head.id == id) {
            return Ok(Some(id));
        }
        match on.live.iter().find(|note| note.id == id) {
            Some(note) => Ok(Some(self.head_over(note, &on)?.unwrap_or(id))),
            None => Ok(Some(id)),
        }
    }

    fn quoted(&self, id: i64) -> Result<Quoted> {
        type Row = (Option<String>, Option<String>, String);
        let (saved, headline, story): Row = self
            .conn
            .prepare_cached("SELECT created_at, headline, content FROM insights WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let story = crate::recall::sentences::flat_body(&story);
        let said = crate::words::headed(headline.as_deref(), &story);
        let said = crate::words::clip(&said, SAID_CHARS);
        Ok(Quoted {
            id,
            saved: saved.unwrap_or_default(),
            said: record::as_signed(self.conn, id, said)?,
        })
    }

    fn same(&self, id: i64) -> Result<Same> {
        let mut same = self
            .conn
            .prepare_cached("SELECT id, created_at, headline FROM insights WHERE id = ?1")?
            .query_row([id], |r| {
                Ok(Same {
                    id: r.get(0)?,
                    saved: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    headline: r.get(2)?,
                })
            })?;
        let signed = |headline| record::as_signed(self.conn, id, headline);
        same.headline = same.headline.map(signed).transpose()?;
        Ok(same)
    }
}

/// [`Slots::current`], asked once.
pub fn current(conn: &Connection, id: i64) -> Result<Option<i64>> {
    Slots::new(conn)?.current(id)
}

/// The place of note `id` on its subject, with at most `n` of its earlier values,
/// or `None` for a note with no subject. It rests on the key the agent wrote and
/// on what each note was saved over, never on the words. Of a note that is not
/// live it only says whether the subject is open.
pub fn slot(id: i64, n: usize, slots: &mut Slots) -> Result<Option<Slot>> {
    let Some(key) = slots.key(id)? else {
        return Ok(None);
    };
    let standing = slots.standing(&key)?;
    let mut current = None;
    let mut under = Vec::new();
    if let Some(head) = standing.heads.iter().find(|head| head.id == id) {
        if n > 0 {
            under = slots.values_of(head, &standing)?;
        }
    } else if let Some(note) = standing.live.iter().find(|note| note.id == id) {
        let above = slots.head_over(note, &standing)?;
        current = above.map(|head| slots.same(head)).transpose()?;
        if n > 0 {
            under = slots.places.under(note.at(), &standing.live)?;
        }
    }
    let earlier = standing.live.iter().filter(|note| under.contains(note));
    Ok(Some(Slot {
        subject: key.subject,
        current,
        earlier: earlier
            .take(n)
            .map(|note| slots.quoted(note.id))
            .collect::<Result<_>>()?,
        open: standing.open.clone(),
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
    use crate::record::NewNote;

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

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    /// Saves a note over these, as a machine that has no others would. Without a
    /// list it is one of an older crag, which kept only its date.
    fn put(conn: &Connection, project: &str, subject: &str, over: Option<&[i64]>) -> i64 {
        let new = NewNote {
            story: subject,
            headline: Some("a headline"),
            subject: Some(subject),
            project: Some(project),
            note_type: "decision",
            session_follows: true,
            ..NewNote::default()
        };
        let id = record::save(conn, &Default::default(), &new).unwrap().id;
        let held = over.map(|over| serde_json::to_string(over).unwrap());
        conn.execute(
            "UPDATE note_origin SET held = ?2 WHERE note_id = ?1",
            params![id, held],
        )
        .unwrap();
        id
    }

    /// What a slot says by numbers: the current note, the earlier ones, and every
    /// answer when there are several.
    type Says = (Option<i64>, Vec<i64>, Vec<i64>);

    fn says(conn: &Connection, id: i64) -> Says {
        let mut slots = Slots::new(conn).unwrap();
        // Whatever was asked before, the answer is the same.
        let _ = slot(1, 9, &mut slots).unwrap();
        let slot = slot(id, 9, &mut slots).unwrap().unwrap();
        let ids = |notes: &[Quoted]| notes.iter().map(|note| note.id).collect();
        (
            slot.current.map(|note| note.id),
            ids(&slot.earlier),
            slot.open.map(|open| ids(&open.notes)).unwrap_or_default(),
        )
    }

    #[test]
    fn the_note_saved_over_the_others_is_current_and_they_are_its_earlier_values() {
        let conn = ledger();
        let old = put(&conn, "p", "user.device", None);
        let other = put(&conn, "p", "user.pets", Some(&[]));
        let mid = put(&conn, "p", "user.device", None);
        let new = put(&conn, "p", "user.device", Some(&[mid]));
        assert_eq!(says(&conn, new), (None, vec![mid, old], vec![]));
        assert_eq!(says(&conn, mid), (Some(new), vec![old], vec![]));
        assert_eq!(says(&conn, old), (Some(new), vec![], vec![]));
        assert_eq!(says(&conn, other), (None, vec![], vec![]));
        let mut slots = Slots::new(&conn).unwrap();
        let of_old = slot(old, 0, &mut slots).unwrap().unwrap();
        let current = of_old.current.unwrap();
        assert_eq!(current.headline.as_deref(), Some("a headline"));
        let of_new = slot(new, 1, &mut slots).unwrap().unwrap();
        let [earlier] = &of_new.earlier[..] else {
            panic!("{of_new:?}");
        };
        assert_eq!(
            (earlier.id, earlier.said.as_str()),
            (mid, "a headline. user.device")
        );
        assert_eq!(used(&conn, Some("p"), 5).unwrap()[0], "user.device");
        // Two of its notes are gone, one way and the other.
        drop(slots);
        conn.execute_batch(&format!(
            "UPDATE insights SET status = 'superseded', superseded_by = {new} WHERE id = {mid};
             UPDATE insights SET subject = NULL WHERE id = {other};"
        ))
        .unwrap();
        assert_eq!(says(&conn, new), (None, vec![old], vec![]));
        assert_eq!(says(&conn, mid), (None, vec![], vec![]));
        let mut slots = Slots::new(&conn).unwrap();
        assert!(slot(other, 9, &mut slots).unwrap().is_none());
    }

    #[test]
    fn every_answer_of_an_open_subject_is_named_and_none_is_an_earlier_one() {
        let conn = ledger();
        let old = put(&conn, "p", "s", Some(&[]));
        let ours = put(&conn, "p", "s", Some(&[old]));
        let theirs = put(&conn, "p", "s", Some(&[old]));
        let both = vec![theirs, ours];
        assert_eq!(says(&conn, ours), (None, vec![old], both.clone()));
        assert_eq!(says(&conn, theirs), (None, vec![old], both.clone()));
        assert_eq!(says(&conn, old), (Some(theirs), vec![], both));
        // One that was saved over ours stands for that one. A newer answer that
        // never saw it does not.
        let after = put(&conn, "p", "s", Some(&[ours]));
        let newest = put(&conn, "p", "s", Some(&[theirs]));
        let both = vec![newest, after];
        assert_eq!(says(&conn, ours), (Some(after), vec![old], both.clone()));
        assert_eq!(says(&conn, after), (None, vec![ours, old], both.clone()));
        assert_eq!(says(&conn, newest), (None, vec![theirs, old], both.clone()));
        // A replaced one only says that the subject is open.
        conn.execute(
            "UPDATE insights SET status = 'superseded', superseded_by = ?1 WHERE id = ?2",
            [newest, theirs],
        )
        .unwrap();
        assert_eq!(says(&conn, theirs), (None, vec![], both));
        let last = put(&conn, "p", "s", Some(&[after, newest]));
        let earlier = vec![newest, after, ours, old];
        assert_eq!(says(&conn, last), (None, earlier, vec![]));
    }

    /// A note an older crag adds is in no note's links until it is signed. It is
    /// shown under the answer it will be signed behind.
    #[test]
    fn a_note_that_nothing_links_to_is_an_earlier_value_all_the_same() {
        let conn = ledger();
        let late = put(&conn, "p", "s", None);
        let first = put(&conn, "p", "s", Some(&[]));
        let ours = put(&conn, "p", "s", Some(&[first]));
        let theirs = put(&conn, "p", "s", Some(&[]));
        let both = vec![theirs, ours];
        assert_eq!(says(&conn, late), (Some(ours), vec![], both.clone()));
        assert_eq!(says(&conn, ours), (None, vec![first, late], both.clone()));
        assert_eq!(says(&conn, theirs), (None, vec![], both));
        let entered = record::enter(&conn, &signer(), record::Scope::Core(1), 9).unwrap();
        assert_eq!((entered.signed, entered.left), (4, 0));
        assert_eq!(says(&conn, ours).1, [first, late]);

        // One that cannot be signed is under the next answer.
        let conn = ledger();
        let stuck = put(&conn, "p", "s", Some(&[]));
        conn.execute("UPDATE note_origin SET unsigned_why = 'too long'", [])
            .unwrap();
        let next = put(&conn, "p", "s", Some(&[]));
        let other = put(&conn, "p", "s", Some(&[]));
        let both = vec![other, next];
        assert_eq!(says(&conn, stuck), (Some(next), vec![], both.clone()));
        assert_eq!(says(&conn, next), (None, vec![stuck], both));
    }

    fn signer() -> record::Install {
        record::Install {
            given: Some("01".repeat(32)),
            machine: Some("laptop".into()),
            ..Default::default()
        }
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
        let said: Vec<String> = slot(3, 3, &mut Slots::new(&conn).unwrap())
            .unwrap()
            .unwrap()
            .earlier
            .into_iter()
            .map(|e| e.said)
            .collect();
        assert_eq!(said, [format!("40 crates a van. {story}"), story.into()]);
    }

    #[test]
    fn answers_that_are_each_said_to_replace_another_are_a_circle() {
        use crate::refs::{Ref, Relation};
        let conn = ledger();
        let ids = [(); 3].map(|()| put(&conn, "p", "s", Some(&[])));
        let say = |id: i64, to: i64| {
            let refs = [Ref {
                relation: Relation::Supersedes,
                id: to,
            }];
            record::declare(&conn, &Default::default(), id, &refs).unwrap();
        };
        let circle = || {
            let mut slots = Slots::new(&conn).unwrap();
            let open = slot(ids[0], 0, &mut slots).unwrap().unwrap().open.unwrap();
            (open.notes.len(), open.circle)
        };
        assert_eq!(circle(), (3, false));
        say(ids[0], ids[1]);
        say(ids[1], ids[0]);
        assert_eq!(circle(), (3, false), "the third is in none");
        say(ids[1], ids[2]);
        say(ids[2], ids[0]);
        assert_eq!(circle(), (3, true));
    }

    /// The live notes of a subject and what they were saved over are read one
    /// after the other. Whatever is written between the two is for the next
    /// recall.
    #[test]
    fn all_answers_of_one_recall_are_of_one_moment() {
        let dir = std::env::temp_dir().join(format!("crag-slots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let open = || Connection::open(dir.join("engine.db")).unwrap();
        let (reads, writes) = (open(), open());
        writes.pragma_update(None, "journal_mode", "WAL").unwrap();
        crate::store::schema::ensure(&writes).unwrap();
        let [a, b] = ["a", "b"].map(|subject| put(&writes, "p", subject, Some(&[])));
        let current = |id: i64, slots: &mut Slots| {
            let slot = slot(id, 0, slots).unwrap().unwrap();
            slot.current.map(|note| note.id)
        };
        let mut slots = Slots::new(&reads).unwrap();
        assert_eq!(current(a, &mut slots), None);
        let later = put(&writes, "p", "b", Some(&[b]));
        assert_eq!(current(b, &mut slots), None);
        drop(slots);
        assert_eq!(current(b, &mut Slots::new(&reads).unwrap()), Some(later));
        drop((reads, writes));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_key_in_two_projects_or_two_cores_is_two_subjects() {
        let conn = ledger();
        let here = put(&conn, "p", "deploy.key", Some(&[]));
        let there = put(&conn, "q", "deploy.key", Some(&[]));
        let shared = put(&conn, "p", "deploy.key", Some(&[]));
        let nowhere = put(&conn, "", "deploy.key", Some(&[]));
        let none = put(&conn, "", "deploy.key", Some(&[nowhere]));
        conn.execute_batch(&format!(
            "UPDATE note_origin SET core = 2 WHERE note_id = {shared};
             UPDATE insights SET project = NULL WHERE id = {none};"
        ))
        .unwrap();
        for id in [here, there, shared] {
            assert_eq!(says(&conn, id), (None, vec![], vec![]), "#{id}");
        }
        // No project is one project, however it is written.
        assert_eq!(says(&conn, none), (None, vec![nowhere], vec![]));
        let mut slots = Slots::new(&conn).unwrap();
        let mut key = |id: i64| slots.key(id).unwrap().unwrap();
        let keys = [here, there, shared, none].map(&mut key);
        let different: std::collections::HashSet<Key> = keys.into_iter().collect();
        assert_eq!(different.len(), 4);
        assert_eq!(key(none), key(nowhere));
    }
}
