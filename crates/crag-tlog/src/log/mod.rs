//! Keeping a log: appending to it, serving its files and proving what is in
//! it. For a server; see the crate's documentation.

mod store;
mod tile;

pub(crate) use store::CHECKPOINT;
pub use store::{Commit, FsStore, MemStore, TileStore};

use crate::bundle::Bundle;
use crate::checkpoint::Checkpoint;
use crate::merkle::{self, leaf_hash, node_hash, split, Hash, Tree};
use crate::note::Signer;
use crag_crypto::encoding::base64;
use std::collections::{BTreeSet, HashMap};
use std::io;
use std::sync::{Mutex, PoisonError};
use tile::{hashes_at, split_entry, Tile, WIDTH};

/// The longest leaf, in bytes: a bundle gives its length in 16 bits
/// (tlog-tiles, "Log entries").
pub const MAX_LEAF: usize = u16::MAX as usize;

/// Why the log did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The storage failed. After a failed append the leaves may be in the log
    /// or not: [`Log::leaves`] tells.
    #[error("the log's storage failed: {0}")]
    Store(#[from] io::Error),
    /// There is no log in this storage. If there was one, its storage is lost
    /// or not mounted: do not make a new log under the same name.
    #[error("no log in this storage")]
    NoLog,
    #[error("this storage already holds a log")]
    Exists,
    /// The stored checkpoint, or the one given, is not one this log's key
    /// signed.
    #[error("the checkpoint is not this log's: {0}")]
    Checkpoint(crate::Error),
    /// A file is missing, or not what the signed checkpoint commits to. The
    /// log signs and proves nothing from it.
    #[error("the log's storage is damaged at {0}")]
    Damaged(String),
    #[error("a leaf is longer than {MAX_LEAF} bytes")]
    LeafTooLong,
    /// The log has not reached this leaf or size, or the two sizes are the
    /// wrong way round.
    #[error("the log has no such leaf or tree")]
    OutOfRange,
}

/// The log's current checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub tree: Tree,
    /// The signed note, as it is served and given to those who check it.
    pub note: String,
}

/// A log, and the only thing that may sign for it.
///
/// It keeps nothing in memory between calls, so what is stored is always what
/// counts. Its methods read and write files: call them from a thread that may
/// block.
pub struct Log<S> {
    store: S,
    signer: Signer,
    /// Appends in this process take turns. Those of other processes are kept
    /// apart by [`TileStore::commit`].
    turn: Mutex<()>,
}

impl<S: TileStore> Log<S> {
    /// Starts a new log, with no leaves. `signer`'s name is the log's origin,
    /// and is its identity for good.
    ///
    /// It is a separate step from [`Log::open`] because a log whose storage
    /// went missing must not quietly start again from nothing: it would sign
    /// a second history.
    pub fn create(store: S, signer: Signer) -> Result<Log<S>, Error> {
        let note = sign(&signer, Tree::empty());
        let created = store.commit(&Commit {
            old: None,
            new: &note,
            tiles: Vec::new(),
            superseded: Vec::new(),
        })?;
        if !created {
            return Err(Error::Exists);
        }
        Log::open(store, signer)
    }

    /// Opens a log that [`Log::create`] made, with the same key.
    pub fn open(store: S, signer: Signer) -> Result<Log<S>, Error> {
        let log = Log {
            store,
            signer,
            turn: Mutex::new(()),
        };
        log.head()?;
        Ok(log)
    }

    /// The last checkpoint signed.
    pub fn head(&self) -> Result<Head, Error> {
        let note = self.store.read(CHECKPOINT)?.ok_or(Error::NoLog)?;
        Ok(Head {
            tree: self.signed(&note)?,
            note: String::from_utf8(note).expect("a checkpoint that opens is UTF-8"),
        })
    }

