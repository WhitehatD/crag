//! Where a note came from, and the key that names it on every machine.
//!
//! `#6572` is a counter local to one ledger: a second machine would also make
//! a `#6573`. A note therefore also gets a key at save, once, that never
//! changes and is unique without asking anyone: 48 bits of the save time in
//! milliseconds followed by 80 random bits, written as 26 characters of
//! Crockford base 32. Keys sort by time, so the newest note on a subject is
//! also the largest key. The local number stays what people and agents see;
//! the key is what a core sends and what relations mean across machines.
//!
//! Beside the key the ledger keeps where the note was saved: the tool, the
//! session, the machine, and when. The session reference travels with the
//! note; the session's record stays on the machine where it ran.

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection, OptionalExtension};

/// Crockford's base 32: no I, L, O or U, so a key read aloud or typed by hand
/// is not misread.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Length of a key in characters: 128 bits, 5 bits a character, rounded up.
pub const KEY_LEN: usize = 26;

/// A new key for a note saved at `millis` since the Unix epoch.
pub fn new_key(millis: u64) -> Result<String> {
    let mut random = [0u8; 10];
    getrandom::fill(&mut random).map_err(|e| anyhow!("no randomness for a note key: {e}"))?;
    Ok(key_of(millis, random))
}

/// The key of a note that existed before keys did: its save time, and in
/// place of random bits the first 80 bits of a hash of what it says and where.
/// Two copies of one ledger, migrated apart, give each old note the same key.
pub fn settled_key(millis: u64, project: Option<&str>, story: &str, saved_at: &str) -> String {
    let mut text = Vec::new();
    for part in [project.unwrap_or(""), saved_at, story] {
        text.extend_from_slice(part.as_bytes());
        text.push(0);
    }
    let digest = crate::identity::author::sha256(&text);
    let mut bits = [0u8; 10];
    bits.copy_from_slice(&digest[..10]);
    key_of(millis, bits)
}

/// The key made of `millis` and `random`, deterministic for tests.
pub fn key_of(millis: u64, random: [u8; 10]) -> String {
    let mut value: u128 = u128::from(millis & 0xFFFF_FFFF_FFFF) << 80;
    for (i, b) in random.iter().enumerate() {
        value |= u128::from(*b) << (8 * (9 - i));
    }
    let mut out = [0u8; KEY_LEN];
    for (i, slot) in out.iter_mut().enumerate() {
        let shift = 5 * (KEY_LEN - 1 - i);
        *slot = ALPHABET[((value >> shift) & 0x1F) as usize];
    }
    String::from_utf8(out.to_vec()).expect("the alphabet is ASCII")
}

/// The save time a key carries, in milliseconds since the Unix epoch.
pub fn millis_of(key: &str) -> Option<u64> {
    if key.len() != KEY_LEN {
        return None;
    }
    let mut value: u128 = 0;
    for c in key.bytes() {
        let d = ALPHABET.iter().position(|a| *a == c.to_ascii_uppercase())?;
        value = (value << 5) | d as u128;
    }
    Some((value >> 80) as u64)
}

/// Milliseconds since the Unix epoch of an ISO 8601 UTC time as the ledger
/// writes it (`2026-12-21T14:02:11Z`, with or without fractions).
pub fn millis_of_iso(at: &str) -> Option<u64> {
    crate::store::stamp::parse_iso_micros(at).map(|us| us / 1000)
}

/// Where a note was saved, as far as the save itself knew.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    pub key: String,
    /// The tool the agent ran in: `claude-code`, `codex`, `opencode`, ...
    pub harness: Option<String>,
    /// The session that saved it, once the session's hook has said.
    pub session_id: Option<String>,
    /// The machine's name, as its owner would recognise it.
    pub machine: Option<String>,
    pub saved_at: String,
}

/// Give note `id`, saved at `saved_at`, its key and the origin known at save.
/// A note that already has one keeps it: a key is assigned once.
pub fn assign(
    conn: &Connection,
    id: i64,
    saved_at: &str,
    harness: Option<&str>,
    machine: Option<&str>,
) -> Result<String> {
    let millis = millis_of_iso(saved_at)
        .ok_or_else(|| anyhow!("note {id} has a save time crag cannot read: {saved_at}"))?;
    assign_key(conn, id, saved_at, harness, machine, new_key(millis)?)
}

/// Give note `id` the given key and origin, unless it has a key already.
pub fn assign_key(
    conn: &Connection,
    id: i64,
    saved_at: &str,
    harness: Option<&str>,
    machine: Option<&str>,
    key: String,
) -> Result<String> {
    if let Some(key) = key_for(conn, id)? {
        return Ok(key);
    }
    conn.execute(
        "INSERT INTO note_origin (note_id, key, harness, machine, saved_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, key, harness, machine, saved_at],
    )?;
    Ok(key)
}

/// Record the session that saved note `id`, said by that session's hook after
/// the save. The first session said is kept.
pub fn record_session(conn: &Connection, id: i64, session: &str) -> Result<()> {
    conn.execute(
        "UPDATE note_origin SET session_id = ?2 WHERE note_id = ?1 AND session_id IS NULL",
        params![id, session],
    )?;
    Ok(())
}

