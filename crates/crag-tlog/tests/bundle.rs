//! Offline proof bundles: made by a log, read and checked with what a verifier
//! has.

mod common;

use common::{cosign, forked, grow, leaf, log_key, log_of, witness, witness_key, TempDir};
use crag_tlog::log::{Error as LogError, Log, MemStore};
use crag_tlog::{verify_inclusion, Bundle, Cosigned, Error, Policy};

/// Both of witnesses 1 and 2.
fn policy() -> Policy {
    Policy::new(2, vec![witness_key(1), witness_key(2)]).unwrap()
}

/// The leaves a bundle is about, as they should be.
fn leaves(bundle: &Bundle) -> Vec<Vec<u8>> {
    bundle.leaves().iter().map(|i| leaf(*i)).collect()
}

fn verify(bundle: &Bundle, leaves: &[Vec<u8>], policy: &Policy) -> Result<Cosigned, Error> {
    let leaves: Vec<_> = leaves.iter().map(Vec::as_slice).collect();
    bundle.verify(&leaves, &log_key(), policy)
}

/// A log of 11 leaves, its checkpoint at 7 cosigned by the two at 1000 and 1001.
fn cosigned_at_7(dir: &TempDir) -> (Log<MemStore>, String) {
    let (log, head) = log_of(7);
    let note = cosign(&log, (&witness(dir, 1), 1), 0, &head.note, 1000).unwrap();
    let note = cosign(&log, (&witness(dir, 2), 2), 0, &note, 1001).unwrap();
    grow(&log, 11);
    (log, note)
}

/// The format as the README gives it. A change that breaks this needs another
/// version in the first line.
#[test]
fn the_format_does_not_change() {
    let dir = TempDir::new();
    let (log, note) = cosigned_at_7(&dir);
    let text = log.bundle(&note, [2, 5]).unwrap().to_string();
    let expected = include_str!("vectors/bundle.txt");
    assert_eq!(text, expected);

    let bundle: Bundle = expected.parse().unwrap();
    assert_eq!(bundle.leaves(), [2, 5]);
    let seen = verify(&bundle, &leaves(&bundle), &policy()).unwrap();
    assert_eq!(seen.checkpoint.tree.size, 7);
    assert_eq!(seen.time(), Some(1001));
}

#[test]
fn a_bundle_is_the_same_however_it_is_asked_for() {
    let dir = TempDir::new();
    let (log, note) = cosigned_at_7(&dir);
    let bundle = log.bundle(&note, [1, 4, 6]).unwrap();
    assert_eq!(log.bundle(&note, [6, 4, 1, 4, 6]).unwrap(), bundle);
    grow(&log, 300);
    assert_eq!(log.bundle(&note, [1, 4, 6]).unwrap(), bundle);
}

/// Each choice of leaves of each small tree.
#[test]
fn every_bundle_makes_the_round_trip() {
    let (log, _) = log_of(0);
    let nobody = Policy::new(0, vec![]).unwrap();
    for size in 0..=9_u64 {
        let head = grow(&log, size);
        for choice in 0..1_u64 << size {
            let chosen = (0..size).filter(|i| choice >> i & 1 == 1);
            let bundle = log.bundle(&head.note, chosen.clone()).unwrap();
            let read: Bundle = bundle.to_string().parse().unwrap();
            assert_eq!(read, bundle);
            assert!(read.leaves().iter().copied().eq(chosen));
            let seen = verify(&read, &leaves(&read), &nobody).unwrap();
            assert_eq!(seen.checkpoint.tree, head.tree);
        }
    }
}

/// The hashes in a bundle's text.
fn proof(bundle: &Bundle) -> Vec<String> {
    let text = bundle.to_string();
    let (lines, _) = text.split_once("\n\n").unwrap();
    let hashes = lines.lines().skip(1).filter(|line| !line.contains(' '));
    hashes.map(str::to_owned).collect()
}

#[test]
fn one_proof_covers_all_the_leaves() {
    let (log, head) = log_of(1000);
    // For one leaf it is the inclusion proof of RFC 9162.
    for i in [0, 1, 511, 512, 998, 999] {
        let single = log.inclusion_proof(i, 1000).unwrap();
        verify_inclusion(&single, i, &leaf(i), &head.tree).unwrap();
        let single = single.iter().map(|h| crag_crypto::encoding::base64(h));
        let bundle = log.bundle(&head.note, [i]).unwrap();
        assert!(proof(&bundle).into_iter().eq(single));
    }
    // What the leaves share is there once, and what follows from them is not.
    let hashes = |leaves: std::ops::Range<u64>| {
        let bundle = log.bundle(&head.note, leaves).unwrap();
        let nobody = Policy::new(0, vec![]).unwrap();
        verify(&bundle, &self::leaves(&bundle), &nobody).unwrap();
        proof(&bundle).len()
    };
    assert_eq!(hashes(0..1000), 0);
    assert_eq!(hashes(0..512), 1);
    assert_eq!(hashes(256..512), 2);
    assert_eq!(hashes(0..0), 0);
}

