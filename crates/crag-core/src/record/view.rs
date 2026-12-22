//! The notes tables as a view of the record.
//!
//! For a signed note the record says whether it counts, whether it is replaced
//! and what it says about other notes. `insights.status`, `superseded_by` and
//! the rows of `note_refs` that name an entry are set from it, here and nowhere
//! else.
//!
//! What a released crag wrote is not always so tidy: a note can be replaced
//! without a row that says by what, and a status can be one this crag does not
//! have. A replaced note must not come back because a later one mentioned it.
//! So a note only stops being replaced when a statement about it stops having
//! effect.

use super::{accept, header_of, note_named, note_of, rest_of, state_of, Parts, COLUMNS};
use crate::refs::{Ref, Relation};
use crate::store::stamp;
use anyhow::{ensure, Result};
use crag_record::{json, Body, Header, Id, Kind, Payload, State};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashSet;

/// Stores the words of entry `n`, which this ledger does not have yet. Those of
/// a note go into its row as far as `insights` has a column for them. The row
/// is `ours` when this entry signs a note of this ledger. Otherwise it is made
/// here, or filled when the entry came without words or had lost them.
pub(super) fn keep_words(
    conn: &Connection,
    n: i64,
    header: &Header,
    body: &Body,
    ours: Option<i64>,
) -> Result<()> {
    let parts = Parts::of(header, &body.payload)?;
    let kept = parts.as_ref().map_or(&body.payload, |parts| &parts.rest);
    conn.prepare_cached("UPDATE record_entries SET blinder = ?2, payload = ?3 WHERE n = ?1")?
        .execute(params![n, body.blinder, kept])?;
    let row = note_of(conn, n)?;
    let Some(Parts { columns, note, .. }) = parts else {
        // Words that are not understood are kept whole, and shown nowhere.
        return row.map_or(Ok(()), |id| drop_row(conn, id));
    };
    if let Some(id) = ours {
        // What was signed must be what the row says, or nobody could ever put
        // the words together again.
        let same = conn
            .prepare_cached(&format!(
                "SELECT 1 FROM insights
                  WHERE id = ?1 AND ({COLUMNS}) IS (?2, ?3, ?4, ?5, ?6, ?7)"
            ))?
            .exists(params![
                id, columns[0], columns[1], columns[2], columns[3], columns[4], columns[5]
            ])?;
        ensure!(same, "the words signed for #{id} are not the ones it has");
        conn.prepare_cached(
            "UPDATE note_origin
                SET entry = ?2, core = (SELECT core FROM record_entries WHERE n = ?2),
                    held = NULL, harness = NULL, session_id = NULL, unsigned_why = NULL
              WHERE note_id = ?1",
        )?
        .execute([id, n])?;
        return Ok(());
    }
    // The time a note signed late was saved is not the time in its header, and
    // is not always known.
    let saved = match note.entered {
        Some(_) => note.saved_at,
        None => Some(header.created_at),
    };
    let saved = saved.map(stamp::iso_of_micros);
    let id = match row {
        // It is `deleted` until `note` looks at it again, also when it waits:
        // the ledger lets nobody change the words of any other signed note.
        Some(id) => {
            conn.execute(
                &format!(
                    "UPDATE insights SET ({COLUMNS}, created_at, status) =
                        (?2, ?3, ?4, ?5, ?6, ?7, COALESCE(created_at, ?8), 'deleted')
                      WHERE id = ?1"
                ),
                params![
                    id, columns[0], columns[1], columns[2], columns[3], columns[4], columns[5],
                    saved
                ],
            )?;
            id
        }
        None => add_row(conn, n, &columns, saved)?,
    };
    // Where the repository is on this machine is not known.
    let mut file = conn.prepare_cached(
        "INSERT OR IGNORE INTO note_files (note_id, path, rel, sha256, commit_at)
         VALUES (?1, ?2, ?2, ?3, ?4)",
    )?;
    for seen in &note.files {
        file.execute(params![id, seen.path, seen.sha256, seen.commit])?;
    }
    Ok(())
}

/// Makes the row of a note that came without its words. What other entries say
/// about it still has effect, and is shown by its number.
pub(super) fn keep_no_words(conn: &Connection, n: i64) -> Result<()> {
    let [story, note_type] = [Some(String::new()), Some(String::new())];
    add_row(conn, n, &[story, note_type, None, None, None, None], None)?;
    Ok(())
}

