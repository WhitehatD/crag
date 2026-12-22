//! Witnesses: cosignatures, the policy that asks for them, the protocol and
//! the state behind it.

mod common;

use common::{cosign, forked, grow, log_key, log_of, log_signer};
use common::{witness, witness_key, witness_signer, TempDir};
use crag_crypto::ed25519::{SigningKey, VerifyingKey};
use crag_crypto::encoding::{base64, hex, unbase64, unhex};
use crag_crypto::{sha256, Message};
use crag_tlog::log::Head;
use crag_tlog::note::VerifierKey;
use crag_tlog::witness::{read_answer, router, Error, Signer, Witness};
use crag_tlog::{Checkpoint, Cosigned, Policy, Tree, WitnessKey};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::sync::Mutex;

/// The witness of torchwood's tests, and its key as they give it.
const LITEWITNESS_SEED: &str = "31ffc2116ecbe003acaa800ab70757bd7d53206e3febef6a6d0796d95530b34f";
const LITEWITNESS: &str =
    "example.com/witness+10a1c019+BGSEitir7W6FmBs7OHWyUrh2frtLAvcDrKOx5xu9ao5Q";
const SIGSUM_LOG: &str =
    "sigsum.org/v1/tree/4d6d8825a6bb689d459628312889dfbb0bcd41b5211d9e1ce768b0ff0309e562";
const SIGSUM_LOG_KEY: &str = "ffdc2d4d98e4124d3feaf788c0c2f9abfd796083d1f0495437f302ec79cf100f";

fn litewitness(dir: &TempDir) -> Witness {
    let seed = unhex(LITEWITNESS_SEED).unwrap().try_into().unwrap();
    let signer = Signer::new("example.com/witness", SigningKey::from_seed(&seed).unwrap());
    let signer = signer.unwrap();
    assert_eq!(signer.verifier_key().to_string(), LITEWITNESS);
    let log = unhex(SIGSUM_LOG_KEY).unwrap().try_into().unwrap();
    let log = VerifierKey::new(SIGSUM_LOG, VerifyingKey::from_bytes(&log).unwrap()).unwrap();
    Witness::create(dir.0.join("state"), signer, vec![log]).unwrap()
}

/// The requests torchwood tests its witness with, in order, and the answer to
/// each: the status, and the size a conflict gives.
fn litewitness_script() -> Vec<(&'static str, u16, Option<u64>)> {
    let script = include_str!("vectors/litewitness.hurl");
    let steps = script.split("POST http://localhost:7380/add-checkpoint\n```\n");
    let steps = steps.skip(1).map(|step| {
        let (body, answer) = step.split_once("```\nHTTP ").unwrap();
        let size = answer.split_once("body == \"").map(|(_, rest)| {
            let (size, _) = rest.split_once("\\n\"").unwrap();
            size.parse().unwrap()
        });
        (body, answer[..3].parse().unwrap(), size)
    });
    steps.collect()
}

#[test]
fn a_witness_answers_as_torchwoods_does() {
    let dir = TempDir::new();
    let witness = litewitness(&dir);
    let script = litewitness_script();
    let statuses: Vec<u16> = script.iter().map(|(_, status, _)| *status).collect();
    assert_eq!(
        statuses,
        [200, 403, 404, 422, 422, 200, 409, 200, 409, 400, 400]
    );
    // One signature is spoiled in a way that also makes it bad base64, which Go
    // reads and the specification says to refuse. That is a 400 here; spoiled
    // in its last byte it is the 403 of the script.
    let spoiled = witness.add_checkpoint(script[1].0.as_bytes(), 1_700_000_000);
    assert_eq!(spoiled.unwrap_err().status(), 400);
    for (body, status, size) in script {
        let body = &body.replace("WVrx6gx=", "WVrx6gw=");
        match witness.add_checkpoint(body.as_bytes(), 1_700_000_000) {
            Ok(line) => {
                assert_eq!(status, 200, "{body}");
                assert!(line.starts_with("— example.com/witness "));
            }
            Err(error) => {
                assert_eq!(error.status(), status, "{body}");
                let conflict = match error {
                    Error::Conflict(last) => Some(last),
                    _ => None,
                };
                assert_eq!(conflict, size);
            }
        }
    }
}

/// What torchwood (at `7ab3d248`) signs with that key for the first of those
/// checkpoints at 1797908030.
#[test]
fn a_cosignature_is_the_one_go_makes() {
    let line = "— example.com/witness EKHAGQAAAABrKeY+nTy0GcgD/Fs3zeerMAk5hEzF7Z0f/HwTb3J/C4lTUl08rRaHh9bwrpApPR3EaVeTROLFozQ59EJAsUF7XX1+AA==\n";
    let dir = TempDir::new();
    let (body, ..) = litewitness_script()[0];
    let made = litewitness(&dir).add_checkpoint(body.as_bytes(), 1_797_908_030);
    assert_eq!(made.unwrap(), line);
}

fn times(cosigned: &Cosigned) -> Vec<(&str, u64)> {
    let all = cosigned.cosignatures.iter();
    all.map(|c| (c.witness.as_str(), c.time)).collect()
}

fn quorum(needed: usize, found: usize) -> crag_tlog::Error {
    crag_tlog::Error::Quorum { needed, found }
}

/// A public log and the policy torchwood ships for it, 2 of 3 witnesses. The
/// checkpoint is the one it served on 22 December 2026.
#[test]
fn a_public_log_and_its_witnesses_verify() {
    let note = include_str!("vectors/geomys_keyserver.txt");
    let log = "keyserver.geomys.org+16b31509+ARLJ+pmTj78HzTeBj04V+LVfB+GFAQyrg54CRIju7Nn8";
    let log: VerifierKey = log.parse().unwrap();
    let witnesses = [
        "transparency.dev/DEV:witness-little-garden+d8042a87+BCtusOxINQNUTN5Oj8HObRkh2yHf/MwYaGX4CPdiVEPM",
        "witness.stagemole.eu+67f7aea0+BEqSG3yu9YrmcM3BHvQYTxwFj3uSWakQepafafpUqklv",
        "witness.navigli.sunlight.geomys.org+a3e00fe2+BNy/co4C1Hn1p+INwJrfUlgz7W55dSZReusH/GhUhJ/G",
    ];
    let policy = |quorum| {
        let witnesses = witnesses.iter().map(|key| key.parse().unwrap()).collect();
        Policy::new(quorum, witnesses).unwrap()
    };
    let cosigned = policy(2).check(note.as_bytes(), &log).unwrap();
    assert_eq!(cosigned.checkpoint.tree.size, 87);
    assert_eq!(
        times(&cosigned),
        [
            ("witness.navigli.sunlight.geomys.org", 1_797_905_870),
            ("transparency.dev/DEV:witness-little-garden", 1_797_905_870)
        ]
    );
    let refused = policy(3).check(note.as_bytes(), &log);
    assert_eq!(refused, Err(quorum(3, 2)));
}

