//! Data keys, what wraps them, and entries sealed with them.

use crate::cache::Cache;
use crate::Error;
use crag_crypto::aead::Key;
use crag_crypto::{Domain, Secret};
use std::time::{Duration, Instant, SystemTime};
use zeroize::Zeroizing;

/// What an entry's text is bound to.
const ENTRY: Domain = Domain::new("crag-keys/entry/v1");
/// What a wrapped data key is bound to.
const DATA_KEY: Domain = Domain::new("crag-keys/data-key/v1");

/// Where a sealed entry belongs. Its text and its data key are both bound to
/// it, so neither opens in the place of another.
///
/// None of it is secret. The KMS is told all of it, and AWS writes it into the
/// customer's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place<'a> {
    /// The core's id, never its name: a name is given to another core after
    /// this one was deleted.
    pub core: &'a str,
    /// The entry's id, as text.
    pub entry: &'a str,
    /// Who sealed what the server got, by the text of their
    /// [`PublicKey`](crag_crypto::PublicKey). Members push each other's
    /// entries, each under a seal of their own, so the server can have one
    /// entry several times. Each time has a data key of its own.
    pub sealer: &'a str,
    /// Which of the customer's keys the entry is under. The server counts
    /// them: 1 for the first, and one more whenever the customer names another
    /// key. A key that its KMS rotates is still the same key.
    pub version: u32,
}

impl Place<'_> {
    /// Calls `f` with the parts that are bound.
    pub(crate) fn parts<T>(&self, f: impl FnOnce(&[&[u8]]) -> T) -> T {
        f(&[
            self.core.as_bytes(),
            self.entry.as_bytes(),
            self.sealer.as_bytes(),
            &self.version.to_be_bytes(),
        ])
    }

    /// The bytes a [`KeyEncryptionKey`] binds a wrapped data key to.
    pub fn aad(&self) -> Vec<u8> {
        self.parts(|parts| DATA_KEY.over(parts).to_bytes())
    }
}

/// The key of one entry: 32 random bytes, wiped when dropped. It cannot be
/// printed, copied or compared.
///
/// ```compile_fail,E0277
/// println!("{:?}", crag_keys::DataKey::from_bytes(&[0; 32]));
/// ```
// On the heap, so that moving it does not leave a copy behind.
pub struct DataKey(Box<Zeroizing<[u8; 32]>>);

impl DataKey {
    pub(crate) fn generate() -> Result<DataKey, Error> {
        let bytes = crag_crypto::random::<32>()?;
        Ok(DataKey::from_bytes(bytes.expose()).expect("it is 32 bytes"))
    }

    /// For a [`KeyEncryptionKey`] that has unwrapped one. `None` unless there
    /// are 32 bytes.
    pub fn from_bytes(bytes: &[u8]) -> Option<DataKey> {
        let mut key = Box::new(Zeroizing::new([0; 32]));
        if bytes.len() != key.len() {
            return None;
        }
        key.copy_from_slice(bytes);
        Some(DataKey(key))
    }

    /// For a [`KeyEncryptionKey`] that wraps it.
    pub fn expose(&self) -> &[u8; 32] {
        &self.0
    }

    fn seal(&self, place: &Place<'_>, text: &[u8]) -> Result<Vec<u8>, Error> {
        let key = Key::new(self.expose());
        Ok(place.parts(|parts| key.seal(ENTRY, parts, text))?)
    }

    fn open(&self, place: &Place<'_>, sealed: &[u8]) -> Result<Secret<Vec<u8>>, Error> {
        let key = Key::new(self.expose());
        Ok(place.parts(|parts| key.open(ENTRY, parts, sealed))?)
    }
}

/// A key that wraps data keys and that this server never holds.
///
/// For a kind of key this crate does not have, such as one in an HSM behind
/// PKCS#11, implement this. Two rules:
///
/// - A data key wrapped for one place must not unwrap for another. Give
///   [`Place::aad`] to an authenticated cipher. If the key has none, wrap a
///   hash of it together with the data key, and compare it afterwards.
/// - When the owner has taken the key away, say [`Error::Refused`].
pub trait KeyEncryptionKey: Send + Sync {
    /// The kind of key, such as `aws-kms`.
    fn provider(&self) -> &'static str;

    /// The key's name at the provider.
    fn key_id(&self) -> &str;

    /// The data key in the form it is stored in, at most a few hundred bytes.
    fn wrap(&self, key: &DataKey, place: &Place<'_>, now: SystemTime) -> Result<Vec<u8>, Error>;

    fn unwrap(&self, wrapped: &[u8], place: &Place<'_>, now: SystemTime) -> Result<DataKey, Error>;
}

/// A sealed entry and its wrapped data key. Store them apart: to destroy the
/// entry is to delete the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub wrapped_key: Vec<u8>,
    /// The sealed text: 28 bytes more than what was sealed.
    pub text: Vec<u8>,
}

/// Seals and opens the entries that are under one key of a customer. Threads
/// can share it.
pub struct EntryKeys {
    pub(crate) kek: Box<dyn KeyEncryptionKey>,
    pub(crate) cache: Cache,
}

impl EntryKeys {
    /// Data keys that the customer's key unwrapped stay in memory for `keep`,
    /// counted from when they were asked for, and are then asked for again.
    ///
    /// That is how long entries can still be opened after the customer's KMS
    /// began to refuse, so choose it as you would promise it: a minute, not a
    /// day. Zero keeps nothing.
    pub fn new(kek: impl KeyEncryptionKey + 'static, keep: Duration) -> EntryKeys {
        EntryKeys {
            kek: Box::new(kek),
            cache: Cache::new(keep),
        }
    }