fn add_row(
    conn: &Connection,
    n: i64,
    columns: &[Option<String>; 6],
    saved: Option<String>,
) -> Result<i64> {
    conn.prepare_cached(&format!(
        "INSERT INTO insights ({COLUMNS}, status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'waiting', ?7, ?7)"
    ))?
    .execute(params![
        columns[0], columns[1], columns[2], columns[3], columns[4], columns[5], saved
    ])?;
    let id = conn.last_insert_rowid();
    conn.prepare_cached(
        "INSERT INTO note_origin (note_id, core, entry)
         SELECT ?1, core, n FROM record_entries WHERE n = ?2",
    )?
    .execute([id, n])?;
    Ok(id)
}

/// Takes the row of a note away whose words came after it and are not
/// understood, and what it was shown to replace with it.
fn drop_row(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM note_origin WHERE note_id = ?1", [id])?;
    conn.execute("DELETE FROM asks_waiting WHERE note_id = ?1", [id])?;
    unsay(conn, id)?;
    conn.execute("DELETE FROM note_refs WHERE ref_id = ?1", [id])?;
    conn.execute("DELETE FROM insights WHERE id = ?1", [id])?;
    Ok(())
}

/// Takes back what a note without an entry says about others.
fn unsay(conn: &Connection, id: i64) -> Result<()> {
    let targets: Vec<i64> = conn
        .prepare("DELETE FROM note_refs WHERE note_id = ?1 RETURNING ref_id")?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for target in targets {
        shown_again(conn, id, target)?;
        follow_down(conn, target)?;
    }
    Ok(())
}

// --- What an entry does here once its state is set or changed

/// A note: its own row, and the notes it says something about.
pub(super) fn note_entry(conn: &Connection, n: i64) -> Result<()> {
    let Some(id) = note_of(conn, n)? else {
        return Ok(());
    };
    note(conn, id)?;
    for target in targets(conn, n, id)? {
        pair(conn, id, target)?;
    }
    Ok(())
}

/// A relation between two notes. One that has no row, because its words are not
/// understood, has nothing to show it in.
pub(super) fn relation_entry(conn: &Connection, n: i64) -> Result<()> {
    let header = header_of(conn, n)?;
    if let [note, target, ..] = header.parents[..] {
        if let (Some(note), Some(target)) = (note_named(conn, &note)?, note_named(conn, &target)?) {
            pair(conn, note, target)?;
        }
    }
    Ok(())
}

/// A deletion. While it counts its target has no words. One that stops counting
/// gives none back: they come from a copy that still has them.
pub(super) fn deletion_entry(conn: &Connection, n: i64) -> Result<()> {
    let (target, state): (Option<i64>, i64) = conn
        .prepare_cached("SELECT about, state FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let Some(target) = target else {
        return Ok(());
    };
    if state_of(state)? == State::Counts {
        erase(conn, target)?;
        // Whoever deleted the note cannot know that this ledger has its words a
        // second time.
        if let Some(id) = note_of(conn, target)? {
            erase_left(conn, id)?;
        }
    }
    note_entry(conn, target)
}

