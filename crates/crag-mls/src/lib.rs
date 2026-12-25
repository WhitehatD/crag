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
//! use crag_mls::{GroupKeys, Op, OpenMls};
//!
//! fn add_ben(
//!     server: &impl DeliveryService,
//!     team: &impl AuthenticationService,
//!     dir: &std::path::Path,
//! ) -> Result<(), Error> {
//!     // Emily made the core: on her device first, and then on the server.
//!     let emily = OpenMls::open(&dir.join("emily"), "emily", SigningKey::generate()?)?;
//!     emily.create("acme/notes")?;
//!
//!     // Ben's device is not in it yet. It leaves its key packages.
//!     let ben = OpenMls::open(&dir.join("ben"), "ben", SigningKey::generate()?)?;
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

use crag_crypto::{PublicKey, Secret};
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
/// [`create`](GroupKeys::create), [`set_aside`](GroupKeys::set_aside) and
/// [`forget`](GroupKeys::forget).
///
/// Every method that changes something saves it before it returns, all of it
/// or nothing: after an error the state is what it was. Processes that share
/// the member's directory may call at the same time.
pub trait GroupKeys {
    /// This member, as others have to know it to let it in.
    fn member(&self) -> Member;

    /// The key packages to leave with a core's server, which says that it has
    /// the set with this name and `one_time_left` of its one-time packages.
    /// Others need them to add this member while it is offline. Nothing if what
    /// the server has will do.
    ///
    /// A set that did not arrive is given again. A new one is made when the
    /// last is three months old, or used up and an hour old. That keeps a
    /// server that always says it has none left from filling the disk, and a
    /// member who takes them all.
    ///
    /// They last a year, and for that long the secret halves stay here, even if
    /// a new set takes this one's place, but for no more than eight sets a
    /// core. That of a one-time package goes when it is used.
    fn key_packages(
        &self,
        core: &str,
        set: &[u8],
        one_time_left: u64,
    ) -> Result<Option<KeyPackages>, Error>;

    /// Starts the keys of a new core, with this member alone in it, at epoch
    /// 0. The cipher suite follows from the member's key (see [`OpenMls::open`])
    /// and holds for the core's life. What the device has of an earlier core
    /// with this name it must [set aside](GroupKeys::set_aside) first.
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

    /// Makes the commit that gives the same members the next key, decided on in epoch
    /// `at` as for [`add_member`](GroupKeys::add_member).
    fn renew(&self, core: &str, at: u64) -> Result<Commit, Error>;

    /// The commit made here that has not come back from the server yet. Until
    /// it does, or another takes its place, there can be no second one.
    ///
    /// A device that finds one after a crash processes what the server has
    /// and, if this is still here, sends it again.
    fn pending(&self, core: &str) -> Result<Option<Commit>, Error>;

    /// Drops this commit if it is the pending one. Only for one the server
    /// does not have and will not get: if it does have it, this device cannot
    /// follow the core any more and must be removed and added again.
    fn discard(&self, core: &str, commit: &Commit) -> Result<(), Error>;

    /// The changes a commit was made for here that are not made yet. Another
    /// member's commit takes the place of the pending one and leaves the change
    /// in this list, so that a crash right then does not lose it.
    fn wanted(&self, core: &str) -> Result<Vec<Wanted>, Error>;

    /// Takes a change off that list, because it is made or will not be. Not if
    /// its commit is the pending one: another process wants it again.
    fn give_up(&self, core: &str, op: &Op) -> Result<(), Error>;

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

    /// The keys of every epoch so far that this commit would bring, without joining. It
    /// changes nothing. Who is in the core can be written down in what they seal: whoever
    /// refused to join may read that with them and be asked again. Until then they are good
    /// for nothing else.
    fn offered(&self, core: &str, commit: &Commit) -> Result<Vec<Secret<[u8; 32]>>, Error>;

    /// Applies the commit that follows the current epoch, if it does what its
    /// [`op`](Commit::op) says and `approve` accepts it. `approve` is asked
    /// about a commit made here as well: the others will be, and this device
    /// must not go where they do not. It must not change anything through this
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

    /// The [`Commit::fingerprint`] of the current epoch. The first one has no commit to
    /// bring it, so whoever makes a core gives it to the server with that.
    fn fingerprint(&self, core: &str) -> Result<Vec<u8>, Error>;

