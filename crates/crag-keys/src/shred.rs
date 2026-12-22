//! Destroying the data key of one entry, and the record of it.

use crate::cache::Cache;
use crate::{EntryKeys, Error, Place};
use crag_crypto::ed25519::{SigningKey, VerifyingKey};
use crag_crypto::encoding::{bytes, hex};
use crag_crypto::{sha256, Domain, Message};
use serde::{Deserialize, Serialize};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const SANITISED: Domain = Domain::new("crag-keys/sanitised/v1");

/// The signed record that an entry's data key was destroyed: which one, when,
/// and who asked for it.
///
/// It says that the wrapped key was deleted from the server's store, and that
/// the process that did it keeps no unwrapped one and does not begin to keep
/// one again. A request for the entry that was being answered at that moment
/// still gets its text, and its own copy of the key is wiped when it ends.
///
/// The sealed text may still exist. Nobody can open it without another copy of
/// the key, and the record cannot say whether there is one, in a backup for
/// example.
///
/// This is destruction of a key, which NIST SP 800-88 Rev. 2 (section 3.2)
/// calls cryptographic erase, a way to sanitise storage. It is not by itself
/// erasure of personal data under Article 17 of the GDPR: see the README.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sanitised {
    pub core: String,
    pub entry: String,
    /// Whose seal the key was for. The keys of other sealers of the entry have
    /// records of their own.
    pub sealer: String,
    pub version: u32,
    /// The kind and name of the key that had wrapped it.
    pub provider: String,
    pub key_id: String,
    /// The SHA-256 of the wrapped key, in hex. Whoever finds a copy of a
    /// wrapped key can tell whether it is this one.
    pub wrapped_key_sha256: String,
    /// Seconds since 1970.
    pub at: u64,
    /// Who asked for it, in the server's words.
    pub by: String,
    /// The server's Ed25519 signature over all of the above. URL-safe base64 in
    /// JSON.
    #[serde(with = "bytes")]
    pub signature: Vec<u8>,
}

impl Sanitised {
    /// Calls `f` with what is signed.
    fn signed<T>(&self, f: impl FnOnce(Message<'_>) -> T) -> T {
        f(SANITISED.over(&[
            self.core.as_bytes(),
            self.entry.as_bytes(),
            self.sealer.as_bytes(),
            &self.version.to_be_bytes(),
            self.provider.as_bytes(),
            self.key_id.as_bytes(),
            self.wrapped_key_sha256.as_bytes(),
            &self.at.to_be_bytes(),
            self.by.as_bytes(),
        ]))
    }

    /// Whether the server with this key signed the record as it is.
    pub fn verify(&self, server: &VerifyingKey) -> Result<(), Error> {
        Ok(self.signed(|message| server.verify(message, &self.signature))?)
    }
}

/// What a [`DekStore`] has in a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// A wrapped data key.
    Key(Vec<u8>),
    /// The record that takes the key's place once it is destroyed.
    Destroyed(Sanitised),
    Nothing,
}

/// Any error of a [`DekStore`].
pub type StoreError = Box<dyn std::error::Error + Send + Sync>;

