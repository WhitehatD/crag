//! Keeping a log, and checking it from the outside with what a device has.

mod common;

use common::{leaf, TempDir};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::encoding::{hex, unhex};
use crag_crypto::{sha256, Message};
use crag_tlog::log::{Commit, Error, FsStore, Head, Log, MemStore, TileStore, MAX_LEAF};
use crag_tlog::note::{Signer, VerifierKey};
use crag_tlog::{verify_consistency, verify_inclusion, Checkpoint, Hash, Tree};
use serde_json::Value;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

const ORIGIN: &str = "crag.test/log";

fn signer() -> Signer {
    Signer::new(ORIGIN, SigningKey::from_seed(&[7; 32]).unwrap()).unwrap()
}

fn verifier() -> VerifierKey {
    signer().verifier_key().clone()
}

fn mem() -> Log<MemStore> {
    Log::create(MemStore::default(), signer()).unwrap()
}

fn append(log: &Log<impl TileStore>, leaves: impl IntoIterator<Item = Vec<u8>>) -> (u64, Head) {
    let leaves: Vec<_> = leaves.into_iter().collect();
    let leaves: Vec<_> = leaves.iter().map(Vec::as_slice).collect();
    log.append(&leaves).unwrap()
}

/// What a device makes of a checkpoint.
fn tree(head: &Head) -> Tree {
    let tree = Checkpoint::open(head.note.as_bytes(), &verifier())
        .unwrap()
        .tree;
    assert_eq!(tree, head.tree);
    tree
}

fn hashes(list: &Value) -> Vec<Hash> {
    let list = list.as_array().unwrap().iter();
    list.map(|h| unhex(h.as_str().unwrap()).unwrap().try_into().unwrap())
        .collect()
}

/// Trees, proofs and tiles that Go's `golang.org/x/mod/sumdb/tlog` made; see
/// `tests/vectors/gen.go`.
#[test]
fn a_log_is_the_one_go_makes() {
    let go = include_str!("vectors/go_sumdb.json");
    let go: Value = serde_json::from_str(go).unwrap();
    let log = mem();

    let mut trees = std::collections::HashMap::new();
    for case in go["roots"].as_array().unwrap() {
        let size = case["size"].as_u64().unwrap();
        let from = log.head().unwrap().tree.size;
        let (first, head) = append(&log, (from..size).map(leaf));
        assert_eq!((first, head.tree.size), (from, size));
        assert_eq!(hex(&tree(&head).root), case["root"], "size {size}");
        trees.insert(size, head.tree);
    }
    assert_eq!(trees.len(), 14);

    for case in go["inclusion"].as_array().unwrap() {
        let size = case["size"].as_u64().unwrap();
        let index = case["index"].as_u64().unwrap();
        let proof = log.inclusion_proof(index, size).unwrap();
        assert_eq!(proof, hashes(&case["proof"]), "{index} in {size}");
        verify_inclusion(&proof, index, &leaf(index), &trees[&size]).unwrap();
    }
    for case in go["consistency"].as_array().unwrap() {
        let old = case["old"].as_u64().unwrap();
        let new = case["new"].as_u64().unwrap();
        let proof = log.consistency_proof(old, new).unwrap();
        assert_eq!(proof, hashes(&case["proof"]), "{old} to {new}");
        verify_consistency(&proof, &trees[&old], &trees[&new]).unwrap();
    }

    // The hash tiles, all of them, byte for byte.
    let mut all = String::new();
    let mut line = |path: String| {
        let tile = log.read(&path).unwrap().expect(&path);
        all += &format!("{path} {}\n", hex(&sha256(Message::external(&tile))));
    };
    (0..273).for_each(|n| line(format!("tile/0/{n:03}")));
    line("tile/0/273.p/112".to_owned());
    line("tile/1/000".to_owned());
    line("tile/1/001.p/17".to_owned());
    line("tile/2/000.p/1".to_owned());
    for (path, sum) in go["tiles"]["some"].as_object().unwrap() {
        assert!(all.contains(&format!("{path} {}\n", sum.as_str().unwrap())));
    }
    let sum = hex(&sha256(Message::external(all.as_bytes())));
    assert_eq!(sum, go["tiles"]["all"]);
}

