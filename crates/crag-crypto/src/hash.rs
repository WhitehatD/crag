//! SHA-256, HMAC-SHA256 and HKDF-SHA256.

use crate::backend::{digest, hkdf, hmac};
use crate::{ct_eq, Error, Message};
use zeroize::Zeroizing;

fn array(bytes: &[u8]) -> [u8; 32] {
    bytes.try_into().expect("SHA-256 gives 32 bytes")
}

/// The SHA-256 of a message.
pub fn sha256(message: Message<'_>) -> [u8; 32] {
    let mut hash = Sha256::external();
    message.each(|piece| hash.update(piece));
    hash.finish()
}

/// A SHA-256 taken a piece at a time, for a format defined elsewhere: a large
/// file, a Merkle tree node. [`sha256`] is the one to use for crag's own.
#[derive(Clone)]
pub struct Sha256(digest::Context);

impl Sha256 {
    pub fn external() -> Sha256 {
        Sha256(digest::Context::new(&digest::SHA256))
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn finish(self) -> [u8; 32] {
        array(self.0.finish().as_ref())
    }
}

/// The HMAC-SHA256 of a message. Compare one with [`hmac_sha256_verify`],
/// never with `==`.
pub fn hmac_sha256(key: &[u8], message: Message<'_>) -> [u8; 32] {
    let mut mac = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
    message.each(|piece| mac.update(piece));
    array(mac.sign().as_ref())
}

/// Checks a whole HMAC-SHA256 tag in constant time. A shortened tag is
/// rejected.
pub fn hmac_sha256_verify(key: &[u8], message: Message<'_>, tag: &[u8]) -> Result<(), Error> {
    if ct_eq(&hmac_sha256(key, message), tag) {
        Ok(())
    } else {
        Err(Error::Rejected)
    }
}

/// `N` bytes of key derived from `secret` with HKDF-SHA256 (RFC 5869), for
/// the purpose `info` names.
///
/// `secret` must already be hard to guess: a random key, a shared secret, a
/// KMS data key. A password is not; HKDF does not slow a guesser down. `N`
/// is at most 8,160, which is checked when the call is compiled.
pub fn hkdf_sha256<const N: usize>(
    secret: &[u8],
    salt: &[u8],
    info: Message<'_>,
) -> Zeroizing<[u8; N]> {
    const { assert!(N > 0 && N <= 255 * 32, "HKDF-SHA256 gives 1 to 8,160 bytes") };

    struct Len(usize);
    impl hkdf::KeyType for Len {
        fn len(&self) -> usize {
            self.0
        }
    }

    let mut out = Zeroizing::new([0u8; N]);
    hkdf::Salt::new(hkdf::HKDF_SHA256, salt)
        .extract(secret)
        .expand(&[&info.to_bytes()], Len(N))
        .and_then(|okm| okm.fill(out.as_mut_slice()))
        .expect("the length is checked at compile time");
    out
}
