//! Sealing a core's entries before they leave the machine.
//!
//! A shared core has numbered keys, each 32 bytes, made on the owner's
//! machine and never sent to the server as such. Key 0 is made when the core
//! is shared; removing a member makes the next ([`Keyring`]). Each key yields
//! two: one encrypts entries (ChaCha20-Poly1305, a fresh random nonce per
//! entry, the core's name and the key's number bound in so an entry cannot be
//! replayed into another core), the other names entries (HMAC-SHA256 of their
//! text, always with key 0). The name is the same on every machine for the
//! same entry, so the server keeps one copy when two machines push it, and
//! learns nothing from it without the key.
//!
//! A new key reaches each member who stays sealed with that member's own
//! secret ([`wrap`]), which only the member and the owner hold. A removed
//! member keeps the keys they had and what they already pulled; they never
//! get a key made after their removal, so nothing written after it opens for
//! them, even with every byte the server holds. They can still tell whether
//! two entries are equal by name, which says nothing of what is in them.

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

    /// `text` sealed and bound to `aad`: the nonce, then the ciphertext and tag.
    pub fn seal(&self, aad: &str, text: &str) -> Result<Vec<u8>> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|e| anyhow!("no randomness for a nonce: {e}"))?;
        let key =
            LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &self.seal).expect("32-byte key"));
        let mut buf = text.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad.as_bytes()),
            &mut buf,
        )
        .map_err(|_| anyhow!("sealing an entry failed"))?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&buf);
        Ok(out)
    }

    /// The text sealed and bound to `aad`, or an error when it was sealed
    /// with another key, bound to something else, or changed on the way.
    pub fn open(&self, aad: &str, sealed: &[u8]) -> Result<String> {
        if sealed.len() < NONCE_LEN + 16 {
            bail!("a sealed entry is too short");
        }
        let (n, body) = sealed.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(n).map_err(|_| anyhow!("bad nonce"))?;
        let key =
            LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &self.seal).expect("32-byte key"));
        let mut buf = body.to_vec();
        let plain = key
            .open_in_place(nonce, Aad::from(aad.as_bytes()), &mut buf)
            .map_err(|_| {
                anyhow!("an entry did not open: another key, another core, or changed on the way")
            })?;
        Ok(String::from_utf8(plain.to_vec())?)
    }
}

/// Every key a core has had, numbered from 0, as one machine holds them.
///
/// Key 0 is made when the core is shared; each removal of a member makes the
/// next. Entries are sealed with the newest key and carry its number in their
/// first four bytes, so a machine opens each with the key that sealed it. An
/// entry's name is always made with key 0, so the same entry has the same
/// name whichever key sealed it.
#[derive(Clone)]
pub struct Keyring {
    core: String,
    first: CoreKey,
    keys: std::collections::BTreeMap<u32, CoreKey>,
}

/// What an entry sealed for key `epoch` of `core` is bound to.
fn entry_aad(core: &str, epoch: u32) -> String {
    format!("{core}\0{epoch}")
}

/// What a key handed to member `label` is bound to.
fn envelope_aad(core: &str, label: &str, epoch: u32) -> String {
    format!("{core}\0{label}\0{epoch}")
}

impl Keyring {
    pub fn new(core: &str, secrets: &std::collections::BTreeMap<u32, [u8; 32]>) -> Result<Self> {
        let first = secrets
            .get(&0)
            .map(CoreKey::from_secret)
            .ok_or_else(|| anyhow!("this machine lacks the first key of {core}"))?;
        Ok(Keyring {
            core: core.to_string(),
            first,
            keys: secrets
                .iter()
                .map(|(e, s)| (*e, CoreKey::from_secret(s)))
                .collect(),
        })
    }

    /// The newest key's number: what new entries are sealed with.
    pub fn current(&self) -> u32 {
        self.keys.keys().next_back().copied().unwrap_or(0)
    }

