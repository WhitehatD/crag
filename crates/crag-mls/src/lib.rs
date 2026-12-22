//! Team keys for a crag core: who can read it, decided by the members'
//! devices and not by the server that carries it.
//!
//! The members of a core form an MLS group (RFC 9420). Every change of
//! members starts a new *epoch*, and each epoch has one 32-byte *core key*
//! that every member's device works out for itself. Someone removed cannot
//! work out the next key. Someone added gets the earlier keys as well, sealed
//! under the new one, so a newcomer reads the core's whole history and
//! nothing is ever encrypted again.
//!
//! [`GroupKeys`] is what the rest of crag calls. [`OpenMls`] is the one
//! implementation, over the [`openmls`] crate and `crag_crypto`; a build that
//! must have another library underneath replaces it behind the trait.
//!
//! # How a change travels
//!
//! 1. A device publishes a [key package](GroupKeys::key_package).
//! 2. A member [adds](GroupKeys::add_member) or
//!    [removes](GroupKeys::remove_member) someone. The change is not made yet:
//!    the result is a [`Commit`] to send to the server.
//! 3. The server keeps one commit for each epoch of a core, the first to
//!    arrive, and refuses any other. It cannot read what it keeps.
//! 4. Every member [processes](GroupKeys::process) the commits in order, the
//!    author too. Whose commit it was decides nothing: the change is made when
//!    it comes back from the server. If another arrived first, the author's
//!    is dropped, and the author makes the change again if it still wants it.
//! 5. Someone added [joins](GroupKeys::join) with the commit's welcome.
//!
//! # Who decides
//!
//! MLS proves which key made a change. It does not know whose key that is or
//! what its holder may do (RFC 9420 calls that the authentication service).
//! So `join` and `process` show the [`Change`] to the caller before it takes
//! effect, and `add_member` takes the [`Member`] the caller means to add and
//! not only the key package a server handed over. Answer from the core's own
//! record of members, never from what the message says.
//!
//! ```
//! use crag_crypto::ed25519::SigningKey;
//! use crag_mls::{GroupKeys, MemberKey, OpenMls};
//!
//! # let temp = tempfile::tempdir().unwrap();
//! # let (dir_ana, dir_ben) = (temp.path().join("ana"), temp.path().join("ben"));
//! let ana = OpenMls::open(&dir_ana, "ana", MemberKey::Ed25519(SigningKey::generate()?))?;
//! let ben = OpenMls::open(&dir_ben, "ben", MemberKey::Ed25519(SigningKey::generate()?))?;
//!
//! // Ana starts the core. Ben publishes a key package, and Ana adds him.
//! ana.create("acme/notes")?;
//! let change = ana.add_member("acme/notes", &ben.member(), &ben.key_package()?)?;
//!
//! // The server took it, and hands it out.
//! ana.process("acme/notes", &change.commit, &change.history, &|_| true)?;
//! let welcome = change.welcome.unwrap();
//! ben.join("acme/notes", &welcome, &change.history, &|change| {
//!     change.by == ana.member()
//! })?;
//!
//! // Both have the new key, and Ben has the one from before he joined.
//! assert_eq!((ana.epoch("acme/notes")?, ben.epoch("acme/notes")?), (1, 1));
//! for epoch in 0..=1 {
//!     let (a, b) = (ana.core_key("acme/notes", epoch)?, ben.core_key("acme/notes", epoch)?);
//!     assert_eq!(a.expose(), b.expose());
//! }
//! # Ok::<(), crag_mls::Error>(())
//! ```

#![deny(unsafe_code)]

mod device;
mod disk;
mod history;
mod provider;
mod storage;

pub use device::OpenMls;

use crag_crypto::{ed25519, p256, Secret};
use openmls_traits::types::Ciphersuite;
use serde::{Deserialize, Serialize};

/// Compiles and runs the examples in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// The team keys of one member: its place in every core it belongs to.
///
/// Every method that changes something saves it before it returns, all of it
/// or nothing: after an error the state is what it was. Processes that share
/// the member's directory may call at the same time.
pub trait GroupKeys {
    /// This member, as others have to know it to let it in.
    fn member(&self) -> Member;

    /// Makes a key package to publish: what someone needs to add this member
    /// to a core while it is offline. It works for one addition, any core,
    /// and a year. The secret half stays here.
    fn key_package(&self) -> Result<Vec<u8>, Error>;

    /// Starts the keys of a new core, with this member alone in it, at epoch
    /// 0. The cipher suite follows from the member's key (see [`MemberKey`])
    /// and holds for the core's life. What the device has of an earlier core
    /// with this name it must [forget](GroupKeys::forget) first.
    fn create(&self, core: &str) -> Result<(), Error>;

    /// Makes the commit that adds `member`, whose key package the server gave.
    /// Refused unless the key package is by exactly that name and key.
    fn add_member(&self, core: &str, member: &Member, key_package: &[u8]) -> Result<Commit, Error>;

    /// Makes the commit that removes `member`. A member cannot remove itself:
    /// it could then work out the key of the epoch without it.
    fn remove_member(&self, core: &str, member: &Member) -> Result<Commit, Error>;

    /// The commit made here that has not come back from the server yet. Until
    /// it does, or another takes its place, there can be no second one.
    ///
    /// A device that finds one after a crash processes what the server has
    /// and, if this is still here, sends it again.
    fn pending(&self, core: &str) -> Result<Option<Commit>, Error>;

