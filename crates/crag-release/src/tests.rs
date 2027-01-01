use super::*;
use crag_crypto::encoding::{base64, hex, unbase64};
use crag_crypto::{p256, p384};
use serde_json::{json, Value};
use workflow::{check, Error, Trusted};

/// The signature of a real release: that of the checksums of crag 1.1.3, with the proof
/// its log gives of it.
const REAL: &[u8] = include_bytes!("../tests/v1.1.3/checksums.txt");
const REAL_BUNDLE: &[u8] = include_bytes!("../tests/v1.1.3/checksums.txt.sigstore.json");

#[test]
fn the_signature_of_a_real_release_holds() {
    let built = check(REAL, REAL_BUNDLE, &Trusted::crag()).unwrap();
    assert_eq!(built.tag, "v1.1.3");
    assert_eq!(built.commit, "e5a4f907e6ae6e913cfef2023cb34feaf6c7cd89");
}

/// GitHub signed this one too, for a workflow of this very repository, with the command and in
/// the form a release is signed in. It was another workflow, on a branch.
#[test]
fn another_workflow_of_the_same_repository_is_refused() {
    let text = include_bytes!("../tests/another-workflow/update.json");
    let bundle = include_bytes!("../tests/another-workflow/update.json.sigstore.json");
    assert_eq!(check(text, bundle, &Trusted::crag()), Err(Error::Workflow));
    // Nothing else is wrong with it.
    let there = "https://github.com/WhitehatD/crag/.github/workflows/try-sign.yml";
    let there = Trusted::at(there, "@refs/heads/");
    assert_eq!(check(text, bundle, &there).unwrap().tag, "try/sign");
}

#[test]
fn nothing_of_a_real_signature_can_be_changed() {
    let real: Value = serde_json::from_slice(REAL_BUNDLE).unwrap();
    let trusted = Trusted::crag();
    let with = |path: &str, to: Value| {
        let mut b = real.clone();
        *b.pointer_mut(path).unwrap() = to;
        check(REAL, b.to_string().as_bytes(), &trusted)
    };
    let entry = "/verificationMaterial/tlogEntries/0";
    let unchanged = with(&format!("{entry}/logIndex"), json!("4595200521"));
    assert!(unchanged.is_ok(), "{unchanged:?}");
    let at = |path: &str| real.pointer(path).unwrap().as_str().unwrap().to_string();
    // Every byte of the certificate, by one bit.
    let certificate = "/verificationMaterial/certificate/rawBytes";
    let der = unbase64(&at(certificate)).unwrap();
    for i in 0..der.len() {
        let mut other = der.clone();
        other[i] ^= 1;
        let said = with(certificate, json!(base64(&other)));
        assert_eq!(said, Err(Error::Authority), "byte {i}");
    }
    let flipped = |path: &str| {
        let mut bytes = unbase64(&at(path)).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        json!(base64(&bytes))
    };
    let signature = "/messageSignature/signature";
    assert_eq!(with(signature, flipped(signature)), Err(Error::Signature));
    for path in [
        "logId/keyId",
        "inclusionPromise/signedEntryTimestamp",
        "inclusionProof/hashes/0",
        "inclusionProof/hashes/28",
        "canonicalizedBody",
    ] {
        let path = format!("{entry}/{path}");
        assert_eq!(with(&path, flipped(&path)), Err(Error::Log), "{path}");
    }
    for (path, to) in [
        ("logIndex", json!("4595200522")),
        ("integratedTime", json!("1798339050")),
        ("inclusionProof/logIndex", json!("248135736")),
        ("inclusionProof/hashes", json!([])),
        ("inclusionProof/checkpoint/envelope", json!("")),
    ] {
        assert_eq!(
            with(&format!("{entry}/{path}"), to),
            Err(Error::Log),
            "{path}"
        );
    }
    let head = format!("{entry}/inclusionProof/checkpoint/envelope");
    let larger = at(&head).replace("350515959", "350515960");
    assert_eq!(with(&head, json!(larger)), Err(Error::Log));
    let none = with("/verificationMaterial/tlogEntries", json!([]));
    assert_eq!(none, Err(Error::Malformed));
    // Nor the file.
    let other = [REAL, b"\n"].concat();
    assert_eq!(check(&other, REAL_BUNDLE, &trusted), Err(Error::Signature));
    for not in [&b""[..], b"{}", b"null", &[b' '; LONGEST + 1]] {
        assert_eq!(check(REAL, not, &trusted), Err(Error::Malformed));
    }
}

