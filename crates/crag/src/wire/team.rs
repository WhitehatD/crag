//! What the devices of a team say to each other through the server, about the keys of
//! their core. The four requests are those of crag_mls::DeliveryService, and the
//! server answers each with the method of crag_mls::server::Session of that name.
//!
//! ```text
//! POST /v2/team/fetch          Fetch, answered with crag_mls::News
//! POST /v2/team/publish        Publish, answered with {}
//! POST /v2/team/key-package    KeyPackage, answered with Package
//! POST /v2/team/post           Post, answered with crag_mls::Posted
//! GET  /v2/team/out?core       an owner: Out
//! ```

// Goes with the last of these that is not used yet.
#![allow(dead_code)]

use super::as_hex;
use crag_crypto::encoding::bytes;
use crag_mls::{Commit, KeyPackages, Member};
use serde::{Deserialize, Serialize};

pub const FETCH: &str = "/v2/team/fetch";
pub const PUBLISH: &str = "/v2/team/publish";
pub const KEY_PACKAGE: &str = "/v2/team/key-package";
pub const POST: &str = "/v2/team/post";
pub const OUT: &str = "/v2/team/out";

#[derive(Serialize, Deserialize)]
pub struct Fetch {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    /// Who asks: the label it has in the core, and the key it seals with.
    pub member: Member,
    /// The team's epoch it is at. `None` before it is on the team.
    pub at: Option<u64>,
}

#[derive(Serialize, Deserialize)]
pub struct Publish {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub member: Member,
    pub packages: KeyPackages,
}

#[derive(Serialize, Deserialize)]
pub struct KeyPackage {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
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
    pub member: Member,
    pub commit: Commit,
}

/// Who is on the team and whose token has ended: the account service took them out of
/// their company. An owner's device removes them, so that the core gets a new key. A
/// server that lies here can make a team smaller and never larger.
#[derive(Serialize, Deserialize)]
pub struct Out {
    pub members: Vec<Member>,
}
