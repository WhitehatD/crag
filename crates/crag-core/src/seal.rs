//! Sealing a core's entries before they leave the machine.
//!
//! A core shared through a server has one 32-byte key, made on the machine
//! that shares it and passed to other machines and teammates inside the
//! invite, never to the server. From it two keys are derived: one encrypts
//! each entry (ChaCha20-Poly1305, a fresh random nonce per entry, the core's
//! name bound in so an entry cannot be replayed into another core), the other
//! names each entry (HMAC-SHA256 of its text). The name is the same on every
//! machine for the same entry, so the server keeps one copy when two machines
//! push it, and learns nothing from it without the key.

use anyhow::{anyhow, bail, Result};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::hkdf;
use ring::hmac;

/// A core's key as kept on a machine.
#[derive(Clone)]
pub struct CoreKey {
    seal: [u8; 32],
    name: [u8; 32],
}

struct Len32;
impl hkdf::KeyType for Len32 {
    fn len(&self) -> usize {
        32
    }
}

impl CoreKey {
    /// A new random key for a core about to be shared.
    pub fn generate() -> Result<[u8; 32]> {
        let mut k = [0u8; 32];
        getrandom::fill(&mut k).map_err(|e| anyhow!("no randomness for a core key: {e}"))?;
        Ok(k)
    }

    pub fn from_secret(secret: &[u8; 32]) -> Self {
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"crag core v1").extract(secret);
        let derive = |info: &[u8]| {
            let mut out = [0u8; 32];
            prk.expand(&[info], Len32)
                .and_then(|okm| okm.fill(&mut out))
                .expect("32 bytes is a valid HKDF-SHA256 length");
            out
        };
        CoreKey {
            seal: derive(b"seal"),
            name: derive(b"name"),
        }
    }

    /// The name an entry's text goes by on the server: 32 hex characters.
    pub fn entry_id(&self, text: &str) -> String {
        let tag = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, &self.name),
            text.as_bytes(),
        );
        crate::identity::author::hex(&tag.as_ref()[..16])
    }

    /// `text` sealed for core `core`: the nonce, then the ciphertext and tag.
    pub fn seal(&self, core: &str, text: &str) -> Result<Vec<u8>> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| anyhow!("no randomness for a nonce: {e}"))?;
        let key =
            LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &self.seal).expect("32-byte key"));
        let mut buf = text.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(core.as_bytes()),
            &mut buf,
        )
        .map_err(|_| anyhow!("sealing an entry failed"))?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&buf);
        Ok(out)
    }

    /// The text of an entry sealed for core `core`, or an error when it was
    /// sealed with another key, for another core, or changed on the way.
    pub fn open(&self, core: &str, sealed: &[u8]) -> Result<String> {
        if sealed.len() < NONCE_LEN + 16 {
            bail!("a sealed entry is too short");
        }
        let (n, body) = sealed.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(n).map_err(|_| anyhow!("bad nonce"))?;
        let key =
            LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &self.seal).expect("32-byte key"));
        let mut buf = body.to_vec();
        let plain = key
            .open_in_place(nonce, Aad::from(core.as_bytes()), &mut buf)
            .map_err(|_| {
                anyhow!("an entry did not open: another key, another core, or changed on the way")
            })?;
        Ok(String::from_utf8(plain.to_vec())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_opens_with_its_key_and_core_only() {
        let k = CoreKey::from_secret(&[7u8; 32]);
        let other = CoreKey::from_secret(&[8u8; 32]);
        let sealed = k.seal("acme/x", "{\"entry\":\"note\"}").unwrap();
        assert_eq!(k.open("acme/x", &sealed).unwrap(), "{\"entry\":\"note\"}");
        assert!(k.open("acme/y", &sealed).is_err(), "bound to its core");
        assert!(other.open("acme/x", &sealed).is_err(), "bound to its key");
        let mut changed = sealed.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(
            k.open("acme/x", &changed).is_err(),
            "a changed byte is caught"
        );
        assert_ne!(
            sealed,
            k.seal("acme/x", "{\"entry\":\"note\"}").unwrap(),
            "fresh nonce"
        );
    }

    #[test]
    fn an_entry_has_the_same_name_on_every_machine_and_says_nothing_without_the_key() {
        let a = CoreKey::from_secret(&[7u8; 32]);
        let b = CoreKey::from_secret(&[7u8; 32]);
        let c = CoreKey::from_secret(&[9u8; 32]);
        assert_eq!(a.entry_id("x"), b.entry_id("x"));
        assert_ne!(a.entry_id("x"), a.entry_id("y"));
        assert_ne!(a.entry_id("x"), c.entry_id("x"));
        assert_eq!(a.entry_id("x").len(), 32);
    }
}