    /// Seals `text` with a new data key, and has that wrapped: one request to
    /// the provider.
    pub fn seal(&self, place: &Place<'_>, text: &[u8], now: SystemTime) -> Result<Sealed, Error> {
        let key = DataKey::generate()?;
        Ok(Sealed {
            wrapped_key: self.kek.wrap(&key, place, now)?,
            text: key.seal(place, text)?,
        })
    }

    /// The text of an entry: one request to the provider, unless its data key
    /// is still in memory.
    pub fn open(
        &self,
        place: &Place<'_>,
        sealed: &Sealed,
        now: SystemTime,
    ) -> Result<Secret<Vec<u8>>, Error> {
        self.open_at(place, sealed, now, Instant::now())
    }

    /// `asked` measures how long a data key is kept, whatever happens to the
    /// clock.
    fn open_at(
        &self,
        place: &Place<'_>,
        sealed: &Sealed,
        now: SystemTime,
        asked: Instant,
    ) -> Result<Secret<Vec<u8>>, Error> {
        let id = Cache::id(place, &sealed.wrapped_key);
        if let Some(key) = self.cache.get(&id, asked) {
            return key.open(place, &sealed.text);
        }
        let key = self.kek.unwrap(&sealed.wrapped_key, place, now)?;
        let text = key.open(place, &sealed.text)?;
        self.cache.keep(id, key, asked);
        Ok(text)
    }

    /// Wipes the data keys whose time is over. [`EntryKeys::open`] does so
    /// too; call this from a timer, or a server that nobody asks for anything
    /// keeps the last ones.
    pub fn drop_expired(&self) {
        self.cache.drop_expired(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, Kms, PLACE};

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn an_entry_opens_only_in_its_place_and_unchanged() {
        let keys = EntryKeys::new(Kms::default(), MINUTE);
        let sealed = keys.seal(&PLACE, b"the entry", at(0)).unwrap();
        assert_eq!(sealed.text.len(), 9 + 28);
        let open = |place: &Place<'_>, sealed: &Sealed| {
            let text = keys.open(place, sealed, at(0));
            text.map(|text| text.expose().clone())
        };
        assert_eq!(open(&PLACE, &sealed).unwrap(), b"the entry");

        // Its data key is in memory now, and opens it nowhere else either.
        for place in [
            Place { core: "x", ..PLACE },
            Place {
                entry: "x",
                ..PLACE
            },
            Place {
                sealer: "x",
                ..PLACE
            },
            Place {
                version: 4,
                ..PLACE
            },
        ] {
            assert!(open(&place, &sealed).is_err(), "{place:?}");
        }
        let changed = Sealed {
            text: [&sealed.text[..], b"x"].concat(),
            ..sealed.clone()
        };
        let rejected = Error::Crypto(crag_crypto::Error::Rejected);
        assert_eq!(open(&PLACE, &changed), Err(rejected.clone()));

        // Two entries of one place still have a key each.
        let other = keys.seal(&PLACE, b"the entry", at(0)).unwrap();
        let mixed = Sealed {
            wrapped_key: sealed.wrapped_key.clone(),
            text: other.text,
        };
        assert_eq!(open(&PLACE, &mixed), Err(rejected));
    }

    /// The text alone is bound to its place, whatever the customer's KMS does
    /// with the associated data.
    #[test]
    fn the_text_is_bound_to_its_place_by_itself() {
        let key = DataKey::generate().unwrap();
        let text = key.seal(&PLACE, b"the entry").unwrap();
        assert!(key.open(&PLACE, &text).is_ok());
        let place = Place { core: "x", ..PLACE };
        assert!(key.open(&place, &text).is_err());
    }

    #[test]
    fn a_customer_who_takes_the_key_away_stops_everything_within_the_promised_time() {
        let kms = Kms::default();
        let keys = EntryKeys::new(kms.clone(), MINUTE);
        let sealed = keys.seal(&PLACE, b"the entry", at(0)).unwrap();
        let start = Instant::now();
        let open = |after: Duration| keys.open_at(&PLACE, &sealed, at(0), start + after);
        assert!(open(Duration::ZERO).is_ok());
        kms.revoke();

        // Still in memory, and using it does not make it stay longer.
        assert!(open(MINUTE / 2).is_ok());
        assert!(open(MINUTE - Duration::from_millis(1)).is_ok());
        let error = open(MINUTE).err().unwrap();
        assert_eq!(
            error.to_string(),
            "the owner of test-kms k1 does not let this server use it: access was removed"
        );
        let sealing = keys.seal(&PLACE, b"another", at(0));
        assert!(matches!(sealing, Err(Error::Refused { .. })));
    }

    #[test]
    fn the_provider_is_asked_once_in_that_time_or_always() {
        for (keep, asked) in [(MINUTE, 1), (Duration::ZERO, 3)] {
            let kms = Kms::default();
            let keys = EntryKeys::new(kms.clone(), keep);
            let sealed = keys.seal(&PLACE, b"the entry", at(0)).unwrap();
            for _ in 0..3 {
                keys.open(&PLACE, &sealed, at(0)).unwrap();
            }
            assert_eq!(kms.unwrapped(), asked);
        }
    }

    #[test]
    fn threads_can_share_the_keys() {
        fn shared<T: Send + Sync>(_: &T) {}
        shared(&EntryKeys::new(Kms::default(), MINUTE));
    }
}