    /// Adds leaves at the end, in this order, and signs a checkpoint that
    /// covers them. Returns the number of the first one and that checkpoint;
    /// by then both are stored for good.
    ///
    /// All of the leaves go in or none does. One call writes a few files
    /// however many leaves it has, so pass together what arrives together.
    /// The log does not look for a leaf it already has.
    pub fn append(&self, leaves: &[&[u8]]) -> Result<(u64, Head), Error> {
        if leaves.iter().any(|leaf| leaf.len() > MAX_LEAF) {
            return Err(Error::LeafTooLong);
        }
        let _turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            let appended = self.at_head(|head, tiles| {
                if leaves.is_empty() {
                    return Ok(Some((head.tree.size, head.clone())));
                }
                let (tree, tiles, superseded) = extend(&head.tree, tiles, leaves)?;
                let note = sign(&self.signer, tree);
                let committed = self.store.commit(&Commit {
                    old: Some(&head.note),
                    new: &note,
                    tiles,
                    superseded,
                })?;
                Ok(committed.then_some((head.tree.size, Head { tree, note })))
            })?;
            // Nothing when another process moved the log on in between: the
            // leaves go after what it added.
            if let Some(appended) = appended {
                return Ok(appended);
            }
        }
    }

    /// The leaves from number `from` on: to the end of its bundle or of the
    /// log, at most 256. None at the end of the log.
    ///
    /// The log is ahead of its caller's own records if the machine stopped
    /// between an append and the note of it. Reading on from the last leaf
    /// the caller knows of brings them level.
    pub fn leaves(&self, from: u64) -> Result<Vec<Vec<u8>>, Error> {
        self.at_head(|head, tiles| {
            if from >= head.tree.size {
                return Ok(Vec::new());
            }
            let bundle = tiles.bundle(from)?;
            let mut rest = &bundle[..];
            let mut leaves = Vec::new();
            while let Some((leaf, after)) = split_entry(rest) {
                leaves.push(leaf.to_vec());
                rest = after;
            }
            Ok(leaves.split_off((from % WIDTH) as usize))
        })
    }

    /// The answer to `GET <prefix>/<path>` of the tlog-tiles API: the
    /// checkpoint, a tile or an entry bundle. `None` is a 404, and the answer
    /// for every path that is not one of these, whatever it contains.
    pub fn read(&self, path: &str) -> Result<Option<Vec<u8>>, Error> {
        if path == CHECKPOINT {
            return Ok(Some(self.head()?.note.into_bytes()));
        }
        let Some(asked) = Tile::parse(path) else {
            return Ok(None);
        };
        self.at_head(|head, tiles| {
            // Only what the checkpoint covers: a commit that did not finish
            // may have left more, and a tile is cached for ever once served.
            let Some(stored) = asked.in_tree(head.tree.size) else {
                return Ok(None);
            };
            // The narrower forms of a partial tile are deleted as it grows,
            // and cut from it here.
            let bytes = asked.cut(tiles.file(&stored)?);
            bytes.map(Some).ok_or_else(|| damaged(&stored))
        })
    }

    /// The proof that leaf `index` is in the tree of the first `size` leaves
    /// (RFC 9162 section 2.1.3), for [`crate::verify_inclusion`].
    ///
    /// `size` is that of the checkpoint the proof goes with: the current one
    /// or any earlier one.
    pub fn inclusion_proof(&self, index: u64, size: u64) -> Result<Vec<Hash>, Error> {
        self.at_head(|head, tiles| {
            if index >= size || size > head.tree.size {
                return Err(Error::OutOfRange);
            }
            let (tree, _) = tiles.checked_tree(size, &head.tree)?;
            tiles.inclusion(&[index], &tree)
        })
    }

    /// A [`Bundle`]: `checkpoint`, and one proof that the leaves with these
    /// numbers are in its tree.
    ///
    /// `checkpoint` is any this log signed, with the cosignatures it was given
    /// since, which go into the bundle as they are.
    pub fn bundle(
        &self,
        checkpoint: &str,
        leaves: impl IntoIterator<Item = u64>,
    ) -> Result<Bundle, Error> {
        let leaves: BTreeSet<u64> = leaves.into_iter().collect();
        let leaves: Vec<u64> = leaves.into_iter().collect();
        self.at(checkpoint, |tree, tiles| {
            if leaves.last().is_some_and(|last| *last >= tree.size) {
                return Err(Error::OutOfRange);
            }
            let proof = tiles.inclusion(&leaves, tree)?;
            Ok(Bundle::new(leaves.clone(), proof, checkpoint))
        })
    }

    /// The body of `POST <prefix>/add-checkpoint`, which asks a witness to
    /// cosign one of this log's checkpoints (tlog-witness, "add-checkpoint").
    /// [`crate::witness::read_answer`] reads what comes back.
    ///
    /// `old` is the size this witness cosigned last. 0 will do where it is not
    /// known: the answer is then [`crate::witness::Error::Conflict`] with the
    /// size to ask again with.
    pub fn witness_request(&self, old: u64, checkpoint: &str) -> Result<String, Error> {
        let proof = self.at(checkpoint, |tree, tiles| {
            if old > tree.size {
                return Err(Error::OutOfRange);
            }
            Ok(tiles.checked_tree(old, tree)?.1)
        })?;
        let mut body = format!("old {old}\n");
        for hash in proof {
            body += &format!("{}\n", base64(&hash));
        }
        Ok(body + "\n" + checkpoint)
    }

    /// The same checkpoint with a line in which the log says, for itself, that it
    /// was its latest at `time`, in seconds since 1970. It takes the place of an
    /// earlier such line.
    ///
    /// It is for a log that has no witness yet: somebody then has the word of
    /// whoever keeps it, signed, and can hold it against them. It is worth no more
    /// than that, and counts for no policy ([`crate::Cosigned::said`]).
    pub fn dated(&self, checkpoint: &str, time: u64) -> Result<String, Error> {
        self.signed(checkpoint.as_bytes())?;
        let (text, _) = checkpoint.rsplit_once("\n\n").expect("it is a signed note");
        let line = self.signer.date(&format!("{text}\n"), time);
        let clock = self.signer.verifier_key().clock();
        crate::witness::add_cosignature(checkpoint, &clock, line.as_bytes())
            .map_err(Error::Checkpoint)
    }

    /// The tree of a checkpoint this log signed.
    fn signed(&self, checkpoint: &[u8]) -> Result<Tree, Error> {
        let checkpoint = Checkpoint::open(checkpoint, self.signer.verifier_key());
        Ok(checkpoint.map_err(Error::Checkpoint)?.tree)
    }

    /// The proof that the tree of the first `new` leaves only added to that
    /// of the first `old` (RFC 9162 section 2.1.4), for
    /// [`crate::verify_consistency`].
    pub fn consistency_proof(&self, old: u64, new: u64) -> Result<Vec<Hash>, Error> {
        self.at_head(|head, tiles| {
            if old > new || new > head.tree.size {
                return Err(Error::OutOfRange);
            }
            let (new, _) = tiles.checked_tree(new, &head.tree)?;
            let (_, proof) = tiles.checked_tree(old, &new)?;
            Ok(proof)
        })
    }

    /// Runs `f` on the tree of a checkpoint this log signed, checked to be the
    /// one it still holds, and the tiles.
    fn at<T>(
        &self,
        checkpoint: &str,
        f: impl Fn(&Tree, &mut Tiles<'_, S>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let tree = self.signed(checkpoint.as_bytes())?;
        self.at_head(|head, tiles| {
            if tree.size > head.tree.size {
                return Err(Error::OutOfRange);
            }
            if tiles.checked_tree(tree.size, &head.tree)?.0 != tree {
                let leaves = format!("the tiles of the first {} leaves", tree.size);
                return Err(Error::Damaged(leaves));
            }
            f(&tree, tiles)
        })
    }

    /// Runs `f` on the current checkpoint and the tiles it needs, and again
    /// if a commit replaced them while it was reading.
    fn at_head<T>(
        &self,
        f: impl Fn(&Head, &mut Tiles<'_, S>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        loop {
            let head = self.head()?;
            let mut tiles = Tiles {
                store: &self.store,
                size: head.tree.size,
                read: HashMap::new(),
            };
            match f(&head, &mut tiles) {
                Err(Error::Damaged(_)) if self.head()? != head => continue,
                result => return result,
            }
        }
    }
}

