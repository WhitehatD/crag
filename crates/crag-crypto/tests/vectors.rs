//! Official vectors through the public API, on whichever backend is built.
//! The README says where each file in `vectors/` comes from.

use crag_crypto::encoding::{hex, unhex};
use crag_crypto::{ed25519, p256, p384, rsa, *};
use serde_json::Value;

const RFC: &str = include_str!("vectors/rfc.json");

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap()
}

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field].as_str().unwrap()
}

fn bytes(value: &Value, field: &str) -> Vec<u8> {
    unhex(text(value, field)).unwrap()
}

fn array<const N: usize>(value: &Value, field: &str) -> [u8; N] {
    bytes(value, field).try_into().unwrap()
}

/// Runs every case of a Wycheproof file through `check`, which is given the
/// group and the case, and returns how many ran. A case the file calls valid
/// or acceptable must pass, unless it has a flag named in `refused`: what
/// some verifiers take and this crate does not.
fn wycheproof(
    file: &str,
    refused: &[&str],
    check: impl Fn(&Value, &Value) -> Result<(), Error>,
) -> usize {
    let file = json(file);
    let mut seen = 0;
    for group in list(&file["testGroups"]) {
        for case in list(&group["tests"]) {
            let flags = list(&case["flags"]);
            let wanted = text(case, "result") != "invalid"
                && !flags.iter().any(|f| refused.contains(&f.as_str().unwrap()));
            assert_eq!(check(group, case).is_ok(), wanted, "{case}");
            seen += 1;
        }
    }
    assert_eq!(file["numberOfTests"], seen);
    seen
}

#[test]
fn rfc_6234_sha256() {
    for case in list(&json(RFC)["rfc6234_sha256"]) {
        let message = bytes(case, "message").repeat(case["repeat"].as_u64().unwrap() as usize);
        let digest = text(case, "digest");
        assert_eq!(hex(&sha256(Message::external(&message))), digest);
        for size in [1, 63, 64, 65] {
            let mut hash = Sha256::external();
            message.chunks(size).for_each(|chunk| hash.update(chunk));
            assert_eq!(hex(&hash.finish()), digest, "in pieces of {size}");
        }
    }
}

#[test]
fn rfc_4231_hmac_sha256() {
    for case in list(&json(RFC)["rfc4231_hmac_sha256"]) {
        let (key, data) = (bytes(case, "key"), bytes(case, "data"));
        let mac = bytes(case, "mac");
        let ours = hmac_sha256(&key, Message::external(&data));
        assert_eq!(&ours[..mac.len()], mac);
        // Test case 5 gives a tag cut to 16 bytes, which is not a whole tag.
        let whole = if mac.len() == 32 {
            Ok(())
        } else {
            Err(Error::Rejected)
        };
        let verify = |tag: &[u8]| hmac_sha256_verify(&key, Message::external(&data), tag);
        assert_eq!(verify(&mac), whole);
        assert_eq!(verify(b""), Err(Error::Rejected));
        let mut changed = ours;
        changed[31] ^= 1;
        assert_eq!(verify(&changed), Err(Error::Rejected));
    }
}

#[test]
fn rfc_5869_hkdf_sha256() {
    let file = json(RFC);
    let cases = list(&file["rfc5869_hkdf_sha256"]);
    let derive = |case: &Value| {
        let (ikm, salt, info) = (bytes(case, "ikm"), bytes(case, "salt"), bytes(case, "info"));
        hkdf_sha256::<82>(&ikm, &salt, Message::external(&info))
    };
    // A shorter output is the start of a longer one.
    for case in cases {
        let okm = bytes(case, "okm");
        assert_eq!(&derive(case).expose()[..okm.len()], okm);
    }
    let case = &cases[0];
    let short = hkdf_sha256::<42>(
        &bytes(case, "ikm"),
        &bytes(case, "salt"),
        Message::external(&bytes(case, "info")),
    );
    assert_eq!(short.expose().as_slice(), bytes(case, "okm"));
}

