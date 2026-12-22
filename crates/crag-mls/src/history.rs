//! Key carry-forward: how a new member comes to read what was written before
//! it joined. MLS gives a newcomer the current key and none before it, so
//! whoever starts an epoch seals the keys of all earlier ones under the new
//! epoch's key and sends them with the commit.
//!
//! Nothing here depends on the MLS library, so another implementation of
//! [`crate::GroupKeys`] can share it.

use crate::{Error, Member, Op};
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
///
/// `op` is what the commit that starts the epoch does. A device past the epoch
/// cannot open the commit any more, but it has the key, and sees by this
/// whether the server tells it the truth about the commit.
pub(crate) fn seal(
    core: &str,
    epoch: u64,
    key: &Secret<[u8; KEY]>,
    op: &Op,
    earlier: &[u8],
) -> Result<Vec<u8>, Error> {
    let cipher = Key::new(key.expose());
    Ok(cipher.seal(HISTORY, &place(core, &epoch.to_be_bytes(), op), earlier)?)
}

/// Opens what [`seal`] made for the same core, epoch, key and change, and
/// checks that it has a key for each earlier epoch.
pub(crate) fn open(
    core: &str,
    epoch: u64,
    key: &Secret<[u8; KEY]>,
    op: &Op,
    sealed: &[u8],
) -> Result<Secret<Vec<u8>>, Error> {
    let earlier = Key::new(key.expose())
        .open(HISTORY, &place(core, &epoch.to_be_bytes(), op), sealed)
        .map_err(|_| Error::History)?;
    match epoch.checked_mul(KEY as u64) == Some(earlier.expose().len() as u64) {
        true => Ok(earlier),
        false => Err(Error::History),
    }
}

/// Where a sealed history belongs.
fn place<'a>(core: &'a str, epoch: &'a [u8; 8], op: &'a Op) -> [&'a [u8]; 5] {
    let does: &[u8] = match op {
        Op::Add(_) => b"add",
        Op::Remove(_) => b"remove",
        Op::Renew(_) => b"renew",
    };
    let Member { name, key } = op.member();
    [
        core.as_bytes(),
        epoch,
        does,
        name.as_bytes(),
        key.as_bytes(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dan(key: u8) -> Member {
        Member {
            name: "dan".into(),
            key: crag_crypto::PublicKey::from_bytes(&[key; 32]).unwrap(),
        }
    }

    #[test]
    fn it_opens_only_for_its_core_epoch_key_and_change() {
        let key = |byte| Secret::new([byte; KEY]);
        let adds = Op::Add(dan(1));
        let earlier = [[1; KEY], [2; KEY]].concat();
        let sealed = seal("acme/notes", 2, &key(3), &adds, &earlier).unwrap();
        // A nonce, the keys, a tag.
        assert_eq!(sealed.len(), 12 + 2 * KEY + 16);

        let open = |core, epoch, key, op: &Op, sealed: &[u8]| {
            open(core, epoch, &key, op, sealed).map(|keys| keys.expose().clone())
        };
        let opened = open("acme/notes", 2, key(3), &adds, &sealed);
        assert_eq!(opened.unwrap(), earlier);
        let dana = Member {
            name: "dana".into(),
            ..dan(1)
        };
        for wrong in [
            open("acme/other", 2, key(3), &adds, &sealed),
            open("acme/notes", 3, key(3), &adds, &sealed),
            open("acme/notes", 2, key(4), &adds, &sealed),
            open("acme/notes", 2, key(3), &Op::Remove(dan(1)), &sealed),
            open("acme/notes", 2, key(3), &Op::Renew(dan(1)), &sealed),
            open("acme/notes", 2, key(3), &Op::Add(dan(2)), &sealed),
            open("acme/notes", 2, key(3), &Op::Add(dana), &sealed),
            open("acme/notes", 2, key(3), &adds, &sealed[1..]),
            open("acme/notes", 2, key(3), &adds, b""),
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
        let op = Op::Remove(dan(1));
        let two = 2 * KEY;
        for (epoch, len) in [
            (2, 0),
            (2, KEY),
            (2, two - 1),
            (2, two + KEY),
            (u64::MAX, two),
        ] {
            let sealed = seal("acme/notes", epoch, &key, &op, &vec![1; len]).unwrap();
            let opened = open("acme/notes", epoch, &key, &op, &sealed);
            assert!(matches!(opened, Err(Error::History)));
        }
    }
}