/// The notes note `id`, which is entry `n`, says something about: those its
/// words name, and those a row says it names.
fn targets(conn: &Connection, n: i64, id: i64) -> Result<Vec<i64>> {
    let mut targets: Vec<i64> = conn
        .prepare_cached("SELECT ref_id FROM note_refs WHERE note_id = ?1")?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for (_, target) in own_refs(conn, n)? {
        if let Some(target) = note_named(conn, &target)? {
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
    }
    Ok(targets)
}

/// The relations a note's own words state. None once they are gone, or while
/// they are not understood.
fn own_refs(conn: &Connection, n: i64) -> Result<Vec<(Relation, Id)>> {
    let stored: Option<Vec<u8>> = conn
        .prepare_cached("SELECT payload FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    let Some(stored) = stored else {
        return Ok(Vec::new());
    };
    let header = header_of(conn, n)?;
    let refs = rest_of(&stored, &header)?.refs.into_iter();
    Ok(refs
        .map(|(rel, parent)| (rel.into(), header.parents[usize::from(parent)]))
        .collect())
}

// --- What two notes say about each other

/// Sets what `note` says about `target` from the entries that state it, and
/// then whether `target`, and what it replaces in turn, is replaced.
pub(super) fn pair(conn: &Connection, note_id: i64, target: i64) -> Result<()> {
    if state_pair(conn, note_id, target)? {
        shown_again(conn, note_id, target)?;
    }
    follow_down(conn, target)
}

/// Whether the record says just this about a pair already. The row for it is
/// then set: a released crag replaces that when a relation is declared again.
pub(super) fn says(conn: &Connection, note: i64, target: i64, relation: Relation) -> Result<bool> {
    let said = statement(conn, note, target)?;
    let same = said.is_some_and(|said| said.relation == relation);
    if same {
        pair(conn, note, target)?;
    }
    Ok(same)
}

/// Records what this machine declares about a pair that no entry speaks of. It
/// is shown like any other relation. An entry says it once both notes are
/// signed, or never when they are in two cores.
pub(super) fn declared(
    conn: &Connection,
    note: i64,
    target: i64,
    relation: Relation,
) -> Result<()> {
    let replaces = "SELECT 1 FROM note_refs
                     WHERE note_id = ?1 AND ref_id = ?2 AND relation = 'supersedes'";
    let replaced = conn.prepare_cached(replaces)?.exists([note, target])?;
    let id = target;
    crate::refs::declare_on(conn, note, &[Ref { relation, id }])?;
    if replaced && relation != Relation::Supersedes {
        shown_again(conn, note, target)?;
    }
    follow_down(conn, target)
}

/// Makes the relations agree with what the ledger treats as replaced, by note
/// `by` or by any. Released crags let a later relation between two notes take
/// the place of the one that said so, and wrote some replacements without one.
/// What people see is the replacement, so that is what is true. An entry that
/// says something else is one a note was signed with before this was asked. The
/// relation is then one that no entry states, and signing it corrects that.
///
/// It comes before the signature of each note: what is signed stays.
pub(super) fn agree(conn: &Connection, by: Option<i64>) -> Result<()> {
    let of = match by {
        Some(_) => "t.superseded_by = ?1",
        None => "?1 IS NULL AND t.superseded_by IS NOT NULL",
    };
    conn.prepare_cached(&format!(
        "INSERT INTO note_refs (note_id, ref_id, relation, declared_at)
         SELECT n.id, t.id, 'supersedes', COALESCE(t.superseded_at, n.created_at, ?2)
           FROM insights t JOIN insights n ON n.id = t.superseded_by
          WHERE {of} AND t.origin = 'ledger' AND n.origin = 'ledger' AND n.id != t.id
         ON CONFLICT (note_id, ref_id) DO UPDATE SET relation = excluded.relation, entry = NULL
          WHERE relation != excluded.relation"
    ))?
    .execute(params![by, stamp::utcnow_iso()])?;
    Ok(())
}

/// Shows `target` as live again if it was shown as replaced by `note`: the
/// statement that rested on is gone.
fn shown_again(conn: &Connection, note: i64, target: i64) -> Result<()> {
    conn.execute(
        "UPDATE insights SET status = 'active', superseded_by = NULL, superseded_at = NULL
          WHERE id = ?1 AND superseded_by = ?2 AND status IN ('active', 'superseded')",
        [target, note],
    )?;
    Ok(())
}

/// Sets whether `target` is replaced, and then every note it leads to.
fn follow_down(conn: &Connection, target: i64) -> Result<()> {
    let mut lower = conn.prepare_cached(
        "SELECT ref_id FROM note_refs WHERE note_id = ?1 AND relation = 'supersedes'",
    )?;
    let mut next = vec![target];
    let mut seen = HashSet::from([target]);
    while let Some(id) = next.pop() {
        // Where a note was replaced and still is, so is everything it leads
        // to: whatever leads to it from outside its circle leads there too.
        if note(conn, id)? {
            continue;
        }
        for id in lower.query_map([id], |r| r.get(0))? {
            let id = id?;
            if seen.insert(id) {
                next.push(id);
            }
        }
    }
    Ok(())
}

/// Sets the row that says how `note` relates to `target` from the current
/// statement about the two. A row no entry states is a declaration of this
/// machine, and stays while the record says nothing about the pair. Says
/// whether `note` was said to replace `target` and no longer is.
pub(super) fn state_pair(conn: &Connection, note: i64, target: i64) -> Result<bool> {
    let was: Option<(String, Option<i64>)> = conn
        .prepare_cached("SELECT relation, entry FROM note_refs WHERE note_id = ?1 AND ref_id = ?2")?
        .query_row([note, target], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let now = statement(conn, note, target)?;
    let replaces = |relation: &str| relation == Relation::Supersedes.as_str();
    let ended = |now: Option<Relation>| {
        let was = was.as_ref().is_some_and(|(relation, _)| replaces(relation));
        was && now != Some(Relation::Supersedes)
    };
    match (&was, now) {
        (_, Some(said)) => {
            conn.prepare_cached(
                "INSERT INTO note_refs (note_id, ref_id, relation, declared_at, entry)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (note_id, ref_id) DO UPDATE
                    SET relation = excluded.relation, entry = excluded.entry,
                        declared_at = COALESCE(declared_at, excluded.declared_at)",
            )?
            .execute(params![
                note,
                target,
                said.relation.as_str(),
                stamp::iso_of_micros(said.at),
                said.entry,
            ])?;
            Ok(ended(Some(said.relation)))
        }
        (Some((_, Some(_))), None) => {
            conn.prepare_cached("DELETE FROM note_refs WHERE note_id = ?1 AND ref_id = ?2")?
                .execute([note, target])?;
            Ok(ended(None))
        }
        (_, None) => Ok(false),
    }
}

/// What an entry says about two notes.
pub(super) struct Statement {
    entry: i64,
    pub relation: Relation,
    /// In microseconds since the epoch.
    at: u64,
    /// The entry, when it is a relation: another one that corrects it links to
    /// it.
    pub correctable: Option<Id>,
}

/// The current statement about a pair of signed notes: of those that count,
/// the one with the highest place. A relation links to the note it speaks for,
/// so it is always later than what the note says itself.
pub(super) fn statement(conn: &Connection, note: i64, target: i64) -> Result<Option<Statement>> {
    let signed = |id: i64| {
        conn.prepare_cached(
            "SELECT e.n, e.id, e.state FROM note_origin o JOIN record_entries e ON e.n = o.entry
              WHERE o.note_id = ?1",
        )?
        .query_row([id], |r| {
            Ok((r.get::<_, i64>(0)?, Id(r.get(1)?), r.get::<_, i64>(2)?))
        })
        .optional()
    };
    let (Some((n, _, state)), Some((_, target, _))) = (signed(note)?, signed(target)?) else {
        return Ok(None);
    };
    let mut relations = conn.prepare_cached(
        "SELECT n, header, payload, id FROM record_entries
          WHERE about = ?1 AND kind = 4 AND state = 0 ORDER BY height DESC, id DESC",
    )?;
    let mut rows = relations.query([n])?;
    while let Some(row) = rows.next()? {
        let header = Header::from_bytes(&row.get::<_, Vec<u8>>(1)?)?;
        if header.parents[1] != target {
            continue;
        }
        let words = json::decode(&row.get::<_, Vec<u8>>(2)?)?;
        if let Payload::Relation(rel) = Payload::read(Kind::Relation, &words, header.parents.len())?
        {
            return Ok(Some(Statement {
                entry: row.get(0)?,
                relation: rel.into(),
                at: header.created_at,
                correctable: Some(Id(row.get(3)?)),
            }));
        }
    }
    if state_of(state)? != State::Counts {
        return Ok(None);
    }
    let own = own_refs(conn, n)?;
    let Some((relation, _)) = own.into_iter().find(|(_, to)| *to == target) else {
        return Ok(None);
    };
    Ok(Some(Statement {
        entry: n,
        relation,
        at: saved_at(conn, n)?,
        correctable: None,
    }))
}

/// When the note of entry `n` was saved, as its writer says.
fn saved_at(conn: &Connection, n: i64) -> Result<u64> {
    let stored: Vec<u8> = conn
        .prepare_cached("SELECT payload FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    let header = header_of(conn, n)?;
    Ok(rest_of(&stored, &header)?
        .saved_at
        .unwrap_or(header.created_at))
}

// --- One note

/// Whether a deletion of entry `n` has effect, or is owed: this ledger erased
/// its words and could not sign that yet. A note that was moved can owe one for
/// the entry it left behind as well.
pub(super) fn is_deleted(conn: &Connection, n: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT 1 FROM record_entries WHERE about = ?1 AND kind = 5 AND state = 0
             UNION ALL
             SELECT 1 FROM note_origin WHERE entry = ?1 AND deletion_owed IS NOT NULL
             UNION ALL
             SELECT 1 FROM note_left WHERE entry = ?1 AND deletion_owed IS NOT NULL",
        )?
        .exists([n])?)
}

/// The notes that replace a note directly, the one it is shown as replaced by
/// first: of those an entry says so of, the one with the highest place, then the
/// newest of the others. The word of a signed note has effect only while it
/// counts and is not deleted.
fn replacing(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    replacing_and(conn, id, "1")
}

/// Of those, the notes its own core knows of, or will once they are signed. An
/// entry says it only of two notes of one core.
pub(super) fn replacing_in_its_core(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    let known = "COALESCE(o.core, 1) =
                 COALESCE((SELECT core FROM note_origin WHERE note_id = ?1), 1)
             AND (o.entry IS NOT NULL OR o.unsigned_why IS NULL)";
    replacing_and(conn, id, known)
}

/// The other way round: the notes this one replaces directly and that have words.
pub(super) fn replaced_in_its_core(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(
        "SELECT r.ref_id FROM note_refs r JOIN insights i ON i.id = r.ref_id
          WHERE r.note_id = ?1 AND r.ref_id != ?1 AND r.relation = 'supersedes'
            AND i.origin = 'ledger' AND i.status IN ('active', 'superseded')
          ORDER BY r.ref_id",
    )?;
    let lower = stmt.query_map([id], |r| r.get(0))?;
    let mut found = Vec::new();
    for lower in lower.collect::<rusqlite::Result<Vec<i64>>>()? {
        if replacing_in_its_core(conn, lower)?.contains(&id) {
            found.push(lower);
        }
    }
    Ok(found)
}

fn replacing_and(conn: &Connection, id: i64, known: &str) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT r.note_id FROM note_refs r
           LEFT JOIN insights i ON i.id = r.note_id
           LEFT JOIN note_origin o ON o.note_id = r.note_id
           LEFT JOIN record_entries e ON e.n = o.entry
          WHERE r.ref_id = ?1 AND r.note_id != ?1 AND r.relation = 'supersedes' AND {known}
            AND (e.n IS NULL OR
                 (e.state = 0 AND o.deletion_owed IS NULL AND NOT EXISTS
                    (SELECT 1 FROM record_entries d
                      WHERE d.about = e.n AND d.kind = 5 AND d.state = 0)))
          ORDER BY r.entry IS NULL, e.height DESC, e.id DESC, i.created_at DESC, r.note_id DESC"
    ))?;
    let by = stmt.query_map([id], |r| r.get(0))?;
    Ok(by.collect::<rusqlite::Result<_>>()?)
}