// --- A certificate authority and a log of our own

/// A P-384 key made for this test.
const CA: &str = "MIG2AgEAMBAGByqGSM49AgEGBSuBBAAiBIGeMIGbAgEBBDAEdyDaQRYrPvGCUIHk0507S45sELiVbhFCdR2mowtiNgQtf/hIHP+HeDrTivYLiDihZANiAAQuT/uoLFZI+xnATEewRS4SNN1IdWEvcrBKWofa+z72vrycGYtxHlRIjeQBGXYrkFtt98EgnHGtY9j7DQSDeS61bvBs9xN/zcHWxoc0yhra+AzLR1t/JL8bBQ53yRWT6Ys=";

/// An element of DER.
fn el(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    let n = content.len();
    let length = match n {
        0..=0x7f => vec![n as u8],
        0x80..=0xff => vec![0x81, n as u8],
        _ => vec![0x82, (n >> 8) as u8, n as u8],
    };
    [&[tag], &length[..], &content].concat()
}

/// `r` then `s` in DER.
fn der_of(fixed: &[u8]) -> Vec<u8> {
    let number = |n: &[u8]| {
        let n: Vec<u8> = n.iter().copied().skip_while(|b| *b == 0).collect();
        let sign: &[u8] = if n[0] >= 0x80 { &[0] } else { &[] };
        el(der::INTEGER, &[sign, &n])
    };
    let (r, s) = fixed.split_at(fixed.len() / 2);
    el(der::SEQUENCE, &[&number(r), &number(s)])
}

fn spki(key: &p256::SigningKey) -> Vec<u8> {
    let ec = el(der::OID, &[&[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1]]);
    let curve = el(der::OID, &[&[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7]]);
    let kind = el(der::SEQUENCE, &[&ec, &curve]);
    let point = el(der::BIT_STRING, &[&[0], key.verifying_key().as_sec1()]);
    el(der::SEQUENCE, &[&kind, &point])
}

/// What a certificate and its entry in the log say. Each test changes one thing.
#[derive(Clone)]
struct Says {
    name: (u8, String),
    issuer: &'static str,
    runner: &'static str,
    repository: &'static str,
    owner: &'static str,
    usage: &'static [u8],
    time: i64,
    twice: bool,
}

const WORKFLOW: &str = "https://github.com/WhitehatD/crag/.github/workflows/release.yml";

impl Says {
    fn right(tag: &str) -> Says {
        Says {
            name: (0x86, format!("{WORKFLOW}@refs/tags/{tag}")),
            issuer: "https://token.actions.githubusercontent.com",
            runner: "github-hosted",
            repository: "1197860288",
            owner: "70808336",
            usage: &[0x2b, 6, 1, 5, 5, 7, 3, 3],
            // 2027-01-01, 00:05.
            time: 1_798_761_900,
            twice: false,
        }
    }
}

struct Own {
    ca: p384::SigningKey,
    log: p256::SigningKey,
}

impl Own {
    fn new() -> Own {
        Own {
            ca: p384::SigningKey::from_pkcs8(&unbase64(CA).unwrap()).unwrap(),
            log: p256::SigningKey::generate().unwrap(),
        }
    }

    fn trusted(&self) -> Trusted {
        Trusted::of(self.ca.verifying_key(), spki(&self.log), &Trusted::crag())
    }