#[test]
fn rfc_8032_ed25519() {
    for case in list(&json(RFC)["rfc8032_ed25519"]) {
        let key = ed25519::SigningKey::from_seed(&array(case, "seed")).unwrap();
        let (message, signature) = (bytes(case, "message"), bytes(case, "signature"));
        let message = Message::external(&message);
        assert_eq!(key.verifying_key().as_bytes(), &array(case, "public"));
        assert_eq!(key.sign(message).as_slice(), signature);
        assert_eq!(key.verifying_key().verify(message, &signature), Ok(()));
    }
}

/// RFC 8032 section 5.1.7 asks for `S` below the group order. Without that
/// check, adding the order to `S` turns one signature into another.
#[test]
fn an_ed25519_signature_has_one_form() {
    // The order of the group, 2^252 + 27742317777372353535851937790883648493,
    // little-endian.
    let order = unhex("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010").unwrap();
    for case in list(&json(RFC)["rfc8032_ed25519"]) {
        let key = ed25519::VerifyingKey::from_bytes(&array(case, "public")).unwrap();
        let message = bytes(case, "message");
        let mut signature = bytes(case, "signature");
        let mut carry = 0;
        for (s, l) in signature[32..].iter_mut().zip(&order) {
            let sum = u16::from(*s) + u16::from(*l) + carry;
            *s = sum as u8;
            carry = sum >> 8;
        }
        assert_eq!(carry, 0);
        let verdict = key.verify(Message::external(&message), &signature);
        assert_eq!(verdict, Err(Error::Rejected));
    }
}

/// The cases of "Taming the many EdDSAs": small-order and non-canonical
/// points, a large `S`, and signatures only a cofactored check takes. A
/// strict verifier takes number 3 alone.
#[test]
fn ed25519_speccheck_is_strict() {
    let verdicts: Vec<bool> = list(&json(include_str!("vectors/ed25519_speccheck.json")))
        .iter()
        .map(|case| {
            ed25519::VerifyingKey::from_bytes(&array(case, "pub_key"))
                .and_then(|key| {
                    let message = bytes(case, "message");
                    key.verify(Message::external(&message), &bytes(case, "signature"))
                })
                .is_ok()
        })
        .collect();
    let mut strict = [false; 12];
    strict[3] = true;
    assert_eq!(verdicts, strict);
}

/// All 8 torsion points, in every encoding that decodes to one, and the
/// largest and smallest values around the field's prime.
#[test]
fn weak_ed25519_keys_are_refused_where_they_enter() {
    let weak = [
        "0000000000000000000000000000000000000000000000000000000000000000",
        "0100000000000000000000000000000000000000000000000000000000000000",
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    ];
    for encoded in weak {
        let mut key: [u8; 32] = unhex(encoded).unwrap().try_into().unwrap();
        assert!(ed25519::VerifyingKey::from_bytes(&key).is_err());
        key[31] |= 0x80;
        assert!(ed25519::VerifyingKey::from_bytes(&key).is_err());
    }
    let mut below = [0xff; 32];
    (below[0], below[31]) = (0xeb, 0x7f);
    assert!(ed25519::VerifyingKey::from_bytes(&below).is_ok());
}

#[test]
fn wycheproof_ed25519() {
    let seen = wycheproof(
        include_str!("vectors/wycheproof_ed25519_test.json"),
        &["SmallOrderPublicKey"],
        |group, case| {
            let key = ed25519::VerifyingKey::from_bytes(&array(&group["publicKey"], "pk"))?;
            key.verify(Message::external(&bytes(case, "msg")), &bytes(case, "sig"))
        },
    );
    assert!(seen >= 150);
}

/// A PKCS#8 document for a P-256 key, as OpenSSL writes one.
fn pkcs8(private: &str, public: &str) -> Vec<u8> {
    let head = "308187020100301306072a8648ce3d020106082a8648ce3d030107046d306b0201010420";
    unhex(&[head, private, "a144034200", public].concat()).unwrap()
}

