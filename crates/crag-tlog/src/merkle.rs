//! The Merkle tree of RFC 6962 section 2.1 (the same tree as RFC 9162
//! section 2.1, with SHA-256), and the checks of its two proofs.

use crate::Error;
use crag_crypto::Sha256;

/// A SHA-256 hash in the tree.
pub type Hash = [u8; 32];

/// A tree of `size` leaves: everything one root hash commits to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tree {
    pub size: u64,
    pub root: Hash,
}

impl Tree {
    /// The tree with no leaves. Its root is the hash of the empty string.
    pub fn empty() -> Tree {
        Tree {
            size: 0,
            root: Sha256::external().finish(),
        }
    }
}

/// `SHA-256(0x00 || leaf)`. The first byte keeps a leaf from passing for a
/// node, and the other way round.
pub(crate) fn leaf_hash(leaf: &[u8]) -> Hash {
    let mut hash = Sha256::external();
    hash.update(&[0]);
    hash.update(leaf);
    hash.finish()
}

/// `SHA-256(0x01 || left || right)`.
pub(crate) fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut hash = Sha256::external();
    hash.update(&[1]);
    hash.update(left);
    hash.update(right);
    hash.finish()
}

/// Checks that `leaf` is leaf number `index` (from 0) of `tree`.
///
/// It takes the leaf's bytes, not its hash: an inner node of the tree given
/// as a "leaf hash" would have a valid proof.
pub fn verify_inclusion(proof: &[Hash], index: u64, leaf: &[u8], tree: &Tree) -> Result<(), Error> {
    verify_leaf_hashes(proof, &[(index, leaf_hash(leaf))], tree)
}

/// Checks that each of these is the hash of the leaf with this number. They
/// are in the order of their numbers, and one proof covers all of them.
pub(crate) fn verify_leaf_hashes(
    proof: &[Hash],
    leaves: &[(u64, Hash)],
    tree: &Tree,
) -> Result<(), Error> {
    let in_order = leaves.is_sorted_by(|a, b| a.0 < b.0);
    let in_tree = leaves.last().is_none_or(|(last, _)| *last < tree.size);
    let mut rest = proof.iter();
    let valid = in_order
        && in_tree
        && (leaves.is_empty() || root_over(leaves, 0, tree.size, &mut rest) == Some(tree.root))
        && rest.next().is_none();
    if valid {
        Ok(())
    } else {
        Err(Error::Proof)
    }
}

/// `MTH(D[from:to])` of RFC 9162 section 2.1.1, from the hashes of some of
/// those leaves, at least one. Each subtree that has none of them takes its
/// root from the proof.
///
/// The roots come in the order of `PATH` in section 2.1.3.1: a half with
/// leaves in it goes before its sibling. So with one leaf the proof is the
/// inclusion proof of the RFC.
fn root_over(
    leaves: &[(u64, Hash)],
    from: u64,
    to: u64,
    proof: &mut std::slice::Iter<'_, Hash>,
) -> Option<Hash> {
    if to - from == 1 {
        return Some(leaves[0].1);
    }
    let middle = from + split(to - from);
    let (left, right) = leaves.split_at(leaves.partition_point(|(i, _)| *i < middle));
    let (left, right) = if left.is_empty() {
        let right = root_over(right, middle, to, proof)?;
        (*proof.next()?, right)
    } else if right.is_empty() {
        let left = root_over(left, from, middle, proof)?;
        (left, *proof.next()?)
    } else {
        (
            root_over(left, from, middle, proof)?,
            root_over(right, middle, to, proof)?,
        )
    };
    Some(node_hash(&left, &right))
}

/// The inclusion proof of leaf number `leaf`, from a proof that covers it with
/// others (`leaves`) in a tree of `size` leaves. `None` when that is no such proof,
/// or is not about this leaf. Whether it holds is for whoever checks the new one.
pub(crate) fn proof_of_one(
    proof: &[Hash],
    leaves: &[(u64, Hash)],
    size: u64,
    leaf: u64,
) -> Option<Vec<Hash>> {
    let in_order = leaves.is_sorted_by(|a, b| a.0 < b.0);
    let is_one = leaves.iter().any(|(i, _)| *i == leaf);
    if !in_order || !is_one || leaves.last()?.0 >= size {
        return None;
    }
    let mut rest = proof.iter();
    let path = path_to(leaf, leaves, 0, size, &mut rest)?;
    rest.next().is_none().then_some(path)
}