fn public(seed: u8) -> VerifyingKey {
    SigningKey::from_seed(&[seed; 32]).unwrap().verifying_key()
}

#[test]
fn a_witness_key_is_not_a_log_key() {
    // transparency-dev/formats, TestCoSigV1NewVerifier.
    let vkey = "remora.n621.de+da77ade7+BOvN63jn/bLvkieywe8R6UYAtVtNbZpXh34x7onlmtw2";
    assert_eq!(vkey.parse::<WitnessKey>().unwrap().to_string(), vkey);
    let refused = Err(crag_tlog::Error::Malformed("verifier key"));
    assert_eq!(vkey.parse::<VerifierKey>(), refused);
    assert!(log_key().to_string().parse::<WitnessKey>().is_err());
    // One name and one public key have another key id for each kind.
    let log = VerifierKey::new("a", public(1)).unwrap().to_string();
    let witness = WitnessKey::new("a", public(1)).unwrap().to_string();
    assert_ne!(log[..10], witness[..10]);
}

#[test]
fn a_policy_names_each_witness_once() {
    let keys = |numbers: &[u8]| numbers.iter().map(|n| witness_key(*n)).collect();
    assert!(Policy::new(0, vec![]).is_ok());
    assert!(Policy::new(2, keys(&[1, 2])).is_ok());
    let refused = Err(crag_tlog::Error::Policy);
    assert_eq!(Policy::new(3, keys(&[1, 2])), refused);
    assert_eq!(Policy::new(1, vec![]), refused);
    assert_eq!(Policy::new(1, keys(&[1, 2, 1])), refused);

    // One key under two names: a cosignature under the one is as good under
    // the other, and would count twice.
    let alias = WitnessKey::new("alias.example", public(101)).unwrap();
    assert_eq!(alias.to_string()[23..], witness_key(1).to_string()[20..]);
    assert_eq!(Policy::new(2, vec![witness_key(1), alias]), refused);
    // Two keys under one name.
    let second = WitnessKey::new("w1.example", public(1)).unwrap();
    assert_eq!(Policy::new(2, vec![witness_key(1), second]), refused);
}

/// A checkpoint of 5 leaves, cosigned by witnesses 1 to 3 at 101, 102 and 103.
fn cosigned_by_three(dir: &TempDir) -> String {
    let (log, head) = log_of(5);
    (1..=3).fold(head.note, |note, n| {
        cosign(&log, (&witness(dir, n), n), 0, &note, 100 + u64::from(n)).unwrap()
    })
}

#[test]
fn a_checkpoint_needs_its_log_and_a_quorum() {
    let dir = TempDir::new();
    let all = cosigned_by_three(&dir);
    let check = |note: &str, quorum: usize, witnesses: &[u8]| {
        let witnesses = witnesses.iter().map(|n| witness_key(*n)).collect();
        let policy = Policy::new(quorum, witnesses).unwrap();
        policy.check(note.as_bytes(), &log_key())
    };
    let cosigned = check(&all, 2, &[1, 2, 3]).unwrap();
    assert_eq!(cosigned.checkpoint.tree, log_of(5).1.tree);
    let three = [
        ("w1.example", 101),
        ("w2.example", 102),
        ("w3.example", 103),
    ];
    assert_eq!(times(&cosigned), three);
    for (quorum, time) in [(0, None), (1, Some(101)), (2, Some(102)), (3, Some(103))] {
        let cosigned = check(&all, quorum, &[1, 2, 3]).unwrap();
        assert_eq!(cosigned.time(), time);
    }

    // Each choice of the four signature lines, the log's first.
    let (text, lines) = all.split_once("\n\n").unwrap();
    let lines: Vec<&str> = lines.split_inclusive('\n').collect();
    assert_eq!(lines.len(), 4);
    for choice in 1..16_usize {
        let chosen = (0..4).filter(|i| choice >> i & 1 == 1);
        let chosen: String = chosen.map(|i| lines[i]).collect();
        let note = format!("{text}\n\n{chosen}");
        let (by_log, found) = (choice & 1 == 1, (choice >> 1).count_ones() as usize);
        for needed in 0..=3 {
            match check(&note, needed, &[1, 2, 3]) {
                Ok(cosigned) => {
                    assert!(by_log && found >= needed);
                    assert_eq!(cosigned.cosignatures.len(), found);
                }
                Err(crag_tlog::Error::Unsigned) => assert!(!by_log),
                Err(error) => {
                    assert!(by_log && found < needed);
                    assert_eq!(error, quorum(needed, found));
                }
            }
        }
    }

    // Witnesses nobody asked about do not count.
    let one = check(&all, 1, &[1, 4]).unwrap();
    assert_eq!(times(&one), [("w1.example", 101)]);
    assert_eq!(check(&all, 2, &[1, 4]), Err(quorum(2, 1)));
    let none = check(&all, 0, &[]).unwrap();
    assert_eq!((none.cosignatures.len(), none.time()), (0, None));
}