/// ring and AWS-LC each read some documents the other refuses, so only the
/// form both write is a key here. A key stored under one opens under the
/// other.
#[test]
fn a_p256_key_has_one_pkcs8_form_on_both_backends() {
    let case = &json(RFC)["rfc6979_p256_sha256"];
    let (private, public) = (text(case, "private"), text(case, "public"));
    let read = |der: &[u8]| p256::SigningKey::from_pkcs8(der).map(|_| ());
    let refused = Err(Error::Key("not a P-256 key in PKCS#8 with its public key"));
    let good = pkcs8(private, public);
    assert_eq!(read(&good), Ok(()));

    const CURVE: &str = "301306072a8648ce3d020106082a8648ce3d030107";
    let whole = |head: &str, key: &str, tail: &str| {
        unhex(&[head, CURVE, key, private, tail].concat()).unwrap()
    };
    let public_field = ["a144034200", public].concat();
    let compressed = ["a12403220003", &public[2..66]].concat();
    let attributes = [&public_field, "a000"].concat();
    let with_curve = ["a00a06082a8648ce3d030107", &public_field].concat();
    for (what, der) in [
        (
            "no public key",
            whole("3041020100", "042730250201010420", ""),
        ),
        (
            "a compressed public key",
            whole("3067020100", "044d304b0201010420", &compressed),
        ),
        (
            "attributes",
            whole("308189020100", "046d306b0201010420", &attributes),
        ),
        (
            "the curve named twice",
            whole("308193020100", "047930770201010420", &with_curve),
        ),
        ("another key's public key", {
            let other = p256::SigningKey::generate().unwrap();
            pkcs8(private, &hex(other.verifying_key().as_sec1()))
        }),
        ("the secret number 0", pkcs8(&"00".repeat(32), public)),
        ("a byte more", [good.as_slice(), &[0]].concat()),
        ("a byte less", good[..good.len() - 1].to_vec()),
        ("nothing", vec![]),
    ] {
        assert_eq!(read(&der), refused, "{what}");
    }
}

/// ECDSA signing here draws its own `k`, so the published signatures are
/// checked and not reproduced.
#[test]
fn rfc_6979_p256() {
    let case = &json(RFC)["rfc6979_p256_sha256"];
    let der = pkcs8(text(case, "private"), text(case, "public"));
    let key = p256::SigningKey::from_pkcs8(&der).unwrap();
    assert_eq!(key.expose_pkcs8(), der);
    let public = key.verifying_key();
    assert_eq!(public.as_sec1().as_slice(), bytes(case, "public"));
    for signed in list(&case["signatures"]) {
        let message = Message::external(text(signed, "message").as_bytes());
        assert_eq!(
            public.verify_fixed(message, &bytes(signed, "signature")),
            Ok(())
        );
        let ours = key.sign(message).unwrap();
        assert_eq!(public.verify_fixed(message, &ours), Ok(()));
        let other = Message::external(b"another");
        assert_eq!(public.verify_fixed(other, &ours), Err(Error::Rejected));
    }
}

#[test]
fn wycheproof_p256_in_both_forms() {
    let key = |group: &Value| {
        p256::VerifyingKey::from_sec1(&bytes(&group["publicKey"], "uncompressed")).unwrap()
    };
    let der = wycheproof(
        include_str!("vectors/wycheproof_ecdsa_secp256r1_sha256_test.json"),
        &[],
        |group, case| {
            let message = bytes(case, "msg");
            key(group).verify_der(Message::external(&message), &bytes(case, "sig"))
        },
    );
    let fixed = wycheproof(
        include_str!("vectors/wycheproof_ecdsa_secp256r1_sha256_p1363_test.json"),
        &[],
        |group, case| {
            let message = bytes(case, "msg");
            key(group).verify_fixed(Message::external(&message), &bytes(case, "sig"))
        },
    );
    assert!(der >= 480 && fixed >= 260);
}

