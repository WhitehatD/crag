//! What is stored has to open in every later version. These were made by the
//! first one.

use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::unhex;
use crag_keys::{EntryKeys, KeyEncryptionKey, LocalKek, Place, Sanitised, Sealed};
use std::time::{Duration, SystemTime};

const PLACE: Place<'static> = Place {
    core: "acme/notes",
    entry: "9f2c41d7",
    sealer: "4f1c",
    version: 3,
};

#[test]
fn an_entry_of_the_first_version_opens() {
    let name = format!("crag-keys-format-{}", std::process::id());
    let file = std::env::temp_dir().join(name);
    std::fs::write(&file, [&b"crag-local-kek/v1\n"[..], &[7; 32]].concat()).unwrap();
    let kek = LocalKek::open_or_create(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(kek.key_id(), "944a3b3d2311e912");

    let sealed = Sealed {
        wrapped_key: unhex(
            "4f62b4f113f2c35afde1779586c0f9df2854b9972b6728db56488d52bd83da9a6b0571c9222cfe12\
             f1d856e43501e5010c5418de9d7f7eb8c43e665a",
        )
        .unwrap(),
        text: unhex("39f1cff1ad2a0d14c8696647ed5f7ef85195c0ac3e705019dcc73c552d87c0f978d05d6e64")
            .unwrap(),
    };
    let keys = EntryKeys::new(kek, Duration::ZERO);
    let text = keys.open(&PLACE, &sealed, SystemTime::now()).unwrap();
    assert_eq!(text.expose(), b"the entry");
}

/// What every other key binds a data key to.
#[test]
fn a_place_has_the_same_bytes_for_ever() {
    let bytes = b"crag\0\x15crag-keys/data-key/v1\
        \0\0\0\0\0\0\0\x0aacme/notes\
        \0\0\0\0\0\0\0\x089f2c41d7\
        \0\0\0\0\0\0\0\x044f1c\
        \0\0\0\0\0\0\0\x04\0\0\0\x03";
    assert_eq!(PLACE.aad(), bytes);
}

#[test]
fn a_record_of_the_first_version_verifies() {
    let record = r#"{"core":"acme/notes",
        "entry":"9f2c41d7",
        "sealer":"4f1c",
        "version":3,
        "provider":"local-file",
        "key_id":"944a3b3d2311e912",
        "wrapped_key_sha256":"0f48081e9633674efb681239b4f144ede76f57a3e586ddffe1acdba895539420",
        "at":1800000000,
        "by":"emily",
        "signature":"7w6IBOfhUSWnFzgarvyP0XwQh/Vk19KjcFxNw2F30y58v72n0y4PNHi4gfPwAh+N0suwfE+pjF2zwu5uhkeWCA=="}"#;
    let record: Sanitised = serde_json::from_str(record).unwrap();
    let server = SigningKey::from_seed(&[9; 32]).unwrap();
    record.verify(&server.verifying_key()).unwrap();
}
