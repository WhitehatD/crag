//! A file that proves offline what was in a log. The README defines it.

use crate::checkpoint::{decimal, hash};
use crate::cosignature::{Cosigned, Policy};
use crate::merkle::{leaf_hash, proof_of_one, verify_leaf_hashes, Hash};
use crate::note::VerifierKey;
use crate::Error;
use crag_crypto::encoding::base64;
use std::fmt;
use std::str::FromStr;

/// The first line, with the version. Anything about the format that changes
/// what a reader must do changes it.
const HEADER: &str = "crag.sh/tlog-bundle@v1";

/// A checkpoint with its cosignatures, and the proof that some leaves are in
/// its tree. `log::Log::bundle` makes one.
///
/// Its text form, which `Display` writes and `parse` reads, is what a file
/// holds. Reading one checks nothing: [`Bundle::verify`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    leaves: Vec<u64>,
    proof: Vec<Hash>,
    checkpoint: String,
}

impl Bundle {
    #[cfg(feature = "log")]
    pub(crate) fn new(leaves: Vec<u64>, proof: Vec<Hash>, checkpoint: &str) -> Bundle {
        Bundle {
            leaves,
            proof,
            checkpoint: checkpoint.to_owned(),
        }
    }

    /// The numbers of the leaves it is about, in order.
    pub fn leaves(&self) -> &[u64] {
        &self.leaves
    }

    /// Checks all of it: that `log` signed the checkpoint, that enough
    /// witnesses cosigned it, and that `leaves` are its leaves with the numbers
    /// [`Bundle::leaves`] gives, in that order.
    ///
    /// The bundle does not hold the leaves. The caller makes each from the
    /// entry it stands for, and so cannot take the proof of one entry for that
    /// of another.
    ///
    /// For the log as of a time, compare [`Cosigned::time`] with it.
    pub fn verify(
        &self,
        leaves: &[&[u8]],
        log: &VerifierKey,
        policy: &Policy,
    ) -> Result<Cosigned, Error> {
        let cosigned = policy.check(self.checkpoint.as_bytes(), log)?;
        let hashes = self.hashes(leaves)?;
        verify_leaf_hashes(&self.proof, &hashes, &cosigned.checkpoint.tree)?;
        Ok(cosigned)
    }

    /// The bundle of leaf number `leaf` alone, for somebody who is shown that one
    /// and told nothing of the others. `leaves` are all of this one's, as for
    /// [`Bundle::verify`].
    pub fn only(&self, leaf: u64, leaves: &[&[u8]]) -> Result<Bundle, Error> {
        let hashes = self.hashes(leaves)?;
        let text = self.checkpoint.as_bytes();
        let size = crate::checkpoint::size(text).ok_or(Error::Malformed("bundle"))?;
        Ok(Bundle {
            leaves: vec![leaf],
            proof: proof_of_one(&self.proof, &hashes, size, leaf).ok_or(Error::Proof)?,
            checkpoint: self.checkpoint.clone(),
        })
    }

    /// The hash of each of its leaves, with its number.
    fn hashes(&self, leaves: &[&[u8]]) -> Result<Vec<(u64, Hash)>, Error> {
        if leaves.len() != self.leaves.len() {
            return Err(Error::Proof);
        }
        let hashes = leaves.iter().map(|leaf| leaf_hash(leaf));
        Ok(self.leaves.iter().copied().zip(hashes).collect())
    }
}

impl fmt::Display for Bundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{HEADER}")?;
        for leaf in &self.leaves {
            writeln!(f, "index {leaf}")?;
        }
        for hash in &self.proof {
            writeln!(f, "{}", base64(hash))?;
        }
        write!(f, "\n{}", self.checkpoint)
    }
}

impl FromStr for Bundle {
    type Err = Error;

    fn from_str(text: &str) -> Result<Bundle, Error> {
        let parse = || {
            let (lines, checkpoint) = text.split_once("\n\n")?;
            let mut lines = lines.split('\n').peekable();
            if lines.next()? != HEADER {
                return None;
            }
            let mut leaves = Vec::new();
            while let Some(leaf) = lines.peek().and_then(|line| line.strip_prefix("index ")) {
                leaves.push(decimal(leaf)?);
                lines.next();
            }
            Some(Bundle {
                leaves,
                proof: lines.map(hash).collect::<Option<_>>()?,
                checkpoint: checkpoint.to_owned(),
            })
        };
        parse().ok_or(Error::Malformed("bundle"))
    }
}