fn sign(signer: &Signer, tree: Tree) -> String {
    let checkpoint = Checkpoint {
        tree,
        extensions: Vec::new(),
    };
    checkpoint
        .sign(signer)
        .expect("without extension lines there is nothing to refuse")
}

fn damaged(tile: &Tile) -> Error {
    Error::Damaged(tile.to_string())
}

/// The root of a full subtree, from the hashes at its bottom: a power of two
/// of them.
fn root_of(hashes: &[Hash]) -> Hash {
    match hashes {
        [hash] => *hash,
        _ => {
            let (left, right) = hashes.split_at(hashes.len() / 2);
            node_hash(&root_of(left), &root_of(right))
        }
    }
}

/// The hashes of a tree that are not yet under a full tile, lowest level
/// first: each level's partial tile, or nothing where the last tile is full.
/// They are all it takes to add leaves.
struct Edge(Vec<Vec<Hash>>);

impl Edge {
    /// The root of the whole tree. Each level's hashes fall into full
    /// subtrees, one for each bit of their number, and the tree joins them
    /// from the smallest, on the right, to the largest (RFC 9162 section
    /// 2.1.2, step 3).
    fn root(&self) -> Hash {
        let mut root = None;
        for level in &self.0 {
            let mut rest = &level[..];
            while !rest.is_empty() {
                let (before, last) = rest.split_at(rest.len() & (rest.len() - 1));
                let left = root_of(last);
                root = Some(root.map_or(left, |right| node_hash(&left, &right)));
                rest = before;
            }
        }
        root.unwrap_or(Tree::empty().root)
    }
}