#[test]
fn a_changed_bundle_is_refused() {
    let dir = TempDir::new();
    let (log, note) = cosigned_at_7(&dir);
    let bundle = log.bundle(&note, [2, 5]).unwrap();
    let right = leaves(&bundle);
    assert!(verify(&bundle, &right, &policy()).is_ok());
    let accepted = |text: &str| {
        let bundle = text.parse::<Bundle>();
        bundle.is_ok_and(|bundle| verify(&bundle, &right, &policy()).is_ok())
    };
    let text = bundle.to_string();
    assert!(accepted(&text));

    // A bit of any byte changed, any byte left out, and cut off anywhere.
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        for bit in [0, i % 8] {
            let mut bytes = bytes.to_vec();
            bytes[i] ^= 1 << bit;
            if let Ok(text) = String::from_utf8(bytes) {
                assert!(!accepted(&text), "byte {i}, bit {bit}");
            }
        }
        let mut shorter = bytes.to_vec();
        shorter.remove(i);
        if let Ok(shorter) = String::from_utf8(shorter) {
            assert!(!accepted(&shorter), "without byte {i}");
        }
        if let Some(start) = text.get(..i) {
            assert!(!accepted(start), "the first {i} bytes");
        }
    }

    // Any line left out, given twice, or changed with the next.
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    for i in 0..lines.len() {
        let mut changed = [lines.clone(), lines.clone(), lines.clone()];
        changed[0].remove(i);
        changed[1].insert(i, lines[i]);
        changed[2].swap(i, (i + 1).min(lines.len() - 1));
        for (how, changed) in changed.iter().enumerate() {
            // The order of the signatures says nothing.
            let signatures = how == 2 && i >= lines.len() - 3;
            assert_eq!(accepted(&changed.concat()), signatures, "line {i}, {how}");
        }
    }
    assert!(!accepted(&format!("{text}\n")));
    assert!(!accepted(&text.replace('\n', "\r\n")));
}

#[test]
fn a_bundle_has_one_spelling() {
    let good = include_str!("vectors/bundle.txt");
    let with = |old: &str, new: &str| {
        assert!(good.contains(old));
        good.replacen(old, new, 1)
    };
    for bad in [
        with("@v1", "@v2"),
        with("crag.sh/", "\ncrag.sh/"),
        with("index 2\n", "index 02\n"),
        with("index 2\n", "index +2\n"),
        with("index 2\n", "index  2\n"),
        with("index 2\n", "index 2 \n"),
        with("index 2\n", "index\n"),
        with("index 2\n", "index 18446744073709551616\n"),
        with("index 2\n", "leaf 2\n"),
        with(
            "index 5\nWL0UluFoSqySAcLmh+565PUclqiw2B7zWDYouT0800U=\n",
            "WL0UluFoSqySAcLmh+565PUclqiw2B7zWDYouT0800U=\nindex 5\n",
        ),
        // Bits that say nothing, no padding, a byte too few.
        with("800U=", "800V="),
        with("800U=", "800U"),
        with("WL0UluFo", "luFo"),
        good.split("\n\n").next().unwrap().to_owned(),
        String::new(),
    ] {
        let refused = Err(Error::Malformed("bundle"));
        assert_eq!(bad.parse::<Bundle>(), refused, "{bad}");
    }
}

#[test]
fn a_bundle_proves_its_own_leaves_only() {
    let dir = TempDir::new();
    let (log, note) = cosigned_at_7(&dir);
    let bundle = log.bundle(&note, [2, 5]).unwrap();
    for wrong in [
        vec![],
        vec![leaf(2)],
        vec![leaf(5), leaf(2)],
        vec![leaf(2), leaf(4)],
        vec![leaf(2), leaf(5), leaf(6)],
    ] {
        assert_eq!(verify(&bundle, &wrong, &policy()), Err(Error::Proof));
    }

    // One made with other numbers does not hold, in whatever order they are.
    let text = bundle.to_string();
    let (header, rest) = text.split_once("index 2\nindex 5\n").unwrap();
    for (numbers, claimed) in [
        ("index 2\nindex 5\n", vec![leaf(2), leaf(5)]),
        ("index 5\nindex 2\n", vec![leaf(5), leaf(2)]),
        (
            "index 2\nindex 5\nindex 5\n",
            vec![leaf(2), leaf(5), leaf(5)],
        ),
        (
            "index 2\nindex 5\nindex 4\n",
            vec![leaf(2), leaf(5), leaf(999)],
        ),
        (
            "index 2\nindex 5\nindex 7\n",
            vec![leaf(2), leaf(5), leaf(7)],
        ),
        ("index 2\n", vec![leaf(2)]),
        ("", vec![]),
    ] {
        let made: Bundle = format!("{header}{numbers}{rest}").parse().unwrap();
        let checked = verify(&made, &claimed, &policy());
        assert_eq!(
            checked.is_ok(),
            numbers == "index 2\nindex 5\n",
            "{numbers}"
        );
    }
}