    /// Everyone who holds the current key.
    fn members(&self, core: &str) -> Result<Vec<Member>, Error>;

    /// Takes this device out of a core and keeps every key it had, for
    /// [`old_keys`](GroupKeys::old_keys). It can then make the core again, or
    /// be removed and added again, whatever keys the core has by then. What it
    /// was changing is dropped.
    fn set_aside(&self, core: &str) -> Result<(), Error>;

    /// The keys that this device had for an epoch each time it set the core
    /// aside. An entry that [`core_key`](GroupKeys::core_key) does not open was
    /// sealed with one of them, if the core's history was cut off after it.
    fn old_keys(&self, core: &str, epoch: u64) -> Result<Vec<Secret<[u8; 32]>>, Error>;

    /// Deletes every key this device has of a core, those set aside too. What
    /// was written with them can then be read on other devices alone, if they
    /// have the keys.
    fn forget(&self, core: &str) -> Result<(), Error>;
}

/// What a core's key packages are filed under, here and on the server: its name up to
/// the first `#`.
///
/// A core whose keys have to be made again is called by its name, a `#` and something
/// new. That is another group with keys of its own, and no welcome to one is taken for
/// one to the other. The members it is made of are the same, and what they left to be
/// added with is good for it too, so nobody has to be there.
pub(crate) fn without_team(core: &str) -> &str {
    core.split_once('#').map_or(core, |(core, _)| core)
}

/// A change of members that was asked for on this device and is not made yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wanted {
    pub op: Op,
    /// The epoch in which it was last decided on: up to here nobody else had
    /// changed the same member since it was asked for.
    pub asked: u64,
    /// The key package to add the member with. No commit with it was accepted,
    /// so it still serves, and the server need not be asked for another.
    pub key_package: Option<Vec<u8>>,
}

/// Someone who holds a core's keys: one device of a person, an agent, a CI
/// service.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Member {
    /// What the core's owner calls it. MLS signs the name and takes it as it
    /// is; that it belongs to the key is for the caller to know.
    pub name: String,
    /// Its public signature key, Ed25519 or P-256. No two members of a core
    /// have the same.
    pub key: PublicKey,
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
    /// opposite, or this device does not [want](AuthenticationService::wants) it any
    /// more. Or it cannot know: it was removed and added again since, or another
    /// process of it applied commits and the server does not say what they did.
    #[error("someone decided otherwise about the same member in the meantime")]
    Overtaken,
    /// The member to add has left no key packages for this core.
    #[error("that member's device has not asked to be let in yet")]
    NoKeyPackage,
    /// The server has changes of the core that this device cannot get. The
    /// device's directory is new, or the server keeps something back. What the
    /// device has is not in the way: joining again takes it over.
    #[error(
        "this device is behind and the server has nothing to catch up with: \
         have this device removed from the core and added again"
    )]
    LeftBehind,
    /// The server's history of the core ends before this device's, or before
    /// where the core is [known](AuthenticationService::reached) to have been,
    /// or is another one. It lost commits, was put back from a backup, or
    /// means to deceive.
    ///
    /// It may be so for every device, and then their keys are the only ones
    /// left. So nothing may be deleted here:
    /// [`set_aside`](GroupKeys::set_aside) takes the device out of the core and
    /// keeps them.
    #[error(
        "the server does not have the history of the core that this device knows of. \
         Keep the keys on this device: they may be the only ones left. If another device is \
         still in step with the server, set the core aside on this one, and have it removed \
         and added again; if none is, the core has to be made again"
    )]
    OutOfStep,
    /// The server could not be reached, or refused.
    #[error("the server: {0}")]
    Server(#[from] ServerError),
    #[error("not valid: {0}")]
    Invalid(String),
    /// What somebody left to be let in with is not good by this device's clock. One of the
    /// two clocks is wrong by days. The device can follow once they agree, so nothing of
    /// the core has to be made again for it.
    #[error("the clock of this device and that of one that was let in are days apart")]
    Clock,
    #[error("the saved keys: {0}")]
    Storage(#[from] std::io::Error),
    #[error(transparent)]
    Crypto(#[from] crag_crypto::Error),
}
