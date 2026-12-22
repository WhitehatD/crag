//! C2SP checkpoints: a log's signed statement of its tree.
//! <https://c2sp.org/tlog-checkpoint@v1.1.0>

use crate::note::{Unverified, VerifierKey};
use crate::{Error, Hash, Tree};
use crag_crypto::encoding::unbase64;

/// What a log signed about itself: its tree, and any extension lines.
///
/// Its first line, the origin, is not kept: it is the name of the key the
/// checkpoint was opened with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub tree: Tree,
    /// Lines after the root hash. The spec recommends having none: nothing
    /// audits them. A crag log writes none.
    pub extensions: Vec<String>,
}

impl Checkpoint {
    /// Reads a checkpoint and checks that `log` signed it.
    ///
    /// The key names the log, so a checkpoint another trusted log signed for
    /// its own tree does not pass for this one's.
    pub fn open(note: &[u8], log: &VerifierKey) -> Result<Checkpoint, Error> {
        let (checkpoint, _) = Self::read(note, log)?;
        Ok(checkpoint)
    }

    /// [`Checkpoint::open`], and the note, for its other signatures.
    pub(crate) fn read<'a>(
        note: &'a [u8],
        log: &VerifierKey,
    ) -> Result<(Checkpoint, Unverified<'a>), Error> {
        let note = Unverified::parse(note)?;
        // "There MUST NOT be multiple signature lines with both the same key
        // name and the same key id" ("Signatures").
        let lines = &note.signatures;
        let repeated = lines.iter().enumerate().any(|(i, a)| {
            let earlier = &lines[..i];
            earlier.iter().any(|b| (a.name, a.id) == (b.name, b.id))
        });
        if repeated {
            return Err(Error::Malformed("checkpoint"));
        }
        note.verify(std::slice::from_ref(log))?;
        let (origin, checkpoint) = parse(note.text).ok_or(Error::Malformed("checkpoint"))?;
        if origin != log.name() {
            return Err(Error::Origin);
        }
        Ok((checkpoint, note))
    }

    /// The signed note of this checkpoint, for the log `log` is the key of.
    #[cfg(feature = "log")]
    pub fn sign(&self, log: &crate::note::Signer) -> Result<String, Error> {
        let origin = log.verifier_key().name();
        let root = crag_crypto::encoding::base64(&self.tree.root);
        let mut text = format!("{origin}\n{}\n{root}\n", self.tree.size);
        for line in &self.extensions {
            text.push_str(line);
            text.push('\n');
        }
        // An empty extension line, or one with a newline in it, does not read
        // back as what it was.
        match parse(&text) {
            Some((o, read)) if o == origin && read == *self => log.sign(&text),
            _ => Err(Error::Malformed("extension line")),
        }
    }
}

/// The note text: origin, size, root hash, then extension lines, none empty
/// ("Note text").
fn parse(text: &str) -> Option<(&str, Checkpoint)> {
    let mut lines = text.strip_suffix('\n')?.split('\n');
    let origin = lines.next()?;
    let size = decimal(lines.next()?)?;
    let root = hash(lines.next()?)?;
    let extensions: Vec<String> = lines.map(str::to_owned).collect();
    if extensions.iter().any(String::is_empty) {
        return None;
    }
    let tree = Tree { size, root };
    Some((origin, Checkpoint { tree, extensions }))
}

/// The size a checkpoint gives, which nobody has checked.
pub(crate) fn size(note: &[u8]) -> Option<u64> {
    let note = Unverified::parse(note).ok()?;
    Some(parse(note.text)?.1.tree.size)
}

/// A hash in base64, as a checkpoint or a proof has it on a line.
pub(crate) fn hash(text: &str) -> Option<Hash> {
    unbase64(text).ok()?.try_into().ok()
}

/// A number in ASCII decimal in its one spelling: no sign, no leading zero.
pub(crate) fn decimal(text: &str) -> Option<u64> {
    let number: u64 = text.parse().ok()?;
    (number.to_string() == text).then_some(number)
}
