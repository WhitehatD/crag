//! What the owner of crag signs a release with: `ssh-keygen -Y sign`, in the
//! format OpenSSH calls SSHSIG (`PROTOCOL.sshsig`).
//!
//! It is on every computer, keeps a key under a passphrase, and also signs with a
//! key that no file holds: one in a security key or in Windows Hello. Such a
//! signature counts only when the device saw who it was, by a PIN, a finger or a
//! face, not merely that somebody touched it.
//!
//! ```sh
//! ssh-keygen -Y sign -n update@crag.sh -O hashalg=sha256 -f <key> update.json
//! ```

use crag_crypto::encoding::unbase64;
use crag_crypto::{ed25519, p256, sha256, Message};

/// What such a signature is for. One made for something else never counts here.
pub const NAMESPACE: &str = "update@crag.sh";

const BEGIN: &str = "-----BEGIN SSH SIGNATURE-----";
const END: &str = "-----END SSH SIGNATURE-----";
const MAGIC: &[u8] = b"SSHSIG";

/// Somebody was at the device, and it knew who ("Authenticator Data", WebAuthn).
const SEEN: u8 = 0x01 | 0x04;

/// A public key, in the bytes SSH has for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key(Vec<u8>);

impl Key {
    /// Reads the line of a `.pub` file. None for a comment, and for a key of a kind
    /// that is not known here.
    pub fn parse(text: &str) -> Option<Key> {
        let line = text.lines().find(|l| !l.trim().is_empty())?;
        let mut words = line.split_ascii_whitespace();
        let (kind, body) = (words.next()?, unbase64(words.next()?).ok()?);
        let key = Key(body);
        (key.read()?.0 == kind.as_bytes()).then_some(key)
    }

    /// The name of its kind, and the key.
    fn read(&self) -> Option<(&[u8], Kind<'_>)> {
        let mut r = Reader(&self.0);
        let name = r.string()?;
        let kind = match name {
            b"ssh-ed25519" => Kind::Ed25519(ed25519_key(r.string()?)?),
            b"sk-ssh-ed25519@openssh.com" => {
                let key = ed25519_key(r.string()?)?;
                Kind::DeviceEd25519(key, r.string()?)
            }
            b"sk-ecdsa-sha2-nistp256@openssh.com" => {
                (r.string()? == b"nistp256").then_some(())?;
                let key = p256::VerifyingKey::from_sec1(r.string()?).ok()?;
                Kind::DeviceP256(key, r.string()?)
            }
            _ => return None,
        };
        r.is_empty().then_some((name, kind))
    }
}

fn ed25519_key(bytes: &[u8]) -> Option<ed25519::VerifyingKey> {
    ed25519::VerifyingKey::from_bytes(bytes.try_into().ok()?).ok()
}

/// A key, and for one in a device what the device was told the key is for.
enum Kind<'a> {
    Ed25519(ed25519::VerifyingKey),
    DeviceEd25519(ed25519::VerifyingKey, &'a [u8]),
    DeviceP256(p256::VerifyingKey, &'a [u8]),
}

/// One signature, whoever made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    key: Vec<u8>,
    signature: Vec<u8>,
}

/// Every signature in a file of them. What is not one is passed over: it opens
/// nothing.
pub fn read(file: &[u8]) -> Vec<Signature> {
    let text = String::from_utf8_lossy(file);
    let mut found = Vec::new();
    let mut rest: &str = &text;
    while let Some((_, after)) = rest.split_once(BEGIN) {
        let Some((body, after)) = after.split_once(END) else {
            break;
        };
        let body: String = body.split_ascii_whitespace().collect();
        found.extend(unbase64(&body).ok().and_then(|b| Signature::parse(&b)));
        rest = after;
        // Three locks: whoever writes more wants something else.
        if found.len() == 8 {
            break;
        }
    }
    found
}

impl Signature {
    fn parse(blob: &[u8]) -> Option<Signature> {
        let mut r = Reader(blob.strip_prefix(MAGIC)?);
        (r.number()? == 1).then_some(())?;
        let key = r.string()?.to_vec();
        let is_for_this = r.string()? == NAMESPACE.as_bytes();
        let _reserved = r.string()?;
        // ssh-keygen takes SHA-512 unless it is told otherwise.
        let is_sha256 = r.string()? == b"sha256";
        let signature = r.string()?.to_vec();
        (is_for_this && is_sha256 && r.is_empty()).then_some(Signature { key, signature })
    }

    /// Whether `key` made it for `text`.
    pub fn is_by(&self, key: &Key, text: &[u8]) -> bool {
        self.key == key.0 && self.holds(key, text).is_some()
    }

    fn holds(&self, key: &Key, text: &[u8]) -> Option<()> {
        let mut signed = MAGIC.to_vec();
        for part in [NAMESPACE.as_bytes(), b"", b"sha256"] {
            put(&mut signed, part);
        }
        put(&mut signed, &sha256(Message::external(text)));
        let (name, kind) = key.read()?;
        let mut r = Reader(&self.signature);
        (r.string()? == name).then_some(())?;
        let signature = r.string()?;
        match kind {
            Kind::Ed25519(key) => {
                key.verify(Message::external(&signed), signature).ok()?;
            }
            Kind::DeviceEd25519(key, app) => {
                let signed = r.of_device(app, &signed)?;
                key.verify(Message::external(&signed), signature).ok()?;
            }
            Kind::DeviceP256(key, app) => {
                let signed = r.of_device(app, &signed)?;
                let mut numbers = Reader(signature);
                let (one, two) = (numbers.scalar()?, numbers.scalar()?);
                numbers.is_empty().then_some(())?;
                let signature = [one, two].concat();
                key.verify_fixed(Message::external(&signed), &signature)
                    .ok()?;
            }
        }
        r.is_empty().then_some(())
    }
}

/// Adds `part` with its length before it, as SSH writes one.
fn put(to: &mut Vec<u8>, part: &[u8]) {
    to.extend((part.len() as u32).to_be_bytes());
    to.extend(part);
}

/// Reads what SSH wrote (RFC 4251, section 5).
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn number(&mut self) -> Option<u32> {
        let (n, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*n))
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let length = usize::try_from(self.number()?).ok()?;
        let found = self.0.get(..length)?;
        self.0 = &self.0[length..];
        Some(found)
    }

    /// A positive number of at most 32 bytes, in 32 bytes.
    fn scalar(&mut self) -> Option<[u8; 32]> {
        let written = self.string()?;
        let digits = match written {
            [0, rest @ ..] if rest.first().is_some_and(|b| *b >= 0x80) => rest,
            [first, ..] if (1..0x80).contains(first) => written,
            _ => return None,
        };
        let mut all = [0; 32];
        all[32usize.checked_sub(digits.len())?..].copy_from_slice(digits);
        Some(all)
    }

    /// What a device signs in the place of `signed` (`PROTOCOL.u2f`): what the key is for,
    /// what the device saw, how often it has signed, and a hash. None when it did not see
    /// who was there.
    fn of_device(&mut self, app: &[u8], signed: &[u8]) -> Option<Vec<u8>> {
        let (flags, rest) = self.0.split_first()?;
        self.0 = rest;
        let counter = self.number()?;
        (flags & SEEN == SEEN).then(|| {
            let mut all = sha256(Message::external(app)).to_vec();
            all.push(*flags);
            all.extend(counter.to_be_bytes());
            all.extend(sha256(Message::external(signed)));
            all
        })
    }
}
