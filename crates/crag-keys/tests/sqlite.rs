//! Destroying keys in a real database. What was destroyed has to be gone from
//! the files and not only from the table, and has to stay gone.

mod store;

use crag_crypto::ed25519::SigningKey;
use crag_keys::{DekStore, EntryKeys, Error, Found, LocalKek, Place, Sealed};
use rusqlite::Connection;
use std::time::{Duration, SystemTime};
use store::{Folder, Store};

const ENTRY: Place<'static> = Place {
    core: "acme/notes",
    entry: "9f2c41d7",
    sealer: "emily",
    version: 1,
};
/// The same entry, pulled and pushed again by somebody else.
const AGAIN: Place<'static> = Place {
    sealer: "josh",
    ..ENTRY
};

struct Server {
    // Closed before its folder goes.
    store: Store,
    keys: EntryKeys,
    key: SigningKey,
    folder: Folder,
}

impl Server {
    fn new(name: &str) -> Server {
        let folder = Folder::new(name);
        let kek = LocalKek::open_or_create(&folder.file("kek")).unwrap();
        Server {
            store: Store::open(&folder.file("serve.db")).unwrap(),
            keys: EntryKeys::new(kek, Duration::from_secs(60)),
            key: SigningKey::generate().unwrap(),
            folder,
        }
    }

    /// Whether the server took it, and the key it was sealed with.
    fn push(&mut self, place: &Place<'_>, text: &str) -> (bool, Vec<u8>) {
        let now = SystemTime::now();
        let sealed = self.keys.seal(place, text.as_bytes(), now).unwrap();
        let taken = self.store.save(place, &sealed).unwrap();
        (taken, sealed.wrapped_key)
    }

    fn pull(&mut self, place: &Place<'_>) -> Option<Vec<u8>> {
        let Found::Key(wrapped_key) = self.store.find(place).unwrap() else {
            return None;
        };
        let text = self.store.text(place).unwrap()?;
        let sealed = Sealed { wrapped_key, text };
        let text = self.keys.open(place, &sealed, SystemTime::now()).unwrap();
        Some(text.expose().clone())
    }

    fn destroy(&mut self, place: &Place<'_>) -> Result<crag_keys::Sanitised, Error> {
        let now = SystemTime::now();
        self.keys
            .destroy(&mut self.store, place, "emily", &self.key, now)
    }
}

#[test]
fn a_destroyed_key_is_gone_from_the_file() {
    let mut server = Server::new("keys-gone");
    let ids: Vec<String> = (0..50).map(|n| format!("entry-{n}")).collect();
    let place = |n: usize| Place {
        entry: &ids[n],
        ..ENTRY
    };
    let texts: Vec<String> = (0..50).map(|n| format!("note number {n}")).collect();
    let mut wrapped = vec![];
    for (n, text) in texts.iter().enumerate() {
        let (taken, key) = server.push(&place(n), text);
        assert!(taken && server.folder.holds(&key));
        wrapped.push(key);
    }
    let sealed = server.store.text(&place(7)).unwrap().unwrap();

    let record = server.destroy(&place(7)).unwrap();
    record.verify(&server.key.verifying_key()).unwrap();
    assert!(!server.folder.holds(&wrapped[7]));
    assert!(server.folder.holds(&sealed), "the entry itself stays");
    let destroyed = Found::Destroyed(record);
    assert_eq!(server.store.find(&place(7)).unwrap(), destroyed);

    for n in (0..50).filter(|n| *n != 7) {
        assert_eq!(server.pull(&place(n)).unwrap(), texts[n].as_bytes());
    }
}

#[test]
fn nobody_brings_a_destroyed_entry_back() {
    let mut server = Server::new("keys-again");
    server.push(&ENTRY, "the entry");
    let record = server.destroy(&ENTRY).unwrap();

    // Josh had pulled it, and his device pushes it under his own seal.
    for place in [AGAIN, ENTRY] {
        let (taken, key) = server.push(&place, "the entry");
        assert!(!taken && !server.folder.holds(&key), "{place:?}");
        assert_eq!(server.pull(&place), None);
    }
    let destroyed = Found::Destroyed(record);
    assert_eq!(server.store.find(&ENTRY).unwrap(), destroyed);
    // In another core it is another entry.
    let elsewhere = Place {
        core: "acme/other",
        ..ENTRY
    };
    assert!(server.push(&elsewhere, "the entry").0);
}

#[test]
fn an_entry_is_destroyed_for_each_of_its_sealers() {
    let mut server = Server::new("keys-sealers");
    let wrapped = [ENTRY, AGAIN].map(|place| server.push(&place, "the entry").1);
    let entry = (ENTRY.core, ENTRY.entry);
    let destroy = |server: &mut Server| {
        let Server {
            store, keys, key, ..
        } = server;
        let now = SystemTime::now();
        store.destroy_keys(keys, entry, "emily", key, now).unwrap()
    };
    let records = destroy(&mut server);
    let sealers: Vec<_> = records.iter().map(|r| r.sealer.as_str()).collect();
    assert_eq!(sealers, ["emily", "josh"]);
    assert!(wrapped.iter().all(|key| !server.folder.holds(key)));
    assert_eq!(destroy(&mut server), records);
}

/// SQLite does not empty its log inside a transaction, so the key would still
/// be there when the record says that it is not.
#[test]
fn nothing_is_destroyed_while_a_transaction_is_open() {
    let mut server = Server::new("keys-inside");
    server.push(&ENTRY, "the entry");
    server.store.0.execute_batch("BEGIN IMMEDIATE").unwrap();
    let error = server.destroy(&ENTRY).unwrap_err();
    assert!(matches!(error, Error::Store(_)), "{error}");
    server.store.0.execute_batch("COMMIT").unwrap();
    assert_eq!(server.pull(&ENTRY).unwrap(), b"the entry");
    server.destroy(&ENTRY).unwrap();
}

#[test]
fn what_a_stopped_server_left_is_overwritten_when_it_starts_again() {
    let mut server = Server::new("keys-stopped");
    let (_, wrapped) = server.push(&ENTRY, "the entry");
    let reader = Connection::open(server.folder.file("serve.db")).unwrap();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM entries")
        .unwrap();
    server.store.0.busy_timeout(Duration::ZERO).unwrap();

    // The record is written. The key is still in the log, so it is not given
    // out, and at this moment the power goes: the files are as they are now.
    let error = server.destroy(&ENTRY).unwrap_err();
    assert!(error.to_string().contains("a reader"), "{error}");
    let after = Folder::new("keys-started");
    for name in ["serve.db", "serve.db-wal"] {
        std::fs::copy(server.folder.file(name), after.file(name)).unwrap();
    }
    assert!(after.holds(&wrapped));

    let mut started = Store::open(&after.file("serve.db")).unwrap();
    assert!(!after.holds(&wrapped));
    let found = started.find(&ENTRY).unwrap();
    assert!(matches!(found, Found::Destroyed(_)));
}
