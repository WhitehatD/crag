//! What whoever signs in with a proof says to a server. The requests are
//! crag-principal's, and the names are those of RFC 8693.
//!
//! ```text
//! GET  /v2/challenge    anybody    Challenge, for a login with a key
//! POST /v2/token        anybody    SignIn, answered with SignedIn
//! POST /v2/owners       an owner   CoOwner: whoever takes this invite owns the core too
//! ```

use super::as_hex;
use crag_crypto::PublicKey;
use crag_principal::{PrincipalChain, TokenRequest};
use serde::{Deserialize, Serialize};

pub const CHALLENGE: &str = "/v2/challenge";
pub const TOKEN: &str = "/v2/token";
pub const OWNERS: &str = "/v2/owners";

/// The most bytes in a request to sign in: two tokens of 16 KiB or more, and the
/// certificates of a workload.
pub const SIGN_IN_MAX: usize = 128 << 10;

#[derive(Serialize, Deserialize)]
pub struct Challenge {
    pub challenge: String,
}

/// `POST /v2/token`: a proof of who somebody is, for rights in a core.
#[derive(Serialize, Deserialize)]
pub struct SignIn {
    /// Its fields are the parameters of RFC 8693.
    #[serde(flatten)]
    pub request: TokenRequest,
    /// What an account service signed about whose device this is, beside a login with
    /// the device's key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// What was granted: every right that was asked for.
#[derive(Serialize, Deserialize)]
pub struct SignedIn {
    /// Goes in `Authorization: Bearer`, like a member's own token.
    pub access_token: String,
    pub issued_token_type: String,
    pub token_type: String,
    /// In seconds.
    pub expires_in: u64,
    pub scope: String,
    /// Who the server says it is.
    pub chain: PrincipalChain,
    /// The links of it that say whose the device is, each signed by `server_key` for
    /// this core and the device's key, to sign as the identity of that key. The five
    /// texts of a link in the record. Empty when no device signed in.
    #[serde(default)]
    pub vouched: Vec<[String; 5]>,
    pub server_key: PublicKey,
}

/// What [`SignedIn::issued_token_type`] says: a token for this server, which it alone
/// can read (RFC 8693, section 3).
pub const ACCESS_TOKEN: &str = "urn:ietf:params:oauth:token-type:access_token";

/// `POST /v2/owners`: the member that takes the open invite with this label is one more
/// owner of the core. It is another computer of its owner.
#[derive(Serialize, Deserialize)]
pub struct CoOwner {
    #[serde(with = "as_hex")]
    pub core: [u8; 32],
    pub label: String,
}
