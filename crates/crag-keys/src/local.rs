//! A key in a file, for development.

use crate::{DataKey, Error, KeyEncryptionKey, Place};
use crag_crypto::aead::Key;
use crag_crypto::encoding::hex;
use crag_crypto::{sha256, Domain};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::SystemTime;
use zeroize::Zeroizing;

const WRAP: Domain = Domain::new("crag-keys/local-wrap/v1");
const NAME: Domain = Domain::new("crag-keys/local-name/v1");

/// Starts the file, before the 32 bytes of the key.
const HEADER: &[u8] = b"crag-local-kek/v1\n";

/// A key in a file on the server itself, for development and tests. It
/// protects nothing: whoever takes the server's disk has the key as well, and
/// no customer can take it back.
pub struct LocalKek {
    key: Key,
    key_id: String,
}

impl LocalKek {
    /// Opens the key in this file, or makes one there if there is no file. A
    /// file that is there and is not a key is an error and stays as it is.
    /// Only its owner can read a file made here, on Unix.
    pub fn open_or_create(path: &Path) -> Result<LocalKek, Error> {
        let bytes = open_or_create(path);
        let bytes = bytes.map_err(|e| Error::Setup(format!("{}: {e}", path.display())))?;
        let name = sha256(NAME.over(&[&bytes[..]]));
        Ok(LocalKek {
            key: Key::new(&bytes),
            key_id: hex(&name[..8]),
        })
    }
}

fn open_or_create(path: &Path) -> io::Result<Zeroizing<[u8; 32]>> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(mut file) => {
            let random = crag_crypto::random::<32>().map_err(io::Error::other)?;
            let key = Zeroizing::new(*random.expose());
            file.write_all(&Zeroizing::new([HEADER, &key[..]].concat()))?;
            file.sync_all()?;
            Ok(key)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => read(path),
        Err(e) => Err(e),
    }
}

fn read(path: &Path) -> io::Result<Zeroizing<[u8; 32]>> {
    // One byte more than there is, to see that the file ends.
    let mut bytes = Zeroizing::new([0; HEADER.len() + 33]);
    let mut length = 0;
    let mut file = File::open(path)?;
    loop {
        match file.read(&mut bytes[length..])? {
            0 => break,
            more => length += more,
        }
    }
    let key = bytes[..length].strip_prefix(HEADER);
    let key = key.and_then(|key| key.try_into().ok());
    key.map(Zeroizing::new)
        .ok_or_else(|| io::Error::other("it does not hold a crag local key"))
}

impl KeyEncryptionKey for LocalKek {
    fn provider(&self) -> &'static str {
        "local-file"
    }

    fn key_id(&self) -> &str {
        &self.key_id
    }

    /// 60 bytes: a nonce, the data key and a tag.
    fn wrap(&self, key: &DataKey, place: &Place<'_>, _: SystemTime) -> Result<Vec<u8>, Error> {
        Ok(self.key.seal(WRAP, &[&place.aad()], key.expose())?)
    }

    fn unwrap(&self, wrapped: &[u8], place: &Place<'_>, _: SystemTime) -> Result<DataKey, Error> {
        let opened = self.key.open(WRAP, &[&place.aad()], wrapped);
        let key = opened
            .ok()
            .and_then(|key| DataKey::from_bytes(key.expose()));
        key.ok_or_else(|| Error::Rejected {
            key: format!("local-file {}", self.key_id),
            why: "this is not a data key it wrapped for this entry".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, Folder, PLACE};

    #[test]
    fn a_key_is_made_once_and_opened_after_that() {
        let folder = Folder::new("local");
        let path = folder.file("kek");
        let made = LocalKek::open_or_create(&path).unwrap();
        let opened = LocalKek::open_or_create(&path).unwrap();
        assert_eq!(made.key_id(), opened.key_id());

        let key = DataKey::from_bytes(&[7; 32]).unwrap();
        let wrapped = made.wrap(&key, &PLACE, at(0)).unwrap();
        assert_eq!(wrapped.len(), 60);
        let unwrapped = opened.unwrap(&wrapped, &PLACE, at(0)).unwrap();
        assert_eq!(unwrapped.expose(), &[7; 32]);

        let elsewhere = [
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
        ];
        for place in elsewhere {
            let error = opened.unwrap(&wrapped, &place, at(0)).err().unwrap();
            assert!(matches!(error, Error::Rejected { .. }), "{error}");
        }
        let other = LocalKek::open_or_create(&folder.file("other")).unwrap();
        assert_ne!(other.key_id(), made.key_id());
        assert!(other.unwrap(&wrapped, &PLACE, at(0)).is_err());
    }

    #[test]
    fn a_file_that_is_not_a_key_stays_as_it_is() {
        let folder = Folder::new("local-bad");
        let path = folder.file("kek");
        for bad in [
            Vec::new(),
            b"my notes".to_vec(),
            [HEADER, &[7; 31]].concat(),
            [HEADER, &[7; 33]].concat(),
            [HEADER, &[7; 99]].concat(),
        ] {
            std::fs::write(&path, &bad).unwrap();
            let error = LocalKek::open_or_create(&path).err().unwrap();
            assert!(error
                .to_string()
                .ends_with("does not hold a crag local key"));
            assert_eq!(std::fs::read(&path).unwrap(), bad);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new("local-mode");
        let path = folder.file("kek");
        LocalKek::open_or_create(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