    fn certificate(&self, key: &p256::SigningKey, says: &Says) -> Vec<u8> {
        let more = |name: &[u8], content: &[u8]| {
            let (name, content) = (el(der::OID, &[name]), el(der::OCTET_STRING, &[content]));
            el(der::SEQUENCE, &[&name, &content])
        };
        let said = |number: u8, text: &str| {
            let name = [&[0x2b, 6, 1, 4, 1, 0x83, 0xbf, 0x30, 1][..], &[number]].concat();
            more(&name, &el(der::UTF8, &[text.as_bytes()]))
        };
        let mut all = vec![
            more(
                &[0x55, 0x1d, 0x25],
                &el(der::SEQUENCE, &[&el(der::OID, &[says.usage])]),
            ),
            more(
                &[0x55, 0x1d, 0x11],
                &el(
                    der::SEQUENCE,
                    &[&el(says.name.0, &[says.name.1.as_bytes()])],
                ),
            ),
            said(8, says.issuer),
            said(11, says.runner),
            said(13, &"0123456789".repeat(4)),
            said(15, says.repository),
            said(17, says.owner),
        ];
        if says.twice {
            all.push(said(15, says.repository));
        }
        let algorithm = el(der::OID, &[&[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 3]]);
        let algorithm = el(der::SEQUENCE, &[&algorithm]);
        let time = |t: &str| el(der::UTC_TIME, &[t.as_bytes()]);
        let tbs = el(
            der::SEQUENCE,
            &[
                &el(0xa0, &[&el(der::INTEGER, &[&[2]])]),
                &el(der::INTEGER, &[&[7]]),
                &algorithm,
                &el(der::SEQUENCE, &[]),
                &el(
                    der::SEQUENCE,
                    &[&time("270101000000Z"), &time("270101001000Z")],
                ),
                &el(der::SEQUENCE, &[]),
                &spki(key),
                &el(0xa3, &[&el(der::SEQUENCE, &[&all.concat()])]),
            ],
        );
        let signature = der_of(&self.ca.sign(Message::external(&tbs)).unwrap());
        let signature = el(der::BIT_STRING, &[&[0], &signature]);
        el(der::SEQUENCE, &[&tbs, &algorithm, &signature])
    }

    /// A whole bundle: `text` signed by a workflow of which the certificate says this.
    fn bundle(&self, text: &[u8], says: &Says) -> Vec<u8> {
        let key = p256::SigningKey::generate().unwrap();
        let certificate = self.certificate(&key, says);
        let sign = |key: &p256::SigningKey, m: &[u8]| {
            base64(&der_of(&key.sign(Message::external(m)).unwrap()))
        };
        let signature = sign(&key, text);
        let pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            base64(&certificate)
        );
        let body = json!({"apiVersion": "0.0.1", "kind": "hashedrekord", "spec": {
            "data": {"hash": {"algorithm": "sha256", "value": hex_sha256(text)}},
            "signature": {"content": signature, "publicKey": {"content": base64(pem.as_bytes())}},
        }})
        .to_string();
        let id = sha256(Message::external(&spki(&self.log)));
        let promise = format!(
            r#"{{"body":"{}","integratedTime":{},"logID":"{}","logIndex":0}}"#,
            base64(body.as_bytes()),
            says.time,
            hex(&id)
        );
        // A tree with this one leaf.
        let root = sha256(Message::external(&[&[0], body.as_bytes()].concat()));
        let head = format!("log.test - 1\n1\n{}\n", base64(&root));
        let line = unbase64(&sign(&self.log, head.as_bytes())).unwrap();
        let line = base64(&[&id[..4], &line].concat());
        json!({
            "verificationMaterial": {
                "certificate": {"rawBytes": base64(&certificate)},
                "tlogEntries": [{
                    "logIndex": "0",
                    "logId": {"keyId": base64(&id)},
                    "integratedTime": says.time.to_string(),
                    "inclusionPromise": {"signedEntryTimestamp": sign(&self.log, promise.as_bytes())},
                    "inclusionProof": {
                        "logIndex": "0", "hashes": [],
                        "checkpoint": {"envelope": format!("{head}\n\u{2014} log.test {line}\n")},
                    },
                    "canonicalizedBody": base64(body.as_bytes()),
                }],
            },
            "messageSignature": {"signature": signature},
        })
        .to_string()
        .into_bytes()
    }
}

