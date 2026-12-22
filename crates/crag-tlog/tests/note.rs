//! Signed notes and checkpoints: the examples of the C2SP specifications and
//! the test vectors of Go's `golang.org/x/mod/sumdb/note`.

use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::{base64, unbase64};
use crag_tlog::note::{open, Signer, VerifierKey};
use crag_tlog::{Checkpoint, Error, Tree};

const TEXT: &str = "If you think cryptography is the answer to your problem,\n\
                    then you don't know what your problem is.\n";
const PETER: &str = "PeterNeumann+c74f20a3+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW";
/// The type byte and seed of the key in Go's TestNewSigner.
const PETER_SEED: &str = "AYEKFALVFGyNhPJEMzD1QIDr+Y7hfZx09iUvxdXHKDFz";
const PETER_SIGNATURE: &str = "— PeterNeumann x08go/ZJkuBS9UG/SffcvIAQxVBtiFupLLr8pAcElZInNIuGUgYN1FFYC2pZSNXgKvqfqdngotpRZb6KE6RyyBwJnAM=\n";
const ENOCH: &str = "EnochRoot+af0cfe78+ATtqJ7zOtqQtYqOo0CpvDXNlMhV3HeJDpjrASKGLWdop";
const ENOCH_SIGNATURE: &str = "— EnochRoot rwz+eBzmZa0SO3NbfRGzPCpDckykFXSdeX+MNtCOXm2/5n2tiOHp+vAF1aGrQ5ovTG01oOTGwnWLox33WWd1RvMc+QQ=\n";

fn key(vkey: &str) -> VerifierKey {
    vkey.parse().unwrap()
}

fn peter() -> Signer {
    let seed = unbase64(PETER_SEED).unwrap();
    let seed = seed[1..].try_into().unwrap();
    Signer::new("PeterNeumann", SigningKey::from_seed(seed).unwrap()).unwrap()
}

/// The names of the keys that signed a note.
fn signers(note: &str, keys: &[VerifierKey]) -> Result<Vec<String>, Error> {
    let note = open(note.as_bytes(), keys)?;
    let names = note.signers.iter().map(|key| key.name().to_owned());
    Ok(names.collect())
}

/// The example at the end of the signed-note specification.
#[test]
fn the_note_in_the_specification_verifies() {
    let vkey = "example.com/foo+530d903a+AekyeRrm56hApGFkyQR4ZCbV54Id2LKaANYcrnKv3U2k";
    let note = "This is an example message.\n\n— example.com/foo Uw2QOkn8srV1yJGh2VYRlL1Tnagv1YEq6TfXppzi2ONncAlTgK7Ztg1ERYNZXsYjOBH3mFXmRKuwHjG1Yu72IneyaQM=\n";
    let keys = [key(vkey)];
    let opened = open(note.as_bytes(), &keys).unwrap();
    assert_eq!(opened.text, "This is an example message.\n");
    assert_eq!(opened.signers, [&keys[0]]);
    assert_eq!(keys[0].to_string(), vkey);
}

/// Go: TestNewVerifier.
#[test]
fn a_verifier_key_has_one_spelling() {
    assert_eq!(key(PETER).to_string(), PETER);
    assert_eq!(key(PETER).name(), "PeterNeumann");
    for from in 0..PETER.len() {
        for to in from..=PETER.len() {
            if (from, to) != (0, PETER.len()) {
                assert!(PETER[from..to].parse::<VerifierKey>().is_err());
            }
        }
    }
    for i in 0..PETER.len() {
        let mut bytes = PETER.as_bytes().to_vec();
        bytes[i] += 1;
        let changed = String::from_utf8(bytes).unwrap();
        assert!(changed.parse::<VerifierKey>().is_err(), "{changed}");
    }
    for bad in [
        // A key of the wrong length, with its own right id.
        "PeterNeumann+cc469956+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TWBADKEY==",
        // An unknown type of key, with its own right id.
        "PeterNeumann+173116ae+ZRpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW",
        "PeterNeumann+C74F20A3+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW",
        "PeterNeumann+c74f20a3+ARpc2QcUPDhMQegwxbzhKqiBfsVkmqq/LDE4izWy10TW\n",
    ] {
        assert!(bad.parse::<VerifierKey>().is_err(), "{bad}");
    }
}

