//! Witnessing: both ends of <https://c2sp.org/tlog-witness@v1.1.0>, without
//! the HTTP between them.
//!
//! A log asks with [`Log::witness_request`] and reads the answer with
//! [`read_answer`]. A [`Witness`] is who answers. With the feature `server` it
//! does so over HTTP (`witness::router`).
//!
//! `sign-subtree`, which the specification leaves optional, is not here: an
//! Ed25519 key cannot sign one (tlog-cosignature, "Ed25519").
//!
//! [`Log::witness_request`]: crate::log::Log::witness_request

#[cfg(feature = "server")]
mod http;
#[cfg(feature = "server")]
pub use http::router;

use crate::checkpoint::{decimal, hash, Checkpoint};
use crate::cosignature::{cosigned_text, Cosigned, Policy, WitnessKey};
use crate::log::{Commit, FsStore, TileStore, CHECKPOINT};
use crate::merkle::{verify_consistency, Hash, Tree};
use crate::note::{SecretKey, Unverified, VerifierKey, COSIGNATURE};
use crag_crypto::encoding::hex;
use crag_crypto::{sha256, Message};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

/// The most proof lines a request may have ("add-checkpoint").
const MAX_PROOF: usize = 63;

/// The file that says whose state a directory holds and for which logs: the
/// witness's key, and the name of each log it was ever started for, a line each.
const RECORD: &str = "witness";

/// What a log on record has in place of a checkpoint until one is cosigned. So
/// a file that is not there was lost.
const NOTHING_YET: &str = "nothing cosigned yet\n";

/// The key a witness signs with, under its name.
pub type Signer = SecretKey<COSIGNATURE>;

/// Why a checkpoint was not cosigned. The first five are the answers the
/// protocol has for it, and mean the same to the witness that gives them and
/// to the log that gets them.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// 400: not an `add-checkpoint` request, or one from a larger tree to a
    /// smaller.
    #[error("not a valid add-checkpoint request")]
    Malformed,
    /// 403: the key the witness has for this log did not sign the checkpoint.
    #[error("the checkpoint is not signed by the key this witness has for the log")]
    Unsigned,
    /// 404: the witness was not told to witness this log.
    #[error("this witness does not know the log")]
    UnknownLog,
    /// 409: the tree the witness cosigned last has this size, not the one the
    /// request starts from.
    #[error("this witness last cosigned a tree of {0} leaves")]
    Conflict(u64),
    /// 422: the proof does not show that the log only grew. If the log made it
    /// from its own tiles, the log has two histories.
    #[error("the tree does not extend the one this witness cosigned last")]
    Inconsistent,

    /// To the log: an answer the protocol does not have. The witness failed,
    /// or this is not one.
    #[error("the witness answered with status {0}")]
    Answer(u16),
    /// To the log: status 200, and no good cosignature of this witness.
    #[error("the witness did not send its cosignature: {0}")]
    Cosignature(crate::Error),

    /// The clock is behind the last cosignature. One made now would say that
    /// the larger tree was there before the smaller.
    #[error("this witness's clock is behind its last cosignature")]
    Clock,
    /// What is stored for this log is not a checkpoint of it that this witness
    /// cosigned, or is gone. It cosigns nothing more for that log.
    #[error("the state of this witness is damaged for the log {0}: {1}")]
    Damaged(String, crate::Error),
    #[error("the state of this witness failed: {0}")]
    State(#[from] io::Error),
    /// There is no state of a witness with this name and key here. If there
    /// was, it is lost or not mounted: do not start again with the same key.
    #[error("no state of this witness in this directory")]
    NoWitness,
    #[error("this directory already holds the state of a witness")]
    Exists,
    #[error("two keys for the log {0}")]
    TwoKeys(String),
}

impl Error {
    /// The HTTP status a witness answers with.
    pub fn status(&self) -> u16 {
        match self {
            Error::Malformed => 400,
            Error::Unsigned => 403,
            Error::UnknownLog => 404,
            Error::Conflict(_) => 409,
            Error::Inconsistent => 422,
            _ => 500,
        }
    }
}

/// Reads a witness's answer to [`crate::log::Log::witness_request`], and gives
/// back the checkpoint with the cosignature on it.
///
/// An earlier cosignature of the same witness makes way for the new one. The
/// lines after the log's own are put in order, so the same cosignatures give
/// the same bytes whoever answered first.
pub fn read_answer(
    checkpoint: &str,
    witness: &WitnessKey,
    status: u16,
    body: &[u8],
) -> Result<String, Error> {
    match status {
        200 => add_cosignature(checkpoint, witness, body).map_err(Error::Cosignature),
        400 => Err(Error::Malformed),
        403 => Err(Error::Unsigned),
        404 => Err(Error::UnknownLog),
        409 => Err(read_size(body).map_or(Error::Answer(409), Error::Conflict)),
        422 => Err(Error::Inconsistent),
        _ => Err(Error::Answer(status)),
    }
}

