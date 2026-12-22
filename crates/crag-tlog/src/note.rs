//! C2SP signed notes: a text and the Ed25519 signatures under it.
//! <https://c2sp.org/signed-note@v1.1.0>

use crate::Error;
use crag_crypto::ed25519::VerifyingKey;
use crag_crypto::encoding::{base64, hex, unbase64, unhex};
use crag_crypto::{Message, Sha256};
use std::fmt;
use std::str::FromStr;

/// The byte that stands for a plain Ed25519 signature ("Signature types").
const ED25519: u8 = 1;

/// The most signature lines a note may have. The spec asks for at least 16;
/// Go's `sumdb/note` stops at the same number as this.
const MAX_SIGNATURES: usize = 100;

const SIGNATURE_PREFIX: &str = "\u{2014} ";

/// The key a note is checked with: a name, and the Ed25519 public key it
/// stands for.
///
/// Its text form, which `Display` writes and `parse` reads, is the spec's
/// "vkey": `name+hex(key id)+base64(0x01 || public key)`. It is what a person
/// pins in a configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifierKey {
    name: String,
    id: [u8; 4],
    key: VerifyingKey,
}

impl VerifierKey {
    /// `name` should be a URL without its scheme (`crag.sh/log/4f2a`), so no
    /// two keys share one. It is at most 255 bytes, without spaces, `+` or
    /// control characters (tlog-cosignature, "Cosigners").
    pub fn new(name: &str, key: VerifyingKey) -> Result<VerifierKey, Error> {
        if !is_key_name(name) || name.len() > 255 || name.chars().any(|c| c < ' ') {
            return Err(Error::Malformed("key name"));
        }
        // SHA-256(name || 0x0A || signature type || public key)[:4]
        let mut hash = Sha256::external();
        hash.update(name.as_bytes());
        hash.update(&[b'\n', ED25519]);
        hash.update(key.as_bytes());
        let [a, b, c, d, ..] = hash.finish();
        Ok(VerifierKey {
            name: name.to_owned(),
            id: [a, b, c, d],
            key,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Display for VerifierKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut key = vec![ED25519];
        key.extend_from_slice(self.key.as_bytes());
        write!(f, "{}+{}+{}", self.name, hex(&self.id), base64(&key))
    }
}

impl FromStr for VerifierKey {
    type Err = Error;

    fn from_str(vkey: &str) -> Result<VerifierKey, Error> {
        let parse = || {
            let (name, rest) = vkey.split_once('+')?;
            let (id, key) = rest.split_once('+')?;
            let key = unbase64(key).ok()?;
            let key = key.strip_prefix(&[ED25519])?.try_into().ok()?;
            let key = VerifyingKey::from_bytes(key).ok()?;
            let parsed = VerifierKey::new(name, key).ok()?;
            (unhex(id).ok()? == parsed.id).then_some(parsed)
        };
        parse().ok_or(Error::Malformed("verifier key"))
    }
}

/// "Non-empty, and no Unicode spaces or plus characters" ("Format").
fn is_key_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(|c: char| c.is_whitespace() || c == '+')
}

/// A note at least one of the given keys signed.
#[derive(Debug)]
pub struct Note<'a> {
    /// The signed text, with its last newline.
    pub text: &'a str,
    /// The keys whose signatures are on it and verified, each once.
    pub signers: Vec<&'a VerifierKey>,
}

/// Reads a note and checks it against the keys the caller trusts.
///
/// Signatures of other keys are ignored. It fails when none is by a trusted
/// key, and also when one claims to be and does not verify.
pub fn open<'a>(note: &'a [u8], keys: &'a [VerifierKey]) -> Result<Note<'a>, Error> {
    Unverified::parse(note)?.verify(keys)
}

/// A well-formed note nobody has checked yet. It stays in this crate, so an
/// unchecked text is never handed out.
pub(crate) struct Unverified<'a> {
    text: &'a str,
    pub(crate) signatures: Vec<Signature<'a>>,
}

