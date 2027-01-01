//! What a release has to show before a crag runs it.
//!
//! Every agent on a computer runs crag, so whoever can hand crag a program can
//! hand it to all of them. A release is therefore taken only when two of three
//! have signed it, each of which can be lost or stolen alone:
//!
//! - [`Lock::Workflow`]: GitHub built it. The release workflow of crag's own
//!   repository signed it, at the tag of this very version, and the signature
//!   is in Sigstore's public log ([`workflow`]).
//! - [`Lock::Owner`]: the key of crag's owner, which is on no server
//!   ([`owner`]).
//! - [`Lock::Spare`]: a second key of theirs, kept apart from the first and from
//!   any computer, for the day one of the other two is gone.
//!
//! Who gets into the GitHub account has one lock, and so has who steals the
//! owner's computer with its key. When Sigstore changes its keys, or GitHub is
//! not to be had, the owner's two keys open a release without them.
//!
//! What is signed is one small file, `update.json` ([`Release`]), which names
//! every program by its SHA-256. It is read only after it was checked.
//!
//! Bytes in, an answer out: no network, files, clock, threads or environment.

mod der;
pub mod owner;
pub mod workflow;

use crag_crypto::{sha256, Message};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// How many locks have to be open.
pub const NEEDED: usize = 2;

/// The one form of `update.json` this crag reads.
pub const FORMAT: u32 = 1;

/// No file here is longer than this, in bytes: `update.json`, and what signs it.
pub const LONGEST: usize = 64 << 10;

/// One of the three that can vouch for a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lock {
    Workflow,
    Owner,
    Spare,
}

impl fmt::Display for Lock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Lock::Workflow => "GitHub's release workflow",
            Lock::Owner => "the owner's key",
            Lock::Spare => "the owner's spare key",
        })
    }
}

/// A version like `1.2.0`, or one before it like `1.2.0-rc.1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    of: [u32; 3],
    /// A version with something behind a dash comes before the one without. Two
    /// such of the same number count as one.
    is_whole: bool,
}

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let (of, before) = match text.split_once('-') {
            Some((of, before)) => (of, Some(before)),
            None => (text, None),
        };
        let is_name = |b: &str| {
            !b.is_empty()
                && b.chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
        };
        if !before.is_none_or(is_name) {
            return None;
        }
        let number = |part: &str| {
            let is_plain = !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
            (is_plain && (part == "0" || !part.starts_with('0'))).then(|| part.parse().ok())?
        };
        let mut parts = of.split('.').map(number);
        let of = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Version {
            of,
            is_whole: before.is_none(),
        })
    }

    /// Whether nothing stands behind its three numbers.
    pub fn is_whole(self) -> bool {
        self.is_whole
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c] = self.of;
        write!(f, "{a}.{b}.{c}")?;
        f.write_str(if self.is_whole { "" } else { "-pre" })
    }
}

/// One program of a release: the file it is packed in (zstd), and itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    /// The name of the file beside `update.json`. Never a path.
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub program_size: u64,
    pub program_sha256: String,
}

impl Program {
    fn is_sound(&self) -> bool {
        let is_name = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        let is_hash = |h: &str| crag_crypto::encoding::unhex(h).is_ok_and(|h| h.len() == 32);
        let most = 1 << 30;
        !self.file.is_empty()
            && self.file.chars().all(is_name)
            && !self.file.starts_with('.')
            && is_hash(&self.sha256)
            && is_hash(&self.program_sha256)
            && self.size <= most
            && self.program_size <= most
    }
}

/// What `update.json` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// The oldest crag that takes it by itself. One that is older has to be
    /// brought up by a person: something about this release is theirs to decide.
    pub from: Version,
    /// By target, as `tools/build/pack.py` names them.
    pub programs: BTreeMap<String, Program>,
}

#[derive(Deserialize)]
struct Written {
    format: u32,
    version: String,
    from: String,
    programs: BTreeMap<String, Program>,
}

/// Reads `update.json`, whoever wrote it. What it says is only to be acted on when
/// [`open`] gave it. A crag asks this to find out whether it is worth fetching the
/// signatures.
pub fn read_unchecked(text: &[u8]) -> Result<Release, Refused> {
    if text.len() > LONGEST {
        return Err(Refused::Malformed);
    }
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    let format: Format = serde_json::from_slice(text).map_err(|_| Refused::Malformed)?;
    if format.format != FORMAT {
        return Err(Refused::Newer);
    }
    let w: Written = serde_json::from_slice(text).map_err(|_| Refused::Malformed)?;
    debug_assert_eq!(w.format, FORMAT);
    let whole = |v: &str| Version::parse(v).filter(|v| v.is_whole());
    let (Some(version), Some(from)) = (whole(&w.version), Version::parse(&w.from)) else {
        return Err(Refused::Malformed);
    };
    if !w.programs.values().all(Program::is_sound) {
        return Err(Refused::Malformed);
    }
    Ok(Release {
        version,
        from,
        programs: w.programs,
    })
}