#[test]
fn only_the_release_workflow_at_a_tag_is_believed() {
    let own = Own::new();
    let trusted = own.trusted();
    let right = Says::right("v1.2.0");
    let said = |says: &Says| check(b"text", &own.bundle(b"text", says), &trusted);
    assert_eq!(said(&right).unwrap().tag, "v1.2.0");
    let named = |name: &str| Says {
        name: (0x86, name.to_string()),
        ..right.clone()
    };
    let others = [
        // A branch, which everybody who may push can write to without a release.
        named(&format!("{WORKFLOW}@refs/heads/master")),
        named(&format!("{WORKFLOW}@refs/pull/7/merge")),
        named(&format!("{WORKFLOW}.old.yml@refs/tags/v1.2.0")),
        named("https://github.com/WhitehatD/crag/.github/workflows/test.yml@refs/tags/v1.2.0"),
        named("https://github.com/WhitehatD/crag2/.github/workflows/release.yml@refs/tags/v1.2.0"),
        // An address of mail that reads like it.
        Says {
            name: (0x81, format!("{WORKFLOW}@refs/tags/v1.2.0")),
            ..right.clone()
        },
        Says {
            issuer: "https://accounts.example.com",
            ..right.clone()
        },
        Says {
            runner: "self-hosted",
            ..right.clone()
        },
        // The same names, given to somebody else.
        Says {
            repository: "1197860289",
            ..right.clone()
        },
        Says {
            owner: "1",
            ..right.clone()
        },
        Says {
            usage: &[0x2b, 6, 1, 5, 5, 7, 3, 1],
            ..right.clone()
        },
    ];
    for (n, other) in others.iter().enumerate() {
        assert_eq!(said(other), Err(Error::Workflow), "{n}");
    }
    let twice = Says {
        twice: true,
        ..right.clone()
    };
    assert_eq!(said(&twice), Err(Error::Malformed));
}

#[test]
fn the_log_has_to_have_it_while_the_certificate_is_good() {
    let own = Own::new();
    let at = |time: i64| {
        let says = Says {
            time,
            ..Says::right("v1.2.0")
        };
        check(b"text", &own.bundle(b"text", &says), &own.trusted()).is_ok()
    };
    let (from, until) = (1_798_761_600, 1_798_762_200);
    assert!(at(from) && at(until));
    assert!(!at(from - 1) && !at(until + 1));
}

#[test]
fn another_authority_and_another_log_are_not_believed() {
    let (own, other) = (Own::new(), Own::new());
    let bundle = own.bundle(b"text", &Says::right("v1.2.0"));
    assert_eq!(
        check(b"text", &bundle, &Trusted::crag()),
        Err(Error::Authority)
    );
    // The same authority, and a log with another key.
    assert_eq!(check(b"text", &bundle, &other.trusted()), Err(Error::Log));
}

#[test]
fn a_time_is_read_as_certificates_write_it() {
    assert_eq!(der::utc_time(b"261227023728Z"), Some(1_798_339_048));
    assert_eq!(der::utc_time(b"700101000000Z"), Some(0));
    assert_eq!(der::utc_time(b"280229120000Z"), Some(1_835_438_400));
    for not in [
        "",
        "Z",
        "2612270237Z",
        "261327023728Z",
        "+61227023728Z",
        "261227023728",
    ] {
        assert_eq!(der::utc_time(not.as_bytes()), None, "{not}");
    }
}

