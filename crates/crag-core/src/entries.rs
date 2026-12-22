//! A core as a list of entries, and merging two copies of one.
//!
//! Everything a core holds is one of three entries, none ever edited:
//!
//! - a **note**: its key, where it was saved, and what it says;
//! - a **relation**: note A replaces, builds on, points to or is unrelated to
//!   note B, both named by key;
//! - a **deletion**: note A is removed. Its text is dropped everywhere; its key
//!   stays, so the deletion itself reaches every copy.
//!
//! Two copies merge by taking every entry either has. An entry already present
//! changes nothing, and since no entry is ever changed, the order in which
//! entries arrive cannot change the result: merging the same entries in any
//! order gives the same core, byte for byte when exported. A relation that
//! arrives before one of its notes waits, kept, and is applied when the note
//! arrives; it is exported meanwhile, so a copy passes on everything it has.
//!
//! The file form is JSON Lines: a header line naming the core, then one entry
//! a line, notes sorted by key, then relations, then deletions. The same lines
//! are what sync sends.

use anyhow::{anyhow, bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};

/// The first line of an export: what follows, and for which core.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// The format's version; this module writes and reads 1.
    pub crag_core: u32,
    pub core: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRef {
    /// The path from the repository's top, as the note declared it.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entry", rename_all = "lowercase")]
// A note is the common entry; boxing it would cost an allocation per entry to
// save the space of the rarer, smaller ones.
#[allow(clippy::large_enum_variant)]
pub enum Entry {
    Note {
        key: String,
        saved_at: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        harness: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        #[serde(rename = "type")]
        note_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        headline: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<String>,
        story: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tags: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<FileRef>,
        /// The notes on its subject the saving machine held, by key, sorted;
        /// absent for a note saved before this was recorded.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        follows: Option<Vec<String>>,
    },
    Relation {
        note: String,
        relation: String,
        target: String,
        declared_at: String,
    },
    Deletion {
        key: String,
        at: String,
    },
}

/// What one merge did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Merged {
    pub notes: usize,
    pub relations: usize,
    pub deletions: usize,
    /// Relations still waiting for one of their notes.
    pub waiting: usize,
    /// Entries this copy already had.
    pub known: usize,
    /// Notes this copy had in `personal`, now in the merged core: another
    /// copy put them there.
    pub moved_in: usize,
    /// Notes this copy keeps in another shared core than the merged one.
    pub elsewhere: usize,
}