#[test]
fn a_false_cosignature_spoils_the_checkpoint() {
    let dir = TempDir::new();
    let all = cosigned_by_three(&dir);
    let policy = Policy::new(1, vec![witness_key(1), witness_key(2)]).unwrap();
    let check = |note: &str| policy.check(note.as_bytes(), &log_key());
    assert!(check(&all).is_ok());

    let line = all.lines().find(|line| line.starts_with("— w1.")).unwrap();
    let encoded = line.rsplit_once(' ').unwrap().1;
    let bytes = unbase64(encoded).unwrap();
    let with = |bytes: &[u8]| all.replace(encoded, &base64(bytes));
    let false_one = Err(crag_tlog::Error::Signature(witness_key(1).to_string()));
    // Each byte of the time and of the signature.
    for i in 4..bytes.len() {
        let mut bytes = bytes.clone();
        bytes[i] ^= 1;
        assert_eq!(check(&with(&bytes)), false_one, "{i}");
    }
    for cut in [5, 11, 12, 75] {
        assert_eq!(check(&with(&bytes[..cut])), false_one, "{cut}");
    }
    assert_eq!(check(&with(&[&bytes[..], &[0]].concat())), false_one);
    // A plain signature of the text where a cosignature belongs.
    let text = &all[..all.find("\n\n").unwrap() + 1];
    let plain = SigningKey::from_seed(&[101; 32]).unwrap();
    let plain = plain.sign(Message::external(text.as_bytes()));
    assert_eq!(check(&with(&[&bytes[..12], &plain].concat())), false_one);
    // With another key id it is somebody else's.
    let mut other = bytes.clone();
    other[0] ^= 1;
    let others = check(&with(&other)).unwrap();
    assert_eq!(times(&others), [("w2.example", 102)]);
    // The same line twice.
    let refused = Err(crag_tlog::Error::Malformed("checkpoint"));
    assert_eq!(check(&format!("{all}{line}\n")), refused);
}

/// The files a witness keeps, without its locks.
fn state(dir: &TempDir) -> Vec<(String, Vec<u8>)> {
    let mut files = dir.files();
    files.retain(|(path, _)| !path.ends_with(".lock"));
    files
}

#[test]
fn a_witness_never_goes_back_or_aside() {
    let dir = TempDir::new();
    let one = witness(&dir, 1);
    let one = (&one, 1);
    let (log, _) = log_of(0);
    let at_10 = grow(&log, 10);
    let at_20 = grow(&log, 20);
    cosign(&log, one, 0, &at_10.note, 100).unwrap();
    cosign(&log, one, 10, &at_20.note, 101).unwrap();
    let before = state(&dir);

    // Back, whatever size the request starts from.
    for old in [0, 5, 10] {
        let refused = cosign(&log, one, old, &at_10.note, 102);
        assert!(matches!(refused, Err(Error::Conflict(20))), "{old}");
    }
    let back = format!("old 20\n\n{}", at_10.note);
    let refused = one.0.add_checkpoint(back.as_bytes(), 102);
    assert!(matches!(refused, Err(Error::Malformed)));

    // Aside: another history under the same key, of the same size or a larger,
    // with the proof that log makes for it.
    for from in [0, 7, 19] {
        for size in [20, 21, 32, 40] {
            let (other, head) = forked(from, size);
            let refused = cosign(&other, one, 20, &head.note, 102);
            assert!(matches!(refused, Err(Error::Inconsistent)), "{from} {size}");
        }
    }
    // Forward, with the proof changed, cut, lengthened or left out.
    let at_30 = grow(&log, 30);
    let request = log.witness_request(20, &at_30.note).unwrap();
    let (proof, note) = request.split_once("\n\n").unwrap();
    let lines: Vec<&str> = proof.split('\n').skip(1).collect();
    assert!(lines.len() > 2);
    for wrong in [
        Vec::new(),
        lines[1..].to_vec(),
        lines[..lines.len() - 1].to_vec(),
        lines.iter().rev().copied().collect(),
        [&lines[..], &lines[..1]].concat(),
    ] {
        let wrong: String = wrong.iter().map(|line| format!("{line}\n")).collect();
        let body = format!("old 20\n{wrong}\n{note}");
        let refused = one.0.add_checkpoint(body.as_bytes(), 102);
        assert!(matches!(refused, Err(Error::Inconsistent)));
    }
    assert_eq!(state(&dir), before);

    // The same tree again, and then the next.
    let again = cosign(&log, one, 20, &at_20.note, 103).unwrap();
    let own = Policy::new(1, vec![witness_key(1)]).unwrap();
    let again = own.check(again.as_bytes(), &log_key()).unwrap();
    assert_eq!(again.time(), Some(103));
    cosign(&log, one, 20, &at_30.note, 104).unwrap();
}

/// A request for the empty tree of a log with this name and key.
fn empty_log(name: &str, seed: u8) -> String {
    let checkpoint = Checkpoint {
        tree: Tree::empty(),
        extensions: Vec::new(),
    };
    let key = SigningKey::from_seed(&[seed; 32]).unwrap();
    let signer = crag_tlog::note::Signer::new(name, key).unwrap();
    format!("old 0\n\n{}", checkpoint.sign(&signer).unwrap())
}

#[test]
fn a_witness_answers_only_for_logs_it_knows() {
    let dir = TempDir::new();
    let witness = witness(&dir, 1);
    let ask = |body: &str| witness.add_checkpoint(body.as_bytes(), 1);
    assert!(matches!(
        ask(&empty_log("other", 7)),
        Err(Error::UnknownLog)
    ));
    assert!(matches!(
        ask(&empty_log("log.example", 8)),
        Err(Error::Unsigned)
    ));
    // Signed with the log's key under another name.
    let body = empty_log("other", 7).replacen("other", "log.example", 1);
    assert!(matches!(ask(&body), Err(Error::Unsigned)));
    assert!(ask(&empty_log("log.example", 7)).is_ok());
}

