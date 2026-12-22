//! What whoever signs in with a proof says to a server. The requests are
//! crag-principal's, and the names are those of RFC 8693.
//!
//! ```text
//! GET  /v2/challenge    anybody    Challenge, for a login with a key
//! POST /v2/token        anybody    crag_principal::TokenRequest, answered with SignedIn
//! ```

// Goes with the last of these that is not used yet.
#![allow(dead_code)]

use crag_principal::PrincipalChain;
use serde::{Deserialize, Serialize};

pub const CHALLENGE: &str = "/v2/challenge";
pub const TOKEN: &str = "/v2/token";

#[derive(Serialize, Deserialize)]
pub struct Challenge {
    pub challenge: String,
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
    /// Who the server says it is, to sign as the identity of its key.
    pub chain: PrincipalChain,
}