/// The trees of the Certificate Transparency tests: transparency-dev/merkle,
/// `testonly/constants.go`, LeafInputs and RootHashes.
#[test]
fn a_log_is_the_one_certificate_transparency_makes() {
    let log = mem();
    for (leaf, root) in [
        (
            "",
            "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
        ),
        (
            "00",
            "fac54203e7cc696cf0dfcb42c92a1d9dbaf70ad9e621f4bd8d98662f00e3c125",
        ),
        (
            "10",
            "aeb6bcfe274b70a14fb067a5e5578264db0fa9b51af5e0ba159158f329e06e77",
        ),
        (
            "2021",
            "d37ee418976dd95753c1c73862b9398fa2a2cf9b4ff0fdfe8b30cd95209614b7",
        ),
        (
            "3031",
            "4e3bbb1f7b478dcfe71fb631631519a3bca12c9aefca1612bfce4c13a86264d4",
        ),
        (
            "40414243",
            "76e67dadbcdf1e10e1b74ddc608abd2f98dfb16fbce75277b5232a127f2087ef",
        ),
        (
            "5051525354555657",
            "ddb89be403809e325750d3d263cd78929c2942b7942a34b77e122c9594a74c8c",
        ),
        (
            "606162636465666768696a6b6c6d6e6f",
            "5dc9da79a70659a9ad559cb701ded9a2ab9d823aad2f4960cfe370eff4604328",
        ),
    ] {
        let (_, head) = append(&log, [unhex(leaf).unwrap()]);
        assert_eq!(hex(&head.tree.root), root);
    }
}

/// Go: TestTree. Every proof of every tree of up to 67 leaves holds, and none
/// does with a hash changed, or for another leaf or tree.
#[test]
fn every_proof_holds_and_no_changed_one_does() {
    let log = mem();
    let mut trees = vec![Tree::empty()];
    trees.extend((0..67).map(|i| append(&log, [leaf(i)]).1.tree));

    let changed = |proof: &[Hash], at: usize| {
        let mut proof = proof.to_vec();
        proof[at][0] ^= 1;
        proof
    };
    for (size, tree) in trees.iter().enumerate() {
        for i in 0..size as u64 {
            let proof = log.inclusion_proof(i, tree.size).unwrap();
            verify_inclusion(&proof, i, &leaf(i), tree).unwrap();
            for at in 0..proof.len() {
                assert!(verify_inclusion(&changed(&proof, at), i, &leaf(i), tree).is_err());
            }
            assert!(verify_inclusion(&proof, i, &leaf(i + 1), tree).is_err());
            assert!(verify_inclusion(&proof, i + 1, &leaf(i), tree).is_err());
            assert!(verify_inclusion(&proof, i, &leaf(i), &trees[size - 1]).is_err());
        }
        for old in &trees[..=size] {
            let proof = log.consistency_proof(old.size, tree.size).unwrap();
            verify_consistency(&proof, old, tree).unwrap();
            for at in 0..proof.len() {
                assert!(verify_consistency(&changed(&proof, at), old, tree).is_err());
            }
            if 0 < old.size && old.size < tree.size {
                assert!(verify_consistency(&proof, tree, old).is_err());
                let forged = Tree {
                    root: tree.root,
                    ..*old
                };
                assert!(verify_consistency(&proof, &forged, tree).is_err());
            }
        }
    }
}

#[test]
fn how_leaves_are_grouped_does_not_show() {
    let whole = TempDir::new();
    append(
        &Log::create(whole.store(), signer()).unwrap(),
        (0..700).map(leaf),
    );
    let singly = [vec![250], vec![1; 12], vec![438]].concat();
    for groups in [singly, vec![255, 1, 1, 255, 188], vec![300, 212, 188]] {
        let dir = TempDir::new();
        let log = Log::create(dir.store(), signer()).unwrap();
        let mut from = 0;
        for group in groups {
            append(&log, (from..from + group).map(leaf));
            from += group;
        }
        assert_eq!(dir.files(), whole.files());
    }
    // One file for each tile, and no narrower forms left behind.
    let paths: Vec<_> = whole.files().into_iter().map(|(path, _)| path).collect();
    assert_eq!(
        paths,
        [
            "checkpoint",
            "tile/0/000",
            "tile/0/001",
            "tile/0/002.p/188",
            "tile/1/000.p/2",
            "tile/entries/000",
            "tile/entries/001",
            "tile/entries/002.p/188",
        ]
    );
}