#[test]
fn a_key_that_anyone_can_sign_for_is_refused() {
    // The point of order 1, with a right id: SHA-256("a\n\x01" || key)[:4].
    let mut small = [0; 33];
    (small[0], small[1]) = (1, 1);
    let mut id = crag_crypto::Sha256::external();
    id.update(b"a\n");
    id.update(&small);
    let id = crag_crypto::encoding::hex(&id.finish()[..4]);
    let vkey = format!("a+{id}+{}", base64(&small));
    assert_eq!(
        vkey.parse::<VerifierKey>(),
        Err(Error::Malformed("verifier key"))
    );
}

#[test]
fn key_names_are_checked() {
    let public = SigningKey::from_seed(&[7; 32]).unwrap().verifying_key();
    let key = |name: &str| VerifierKey::new(name, public);
    for bad in ["", "a b", "a\u{a0}b", "a\u{3000}", "a+b", "a\nb", "a\x01b"] {
        assert_eq!(key(bad), Err(Error::Malformed("key name")), "{bad:?}");
    }
    assert!(key(&"é".repeat(128)).is_err());
    assert!(key(&"a".repeat(255)).is_ok());
}

/// Go: TestSign.
#[test]
fn signing_gives_the_note_go_gives() {
    let note = peter().sign(TEXT).unwrap();
    assert_eq!(note, format!("{TEXT}\n{PETER_SIGNATURE}"));
    assert_eq!(peter().verifier_key(), &key(PETER));
    for text in ["", "abc", "a\tb\n", "a\r\n"] {
        assert_eq!(peter().sign(text), Err(Error::Malformed("note text")));
    }
}

/// Go: TestOpen.
#[test]
fn a_note_is_open_to_those_who_know_a_signer() {
    let both = format!("{TEXT}\n{PETER_SIGNATURE}{ENOCH_SIGNATURE}");
    let (peter, enoch) = (key(PETER), key(ENOCH));
    let names = |names: &[&str]| Ok(names.iter().map(|n| n.to_string()).collect());

    let known = [peter.clone()];
    assert_eq!(open(both.as_bytes(), &known).unwrap().text, TEXT);
    assert_eq!(signers(&both, &known), names(&["PeterNeumann"]));
    let known = [enoch.clone(), peter.clone()];
    assert_eq!(
        signers(&both, &known),
        names(&["PeterNeumann", "EnochRoot"])
    );
    assert_eq!(signers(&both, &[]), Err(Error::Unsigned));

    // The same key given twice, and used or not.
    let known = [enoch.clone(), peter.clone(), enoch.clone()];
    let one = format!("{TEXT}\n{ENOCH_SIGNATURE}");
    assert_eq!(
        signers(&one, &known),
        Err(Error::AmbiguousKey(ENOCH.to_owned()))
    );
    let one = format!("{TEXT}\n{PETER_SIGNATURE}");
    assert_eq!(signers(&one, &known), names(&["PeterNeumann"]));

    // One signature twice counts once.
    let twice = format!("{TEXT}\n{PETER_SIGNATURE}{PETER_SIGNATURE}{ENOCH_SIGNATURE}");
    assert_eq!(signers(&twice, &[peter]), names(&["PeterNeumann"]));
}

