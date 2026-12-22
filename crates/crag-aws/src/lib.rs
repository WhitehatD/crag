//! AWS requests signed with Signature Version 4, and the credentials to sign
//! them with.
//!
//! ```no_run
//! # fn main() -> Result<(), crag_aws::Error> {
//! use crag_aws::{Chain, Http, Request, Signer, Transport};
//! use std::{sync::Arc, time::SystemTime};
//!
//! let http = Arc::new(Http::new());
//! let chain = Chain::new(http.clone());
//! let now = SystemTime::now();
//! let mut request = Request::new("POST", "https://kms.eu-west-1.amazonaws.com/")
//!     .header("X-Amz-Target", "TrentService.GetPublicKey")
//!     .header("Content-Type", "application/x-amz-json-1.1")
//!     .body(br#"{"KeyId":"alias/crag"}"#);
//! Signer {
//!     credentials: &chain.credentials(now)?,
//!     region: "eu-west-1",
//!     service: "kms",
//! }
//! .sign(&mut request, now)?;
//! let response = http.send(&request)?;
//! # let _ = response; Ok(()) }
//! ```
//!
//! Nothing here reads the time of day: the caller passes it, so what is signed
//! and when new credentials are asked for can be tested. All cryptography is
//! `crag-crypto`'s.
//!
//! [`Http`] waits 30 seconds for an answer unless the request says less, and 5 for
//! one from the machine's own services. [`Chain::credentials`] asks once at most when it asks STS, and three
//! times when it asks EC2's metadata service, so it takes 30 seconds at the
//! longest, also with many threads. Looking up a host's name comes on top, and
//! nothing here can cut that short.

#![forbid(unsafe_code)]

mod chain;
mod http;
mod kept;
mod profile;
mod public;
mod sigv4;
pub mod sts;

pub use chain::Chain;
pub use http::{endpoint, Http, Request, Response, Transport};
pub use kept::Kept;
pub use sigv4::Signer;

use std::fmt;
use std::time::SystemTime;
use zeroize::Zeroizing;

/// Why a request was not signed, no credentials were found or a proof was not
/// taken. It names variables, files and hosts, never a value read from them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// No source has credentials on this machine.
    #[error("no AWS credentials: {0}")]
    NoCredentials(String),
    /// A source is set up on this machine and did not work. The chain stops
    /// there: the next source is another identity.
    #[error("AWS credentials from {from}: {why}")]
    Source { from: &'static str, why: String },
    /// The request cannot be signed as it is.
    #[error("cannot sign this request: {0}")]
    Request(String),
    /// Someone else's proof of identity is not one, or not for this server.
    #[error("this does not prove an AWS identity: {0}")]
    Proof(String),
    /// The request got no answer.
    #[error("{0}")]
    Http(String),
}

/// AWS credentials, wiped when dropped. `Debug` shows only whether they are
/// temporary and when they expire.
#[derive(Clone)]
pub struct Credentials {
    access_key_id: Zeroizing<String>,
    secret_access_key: Zeroizing<String>,
    session_token: Option<Zeroizing<String>>,
    expires_at: Option<SystemTime>,
}

impl Credentials {
    pub fn new(
        access_key_id: &str,
        secret_access_key: &str,
        session_token: Option<&str>,
        expires_at: Option<SystemTime>,
    ) -> Credentials {
        let own = |s: &str| Zeroizing::new(s.to_string());
        Credentials {
            access_key_id: own(access_key_id),
            secret_access_key: own(secret_access_key),
            session_token: session_token.map(own),
            expires_at,
        }
    }

    /// The public half: it is sent in clear with every signed request.
    pub fn access_key_id(&self) -> &str {
        &self.access_key_id
    }

    /// When AWS stops accepting them; `None` for a user's long-lived keys.
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.expires_at
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("temporary", &self.session_token.is_some())
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_and_requests_do_not_print_their_secrets() {
        let creds = Credentials::new("AKIDEXAMPLE", "s3cret", Some("t0ken"), None);
        let request = Request::new("GET", "https://example.com/?X-Amz-Signature=s3cret")
            .header("Authorization", "s3cret")
            .body(b"t0ken");
        let response = Response {
            status: 200,
            body: Zeroizing::new(b"s3cret".to_vec()),
        };
        let shown = format!("{creds:?} {request:?} {response:?}");
        assert!(shown.contains("temporary: true") && shown.contains("https://example.com/"));
        for secret in ["AKID", "s3cret", "t0ken"] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }
}