#[test]
fn only_an_uncompressed_p256_point_is_a_key() {
    let good = *p256::SigningKey::generate()
        .unwrap()
        .verifying_key()
        .as_sec1();
    assert!(p256::VerifyingKey::from_sec1(&good).is_ok());
    let mut compressed = good[..33].to_vec();
    compressed[0] = 2;
    for bad in [&good[..64], &compressed, &[0u8; 65], &[]] {
        assert!(p256::VerifyingKey::from_sec1(bad).is_err());
    }
    // On no curve: accepted as a key, and nothing verifies.
    let mut off_curve = good;
    off_curve[64] ^= 1;
    let key = p256::VerifyingKey::from_sec1(&off_curve).unwrap();
    let verdict = key.verify_fixed(Message::external(b""), &[1; 64]);
    assert_eq!(verdict, Err(Error::Rejected));
}

/// A PKCS#8 document for a P-384 key, as OpenSSL writes one.
fn pkcs8_p384(private: &str, public: &str) -> Vec<u8> {
    let head = "3081b6020100301006072a8648ce3d020106052b8104002204819e30819b0201010430";
    unhex(&[head, private, "a164036200", public].concat()).unwrap()
}

#[test]
fn rfc_6979_p384() {
    let case = &json(RFC)["rfc6979_p384_sha384"];
    let (private, public) = (text(case, "private"), text(case, "public"));
    let good = pkcs8_p384(private, public);
    let key = p384::SigningKey::from_pkcs8(&good).unwrap();
    let public_key = key.verifying_key();
    assert_eq!(public_key.as_sec1().as_slice(), bytes(case, "public"));
    for signed in list(&case["signatures"]) {
        let message = Message::external(text(signed, "message").as_bytes());
        let theirs = bytes(signed, "signature");
        assert_eq!(public_key.verify_fixed(message, &theirs), Ok(()));
        let ours = key.sign(message).unwrap();
        assert_eq!(public_key.verify_fixed(message, &ours), Ok(()));
        let other = Message::external(b"another");
        assert_eq!(public_key.verify_fixed(other, &ours), Err(Error::Rejected));
    }

    // The same one form as for P-256: with the public key, and the right one.
    let refused = Error::Key("not a P-384 key in PKCS#8 with its public key");
    let mut other = public.to_string();
    other.replace_range(192.., "21");
    for (what, der) in [
        ("another public key", pkcs8_p384(private, &other)),
        ("the secret number 0", pkcs8_p384(&"00".repeat(48), public)),
        ("a P-256 key", {
            let made = p256::SigningKey::generate().unwrap();
            made.expose_pkcs8().to_vec()
        }),
        ("a byte more", [good.as_slice(), &[0]].concat()),
        ("a byte less", good[..good.len() - 1].to_vec()),
        ("nothing", vec![]),
    ] {
        assert_eq!(
            p384::SigningKey::from_pkcs8(&der).err(),
            Some(refused),
            "{what}"
        );
    }
}

#[test]
fn wycheproof_p384_in_both_forms() {
    let key = |group: &Value| {
        p384::VerifyingKey::from_sec1(&bytes(&group["publicKey"], "uncompressed")).unwrap()
    };
    let der = wycheproof(
        include_str!("vectors/wycheproof_ecdsa_secp384r1_sha384_test.json"),
        &[],
        |group, case| {
            let message = bytes(case, "msg");
            key(group).verify_der(Message::external(&message), &bytes(case, "sig"))
        },
    );
    let fixed = wycheproof(
        include_str!("vectors/wycheproof_ecdsa_secp384r1_sha384_p1363_test.json"),
        &[],
        |group, case| {
            let message = bytes(case, "msg");
            key(group).verify_fixed(Message::external(&message), &bytes(case, "sig"))
        },
    );
    assert!(der >= 480 && fixed >= 260);
    for bad in [&[4u8; 96][..], &[2; 49], &[0; 97], &[]] {
        assert!(p384::VerifyingKey::from_sec1(bad).is_err());
    }
}

/// The modulus of a group, without the leading zero its DER form adds.
fn modulus(group: &Value) -> Vec<u8> {
    let n = bytes(&group["publicKey"], "modulus");
    n.strip_prefix(&[0]).map(<[u8]>::to_vec).unwrap_or(n)
}