/// torchwood, `internal/witness/witness_test.go`, TestZeroSize.
#[test]
fn trees_of_no_leaves() {
    let (empty, one) = (Tree::empty().root, log_of(1).1.tree.root);
    // The size known, the old one, the new one, its root, proof lines, status.
    for (known, old, new, root, proof, status) in [
        (0, 0, 0, empty, 0, 200),
        (0, 0, 0, one, 0, 422),
        (0, 0, 0, [0; 32], 0, 422),
        (0, 0, 0, empty, 1, 422),
        (0, 0, 1, one, 0, 200),
        (0, 0, 1, one, 1, 422),
        (1, 0, 1, one, 1, 409),
        (1, 1, 0, empty, 0, 400),
    ] {
        let dir = TempDir::new();
        let witness = witness(&dir, 1);
        let body = |old: u64, size, root, proof: usize| {
            let checkpoint = Checkpoint {
                tree: Tree { size, root },
                extensions: Vec::new(),
            };
            let note = checkpoint.sign(&log_signer()).unwrap();
            let proof = format!("{}\n", base64(&one)).repeat(proof);
            format!("old {old}\n{proof}\n{note}")
        };
        if known == 1 {
            let first = body(0, 1, one, 0);
            witness.add_checkpoint(first.as_bytes(), 1).unwrap();
        }
        let answer = witness.add_checkpoint(body(old, new, root, proof).as_bytes(), 1);
        let answered = answer.map_or_else(|e| e.status(), |_| 200);
        assert_eq!(answered, status, "{known} {old} {new} {proof}");
    }
}

#[test]
fn what_is_not_a_request_is_refused() {
    let dir = TempDir::new();
    let one = witness(&dir, 1);
    let note = log_of(3).1.note;
    let hash = format!("{}\n", base64(&[1; 32]));
    let before = state(&dir);
    let ask = |body: &[u8]| one.add_checkpoint(body, 1);
    for bad in [
        String::new(),
        "old 0\n".to_owned(),
        note.clone(),
        format!("old 0\n{note}"),
        format!("\n{note}"),
        format!("old \n\n{note}"),
        format!("old 00\n\n{note}"),
        format!("old -1\n\n{note}"),
        format!("old +0\n\n{note}"),
        format!("old  0\n\n{note}"),
        format!("Old 0\n\n{note}"),
        format!("old 0\r\n\r\n{note}"),
        format!("old 18446744073709551616\n\n{note}"),
        format!("old 0\nnot a hash\n\n{note}"),
        format!("old 0\n{}\n\n{note}", base64(&[1; 31])),
        format!("old 0\n{}\n\n{note}", hash.trim_end().trim_end_matches('=')),
        // One line more than a client may send.
        format!("old 0\n{}\n{note}", hash.repeat(64)),
        format!("old 0\n\n{}", note.trim_end()),
        format!("old 0\n\n{}", &note[..note.find("\n\n").unwrap() + 1]),
    ] {
        let refused = ask(bad.as_bytes());
        assert!(matches!(refused, Err(Error::Malformed)), "{bad:?}");
    }
    assert_eq!(state(&dir), before);
    let mut bytes = format!("old 0\n\n{note}").into_bytes();
    bytes.push(0xff);
    assert!(matches!(ask(&bytes), Err(Error::Malformed)));
    let most = format!("old 0\n{}\n{note}", hash.repeat(63));
    assert!(matches!(ask(most.as_bytes()), Err(Error::Inconsistent)));
    assert_eq!(state(&dir), before);
}

/// The path of the log's checkpoint at a witness.
fn origin_hash() -> String {
    hex(&sha256(Message::external(b"log.example")))
}

#[test]
fn a_witness_keeps_and_serves_only_what_it_checked() {
    let dir = TempDir::new();
    let one = witness(&dir, 1);
    assert_eq!(one.checkpoint(&origin_hash()).unwrap(), None);
    for path in ["", "log.example", "..", "../witness"] {
        assert_eq!(one.checkpoint(path).unwrap(), None);
    }
    // Another's signature, and one that is nobody's, sent along.
    let (log, head) = log_of(4);
    let sent = cosign(&log, (&witness(&dir, 2), 2), 0, &head.note, 100).unwrap();
    let sent = format!("old 0\n\n{sent}— junk.example {}\n", base64(&[0; 72]));
    let line = one.add_checkpoint(sent.as_bytes(), 101).unwrap();
    let served = one.checkpoint(&origin_hash()).unwrap();
    assert_eq!(served, Some(format!("{}{line}", head.note)));
}

#[test]
fn a_witness_remembers_across_starts() {
    let dir = TempDir::new();
    let (log, head) = log_of(10);
    cosign(&log, (&witness(&dir, 1), 1), 0, &head.note, 100).unwrap();
    let place = dir.0.join("w1");
    let open = |n, logs| Witness::open(&place, witness_signer(n), logs);

    // A write that a stop cut short leaves the last whole one.
    fs::write(place.join(origin_hash()).join(".checkpoint"), "log.ex").unwrap();
    let one = open(1, vec![log_key()]).unwrap();
    let (other, aside) = forked(3, 12);
    let refused = cosign(&other, (&one, 1), 10, &aside.note, 101);
    assert!(matches!(refused, Err(Error::Inconsistent)));
    let refused = cosign(&log, (&one, 1), 0, &head.note, 101);
    assert!(matches!(refused, Err(Error::Conflict(10))));

    // Left out for one start, the log is not forgotten.
    let none = open(1, vec![]).unwrap();
    let refused = cosign(&log, (&none, 1), 10, &head.note, 101);
    assert!(matches!(refused, Err(Error::UnknownLog)));
    let one = open(1, vec![log_key()]).unwrap();
    let refused = cosign(&log, (&one, 1), 0, &head.note, 101);
    assert!(matches!(refused, Err(Error::Conflict(10))));
    let next = grow(&log, 11);
    cosign(&log, (&one, 1), 10, &next.note, 101).unwrap();

    // The state is one witness's, is started once, and is not started anew
    // where it went missing.
    assert!(matches!(open(2, vec![]), Err(Error::NoWitness)));
    let again = Witness::create(&place, witness_signer(1), vec![]);
    assert!(matches!(again, Err(Error::Exists)));
    let empty = dir.0.join("empty");
    fs::create_dir(&empty).unwrap();
    for place in [empty, dir.0.join("nowhere")] {
        let lost = Witness::open(&place, witness_signer(1), vec![log_key()]);
        assert!(matches!(lost, Err(Error::NoWitness)));
        assert!(!place.join(origin_hash()).exists());
    }
    let twice = open(1, vec![log_key(), log_key()]);
    assert!(matches!(twice, Err(Error::TwoKeys(name)) if name == "log.example"));
}

