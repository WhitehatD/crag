//! Signing in with an AWS role: a `GetCallerIdentity` request that is signed
//! and not sent. The server sends it, and AWS's answer says who signed it.
//!
//! The pattern is that of HashiCorp Vault's `aws` login. `crag-aws` finds the
//! credentials, makes the request and says what the server has to check.

#[cfg(feature = "server")]
use crag_aws::Request;
use crag_aws::{sts, Credentials, Error};
use serde::{Deserialize, Serialize};
use std::time::SystemTime;

/// The headers that bind a proof to one server and to one challenge. AWS
/// checks that they were signed.
const SERVER: &str = "X-Crag-Server-ID";
const CHALLENGE: &str = "X-Crag-Challenge";

/// A job or a machine with AWS credentials signs in.
///
/// Whoever has it can send it to AWS for 15 minutes and learn who signed it,
/// so it has no `Debug`. No other server takes it, and this one takes it once.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AwsLogin {
    pub(crate) challenge: String,
    /// The presigned request. The server knows its headers.
    pub(crate) url: String,
}

impl AwsLogin {
    /// `server` is the server's URL as this client was set up with it. The
    /// credentials are [`crag_aws::Chain`]'s, and so is the region; where the
    /// chain has none, `us-east-1` will do.
    pub fn new(
        server: &str,
        challenge: &str,
        credentials: &Credentials,
        region: &str,
        now: SystemTime,
    ) -> Result<AwsLogin, Error> {
        let proof = sts::caller_identity_url(credentials, region, &bind(server, challenge), now)?;
        Ok(AwsLogin {
            challenge: challenge.into(),
            url: proof.url.clone(),
        })
    }

    /// The request as AWS has to get it, with this server's name in it,
    /// whatever name was signed.
    #[cfg(feature = "server")]
    pub(crate) fn request(&self, server: &str) -> Request {
        let mut request = Request::new("GET", &self.url);
        for (name, value) in bind(server, &self.challenge) {
            request = request.header(name, value);
        }
        request
    }
}

pub(crate) fn bind<'a>(server: &'a str, challenge: &'a str) -> [(&'static str, &'a str); 2] {
    [(SERVER, server), (CHALLENGE, challenge)]
}