/// The notes only this machine treats as replaced: on the word of a note that is
/// in another core, or that cannot be signed. No entry of their own core says it.
/// They are live for everybody else who has that, so what is written there has to
/// be written over them ([`super::place`]).
///
/// There are hardly ever any. Only the relations no entry states are read to find
/// that out.
pub(super) fn only_here(conn: &Connection) -> Result<HashSet<i64>> {
    let mut next: Vec<i64> = conn
        .prepare_cached(
            "SELECT r.ref_id FROM note_refs r
               LEFT JOIN note_origin t ON t.note_id = r.ref_id
               LEFT JOIN note_origin n ON n.note_id = r.note_id
              WHERE r.entry IS NULL AND r.relation = 'supersedes' AND r.note_id != r.ref_id
                AND (COALESCE(n.core, 1) != COALESCE(t.core, 1)
                     OR n.entry IS NULL AND n.unsigned_why IS NOT NULL)",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut found = HashSet::new();
    let mut seen = HashSet::new();
    let mut lower = conn.prepare_cached(
        "SELECT ref_id FROM note_refs WHERE note_id = ?1 AND relation = 'supersedes'",
    )?;
    let mut shown = conn.prepare_cached(
        "SELECT 1 FROM insights WHERE id = ?1 AND origin = 'ledger'
            AND status IN ('active', 'superseded') AND superseded_by IS NOT NULL",
    )?;
    while let Some(id) = next.pop() {
        if !seen.insert(id) {
            continue;
        }
        if shown.exists([id])? && !crag_record::replaced(id, |id| replacing_in_its_core(conn, id))?
        {
            found.insert(id);
        }
        // What replaces one note of a circle from outside replaces all of it.
        for id in lower.query_map([id], |r| r.get(0))? {
            next.push(id?);
        }
    }
    Ok(found)
}

/// Sets whether a note is live, replaced, deleted, waiting or refused. Says
/// whether it was replaced before and still is.
///
/// A status this crag does not set, `archived` or an older engine's, changes
/// only to `deleted`.
pub(super) fn note(conn: &Connection, id: i64) -> Result<bool> {
    type Row = (Option<String>, Option<i64>, Option<i64>, bool);
    let row: Option<Row> = conn
        .prepare_cached(
            "SELECT i.status, i.superseded_by, e.state, e.payload IS NOT NULL
               FROM insights i
               LEFT JOIN note_origin o ON o.note_id = i.id
               LEFT JOIN record_entries e ON e.n = o.entry
              WHERE i.id = ?1 AND i.origin = 'ledger'",
        )?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    let Some((status, replaced_by, state, has_words)) = row else {
        return Ok(false);
    };
    let status = status.unwrap_or_default();
    let state = state.map(state_of).transpose()?;
    let shown = matches!(status.as_str(), "active" | "superseded");
    let unused = matches!(status.as_str(), "waiting" | "refused" | "deleted");
    let set_here = shown || unused;

    let instead = match state {
        // Not signed: only what is declared about it counts.
        None if !shown => return Ok(false),
        None => None,
        Some(State::Waits) => Some("waiting"),
        Some(_) if !has_words => Some("deleted"),
        Some(State::Counts) => None,
        Some(_) => Some("refused"),
    };
    // Whether a row says what `superseded_by` does. A released crag could
    // write one without the other.
    let stated = |by: Option<i64>| -> Result<bool> {
        Ok(conn
            .prepare_cached(
                "SELECT 1 FROM note_refs
                  WHERE note_id = ?1 AND ref_id = ?2 AND relation = 'supersedes'",
            )?
            .exists(params![by, id])?)
    };
    let set = |status: &str, by: Option<i64>| -> Result<()> {
        conn.prepare_cached(
            "UPDATE insights SET status = ?2, superseded_by = ?3,
                    superseded_at = CASE WHEN superseded_by IS ?3 THEN superseded_at
                                         ELSE (SELECT created_at FROM insights WHERE id = ?3) END
              WHERE id = ?1",
        )?
        .execute(params![id, status, by])?;
        Ok(())
    };
    if let Some(instead) = instead {
        if status != instead && (set_here || instead == "deleted") {
            let keep = instead != "deleted" && !stated(replaced_by)?;
            set(instead, replaced_by.filter(|_| keep))?;
        }
        return Ok(false);
    }
    if !set_here {
        return Ok(false);
    }

    let was = shown && replaced_by.is_some();
    let by = replacing(conn, id)?;
    let is = !by.is_empty() && crag_record::replaced(id, |id| replacing(conn, id))?;
    if is {
        // A note that is not signed yet has no place to compare. Until it has
        // one, what it was said to replace is shown as replaced by it.
        let first = match replaced_by {
            Some(now) if was && by.contains(&now) && !is_signed(conn, now)? => now,
            _ => by[0],
        };
        if !was || replaced_by != Some(first) {
            set("superseded", Some(first))?;
            crate::source::retire_checks(conn, first, id)?;
        }
    } else if unused || (replaced_by.is_some() && stated(replaced_by)?) {
        // What rests on no row was never this function's to take back.
        let keep = replaced_by.is_some() && !stated(replaced_by)?;
        let by = replaced_by.filter(|_| keep);
        set(if keep { "superseded" } else { "active" }, by)?;
    }
    Ok(was && is)
}

/// Whether each of these live notes is said to be replaced by another of them, by
/// itself or through others: then none of the statements holds, and all of them
/// stay ([`crag_record::replaced`]).
pub(crate) fn is_circle(conn: &Connection, notes: &[i64]) -> Result<bool> {
    for &note in notes {
        let mut next = replacing(conn, note)?;
        let mut seen = HashSet::from([note]);
        let mut found = false;
        while let Some(by) = next.pop() {
            if seen.insert(by) {
                found = notes.contains(&by);
                if found {
                    break;
                }
                next.extend(replacing(conn, by)?);
            }
        }
        if !found {
            return Ok(false);
        }
    }
    Ok(!notes.is_empty())
}

fn is_signed(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn
        .prepare_cached("SELECT 1 FROM note_origin WHERE note_id = ?1 AND entry IS NOT NULL")?
        .exists([id])?)
}