#[test]
fn a_witness_with_damaged_state_cosigns_nothing() {
    let dir = TempDir::new();
    let one = witness(&dir, 1);
    let (log, head) = log_of(4);
    cosign(&log, (&one, 1), 0, &head.note, 100).unwrap();
    let file = dir.0.join("w1").join(origin_hash()).join("checkpoint");
    let good = fs::read(&file).unwrap();
    let next = grow(&log, 6);
    let mut damaged: Vec<Vec<u8>> = (0..good.len())
        .map(|i| {
            let mut bad = good.clone();
            bad[i] ^= 1;
            bad
        })
        .collect();
    damaged.push(good[..good.len() / 2].to_vec());
    damaged.push(Vec::new());
    // One the log signed and this witness never saw.
    damaged.push(log_of(5).1.note.into_bytes());
    for (i, bad) in damaged.iter().enumerate() {
        fs::write(&file, bad).unwrap();
        for old in [0, 4, 5] {
            let refused = cosign(&log, (&one, 1), old, &next.note, 101).unwrap_err();
            assert!(matches!(refused, Error::Damaged(..)), "{i}: {refused}");
            assert_eq!(refused.status(), 500);
        }
        assert!(one.checkpoint(&origin_hash()).is_err());
        assert_eq!(&fs::read(&file).unwrap(), bad);
    }
    fs::write(&file, &good).unwrap();
    cosign(&log, (&one, 1), 4, &next.note, 101).unwrap();
}

/// The state of one log goes missing and the rest stays. That log is not new:
/// the witness would cosign a history that contradicts the one it cosigned.
#[test]
fn a_witness_that_lost_a_log_does_not_start_it_again() {
    let (other, aside) = forked(3, 12);
    for cosigned in [true, false] {
        for whole_directory in [true, false] {
            let dir = TempDir::new();
            let one = witness(&dir, 1);
            let (log, head) = log_of(10);
            if cosigned {
                cosign(&log, (&one, 1), 0, &head.note, 100).unwrap();
            }
            let place = dir.0.join("w1");
            let lost = place.join(origin_hash());
            match whole_directory {
                true => fs::remove_dir_all(&lost).unwrap(),
                false => fs::remove_file(lost.join("checkpoint")).unwrap(),
            }
            let before = state(&dir);
            let open = |logs| Witness::open(&place, witness_signer(1), logs).unwrap();
            // As it runs, started again, and started again after a start without
            // the log.
            let again = open(vec![log_key()]);
            open(vec![]);
            for one in [one, again, open(vec![log_key()])] {
                for old in [0, 10] {
                    let refused = cosign(&other, (&one, 1), old, &aside.note, 101);
                    assert!(matches!(refused, Err(Error::Damaged(..))), "{old}");
                }
                assert!(matches!(
                    one.checkpoint(&origin_hash()),
                    Err(Error::Damaged(..))
                ));
            }
            assert_eq!(state(&dir), before);
        }
    }
}

/// `w1.example`'s record: its key, and the logs it was started for.
fn record(dir: &TempDir) -> Vec<String> {
    let record = fs::read_to_string(dir.0.join("w1/witness")).unwrap();
    record.lines().map(str::to_owned).collect()
}

#[test]
fn a_witness_records_each_log_it_is_started_for() {
    let dir = TempDir::new();
    let open = |logs| Witness::open(dir.0.join("w1"), witness_signer(1), logs).unwrap();
    let one = witness(&dir, 1);
    assert_eq!(record(&dir), [&witness_key(1).to_string(), "log.example"]);
    let (log, head) = log_of(10);
    cosign(&log, (&one, 1), 0, &head.note, 100).unwrap();

    // Eight processes start at once, each with a log of its own besides.
    let names: Vec<String> = (0..8).map(|n| format!("log{n}.example")).collect();
    std::thread::scope(|scope| {
        for name in &names {
            let logs = vec![log_key(), VerifierKey::new(name, public(1)).unwrap()];
            scope.spawn(move || open(logs));
        }
    });
    let mut recorded = record(&dir).split_off(2);
    recorded.sort();
    assert_eq!(recorded, names);

    // An older record put back: a log it does not have is put on it again, and
    // keeps its checkpoint.
    let key = format!("{}\n", witness_key(1));
    fs::write(dir.0.join("w1/witness"), key).unwrap();
    let one = open(vec![log_key()]);
    assert_eq!(record(&dir)[1..], ["log.example"]);
    let (other, aside) = forked(3, 12);
    let refused = cosign(&other, (&one, 1), 0, &aside.note, 101);
    assert!(matches!(refused, Err(Error::Conflict(10))));
}

/// Whatever stops `create`, the directory is as good as new or holds a witness.
#[test]
fn a_witness_half_created_is_none() {
    let dir = TempDir::new();
    let place = dir.0.join("w1");
    let create = || Witness::create(&place, witness_signer(1), vec![log_key()]);
    let open = || Witness::open(&place, witness_signer(1), vec![log_key()]);
    // The record cannot be written: a directory is in the way.
    let unfinished = place.join(".witness");
    fs::create_dir_all(&unfinished).unwrap();
    assert!(matches!(create(), Err(Error::State(_))));
    assert!(matches!(open(), Err(Error::NoWitness)));
    // The machine stopped with half of it written.
    fs::remove_dir(&unfinished).unwrap();
    fs::write(&unfinished, "w1.exam").unwrap();
    assert!(matches!(open(), Err(Error::NoWitness)));
    let one = create().unwrap();

    let (log, head) = log_of(4);
    cosign(&log, (&one, 1), 0, &head.note, 100).unwrap();
    assert!(matches!(create(), Err(Error::Exists)));
    let refused = cosign(&log, (&open().unwrap(), 1), 0, &head.note, 101);
    assert!(matches!(refused, Err(Error::Conflict(4))));
}

