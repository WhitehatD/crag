//! A key a device signs in with, and where it is kept.

use crag_crypto::{ed25519, encoding, p256, p384, Message};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::str::FromStr;
use zeroize::Zeroizing;

/// Why a key cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the key cannot be used: {0}")]
pub struct KeyError(pub String);

/// The public half of a key that signs in.
///
/// Its text, which is also its JSON, is the algorithm and the key in URL-safe
/// base64: `ed25519:11qYAYKx...`. An administrator who approves a device
/// compares it with what the device shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum PublicKey {
    Ed25519(ed25519::VerifyingKey),
    /// ECDSA with SHA-256, which is what security hardware signs with.
    P256(p256::VerifyingKey),
    /// ECDSA with SHA-384.
    P384(p384::VerifyingKey),
}

impl PublicKey {
    /// Whether this key made the signature, in the form [`KeyStore::sign`]
    /// gives it.
    #[cfg(feature = "server")]
    pub(crate) fn verifies(&self, message: &[u8], signature: &[u8]) -> bool {
        let message = Message::external(message);
        let result = match self {
            PublicKey::Ed25519(key) => key.verify(message, signature),
            PublicKey::P256(key) => key.verify_fixed(message, signature),
            PublicKey::P384(key) => key.verify_fixed(message, signature),
        };
        result.is_ok()
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, bytes) = match self {
            PublicKey::Ed25519(key) => ("ed25519", &key.as_bytes()[..]),
            PublicKey::P256(key) => ("p256", &key.as_sec1()[..]),
            PublicKey::P384(key) => ("p384", &key.as_sec1()[..]),
        };
        write!(f, "{name}:{}", encoding::base64url(bytes))
    }
}

impl From<PublicKey> for String {
    fn from(key: PublicKey) -> String {
        key.to_string()
    }
}

impl FromStr for PublicKey {
    type Err = KeyError;

    fn from_str(text: &str) -> Result<PublicKey, KeyError> {
        let read = || {
            let (name, key) = text.split_once(':')?;
            let bytes = encoding::unbase64url(key).ok()?;
            Some(match name {
                "ed25519" => {
                    let bytes = bytes.try_into().ok()?;
                    PublicKey::Ed25519(ed25519::VerifyingKey::from_bytes(&bytes).ok()?)
                }
                "p256" => PublicKey::P256(p256::VerifyingKey::from_sec1(&bytes).ok()?),
                "p384" => PublicKey::P384(p384::VerifyingKey::from_sec1(&bytes).ok()?),
                _ => return None,
            })
        };
        read().ok_or_else(|| KeyError("it is not the text of a public key".into()))
    }
}

impl TryFrom<String> for PublicKey {
    type Error = KeyError;

    fn try_from(text: String) -> Result<PublicKey, KeyError> {
        text.parse()
    }
}

/// A key pair, wherever its secret half is. Everything that signs in here
/// signs through this, so a key in hardware takes one implementation of it and
/// changes nothing else.
///
/// - **Secure Enclave.** It "works only with NIST P-256 elliptic curve keys",
///   so the key is a [`PublicKey::P256`]. CryptoKit's
///   `SecureEnclave.P256.Signing.PrivateKey` hashes the message itself; its
///   signature's `rawRepresentation` is what [`sign`](Self::sign) returns.
/// - **TPM 2.0**, with `TPM2_Sign`, or on Windows `NCryptSignHash` and the
///   Microsoft Platform Crypto Provider. Both take the message's SHA-256.
///   `TPM2_Sign` returns `r` and `s` apart and may leave out leading zeros:
///   pad each to 32 bytes.
/// - **An SVID's key**, as the SPIFFE Workload API hands it over: `p256` and
///   `p384` `SigningKey` implement this.
pub trait KeyStore {
    fn public_key(&self) -> PublicKey;

    /// Signs the message as it is: 64 bytes for Ed25519, and for ECDSA `r`
    /// then `s`, big-endian and each as long as the curve's numbers.
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError>;
}