pub(super) fn is_live(conn: &Connection, id: i64) -> Result<bool> {
    let live =
        "SELECT 1 FROM insights WHERE id = ?1 AND status = 'active' AND superseded_by IS NULL";
    Ok(conn.prepare_cached(live)?.exists([id])?)
}

/// The notes that are shown as replaced and that `id` leads to, by itself or
/// through others.
pub(super) fn replaced_below(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    let below = conn
        .prepare_cached(
            "WITH RECURSIVE below (id) AS (
                 SELECT ref_id FROM note_refs WHERE note_id = ?1 AND relation = 'supersedes'
                  UNION
                 SELECT r.ref_id FROM below JOIN note_refs r ON r.note_id = below.id
                  WHERE r.relation = 'supersedes')
             SELECT i.id FROM below JOIN insights i ON i.id = below.id
              WHERE i.superseded_by IS NOT NULL AND i.id != ?1 ORDER BY i.id",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(below)
}

// --- Erasing

/// Erases the words of entry `n` here: its payload and blinder, and for a note
/// every copy of them in the tables of this ledger. The header, its signature
/// and every link to it stay, and still verify.
///
/// The words are overwritten in the file and not only unlinked, which
/// [`super::begin`] sees to, and [`super::Change::commit`] for the full-text
/// index and the write-ahead log.
pub(super) fn erase(conn: &Connection, n: i64) -> Result<()> {
    let stored: Option<Vec<u8>> = conn
        .prepare_cached("SELECT payload FROM record_entries WHERE n = ?1")?
        .query_row([n], |r| r.get(0))?;
    let Some(stored) = stored else {
        return Ok(());
    };
    conn.execute(
        "UPDATE record_entries SET payload = NULL, blinder = NULL WHERE n = ?1",
        [n],
    )?;
    is_in_log(conn)?;
    if let Some(id) = note_of(conn, n)? {
        erase_row(conn, id)?;
        return accept::judge_again(conn, n);
    }
    let header = header_of(conn, n)?;
    let was_understood = Parts::of(&header, &stored)?.is_some();
    if header.known() != Some(Kind::Note) || was_understood {
        // Nothing shows it, or the note is in another core now.
        return accept::judge_again(conn, n);
    }
    // A note whose words were not understood is one like any other without them,
    // as it is in a copy it reaches without words.
    keep_no_words(conn, n)?;
    accept::judge_again(conn, n)?;
    said_of(conn, n)
}