// --- The owner's keys

const TEXT: &[u8] = include_bytes!("../tests/update.json");
const OWNER_PUB: &str = include_str!("../tests/keys/owner.pub");
const SPARE_PUB: &str = include_str!("../tests/keys/spare.pub");
const BY_OWNER: &str = include_str!("../tests/keys/owner.sig");
const BY_SPARE: &str = include_str!("../tests/keys/spare.sig");
const BY_OTHER: &str = include_str!("../tests/keys/other.sig");

fn signed_by(file: &str, key: &str, text: &[u8]) -> bool {
    let key = owner::Key::parse(key).unwrap();
    let found = owner::read(file.as_bytes());
    found.iter().any(|s| s.is_by(&key, text))
}

#[test]
fn what_ssh_keygen_signed_is_known() {
    assert!(signed_by(BY_OWNER, OWNER_PUB, TEXT));
    assert!(!signed_by(BY_OWNER, SPARE_PUB, TEXT));
    assert!(!signed_by(BY_OWNER, OWNER_PUB, &TEXT[1..]));
    // Several in one file, with whatever stands between.
    let all = format!("# three\n{BY_OTHER}\n{BY_SPARE}{BY_OWNER}");
    assert!(signed_by(&all, OWNER_PUB, TEXT) && signed_by(&all, SPARE_PUB, TEXT));
    // As Windows ends its lines.
    assert!(signed_by(&BY_OWNER.replace('\n', "\r\n"), OWNER_PUB, TEXT));
    // The same key, for a commit in git or with a hash that is not taken here.
    for other in [
        include_str!("../tests/keys/owner-for-git.sig"),
        include_str!("../tests/keys/owner-sha512.sig"),
        "",
        "-----BEGIN SSH SIGNATURE-----",
        "-----BEGIN SSH SIGNATURE-----\nU1NIU0lH\n-----END SSH SIGNATURE-----",
    ] {
        assert!(!signed_by(other, OWNER_PUB, TEXT), "{other}");
    }
}

/// A key in a device, and what the device signs.
struct Device(p256::SigningKey);

const ON_DEVICE: &str = "sk-ecdsa-sha2-nistp256@openssh.com";

impl Device {
    fn blob(parts: &[&[u8]]) -> Vec<u8> {
        let one = |p: &&[u8]| [&(p.len() as u32).to_be_bytes()[..], p].concat();
        parts.iter().flat_map(one).collect()
    }

    fn public(&self) -> Vec<u8> {
        let point = self.0.verifying_key();
        Device::blob(&[ON_DEVICE.as_bytes(), b"nistp256", point.as_sec1(), b"ssh:"])
    }

    fn sign(&self, text: &[u8], flags: u8) -> String {
        let hash = |b: &[u8]| sha256(Message::external(b));
        let body = Device::blob(&[b"update@crag.sh", b"", b"sha256", &hash(text)]);
        let seen = [&[flags], &7u32.to_be_bytes()[..]].concat();
        let signed = [&b"SSHSIG"[..], &body].concat();
        let signed = [&hash(b"ssh:")[..], &seen, &hash(&signed)].concat();
        let both = self.0.sign(Message::external(&signed)).unwrap();
        let number = |n: &[u8]| {
            let n: Vec<u8> = n.iter().copied().skip_while(|b| *b == 0).collect();
            let sign: &[u8] = if n[0] >= 0x80 { &[0] } else { &[] };
            [sign, &n].concat()
        };
        let both = Device::blob(&[&number(&both[..32]), &number(&both[32..])]);
        let signature = [Device::blob(&[ON_DEVICE.as_bytes(), &both]), seen].concat();
        let all = [
            &b"SSHSIG\0\0\0\x01"[..],
            &Device::blob(&[
                &self.public(),
                b"update@crag.sh",
                b"",
                b"sha256",
                &signature,
            ]),
        ];
        format!(
            "-----BEGIN SSH SIGNATURE-----\n{}\n-----END SSH SIGNATURE-----\n",
            base64(&all.concat())
        )
    }
}