/// Where a server keeps wrapped data keys ("DEKs"), apart from the entries.
///
/// Saving one is not part of it: the server writes [`Sealed::wrapped_key`]
/// in the transaction that stores [`Sealed::text`]. It must write neither for
/// an entry that was destroyed, **whoever sealed it then and whoever seals it
/// now**. Another member who has the entry pushes it again under their own seal,
/// which is another [`Place`], and would undo it. So remember what is destroyed
/// by [`Place::core`] and [`Place::entry`] alone.
///
/// `tests/store` in this crate has one in SQLite that keeps to all of this.
///
/// [`Sealed::wrapped_key`]: crate::Sealed::wrapped_key
/// [`Sealed::text`]: crate::Sealed::text
pub trait DekStore {
    fn find(&mut self, place: &Place<'_>) -> Result<Found, StoreError>;

    /// Deletes the wrapped key, keeps the record in its place and remembers that
    /// the entry is destroyed, all or nothing, and on disk before it returns.
    /// The key's bytes have to be overwritten and not only unlinked. In SQLite
    /// that is `PRAGMA secure_delete = ON` before, and `PRAGMA
    /// wal_checkpoint(TRUNCATE)` after. SQLite refuses that one while a
    /// transaction is open, so there must be none.
    ///
    /// It can come again with the record that is already there, when the first
    /// time ended in an error: it then finishes what is left to do.
    ///
    /// The server can also stop in the middle, with the record written and the
    /// bytes not yet overwritten. So overwrite them when the store is opened,
    /// before anything is served: the same checkpoint does it.
    fn destroy(&mut self, place: &Place<'_>, record: &Sanitised) -> Result<(), StoreError>;
}

impl EntryKeys {
    /// Destroys the data key in one place for good and returns the signed
    /// record of it, which the store keeps too. The customer's KMS is not
    /// asked. An entry is destroyed when this was done for each of its sealers.
    ///
    /// Have no transaction open on the store: see [`DekStore::destroy`].
    ///
    /// `by` is who asked for it, as the server knows them. A second call gives
    /// the record of the first. After an error, call it again: the key may be
    /// deleted and not yet overwritten. Check a legal hold before: nothing
    /// brings the entry back.
    pub fn destroy(
        &self,
        store: &mut dyn DekStore,
        place: &Place<'_>,
        by: &str,
        server: &SigningKey,
        now: SystemTime,
    ) -> Result<Sanitised, Error> {
        let failed = |e: StoreError| Error::Store(e.to_string());
        let wrapped = match store.find(place).map_err(failed)? {
            Found::Key(wrapped) => wrapped,
            Found::Destroyed(record) => {
                store.destroy(place, &record).map_err(failed)?;
                return Ok(record);
            }
            Found::Nothing => return Err(Error::NoKey),
        };
        let mut record = Sanitised {
            core: place.core.into(),
            entry: place.entry.into(),
            sealer: place.sealer.into(),
            version: place.version,
            provider: self.kek.provider().into(),
            key_id: self.kek.key_id().into(),
            wrapped_key_sha256: hex(&sha256(Message::external(&wrapped))),
            at: now.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs()),
            by: by.into(),
            signature: Vec::new(),
        };
        record.signature = record.signed(|message| server.sign(message)).to_vec();
        // SP 800-88 Rev. 2, section 3.2.3: "the elimination of all unwrapped
        // versions of the key must also be assured". It comes first, so that the
        // record is true from when it is written.
        self.cache
            .forget(Cache::id(place, &wrapped), Instant::now());
        store.destroy(place, &record).map_err(failed)?;
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, Kms, PLACE};
    use crate::{DataKey, KeyEncryptionKey, Sealed};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// One entry's key or record.
    struct One(Found);

    impl DekStore for One {
        fn find(&mut self, _: &Place<'_>) -> Result<Found, StoreError> {
            Ok(self.0.clone())
        }

        fn destroy(&mut self, _: &Place<'_>, record: &Sanitised) -> Result<(), StoreError> {
            self.0 = Found::Destroyed(record.clone());
            Ok(())
        }
    }

    /// One that replaces the key but fails to overwrite it, the first time.
    struct Halfway(One, usize);

    impl DekStore for Halfway {
        fn find(&mut self, place: &Place<'_>) -> Result<Found, StoreError> {
            self.0.find(place)
        }

        fn destroy(&mut self, place: &Place<'_>, record: &Sanitised) -> Result<(), StoreError> {
            self.0.destroy(place, record)?;
            self.1 += 1;
            match self.1 {
                1 => Err("a reader is in the way".into()),
                _ => Ok(()),
            }
        }
    }

    fn sealed(kms: &Kms) -> (EntryKeys, Sealed) {
        let keys = EntryKeys::new(kms.clone(), Duration::from_secs(60));
        let sealed = keys.seal(&PLACE, b"the entry", at(0)).unwrap();
        keys.open(&PLACE, &sealed, at(0)).unwrap();
        (keys, sealed)
    }

    #[test]
    fn a_destroyed_key_is_gone_from_the_store_and_from_memory() {
        let kms = Kms::default();
        let (keys, sealed) = sealed(&kms);
        let server = SigningKey::generate().unwrap();
        let mut store = One(Found::Key(sealed.wrapped_key.clone()));
        let record = keys
            .destroy(&mut store, &PLACE, "emily", &server, at(1_800_000_000))
            .unwrap();

        assert_eq!(store.0, Found::Destroyed(record.clone()));
        let expected = Sanitised {
            core: "acme/notes".into(),
            entry: "9f2c41d7".into(),
            sealer: "4f1c".into(),
            version: 3,
            provider: "test-kms".into(),
            key_id: "k1".into(),
            wrapped_key_sha256: hex(&sha256(Message::external(&sealed.wrapped_key))),
            at: 1_800_000_000,
            by: "emily".into(),
            signature: record.signature.clone(),
        };
        assert_eq!(record, expected);
        record.verify(&server.verifying_key()).unwrap();

        // Only a copy of the wrapped key still opens it, and that takes the KMS
        // each time: the unwrapped one is not in memory and does not come back.
        let asked = kms.unwrapped();
        keys.open(&PLACE, &sealed, at(0)).unwrap();
        keys.open(&PLACE, &sealed, at(0)).unwrap();
        assert_eq!(kms.unwrapped(), asked + 2);
        kms.revoke();
        let opened = keys.open(&PLACE, &sealed, at(0));
        assert!(matches!(opened, Err(Error::Refused { .. })));

        // Asked again, it says who did it and when.
        let again = keys.destroy(&mut store, &PLACE, "josh", &server, at(1_900_000_000));
        assert_eq!(again.unwrap(), record);
    }

    type Happens = Box<dyn FnOnce() + Send>;

    /// A key at a provider that is slow: something else happens meanwhile.
    #[derive(Clone, Default)]
    struct Slow {
        kms: Kms,
        meanwhile: Arc<Mutex<Option<Happens>>>,
    }

    impl KeyEncryptionKey for Slow {
        fn provider(&self) -> &'static str {
            self.kms.provider()
        }

        fn key_id(&self) -> &str {
            self.kms.key_id()
        }

        fn wrap(&self, k: &DataKey, p: &Place<'_>, now: SystemTime) -> Result<Vec<u8>, Error> {
            self.kms.wrap(k, p, now)
        }

        fn unwrap(&self, w: &[u8], p: &Place<'_>, now: SystemTime) -> Result<DataKey, Error> {
            let key = self.kms.unwrap(w, p, now);
            if let Some(happens) = self.meanwhile.lock().unwrap().take() {
                happens();
            }
            key
        }
    }