/// Erases the words of note `id` in the entries it left behind when it was moved,
/// each of which then owes a deletion: without one the words would come back with
/// the next copy of that core. Returns the cores they are in.
pub(super) fn erase_left(conn: &Connection, id: i64) -> Result<Vec<i64>> {
    let left: Vec<(i64, i64)> = conn
        .prepare_cached(
            "SELECT l.entry, e.core FROM note_left l CROSS JOIN record_entries e ON e.n = l.entry
              WHERE l.note_id = ?1 AND (l.deletion_owed IS NOT NULL OR e.payload IS NOT NULL)
              ORDER BY l.entry",
        )?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut cores = Vec::new();
    for (entry, core) in left {
        let sql = "UPDATE note_left SET deletion_owed = 1 WHERE entry = ?1";
        conn.execute(sql, [entry])?;
        erase(conn, entry)?;
        if !cores.contains(&core) {
            cores.push(core);
        }
    }
    Ok(cores)
}

/// Sets what other entries say about the note of entry `n`, whose row came after
/// them: until then there was nothing to show it in. Every one of them links to
/// it. No index finds those, and hardly any note needs this.
fn said_of(conn: &Connection, n: i64) -> Result<()> {
    let later: Vec<i64> = conn
        .prepare(
            "SELECT later.n FROM record_entries e
               JOIN record_entries later ON later.core = e.core AND later.height > e.height
              WHERE e.n = ?1 AND later.kind IN (3, 4) AND instr(later.header, e.id) > 0",
        )?
        .query_map([n], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for later in later {
        match header_of(conn, later)?.known() {
            Some(Kind::Relation) => relation_entry(conn, later)?,
            _ => note_entry(conn, later)?,
        }
    }
    Ok(())
}

/// Erases the words of a note that has no entry. Nothing is left of it but its
/// number, and what it said about other notes goes with its words.
pub(super) fn erase_unsigned(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM note_origin WHERE note_id = ?1", [id])?;
    erase_row(conn, id)?;
    unsay(conn, id)
}

fn erase_row(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE insights SET content = '', headline = NULL, subject = NULL, project = NULL,
                             tags = NULL, context = NULL, status = 'deleted',
                             superseded_by = NULL, superseded_at = NULL, updated_at = ?2
          WHERE id = ?1",
        params![id, stamp::utcnow_iso()],
    )?;
    for (table, column) in [
        ("note_files", "note_id"),
        ("note_edits", "note_id"),
        ("note_sentences", "note_id"),
        ("source_embeddings", "source_id"),
        ("asks_waiting", "note_id"),
    ] {
        conn.execute(&format!("DELETE FROM {table} WHERE {column} = ?1"), [id])?;
    }
    conn.execute("DELETE FROM jobs_done WHERE name = ?1", [MERGED])?;
    is_in_log(conn)
}