#[test]
fn wycheproof_rs256() {
    let seen = wycheproof(
        include_str!("vectors/wycheproof_rsa_signature_2048_sha256_test.json"),
        // A digest algorithm without its NULL, and a public exponent of 3.
        &["MissingNull", "SmallPublicKey"],
        |group, case| {
            let e = bytes(&group["publicKey"], "publicExponent");
            rsa::VerifyingKey::from_components(&modulus(group), &e)?
                .verify(Message::external(&bytes(case, "msg")), &bytes(case, "sig"))
        },
    );
    assert!(seen >= 250);
}

#[test]
fn weak_rsa_keys_are_refused_where_they_enter() {
    let file = json(include_str!(
        "vectors/wycheproof_rsa_signature_2048_sha256_test.json"
    ));
    let n = modulus(&file["testGroups"][0]);
    let e = [1, 0, 1];
    let refused = |n: &[u8], e: &[u8]| rsa::VerifyingKey::from_components(n, e).is_err();
    assert!(!refused(&n, &e));

    let mut one_bit_short = n.clone();
    one_bit_short[0] = 0x7f;
    let mut even = n.clone();
    even[255] &= 0xfe;
    let padded = [&[0], n.as_slice()].concat();
    let huge = [n.as_slice(), &[1; 1024 - 256 + 1]].concat();
    for bad in [
        &one_bit_short,
        &even,
        &padded,
        &huge,
        &n[1..].to_vec(),
        &vec![],
    ] {
        assert!(refused(bad, &e));
    }
    // 1, 3, 65,535, an even number, a padded one, and one above 33 bits.
    let exponents: [&[u8]; 7] = [
        &[],
        &[1],
        &[3],
        &[0xff, 0xff],
        &[1, 0, 0],
        &[0, 1, 0, 1],
        &[2, 0, 0, 0, 1],
    ];
    for bad in exponents {
        assert!(refused(&n, bad), "{bad:?}");
    }
}

#[test]
fn a_signature_made_for_one_purpose_never_verifies_for_another() {
    const ENTRY: Domain = Domain::new("crag-crypto/test-entry/v1");
    const GRANT: Domain = Domain::new("crag-crypto/test-grant/v1");
    let key = ed25519::SigningKey::generate().unwrap();
    let public = key.verifying_key();
    let signature = key.sign(ENTRY.over(&[b"a", b"b"]));
    assert_eq!(public.verify(ENTRY.over(&[b"a", b"b"]), &signature), Ok(()));
    for other in [
        GRANT.over(&[b"a", b"b"]),
        ENTRY.over(&[b"ab"]),
        ENTRY.over(&[b"b", b"a"]),
        Message::external(b"ab"),
    ] {
        assert_eq!(public.verify(other, &signature), Err(Error::Rejected));
    }
    // A signer outside the crate signs the bytes the message stands for.
    let outside = ENTRY.over(&[b"a", b"b"]).to_bytes();
    assert_eq!(key.sign(Message::external(&outside)), signature);
}

#[test]
fn keys_survive_being_stored() {
    let message = Message::external(b"stored");
    let made = ed25519::SigningKey::generate().unwrap();
    let read = ed25519::SigningKey::from_seed(made.expose_seed()).unwrap();
    assert_eq!(read.sign(message), made.sign(message));

    let made = p256::SigningKey::generate().unwrap();
    let read = p256::SigningKey::from_pkcs8(made.expose_pkcs8()).unwrap();
    let signature = read.sign(message).unwrap();
    assert_eq!(
        made.verifying_key().verify_fixed(message, &signature),
        Ok(())
    );
    assert!(p256::SigningKey::from_pkcs8(&made.expose_pkcs8()[1..]).is_err());
}

#[test]
fn random_bytes_and_equality() {
    let (a, b) = (random::<32>().unwrap(), random::<32>().unwrap());
    assert_ne!(a.expose(), b.expose());
    assert!(ct_eq(b"", b"") && ct_eq(b"abc", b"abc"));
    assert!(!ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"ab") && !ct_eq(b"a", b""));
}

/// The build says truthfully which backend is at work.
#[test]
fn the_fips_feature_turns_the_module_on() {
    assert_eq!(fips_mode(), cfg!(feature = "fips"));
}
