//! Devices that no platform vouches for: an administrator does, by handing out
//! a join token, and the device's own key shows after that that it is the one.
//!
//! 1. An administrator makes a [`join_token`] and stores its [`JoinGrant`].
//! 2. The device sends an [`Enrollment`] with the token and its public key.
//!    [`Verifier::enroll`] uses up the token and stores the [`Device`].
//! 3. If the grant asks for it, an administrator compares the device's key
//!    with what the device shows and stores the device as `approved`.
//! 4. For each session the device answers a challenge with a
//!    [`DeviceLogin`], and [`Verifier::verify_device`] says who it is.
//!
//! To end a device's access, delete it from the store.

use super::policy::Core;
use super::trust::USUAL_LIFETIME;
use super::{at, since_1970, Error, Verified, Verifier};
use crate::{evidence_digest, ChainLink, DeviceLogin, Enrollment, Kind, Method};
use crate::{PrincipalChain, Vouch};
use crag_crypto::{encoding, random, sha256, Domain, Message, PublicKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::SystemTime;

const JOIN: Domain = Domain::new("crag-principal/join-token/v1");

/// Starts a join token's text, so that a scanner for secrets knows one.
const PREFIX: &str = "crag-join-";

/// What a device may do. It comes from the join token, never from the device.
///
/// The [first rules](super::Policies) know three roles: a `reader` reads, a
/// `writer` appends too, and an `owner` does everything. The last two are the
/// record's roles. One with another name reads, and what else it does is for
/// the organisation's own rules to say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub organisation: String,
    /// The core's [id](Core::id), never its name.
    pub core: String,
    pub role: String,
}

/// What an administrator decided when they made a join token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinGrant {
    pub scope: Scope,
    pub expires_at: SystemTime,
    /// Whether the device has to wait for an administrator after it enrolls.
    pub needs_approval: bool,
}

/// An enrolled device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// This is the device: the key it signs its entries with, and its key in
    /// the core's team. Its name can be anything.
    pub key: PublicKey,
    /// What the device calls itself, for an administrator's list of devices.
    /// It is not in the device's link, where a rule would take it for
    /// something the server vouches for.
    pub name: String,
    pub scope: Scope,
    /// Until this is true the device cannot sign in.
    pub approved: bool,
    /// Whose it is, when the server knows. Every device of one person has the
    /// same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<Person>,
}

/// The person behind a device, as an account service says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// The account's id. Never a name, which somebody else can have next.
    pub account: String,
    /// What people call it, when the service said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
}

/// What went wrong in the caller's store. It is for the server's log.
pub type StoreError = Box<dyn std::error::Error + Send + Sync>;

fn failed(error: StoreError) -> Error {
    Error::Store(error.to_string())
}

/// Where a server keeps its grants and devices.
///
/// A store may be that of one core. The same key can then be enrolled in
/// several.
///
/// The first two are for a server that enrolls devices with [`Verifier::enroll`]. One that
/// has a way of its own to let them in writes neither, and takes no join token.
pub trait DeviceStore {
    /// The grant stored under a join token's id.
    fn grant(&self, _token: &[u8; 32]) -> Result<Option<JoinGrant>, StoreError> {
        Ok(None)
    }

    /// In one transaction, deletes the grant and adds the device. When the
    /// grant is gone, or a device with this key is there, it does neither and
    /// returns `false`. This is what makes a join token work once.
    fn enroll(&self, _token: &[u8; 32], _device: &Device) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn device(&self, key: &PublicKey) -> Result<Option<Device>, StoreError>;
}

/// Makes a join token of 32 random bytes: its text, to show once to the
/// administrator, and its id, under which the store keeps the [`JoinGrant`].
/// The id is a hash and does not enroll anything.
pub fn join_token() -> Result<(String, [u8; 32]), Error> {
    let token = random::<32>()?;
    let text = format!("{PREFIX}{}", encoding::base64url(token.expose()));
    Ok((text, token_id(token.expose())))
}

fn token_id(token: &[u8]) -> [u8; 32] {
    sha256(JOIN.over(&[token]))
}