#[test]
fn a_bad_signature_of_a_known_key_spoils_the_note() {
    let bad = |line: &str| format!("{}ABCD{}", &line[..60], &line[60..]);
    let refused = Err(Error::Signature(PETER.to_owned()));
    let (peter, enoch) = ([key(PETER)], [key(ENOCH)]);
    let note = format!("{TEXT}\n{}", bad(PETER_SIGNATURE));
    assert_eq!(signers(&note, &peter), refused);
    // Beside a good one, in either order.
    for lines in [
        [PETER_SIGNATURE, &bad(PETER_SIGNATURE)],
        [&bad(PETER_SIGNATURE), PETER_SIGNATURE],
    ] {
        let note = format!("{TEXT}\n{}{ENOCH_SIGNATURE}", lines.concat());
        assert_eq!(signers(&note, &peter), refused);
        assert_eq!(signers(&note, &enoch), Ok(vec!["EnochRoot".to_owned()]));
    }
    // The text, changed.
    let note = format!("{TEXT}{TEXT}\n{PETER_SIGNATURE}");
    assert_eq!(signers(&note, &peter), refused);
    // A known name with another key's id is an unknown key, and so is a known
    // id with another name.
    for (name, id) in [("PeterNeumann", "xxxx"), ("CarmenSandiego", "x08g")] {
        let line = PETER_SIGNATURE
            .replace("PeterNeumann", name)
            .replace("x08g", id);
        let note = format!("{TEXT}\n{line}");
        assert_eq!(signers(&note, &peter), Err(Error::Unsigned));
    }
}

/// Go: TestOpen, "Invalid encoded message syntax" and "Check too many
/// signatures", with some more.
#[test]
fn what_is_not_a_note_is_refused() {
    let peter = [key(PETER)];
    let line = PETER_SIGNATURE;
    for bad in [
        TEXT.to_owned(),
        format!("{TEXT}\n"),
        format!("{TEXT}\n{}", line.trim_end()),
        format!("\x01{TEXT}\n{line}"),
        format!("{TEXT}\n{}", line.replace("PeterNeumann", "Bad Name")),
        format!("{TEXT}\n{line}Unexpected line.\n"),
        format!("{TEXT}\n{}", line.replace("— ", "- ")),
        format!("{TEXT}\n{}", line.replace("PeterNeumann", "Peter+Neumann")),
        // Not canonical base64, too short to hold a signature, none at all.
        format!("{TEXT}\n{}", line.replace("nAM=", "nAN=")),
        format!("{TEXT}\n— PeterNeumann x08gow==\n"),
        format!("{TEXT}\n— PeterNeumann \n"),
        format!("{TEXT}\r\n{line}"),
        format!("{TEXT}\n{}", line.repeat(101)),
        format!("{TEXT}{line}"),
        String::new(),
    ] {
        assert_eq!(
            signers(&bad, &peter),
            Err(Error::Malformed("signed note")),
            "{bad:?}"
        );
    }
    let mut bytes = format!("{TEXT}\n{line}").into_bytes();
    bytes[0] = 0xff;
    assert!(open(&bytes, &peter).is_err());
    let most = format!("{TEXT}\n{}", line.repeat(100));
    assert!(signers(&most, &peter).is_ok());
    // The last empty line ends the text; it may have others.
    let note = self::peter().sign("a\n\nb\n\n\n").unwrap();
    assert_eq!(open(note.as_bytes(), &peter).unwrap().text, "a\n\nb\n\n\n");
}

/// The example of the tlog-checkpoint specification. Its key is not published,
/// so only what is not signed for can be checked: that it reads as a
/// checkpoint note, and is refused for want of a known key.
#[test]
fn the_checkpoint_in_the_specification_is_a_note() {
    let note = "example.com/behind-the-sofa\n20852163\nCsUYapGGPo4dkMgIAUqom/Xajj7h2fB2MPA3j2jxq2I=\n\n— example.com/behind-the-sofa Az3grlgtzPICa5OS8npVmf1Myq/5IZniMp+ZJurmRDeOoRDe4URYN7u5/Zhcyv2q1gGzGku9nTo+zyWE+xeMcTOAYQ8=\n";
    assert_eq!(
        Checkpoint::open(note.as_bytes(), &key(PETER)),
        Err(Error::Unsigned)
    );
    // The same text, signed by a key of ours under that name.
    let signer = signer("example.com/behind-the-sofa");
    let text = &note[..note.find("\n\n").unwrap() + 1];
    let note = signer.sign(text).unwrap();
    let checkpoint = Checkpoint::open(note.as_bytes(), signer.verifier_key()).unwrap();
    assert_eq!(checkpoint.tree.size, 20852163);
    let root = base64(&checkpoint.tree.root);
    assert_eq!(root, "CsUYapGGPo4dkMgIAUqom/Xajj7h2fB2MPA3j2jxq2I=");
    assert_eq!(checkpoint.sign(&signer), Ok(note));
}