fn failed(e: crag_crypto::Error) -> KeyError {
    KeyError(e.to_string())
}

impl KeyStore for p256::SigningKey {
    fn public_key(&self) -> PublicKey {
        PublicKey::P256(self.verifying_key())
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        let signature = self.sign(Message::external(message)).map_err(failed)?;
        Ok(signature.to_vec())
    }
}

impl KeyStore for p384::SigningKey {
    fn public_key(&self) -> PublicKey {
        PublicKey::P384(self.verifying_key())
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        let signature = self.sign(Message::external(message)).map_err(failed)?;
        Ok(signature.to_vec())
    }
}

/// An Ed25519 key in a file, for a device without hardware for it.
///
/// Whoever can read the file is the device. On Unix it is made for its owner
/// alone (mode 0600), and one that others can read is refused. On Windows it
/// gets the permissions of its folder and they are not checked: inside a
/// user's profile that is the user, the system and its administrators.
pub struct FileKey(ed25519::SigningKey);

/// Starts the file, before the 32 bytes of the key.
const HEADER: &[u8] = b"crag-device-key/v1\n";

impl FileKey {
    /// Opens the key in this file, or makes one there if there is none. The
    /// folder must exist. Any number of processes may do it at once.
    ///
    /// A file that is there and is not a key is an error. It is never
    /// replaced, because the device may be enrolled with it.
    pub fn open_or_create(path: &Path) -> Result<FileKey, KeyError> {
        let key = open_or_create(path);
        key.map(FileKey)
            .map_err(|e| KeyError(format!("{}: {e}", path.display())))
    }
}

