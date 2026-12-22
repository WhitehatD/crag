//! Witnesses' signatures on a log's checkpoints, and how many of them a
//! checkpoint needs. <https://c2sp.org/tlog-cosignature@v1.1.0>, with Ed25519.

use crate::note::{Key, VerifierKey, COSIGNATURE};
use crate::{Checkpoint, Error};

/// The key a witness's cosignatures are checked with. It is written like a
/// log's, and neither parses as the other.
pub type WitnessKey = Key<COSIGNATURE>;

/// One witness's statement about a checkpoint: that every tree of this log it
/// ever saw grew into this one, and that at `time` it knew of none larger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cosignature {
    pub witness: String,
    /// Seconds since 1970, by the witness's clock.
    pub time: u64,
}

/// A checkpoint its log signed and enough witnesses cosigned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cosigned {
    pub checkpoint: Checkpoint,
    /// One for each witness of the policy that cosigned, enough or more, in
    /// the order they are written.
    pub cosignatures: Vec<Cosignature>,
    /// The time the log itself put on it, in seconds since 1970. It is the word of
    /// whoever keeps the log, and no witness's.
    pub said: Option<u64>,
    /// How many the policy asks for.
    quorum: usize,
}

impl Cosigned {
    /// The time by which enough witnesses had cosigned, so the log held at least
    /// this tree. `None` if the policy asks for none: a log says no time.
    ///
    /// Of a policy of K witnesses it is the K-th earliest time. The later ones
    /// do not move it, so one witness whose clock is ahead cannot hide what the
    /// others saw in time.
    pub fn time(&self) -> Option<u64> {
        // Sorting them would add 3 KB to a device's program.
        let by = |time| self.cosignatures.iter().filter(|c| c.time <= time).count();
        let times = self.cosignatures.iter().map(|c| c.time);
        times
            .filter(|time| self.quorum > 0 && by(*time) >= self.quorum)
            .min()
    }
}

/// The witnesses someone trusts, and how many of them must have cosigned a
/// checkpoint before it counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    quorum: usize,
    witnesses: Vec<WitnessKey>,
}

impl Policy {
    /// `quorum` of `witnesses`. A log without witnesses has a policy of 0 of
    /// none, under which a checkpoint needs the log's signature alone.
    ///
    /// Ask for more than half of them. With fewer, two histories of the log can
    /// each find a quorum and no witness is at fault.
    ///
    /// No two of them have one name or one public key. An Ed25519 cosignature
    /// does not say whose it is, so one key under two names would count twice.
    pub fn new(quorum: usize, witnesses: Vec<WitnessKey>) -> Result<Policy, Error> {
        let repeated = witnesses.iter().enumerate().any(|(i, a)| {
            let mut earlier = witnesses[..i].iter();
            earlier.any(|b| a.name() == b.name() || a.public() == b.public())
        });
        if repeated || quorum > witnesses.len() {
            return Err(Error::Policy);
        }
        Ok(Policy { quorum, witnesses })
    }

    /// Reads a checkpoint, and checks that `log` signed it and that enough
    /// witnesses cosigned it.
    ///
    /// Signatures of others are ignored. One that says it is of a witness here
    /// and does not verify spoils the checkpoint, however many others do
    /// (signed-note, "Signatures"). So does a false time of the log's own.
    ///
    /// A policy in which the log's key is a witness is refused: it would count the
    /// word of whoever keeps the log as somebody else's.
    pub fn check(&self, note: &[u8], log: &VerifierKey) -> Result<Cosigned, Error> {
        if self.witnesses.iter().any(|key| key.is_the_key_of(log)) {
            return Err(Error::Policy);
        }
        let (checkpoint, note) = Checkpoint::read(note, log)?;
        let clock = log.clock();
        let mut said = None;
        let mut cosignatures = Vec::new();
        for line in &note.signatures {
            if clock.is_on(line) {
                said = Some(clock.verify_cosignature(note.text, &line.bytes)?);
            }
            if let Some(witness) = self.witnesses.iter().find(|key| key.is_on(line)) {
                cosignatures.push(Cosignature {
                    witness: witness.name().to_owned(),
                    time: witness.verify_cosignature(note.text, &line.bytes)?,
                });
            }
        }
        if cosignatures.len() < self.quorum {
            return Err(Error::Quorum {
                needed: self.quorum,
                found: cosignatures.len(),
            });
        }
        Ok(Cosigned {
            checkpoint,
            cosignatures,
            said,
            quorum: self.quorum,
        })
    }

    /// The log as of `time`: of these checkpoints of it, the latest that enough
    /// witnesses had cosigned at or before then.
    ///
    /// One with too few cosignatures, or with none, is passed over. Any other
    /// fault in one is an error, for it is not as it was stored.
    ///
    /// Every signature on every one of them is checked. Where there are many,
    /// store each with its [`Cosigned::time`] and look only at the last by
    /// size that is not after `time`.
    pub fn as_of<'a>(
        &self,
        time: u64,
        notes: impl IntoIterator<Item = &'a str>,
        log: &VerifierKey,
    ) -> Result<Option<(&'a str, Cosigned)>, Error> {
        let mut latest: Option<(&str, Cosigned)> = None;
        // The same tree cosigned again says that it was still the latest.
        let rank = |cosigned: &Cosigned| (cosigned.checkpoint.tree.size, cosigned.time());
        for note in notes {
            let cosigned = match self.check(note.as_bytes(), log) {
                Err(Error::Quorum { .. }) => continue,
                cosigned => cosigned?,
            };
            if cosigned.time().is_some_and(|by| by <= time)
                && latest
                    .as_ref()
                    .is_none_or(|(_, l)| rank(l) < rank(&cosigned))
            {
                latest = Some((note, cosigned));
            }
        }
        Ok(latest)
    }
}

impl WitnessKey {
    /// The time a cosignature of this key gives, once it verifies: 8 bytes
    /// before the signature and part of what is signed ("Checkpoint
    /// cosignatures").
    pub(crate) fn verify_cosignature(&self, text: &str, bytes: &[u8]) -> Result<u64, Error> {
        let (time, signature) = bytes
            .split_first_chunk()
            .ok_or_else(|| Error::Signature(self.to_string()))?;
        let time = u64::from_be_bytes(*time);
        self.verify(&cosigned_text(text, time), signature)?;
        Ok(time)
    }
}

/// What an Ed25519 cosigner signs for the checkpoint `text` ("Ed25519"). The
/// first line keeps it from passing for any other signed text.
pub(crate) fn cosigned_text(text: &str, time: u64) -> String {
    format!("cosignature/v1\ntime {time}\n{text}")
}
