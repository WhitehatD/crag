//! Key carry-forward: how a new member comes to read what was written before
//! it joined. MLS gives a newcomer the current key and none before it, so
//! whoever starts an epoch seals the keys of all earlier ones under the new
//! epoch's key and sends them with the commit.
//!
//! Nothing here depends on the MLS library, so another implementation of
//! [`crate::GroupKeys`] can share it.

use crate::Error;
use crag_crypto::aead::Key;
use crag_crypto::{hkdf_sha256, Domain, Secret};

const HISTORY: Domain = Domain::new("crag-mls/history/v1");
const FINGERPRINT: Domain = Domain::new("crag-mls/fingerprint/v1");

/// The length of a core key.
pub(crate) const KEY: usize = 32;

/// What the server may know of an epoch's key, to tell two epochs with one
/// number apart. It is derived from the core key, not MLS's epoch authenticator
/// (RFC 9420, section 8.7), because a device keeps the core keys alone.
pub(crate) fn fingerprint(core: &str, epoch: u64, key: &Secret<[u8; KEY]>) -> Vec<u8> {
    let info = [core.as_bytes(), &epoch.to_be_bytes()];
    let print = hkdf_sha256::<32>(key.expose(), b"", FINGERPRINT.over(&info));
    print.expose().to_vec()
}

/// Seals `earlier`, the core keys of epochs 0 to `epoch` - 1 one after
/// another, under the key of `epoch`.
pub(crate) fn seal(
    core: &str,
    epoch: u64,
    key: &Secret<[u8; KEY]>,
    earlier: &[u8],
) -> Result<Vec<u8>, Error> {
    let aad = [core.as_bytes(), &epoch.to_be_bytes()];
    Ok(Key::new(key.expose()).seal(HISTORY, &aad, earlier)?)
}

/// Opens what [`seal`] made for the same core, epoch and key, and checks that
/// it has a key for each earlier epoch.
pub(crate) fn open(
    core: &str,
    epoch: u64,
    key: &Secret<[u8; KEY]>,
    sealed: &[u8],
) -> Result<Secret<Vec<u8>>, Error> {
    let aad = [core.as_bytes(), &epoch.to_be_bytes()];
    let earlier = Key::new(key.expose())
        .open(HISTORY, &aad, sealed)
        .map_err(|_| Error::History)?;
    match epoch.checked_mul(KEY as u64) == Some(earlier.expose().len() as u64) {
        true => Ok(earlier),
        false => Err(Error::History),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_opens_only_for_its_core_epoch_and_key() {
        let key = |byte| Secret::new([byte; KEY]);
        let earlier = [[1; KEY], [2; KEY]].concat();
        let sealed = seal("acme/notes", 2, &key(3), &earlier).unwrap();
        // A nonce, the keys, a tag.
        assert_eq!(sealed.len(), 12 + 2 * KEY + 16);

        let open = |core, epoch, key, sealed: &[u8]| {
            open(core, epoch, &key, sealed).map(|keys| keys.expose().clone())
        };
        assert_eq!(open("acme/notes", 2, key(3), &sealed).unwrap(), earlier);
        for wrong in [
            open("acme/other", 2, key(3), &sealed),
            open("acme/notes", 3, key(3), &sealed),
            open("acme/notes", 2, key(4), &sealed),
            open("acme/notes", 2, key(3), &sealed[1..]),
            open("acme/notes", 2, key(3), b""),
        ] {
            assert!(matches!(wrong, Err(Error::History)));
        }
    }

    #[test]
    fn a_fingerprint_is_of_one_core_epoch_and_key() {
        let of = |core, epoch, byte| fingerprint(core, epoch, &Secret::new([byte; KEY]));
        let one = of("acme/notes", 2, 3);
        assert_eq!(one, of("acme/notes", 2, 3));
        assert_eq!(one.len(), 32);
        for other in [
            of("acme/other", 2, 3),
            of("acme/notes", 3, 3),
            of("acme/notes", 2, 4),
        ] {
            assert_ne!(one, other);
        }
    }

    #[test]
    fn a_key_for_each_earlier_epoch_or_nothing() {
        let key = Secret::new([3; KEY]);
        let two = 2 * KEY;
        for (epoch, len) in [
            (2, 0),
            (2, KEY),
            (2, two - 1),
            (2, two + KEY),
            (u64::MAX, two),
        ] {
            let sealed = seal("acme/notes", epoch, &key, &vec![1; len]).unwrap();
            let opened = open("acme/notes", epoch, &key, &sealed);
            assert!(matches!(opened, Err(Error::History)));
        }
    }
}