#[test]
fn what_is_served_is_what_a_checkpoint_covers() {
    let log = mem();
    append(&log, (0..5).map(leaf));
    let early = log.read("tile/0/000.p/5").unwrap().unwrap();
    let early_leaves = log.read("tile/entries/000.p/5").unwrap().unwrap();
    assert_eq!(early.len(), 5 * 32);
    assert!(early_leaves.starts_with(b"\0\x06leaf 0\0\x06leaf 1"));

    let (_, head) = append(&log, (5..300).map(leaf));
    assert_eq!(
        log.read("checkpoint").unwrap(),
        Some(head.note.into_bytes())
    );
    assert_eq!(log.read("tile/0/000").unwrap().unwrap().len(), 8192);
    // Tiles of earlier checkpoints are still there for who asks.
    assert_eq!(log.read("tile/0/000.p/5").unwrap(), Some(early));
    let again = log.read("tile/entries/000.p/5").unwrap();
    assert_eq!(again, Some(early_leaves));

    for path in [
        "tile/0/001",
        "tile/0/001.p/45",
        "tile/entries/001",
        "tile/1/000",
        "tile/1/000.p/2",
        "tile/2/000.p/1",
        "tile/0/002",
        "tile/63/000",
        "",
        "/checkpoint",
        ".lock",
        "tile/0",
        "tile/0/../../checkpoint",
        "tile/0/..\\..\\checkpoint",
        "tile/0/000.p/256",
        "C:/Windows/win.ini",
    ] {
        assert_eq!(log.read(path).unwrap(), None, "{path}");
    }
    for path in ["tile/0/001.p/44", "tile/1/000.p/1", "tile/entries/001.p/44"] {
        assert!(log.read(path).unwrap().is_some(), "{path}");
    }
}

#[test]
fn a_caller_catches_up_with_the_log() {
    let log = mem();
    assert_eq!(log.leaves(0).unwrap(), Vec::<Vec<u8>>::new());
    append(&log, (0..600).map(leaf));
    let mut seen = Vec::new();
    loop {
        let more = log.leaves(3 + seen.len() as u64).unwrap();
        if more.is_empty() {
            break;
        }
        seen.extend(more);
    }
    assert_eq!(seen, (3..600).map(leaf).collect::<Vec<_>>());
    assert!(log.leaves(601).unwrap().is_empty());
    assert!(log.leaves(u64::MAX).unwrap().is_empty());
}

#[test]
fn a_leaf_may_be_empty_and_as_long_as_the_format_allows() {
    let log = mem();
    let longest = vec![1; MAX_LEAF];
    let (_, head) = append(&log, [longest.clone(), Vec::new()]);
    assert_eq!(log.leaves(0).unwrap(), [longest, Vec::new()]);
    let too_long = vec![1; MAX_LEAF + 1];
    let refused = log.append(&[b"fine", &too_long]);
    assert!(matches!(refused, Err(Error::LeafTooLong)));
    assert_eq!(log.head().unwrap(), head);
}

#[test]
fn nothing_appended_changes_nothing() {
    let log = mem();
    append(&log, [leaf(0)]);
    let head = log.head().unwrap();
    assert_eq!(log.append(&[]).unwrap(), (1, head.clone()));
    assert_eq!(log.head().unwrap(), head);
}