pub(crate) struct Signature<'a> {
    pub(crate) name: &'a str,
    pub(crate) id: [u8; 4],
    bytes: Vec<u8>,
}

impl<'a> Unverified<'a> {
    pub(crate) fn parse(note: &'a [u8]) -> Result<Unverified<'a>, Error> {
        let parse = || {
            let note = std::str::from_utf8(note).ok()?;
            if note.chars().any(|c| c < ' ' && c != '\n') {
                return None;
            }
            // "The text is separated from the signatures by the last empty
            // line", and keeps its own final newline.
            let blank = note.rfind("\n\n")?;
            let (text, lines) = (&note[..blank + 1], &note[blank + 2..]);
            let lines = lines.strip_suffix('\n')?.split('\n');
            if lines.clone().count() > MAX_SIGNATURES {
                return None;
            }
            let signatures = lines.map(Signature::parse).collect::<Option<_>>()?;
            Some(Unverified { text, signatures })
        };
        parse().ok_or(Error::Malformed("signed note"))
    }

    pub(crate) fn verify(self, keys: &'a [VerifierKey]) -> Result<Note<'a>, Error> {
        let mut signers: Vec<&VerifierKey> = Vec::new();
        for signature in &self.signatures {
            // Name and id together say which key it is; neither does alone.
            let mut known = keys
                .iter()
                .filter(|key| key.name == signature.name && key.id == signature.id);
            let Some(key) = known.next() else {
                continue;
            };
            if known.next().is_some() {
                return Err(Error::AmbiguousKey(key.to_string()));
            }
            key.key
                .verify(Message::external(self.text.as_bytes()), &signature.bytes)
                .map_err(|_| Error::Signature(key.to_string()))?;
            if !signers.contains(&key) {
                signers.push(key);
            }
        }
        if signers.is_empty() {
            return Err(Error::Unsigned);
        }
        Ok(Note {
            text: self.text,
            signers,
        })
    }
}

impl<'a> Signature<'a> {
    /// `— <key name> base64(key id || signature)`
    fn parse(line: &'a str) -> Option<Signature<'a>> {
        let (name, signature) = line.strip_prefix(SIGNATURE_PREFIX)?.split_once(' ')?;
        let signature = unbase64(signature).ok()?;
        let (id, bytes) = signature.split_first_chunk::<4>()?;
        (is_key_name(name) && !bytes.is_empty()).then(|| Signature {
            name,
            id: *id,
            bytes: bytes.to_vec(),
        })
    }
}

/// The key a log signs with, under its name.
#[cfg(feature = "log")]
pub struct Signer {
    key: crag_crypto::ed25519::SigningKey,
    verifier: VerifierKey,
}

#[cfg(feature = "log")]
impl Signer {
    /// The rules for `name` are those of [`VerifierKey::new`].
    pub fn new(name: &str, key: crag_crypto::ed25519::SigningKey) -> Result<Signer, Error> {
        let verifier = VerifierKey::new(name, key.verifying_key())?;
        Ok(Signer { key, verifier })
    }

    /// What others check this key's notes with.
    pub fn verifier_key(&self) -> &VerifierKey {
        &self.verifier
    }

    /// The signed note of `text`, which must end in a newline and hold no
    /// other control characters.
    pub fn sign(&self, text: &str) -> Result<String, Error> {
        if !text.ends_with('\n') || text.chars().any(|c| c < ' ' && c != '\n') {
            return Err(Error::Malformed("note text"));
        }
        let mut signature = self.verifier.id.to_vec();
        signature.extend_from_slice(&self.key.sign(Message::external(text.as_bytes())));
        let (name, signature) = (&self.verifier.name, base64(&signature));
        Ok(format!("{text}\n{SIGNATURE_PREFIX}{name} {signature}\n"))
    }
}