type Files = Vec<(String, Vec<u8>)>;

/// The tree `old` with `leaves` added: the new tree, the files to write and
/// the paths of those they replace.
fn extend<S: TileStore>(
    old: &Tree,
    tiles: &mut Tiles<'_, S>,
    leaves: &[&[u8]],
) -> Result<(Tree, Files, Vec<String>), Error> {
    let mut edge = tiles.edge()?;
    // A tree that was damaged is not signed again.
    if edge.root() != old.root {
        return Err(Error::Damaged("the tiles at its end".to_owned()));
    }
    let mut bundle = match old.size % WIDTH {
        0 => Vec::new(),
        _ => tiles.bundle(old.size - 1)?,
    };

    // The last tile of a level in a tree of `size` leaves, in both its forms.
    let last = |level: Option<u32>, size: u64| {
        let hashes = hashes_at(level.unwrap_or(0), size);
        Tile::holding(level, hashes.checked_sub(1)?, size)
    };
    let name = |tile: Option<Tile>| tile.expect("the level has hashes").to_string();
    let mut files = Files::new();
    let mut size = old.size;
    for leaf in leaves {
        size += 1;
        bundle.extend_from_slice(&(leaf.len() as u16).to_be_bytes());
        bundle.extend_from_slice(leaf);
        let mut hash = leaf_hash(leaf);
        // A tile that fills up is written, and its root goes into the level
        // above.
        for level in 0.. {
            if edge.0.len() == level as usize {
                edge.0.push(Vec::new());
            }
            let hashes = &mut edge.0[level as usize];
            hashes.push(hash);
            if hashes.len() < WIDTH as usize {
                break;
            }
            hash = root_of(hashes);
            files.push((name(last(Some(level), size)), hashes.concat()));
            hashes.clear();
            if level == 0 {
                files.push((name(last(None, size)), std::mem::take(&mut bundle)));
            }
        }
    }

    // The partial tiles that are left, and those that were there before.
    let mut superseded = Vec::new();
    let levels = (0..edge.0.len() as u32).map(Some).chain([None]);
    for level in levels {
        let (before, after) = (last(level, old.size), last(level, size));
        if before == after {
            continue;
        }
        let partial = |tile: &Tile| tile.is_partial();
        superseded.extend(before.filter(partial).map(|tile| tile.to_string()));
        if let Some(tile) = after.filter(partial) {
            let bytes = match level {
                Some(level) => edge.0[level as usize].concat(),
                None => std::mem::take(&mut bundle),
            };
            files.push((tile.to_string(), bytes));
        }
    }
    let root = edge.root();
    Ok((Tree { size, root }, files, superseded))
}

/// The tiles of the tree a checkpoint commits to, read as they are needed.
struct Tiles<'a, S> {
    store: &'a S,
    size: u64,
    read: HashMap<Tile, Vec<Hash>>,
}