/// Every entry of core `core`, in the order an export writes them.
pub fn of_core(conn: &Connection, core: &str) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    let mut notes = conn.prepare(
        "SELECT o.key, o.saved_at, o.harness, o.session_id, o.machine, i.project, i.type,
                i.headline, i.subject, i.content, i.tags, i.id
           FROM note_origin o JOIN insights i ON i.id = o.note_id
          WHERE o.core = ?1 AND i.status != 'deleted'
            AND NOT EXISTS (SELECT 1 FROM note_deletions d WHERE d.key = o.key)
          ORDER BY o.key",
    )?;
    let rows: Vec<(Entry, i64)> = notes
        .query_map([core], |r| {
            Ok((
                Entry::Note {
                    key: r.get(0)?,
                    saved_at: r.get(1)?,
                    harness: r.get(2)?,
                    session: r.get(3)?,
                    machine: r.get(4)?,
                    project: r.get(5)?,
                    note_type: r.get(6)?,
                    headline: r.get(7)?,
                    subject: r.get(8)?,
                    story: r.get(9)?,
                    tags: r.get(10)?,
                    files: Vec::new(),
                    follows: None,
                },
                r.get(11)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut files = conn.prepare(
        "SELECT COALESCE(rel, path), sha256, commit_at FROM note_files
          WHERE note_id = ?1 ORDER BY COALESCE(rel, path)",
    )?;
    for (mut e, id) in rows {
        if let Entry::Note {
            key,
            files: f,
            follows,
            ..
        } = &mut e
        {
            let known: bool = conn.query_row(
                "SELECT follows_known FROM note_origin WHERE key = ?1",
                [&*key],
                |r| r.get::<_, i64>(0),
            )? != 0;
            if known {
                let mut keys: Vec<String> = conn
                    .prepare_cached(
                        "SELECT follows FROM note_follows WHERE note_key = ?1 ORDER BY follows",
                    )?
                    .query_map([&*key], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                keys.sort();
                *follows = Some(keys);
            }
            *f = files
                .query_map([id], |r| {
                    Ok(FileRef {
                        path: r.get(0)?,
                        sha256: r.get(1)?,
                        commit_at: r.get(2)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        out.push(e);
    }

    // Relations a note of this core declared, applied or still waiting,
    // one per (note, relation, target), the earliest declaration kept.
    let mut rel: std::collections::BTreeMap<(String, String, String), String> = Default::default();
    let mut applied = conn.prepare(
        "SELECT a.key, r.relation, b.key, COALESCE(r.declared_at, a.saved_at)
           FROM note_refs r
           JOIN note_origin a ON a.note_id = r.note_id
           JOIN note_origin b ON b.note_id = r.ref_id
          WHERE a.core = ?1",
    )?;
    let mut waiting = conn.prepare(
        "SELECT note, relation, target, declared_at FROM waiting_relations WHERE core = ?1",
    )?;
    let mut add = |n: String, r: String, t: String, at: String| {
        rel.entry((n, r, t))
            .and_modify(|e| {
                if at < *e {
                    *e = at.clone()
                }
            })
            .or_insert(at);
    };
    for row in applied.query_map([core], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))? {
        let (n, r, t, at) = row?;
        add(n, r, t, at);
    }
    for row in waiting.query_map([core], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))? {
        let (n, r, t, at) = row?;
        add(n, r, t, at);
    }
    let deleted = deleted_keys(conn, core)?;
    for ((note, relation, target), declared_at) in rel {
        if deleted.contains(&note) || deleted.contains(&target) {
            continue;
        }
        out.push(Entry::Relation {
            note,
            relation,
            target,
            declared_at,
        });
    }
    let mut del =
        conn.prepare("SELECT key, at FROM note_deletions WHERE core = ?1 ORDER BY key")?;
    for row in del.query_map([core], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (key, at) = row?;
        out.push(Entry::Deletion { key, at });
    }
    Ok(out)
}

fn deleted_keys(conn: &Connection, core: &str) -> Result<std::collections::HashSet<String>> {
    let mut stmt = conn.prepare("SELECT key FROM note_deletions WHERE core = ?1")?;
    let keys = stmt
        .query_map([core], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(keys)
}

/// Write core `core` to `out` as JSON Lines.
pub fn export(conn: &Connection, core: &str, out: &mut impl Write) -> Result<usize> {
    let core = crate::cores::normalise(core)?;
    let header = Header {
        crag_core: 1,
        core: core.clone(),
    };
    writeln!(out, "{}", serde_json::to_string(&header)?)?;
    let entries = of_core(conn, &core)?;
    for e in &entries {
        writeln!(out, "{}", serde_json::to_string(e)?)?;
    }
    Ok(entries.len())
}

/// Read an export from `input` and merge it into the core its header names,
/// or into `into` when given. All of it or none of it is applied.
pub fn import(
    conn: &Connection,
    input: impl BufRead,
    into: Option<&str>,
) -> Result<(String, Merged)> {
    let mut lines = input.lines();
    let first = lines
        .next()
        .ok_or_else(|| anyhow!("the file is empty: no core header"))??;
    let header: Header =
        serde_json::from_str(&first).context("the first line is not a crag core header")?;
    if header.crag_core != 1 {
        bail!(
            "this file is crag core format {}; this crag reads format 1",
            header.crag_core
        );
    }
    let core = crate::cores::normalise(into.unwrap_or(&header.core))?;
    let mut entries = Vec::new();
    for (n, line) in lines.enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let e: Entry = serde_json::from_str(&line)
            .with_context(|| format!("line {} is not a core entry", n + 2))?;
        entries.push(e);
    }
    let tx = conn.unchecked_transaction()?;
    let merged = merge(&tx, &core, &entries)?;
    tx.commit()?;
    Ok((core, merged))
}

/// Merge `entries` into core `core` of this ledger. Applies notes first,
/// then deletions, then relations, then every relation still waiting; the
/// order the entries come in does not matter.
pub fn merge(conn: &Connection, core: &str, entries: &[Entry]) -> Result<Merged> {
    let core = crate::cores::ensure(conn, core)?;
    let mut m = Merged::default();
    for e in entries {
        if let Entry::Deletion { key, at } = e {
            let new = conn.execute(
                "INSERT OR IGNORE INTO note_deletions (key, core, at) VALUES (?1, ?2, ?3)",
                params![key, core, at],
            )?;
            if new == 0 {
                m.known += 1;
            } else {
                m.deletions += 1;
            }
        }
    }
    for e in entries {
        if let Entry::Note { key, .. } = e {
            match crate::origin::id_for(conn, key)? {
                None => {
                    add_note(conn, &core, e)?;
                    m.notes += 1;
                }
                Some(id) => match crate::cores::of(conn, id)?.as_deref() {
                    Some(c) if c == core => m.known += 1,
                    // Another copy put a note this one keeps as personal in
                    // the shared core: it follows, so every copy agrees.
                    Some(crate::cores::PERSONAL) | None => {
                        crate::cores::put(conn, id, &core)?;
                        m.moved_in += 1;
                    }
                    Some(_) => m.elsewhere += 1,
                },
            }
        }
    }
    for e in entries {
        if let Entry::Relation {
            note,
            relation,
            target,
            declared_at,
        } = e
        {
            if applied(conn, note, relation, target)? {
                m.known += 1;
                continue;
            }
            let new = conn.execute(
                "INSERT OR IGNORE INTO waiting_relations (note, relation, target, declared_at, core)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![note, relation, target, declared_at, core],
            )?;
            if new == 0 {
                m.known += 1;
            } else {
                m.relations += 1;
            }
        }
    }
    apply_deletions(conn)?;
    m.waiting = apply_waiting(conn)?;
    crate::index::settle(conn)?;
    Ok(m)
}

/// Whether this copy already holds the relation between the notes keyed
/// `note` and `target`.
fn applied(conn: &Connection, note: &str, relation: &str, target: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM note_refs r
               JOIN note_origin a ON a.note_id = r.note_id
               JOIN note_origin b ON b.note_id = r.ref_id
              WHERE a.key = ?1 AND r.relation = ?2 AND b.key = ?3",
            params![note, relation, target],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Add one note entry this copy does not have.
fn add_note(conn: &Connection, core: &str, e: &Entry) -> Result<()> {
    let Entry::Note {
        key,
        saved_at,
        harness,
        session,
        machine,
        project,
        note_type,
        headline,
        subject,
        story,
        tags,
        files,
        follows,
    } = e
    else {
        return Ok(());
    };
    if crate::origin::millis_of(key).is_none() {
        bail!("{key:?} is not a note key");
    }
    let subject = subject
        .as_deref()
        .map(crate::subject::normalise)
        .transpose()
        .map_err(|why| anyhow!("note {key}: {why}"))?;
    conn.execute(
        "INSERT INTO insights (project, type, content, tags, status, created_at, updated_at,
                               headline, subject)
         VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?5, ?6, ?7)",
        params![project, note_type, story, tags, saved_at, headline, subject],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO note_origin (note_id, key, harness, session_id, machine, saved_at, core)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, key, harness, session, machine, saved_at, core],
    )?;
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO note_files (note_id, path, rel, sha256, commit_at)
         VALUES (?1, ?2, ?2, ?3, ?4)",
    )?;
    for f in files {
        stmt.execute(params![id, f.path, f.sha256, f.commit_at])?;
    }
    if let Some(keys) = follows {
        for f in keys {
            conn.execute(
                "INSERT OR IGNORE INTO note_follows (note_key, follows) VALUES (?1, ?2)",
                params![key, f],
            )?;
        }
        conn.execute(
            "UPDATE note_origin SET follows_known = 1 WHERE note_id = ?1",
            [id],
        )?;
    }
    Ok(())
}

/// Drop the text of every note a deletion names, keeping its key.
fn apply_deletions(conn: &Connection) -> Result<()> {
    let ids: Vec<i64> = conn
        .prepare(
            "SELECT o.note_id FROM note_deletions d JOIN note_origin o ON o.key = d.key
               JOIN insights i ON i.id = o.note_id WHERE i.status != 'deleted'",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        erase(conn, id)?;
    }
    Ok(())
}

/// Note `id` without its words: no story, headline, tags, files, sentences or
/// vector. Its row and key stay so that what refers to it still resolves.
fn erase(conn: &Connection, id: i64) -> Result<()> {
    conn.execute(
        "UPDATE insights SET content = '', headline = NULL, context = NULL, tags = NULL,
                             status = 'deleted', updated_at = ?2
          WHERE id = ?1",
        params![id, crate::store::stamp::utcnow_iso()],
    )?;
    for table in ["note_files", "note_sentences", "note_names", "evidence"] {
        if crate::store::schema::has_table(conn, table)? {
            conn.execute(&format!("DELETE FROM {table} WHERE note_id = ?1"), [id])?;
        }
    }
    if crate::store::schema::has_table(conn, "source_embeddings")? {
        conn.execute("DELETE FROM source_embeddings WHERE source_id = ?1", [id])?;
    }
    Ok(())
}

/// Apply every waiting relation whose two notes are both here, and return how
/// many still wait.
fn apply_waiting(conn: &Connection) -> Result<usize> {
    let ready: Vec<(String, String, String, String, i64, i64)> = conn
        .prepare(
            "SELECT w.note, w.relation, w.target, w.declared_at, a.note_id, b.note_id
               FROM waiting_relations w
               JOIN note_origin a ON a.key = w.note
               JOIN note_origin b ON b.key = w.target",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (note, relation, target, declared_at, a, b) in ready {
        conn.execute(
            "INSERT OR IGNORE INTO note_refs (note_id, ref_id, relation, declared_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![a, b, relation, declared_at],
        )?;
        if relation == crate::refs::Relation::Supersedes.as_str() {
            settle_replacement(conn, b)?;
        }
        conn.execute(
            "DELETE FROM waiting_relations WHERE note = ?1 AND relation = ?2 AND target = ?3",
            params![note, relation, target],
        )?;
    }
    Ok(
        conn.query_row("SELECT COUNT(*) FROM waiting_relations", [], |r| {
            r.get::<_, i64>(0)
        })? as usize,
    )
}

/// Note `old` is replaced by the newest note that declares it replaces it,
/// whichever arrived first: two machines that each replaced it agree.
fn settle_replacement(conn: &Connection, old: i64) -> Result<()> {
    let newest: Option<(i64, String)> = conn
        .query_row(
            "SELECT r.note_id, o.saved_at FROM note_refs r JOIN note_origin o ON o.note_id = r.note_id
              WHERE r.ref_id = ?1 AND r.relation = ?2
              ORDER BY o.key DESC LIMIT 1",
            params![old, crate::refs::Relation::Supersedes.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((by, at)) = newest {
        conn.execute(
            "UPDATE insights SET superseded_by = ?1, superseded_at = ?2,
                                 status = CASE WHEN status = 'deleted' THEN status ELSE 'superseded' END
              WHERE id = ?3",
            params![by, at, old],
        )?;
    }
    Ok(())
}

/// Delete note `id` from its core: its text goes now, and with it, in one
/// transaction, what the index had of its words; and from every copy of the core
/// at its next merge. Returns the note's key.
pub fn delete(conn: &Connection, id: i64) -> Result<String> {
    crate::index::together(conn, |conn| {
        let key = delete_words(conn, id)?;
        crate::index::settle(conn)?;
        Ok(key)
    })
}

fn delete_words(conn: &Connection, id: i64) -> Result<String> {
    let origin =
        crate::origin::of(conn, id)?.ok_or_else(|| anyhow!("#{id} is not a saved note"))?;
    let core = crate::cores::of(conn, id)?.unwrap_or_else(|| crate::cores::PERSONAL.into());
    conn.execute(
        "INSERT OR IGNORE INTO note_deletions (key, core, at) VALUES (?1, ?2, ?3)",
        params![origin.key, core, crate::store::stamp::utcnow_iso()],
    )?;
    erase(conn, id)?;
    Ok(origin.key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    fn note(key: &str, at: &str, subject: &str, story: &str) -> Entry {
        Entry::Note {
            key: key.into(),
            saved_at: at.into(),
            harness: Some("codex".into()),
            session: Some("s".into()),
            machine: Some("laptop".into()),
            project: Some("p".into()),
            note_type: "decision".into(),
            headline: Some(story.into()),
            subject: Some(subject.into()),
            story: story.into(),
            tags: None,
            files: vec![FileRef {
                path: "src/a.rs".into(),
                sha256: None,
                commit_at: None,
            }],
            follows: None,
        }
    }

    fn rel(n: &str, r: &str, t: &str) -> Entry {
        Entry::Relation {
            note: n.into(),
            relation: r.into(),
            target: t.into(),
            declared_at: "2026-12-21T10:00:00Z".into(),
        }
    }

    fn k(ms: u64, b: u8) -> String {
        crate::origin::key_of(ms, [b; 10])
    }

    fn exported(conn: &Connection) -> String {
        let mut out = Vec::new();
        export(conn, "acme/x", &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// Every order of the same entries, merged one at a time into a fresh
    /// copy, exports the same bytes: the property sync rests on.
    #[test]
    fn merging_in_every_order_gives_the_same_core() {
        let (a, b, c, d) = (k(1000, 1), k(2000, 2), k(3000, 3), k(4000, 4));
        let entries = [
            note(&a, "1970-01-01T00:00:01Z", "deploy.key", "old way"),
            note(&b, "1970-01-01T00:00:02Z", "deploy.key", "new way"),
            note(&c, "1970-01-01T00:00:03Z", "deploy.key", "other new way"),
            note(&d, "1970-01-01T00:00:04Z", "secret", "leaked token"),
            rel(&b, "supersedes", &a),
            rel(&c, "supersedes", &a),
            rel(&c, "builds on", &b),
            Entry::Deletion {
                key: d.clone(),
                at: "1970-01-01T00:00:05Z".into(),
            },
        ];
        let mut expected: Option<String> = None;
        let mut order: Vec<usize> = (0..entries.len()).collect();
        let mut seen = 0;
        permute(&mut order, 0, &mut |o| {
            seen += 1;
            if seen % 97 != 0 && seen > 8 {
                return; // a spread of the 40,320 orders keeps the test fast
            }
            let conn = ledger();
            for i in o {
                merge(&conn, "acme/x", std::slice::from_ref(&entries[*i])).unwrap();
            }
            let got = exported(&conn);
            let old = crate::origin::id_for(&conn, &a).unwrap().unwrap();
            let newest = crate::origin::id_for(&conn, &c).unwrap().unwrap();
            let by: i64 = conn
                .query_row(
                    "SELECT superseded_by FROM insights WHERE id = ?1",
                    [old],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(by, newest, "the newest replacement wins in every order");
            match &expected {
                None => expected = Some(got),
                Some(e) => assert_eq!(&got, e, "order {o:?} gave a different core"),
            }
        });
        let e = expected.unwrap();
        assert!(
            !e.contains("leaked token"),
            "a deleted note's words never leave"
        );
        assert!(e.contains(r#""entry":"deletion""#));
    }

    fn permute(v: &mut Vec<usize>, i: usize, f: &mut impl FnMut(&[usize])) {
        if i == v.len() {
            return f(v);
        }
        for j in i..v.len() {
            v.swap(i, j);
            permute(v, i + 1, f);
            v.swap(i, j);
        }
    }

    #[test]
    fn two_copies_that_each_saved_notes_converge_through_export_and_import() {
        let one = ledger();
        let two = ledger();
        let x = crate::recall::save_note(&one, "saved on one", Some("p"), "decision", None, None)
            .unwrap();
        crate::cores::put(&one, x, "acme/x").unwrap();
        let y = crate::recall::save_note(&two, "saved on two", Some("p"), "decision", None, None)
            .unwrap();
        crate::cores::put(&two, y, "acme/x").unwrap();

        let mut buf = Vec::new();
        export(&one, "acme/x", &mut buf).unwrap();
        let (core, m) = import(&two, &buf[..], None).unwrap();
        assert_eq!((core.as_str(), m.notes), ("acme/x", 1));
        let mut buf = Vec::new();
        export(&two, "acme/x", &mut buf).unwrap();
        import(&one, &buf[..], None).unwrap();

        assert_eq!(exported(&one), exported(&two));
        let (_, again) = import(&one, &buf[..], None).unwrap();
        assert_eq!(
            (again.notes, again.known),
            (0, 2),
            "a second import adds nothing"
        );
    }

    #[test]
    fn a_relation_waits_for_its_note_and_is_passed_on_meanwhile() {
        let conn = ledger();
        let (a, b) = (k(1000, 1), k(2000, 2));
        merge(
            &conn,
            "acme/x",
            &[
                note(&b, "1970-01-01T00:00:02Z", "s", "new"),
                rel(&b, "supersedes", &a),
            ],
        )
        .unwrap();
        assert!(
            exported(&conn).contains(r#""entry":"relation""#),
            "a waiting relation is exported"
        );
        let m = merge(
            &conn,
            "acme/x",
            &[note(&a, "1970-01-01T00:00:01Z", "s", "old")],
        )
        .unwrap();
        assert_eq!(m.waiting, 0);
        let old = crate::origin::id_for(&conn, &a).unwrap().unwrap();
        let status: String = conn
            .query_row("SELECT status FROM insights WHERE id = ?1", [old], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "superseded");
    }

    #[test]
    fn deleting_a_note_drops_its_words_and_travels() {
        let one = ledger();
        let id = crate::recall::save_note(
            &one,
            "the token is abc123",
            Some("p"),
            "decision",
            None,
            None,
        )
        .unwrap();
        crate::cores::put(&one, id, "acme/x").unwrap();
        let mut first = Vec::new();
        export(&one, "acme/x", &mut first).unwrap();
        let two = ledger();
        import(&two, &first[..], None).unwrap();

        delete(&one, id).unwrap();
        let text: String = one
            .query_row("SELECT content FROM insights WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(text, "");
        let mut after = Vec::new();
        export(&one, "acme/x", &mut after).unwrap();
        import(&two, &after[..], None).unwrap();
        let left: i64 = two
            .query_row(
                "SELECT COUNT(*) FROM insights WHERE content LIKE '%abc123%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "the copy that had it drops it too");
        assert_eq!(exported(&one), exported(&two));
    }

    #[test]
    fn a_note_another_copy_moved_into_a_shared_core_follows_it_there() {
        let one = ledger();
        let id =
            crate::recall::save_note(&one, "old note", Some("p"), "decision", None, None).unwrap();
        let two = ledger();
        let mut all = Vec::new();
        export(&one, crate::cores::PERSONAL, &mut all).unwrap();
        import(&two, &all[..], None).unwrap();
        crate::cores::put(&one, id, "acme/x").unwrap();
        let mut shared = Vec::new();
        export(&one, "acme/x", &mut shared).unwrap();
        let (_, m) = import(&two, &shared[..], None).unwrap();
        assert_eq!((m.notes, m.moved_in), (0, 1));
        assert_eq!(exported(&one), exported(&two));
    }

    /// Save a note on `subject` the way the daemon does: its subject, then
    /// what it was saved over, in core acme/x.
    fn on_subject(conn: &Connection, story: &str, subject: &str) -> i64 {
        let id = crate::recall::save_note(conn, story, Some("p"), "decision", None, None).unwrap();
        conn.execute(
            "UPDATE insights SET subject = ?1 WHERE id = ?2",
            params![subject, id],
        )
        .unwrap();
        crate::cores::put(conn, id, "acme/x").unwrap();
        crate::origin::record_follows(conn, id).unwrap();
        id
    }

    fn exchange(a: &Connection, b: &Connection) {
        let mut out = Vec::new();
        export(a, "acme/x", &mut out).unwrap();
        import(b, &out[..], None).unwrap();
        let mut back = Vec::new();
        export(b, "acme/x", &mut back).unwrap();
        import(a, &back[..], None).unwrap();
    }

    fn unresolved(conn: &Connection) -> usize {
        crate::subject::unresolved(conn, Some("p"), "deploy.key")
            .unwrap()
            .len()
    }

    #[test]
    fn values_saved_on_two_machines_before_they_synced_are_said_to_be_unresolved() {
        let laptop = ledger();
        let desktop = ledger();
        on_subject(&laptop, "the key is in the vault", "deploy.key");
        exchange(&laptop, &desktop);
        // One after the other, through a sync: an update, nothing unresolved.
        on_subject(&desktop, "the key moved to 1password", "deploy.key");
        exchange(&laptop, &desktop);
        assert_eq!((unresolved(&laptop), unresolved(&desktop)), (0, 0));

        // Both save before syncing: two values, neither saw the other.
        on_subject(&laptop, "the key is in env vars now", "deploy.key");
        std::thread::sleep(std::time::Duration::from_millis(5));
        on_subject(&desktop, "the key is in the CI secrets now", "deploy.key");
        exchange(&laptop, &desktop);
        assert_eq!((unresolved(&laptop), unresolved(&desktop)), (2, 2));
        assert_eq!(exported(&laptop), exported(&desktop));

        // A note saved over both settles it, on every copy.
        on_subject(
            &laptop,
            "the key is in the CI secrets; env vars dropped",
            "deploy.key",
        );
        exchange(&laptop, &desktop);
        assert_eq!((unresolved(&laptop), unresolved(&desktop)), (0, 0));
    }

    #[test]
    fn a_file_from_a_newer_format_or_with_a_broken_line_changes_nothing() {
        let conn = ledger();
        let newer = "{\"crag_core\":2,\"core\":\"x\"}\n";
        assert!(import(&conn, newer.as_bytes(), None).is_err());
        let k = k(1000, 1);
        let broken = format!(
            "{{\"crag_core\":1,\"core\":\"x\"}}\n{}\nnot json\n",
            serde_json::to_string(&note(&k, "1970-01-01T00:00:01Z", "s", "x")).unwrap()
        );
        assert!(import(&conn, broken.as_bytes(), None).is_err());
        assert_eq!(crate::origin::id_for(&conn, &k).unwrap(), None);
    }
}