impl Verifier {
    /// Enrolls a device that has a join token, and uses up the token. Show the
    /// device's key to whoever approves it.
    ///
    /// A device that lost the answer signs in: if that works, or if it is not
    /// approved yet, it was enrolled.
    pub fn enroll(
        &self,
        store: &dyn DeviceStore,
        request: &Enrollment,
        now: SystemTime,
    ) -> Result<Device, Error> {
        let token = request.token.strip_prefix(PREFIX);
        let token = token.and_then(|text| encoding::unbase64url(text).ok());
        let id = token_id(&token.ok_or(Error::JoinToken)?);
        let grant = store.grant(&id).map_err(failed)?;
        let grant = grant.filter(|grant| grant.expires_at > now);
        let grant = grant.ok_or(Error::JoinToken)?;
        // The device has the secret half of the key, or it could enroll
        // someone else's.
        let signed = request.signed(&self.audience);
        let verified = request
            .key
            .verify(Message::external(&signed), &request.signature);
        verified.map_err(|_| Error::Signature)?;
        let device = Device {
            key: request.key,
            name: request.name.clone(),
            scope: grant.scope,
            approved: !grant.needs_approval,
            person: None,
        };
        // What no chain can hold is refused here and not at each login. That
        // goes for the name too: the device may add a link with it.
        let name = ChainLink::self_asserted(Kind::Device, &device.name);
        device.chain(&self.audience, [0; 32])?.with(name)?;
        match store.enroll(&id, &device).map_err(failed)? {
            true => Ok(device),
            false => Err(Error::JoinToken),
        }
    }

    /// Checks the login of an enrolled device, and uses up the challenge. This
    /// server is the one that vouches for it.
    ///
    /// It does not say for which core. The device's link does, and the
    /// [rules](super::Policies) refuse it in any other: ask them.
    pub fn verify_device(
        &self,
        store: &dyn DeviceStore,
        login: &DeviceLogin,
        now: SystemTime,
    ) -> Result<Verified, Error> {
        self.verify_device_for(store, login, None, now)
    }

    /// The same, and refuses a device that is enrolled for another core.
    pub(super) fn verify_device_for(
        &self,
        store: &dyn DeviceStore,
        login: &DeviceLogin,
        core: Option<&Core>,
        now: SystemTime,
    ) -> Result<Verified, Error> {
        let now = since_1970(now);
        let answered = self.challenges.check(&login.challenge, now)?;
        // Before the store is asked: only the holder of a key learns whether
        // it is enrolled.
        let signed = login.signed(&self.audience);
        let verified = login
            .key
            .verify(Message::external(&signed), &login.signature);
        verified.map_err(|_| Error::Signature)?;
        let device = store.device(&login.key).map_err(failed)?;
        let device = device.ok_or(Error::NotEnrolled)?;
        if !device.approved {
            return Err(Error::NotApproved);
        }
        let scope = (&device.scope.organisation, &device.scope.core);
        if core.is_some_and(|core| scope != (&core.organisation, &core.id)) {
            return Err(Error::Core);
        }
        let chain = device.chain(&self.audience, evidence_digest(&signed))?;
        self.challenges.use_up(answered, now)?;
        Ok(Verified {
            chain,
            expires_at: at(now + USUAL_LIFETIME),
        })
    }
}

impl Device {
    fn chain(&self, iss: &str, evidence_digest: [u8; 32]) -> Result<PrincipalChain, Error> {
        let vouch = |method, evidence_digest| Vouch::Issuer {
            iss: iss.into(),
            method,
            evidence_digest,
        };
        let enrolled = vouch(Method::EnrolledKey, evidence_digest);
        let link = |kind, subject: String, attributes: &[(&str, &String)], vouch: &Vouch| {
            let attributes = attributes.iter();
            ChainLink {
                kind,
                subject,
                attributes: attributes
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect::<BTreeMap<_, _>>(),
                vouch: vouch.clone(),
            }
        };
        let Scope {
            organisation,
            core,
            role,
        } = &self.scope;
        let device = [("core", core), ("role", role)];
        let mut links = vec![link(
            Kind::Organisation,
            organisation.clone(),
            &[],
            &enrolled,
        )];
        if let Some(Person { account, login }) = &self.person {
            // The account is the evidence: the server's store has it with the device.
            let known = vouch(Method::Account, crate::evidence_digest(account.as_bytes()));
            let login: Vec<_> = login.iter().map(|login| ("login", login)).collect();
            links.push(link(Kind::Person, account.clone(), &login, &known));
        }
        let key = self.key.to_string();
        links.push(link(Kind::Device, key, &device, &enrolled));
        Ok(PrincipalChain::new(links)?)
    }
}