#[test]
fn a_log_is_made_once_and_never_by_opening_it() {
    let dir = TempDir::new();
    let open = |signer| Log::open(dir.store(), signer);
    assert!(matches!(open(signer()), Err(Error::NoLog)));
    assert_eq!(dir.files(), []);

    let log = Log::create(dir.store(), signer()).unwrap();
    assert_eq!(tree(&log.head().unwrap()), Tree::empty());
    let (_, head) = append(&log, [leaf(0)]);
    let again = Log::create(dir.store(), signer());
    assert!(matches!(again, Err(Error::Exists)));
    assert_eq!(open(signer()).unwrap().head().unwrap(), head);

    // Another key, and the same key under another name.
    let other = Signer::new(ORIGIN, SigningKey::from_seed(&[8; 32]).unwrap()).unwrap();
    let renamed = Signer::new("crag.test/two", SigningKey::from_seed(&[7; 32]).unwrap()).unwrap();
    for signer in [other, renamed] {
        let refused = open(signer);
        assert!(matches!(
            refused,
            Err(Error::Checkpoint(crag_tlog::Error::Unsigned))
        ));
    }
}

#[test]
fn what_the_log_does_not_have_is_not_proved() {
    let log = mem();
    append(&log, (0..5).map(leaf));
    for (index, size) in [(5, 5), (0, 0), (0, 6), (6, 5), (u64::MAX, u64::MAX)] {
        let refused = log.inclusion_proof(index, size);
        assert!(matches!(refused, Err(Error::OutOfRange)), "{index} {size}");
    }
    for (old, new) in [(5, 6), (4, 3), (6, 6), (0, u64::MAX)] {
        let refused = log.consistency_proof(old, new);
        assert!(matches!(refused, Err(Error::OutOfRange)), "{old} {new}");
    }
}

/// Keeps what it is asked to commit, and commits nothing.
struct Recorder<'a> {
    store: &'a FsStore,
    tiles: Mutex<Vec<(String, Vec<u8>)>>,
}

impl TileStore for Recorder<'_> {
    fn read(&self, path: &str) -> io::Result<Option<Vec<u8>>> {
        self.store.read(path)
    }

    fn commit(&self, commit: &Commit<'_>) -> io::Result<bool> {
        *self.tiles.lock().unwrap() = commit.tiles.clone();
        Err(io::Error::other("the machine stopped"))
    }
}

/// The machine stops at every point before the checkpoint is replaced: after
/// `n` whole tiles, with the next one half written. The log then takes other
/// leaves, and is the log it would have been.
#[test]
fn an_append_that_did_not_finish_leaves_no_trace() {
    let clean = TempDir::new();
    let log = Log::create(clean.store(), signer()).unwrap();
    append(&log, (0..250).map(leaf));
    append(&log, (250..600).map(leaf));

    for stopped_after in 0..8 {
        let dir = TempDir::new();
        let store = dir.store();
        let log = Log::create(dir.store(), signer()).unwrap();
        let (_, before) = append(&log, (0..250).map(leaf));

        let recorder = Recorder {
            store: &store,
            tiles: Mutex::default(),
        };
        let lost: Vec<_> = (1000..1700).map(leaf).collect();
        let lost: Vec<_> = lost.iter().map(Vec::as_slice).collect();
        let stopped = Log::open(&recorder, signer()).unwrap();
        let failed = stopped.append(&lost);
        assert!(matches!(failed, Err(Error::Store(_))));
        let tiles = recorder.tiles.into_inner().unwrap();
        assert_eq!(tiles.len(), 9);
        for (i, (path, bytes)) in tiles[..=stopped_after].iter().enumerate() {
            let file = dir.0.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let end = match i == stopped_after {
                true => bytes.len() / 2,
                false => bytes.len(),
            };
            fs::write(file, &bytes[..end]).unwrap();
        }
        fs::write(dir.0.join(".checkpoint"), "half a chec").unwrap();

        // Nothing of it is served, and what is proved is the old tree.
        let log = Log::open(dir.store(), signer()).unwrap();
        assert_eq!(log.head().unwrap(), before);
        assert_eq!(log.read("tile/0/000").unwrap(), None);
        let proof = log.inclusion_proof(249, 250).unwrap();
        verify_inclusion(&proof, 249, &leaf(249), &before.tree).unwrap();

        append(&log, (250..600).map(leaf));
        for (path, bytes) in clean.files() {
            assert_eq!(log.read(&path).unwrap(), Some(bytes), "{path}");
        }
        let proof = log.consistency_proof(250, 600).unwrap();
        verify_consistency(&proof, &before.tree, &log.head().unwrap().tree).unwrap();
    }
}

