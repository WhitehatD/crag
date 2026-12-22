//! What a client sends to show that it holds a key.
//!
//! The server first hands out a challenge: its own time and a random number,
//! good for five minutes and for one login. The client signs it together with
//! the server's URL. The URL is the one the client was set up with, never one
//! the server names, so a server in the middle cannot pass the signature on.

use crag_crypto::encoding::{self, bytes};
use crag_crypto::{Domain, KeyError, KeyStore, Message, PublicKey};
use serde::{Deserialize, Serialize};

const ENROLL: Domain = Domain::new("crag-principal/enroll/v1");
const DEVICE: Domain = Domain::new("crag-principal/device-login/v1");
const CERTIFICATE: Domain = Domain::new("crag-principal/certificate-login/v1");

/// A device asks to be enrolled: the join token it was given, its public key
/// and a signature that shows it has the secret half.
///
/// It has the join token in it, so it has no `Debug`. Send it over HTTPS.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub(crate) token: String,
    pub(crate) name: String,
    pub(crate) key: PublicKey,
    #[serde(with = "bytes")]
    pub(crate) signature: Vec<u8>,
}

impl Enrollment {
    /// `server` is the server's URL as this device was set up with it, and
    /// `name` is what people call the device. The server's administrator sees
    /// the name. It is in no chain, unless the device adds a link with it.
    pub fn new(
        server: &str,
        token: &str,
        name: &str,
        key: &dyn KeyStore,
    ) -> Result<Enrollment, KeyError> {
        let mut request = Enrollment {
            token: token.into(),
            name: name.into(),
            key: key.public_key(),
            signature: Vec::new(),
        };
        request.signature = key.sign(Message::external(&request.signed(server)))?;
        Ok(request)
    }

    /// There is no challenge in it: a join token works once, so what is signed
    /// with it is new.
    pub(crate) fn signed(&self, server: &str) -> Vec<u8> {
        let key = self.key.to_string();
        let parts = [server, &self.token, &self.name, &key].map(str::as_bytes);
        ENROLL.over(&parts).to_bytes()
    }
}

/// An enrolled device signs in.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceLogin {
    pub(crate) challenge: String,
    pub(crate) key: PublicKey,
    #[serde(with = "bytes")]
    pub(crate) signature: Vec<u8>,
}

impl DeviceLogin {
    /// `server` is the server's URL as this device was set up with it.
    pub fn new(server: &str, challenge: &str, key: &dyn KeyStore) -> Result<DeviceLogin, KeyError> {
        let mut login = DeviceLogin {
            challenge: challenge.into(),
            key: key.public_key(),
            signature: Vec::new(),
        };
        login.signature = key.sign(Message::external(&login.signed(server)))?;
        Ok(login)
    }

    pub(crate) fn signed(&self, server: &str) -> Vec<u8> {
        let key = self.key.to_string();
        let parts = [server, &self.challenge, &key].map(str::as_bytes);
        DEVICE.over(&parts).to_bytes()
    }
}

/// A workload with a SPIFFE certificate (an X.509-SVID) signs in.
///
/// A certificate is public, so having one shows nothing. The signature with
/// its key does.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertificateLogin {
    pub(crate) challenge: String,
    /// Base64 of DER, the workload's own first, as `x5c` has them (RFC 7517,
    /// section 4.7).
    pub(crate) certificates: Vec<String>,
    #[serde(with = "bytes")]
    pub(crate) signature: Vec<u8>,
}

impl CertificateLogin {
    /// `certificates` are in DER, the workload's own first, then those that
    /// lead to its trust domain's authority: the order in which the SPIFFE
    /// Workload API gives them. `key` belongs to the first.
    pub fn new(
        server: &str,
        challenge: &str,
        certificates: &[Vec<u8>],
        key: &dyn KeyStore,
    ) -> Result<CertificateLogin, KeyError> {
        let own = certificates.first();
        let own = own.ok_or_else(|| KeyError("it has no certificate".into()))?;
        let signed = Self::signed(server, challenge, own);
        let signature = key.sign(Message::external(&signed))?;
        Ok(CertificateLogin {
            challenge: challenge.into(),
            certificates: certificates.iter().map(|c| encoding::base64(c)).collect(),
            signature,
        })
    }

    pub(crate) fn signed(server: &str, challenge: &str, own: &[u8]) -> Vec<u8> {
        let parts = [server.as_bytes(), challenge.as_bytes(), own];
        CERTIFICATE.over(&parts).to_bytes()
    }
}