/// Whatever stops the start of a log, it can be started again: nothing was
/// cosigned for it, and what is left is not taken for a checkpoint.
#[test]
fn a_log_half_started_can_be_started_again() {
    let dir = TempDir::new();
    let place = dir.0.join("w1");
    let open = |logs| Witness::open(&place, witness_signer(1), logs);
    Witness::create(&place, witness_signer(1), vec![]).unwrap();
    let state = place.join(origin_hash());
    let (log, head) = log_of(4);

    // The first write for the log fails: a directory is in the way.
    let unfinished = state.join(".checkpoint");
    fs::create_dir_all(&unfinished).unwrap();
    for _ in 0..2 {
        assert!(matches!(open(vec![log_key()]), Err(Error::State(_))));
        assert!(!state.join("checkpoint").exists());
        assert_eq!(record(&dir).len(), 1);
    }
    fs::remove_dir(&unfinished).unwrap();

    // The machine stopped before that write, with nothing or half of it
    // written, or after it and before the log was on record.
    let key = format!("{}\n", witness_key(1));
    for left in [
        None,
        Some((".checkpoint", "")),
        Some((".checkpoint", "nothing cos")),
        Some(("checkpoint", "nothing cosigned yet\n")),
    ] {
        fs::remove_dir_all(&state).unwrap();
        fs::write(place.join("witness"), &key).unwrap();
        fs::create_dir(&state).unwrap();
        if let Some((file, half)) = left {
            fs::write(state.join(file), half).unwrap();
        }
        let one = open(vec![log_key()]).unwrap();
        assert_eq!(record(&dir)[1..], ["log.example"]);
        assert_eq!(one.checkpoint(&origin_hash()).unwrap(), None);
        cosign(&log, (&one, 1), 0, &head.note, 100).unwrap();
    }
}

#[test]
fn a_witness_does_not_cosign_with_its_clock_set_back() {
    let dir = TempDir::new();
    let one = witness(&dir, 1);
    let (log, head) = log_of(4);
    cosign(&log, (&one, 1), 0, &head.note, 100).unwrap();
    let next = grow(&log, 5);
    let refused = cosign(&log, (&one, 1), 4, &next.note, 99);
    assert!(matches!(refused, Err(Error::Clock)));
    cosign(&log, (&one, 1), 4, &next.note, 100).unwrap();
}

/// torchwood, TestRace, with more of everything: two witnesses on one
/// directory, as two processes would be, and many requests at once.
#[test]
fn requests_at_once_do_not_take_a_log_back() {
    let dir = TempDir::new();
    let first = witness(&dir, 1);
    let second = Witness::open(dir.0.join("w1"), witness_signer(1), vec![log_key()]).unwrap();
    let (log, _) = log_of(0);
    let heads: Vec<Head> = (0..=40).map(|size| grow(&log, size)).collect();

    // The steps from one size to a larger that were cosigned.
    let steps = Mutex::new(BTreeMap::new());
    std::thread::scope(|scope| {
        for thread in 0..8 {
            let (log, heads, steps) = (&log, &heads, &steps);
            let witness = if thread % 2 == 0 { &first } else { &second };
            scope.spawn(move || {
                let mut old = 0;
                while old < 40 {
                    let new = (old + 1 + thread % 3).min(40);
                    let note = &heads[new as usize].note;
                    match cosign(log, (witness, 1), old, note, 100) {
                        Ok(_) => {
                            let before = steps.lock().unwrap().insert(old, new);
                            assert_eq!(before, None, "two checkpoints after {old}");
                            old = new;
                        }
                        Err(Error::Conflict(size)) => {
                            assert!(size > old, "back to {size} from {old}");
                            old = size;
                        }
                        Err(e) => panic!("{e}"),
                    }
                }
            });
        }
    });
    // One chain, each from where the last ended.
    let mut at = 0;
    for (old, new) in steps.into_inner().unwrap() {
        assert_eq!(old, at);
        at = new;
    }
    assert_eq!(at, 40);
}

#[test]
fn an_answer_is_checked_before_it_is_used() {
    let dir = TempDir::new();
    let (log, head) = log_of(5);
    let note = head.note.as_str();
    let read = |note: &str, status, body: &str| {
        read_answer(note, &witness_key(1), status, body.as_bytes())
    };
    type Expected = fn(&Error) -> bool;
    let refusals: [(u16, &str, Expected); 11] = [
        (400, "x", |e| matches!(e, Error::Malformed)),
        (403, "", |e| matches!(e, Error::Unsigned)),
        (404, "", |e| matches!(e, Error::UnknownLog)),
        (409, "7\n", |e| matches!(e, Error::Conflict(7))),
        (409, "7", |e| matches!(e, Error::Answer(409))),
        (409, "07\n", |e| matches!(e, Error::Answer(409))),
        (409, "", |e| matches!(e, Error::Answer(409))),
        (422, "", |e| matches!(e, Error::Inconsistent)),
        (500, "", |e| matches!(e, Error::Answer(500))),
        (302, "", |e| matches!(e, Error::Answer(302))),
        (200, "", |e| matches!(e, Error::Cosignature(_))),
    ];
    for (status, body, expected) in refusals {
        let error = read(note, status, body).unwrap_err();
        assert!(expected(&error), "{status} {body}: {error}");
    }

    // The lines of two witnesses, each asked on its own.
    let line = |n: u8, time| {
        let cosigned = cosign(&log, (&witness(&dir, n), n), 0, note, time).unwrap();
        cosigned.strip_prefix(note).unwrap().to_owned()
    };
    let (one, two) = (line(1, 101), line(2, 102));
    assert_eq!(read(note, 200, &one).unwrap(), format!("{note}{one}"));
    // Another witness's beside it is left out, and does not do instead of it.
    let both = format!("{two}{one}");
    assert_eq!(read(note, 200, &both).unwrap(), format!("{note}{one}"));
    let missing = read(note, 200, &two);
    let unsigned = crag_tlog::Error::Unsigned;
    assert!(matches!(missing, Err(Error::Cosignature(e)) if e == unsigned));
    // One for another checkpoint, one that is good for a text the witness made
    // longer itself, and one that is not a signature line.
    let (_, aside) = forked(2, 5);
    let (text, _) = note.split_once("\n\n").unwrap();
    let longer = format!("cosignature/v1\ntime 5\n{text}\n\nx\n");
    let key = SigningKey::from_seed(&[101; 32]).unwrap();
    let signature = key.sign(Message::external(longer.as_bytes()));
    let id = unbase64(one.trim_end().rsplit_once(' ').unwrap().1).unwrap();
    let longer = [&id[..4], &5_u64.to_be_bytes(), &signature].concat();
    for (note, body) in [
        (aside.note.as_str(), one.clone()),
        (note, format!("x\n\n— w1.example {}\n", base64(&longer))),
        (note, one.replace("w1.example ", "w1.example  ")),
    ] {
        let refused = read(note, 200, &body);
        assert!(matches!(refused, Err(Error::Cosignature(_))), "{body}");
    }

    // Whoever answers first, the checkpoint is the same.
    let add = |note: &str, n: u8, line: &str| {
        read_answer(note, &witness_key(n), 200, line.as_bytes()).unwrap()
    };
    let cosigned = add(&add(note, 1, &one), 2, &two);
    assert_eq!(cosigned, add(&add(note, 2, &two), 1, &one));
    assert_eq!(cosigned, format!("{note}{one}{two}"));
    // A later one of the same witness takes the place of the earlier.
    let again = Witness::open(dir.0.join("w1"), witness_signer(1), vec![log_key()]);
    let again = cosign(&log, (&again.unwrap(), 1), 5, &cosigned, 103).unwrap();
    let policy = Policy::new(2, vec![witness_key(1), witness_key(2)]).unwrap();
    let again = policy.check(again.as_bytes(), &log_key()).unwrap();
    assert_eq!(times(&again), [("w1.example", 103), ("w2.example", 102)]);
}

