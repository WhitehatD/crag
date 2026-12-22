//! The keys this ledger signs with.
//!
//! A ledger has one Ed25519 key at a time, in a file beside it, `<ledger>.key`:
//!
//! ```text
//! # Whoever holds this file signs as this ledger. Never copy or share it.
//! ed25519 <64 hex: the seed> 2026-12-22
//! ```
//!
//! The first line with a key is the current one. Older ones stay below it: in a
//! core this ledger has not written to since, only an older key can let the new
//! one in. `CRAG_WRITER_KEY` can hold the keys instead, for a container whose
//! platform injects secrets. No file is written then, so crag cannot add a key
//! by itself.
//!
//! A key is never logged, exported or sent. [`SigningKey`] has no `Debug`, and
//! neither has [`Install`].

use crate::private_file::{self, Guard};
use crate::store::stamp::utcnow_iso;
use anyhow::{anyhow, bail, Context, Result};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::{hex, unhex};
use rusqlite::Connection;
use std::io;
use std::path::{Path, PathBuf};

/// Who writes in this ledger. The binary makes one for each ledger it opens. The
/// default is nobody, who can sign nothing.
#[derive(Default)]
pub struct Install {
    /// Where the key is ([`file_of`]). `None` for a ledger in the folder crag
    /// was started in, for want of any other place: that folder may be a
    /// repository, and a key must never be committed.
    pub key_file: Option<PathBuf>,
    /// What `CRAG_WRITER_KEY` holds: one or more seeds in hex, newest first,
    /// separated by spaces. `None` when it is not set.
    pub given: Option<String>,
    /// The login of the linked account, when there is one.
    pub person: Option<String>,
    pub machine: Option<String>,
}

/// The key file of the ledger at `ledger`: its own path, with `.key` added. A
/// ledger that is reached through a link has one key, beside the file itself,
/// where SQLite keeps its other files too.
pub fn file_of(ledger: &Path) -> PathBuf {
    let real = |path: &Path| {
        let real = path.canonicalize().ok()?;
        // On a network share the long form Windows gives is the only one.
        let plain = real.to_str().map(crate::identity::strip_verbatim);
        let plain = plain.map(PathBuf::from).filter(|plain| plain.is_absolute());
        Some(plain.unwrap_or(real))
    };
    let whole = std::path::absolute(ledger).unwrap_or_else(|_| ledger.to_path_buf());
    let mut path = real(&whole)
        .or_else(|| Some(real(whole.parent()?)?.join(whole.file_name()?)))
        .unwrap_or(whole)
        .into_os_string();
    path.push(".key");
    path.into()
}

/// One key this ledger can sign with.
pub(super) struct Key {
    pub signing: SigningKey,
    pub public: [u8; 32],
    /// Whether it came from `CRAG_WRITER_KEY`.
    pub given: bool,
    /// The day it was made, as its file has it.
    made: String,
}

impl Key {
    pub(super) fn of(signing: SigningKey, given: bool, made: &str) -> Key {
        Key {
            public: *signing.verifying_key().as_bytes(),
            signing,
            given,
            made: made.into(),
        }
    }

    /// The key 64 hex characters stand for. `None` for anything else, which is
    /// not repeated in an error: it may be most of a key.
    fn read(seed: &str, given: bool, made: &str) -> Option<Key> {
        let seed: [u8; 32] = unhex(seed).ok()?.try_into().ok()?;
        Some(Key::of(SigningKey::from_seed(&seed).ok()?, given, made))
    }
}

/// What `crag status` says about the key of a ledger.
#[derive(Debug, PartialEq, Eq)]
pub struct Seen {
    /// The first 8 hex characters of the public key.
    pub key: String,
    /// The file it is in. `None` when it came from `CRAG_WRITER_KEY`.
    pub file: Option<PathBuf>,
    /// Other accounts could read the file until now.
    pub was_open: bool,
    pub guard: Guard,
}