#[test]
fn a_device_counts_only_when_it_knew_who_was_there() {
    let device = Device(p256::SigningKey::generate().unwrap());
    let key = format!("{ON_DEVICE} {} owner", base64(&device.public()));
    // Enough of them to meet numbers of every length.
    for _ in 0..300 {
        assert!(signed_by(&device.sign(TEXT, 0x05), &key, TEXT));
    }
    assert!(!signed_by(&device.sign(TEXT, 0x05), &key, b"another"));
    // Touched by somebody, and nobody at all.
    assert!(!signed_by(&device.sign(TEXT, 0x01), &key, TEXT));
    assert!(!signed_by(&device.sign(TEXT, 0x00), &key, TEXT));
    let other = Device(p256::SigningKey::generate().unwrap());
    assert!(!signed_by(&other.sign(TEXT, 0x05), &key, TEXT));
}

#[test]
fn a_key_is_read_only_as_what_it_says_it_is() {
    assert!(owner::Key::parse(OWNER_PUB).is_some());
    let body = OWNER_PUB.split(' ').nth(1).unwrap();
    for not in [
        "",
        "# none yet",
        "ssh-ed25519",
        "ssh-ed25519 AAAA",
        &format!("ssh-rsa {body}"),
        &format!("{ON_DEVICE} {body}"),
    ] {
        assert!(owner::Key::parse(not).is_none(), "{not}");
    }
}

// --- Two of three

/// What every test of the locks has: an authority of its own, and the two keys.
fn trust(own: &Own) -> Trust {
    Trust {
        workflow: own.trusted(),
        ..Trust::with_keys(OWNER_PUB, SPARE_PUB)
    }
}

