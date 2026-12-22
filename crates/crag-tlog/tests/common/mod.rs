//! What more than one of the test files uses.

// Each of them is a program of its own, and none uses all of it.
#![allow(dead_code)]

use crag_crypto::ed25519::SigningKey;
use crag_tlog::log::{FsStore, Head, Log, MemStore};
use crag_tlog::note::{self, VerifierKey};
use crag_tlog::witness::{self, read_answer, Witness};
use crag_tlog::WitnessKey;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

fn secret(seed: u8) -> SigningKey {
    SigningKey::from_seed(&[seed; 32]).unwrap()
}

/// The log the witnesses here watch.
pub fn log_signer() -> note::Signer {
    note::Signer::new("log.example", secret(7)).unwrap()
}

pub fn log_key() -> VerifierKey {
    log_signer().verifier_key().clone()
}

/// A log of its own, with `leaf 0`, `leaf 1` and so on.
pub fn log_of(leaves: u64) -> (Log<MemStore>, Head) {
    let log = Log::create(MemStore::default(), log_signer()).unwrap();
    let head = grow(&log, leaves);
    (log, head)
}

pub fn leaf(i: u64) -> Vec<u8> {
    format!("leaf {i}").into_bytes()
}

/// Adds the leaves up to `size`.
pub fn grow(log: &Log<MemStore>, size: u64) -> Head {
    let from = log.head().unwrap().tree.size;
    let leaves: Vec<_> = (from..size).map(leaf).collect();
    let leaves: Vec<_> = leaves.iter().map(Vec::as_slice).collect();
    log.append(&leaves).unwrap().1
}

/// Another history under the same key and name: a log of `size` leaves that has
/// others from number `from` on.
pub fn forked(from: u64, size: u64) -> (Log<MemStore>, Head) {
    let log = Log::create(MemStore::default(), log_signer()).unwrap();
    let leaves: Vec<_> = (0..size)
        .map(|i| if i < from { leaf(i) } else { leaf(i + 1000) })
        .collect();
    let leaves: Vec<_> = leaves.iter().map(Vec::as_slice).collect();
    let (_, head) = log.append(&leaves).unwrap();
    (log, head)
}

/// Witness number `n`: `w1.example`, `w2.example`.
pub fn witness_signer(n: u8) -> witness::Signer {
    witness::Signer::new(&format!("w{n}.example"), secret(100 + n)).unwrap()
}

pub fn witness_key(n: u8) -> WitnessKey {
    witness_signer(n).verifier_key().clone()
}

/// Witness number `n` of that log, new.
pub fn witness(dir: &TempDir, n: u8) -> Witness {
    let dir = dir.0.join(format!("w{n}"));
    Witness::create(dir, witness_signer(n), vec![log_key()]).unwrap()
}

/// Has a checkpoint cosigned at `time` by witness number `n`, all the way from
/// the request to the checkpoint with the new line on it.
pub fn cosign(
    log: &Log<MemStore>,
    (witness, n): (&Witness, u8),
    old: u64,
    note: &str,
    time: u64,
) -> Result<String, witness::Error> {
    let request = log.witness_request(old, note).unwrap();
    let line = witness.add_checkpoint(request.as_bytes(), time)?;
    read_answer(note, &witness_key(n), 200, line.as_bytes())
}

/// A directory of its own for one test, removed at the end.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> TempDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "crag-tlog-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(name);
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn store(&self) -> FsStore {
        FsStore::new(&self.0)
    }

    /// Every file but the lock, by its path in the log.
    pub fn files(&self) -> Vec<(String, Vec<u8>)> {
        fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, Vec<u8>)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, files);
                } else if path.file_name().unwrap() != ".lock" {
                    let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                    files.push((name.replace('\\', "/"), fs::read(&path).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        walk(&self.0, &self.0, &mut files);
        files.sort();
        files
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
