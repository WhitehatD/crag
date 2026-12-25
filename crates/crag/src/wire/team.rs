//! What the devices of a team say to each other through the server, about the keys of
//! their core. Four of the requests are those of crag_mls::DeliveryService, and the
//! server answers each with the method of crag_mls::server::Session of that name.
//!
//! ```text
//! POST /v2/team/start          an owner: Start, answered with {}
//! POST /v2/team/fetch          Fetch, answered with Fetched
//! POST /v2/team/publish        Publish, answered with {}
//! POST /v2/team/key-package    an owner: KeyPackage, answered with Package
//! POST /v2/team/post           an owner: Post, answered with crag_mls::Posted
//! GET  /v2/team/out?core       an owner: Out
//! ```
//!
//! A team counts its keys from 0 and a core goes on counting, so a team is known by the
//! number its first key has in the core. Every request says which team it is about. When
//! an owner had to make the team again, one about the team before is refused with 409.

use super::{as_hex, at_most};
use crag_crypto::encoding::{bytes, hex};
use crag_mls::{Commit, KeyPackages, Member, News};
use serde::{Deserialize, Serialize};

pub const START: &str = "/v2/team/start";
pub const FETCH: &str = "/v2/team/fetch";
pub const PUBLISH: &str = "/v2/team/publish";
pub const KEY_PACKAGE: &str = "/v2/team/key-package";
pub const POST: &str = "/v2/team/post";
pub const OUT: &str = "/v2/team/out";

/// The most bytes in a [`Publish`]: a set of key packages has at most nine, of 4 KiB.
pub const PUBLISH_MAX: usize = 64 << 10;
/// The most members in one [`Post::ends`].
const ENDS_MAX: usize = 1000;

/// What crag_mls calls the team of a core whose first key has this number in it: the
/// core's id and the number.
///
/// With the number in it a server cannot say another one. MLS binds a welcome to this
/// name, and the owner who made the welcome signs it. A device that took a wrong number
/// from the server would count wrong, and could take a key from before somebody was
/// removed for the one after.
pub fn name(core: &[u8; 32], first: u32) -> String {
    format!("{}#{first}", hex(core))
}

/// What `GET /v2/keys` says of the core's team.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stand {
    pub first: u32,
    /// To an owner: something waits for it, and [`OUT`] says what.
    pub waits: bool,
    /// Whoever keeps the accounts took somebody out, and the core has no key yet that they
    /// have not got. Nobody but an owner can give it one.
    #[serde(default)]
    pub is_held: bool,
    /// Nobody owns the core any more, so nobody ever will.
    #[serde(default)]
    pub has_no_owner: bool,
}

/// Makes a core's team, with the owner who asks alone on it, or makes it again. A new
/// one begins after the last key the core had here.
#[derive(Serialize, Deserialize)]
pub struct Start {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub first: u32,
    pub member: Member,
    /// What crag_mls::GroupKeys::fingerprint gives for its first key.
    #[serde(with = "bytes")]
    pub fingerprint: [u8; 32],
    /// The keys the core had before this team, sealed under its first one.
    #[serde(with = "bytes::option")]
    pub before: Option<Vec<u8>>,
    /// The server was put back to an earlier day. So it can have what a device left to be let
    /// in with and used since, and lets nobody in before they have synced.
    pub put_back: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Fetch {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub first: u32,
    /// Who asks: the label it has in the core, and a key it registered.
    pub member: Member,
    /// The team's epoch it is at. `None` before it is on the team.
    pub at: Option<u64>,
    /// It has not got the keys from before the team yet.
    pub before: bool,
    /// It is on the team and cannot go on: what it had of the team is gone or no longer
    /// fits. An owner has to take it out and let it in again.
    pub lost: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Fetched {
    pub news: News,
    /// [`Start::before`], when it was asked for and there is any.
    #[serde(with = "bytes::option")]
    pub before: Option<Vec<u8>>,
    /// To a device that is lost and was let in again a short time ago: when an owner hears
    /// of it, in seconds since the epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct Publish {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub first: u32,
    pub member: Member,
    pub packages: KeyPackages,
}

#[derive(Serialize, Deserialize)]
pub struct KeyPackage {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub first: u32,
    pub member: Member,
    /// Whom it is to be let in with.
    pub of: Member,
}

#[derive(Serialize, Deserialize)]
pub struct Package {
    #[serde(with = "bytes::option")]
    pub package: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize)]
pub struct Post {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub first: u32,
    pub member: Member,
    pub commit: Commit,
    /// Whose seat in the core has ended, by every key they had. With the commit their
    /// tokens end too. Somebody who only leaves the team, to come back with another key
    /// or with this one, is not in it.
    #[serde(deserialize_with = "at_most::<_, _, ENDS_MAX>")]
    pub ends: Vec<Member>,
}

/// What waits for an owner. A server that lies here can make a team smaller, or have
/// somebody taken out and let in again, and never make it larger.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Out {
    /// Whose token has ended although no owner removed them: the account service took
    /// them out of their company. An owner's device removes them, so that the core gets
    /// a new key.
    pub members: Vec<Member>,
    /// Who is on the team and said that they cannot go on ([`Fetch::lost`]).
    pub lost: Vec<Member>,
    /// Who said so again soon after they were let in, and when they are among the lost, in
    /// seconds since the epoch. There is nothing to do for them until then.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub again: Vec<Again>,
    /// Who is not on the team and left what they can be let in with.
    pub ready: Vec<Member>,
    /// Who is not on the team, or is the owner, and has not every key of the core here.
    pub without: Vec<Without>,
}

impl Out {
    /// Whether there is nothing for an owner to do.
    pub fn is_empty(&self) -> bool {
        let nobody = |all: &[Member]| all.is_empty();
        nobody(&self.members)
            && nobody(&self.lost)
            && nobody(&self.ready)
            && self.without.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Again {
    pub label: String,
    pub at: i64,
}

/// Whoever is not on the team gets the core's keys wrapped, by their label.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Without {
    pub label: String,
    /// The number of the last key that was left for them.
    pub has: Option<u32>,
}