/// What [`root_over`] does, and keeps of it the sibling of each half that `leaf`,
/// one of `leaves`, is in: the lowest first, as in its own proof.
fn path_to(
    leaf: u64,
    leaves: &[(u64, Hash)],
    from: u64,
    to: u64,
    proof: &mut std::slice::Iter<'_, Hash>,
) -> Option<Vec<Hash>> {
    if to - from == 1 {
        return Some(Vec::new());
    }
    let middle = from + split(to - from);
    let (left, right) = leaves.split_at(leaves.partition_point(|(i, _)| *i < middle));
    let (mut path, sibling) = if leaf < middle {
        let path = path_to(leaf, left, from, middle, proof)?;
        let sibling = match right {
            [] => *proof.next()?,
            _ => root_over(right, middle, to, proof)?,
        };
        (path, sibling)
    } else if left.is_empty() {
        let path = path_to(leaf, right, middle, to, proof)?;
        (path, *proof.next()?)
    } else {
        let sibling = root_over(left, from, middle, proof)?;
        (path_to(leaf, right, middle, to, proof)?, sibling)
    };
    path.push(sibling);
    Some(path)
}

/// The largest power of two smaller than `leaves`, which is at least 2: where
/// a tree of that many parts in its two halves (RFC 9162 section 2.1.1).
pub(crate) fn split(leaves: u64) -> u64 {
    1 << (leaves - 1).ilog2()
}

/// Checks that `new` holds the leaves of `old`, unchanged and in the same
/// places, and only adds to them: the log has not rewritten its history.
///
/// Between two trees of one size, and from the empty tree, the proof is
/// empty. No other tree has size 0 (tlog-witness, "add-checkpoint").
pub fn verify_consistency(proof: &[Hash], old: &Tree, new: &Tree) -> Result<(), Error> {
    let valid = if old.size == 0 {
        proof.is_empty() && *old == Tree::empty() && (new.size > 0 || old == new)
    } else if old.size == new.size {
        proof.is_empty() && old.root == new.root
    } else {
        old.size < new.size && is_extended_by(proof, old, new)
    };
    if valid {
        Ok(())
    } else {
        Err(Error::Proof)
    }
}

