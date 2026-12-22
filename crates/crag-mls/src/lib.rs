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
//! It has two sides:
//!
//! - A device has its keys in an [`OpenMls`] and keeps up with the server
//!   through a [`Client`]: one call to [`sync`](Client::sync) a core, one to
//!   [`change`](Client::change) its members. This needs no feature.
//! - The server has `crag_mls::server`, with the feature `server`: the log of
//!   commits, the key packages and the welcomes, in crag serve's SQLite
//!   database. It does no cryptography and reads no key.
//!
//! The caller brings what is between them, a [`DeliveryService`], and what MLS
//! leaves open, an [`AuthenticationService`]: whose a key is, and who may
//! change a core's members.
//!
//! # How a change travels
//!
//! 1. A device leaves [key packages](KeyPackages) with the server.
//! 2. A member adds or removes someone. That is not done yet: it makes a
//!    [`Commit`], sent to the server.
//! 3. The server takes one commit for each epoch of a core, the first to
//!    arrive, and refuses any other. It cannot read what it takes.
//! 4. Every member applies the commits in order, the author too. Whose commit
//!    it was decides nothing: the change is made when it comes back from the
//!    server. If another arrived first, the author's is dropped, and the
//!    client makes the change again on top of that one.
//! 5. Someone added finds the commit with a welcome in it, and joins.
//!
//! ```
//! use crag_crypto::ed25519::SigningKey;
//! use crag_mls::{AuthenticationService, Client, DeliveryService, Error};
//! use crag_mls::{GroupKeys, MemberKey, Op, OpenMls};
//!
//! fn add_ben(
//!     server: &impl DeliveryService,
//!     team: &impl AuthenticationService,
//!     dir: &std::path::Path,
//! ) -> Result<(), Error> {
//!     // Emily made the core: on her device first, and then on the server.
//!     let emily = OpenMls::open(&dir.join("emily"), "emily", MemberKey::Ed25519(SigningKey::generate()?))?;
//!     emily.create("acme/notes")?;
//!
//!     // Ben's device is not in it yet. It leaves its key packages.
//!     let ben = OpenMls::open(&dir.join("ben"), "ben", MemberKey::Ed25519(SigningKey::generate()?))?;
//!     let bens = Client { keys: &ben, server, team };
//!     bens.sync("acme/notes")?;
//!
//!     let emilys = Client { keys: &emily, server, team };
//!     emilys.change("acme/notes", &Op::Add(ben.member()))?;
//!
//!     // Ben joins, and has the keys from before he did.
//!     bens.sync("acme/notes")?;
//!     for epoch in 0..=1 {
//!         let (a, b) = (emily.core_key("acme/notes", epoch)?, ben.core_key("acme/notes", epoch)?);
//!         assert_eq!(a.expose(), b.expose());
//!     }
//!     Ok(())
//! }
//! ```

#![deny(unsafe_code)]

mod client;
mod device;
mod disk;
mod history;
mod messages;
mod provider;
#[cfg(feature = "server")]
pub mod server;
mod storage;

pub use client::{AuthenticationService, Client, DeliveryService, ServerError};
pub use device::OpenMls;
pub use messages::{Commit, KeyPackages, News, Op, Posted};

use crag_crypto::{ed25519, p256, Secret};
use openmls_traits::types::Ciphersuite;
use serde::{Deserialize, Serialize};

/// Compiles and runs the examples in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// The team keys of one member: its place in every core it belongs to.
/// [`OpenMls`] is the one implementation, over the [`openmls`] crate and
/// `crag_crypto`. A build that must have another library underneath replaces it
/// behind this trait.
///
/// A [`Client`] makes the calls that change something, except for
/// [`create`](GroupKeys::create) and [`forget`](GroupKeys::forget).
///
/// Every method that changes something saves it before it returns, all of it
/// or nothing: after an error the state is what it was. Processes that share
/// the member's directory may call at the same time.
pub trait GroupKeys {
    /// This member, as others have to know it to let it in.
    fn member(&self) -> Member;

    /// Makes a set of key packages to publish: what others need to add this
    /// member to a core while it is offline. They last a year, and for that
    /// long the secret halves stay here, even if a new set takes this one's
    /// place. That of a one-time package goes when it is used.
    fn key_packages(&self) -> Result<KeyPackages, Error>;

    /// Whether the set with this name was made here in the last three months.
    /// If not, a new one is due.
    fn is_current(&self, set: &[u8]) -> Result<bool, Error>;

    /// Starts the keys of a new core, with this member alone in it, at epoch
    /// 0. The cipher suite follows from the member's key (see [`MemberKey`])
    /// and holds for the core's life. What the device has of an earlier core
    /// with this name it must [forget](GroupKeys::forget) first.
    fn create(&self, core: &str) -> Result<(), Error>;