#[test]
fn any_two_open_a_release_and_no_one_alone_does() {
    let own = Own::new();
    let trust = trust(&own);
    let bundle = own.bundle(TEXT, &Says::right("v1.2.0"));
    let both = format!("{BY_OWNER}{BY_SPARE}");
    let with = |workflow: bool, keys: &str| {
        let signed = Signatures {
            workflow: workflow.then_some(&bundle),
            keys: (!keys.is_empty()).then_some(keys.as_bytes()),
        };
        open(TEXT, signed, &trust)
    };
    let locks = |o: Result<Opened, Refused>| o.unwrap().locks;
    assert_eq!(locks(with(true, BY_OWNER)), [Lock::Workflow, Lock::Owner]);
    assert_eq!(locks(with(true, BY_SPARE)), [Lock::Workflow, Lock::Spare]);
    assert_eq!(locks(with(false, &both)), [Lock::Owner, Lock::Spare]);
    assert_eq!(locks(with(true, &both)).len(), 3);
    assert_eq!(with(true, BY_OWNER).unwrap().commit.unwrap().len(), 40);
    assert_eq!(with(false, &both).unwrap().commit, None);
    let twice = format!("{BY_OWNER}{BY_OWNER}");
    let none: Vec<Lock> = vec![];
    for (workflow, keys, had) in [
        (false, "", none.clone()),
        (false, BY_OTHER, none),
        (true, "", vec![Lock::Workflow]),
        (true, BY_OTHER, vec![Lock::Workflow]),
        (false, BY_OWNER, vec![Lock::Owner]),
        (false, BY_SPARE, vec![Lock::Spare]),
        // One key is one lock, however often it signs.
        (false, &twice, vec![Lock::Owner]),
    ] {
        match with(workflow, keys).unwrap_err() {
            Refused::Locked { open, shut } => {
                assert_eq!(open, had);
                assert_eq!(open.len() + shut.len(), 3);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn the_workflow_speaks_only_for_the_version_it_built() {
    let own = Own::new();
    let bundle = own.bundle(TEXT, &Says::right("v1.1.9"));
    let signed = Signatures {
        workflow: Some(&bundle),
        keys: Some(BY_OWNER.as_bytes()),
    };
    let said = open(TEXT, signed, &trust(&own)).unwrap_err().to_string();
    assert_eq!(
        said,
        "signed by the owner's key, and 2 of 3 are needed (GitHub's release workflow: signed for \
         v1.1.9, and this says v1.2.0; the owner's spare key: not signed)"
    );
}

#[test]
fn a_crag_without_keys_takes_nothing() {
    let own = Own::new();
    let bundle = own.bundle(TEXT, &Says::right("v1.2.0"));
    let both = format!("{BY_OWNER}{BY_SPARE}");
    let signed = Signatures {
        workflow: Some(&bundle),
        keys: Some(both.as_bytes()),
    };
    let none = Trust {
        workflow: own.trusted(),
        ..Trust::with_keys("# none yet", "# none yet")
    };
    assert!(!none.is_whole() && open(TEXT, signed, &none).is_err());
    // One key for both is one.
    let one = Trust::with_keys(OWNER_PUB, OWNER_PUB);
    assert!(!one.is_whole() && one.keys.len() == 1);
    assert!(Trust::with_keys(OWNER_PUB, SPARE_PUB).is_whole());
}

// --- update.json

#[test]
fn versions_are_in_order() {
    let v = |t: &str| Version::parse(t).unwrap();
    let order = [
        "0.9.9",
        "1.0.0-alpha.1",
        "1.0.0",
        "1.1.9",
        "1.1.10",
        "1.2.0-rc.1",
        "1.2.0",
        "10.0.0",
    ];
    for pair in order.windows(2) {
        assert!(v(pair[0]) < v(pair[1]), "{pair:?}");
    }
    assert!(v("1.2.0").is_whole() && !v("1.2.0-rc.1").is_whole());
    assert_eq!(v("1.2.0").to_string(), "1.2.0");
    for not in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "v1.2.3",
        "1.2.x",
        "01.2.3",
        "1.2.3-",
        "1.2.3-a/b",
        "1.2.99999999999",
    ] {
        assert_eq!(Version::parse(not), None, "{not}");
    }
}

#[test]
fn a_file_that_names_something_else_than_a_file_beside_it_is_refused() {
    let hash = "0".repeat(64);
    let with = |file: &str, size: u64, hash: &str| {
        let program = json!({
            "file": file, "size": size, "sha256": hash, "program_size": 1, "program_sha256": hash,
        });
        let text = json!({
            "format": 1, "version": "1.2.0", "from": "1.2.0", "programs": {"x": program},
        });
        read_unchecked(text.to_string().as_bytes()).map(|r| r.programs.len())
    };
    assert_eq!(
        with("crag-v1.2.0-x86_64-pc-windows-msvc.zst", 7, &hash),
        Ok(1)
    );
    for file in ["", "../crag", "a/b", "a\\b", ".hidden", "http://x", "a b"] {
        assert_eq!(with(file, 7, &hash), Err(Refused::Malformed), "{file}");
    }
    assert_eq!(with("a", 1 << 40, &hash), Err(Refused::Malformed));
    assert_eq!(with("a", 7, "00"), Err(Refused::Malformed));
}

#[test]
fn a_kind_of_file_this_crag_does_not_know_is_said_to_be_newer() {
    let read = |text: &str| read_unchecked(text.as_bytes()).unwrap_err();
    assert_eq!(read(r#"{"format":2,"anything":1}"#), Refused::Newer);
    assert_eq!(read(r#"{"format":1}"#), Refused::Malformed);
    assert_eq!(read("<html>"), Refused::Malformed);
    let before = r#"{"format":1,"version":"1.2.0-rc.1","from":"1.2.0","programs":{}}"#;
    assert_eq!(read(before), Refused::Malformed);
}