/// RFC 9162 section 2.1.4.2, step by step, for `0 < old.size < new.size`.
fn is_extended_by(proof: &[Hash], old: &Tree, new: &Tree) -> bool {
    if proof.is_empty() {
        return false;
    }
    // A tree of a power of two leaves is itself a node of the larger one, and
    // the proof leaves it out.
    let whole = old.size.is_power_of_two().then_some(&old.root);
    let mut path = whole.into_iter().chain(proof);

    let (mut node, mut last) = (old.size - 1, new.size - 1);
    while node & 1 == 1 {
        node >>= 1;
        last >>= 1;
    }
    let first = *path.next().expect("the proof is not empty");
    let (mut old_root, mut new_root) = (first, first);
    for hash in path {
        if last == 0 {
            return false;
        }
        if node & 1 == 1 || node == last {
            old_root = node_hash(hash, &old_root);
            new_root = node_hash(hash, &new_root);
            while node & 1 == 0 && node != 0 {
                node >>= 1;
                last >>= 1;
            }
        } else {
            new_root = node_hash(&new_root, hash);
        }
        node >>= 1;
        last >>= 1;
    }
    last == 0 && old_root == old.root && new_root == new.root
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_crypto::encoding::{hex, unbase64};
    use serde_json::Value;

    /// transparency-dev/merkle, `rfc6962/rfc6962_test.go`.
    #[test]
    fn leaves_nodes_and_nothing_hash_as_rfc_6962_says() {
        let node = |left: &[u8], right: &[u8]| {
            let mut hash = Sha256::external();
            for part in [&[1], left, right] {
                hash.update(part);
            }
            hash.finish()
        };
        for (hash, expected) in [
            (
                Tree::empty().root,
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                leaf_hash(b""),
                "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d",
            ),
            (
                leaf_hash(b"L123456"),
                "395aa064aa4c29f7010acfe3f25db9485bbd4b91897b6ad7ad547639252b4d56",
            ),
            (
                node(b"N123", b"N456"),
                "aa217fe888e47007fa15edab33c2b492a722cb106c64667fc2b044444de66bbb",
            ),
        ] {
            assert_eq!(hex(&hash), expected);
        }
        let (left, right) = (leaf_hash(b"Hello"), leaf_hash(b"World"));
        assert_eq!(node_hash(&left, &right), node(&left, &right));
    }

    /// Some cases give "don't care 1" for a root, or bytes cut short. The hash
    /// of those stands for them, so equal ones stay equal and others do not.
    fn hash(value: &Value) -> Hash {
        let bytes = unbase64(value.as_str().unwrap()).unwrap();
        let other = |_| leaf_hash(&bytes);
        bytes[..].try_into().unwrap_or_else(other)
    }

    fn hashes(values: &Value) -> Vec<Hash> {
        let none = Vec::new();
        values
            .as_array()
            .unwrap_or(&none)
            .iter()
            .map(hash)
            .collect()
    }

    /// Runs `check` on each case of transparency-dev/merkle's `testdata`.
    fn vectors(kind: &str, check: impl Fn(&Value) -> Result<(), Error>) {
        let all = include_str!("../tests/vectors/ct_merkle.json");
        let all: Value = serde_json::from_str(all).unwrap();
        let cases = all[kind].as_array().unwrap();
        assert_eq!(cases.len(), 98);
        for case in cases {
            let file = case["file"].as_str().unwrap();
            let differs = [
                // Theirs refuses every proof from the empty tree, as saying
                // nothing. tlog-witness has the empty proof for it.
                "consistency/additional/size1-is-zero-and-size2-is-not-zero.json",
                // A root and leaf hash of no bytes, which `Hash` cannot hold.
                // With what stands for them it is a good tree of one leaf.
                "inclusion/single-entry/empty-root-and-leaf.json",
            ];
            let valid = !case["wantErr"].as_bool().unwrap() || differs.contains(&file);
            assert_eq!(check(case).is_ok(), valid, "{file}");
        }
    }

    #[test]
    fn certificate_transparency_inclusion_proofs() {
        vectors("inclusion", |case| {
            let tree = Tree {
                size: case["treeSize"].as_u64().unwrap(),
                root: hash(&case["root"]),
            };
            let index = case["leafIdx"].as_u64().unwrap();
            let leaf = hash(&case["leafHash"]);
            verify_leaf_hashes(&hashes(&case["proof"]), &[(index, leaf)], &tree)
        });
    }

    #[test]
    fn certificate_transparency_consistency_proofs() {
        vectors("consistency", |case| {
            let tree = |size: &str, root: &str| Tree {
                size: case[size].as_u64().unwrap(),
                root: hash(&case[root]),
            };
            let (old, new) = (tree("size1", "root1"), tree("size2", "root2"));
            verify_consistency(&hashes(&case["proof"]), &old, &new)
        });
    }

    #[test]
    fn every_tree_grew_from_the_empty_one_and_from_no_other_of_no_leaves() {
        let tree = Tree {
            size: 1,
            root: leaf_hash(b"a"),
        };
        assert_eq!(verify_consistency(&[], &Tree::empty(), &tree), Ok(()));
        let false_empty = Tree { size: 0, ..tree };
        for new in [&tree, &false_empty, &Tree::empty()] {
            let refused = verify_consistency(&[], &false_empty, new);
            assert_eq!(refused, Err(Error::Proof));
        }
        let refused = verify_consistency(&[], &Tree::empty(), &false_empty);
        assert_eq!(refused, Err(Error::Proof));
        assert_eq!(
            verify_consistency(&[tree.root], &Tree::empty(), &tree),
            Err(Error::Proof)
        );
    }

    #[test]
    fn the_largest_sizes_do_not_overflow() {
        let tree = Tree {
            size: u64::MAX,
            root: [0; 32],
        };
        let older = Tree {
            size: u64::MAX - 1,
            root: [1; 32],
        };
        for length in [0, 1, 63, 64, 65, 200] {
            let proof = vec![[2; 32]; length];
            for index in [0, 1 << 63, u64::MAX - 1, u64::MAX] {
                assert!(verify_inclusion(&proof, index, b"", &tree).is_err());
            }
            assert!(verify_consistency(&proof, &older, &tree).is_err());
            assert!(verify_consistency(&proof, &Tree { size: 1, ..older }, &tree).is_err());
        }
    }
}