pub fn key_for(conn: &Connection, id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT key FROM note_origin WHERE note_id = ?1",
            [id],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn id_for(conn: &Connection, key: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT note_id FROM note_origin WHERE key = ?1",
            [key],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn of(conn: &Connection, id: i64) -> Result<Option<Origin>> {
    Ok(conn
        .query_row(
            "SELECT key, harness, session_id, machine, saved_at FROM note_origin WHERE note_id = ?1",
            [id],
            |r| {
                Ok(Origin {
                    key: r.get(0)?,
                    harness: r.get(1)?,
                    session_id: r.get(2)?,
                    machine: r.get(3)?,
                    saved_at: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// Record which live notes on note `id`'s subject this machine held when it
/// was saved: what the note was written over. Call after its subject is set.
pub fn record_follows(conn: &Connection, id: i64) -> Result<()> {
    let Some(key) = key_for(conn, id)? else {
        return Ok(());
    };
    let row: Option<(Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT subject, project FROM insights WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((Some(subject), project)) = row {
        for same in crate::subject::live(conn, project.as_deref(), &subject, Some(id))? {
            if let Some(f) = key_for(conn, same.id)? {
                conn.execute(
                    "INSERT OR IGNORE INTO note_follows (note_key, follows) VALUES (?1, ?2)",
                    params![key, f],
                )?;
            }
        }
    }
    conn.execute(
        "UPDATE note_origin SET follows_known = 1 WHERE note_id = ?1",
        [id],
    )?;
    Ok(())
}

/// Record the tool a note was saved from, said by the save's caller.
pub fn record_harness(conn: &Connection, id: i64, harness: &str) -> Result<()> {
    conn.execute(
        "UPDATE note_origin SET harness = ?2 WHERE note_id = ?1 AND harness IS NULL",
        params![id, harness],
    )?;
    Ok(())
}

/// This machine's name: the computer name, else the host name, else nothing.
/// Read once per process.
pub fn this_machine() -> Option<String> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(read_machine).clone()
}

fn read_machine() -> Option<String> {
    let name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })?;
    let name: String = name.trim().chars().take(64).collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn a_key_is_26_characters_carries_its_time_and_sorts_by_it() {
        let a = key_of(1_797_878_021_378, [0xFF; 10]);
        let b = key_of(1_797_878_021_379, [0x00; 10]);
        assert_eq!(a.len(), KEY_LEN);
        assert!(
            a < b,
            "a later millisecond sorts after, whatever the random part"
        );
        assert_eq!(millis_of(&a), Some(1_797_878_021_378));
        assert_eq!(millis_of(&b), Some(1_797_878_021_379));
        assert!(!a.contains(['I', 'L', 'O', 'U']));
    }

    #[test]
    fn an_old_note_gets_the_same_key_on_every_copy_and_different_notes_differ() {
        let a = settled_key(1000, Some("p"), "story", "1970-01-01T00:00:01Z");
        assert_eq!(
            a,
            settled_key(1000, Some("p"), "story", "1970-01-01T00:00:01Z")
        );
        assert_ne!(
            a,
            settled_key(1000, Some("p"), "story!", "1970-01-01T00:00:01Z")
        );
        assert_ne!(a, settled_key(1000, None, "story", "1970-01-01T00:00:01Z"));
        assert_eq!(millis_of(&a), Some(1000));
    }

    #[test]
    fn two_keys_for_the_same_millisecond_differ() {
        let t = 1_797_878_021_378;
        assert_ne!(new_key(t).unwrap(), new_key(t).unwrap());
    }

    #[test]
    fn ledger_times_are_read_with_or_without_fractions() {
        assert_eq!(millis_of_iso("1970-01-01T00:00:01Z"), Some(1000));
        assert_eq!(millis_of_iso("1970-01-01T00:00:01.250+00:00"), Some(1250));
        assert_eq!(millis_of_iso("1970-01-01T00:00:01"), Some(1000));
        assert_eq!(millis_of_iso("yesterday"), None);
    }

    #[test]
    fn a_saved_note_gets_a_key_once_and_its_session_once() {
        let conn = ledger();
        let id =
            crate::recall::save_note(&conn, "a story", Some("p"), "decision", None, None).unwrap();
        let key = key_for(&conn, id).unwrap().expect("save assigns a key");
        let again = assign(&conn, id, "2026-12-21T10:00:00Z", Some("codex"), None).unwrap();
        assert_eq!(key, again, "a key is assigned once");
        record_session(&conn, id, "s1").unwrap();
        record_session(&conn, id, "s2").unwrap();
        let o = of(&conn, id).unwrap().unwrap();
        assert_eq!(o.session_id.as_deref(), Some("s1"));
        assert_eq!(id_for(&conn, &key).unwrap(), Some(id));
    }
}

#[cfg(test)]
mod live_copy {
    /// Runs the migration on a copy of a real ledger named by
    /// `CRAG_MIGRATE_COPY`: `cargo test -p crag-core live_copy -- --ignored`.
    #[test]
    #[ignore]
    fn migrate_a_copy_of_a_real_ledger() {
        let path = std::env::var("CRAG_MIGRATE_COPY").expect("CRAG_MIGRATE_COPY");
        let conn = rusqlite::Connection::open(path).unwrap();
        let t = std::time::Instant::now();
        crate::store::schema::ensure(&conn).unwrap();
        eprintln!("migrated in {:?}", t.elapsed());
    }
}