impl TileStore for &Recorder<'_> {
    fn read(&self, path: &str) -> io::Result<Option<Vec<u8>>> {
        (**self).read(path)
    }

    fn commit(&self, commit: &Commit<'_>) -> io::Result<bool> {
        (**self).commit(commit)
    }
}

/// Two openings of one log stand for two processes: they share only the
/// directory. Whatever they and the readers do at the same time, there is one
/// history, with every leaf in it once.
#[test]
fn processes_that_append_at_the_same_time_make_one_history() {
    let dir = TempDir::new();
    Log::create(dir.store(), signer()).unwrap();
    let heads = Mutex::new(Vec::new());
    let working = AtomicU32::new(3);
    std::thread::scope(|threads| {
        for writer in 0..3 {
            let (heads, working, store) = (&heads, &working, dir.store());
            threads.spawn(move || {
                let log = Log::open(store, signer()).unwrap();
                for i in 0..60 {
                    let mine = (0..i % 4).map(|k| format!("{writer} {i} {k}").into_bytes());
                    let mine: Vec<_> = mine.collect();
                    let (first, head) = append(&log, mine.clone());
                    heads.lock().unwrap().push((first, mine, head));
                }
                working.fetch_sub(1, Ordering::SeqCst);
            });
        }
        for _ in 0..2 {
            let (working, store) = (&working, dir.store());
            threads.spawn(move || {
                let log = Log::open(store, signer()).unwrap();
                let mut last = Tree::empty();
                while working.load(Ordering::SeqCst) > 0 {
                    let now = tree(&log.head().unwrap());
                    let proof = log.consistency_proof(last.size, now.size).unwrap();
                    verify_consistency(&proof, &last, &now).unwrap();
                    if now.size > 0 {
                        let leaves = log.leaves(now.size - 1).unwrap();
                        let proof = log.inclusion_proof(now.size - 1, now.size).unwrap();
                        verify_inclusion(&proof, now.size - 1, &leaves[0], &now).unwrap();
                    }
                    last = now;
                }
            });
        }
    });

    let log = Log::open(dir.store(), signer()).unwrap();
    let last = tree(&log.head().unwrap());
    assert_eq!(last.size, 3 * 15 * (1 + 2 + 3));
    let mut stored = log.leaves(0).unwrap();
    stored.extend(log.leaves(256).unwrap());
    for (first, leaves, head) in heads.into_inner().unwrap() {
        let first = first as usize;
        assert_eq!(stored[first..first + leaves.len()], leaves);
        let proof = log.consistency_proof(head.tree.size, last.size).unwrap();
        verify_consistency(&proof, &tree(&head), &last).unwrap();
    }
}

#[test]
fn a_commit_follows_the_checkpoint_it_was_made_from() {
    let dir = TempDir::new();
    for store in [&dir.store() as &dyn TileStore, &MemStore::default()] {
        let commit = |old, new| {
            let tiles = vec![("tile/0/000.p/1".to_owned(), vec![1; 32])];
            let superseded = Vec::new();
            let commit = Commit {
                old,
                new,
                tiles,
                superseded,
            };
            store.commit(&commit).unwrap()
        };
        assert!(!commit(Some("a"), "b"));
        assert_eq!(store.read("checkpoint").unwrap(), None);
        assert_eq!(store.read("tile/0/000.p/1").unwrap(), None);
        assert!(commit(None, "a"));
        assert!(!commit(None, "b"));
        assert!(!commit(Some("b"), "c"));
        assert_eq!(store.read("checkpoint").unwrap(), Some(b"a".to_vec()));
        assert!(commit(Some("a"), "b"));
        assert_eq!(store.read("checkpoint").unwrap(), Some(b"b".to_vec()));
        assert!(store.read("tile/0/000.p/1").unwrap().is_some());
    }
}

/// Keeps a directory from being opened, so from being synced, while files and
/// directories can still be made in it. `None` for root on Unix, who may open
/// anything.
#[cfg(windows)]
fn unsyncable(dir: &Path) -> Option<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut alone = fs::File::options();
    alone.read(true).share_mode(0).custom_flags(0x0200_0000);
    Some(alone.open(dir).unwrap())
}