#[test]
fn the_log_as_of_a_time() {
    let dir = TempDir::new();
    let (one, two) = (witness(&dir, 1), witness(&dir, 2));
    let (log, _) = log_of(0);
    // Sizes 1 to 4, cosigned by the first at 100, 200, 300 and 400 and by the
    // second 10 later, and then size 4 once more by both.
    let mut notes: Vec<String> = Vec::new();
    for (old, new, time) in [
        (0, 1, 100),
        (1, 2, 200),
        (2, 3, 300),
        (3, 4, 400),
        (4, 4, 500),
    ] {
        let head = grow(&log, new);
        let note = cosign(&log, (&one, 1), old, &head.note, time).unwrap();
        notes.push(cosign(&log, (&two, 2), old, &note, time + 10).unwrap());
    }
    // One that only the first has seen, and one that none has.
    let unseen = grow(&log, 5).note;
    notes.push(cosign(&log, (&one, 1), 4, &unseen, 600).unwrap());
    notes.push(unseen);

    let policy = |quorum| Policy::new(quorum, vec![witness_key(1), witness_key(2)]).unwrap();
    let as_of = |policy: Policy, time, notes: &[String]| {
        let notes = notes.iter().map(String::as_str);
        let found = policy.as_of(time, notes, &log_key()).unwrap();
        found.map(|(note, cosigned)| {
            let checked = policy.check(note.as_bytes(), &log_key());
            assert_eq!(checked.as_ref(), Ok(&cosigned));
            (cosigned.checkpoint.tree.size, cosigned.time().unwrap())
        })
    };
    let mut reversed = notes.clone();
    reversed.reverse();
    for notes in [&notes, &reversed] {
        for (time, found) in [
            (0, None),
            // The first witness had cosigned by then, and the second had not.
            (109, None),
            (110, Some((1, 110))),
            (209, Some((1, 110))),
            (399, Some((3, 310))),
            (410, Some((4, 410))),
            (509, Some((4, 410))),
            (510, Some((4, 510))),
            (u64::MAX, Some((4, 510))),
        ] {
            assert_eq!(as_of(policy(2), time, notes), found, "{time}");
        }
        assert_eq!(as_of(policy(1), 600, notes), Some((5, 600)));
        // A log says no time itself. Without a cosignature there is none.
        let nobody = Policy::new(0, vec![]).unwrap();
        assert_eq!(as_of(nobody, u64::MAX, notes), None);
    }

    let spoiled = notes[1].replacen("\n2\n", "\n3\n", 1);
    let notes = [notes[0].as_str(), &spoiled];
    let refused = policy(2).as_of(u64::MAX, notes, &log_key());
    assert!(matches!(refused, Err(crag_tlog::Error::Signature(_))));
}

/// One witness of three has a clock that is far ahead, or far behind. The other
/// two are enough, so the date is what they make it.
#[test]
fn one_wrong_clock_does_not_change_the_date() {
    let dir = TempDir::new();
    let witnesses = [1, 2, 3].map(|n| witness(&dir, n));
    let policy = Policy::new(2, vec![witness_key(1), witness_key(2), witness_key(3)]).unwrap();
    let year_2100 = 4_102_444_800;
    let (log, _) = log_of(0);
    let mut notes = Vec::new();
    // Behind for the first checkpoint, ahead from the second on.
    for (size, times) in [(5, [100, 110, 1]), (6, [200, 210, year_2100])] {
        let head = grow(&log, size);
        let old = if size == 5 { 0 } else { 5 };
        let mut note = head.note;
        for ((n, witness), time) in (1..).zip(&witnesses).zip(times) {
            note = cosign(&log, (witness, n), old, &note, time).unwrap();
        }
        notes.push(note);
    }
    let as_of = |time| {
        let notes = notes.iter().map(String::as_str);
        let found = policy.as_of(time, notes, &log_key()).unwrap();
        found.map(|(_, cosigned)| (cosigned.checkpoint.tree.size, cosigned.time().unwrap()))
    };
    for (time, found) in [
        // One clock says it was there by then, and one is not enough.
        (99, None),
        (100, Some((5, 100))),
        (209, Some((5, 100))),
        (210, Some((6, 210))),
        (year_2100, Some((6, 210))),
    ] {
        assert_eq!(as_of(time), found, "{time}");
    }
    // The checkpoint counts from the same time without that cosignature.
    let kept = notes[1].lines().filter(|line| !line.starts_with("— w3."));
    let two: String = kept.map(|line| format!("{line}\n")).collect();
    let two = policy.check(two.as_bytes(), &log_key()).unwrap();
    assert_eq!((two.cosignatures.len(), two.time()), (2, Some(210)));
}