impl KeyStore for FileKey {
    fn public_key(&self) -> PublicKey {
        PublicKey::Ed25519(self.0.verifying_key())
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, KeyError> {
        Ok(self.0.sign(Message::external(message)).to_vec())
    }
}

fn open_or_create(path: &Path) -> io::Result<ed25519::SigningKey> {
    // To read comes first: a file mounted into a container cannot be written.
    match File::open(path) {
        Ok(mut file) => {
            file.lock_shared()?;
            if let Some(key) = read(&mut file)? {
                return Ok(key);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.lock()?;
    // Another process may have been here first.
    if let Some(key) = read(&mut file)? {
        return Ok(key);
    }
    let key = ed25519::SigningKey::generate().map_err(io::Error::other)?;
    file.write_all(&Zeroizing::new([HEADER, key.expose_seed()].concat()))?;
    file.sync_all()?;
    Ok(key)
}

/// The key in a file, or `None` when the file is empty: it was made and the
/// key not written yet.
fn read(file: &mut File) -> io::Result<Option<ed25519::SigningKey>> {
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::PermissionsExt::mode(&file.metadata()?.permissions());
        if mode & 0o077 != 0 {
            return Err(io::Error::other(
                "other users may have read it; delete it, or allow its owner alone (chmod 600)",
            ));
        }
    }
    // One byte more than a key has, to see that it ends there. It never
    // grows, which would leave a copy behind.
    const LENGTH: usize = HEADER.len() + 32;
    let mut bytes = Zeroizing::new(Vec::with_capacity(LENGTH + 1));
    file.take(LENGTH as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let seed = bytes.strip_prefix(HEADER).and_then(|s| s.try_into().ok());
    let seed = seed.ok_or_else(|| io::Error::other("it does not hold a crag device key"))?;
    let key = ed25519::SigningKey::from_seed(seed).map_err(io::Error::other)?;
    Ok(Some(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A folder of its own, gone at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let folder = format!("crag-principal-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(folder);
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn file(&self) -> PathBuf {
            self.0.join("device.key")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_key_is_made_once_and_opened_after_that() {
        let folder = Folder::new("made");
        let made = FileKey::open_or_create(&folder.file()).unwrap();
        let opened = FileKey::open_or_create(&folder.file()).unwrap();
        assert_eq!(opened.public_key(), made.public_key());
        assert_eq!(opened.sign(b"m").unwrap(), made.sign(b"m").unwrap());

        let file = std::fs::read(folder.file()).unwrap();
        assert_eq!(file, [HEADER, made.0.expose_seed()].concat());
    }

    #[test]
    fn processes_that_start_together_get_one_key() {
        let folder = Folder::new("together");
        let path = folder.file();
        let start = std::sync::Barrier::new(8);
        let keys: Vec<PublicKey> = std::thread::scope(|scope| {
            let open = || {
                start.wait();
                FileKey::open_or_create(&path).unwrap().public_key()
            };
            let threads: Vec<_> = (0..8).map(|_| scope.spawn(open)).collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(keys.iter().all(|key| *key == keys[0]), "{keys:?}");
    }

    #[test]
    fn a_file_that_is_not_a_key_is_refused_and_left_alone() {
        let folder = Folder::new("other");
        let path = folder.file();
        let short = [HEADER, &[7; 31]].concat();
        let long = [HEADER, &[7; 33]].concat();
        let right_length = [7; HEADER.len() + 32];
        for other in [
            &b"something else"[..],
            &[7; 32],
            HEADER,
            &short,
            &long,
            &right_length,
        ] {
            private(&path, other);
            let error = FileKey::open_or_create(&path).err().unwrap();
            assert!(error.0.contains("does not hold a crag device key"));
            assert!(error.0.contains("device.key"), "it names the file");
            assert_eq!(std::fs::read(&path).unwrap(), other);
        }
        // A process that stopped before it wrote the key leaves an empty file.
        private(&path, b"");
        assert!(FileKey::open_or_create(&path).is_ok());

        let nowhere = folder.0.join("missing").join("device.key");
        assert!(FileKey::open_or_create(&nowhere).is_err());
    }

    /// Writes a file as its owner's alone.
    fn private(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
        #[cfg(unix)]
        set_mode(path, 0o600);
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        let permissions = std::os::unix::fs::PermissionsExt::from_mode(mode);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn on_unix_the_file_is_its_owners_alone() {
        let folder = Folder::new("mode");
        let path = folder.file();
        let made = FileKey::open_or_create(&path).unwrap().public_key();
        let permissions = std::fs::metadata(&path).unwrap().permissions();
        let mode = std::os::unix::fs::PermissionsExt::mode(&permissions);
        assert_eq!(mode & 0o777, 0o600);

        for lax in [0o640, 0o604, 0o620, 0o602] {
            set_mode(&path, lax);
            let error = FileKey::open_or_create(&path).err().unwrap();
            assert!(error.0.contains("other users"), "{lax:o}: {error}");
        }
        // As a secret is mounted into a container: only to be read.
        set_mode(&path, 0o400);
        let read = FileKey::open_or_create(&path).unwrap().public_key();
        assert_eq!(read, made);
    }

    #[test]
    fn a_public_key_has_one_text() {
        let folder = Folder::new("text");
        let ed25519 = FileKey::open_or_create(&folder.file())
            .unwrap()
            .public_key();
        let p256 = p256::SigningKey::generate().unwrap().public_key();
        for (key, name, length) in [(ed25519, "ed25519:", 43), (p256, "p256:", 87)] {
            let text = key.to_string();
            assert!(text.starts_with(name) && text.len() == name.len() + length);
            assert_eq!(text.parse(), Ok(key));
            let json = serde_json::to_string(&key).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<PublicKey>(&json).unwrap(), key);
        }
        let text = ed25519.to_string();
        let small_order = format!("ed25519:{}", encoding::base64url(&[0; 32]));
        for bad in [
            &text[8..],
            &text.to_uppercase(),
            &text.replace("ed25519", "p256"),
            &format!("{text}="),
            &format!(" {text}"),
            &small_order,
            "ed25519:",
            "",
        ] {
            assert!(bad.parse::<PublicKey>().is_err(), "{bad}");
        }
    }
}
