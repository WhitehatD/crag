//! A store of wrapped keys in SQLite, as a server would have it: the entries
//! in one table and their keys in another. It checks that a destroyed key is
//! gone from the file and not only from the table.

use crag_crypto::ed25519::SigningKey;
use crag_keys::{DekStore, EntryKeys, Found, LocalKek, Place, Sanitised, Sealed, StoreError};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

const TABLES: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA secure_delete = ON;
    CREATE TABLE entries (
        core TEXT NOT NULL, entry TEXT NOT NULL, version INTEGER NOT NULL, text BLOB NOT NULL,
        PRIMARY KEY (core, entry));
    CREATE TABLE entry_keys (                 -- one of the two is NULL
        core TEXT NOT NULL, entry TEXT NOT NULL, wrapped BLOB, destroyed TEXT,
        PRIMARY KEY (core, entry));
";

struct Store(Connection);

impl Store {
    /// Stores an entry and its key. One whose key was destroyed keeps its
    /// record, and what is pushed again has no key.
    fn save(&mut self, place: &Place<'_>, sealed: &Sealed) -> rusqlite::Result<()> {
        let Place {
            core,
            entry,
            version,
        } = place;
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO entries VALUES (?1, ?2, ?3, ?4)",
            params![core, entry, version, sealed.text],
        )?;
        tx.execute(
            "INSERT INTO entry_keys VALUES (?1, ?2, ?3, NULL)
             ON CONFLICT DO UPDATE SET wrapped = ?3 WHERE destroyed IS NULL",
            params![core, entry, sealed.wrapped_key],
        )?;
        tx.commit()
    }

    fn text(&self, place: &Place<'_>) -> rusqlite::Result<Vec<u8>> {
        self.0.query_row(
            "SELECT text FROM entries WHERE core = ?1 AND entry = ?2",
            params![place.core, place.entry],
            |row| row.get(0),
        )
    }
}

impl DekStore for Store {
    fn find(&mut self, place: &Place<'_>) -> Result<Found, StoreError> {
        let row: Option<(Option<Vec<u8>>, Option<String>)> = self
            .0
            .query_row(
                "SELECT wrapped, destroyed FROM entry_keys WHERE core = ?1 AND entry = ?2",
                params![place.core, place.entry],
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
        self.0.execute(
            "UPDATE entry_keys SET wrapped = NULL, destroyed = ?3 WHERE core = ?1 AND entry = ?2",
            params![place.core, place.entry, serde_json::to_string(record)?],
        )?;
        // The log still has the page as it was. This moves the new one into
        // the file and empties the log. It gives 1 when a reader is in the way.
        let busy: i64 = self
            .0
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        match busy {
            0 => Ok(()),
            _ => Err("a reader keeps the key in the write-ahead log: try again".into()),
        }
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        let name = format!("crag-keys-sqlite-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    /// Whether any file in the folder has these bytes.
    fn holds(&self, bytes: &[u8]) -> bool {
        let files = std::fs::read_dir(&self.0).unwrap();
        files.into_iter().any(|file| {
            let data = std::fs::read(file.unwrap().path()).unwrap();
            data.windows(bytes.len()).any(|window| window == bytes)
        })
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_destroyed_key_is_gone_from_the_file() {
    let folder = Folder::new();
    let connection = Connection::open(folder.0.join("serve.db")).unwrap();
    connection.execute_batch(TABLES).unwrap();
    let mut store = Store(connection);
    let kek = LocalKek::open_or_create(&folder.0.join("kek")).unwrap();
    let keys = EntryKeys::new(kek, Duration::from_secs(60));
    let server = SigningKey::generate().unwrap();
    let now = SystemTime::now();

    let ids: Vec<String> = (0..50).map(|n| format!("entry-{n}")).collect();
    let place = |n: usize| Place {
        core: "acme/notes",
        entry: &ids[n],
        version: 1,
    };
    for n in 0..ids.len() {
        let text = format!("note number {n}");
        let sealed = keys.seal(&place(n), text.as_bytes(), now).unwrap();
        store.save(&place(n), &sealed).unwrap();
    }
    let wrapped_key = |store: &mut Store, n| match store.find(&place(n)).unwrap() {
        Found::Key(key) => key,
        other => panic!("{other:?}"),
    };
    let sealed = Sealed {
        wrapped_key: wrapped_key(&mut store, 7),
        text: store.text(&place(7)).unwrap(),
    };
    assert!(folder.holds(&sealed.wrapped_key));

    let record = keys
        .destroy(&mut store, &place(7), "emily", &server, now)
        .unwrap();
    record.verify(&server.verifying_key()).unwrap();
    assert!(!folder.holds(&sealed.wrapped_key));
    assert!(folder.holds(&sealed.text), "the entry itself stays");
    let destroyed = Found::Destroyed(record.clone());
    assert_eq!(store.find(&place(7)).unwrap(), destroyed);

    // A device that pushes the entry again does not undo it.
    let again = keys.seal(&place(7), b"note number 7", now).unwrap();
    store.save(&place(7), &again).unwrap();
    assert_eq!(store.find(&place(7)).unwrap(), destroyed);
    assert!(!folder.holds(&again.wrapped_key));

    for n in (0..ids.len()).filter(|n| *n != 7) {
        let sealed = Sealed {
            wrapped_key: wrapped_key(&mut store, n),
            text: store.text(&place(n)).unwrap(),
        };
        let text = keys.open(&place(n), &sealed, now).unwrap();
        assert_eq!(text.expose(), format!("note number {n}").as_bytes());
    }
}
