//! C2SP signed notes: a text and the Ed25519 signatures under it.
//! <https://c2sp.org/signed-note@v1.1.0>

use crate::Error;
use crag_crypto::ed25519::VerifyingKey;
use crag_crypto::encoding::{base64, hex, unbase64, unhex};
use crag_crypto::{Message, Sha256};
use std::fmt;
use std::str::FromStr;

/// The bytes that stand for a kind of signature ("Signature types"): plain
/// Ed25519, and an Ed25519 cosignature with a time.
const ED25519: u8 = 0x01;
pub(crate) const COSIGNATURE: u8 = 0x04;

/// The most signature lines a note may have. The spec asks for at least 16;
/// Go's `sumdb/note` stops at the same number as this.
const MAX_SIGNATURES: usize = 100;

const SIGNATURE_PREFIX: &str = "\u{2014} ";

/// The key a note is checked with. A log's checkpoints are.
pub type VerifierKey = Key<ED25519>;

/// A name, the Ed25519 public key it stands for, and the one kind of signature
/// it makes. Use it as [`VerifierKey`] or [`crate::WitnessKey`].
///
/// Its text form, which `Display` writes and `parse` reads, is the spec's
/// "vkey": `name+hex(key id)+base64(kind || public key)`. It is what a person
/// pins in a configuration. A key of another kind does not parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key<const KIND: u8> {
    name: String,
    id: [u8; 4],
    key: VerifyingKey,
}

impl<const KIND: u8> Key<KIND> {
    /// `name` should be a URL without its scheme (`crag.sh/log/4f2a`), so no
    /// two keys share one. It is at most 255 bytes, without spaces, `+` or
    /// control characters (tlog-cosignature, "Cosigners").
    pub fn new(name: &str, key: VerifyingKey) -> Result<Key<KIND>, Error> {
        if !is_key_name(name) || name.len() > 255 || name.chars().any(|c| c < ' ') {
            return Err(Error::Malformed("key name"));
        }
        // SHA-256(name || 0x0A || signature type || public key)[:4]
        let mut hash = Sha256::external();
        hash.update(name.as_bytes());
        hash.update(&[b'\n', KIND]);
        hash.update(key.as_bytes());
        let [a, b, c, d, ..] = hash.finish();
        Ok(Key {
            name: name.to_owned(),
            id: [a, b, c, d],
            key,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether another key has the same secret half as this one, whatever its
    /// name and kind.
    pub fn is_the_key_of<const OTHER: u8>(&self, other: &Key<OTHER>) -> bool {
        self.key == other.key
    }

    pub(crate) fn public(&self) -> &VerifyingKey {
        &self.key
    }

    /// Whether a signature line says it is this key's. Name and id together
    /// say which key it is; neither does alone.
    pub(crate) fn is_on(&self, line: &Signature<'_>) -> bool {
        self.name == line.name && self.id == line.id
    }

    pub(crate) fn verify(&self, text: &str, signature: &[u8]) -> Result<(), Error> {
        self.key
            .verify(Message::external(text.as_bytes()), signature)
            .map_err(|_| Error::Signature(self.to_string()))
    }
}

impl VerifierKey {
    /// The key of the line in which the log itself says a time: its own name and
    /// key, for the other kind of signature. Whoever keeps the log chooses that
    /// time, so it is never one of a [`crate::Policy`]'s witnesses.
    pub fn clock(&self) -> Key<COSIGNATURE> {
        Key::new(&self.name, self.key).expect("the name was checked for this key")
    }
}

impl<const KIND: u8> fmt::Display for Key<KIND> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut key = vec![KIND];
        key.extend_from_slice(self.key.as_bytes());
        write!(f, "{}+{}+{}", self.name, hex(&self.id), base64(&key))
    }
}

impl<const KIND: u8> FromStr for Key<KIND> {
    type Err = Error;

    fn from_str(vkey: &str) -> Result<Key<KIND>, Error> {
        let parse = || {
            let (name, rest) = vkey.split_once('+')?;
            let (id, key) = rest.split_once('+')?;
            let key = unbase64(key).ok()?;
            let key = key.strip_prefix(&[KIND])?.try_into().ok()?;
            let key = VerifyingKey::from_bytes(key).ok()?;
            let parsed = Key::new(name, key).ok()?;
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
    pub(crate) text: &'a str,
    pub(crate) signatures: Vec<Signature<'a>>,
}

pub(crate) struct Signature<'a> {
    pub(crate) name: &'a str,
    pub(crate) id: [u8; 4],
    pub(crate) bytes: Vec<u8>,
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

    pub(crate) fn verify(&self, keys: &'a [VerifierKey]) -> Result<Note<'a>, Error> {
        let mut signers: Vec<&VerifierKey> = Vec::new();
        for signature in &self.signatures {
            let mut known = keys.iter().filter(|key| key.is_on(signature));
            let Some(key) = known.next() else {
                continue;
            };
            if known.next().is_some() {
                return Err(Error::AmbiguousKey(key.to_string()));
            }
            key.verify(self.text, &signature.bytes)?;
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

/// The line as it stands in a note, with its newline.
#[cfg(feature = "log")]
impl fmt::Display for Signature<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let signature = base64(&[&self.id[..], &self.bytes].concat());
        writeln!(f, "{SIGNATURE_PREFIX}{} {signature}", self.name)
    }
}

/// The key a log signs with, under its name.
#[cfg(feature = "log")]
pub type Signer = SecretKey<ED25519>;

/// The secret half of a [`Key`]. Use it as [`Signer`] or
/// [`crate::witness::Signer`].
#[cfg(feature = "log")]
pub struct SecretKey<const KIND: u8> {
    key: crag_crypto::ed25519::SigningKey,
    verifier: Key<KIND>,
}

#[cfg(feature = "log")]
impl<const KIND: u8> SecretKey<KIND> {
    /// The rules for `name` are those of [`Key::new`].
    pub fn new(
        name: &str,
        key: crag_crypto::ed25519::SigningKey,
    ) -> Result<SecretKey<KIND>, Error> {
        let verifier = Key::new(name, key.verifying_key())?;
        Ok(SecretKey { key, verifier })
    }

    /// What others check this key's signatures with.
    pub fn verifier_key(&self) -> &Key<KIND> {
        &self.verifier
    }

    /// The signature line that holds `before` and then the signature of `text`.
    pub(crate) fn line(&self, before: &[u8], text: &str) -> String {
        self.line_as(&self.verifier, before, text)
    }

    /// The same as `shown`, which is this key for another kind of signature.
    fn line_as<const AS: u8>(&self, shown: &Key<AS>, before: &[u8], text: &str) -> String {
        let signature = self.key.sign(Message::external(text.as_bytes()));
        let line = Signature {
            name: &shown.name,
            id: shown.id,
            bytes: [before, &signature].concat(),
        };
        line.to_string()
    }
}

#[cfg(feature = "log")]
impl Signer {
    /// The signed note of `text`, which must end in a newline and hold no
    /// other control characters.
    pub fn sign(&self, text: &str) -> Result<String, Error> {
        if !text.ends_with('\n') || text.chars().any(|c| c < ' ' && c != '\n') {
            return Err(Error::Malformed("note text"));
        }
        Ok(format!("{text}\n{}", self.line(&[], text)))
    }

    /// The line in which the log says that the checkpoint `text` is its latest at
    /// `time` ([`VerifierKey::clock`]).
    pub(crate) fn date(&self, text: &str, time: u64) -> String {
        let clock = self.verifier.clock();
        let said = crate::cosignature::cosigned_text(text, time);
        self.line_as(&clock, &time.to_be_bytes(), &said)
    }
}