/// "The tree size of the latest cosigned checkpoint in decimal, followed by a
/// newline".
fn read_size(body: &[u8]) -> Option<u64> {
    decimal(std::str::from_utf8(body).ok()?.strip_suffix('\n')?)
}

pub(crate) fn add_cosignature(
    checkpoint: &str,
    witness: &WitnessKey,
    body: &[u8],
) -> Result<String, crate::Error> {
    let note = Unverified::parse(checkpoint.as_bytes())?;
    // As the spec proposes, the lines are read as those of the checkpoint they
    // are for. Those of other keys are ignored.
    let answer = [note.text.as_bytes(), b"\n", body].concat();
    let answer = Unverified::parse(&answer)?;
    let mut lines = answer.signatures.iter().filter(|line| witness.is_on(line));
    let line = lines.next().ok_or(crate::Error::Unsigned)?;
    witness.verify_cosignature(note.text, &line.bytes)?;

    let kept = note.signatures.iter().filter(|line| !witness.is_on(line));
    let mut lines: Vec<String> = kept.chain([line]).map(|line| line.to_string()).collect();
    lines[1..].sort();
    Ok(format!("{}\n{}", note.text, lines.concat()))
}

/// A witness: for each log it is told of, it keeps the last checkpoint it
/// cosigned and cosigns the next only if the log just grew from there.
///
/// It keeps nothing in memory between calls, and its methods read and write
/// files: call them from a thread that may block. Any number of threads and
/// processes may use one directory, on a local disk.
pub struct Witness {
    signer: Signer,
    /// This witness alone: what a stored checkpoint is checked with.
    own: Policy,
    /// By [`origin_hash`].
    logs: HashMap<String, Watched>,
}

struct Watched {
    key: VerifierKey,
    /// Holds the last cosigned checkpoint, or [`NOTHING_YET`]. Its `commit`
    /// replaces the one it was given and no other, which is what keeps two
    /// requests at once from taking the log back ("add-checkpoint", the race).
    state: FsStore,
}

impl Watched {
    /// What is stored, and the checkpoint it is once one was cosigned.
    fn latest(&self, own: &Policy) -> Result<(String, Option<Cosigned>), Error> {
        // A missing file is as damaged as an empty one. Taken for a log never
        // cosigned, it would let in a history that contradicts the one lost
        // (tlog-cosignature, "Cosigners").
        let note = self.state.read(CHECKPOINT)?.unwrap_or_default();
        if note == NOTHING_YET.as_bytes() {
            return Ok((NOTHING_YET.to_owned(), None));
        }
        let cosigned = own.check(&note, &self.key);
        let cosigned = cosigned.map_err(|e| Error::Damaged(self.key.name().to_owned(), e))?;
        let note = String::from_utf8(note).expect("a checkpoint that opens is UTF-8");
        Ok((note, Some(cosigned)))
    }
}

impl Witness {
    /// Starts a new witness, with its state in `dir`.
    ///
    /// It is a separate step from [`Witness::open`] because a witness whose
    /// state went missing must not quietly start again: it would cosign a
    /// history it has already seen contradicted.
    pub fn create(
        dir: impl Into<PathBuf>,
        signer: Signer,
        logs: Vec<VerifierKey>,
    ) -> Result<Witness, Error> {
        let dir = dir.into();
        let created = FsStore::with_head(&dir, RECORD).commit(&Commit {
            old: None,
            new: &identity(&signer),
            tiles: Vec::new(),
            superseded: Vec::new(),
        })?;
        if !created {
            return Err(Error::Exists);
        }
        Witness::open(dir, signer, logs)
    }

    /// Opens a witness that [`Witness::create`] made, with the same key.
    ///
    /// `logs` are the ones it cosigns for. One may be added or left out from
    /// one start to the next. What is stored for one left out stays, and the
    /// witness stays bound to it: a log it was once started for is never taken
    /// for a new one, also if its state goes missing.
    pub fn open(
        dir: impl AsRef<Path>,
        signer: Signer,
        logs: Vec<VerifierKey>,
    ) -> Result<Witness, Error> {
        let dir = dir.as_ref();
        let mut watched = HashMap::new();
        for key in logs {
            let hash = origin_hash(key.name());
            let state = FsStore::new(dir.join(&hash));
            let name = key.name().to_owned();
            if watched.insert(hash, Watched { key, state }).is_some() {
                return Err(Error::TwoKeys(name));
            }
        }
        let record = FsStore::with_head(dir, RECORD);
        while !put_on_record(&record, &identity(&signer), &watched)? {}
        let own = Policy::new(1, vec![signer.verifier_key().clone()]);
        Ok(Witness {
            signer,
            own: own.expect("one of one witness"),
            logs: watched,
        })
    }