    pub fn entry_id(&self, text: &str) -> String {
        self.first.entry_id(text)
    }

    /// `text` sealed with the newest key: its number, the nonce, the
    /// ciphertext and tag.
    pub fn seal(&self, text: &str) -> Result<Vec<u8>> {
        let epoch = self.current();
        let key = &self.keys[&epoch];
        let mut out = epoch.to_be_bytes().to_vec();
        out.extend(key.seal(&entry_aad(&self.core, epoch), text)?);
        Ok(out)
    }

    pub fn open(&self, sealed: &[u8]) -> Result<String> {
        let epoch = epoch_of(sealed).ok_or_else(|| anyhow!("a sealed entry is too short"))?;
        let key = self.keys.get(&epoch).ok_or_else(|| {
            anyhow!(
                "an entry of {} is sealed with key {epoch}, which this machine was never \
                 given: it may have been removed from the core",
                self.core
            )
        })?;
        key.open(&entry_aad(&self.core, epoch), &sealed[4..])
    }
}

/// The number of the key an entry was sealed with: its first four bytes.
pub fn epoch_of(sealed: &[u8]) -> Option<u32> {
    sealed
        .get(..4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Key `epoch` of `core`, sealed for member `label` with that member's own
/// secret: what the owner leaves on the server for each member who stays.
pub fn wrap(
    member: &[u8; 32],
    core: &str,
    label: &str,
    epoch: u32,
    key: &[u8; 32],
) -> Result<Vec<u8>> {
    CoreKey::from_secret(member).seal(
        &envelope_aad(core, label, epoch),
        &crate::identity::author::hex(key),
    )
}

/// The key [`wrap`] sealed, opened with the member's own secret.
pub fn unwrap(
    member: &[u8; 32],
    core: &str,
    label: &str,
    epoch: u32,
    sealed: &[u8],
) -> Result<[u8; 32]> {
    let hex = CoreKey::from_secret(member).open(&envelope_aad(core, label, epoch), sealed)?;
    secret_from_hex(&hex)
}

/// A 32-byte secret written as 64 hex characters.
pub fn secret_from_hex(hex: &str) -> Result<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        bail!("a core key is 64 hex characters");
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
            .map_err(|_| anyhow!("a core key is hex"))?;
    }
    Ok(out)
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
    fn a_keyring_seals_with_its_newest_key_and_opens_every_older_one() {
        let mut secrets = std::collections::BTreeMap::new();
        secrets.insert(0, [1u8; 32]);
        let old = Keyring::new("a/x", &secrets).unwrap();
        let before = old.seal("before").unwrap();
        secrets.insert(1, [2u8; 32]);
        let new = Keyring::new("a/x", &secrets).unwrap();
        let after = new.seal("after").unwrap();
        assert_eq!((epoch_of(&before), epoch_of(&after)), (Some(0), Some(1)));
        assert_eq!(new.open(&before).unwrap(), "before");
        assert_eq!(new.open(&after).unwrap(), "after");
        assert!(
            old.open(&after).is_err(),
            "a machine without key 1 cannot read past it"
        );
        assert_eq!(
            old.entry_id("t"),
            new.entry_id("t"),
            "names stay with key 0"
        );
        let other = Keyring::new("a/y", &secrets).unwrap();
        assert!(other.open(&after).is_err(), "bound to its core");
    }

    #[test]
    fn a_wrapped_key_opens_only_for_its_member() {
        let (alice, bob) = ([3u8; 32], [4u8; 32]);
        let w = wrap(&alice, "a/x", "alice", 2, &[9u8; 32]).unwrap();
        assert_eq!(unwrap(&alice, "a/x", "alice", 2, &w).unwrap(), [9u8; 32]);
        assert!(unwrap(&bob, "a/x", "alice", 2, &w).is_err());
        assert!(unwrap(&alice, "a/x", "bob", 2, &w).is_err());
        assert!(unwrap(&alice, "a/x", "alice", 3, &w).is_err());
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