/// Drops what was embedded of notes whose words are gone, and says of how many
/// that was. A crag that did not look when it stored a vector can have left some.
/// It writes nothing when there are none.
pub fn forget_vectors(conn: &Connection) -> Result<usize> {
    let left = "SELECT i.id FROM insights i
                 WHERE i.origin = 'ledger' AND i.status = 'deleted'
                   AND (EXISTS (SELECT 1 FROM source_embeddings WHERE source_id = i.id)
                        OR EXISTS (SELECT 1 FROM note_sentences WHERE note_id = i.id))";
    if !conn.prepare(left)?.exists([])? {
        return Ok(0);
    }
    super::within(conn, |conn| {
        let notes: Vec<i64> = conn
            .prepare(left)?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in &notes {
            conn.execute("DELETE FROM source_embeddings WHERE source_id = ?1", [id])?;
            conn.execute("DELETE FROM note_sentences WHERE note_id = ?1", [id])?;
        }
        is_in_log(conn)?;
        Ok(notes.len())
    })
}

/// What `jobs_done` says while the full-text index has no trace of an erased
/// word.
const MERGED: &str = "full-text index merged";

/// Takes the last traces of erased words out of the full-text index. It only
/// marks a word as deleted until its parts are merged, which writes all of it.
/// So this is done once for everything a change erased, and once for whatever
/// was marked before the record began.
pub(super) fn merge_index(conn: &Connection) -> Result<()> {
    let merged = conn
        .prepare_cached("SELECT 1 FROM jobs_done WHERE name = ?1")?
        .exists([MERGED])?;
    if merged {
        return Ok(());
    }
    conn.execute_batch("INSERT INTO insights_fts (insights_fts) VALUES ('optimize');")?;
    conn.execute(
        "INSERT INTO jobs_done (name, done_at) VALUES (?1, ?2)",
        [MERGED, &stamp::utcnow_iso()],
    )?;
    is_in_log(conn)
}