impl<S: TileStore> Tiles<'_, S> {
    fn file(&self, tile: &Tile) -> Result<Vec<u8>, Error> {
        let bytes = self.store.read(&tile.to_string())?;
        bytes
            .and_then(|bytes| tile.cut(bytes))
            .ok_or_else(|| damaged(tile))
    }

    /// The tile of `level` that holds hash number `hash`.
    fn hashes(&mut self, level: u32, hash: u64) -> Result<&[Hash], Error> {
        let tile = Tile::holding(Some(level), hash, self.size).ok_or(Error::OutOfRange)?;
        if !self.read.contains_key(&tile) {
            let bytes = self.file(&tile)?;
            self.read.insert(tile, bytes.as_chunks().0.to_vec());
        }
        Ok(&self.read[&tile])
    }

    /// The bundle that holds leaf `leaf`, checked against the leaf hashes.
    fn bundle(&mut self, leaf: u64) -> Result<Vec<u8>, Error> {
        let tile = Tile::holding(None, leaf, self.size).ok_or(Error::OutOfRange)?;
        let bundle = self.file(&tile)?;
        let mut rest = &bundle[..];
        for hash in self.hashes(0, leaf)? {
            match split_entry(rest) {
                Some((leaf, after)) if leaf_hash(leaf) == *hash => rest = after,
                _ => return Err(damaged(&tile)),
            }
        }
        Ok(bundle)
    }

    fn edge(&mut self) -> Result<Edge, Error> {
        let mut edge = Vec::new();
        for level in 0.. {
            match hashes_at(level, self.size) {
                0 => break,
                n if n % WIDTH == 0 => edge.push(Vec::new()),
                n => edge.push(self.hashes(level, n - 1)?.to_vec()),
            }
        }
        Ok(Edge(edge))
    }

    /// The root of the full subtree of `leaves` leaves that starts at `from`:
    /// a power of two of them, at a multiple of that power.
    fn subtree(&mut self, from: u64, leaves: u64) -> Result<Hash, Error> {
        let height = leaves.trailing_zeros();
        let (level, in_tile) = (height / 8, height % 8);
        let first = from >> (8 * level);
        let start = (first % WIDTH) as usize;
        let hashes = self.hashes(level, first)?;
        Ok(root_of(&hashes[start..start + (1 << in_tile)]))
    }

    /// `MTH(D[from:to])` of RFC 9162 section 2.1.1, for the ranges its
    /// recursion makes.
    fn root(&mut self, from: u64, to: u64) -> Result<Hash, Error> {
        match to - from {
            0 => Ok(Tree::empty().root),
            leaves if leaves.is_power_of_two() => self.subtree(from, leaves),
            leaves => {
                let middle = from + split(leaves);
                Ok(node_hash(
                    &self.root(from, middle)?,
                    &self.root(middle, to)?,
                ))
            }
        }
    }

    /// The proof that the leaves with these numbers, in order, are in `tree`,
    /// checked.
    fn inclusion(&mut self, leaves: &[u64], tree: &Tree) -> Result<Vec<Hash>, Error> {
        let mut proof = Vec::new();
        self.path(leaves, 0, tree.size, &mut proof)?;
        let hashes = leaves.iter().map(|i| Ok((*i, self.subtree(*i, 1)?)));
        let hashes = hashes.collect::<Result<Vec<_>, Error>>()?;
        merkle::verify_leaf_hashes(&proof, &hashes, tree).map_err(|_| {
            let (first, last) = (leaves[0], leaves[leaves.len() - 1]);
            Error::Damaged(format!("the tiles of the leaves from {first} to {last}"))
        })?;
        Ok(proof)
    }

    /// `PATH(leaf, D[from:to])` of RFC 9162 section 2.1.3.1, for several leaves
    /// at once: the root of each subtree that has none of them and whose
    /// sibling has. Leaves keep their numbers in the whole tree here, and below.
    fn path(
        &mut self,
        leaves: &[u64],
        from: u64,
        to: u64,
        proof: &mut Vec<Hash>,
    ) -> Result<(), Error> {
        if leaves.is_empty() || to - from == 1 {
            return Ok(());
        }
        let middle = from + split(to - from);
        let (left, right) = leaves.split_at(leaves.partition_point(|i| *i < middle));
        self.path(left, from, middle, proof)?;
        self.path(right, middle, to, proof)?;
        if left.is_empty() {
            proof.push(self.root(from, middle)?);
        } else if right.is_empty() {
            proof.push(self.root(middle, to)?);
        }
        Ok(())
    }

    /// `PROOF(old, D[0:new])` of RFC 9162 section 2.1.4.1, and an empty proof
    /// where there is nothing to prove.
    fn consistency(&mut self, old: u64, new: u64) -> Result<Vec<Hash>, Error> {
        if old == 0 {
            return Ok(Vec::new());
        }
        self.subproof(old, 0, new, true)
    }

    /// `SUBPROOF(old, D[from:to], known)`.
    fn subproof(&mut self, old: u64, from: u64, to: u64, known: bool) -> Result<Vec<Hash>, Error> {
        if old == to {
            return match known {
                true => Ok(Vec::new()),
                false => Ok(vec![self.root(from, to)?]),
            };
        }
        let middle = from + split(to - from);
        let (mut proof, sibling) = if old <= middle {
            (
                self.subproof(old, from, middle, known)?,
                self.root(middle, to)?,
            )
        } else {
            (
                self.subproof(old, middle, to, false)?,
                self.root(from, middle)?,
            )
        };
        proof.push(sibling);
        Ok(proof)
    }

    /// The tree of the first `size` leaves, with the proof that `later` grew
    /// from it, checked. Starting from the signed tree, this is what keeps a
    /// damaged tile out of every proof.
    fn checked_tree(&mut self, size: u64, later: &Tree) -> Result<(Tree, Vec<Hash>), Error> {
        let root = self.root(0, size)?;
        let tree = Tree { size, root };
        let proof = self.consistency(size, later.size)?;
        merkle::verify_consistency(&proof, &tree, later)
            .map_err(|_| Error::Damaged(format!("the tiles of the first {size} leaves")))?;
        Ok((tree, proof))
    }
}
