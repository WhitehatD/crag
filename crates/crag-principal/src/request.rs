//! What a client sends to get into a core: OAuth 2.0 Token Exchange, RFC 8693,
//! section 2.1.

#[cfg(feature = "aws")]
use crate::AwsLogin;
use crate::{CertificateLogin, DeviceLogin, Pass};
use serde::{Deserialize, Serialize};
use std::fmt;

/// What can be done in a core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Read its entries.
    Read,
    /// Add entries. Nothing else changes a core's record.
    Append,
    /// Decide who may reach it, change its keys, delete it.
    Admin,
    /// Run `crag check` against it, which only reads.
    Check,
    /// Take a copy of it with its proofs.
    Export,
}

impl Action {
    /// Its name, in a request's `scope`, a pass and a rule.
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Read => "read",
            Action::Append => "append",
            Action::Admin => "admin",
            Action::Check => "check",
            Action::Export => "export",
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Shows who someone is, in one of the ways a server knows.
///
/// Whoever has one can use it, so it has no `Debug`.
#[derive(Clone)]
pub enum Proof {
    /// A platform's token: an OpenID Connect token or a JWT-SVID.
    Token(String),
    #[cfg(feature = "aws")]
    Aws(AwsLogin),
    Certificate(CertificateLogin),
    Device(DeviceLogin),
    /// A pass from the agent that started this one.
    Pass(Pass),
}

/// RFC 8693, section 3, and RFC 7519, section 9.
const JWT: &str = "urn:ietf:params:oauth:token-type:jwt";
/// "Other URIs MAY be used to indicate other token types." The token is the
/// login as JSON.
#[cfg(feature = "aws")]
const AWS: &str = "https://crag.sh/token-type/aws-login";
const CERTIFICATE: &str = "https://crag.sh/token-type/certificate-login";
const DEVICE: &str = "https://crag.sh/token-type/device-login";
const PASS: &str = "https://crag.sh/token-type/pass";

const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";

impl Proof {
    /// The token and its type.
    fn to_token(&self) -> (String, String) {
        fn json(login: &impl Serialize) -> String {
            serde_json::to_string(login).expect("strings always serialise")
        }
        let (token, kind) = match self {
            Proof::Token(token) => (token.clone(), JWT),
            #[cfg(feature = "aws")]
            Proof::Aws(login) => (json(login), AWS),
            Proof::Certificate(login) => (json(login), CERTIFICATE),
            Proof::Device(login) => (json(login), DEVICE),
            Proof::Pass(pass) => (json(pass), PASS),
        };
        (token, kind.into())
    }
}

/// Asks a server for rights in a core. As JSON or as a form, its fields are
/// the parameters of RFC 8693. The RFC's others are ignored: a grant is for one
/// core, and the server decides what it looks like.
///
/// It has a proof in it, so it has no `Debug`. Send it over HTTPS.
#[derive(Clone, Serialize, Deserialize)]
pub struct TokenRequest {
    grant_type: String,
    /// The core's id: "the logical name of the target service".
    pub audience: String,
    scope: String,
    subject_token: String,
    subject_token_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    actor_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    actor_token_type: Option<String>,
}

impl TokenRequest {
    /// Asks to do `actions` in the core with this id. The server grants all of
    /// them or none.
    ///
    /// `subject` is whom it is done for. `actor`, when that is someone else, is
    /// who does it: a person's token and the token of the workload that acts
    /// for them. Two of the same kind, such as two CI jobs, are refused.
    pub fn new(
        core: &str,
        actions: &[Action],
        subject: &Proof,
        actor: Option<&Proof>,
    ) -> TokenRequest {
        let (subject_token, subject_token_type) = subject.to_token();
        let (actor_token, actor_token_type) = actor.map(Proof::to_token).unzip();
        let scope: Vec<&str> = actions.iter().map(|action| action.as_str()).collect();
        TokenRequest {
            grant_type: TOKEN_EXCHANGE.into(),
            audience: core.into(),
            scope: scope.join(" "),
            subject_token,
            subject_token_type,
            actor_token,
            actor_token_type,
        }
    }
}

#[cfg(feature = "server")]
mod read {
    use super::*;
    use crate::server::Error;
    use std::collections::BTreeSet;

    /// RFC 8693, section 3. An ID token is a JWT, and is checked as one.
    const ID_TOKEN: &str = "urn:ietf:params:oauth:token-type:id_token";

    impl Proof {
        fn read(token: &str, kind: &str) -> Result<Proof, Error> {
            // The reason is left out: it can quote what it could not read.
            fn json<'a, T: Deserialize<'a>>(token: &'a str) -> Result<T, Error> {
                let bad = Error::Request("a token is not what its type says");
                serde_json::from_str(token).map_err(|_| bad)
            }
            Ok(match kind {
                JWT | ID_TOKEN => Proof::Token(token.into()),
                AWS => Proof::Aws(json(token)?),
                CERTIFICATE => Proof::Certificate(json(token)?),
                DEVICE => Proof::Device(json(token)?),
                PASS => Proof::Pass(json(token)?),
                _ => return Err(Error::Request("no token of this type is taken")),
            })
        }
    }

    impl TokenRequest {
        /// What it asks to do, whom for, and who does it.
        pub(crate) fn read(&self) -> Result<(Vec<Action>, Proof, Option<Proof>), Error> {
            if self.grant_type != TOKEN_EXCHANGE {
                return Err(Error::Request("its `grant_type` is not a token exchange"));
            }
            let words = self.scope.split_ascii_whitespace();
            let actions = words.map(|word| serde_json::from_value(word.into()));
            // Each once, in one order.
            let actions: Result<BTreeSet<Action>, _> = actions.collect();
            let actions = actions.map_err(|_| Error::Request("its `scope` has another word"))?;
            if actions.is_empty() {
                return Err(Error::Request("its `scope` asks for nothing"));
            }
            let subject = Proof::read(&self.subject_token, &self.subject_token_type)?;
            let actor = match (&self.actor_token, &self.actor_token_type) {
                (None, None) => None,
                (Some(token), Some(kind)) => Some(Proof::read(token, kind)?),
                _ => return Err(Error::Request("an actor needs a token and its type")),
            };
            Ok((actions.into_iter().collect(), subject, actor))
        }
    }
}