    #[test]
    fn a_key_that_is_destroyed_while_it_is_unwrapped_is_not_kept() {
        let slow = Slow::default();
        let keys = Arc::new(EntryKeys::new(slow.clone(), Duration::from_secs(60)));
        let sealed = keys.seal(&PLACE, b"the entry", at(0)).unwrap();
        let destroyed = Arc::new(Mutex::new(None));
        *slow.meanwhile.lock().unwrap() = Some(Box::new({
            let (keys, destroyed) = (keys.clone(), destroyed.clone());
            let mut store = One(Found::Key(sealed.wrapped_key.clone()));
            move || {
                let server = SigningKey::generate().unwrap();
                let record = keys.destroy(&mut store, &PLACE, "emily", &server, at(0));
                *destroyed.lock().unwrap() = Some(record);
            }
        }));

        // Who asked before it was destroyed gets the text.
        assert!(keys.open(&PLACE, &sealed, at(0)).is_ok());
        assert!(matches!(*destroyed.lock().unwrap(), Some(Ok(_))));
        // The record says that no key is in memory, and there is none.
        slow.kms.revoke();
        let opened = keys.open(&PLACE, &sealed, at(0));
        assert!(matches!(opened, Err(Error::Refused { .. })));
    }

    #[test]
    fn a_key_can_be_destroyed_after_the_customer_left() {
        let kms = Kms::default();
        let (keys, sealed) = sealed(&kms);
        kms.revoke();
        let server = SigningKey::generate().unwrap();
        let mut store = One(Found::Key(sealed.wrapped_key));
        assert!(keys
            .destroy(&mut store, &PLACE, "emily", &server, at(0))
            .is_ok());
    }

    #[test]
    fn a_record_is_given_out_when_all_is_done_and_not_before() {
        let kms = Kms::default();
        let (keys, sealed) = sealed(&kms);
        let server = SigningKey::generate().unwrap();
        let destroy =
            |store: &mut dyn DekStore, by| keys.destroy(store, &PLACE, by, &server, at(0));
        assert_eq!(
            destroy(&mut One(Found::Nothing), "emily"),
            Err(Error::NoKey)
        );

        let mut store = Halfway(One(Found::Key(sealed.wrapped_key.clone())), 0);
        let error = Error::Store("a reader is in the way".into());
        assert_eq!(destroy(&mut store, "emily"), Err(error));
        // It is out of memory already.
        let asked = kms.unwrapped();
        keys.open(&PLACE, &sealed, at(0)).unwrap();
        assert_eq!(kms.unwrapped(), asked + 1);

        let record = destroy(&mut store, "josh").unwrap();
        assert_eq!((store.1, record.by.as_str()), (2, "emily"));
        record.verify(&server.verifying_key()).unwrap();
    }

    #[test]
    fn a_changed_record_does_not_verify() {
        let kms = Kms::default();
        let (keys, sealed) = sealed(&kms);
        let server = SigningKey::generate().unwrap();
        let mut store = One(Found::Key(sealed.wrapped_key));
        let record = keys.destroy(&mut store, &PLACE, "emily", &server, at(5));
        let record = record.unwrap();
        let text = serde_json::to_value(&record).unwrap();
        let read: Sanitised = serde_json::from_value(text.clone()).unwrap();
        assert_eq!(read, record);

        let public = server.verifying_key();
        for (field, value) in text.as_object().unwrap() {
            let mut changed = text.clone();
            changed[field] = match value.as_u64() {
                Some(number) => (number + 1).into(),
                None => format!("{}x", value.as_str().unwrap()).into(),
            };
            let changed = serde_json::from_value::<Sanitised>(changed);
            // A signature that is no base64 is not even read.
            assert_eq!(changed.is_ok(), field != "signature");
            let passes = changed.is_ok_and(|record| record.verify(&public).is_ok());
            assert!(!passes, "{field}");
        }
        let other = SigningKey::generate().unwrap().verifying_key();
        assert!(record.verify(&other).is_err());
    }
}
