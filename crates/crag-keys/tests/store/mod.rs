//! A store of wrapped keys in SQLite, as a server would have it: the sealed
//! entries in one table, their keys in another, and in a third what was
//! destroyed. The tests of crag-audit use it as well.

// Each of the tests uses a part of it.
#![allow(dead_code)]

use crag_crypto::ed25519::SigningKey;
use crag_keys::{DekStore, EntryKeys, Error, Found, Place, Sanitised, Sealed, StoreError};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior::Immediate};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const TABLES: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA secure_delete = ON;
    CREATE TABLE IF NOT EXISTS entries (
        core TEXT NOT NULL, entry TEXT NOT NULL, sealer TEXT NOT NULL,
        version INTEGER NOT NULL,
        text BLOB,                             -- NULL when it is destroyed
        PRIMARY KEY (core, entry, sealer));
    CREATE TABLE IF NOT EXISTS entry_keys (    -- one of the last two is NULL
        core TEXT NOT NULL, entry TEXT NOT NULL, sealer TEXT NOT NULL,
        wrapped BLOB, destroyed TEXT,
        PRIMARY KEY (core, entry, sealer));
    CREATE TABLE IF NOT EXISTS destroyed (     -- whoever sealed it
        core TEXT NOT NULL, entry TEXT NOT NULL,
        finished INTEGER NOT NULL DEFAULT 0,   -- 0 while some of it is left
        PRIMARY KEY (core, entry));
";

pub struct Store(pub Connection);

impl Store {
    /// What a server does when it starts, before it serves anything.
    pub fn open(path: &Path) -> Result<Store, StoreError> {
        let db = Connection::open(path)?;
        db.execute_batch(TABLES)?;
        let store = Store(db);
        // It may have stopped between deleting a key and overwriting it.
        store.overwrite()?;
        Ok(store)
    }

    /// The write-ahead log still has a page as it was. This moves the new one
    /// into the file and empties the log. It gives 1 when a reader is in the
    /// way.
    fn overwrite(&self) -> Result<(), StoreError> {
        let checkpoint = "PRAGMA wal_checkpoint(TRUNCATE)";
        let busy: i64 = self.0.query_row(checkpoint, [], |row| row.get(0))?;
        match busy {
            0 => Ok(()),
            _ => Err("a reader keeps the key in the write-ahead log: try again".into()),
        }
    }

    /// Stores what was pushed, and says whether it did. An entry that was
    /// destroyed, or is about to be, does not come back, whoever pushes it.
    pub fn save(&mut self, place: &Place<'_>, sealed: &Sealed) -> rusqlite::Result<bool> {
        let tx = self.0.transaction_with_behavior(Immediate)?;
        let Place {
            core,
            entry,
            sealer,
            version,
        } = place;
        let destroyed: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM destroyed WHERE core = ?1 AND entry = ?2)",
            params![core, entry],
            |row| row.get(0),
        )?;
        if destroyed {
            return Ok(false);
        }
        tx.execute(
            "INSERT OR REPLACE INTO entries VALUES (?1, ?2, ?3, ?4, ?5)",
            params![core, entry, sealer, version, sealed.text],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO entry_keys VALUES (?1, ?2, ?3, ?4, NULL)",
            params![core, entry, sealer, sealed.wrapped_key],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// The sealed text, while there is one.
    pub fn text(&self, place: &Place<'_>) -> rusqlite::Result<Option<Vec<u8>>> {
        let row = self.0.query_row(
            "SELECT text FROM entries WHERE core = ?1 AND entry = ?2 AND sealer = ?3",
            params![place.core, place.entry, place.sealer],
            |row| row.get(0),
        );
        Ok(row.optional()?.flatten())
    }

    /// Destroys the keys of an entry, for each of its sealers. After an error,
    /// or a stop in the middle, call it again.
    pub fn destroy_keys(
        &mut self,
        keys: &EntryKeys,
        (core, entry): (&str, &str),
        by: &str,
        server: &SigningKey,
        now: SystemTime,
    ) -> Result<Vec<Sanitised>, Error> {
        let sealers: rusqlite::Result<Vec<(String, u32)>> = self
            .0
            .prepare("SELECT sealer, version FROM entries WHERE core = ?1 AND entry = ?2")
            .and_then(|mut rows| {
                let rows = rows.query_map([core, entry], |row| Ok((row.get(0)?, row.get(1)?)));
                rows?.collect()
            });
        let sealers = sealers.map_err(|e| Error::Store(e.to_string()))?;
        let mut records = vec![];
        for (sealer, version) in &sealers {
            let place = Place {
                core,
                entry,
                sealer,
                version: *version,
            };
            match keys.destroy(self, &place, by, server, now) {
                // It was stored before the customer had a key.
                Err(Error::NoKey) => {}
                record => records.push(record?),
            }
        }
        Ok(records)
    }
}

impl DekStore for Store {
    fn find(&mut self, place: &Place<'_>) -> Result<Found, StoreError> {
        let row: Option<(Option<Vec<u8>>, Option<String>)> = self
            .0
            .query_row(
                "SELECT wrapped, destroyed FROM entry_keys
                  WHERE core = ?1 AND entry = ?2 AND sealer = ?3",
                params![place.core, place.entry, place.sealer],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(match row {
            Some((_, Some(record))) => Found::Destroyed(serde_json::from_str(&record)?),
            Some((Some(wrapped), None)) => Found::Key(wrapped),
            _ => Found::Nothing,
        })
    }

    fn destroy(&mut self, place: &Place<'_>, record: &Sanitised) -> Result<(), StoreError> {
        // Fails when a transaction is open already, and it has to: the
        // checkpoint would fail after it.
        let tx = self.0.transaction_with_behavior(Immediate)?;
        tx.execute(
            "INSERT OR IGNORE INTO destroyed (core, entry) VALUES (?1, ?2)",
            params![place.core, place.entry],
        )?;
        tx.execute(
            "UPDATE entry_keys SET wrapped = NULL, destroyed = ?4
              WHERE core = ?1 AND entry = ?2 AND sealer = ?3",
            params![
                place.core,
                place.entry,
                place.sealer,
                serde_json::to_string(record)?
            ],
        )?;
        tx.commit()?;
        self.overwrite()
    }
}

/// A folder of its own for a test, gone at the end.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Folder {
        let name = format!("crag-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Whether the database or its write-ahead log has these bytes.
    pub fn holds(&self, bytes: &[u8]) -> bool {
        ["serve.db", "serve.db-wal"].iter().any(|name| {
            let data = std::fs::read(self.file(name)).unwrap_or_default();
            data.windows(bytes.len()).any(|window| window == bytes)
        })
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