impl Install {
    /// The keys this ledger can sign with, newest first; none when it has not
    /// needed one yet. An error says why nothing can be signed.
    pub(super) fn keys(&self, conn: &Connection) -> Result<Vec<Key>> {
        Ok(self.read(conn)?.0)
    }

    /// The keys, and whether other accounts could read their file until now.
    fn read(&self, conn: &Connection) -> Result<(Vec<Key>, bool)> {
        let mut keys = match &self.given {
            Some(seeds) => given(seeds)?,
            None => Vec::new(),
        };
        let mut was_open = false;
        if let Some(path) = &self.key_file {
            match private_file::read(path) {
                Ok(found) => {
                    was_open = found.was_open;
                    keys.extend(parse(&found.text).with_context(|| unreadable(path))?);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => bail!("{} ({e})", unreadable(path)),
            }
        }
        // The first of two that are the same is the newer one.
        let mut seen = std::collections::HashSet::new();
        keys.retain(|key| seen.insert(key.public));
        if self.given.is_none() && signed_with_another(conn, &keys)? {
            bail!("this ledger signs with CRAG_WRITER_KEY, which is not set here");
        }
        Ok((keys, was_open))
    }

    /// Makes a new current key and puts it before the others. The caller holds
    /// the ledger's write lock since before it read `keys`, so two processes
    /// never make two. The file is on the disk before anything is signed.
    pub(super) fn make(&self, keys: &mut Vec<Key>) -> Result<()> {
        let path = self.can_make()?;
        let made = &utcnow_iso()[..10];
        keys.insert(0, Key::of(SigningKey::generate()?, false, made));
        private_file::write(path, &text(keys))
            .with_context(|| format!("no key can be made in {}", path.display()))?;
        Ok(())
    }

    /// The file a new key goes into, or why this ledger cannot have one.
    pub(super) fn can_make(&self) -> Result<&Path> {
        if self.given.is_some() {
            bail!(
                "this ledger needs a new key, and signs with CRAG_WRITER_KEY: put a new seed \
                 in front of the one there, which is still needed to let the new one in"
            );
        }
        let Some(path) = &self.key_file else {
            bail!(
                "this ledger is in the folder crag was started in, and no key is made there: \
                 name a ledger with --db or CRAG_DB"
            );
        };
        Ok(path)
    }

    /// The key this ledger signs with, for a person to see. `None` when it has
    /// none yet. Makes no key; closes a key file that other accounts can read.
    pub fn seen(&self, conn: &Connection) -> Result<Option<Seen>> {
        let (keys, was_open) = self.read(conn)?;
        let Some(key) = keys.first() else {
            return Ok(None);
        };
        let file = self.key_file.clone().filter(|_| !key.given);
        let guard = match &file {
            Some(path) => private_file::guarded(path)?,
            None => Guard::Itself,
        };
        Ok(Some(Seen {
            key: hex(&key.public[..4]),
            file,
            was_open,
            guard,
        }))
    }
}

fn unreadable(path: &Path) -> String {
    format!("the key file {} cannot be read", path.display())
}

/// Whether this ledger signed with a key of `CRAG_WRITER_KEY` that is not one
/// of `keys`.
fn signed_with_another(conn: &Connection, keys: &[Key]) -> Result<bool> {
    let mut stmt = conn.prepare_cached("SELECT key FROM record_writers WHERE given = 1")?;
    let used = stmt.query_map([], |r| r.get::<_, [u8; 32]>(0))?;
    for used in used {
        let used = used?;
        if !keys.iter().any(|key| key.public == used) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The keys `CRAG_WRITER_KEY` holds.
fn given(seeds: &str) -> Result<Vec<Key>> {
    let keys: Option<Vec<Key>> = seeds
        .split_whitespace()
        .map(|seed| Key::read(seed, true, ""))
        .collect();
    keys.filter(|keys| !keys.is_empty()).ok_or_else(|| {
        anyhow!("CRAG_WRITER_KEY is not one or more seeds of 64 lower-case hex characters, separated by spaces")
    })
}

/// The keys in the text of a key file. A file without any is not one.
fn parse(text: &str) -> Result<Vec<Key>> {
    let mut keys = Vec::new();
    for (number, line) in (1..).zip(text.lines()) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let key = match words[..] {
            [] => continue,
            [first, ..] if first.starts_with('#') => continue,
            ["ed25519", seed] => Key::read(seed, false, ""),
            ["ed25519", seed, made] => Key::read(seed, false, made),
            _ => None,
        };
        keys.push(key.ok_or_else(|| anyhow!("line {number} is not a key"))?);
    }
    if keys.is_empty() {
        bail!("it holds no key");
    }
    Ok(keys)
}

/// The text of the file that holds these keys.
fn text(keys: &[Key]) -> String {
    let mut out =
        String::from("# Whoever holds this file signs as this ledger. Never copy or share it.\n");
    for key in keys {
        let line = format!("ed25519 {} {}", hex(key.signing.expose_seed()), key.made);
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "0101010101010101010101010101010101010101010101010101010101010101";
    const TWO: &str = "0202020202020202020202020202020202020202020202020202020202020202";

    fn publics(keys: &[Key]) -> Vec<String> {
        keys.iter().map(|key| hex(&key.public[..4])).collect()
    }

    #[test]
    fn a_key_file_is_read_as_it_was_written() {
        let first = "# Whoever holds this file signs as this ledger. Never copy or share it.";
        let file = format!("{first}\ned25519 {TWO} 2026-12-22\ned25519 {ONE} 2026-11-02\n");
        let keys = parse(&file).unwrap();
        assert_eq!(publics(&keys), ["8139770e", "8a88e3dd"], "the newest first");
        assert_eq!(text(&keys), file);
        // By hand: a comment of one's own, an empty line, no date.
        let by_hand = format!("\n# the runner\n  ed25519   {ONE}\n");
        assert_eq!(publics(&parse(&by_hand).unwrap()), ["8a88e3dd"]);
    }

    #[test]
    fn what_is_not_a_key_is_refused_and_not_repeated() {
        let upper = ONE.replace("01", "0A");
        for (file, why) in [
            (String::new(), "it holds no key"),
            ("# only a comment\n".into(), "it holds no key"),
            (format!("ed25519 {}", &ONE[2..]), "line 1 is not a key"),
            (format!("ed25519 {upper}"), "line 1 is not a key"),
            (format!("ed25519 {ONE}\np256 {TWO}"), "line 2 is not a key"),
            (format!("ed25519 {ONE} 2026-12-22 x"), "line 1 is not a key"),
        ] {
            let said = parse(&file).err().expect(&file).to_string();
            assert_eq!(said, why, "{file}");
        }
        for seeds in ["not a key", &ONE[1..], &format!("{ONE},{TWO}")] {
            let said = given(seeds).err().expect(seeds).to_string();
            assert!(said.starts_with("CRAG_WRITER_KEY is not one or more"));
            assert!(!said.contains("0101"), "{said}");
        }
        let keys = given(&format!(" {TWO}\n{ONE} ")).unwrap();
        assert_eq!(publics(&keys), ["8139770e", "8a88e3dd"]);
        assert!(keys.iter().all(|key| key.given));
    }

    #[test]
    fn the_key_is_beside_the_ledger_whichever_way_leads_there() {
        let name = format!("crag-key-file-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("real/deeper")).unwrap();
        let ledger = dir.join("real").join("engine.db");
        let before = file_of(&ledger);
        assert!(before.is_absolute());
        assert_eq!(before.file_name().unwrap(), "engine.db.key");
        std::fs::write(&ledger, "").unwrap();
        assert_eq!(file_of(&ledger), before, "it is the same once it exists");
        let around = dir.join("real/deeper/../engine.db");
        assert_eq!(file_of(&around), before);
        #[cfg(unix)]
        {
            let link = dir.join("link.db");
            std::os::unix::fs::symlink(&ledger, &link).unwrap();
            assert_eq!(file_of(&link), before);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