fn signer(name: &str) -> Signer {
    Signer::new(name, SigningKey::from_seed(&[7; 32]).unwrap()).unwrap()
}

/// Go: TestFormatTree and TestParseTree, with an origin the C2SP rules allow
/// (Go's has spaces).
#[test]
fn a_checkpoint_has_one_spelling() {
    let log = signer("sum.golang.org");
    let good = "sum.golang.org\n123456789012\nTszzRgjTG6xce+z2AG31kAXYKBgQVtCSCE40HmuwBb0=\n";
    let open = |text: &str| {
        let note = log.sign(text).unwrap();
        Checkpoint::open(note.as_bytes(), log.verifier_key())
    };
    let checkpoint = open(good).unwrap();
    assert_eq!(checkpoint.tree.size, 123_456_789_012);
    assert!(checkpoint.extensions.is_empty());
    let note = checkpoint.sign(&log).unwrap();
    assert!(note.starts_with(&format!("{good}\n— sum.golang.org ")));

    let extended = open(&format!("{good}one\ntwo\n")).unwrap();
    assert_eq!(extended.extensions, ["one", "two"]);
    assert_eq!(extended.tree, checkpoint.tree);

    for bad in [
        good.replace("123456789012", "0xabcdef"),
        good.replace("123456789012", "0123"),
        good.replace("123456789012", "+123"),
        good.replace("123456789012", "-1"),
        good.replace("123456789012", ""),
        good.replace("123456789012", "18446744073709551616"),
        good.replace("wBb0=", "wBb1="),
        good.replace("wBb0=", "wBTOOBIG="),
        good.replace("wBb0=", "wBb0"),
        format!("{good}\n"),
        format!("{good}one\n\ntwo\n"),
        "sum.golang.org\n1\n".to_owned(),
    ] {
        assert_eq!(open(&bad), Err(Error::Malformed("checkpoint")), "{bad:?}");
    }
    let other = good.replace("sum.", "sun.");
    assert_eq!(open(&other), Err(Error::Origin));
}

#[test]
fn a_checkpoint_is_signed_once_by_each_key() {
    let (log, witness) = (signer("log.example"), signer("witness.example"));
    let checkpoint = Checkpoint {
        tree: Tree::empty(),
        extensions: Vec::new(),
    };
    let note = checkpoint.sign(&log).unwrap();
    let (text, line) = note.split_at(note.rfind("— ").unwrap());
    let other = witness.sign(text.strip_suffix('\n').unwrap()).unwrap();
    let other = &other[other.rfind("— ").unwrap()..];
    let open = |lines: &[&str]| {
        let note = text.to_owned() + &lines.concat();
        Checkpoint::open(note.as_bytes(), log.verifier_key())
    };
    assert_eq!(open(&[line, other]), Ok(checkpoint.clone()));
    assert_eq!(open(&[other, line]), Ok(checkpoint));
    assert_eq!(open(&[other]), Err(Error::Unsigned));
    let repeated = Err(Error::Malformed("checkpoint"));
    assert_eq!(open(&[line, line]), repeated);
    assert_eq!(open(&[line, other, other]), repeated);
}

#[test]
fn extension_lines_that_would_not_read_back_are_refused() {
    let log = signer("log.example");
    let sign = |lines: &[&str]| {
        let checkpoint = Checkpoint {
            tree: Tree::empty(),
            extensions: lines.iter().map(|l| l.to_string()).collect(),
        };
        checkpoint.sign(&log)
    };
    assert!(sign(&["a", "b c"]).is_ok());
    for bad in [&[""][..], &["a", ""], &["a\nb"], &["\n"]] {
        assert_eq!(sign(bad), Err(Error::Malformed("extension line")));
    }
    assert_eq!(sign(&["a\tb"]), Err(Error::Malformed("note text")));
}