/// What `jobs_done` says while the files of the ledger can hold words that were
/// erased. Pages without them are written to the log first. Until the log is
/// written into the file and emptied, the pages as they were are in one or the
/// other, and a daemon that keeps the ledger open can leave them there for weeks.
const IN_LOG: &str = "erased words in the write-ahead log";

fn is_in_log(conn: &Connection) -> Result<()> {
    let now = stamp::iso_of_micros(stamp::now_micros());
    conn.prepare_cached("INSERT OR REPLACE INTO jobs_done (name, done_at) VALUES (?1, ?2)")?
        .execute([IN_LOG, &now])?;
    Ok(())
}

/// Empties the write-ahead log when words were erased, once the change that did
/// it is kept. Says whether they can still be in it or in the file: a long read,
/// or another process that writes, stands in the way of that. Then the next
/// change to the ledger tries again.
pub(super) fn empty_log(conn: &Connection) -> Result<bool> {
    let Some(since) = in_log(conn)? else {
        return Ok(false);
    };
    if !crate::store::empty_log(conn, LOG_WAIT)? {
        return Ok(true);
    }
    // Another process can have erased something since, which this did not reach.
    conn.execute(
        "DELETE FROM jobs_done WHERE name = ?1 AND done_at = ?2",
        [IN_LOG, &since],
    )?;
    Ok(false)
}

/// How long a change waits for others to let go of the log.
const LOG_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Since when the log can keep erased words in the files of the ledger.
pub(super) fn in_log(conn: &Connection) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT done_at FROM jobs_done WHERE name = ?1")?
        .query_row([IN_LOG], |r| r.get(0))
        .optional()?)
}