    /// Makes the commit that adds `member`, whose key package the server gave.
    /// Refused unless the key package is by exactly that name and key.
    ///
    /// `at` is the epoch in which the caller decided on it. If another process
    /// has taken this device further by now, it is [`Error::OutOfOrder`]: what
    /// was done in between may be a reason not to.
    fn add_member(
        &self,
        core: &str,
        at: u64,
        member: &Member,
        key_package: &[u8],
    ) -> Result<Commit, Error>;

    /// Makes the commit that removes `member`, decided on in epoch `at` as for
    /// [`add_member`](GroupKeys::add_member). A member cannot remove itself:
    /// it could then work out the key of the epoch without it.
    fn remove_member(&self, core: &str, at: u64, member: &Member) -> Result<Commit, Error>;

    /// The commit made here that has not come back from the server yet. Until
    /// it does, or another takes its place, there can be no second one.
    ///
    /// A device that finds one after a crash processes what the server has
    /// and, if this is still here, sends it again.
    fn pending(&self, core: &str) -> Result<Option<Commit>, Error>;

    /// Drops this commit if it is the pending one. Only for one the server
    /// said it does not have and will not take: if it does have it, this
    /// device cannot follow the core any more and must be removed and added
    /// again.
    fn discard(&self, core: &str, commit: &Commit) -> Result<(), Error>;

    /// Joins a core from the commit that added this member, if its
    /// [`op`](Commit::op) says that it did and `approve` accepts who is in the
    /// core: [`Change::added`] is everyone.
    ///
    /// A member that fell behind and cannot catch up is removed, added again,
    /// and joins the same way. The keys it had must be among the ones it gets;
    /// they are not if this is another core with the name of an earlier one.
    fn join(
        &self,
        core: &str,
        commit: &Commit,
        approve: &dyn Fn(&Change) -> bool,
    ) -> Result<Change, Error>;

    /// Applies the commit that follows the current epoch, if it does what its
    /// [`op`](Commit::op) says and `approve` accepts it. `approve` is not asked
    /// about a commit made here. It must not change anything through this
    /// trait: the directory is locked while it runs.
    ///
    /// A commit that removes this member is applied too: from then on it has
    /// the keys it had, and [`Error::Removed`] for the rest.
    fn process(
        &self,
        core: &str,
        commit: &Commit,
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
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Member {
    /// What the core's owner calls it. MLS signs the name and takes it as it
    /// is; that it belongs to the key is for the caller to know.
    pub name: String,
    /// Its public signature key: 32 bytes for Ed25519, or a 65-byte
    /// uncompressed point for P-256. No two members of a core have the same.
    #[serde(with = "messages::bytes")]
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

impl Change {
    fn touches(&self, member: &Member) -> bool {
        self.added.contains(member) || self.removed.contains(member)
    }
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
    /// The commit was applied before, or one in between is missing. For one to
    /// be made: the device is not where the caller thought.
    #[error("the commit follows epoch {follows}, and this device is at epoch {at}")]
    OutOfOrder { at: u64, follows: u64 },
    #[error("there is no key for epoch {0} yet")]
    NoKey(u64),
    /// The caller's `approve` said no, or the key package is someone else's.
    #[error("the change is not one the core's owner allows")]
    Refused,
    /// Whoever made the commit did not pass on the keys as they were, or the
    /// server says that it did something else.
    #[error("the earlier keys sent with the change are missing or wrong")]
    History,
    /// The [`AuthenticationService`] does not know this name with this key.
    #[error("the name and key of {name} are not valid here: {why}")]
    Credential { name: String, why: String },
    /// Someone changed the same member after this change was asked for, to the
    /// opposite. Or this device cannot know: it was removed and added again
    /// since, or another process of it applied commits and the server does not
    /// say what they did.
    #[error("someone decided otherwise about the same member in the meantime")]
    Overtaken,
    /// The member to add has left no key packages for this core.
    #[error("that member's device has not asked to be let in yet")]
    NoKeyPackage,
    /// This device's epochs are not the server's. One of them lost its state
    /// or was put back from a backup, or the server dropped commits.
    #[error(
        "this device and the server have different histories of the core: \
         forget the core here, then have this device removed and added again"
    )]
    OutOfStep,
    /// The server could not be reached, or refused.
    #[error("the server: {0}")]
    Server(#[from] ServerError),
    #[error("not valid: {0}")]
    Invalid(String),
    #[error("the saved keys: {0}")]
    Storage(#[from] std::io::Error),
    #[error(transparent)]
    Crypto(#[from] crag_crypto::Error),
}
