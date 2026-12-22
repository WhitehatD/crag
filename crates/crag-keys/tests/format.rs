//! What is stored has to open in every later version. These were made by the
//! first one.

use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::unhex;
use crag_keys::{EntryKeys, KeyEncryptionKey, LocalKek, Place, Sanitised, Sealed};
use std::time::{Duration, SystemTime};

const PLACE: Place<'static> = Place {
    core: "acme/notes",
    entry: "9f2c41d7",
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
            "56ded1dc24fc86d5f9e1103e7110457fb5351110251a4955439e37f70baf92999772a57a7fbb42b4\
             e0b1fa859fd213c37d1e450ee7f2553fb6de0372",
        )
        .unwrap(),
        text: unhex("35cf13774e796fd12d07cb5ef13fa6edd8cb030bd00cdddd4ef412a33249270bf960e4be09")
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
        \0\0\0\0\0\0\0\x04\0\0\0\x03";
    assert_eq!(PLACE.aad(), bytes);
}

#[test]
fn a_record_of_the_first_version_verifies() {
    let record = r#"{"core":"acme/notes",
        "entry":"9f2c41d7",
        "version":3,
        "provider":"local-file",
        "key_id":"944a3b3d2311e912",
        "wrapped_key_sha256":"e663bfd9179483c7da51e45f199aa3a4298684061fc7d86cac81c4ac8a93fb37",
        "at":1800000000,
        "by":"emily",
        "signature":"PXwtU7iib60QCegzJEzo9IU824aKk/Jtiugy43bDeQCnUDWTQSCN3u9UhkyQH9994XWgBflKV0TLfjRfmpUXDg=="}"#;
    let record: Sanitised = serde_json::from_str(record).unwrap();
    let server = SigningKey::from_seed(&[9; 32]).unwrap();
    record.verify(&server.verifying_key()).unwrap();
}