/// The signatures beside `update.json`, as they were fetched. One that is not
/// there opens nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct Signatures<'a> {
    /// `update.json.sigstore.json`: what the release workflow leaves.
    pub workflow: Option<&'a [u8]>,
    /// `update.json.sig`: one signature of `ssh-keygen -Y sign`, or several one
    /// after the other.
    pub keys: Option<&'a [u8]>,
}

/// Whom a crag believes.
#[derive(Debug, Clone)]
pub struct Trust {
    pub workflow: workflow::Trusted,
    /// The public keys, each with the lock it opens.
    pub keys: Vec<(Lock, owner::Key)>,
}

/// The owner's two keys, as `ssh-keygen` writes them. A line that begins with `#`
/// says that there is none yet, and then nothing but the workflow can be open.
const OWNER: &str = include_str!("../trust/owner.pub");
const SPARE: &str = include_str!("../trust/spare.pub");

impl Trust {
    /// The ones in this program.
    pub fn built_in() -> Trust {
        Trust::with_keys(OWNER, SPARE)
    }

    /// The same workflow, and these two keys: for a program made to be tested.
    pub fn with_keys(owner: &str, spare: &str) -> Trust {
        let key = |lock, text: &str| owner::Key::parse(text).map(|key| (lock, key));
        let mut keys: Vec<_> = key(Lock::Owner, owner).into_iter().collect();
        // One key cannot stand for two.
        keys.extend(key(Lock::Spare, spare).filter(|(_, s)| keys.iter().all(|(_, o)| o != s)));
        Trust {
            workflow: workflow::Trusted::crag(),
            keys,
        }
    }

    /// Whether both of the owner's keys are in it, without which no release is to
    /// be made.
    pub fn is_whole(&self) -> bool {
        self.keys.len() == 2
    }
}

/// Why a release is not taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("its update.json is not one this crag can read")]
    Malformed,
    #[error("its update.json is of a newer kind than this crag can read")]
    Newer,
    /// The locks that are open, and why each of the others is not.
    #[error("{}", locks_said(.open, .shut))]
    Locked {
        open: Vec<Lock>,
        shut: Vec<(Lock, String)>,
    },
}

fn locks_said(open: &[Lock], shut: &[(Lock, String)]) -> String {
    let open: Vec<String> = open.iter().map(Lock::to_string).collect();
    let shut: Vec<String> = shut.iter().map(|(l, why)| format!("{l}: {why}")).collect();
    let have = match open.is_empty() {
        true => "nobody".to_string(),
        false => open.join(" and "),
    };
    let missing = shut.join("; ");
    format!("signed by {have}, and {NEEDED} of 3 are needed ({missing})")
}

/// A release that showed what it has to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub release: Release,
    /// At least [`NEEDED`].
    pub locks: Vec<Lock>,
    /// The commit GitHub built it from, when the workflow is among them.
    pub commit: Option<String>,
}

/// Checks `text`, the bytes of `update.json`, and only then says what is in it.
pub fn open(text: &[u8], signed: Signatures, trust: &Trust) -> Result<Opened, Refused> {
    if text.len() > LONGEST {
        return Err(Refused::Malformed);
    }
    let (mut locks, mut shut) = (Vec::new(), Vec::new());
    let built = match signed.workflow {
        Some(bundle) => workflow::check(text, bundle, &trust.workflow).map_err(|e| e.to_string()),
        None => Err("not signed".to_string()),
    };
    let found = signed.keys.map(owner::read).unwrap_or_default();
    for lock in [Lock::Owner, Lock::Spare] {
        let key = trust.keys.iter().find(|(of, _)| *of == lock);
        let is_open = key.is_some_and(|(_, key)| found.iter().any(|s| s.is_by(key, text)));
        match (is_open, key) {
            (true, _) => locks.push(lock),
            (false, Some(_)) => shut.push((lock, "not signed".into())),
            (false, None) => shut.push((lock, "this crag knows no such key".into())),
        }
    }
    // Whether the workflow's word is about this version is said by the file, so the file is
    // read. With no lock open it is not.
    let release = match locks.is_empty() && built.is_err() {
        true => None,
        false => Some(read_unchecked(text)?),
    };
    let tag = release.as_ref().map(|r| format!("v{}", r.version));
    let built = built.and_then(|b| match tag {
        Some(tag) if b.tag != tag => Err(format!("signed for {}, and this says {tag}", b.tag)),
        _ => Ok(b),
    });
    let commit = match built {
        Ok(built) => {
            locks.insert(0, Lock::Workflow);
            Some(built.commit)
        }
        Err(why) => {
            shut.insert(0, (Lock::Workflow, why));
            None
        }
    };
    let Some(release) = release.filter(|_| locks.len() >= NEEDED) else {
        return Err(Refused::Locked { open: locks, shut });
    };
    Ok(Opened {
        release,
        locks,
        commit,
    })
}

/// SHA-256 in lower-case hex, as `update.json` writes it.
pub fn hex_sha256(bytes: &[u8]) -> String {
    crag_crypto::encoding::hex(&sha256(Message::external(bytes)))
}

#[cfg(test)]
mod tests;