/// A witness on a port of its own.
struct Server(String);

impl Server {
    fn start(witness: Witness) -> Server {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router(witness)).await.unwrap();
            });
        });
        Server(url)
    }

    /// The status, the content type and the body.
    fn send(&self, method: &str, path: &str, body: &str) -> (u16, String, String) {
        let request = ureq::request(method, &format!("{}{path}", self.0));
        let response = match request.send_string(body) {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            Err(e) => panic!("{e}"),
        };
        let status = response.status();
        let kind = response
            .header("content-type")
            .unwrap_or_default()
            .to_owned();
        let mut body = String::new();
        response.into_reader().read_to_string(&mut body).unwrap();
        (status, kind, body)
    }
}

#[test]
fn a_log_and_a_witness_over_http() {
    let dir = TempDir::new();
    let server = Server::start(witness(&dir, 1));
    let monitored = format!("/{}/checkpoint", origin_hash());
    assert_eq!(server.send("GET", &monitored, "").0, 404);

    // As the server that keeps the log does it. It asks from 0 each time, as
    // if it had forgotten what the witness knows.
    let (log, _) = log_of(0);
    let own = Policy::new(1, vec![witness_key(1)]).unwrap();
    for (size, asks) in [(3, 1), (300, 2), (301, 2)] {
        let note = grow(&log, size).note;
        let (mut old, mut asked) = (0, 0);
        let cosigned = loop {
            let request = log.witness_request(old, &note).unwrap();
            let (status, kind, body) = server.send("POST", "/add-checkpoint", &request);
            asked += 1;
            match read_answer(&note, &witness_key(1), status, body.as_bytes()) {
                Err(Error::Conflict(size)) => {
                    assert_eq!(kind, "text/x.tlog.size");
                    old = size;
                }
                answer => break answer.unwrap(),
            }
        };
        assert_eq!(asked, asks);
        let seen = own.check(cosigned.as_bytes(), &log_key()).unwrap();
        assert_eq!(seen.checkpoint.tree.size, size);
        assert!(seen.time().unwrap() > 1_700_000_000);
        let (status, kind, served) = server.send("GET", &monitored, "");
        assert_eq!((status, served), (200, cosigned));
        assert_eq!(kind, "text/plain; charset=utf-8");
    }

    let post = |body: &str| server.send("POST", "/add-checkpoint", body).0;
    let (other, aside) = forked(2, 400);
    let aside = other.witness_request(301, &aside.note).unwrap();
    assert_eq!(post(&aside), 422);
    assert_eq!(post("old 0\n"), 400);
    let request = log.witness_request(301, &log.head().unwrap().note).unwrap();
    assert_eq!(post(&request.replacen("log.example", "other", 1)), 404);
    assert_eq!(post(&request.replacen("\n301\n", "\n302\n", 1)), 403);
    // The longest it reads, and one byte more.
    assert_eq!(post(&"x".repeat(128 * 1024)), 400);
    assert_eq!(post(&"x".repeat(128 * 1024 + 1)), 413);
    assert_eq!(server.send("GET", "/add-checkpoint", "").0, 405);

    let file = dir.0.join("w1").join(origin_hash()).join("checkpoint");
    fs::write(file, "gone").unwrap();
    let (status, _, body) = server.send("POST", "/add-checkpoint", &request);
    assert_eq!(status, 500);
    assert!(body.contains("log.example"), "{body}");
}

/// A log that no witness signs can say a time itself. Everybody can tell that it is only
/// that.
#[test]
fn a_log_dates_its_own_checkpoint_and_nobody_counts_it() {
    let (log, head) = log_of(3);
    let dated = log.dated(&head.note, 1000).unwrap();
    let none = Policy::new(0, vec![]).unwrap();
    let seen = none.check(dated.as_bytes(), &log_key()).unwrap();
    assert_eq!((seen.said, seen.time()), (Some(1000), None));
    assert_eq!(seen.checkpoint.tree, head.tree);
    assert!(seen.cosignatures.is_empty());
    let undated = none.check(head.note.as_bytes(), &log_key()).unwrap();
    assert_eq!(undated.said, None);

    // It is no witness's word, also for whoever would count it as one.
    let one = Policy::new(1, vec![witness_key(1)]).unwrap();
    assert_eq!(one.check(dated.as_bytes(), &log_key()), Err(quorum(1, 0)));
    let itself = Policy::new(1, vec![log_key().clock()]).unwrap();
    let refused = itself.check(dated.as_bytes(), &log_key());
    assert_eq!(refused, Err(crag_tlog::Error::Policy));

    // A witness signs what is under it, and both stay on it.
    let dir = TempDir::new();
    let signed = cosign(&log, (&witness(&dir, 1), 1), 0, &dated, 1005).unwrap();
    let seen = one.check(signed.as_bytes(), &log_key()).unwrap();
    assert_eq!((seen.said, seen.time()), (Some(1000), Some(1005)));
    // Dated again, the earlier time makes way.
    let again = log.dated(&signed, 2000).unwrap();
    let seen = one.check(again.as_bytes(), &log_key()).unwrap();
    assert_eq!((seen.said, seen.time()), (Some(2000), Some(1005)));

    // A time that is changed spoils it, and so does one of another log.
    let line = dated.lines().last().unwrap();
    let changed = dated.replacen(&line[line.len() - 8..], "AAAAAAA=", 1);
    assert!(none.check(changed.as_bytes(), &log_key()).is_err());
    let (other, _) = forked(1, 4);
    let elsewhere = other.dated(&other.head().unwrap().note, 5).unwrap();
    let elsewhere = elsewhere.lines().last().unwrap();
    assert!(elsewhere.starts_with("\u{2014} log.example "));
    let mixed = dated.replacen(line, elsewhere, 1);
    assert!(none.check(mixed.as_bytes(), &log_key()).is_err());
}