    /// Drops the pending commit. Only for one the server said it does not
    /// have and will not take: if it does have it, this device cannot follow
    /// the core any more and must be removed and added again.
    fn discard_pending(&self, core: &str) -> Result<(), Error>;

    /// Joins a core from the welcome and the history of the commit that added
    /// this member, if `approve` accepts who is in it: [`Change::added`] is
    /// everyone.
    ///
    /// A member that fell behind and cannot catch up is removed, added again,
    /// and joins the same way. The keys it had must be among the ones it gets;
    /// they are not if this is another core with the name of an earlier one.
    fn join(
        &self,
        core: &str,
        welcome: &[u8],
        history: &[u8],
        approve: &dyn Fn(&Change) -> bool,
    ) -> Result<Change, Error>;

    /// Applies the commit that follows the current epoch, if `approve` accepts
    /// it. `approve` is not asked about a commit made here. It must not change
    /// anything through this trait: the directory is locked while it runs.
    ///
    /// A commit that removes this member is applied too: from then on it has
    /// the keys it had, and [`Error::Removed`] for the rest.
    fn process(
        &self,
        core: &str,
        commit: &[u8],
        history: &[u8],
        approve: &dyn Fn(&Change) -> bool,
    ) -> Result<Change, Error>;

    /// The current epoch: the one to encrypt under, and the one whose next
    /// commit to ask the server for.
    fn epoch(&self, core: &str) -> Result<u64, Error>;

    /// The core key of an epoch, up to the current one: the MLS exporter
    /// (RFC 9420, section 8.5) with the label `crag core key` and the core's
    /// name as context. It reads a file each time, so keep it for as long as
    /// there are entries to open.
    fn core_key(&self, core: &str, epoch: u64) -> Result<Secret<[u8; 32]>, Error>;

    /// Everyone who holds the current key.
    fn members(&self, core: &str) -> Result<Vec<Member>, Error>;

    /// Deletes what this device has of a core, its keys included.
    fn forget(&self, core: &str) -> Result<(), Error>;
}

/// Someone who holds a core's keys: one device of a person, an agent, a CI
/// service.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Member {
    /// What the core's owner calls it. MLS signs the name and takes it as it
    /// is; that it belongs to the key is for the caller to know.
    pub name: String,
    /// Its public signature key: 32 bytes for Ed25519, or a 65-byte
    /// uncompressed point for P-256. No two members of a core have the same.
    pub key: Vec<u8>,
}

/// A member's secret signature key, which is also the choice of cipher suite.
/// A core has one suite, and only members with that kind of key.
pub enum MemberKey {
    /// `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`, 0x0001: the default,
    /// and the one every MLS implementation has.
    Ed25519(ed25519::SigningKey),
    /// `MLS_128_DHKEMP256_AES128GCM_SHA256_P256`, 0x0002: for organisations
    /// that may use only algorithms NIST has approved.
    P256(p256::SigningKey),
}

impl MemberKey {
    /// The public half, as [`Member::key`] has it.
    pub fn public(&self) -> Vec<u8> {
        match self {
            MemberKey::Ed25519(key) => key.verifying_key().as_bytes().to_vec(),
            MemberKey::P256(key) => key.verifying_key().as_sec1().to_vec(),
        }
    }

    fn suite(&self) -> Ciphersuite {
        match self {
            MemberKey::Ed25519(_) => Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519,
            MemberKey::P256(_) => Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256,
        }
    }
}

/// A change of members, to send to the server. The server keeps the parts
/// together, under the core and the epoch, and takes one for each epoch.
/// Nothing in it is readable without a member's keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// The epoch the commit starts: the one it was made in, plus one.
    pub epoch: u64,
    /// For every member.
    pub commit: Vec<u8>,
    /// For the member added, if one is. Not to be handed out before the
    /// commit is accepted.
    pub welcome: Option<Vec<u8>>,
    /// For every member and the one added: the keys of all earlier epochs,
    /// sealed under this one's. 28 bytes, and 32 for each earlier epoch.
    pub history: Vec<u8>,
}

/// What a commit or a welcome does, checked by MLS to be by `by`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The epoch it starts.
    pub epoch: u64,
    /// The member who made it.
    pub by: Member,
    /// Who holds the core's keys from now on and did not before.
    pub added: Vec<Member>,
    /// Who does not get the next key.
    pub removed: Vec<Member>,
}

/// Why nothing was done.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("this device has no keys for the core")]
    NotAMember,
    #[error("this device was removed from the core")]
    Removed,
    #[error("this device already is a member of the core, at epoch {0}")]
    AlreadyAMember(u64),
    #[error("a change made on this device is still waiting for the server")]
    Pending,
    /// The commit was applied before, or one in between is missing.
    #[error("the commit follows epoch {follows}, and this device is at epoch {at}")]
    OutOfOrder { at: u64, follows: u64 },
    #[error("there is no key for epoch {0} yet")]
    NoKey(u64),
    /// The caller's `approve` said no, or the key package is someone else's.
    #[error("the change is not one the core's owner allows")]
    Refused,
    /// Whoever made the commit did not pass on the keys as they were.
    #[error("the earlier keys sent with the change are missing or wrong")]
    History,
    #[error("not valid: {0}")]
    Invalid(String),
    #[error("the saved keys: {0}")]
    Storage(#[from] std::io::Error),
    #[error(transparent)]
    Crypto(#[from] crag_crypto::Error),
}