    /// Answers `POST <prefix>/add-checkpoint`: the cosignature line, once the
    /// checkpoint is stored for good. `now` is the time in seconds since 1970.
    pub fn add_checkpoint(&self, body: &[u8], now: u64) -> Result<String, Error> {
        let request = Request::parse(body).ok_or(Error::Malformed)?;
        let origin = request.checkpoint.split('\n').next().unwrap_or_default();
        let log = self
            .logs
            .get(&origin_hash(origin))
            .ok_or(Error::UnknownLog)?;
        let (new, note) =
            Checkpoint::read(request.checkpoint.as_bytes(), &log.key).map_err(|e| match e {
                crate::Error::Malformed(_) => Error::Malformed,
                _ => Error::Unsigned,
            })?;
        let mut signatures = note.signatures.iter().filter(|line| log.key.is_on(line));
        let of_log = signatures.next().expect("the log's signature was checked");

        loop {
            let (stored, latest) = log.latest(&self.own)?;
            let (tree, time) = match &latest {
                Some(last) => (last.checkpoint.tree, last.time()),
                None => (Tree::empty(), None),
            };
            request.check(&tree, &new.tree)?;
            if time.is_some_and(|time| now < time) {
                return Err(Error::Clock);
            }
            let line = self.signer.cosign(note.text, now);
            let replaced = log.state.commit(&Commit {
                old: Some(&stored),
                // What is served later: the signatures that were checked and
                // no others.
                new: &format!("{}\n{of_log}{line}", note.text),
                tiles: Vec::new(),
                superseded: Vec::new(),
            })?;
            // Not when another request was faster: this one is checked again,
            // against what that one stored.
            if replaced {
                return Ok(line);
            }
        }
    }

    /// Answers `GET <prefix>/<origin hash>/checkpoint` ("Monitor Retrieval
    /// Mechanism"): the last checkpoint cosigned for a log, with the log's
    /// signature and this witness's. `None` is a 404.
    pub fn checkpoint(&self, origin_hash: &str) -> Result<Option<String>, Error> {
        let Some(log) = self.logs.get(origin_hash) else {
            return Ok(None);
        };
        let (note, latest) = log.latest(&self.own)?;
        Ok(latest.map(|_| note))
    }
}

/// The first line of this witness's [`RECORD`].
fn identity(signer: &Signer) -> String {
    format!("{}\n", signer.verifier_key())
}

/// Starts the logs that are not on record yet: each has [`NOTHING_YET`] stored
/// for good before its name is. `Ok(false)` when the record changed meanwhile.
fn put_on_record(
    record: &FsStore,
    identity: &str,
    logs: &HashMap<String, Watched>,
) -> Result<bool, Error> {
    let old = record.read(RECORD)?.ok_or(Error::NoWitness)?;
    let old = String::from_utf8(old).map_err(|_| Error::NoWitness)?;
    let names = old.strip_prefix(identity).ok_or(Error::NoWitness)?;
    let names: HashSet<&str> = names.lines().collect();
    let mut new = old.clone();
    for log in logs.values() {
        if names.contains(log.key.name()) {
            continue;
        }
        // Whatever stops this, it is stored whole or not at all: half of it
        // would pass for a damaged checkpoint from then on. If a checkpoint is
        // here all the same, because the record is an older one put back, that
        // one stays.
        log.state.commit(&Commit {
            old: None,
            new: NOTHING_YET,
            tiles: Vec::new(),
            superseded: Vec::new(),
        })?;
        new.push_str(log.key.name());
        new.push('\n');
    }
    Ok(new == old
        || record.commit(&Commit {
            old: Some(&old),
            new: &new,
            tiles: Vec::new(),
            superseded: Vec::new(),
        })?)
}

/// "The SHA-256 hash of the log's origin, hex encoded, in lowercase."
fn origin_hash(origin: &str) -> String {
    hex(&sha256(Message::external(origin.as_bytes())))
}

impl Signer {
    /// The signature line that says the checkpoint `text` is, at `time`, the
    /// latest of a log that only ever grew. Only a [`Witness`] knows that.
    fn cosign(&self, text: &str, time: u64) -> String {
        self.line(&time.to_be_bytes(), &cosigned_text(text, time))
    }
}

/// The body of an `add-checkpoint` request.
struct Request<'a> {
    old: u64,
    proof: Vec<Hash>,
    checkpoint: &'a str,
}

impl<'a> Request<'a> {
    fn parse(body: &'a [u8]) -> Option<Request<'a>> {
        let (lines, checkpoint) = std::str::from_utf8(body).ok()?.split_once("\n\n")?;
        let mut lines = lines.split('\n');
        let old = decimal(lines.next()?.strip_prefix("old ")?)?;
        let proof: Vec<Hash> = lines.map(hash).collect::<Option<_>>()?;
        (proof.len() <= MAX_PROOF).then_some(Request {
            old,
            proof,
            checkpoint,
        })
    }

    /// Whether to cosign `new` after `latest`, which is the empty tree for a
    /// log never cosigned. The checks are those of "add-checkpoint", in its
    /// order.
    fn check(&self, latest: &Tree, new: &Tree) -> Result<(), Error> {
        if self.old > new.size {
            return Err(Error::Malformed);
        }
        if self.old != latest.size {
            return Err(Error::Conflict(latest.size));
        }
        verify_consistency(&self.proof, latest, new).map_err(|_| Error::Inconsistent)
    }
}