#[test]
fn a_bundle_is_checked_with_the_verifiers_own_keys() {
    let dir = TempDir::new();
    let (log, note) = cosigned_at_7(&dir);
    let right = [leaf(3)];
    let bundle = log.bundle(&note, [3]).unwrap();
    // More witnesses than cosigned it, or another log.
    let three = (1..=3).map(witness_key).collect();
    let three = Policy::new(3, three).unwrap();
    let refused = verify(&bundle, &right, &three);
    assert_eq!(
        refused,
        Err(Error::Quorum {
            needed: 3,
            found: 2
        })
    );
    let other = "keyserver.geomys.org+16b31509+ARLJ+pmTj78HzTeBj04V+LVfB+GFAQyrg54CRIju7Nn8";
    let refused = bundle.verify(&[&right[0]], &other.parse().unwrap(), &policy());
    assert_eq!(refused, Err(Error::Unsigned));
    // The log's signature is enough for a verifier who asks for no witness.
    let alone = log.bundle(&log.head().unwrap().note, [3]).unwrap();
    let nobody = Policy::new(0, vec![]).unwrap();
    assert_eq!(verify(&alone, &right, &nobody).unwrap().time(), None);
}

#[test]
fn a_log_makes_bundles_of_its_own_history_only() {
    let dir = TempDir::new();
    let (log, note) = cosigned_at_7(&dir);
    // Leaf 7 is in the log and not in that checkpoint.
    for leaves in [vec![7], vec![0, 7], vec![u64::MAX]] {
        let refused = log.bundle(&note, leaves);
        assert!(matches!(refused, Err(LogError::OutOfRange)));
    }
    let (younger, _) = log_of(6);
    let refused = younger.bundle(&note, [1]);
    assert!(matches!(refused, Err(LogError::OutOfRange)));
    let refused = younger.witness_request(0, &note);
    assert!(matches!(refused, Err(LogError::OutOfRange)));
    // Nor has a witness seen more of the log than there is.
    let refused = log.witness_request(8, &note);
    assert!(matches!(refused, Err(LogError::OutOfRange)));
    // A checkpoint this log's key signed for other leaves.
    let (_, aside) = forked(3, 7);
    for leaves in [vec![], vec![1], vec![3]] {
        let refused = log.bundle(&aside.note, leaves);
        assert!(matches!(refused, Err(LogError::Damaged(_))));
    }
    let refused = log.witness_request(0, &aside.note);
    assert!(matches!(refused, Err(LogError::Damaged(_))));
    let foreign = include_str!("vectors/geomys_keyserver.txt");
    for note in [foreign, "", "x"] {
        let refused = log.bundle(note, [1]);
        assert!(matches!(refused, Err(LogError::Checkpoint(_))));
        let refused = log.witness_request(0, note);
        assert!(matches!(refused, Err(LogError::Checkpoint(_))));
    }
}

/// Each leaf of each choice of leaves of each small tree: the proof that is left is the
/// one the log itself gives for that leaf.
#[test]
fn one_leaf_can_be_taken_out_of_a_bundle() {
    let (log, _) = log_of(0);
    for size in 1..=9_u64 {
        let head = grow(&log, size);
        for choice in 1..1_u64 << size {
            let chosen: Vec<u64> = (0..size).filter(|i| choice >> i & 1 == 1).collect();
            let bundle = log.bundle(&head.note, chosen.iter().copied()).unwrap();
            let all = leaves(&bundle);
            let all: Vec<_> = all.iter().map(Vec::as_slice).collect();
            for &one in &chosen {
                let alone = bundle.only(one, &all).unwrap();
                assert_eq!(alone, log.bundle(&head.note, [one]).unwrap());
            }
            let missing = (0..size + 1).find(|i| !chosen.contains(i)).unwrap();
            assert_eq!(bundle.only(missing, &all), Err(Error::Proof));
        }
    }
}

#[test]
fn a_leaf_taken_out_of_a_false_bundle_does_not_hold() {
    let dir = TempDir::new();
    let (log, note) = cosigned_at_7(&dir);
    let bundle = log.bundle(&note, [2, 5]).unwrap();
    let right = leaves(&bundle);
    let right: Vec<_> = right.iter().map(Vec::as_slice).collect();
    let alone = bundle.only(5, &right).unwrap();
    assert!(verify(&alone, &[leaf(5)], &policy()).is_ok());
    assert!(verify(&alone, &[leaf(2)], &policy()).is_err());
    // The other leaf is not the one it was made with.
    let alone = bundle.only(5, &[b"leaf 3", b"leaf 5"]).unwrap();
    let refused = verify(&alone, &[leaf(5)], &policy());
    assert_eq!(refused, Err(Error::Proof));
    assert_eq!(bundle.only(5, &right[..1]), Err(Error::Proof));
    // A proof with a hash too many or too few is none.
    let text = bundle.to_string();
    let hash = proof(&bundle)[0].clone() + "\n";
    for text in [
        text.replacen(&hash, "", 1),
        text.replacen(&hash, &hash.repeat(2), 1),
    ] {
        let other: Bundle = text.parse().unwrap();
        assert_eq!(other.only(5, &right), Err(Error::Proof));
    }
}