#[cfg(unix)]
fn unsyncable(dir: &Path) -> Option<impl Drop> {
    use std::os::unix::fs::PermissionsExt;
    struct Closed(std::path::PathBuf);
    impl Drop for Closed {
        fn drop(&mut self) {
            fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o300)).unwrap();
    let closed = Closed(dir.to_owned());
    fs::File::open(dir).is_err().then_some(closed)
}

/// A first commit that failed because a directory could not be synced is made
/// again. It must not take what the first one left for being there for good.
#[test]
fn a_first_commit_made_again_syncs_what_the_last_one_did_not() {
    let commit = |root: &Path, new| {
        FsStore::new(root).commit(&Commit {
            old: None,
            new,
            tiles: Vec::new(),
            superseded: Vec::new(),
        })
    };

    // The directory above the log, and the one above that.
    for above in ["", "one"] {
        let dir = TempDir::new();
        let above = dir.0.join(above);
        fs::create_dir_all(&above).unwrap();
        let (next, root) = (above.join("two"), above.join("two/log"));
        let Some(held) = unsyncable(&above) else {
            return;
        };
        for _ in 0..2 {
            commit(&root, "a").unwrap_err();
            assert!(!next.exists());
        }
        // Left by one that was stopped before it could sync, or made by
        // another that is about to. On Unix a directory that cannot be synced
        // is one this never made anything in.
        fs::create_dir(&next).unwrap();
        assert_eq!(commit(&root, "a").is_ok(), cfg!(unix));
        drop(held);
        assert_eq!(commit(&root, "a").unwrap(), cfg!(windows));
    }

    // Stopped with the checkpoint in place, where it may not stay.
    let dir = TempDir::new();
    fs::write(dir.0.join("checkpoint"), "a").unwrap();
    let held = unsyncable(&dir.0);
    commit(&dir.0, "b").unwrap_err();
    drop(held);
    assert!(!commit(&dir.0, "b").unwrap());
}

/// Changes, shortens and removes each file in turn. Whatever the log is then
/// asked for, it gives the right answer or says that it is damaged.
#[test]
fn damaged_storage_is_never_signed_or_proved() {
    let dir = TempDir::new();
    let log = Log::create(dir.store(), signer()).unwrap();
    append(&log, (0..300).map(leaf));
    let head = log.head().unwrap();
    let proofs = |log: &Log<FsStore>| {
        [
            log.inclusion_proof(0, 300),
            log.inclusion_proof(299, 300),
            log.inclusion_proof(3, 7),
            log.consistency_proof(100, 200),
            log.consistency_proof(256, 300),
        ]
    };
    let right: Vec<_> = proofs(&log).into_iter().map(Result::unwrap).collect();
    let leaves = [log.leaves(0).unwrap(), log.leaves(256).unwrap()];

    for (path, bytes) in dir.files() {
        if path == "checkpoint" {
            continue;
        }
        let file = dir.0.join(&path);
        let mut found = false;
        let mut flipped = bytes.clone();
        flipped[bytes.len() / 2] ^= 1;
        for bad in [Some(flipped), Some(bytes[..20].to_vec()), None] {
            match bad {
                Some(bad) => fs::write(&file, bad).unwrap(),
                None => fs::remove_file(&file).unwrap(),
            }
            let mut check = |ok: bool, error: Option<Error>| match error {
                None => assert!(ok, "{path}"),
                Some(Error::Damaged(_)) => found = true,
                Some(other) => panic!("{path}: {other}"),
            };
            for (got, right) in proofs(&log).into_iter().zip(&right) {
                check(got.as_ref().is_ok_and(|got| got == right), got.err());
            }
            for (got, right) in [log.leaves(0), log.leaves(256)].into_iter().zip(&leaves) {
                check(got.as_ref().is_ok_and(|got| got == right), got.err());
            }
            // Every file here but the full ones is needed to append.
            if path.contains(".p/") {
                let refused = log.append(&[b"next"]);
                assert!(matches!(refused, Err(Error::Damaged(_))), "{path}");
            }
            assert_eq!(log.head().unwrap(), head);
            fs::write(&file, &bytes).unwrap();
        }
        assert!(found, "{path}");
    }
}
