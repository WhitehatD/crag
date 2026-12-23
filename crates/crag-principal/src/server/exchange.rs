//! One way in for every client: a proof of who it is, exchanged for rights in
//! one core. RFC 8693, with the token to be made by the caller.

use super::policy::{Core, Policies};
use super::{DeviceStore, Error, Organisation, Verified, Verifier};
#[cfg(feature = "passes")]
use crate::Pass;
use crate::{Action, Kind, PrincipalChain, Proof, TokenRequest, Vouch};
use crag_aws::Transport;
#[cfg(feature = "passes")]
use crag_crypto::ed25519::SigningKey;
use crag_crypto::ed25519::VerifyingKey;
use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

/// The longest a CI job's grant lasts. A job that runs for longer asks again.
const CI: Duration = Duration::from_secs(15 * 60);

/// The core a client asks for, and what the server needs to decide.
pub struct Target<'a> {
    /// The one that [`TokenRequest::audience`] names.
    pub core: &'a Core,
    /// The issuers that the core's owner trusts.
    pub organisation: &'a Organisation,
    /// The owner's rules.
    pub policies: &'a Policies,
    pub devices: &'a dyn DeviceStore,
    /// [`crag_aws::Http`], one for the server.
    pub aws: &'a dyn Transport,
    /// The public half of the key that `Grant::pass` signs with. `None` for a server that
    /// takes no passes, as every one without the feature `passes`.
    pub passes: Option<&'a VerifyingKey>,
}

/// What a client gets. The server signs it, or keeps it as a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub organisation: String,
    /// The core's [id](Core::id).
    pub core: String,
    /// What was asked for, each once.
    pub rights: Vec<Action>,
    /// When it ends: no later than any proof it was given for, and for a CI
    /// job after 15 minutes at most.
    pub expires_at: SystemTime,
    pub chain: PrincipalChain,
    /// The policies that allowed it, for the audit log.
    pub policies: Vec<String>,
}

impl Verifier {
    /// Checks who asks, and whether the rules let them do all they ask for.
    ///
    /// The type of each token decides how it is checked: as
    /// [`verify`](Self::verify), [`verify_aws`](Self::verify_aws),
    /// [`verify_certificate`](Self::verify_certificate) or
    /// [`verify_device`](Self::verify_device) does, or as a [`Pass`](crate::Pass). An
    /// enrolled device and a pass are for one core, and are refused for any
    /// other whatever the rules say.
    ///
    /// The actor's links come after the subject's, and the rules see both. The
    /// two have to vouch for links of different kinds, such as a person and a
    /// workload. A rule that asks for a job's repository and its branch could
    /// otherwise find one in the subject's token and the other in the actor's,
    /// though it refuses either token alone.
    ///
    /// It blocks for as long as the ones it calls do. A proof that can be used
    /// once is used up even when the rules then refuse.
    pub fn exchange(
        &self,
        target: &Target<'_>,
        request: &TokenRequest,
        now: SystemTime,
    ) -> Result<Grant, Error> {
        let core = target.core;
        if request.audience != core.id {
            return Err(Error::Core);
        }
        let (rights, subject, actor) = request.read()?;
        let Verified {
            mut chain,
            mut expires_at,
        } = self.verify_proof(target, &subject, &rights, now)?;
        if let Some(actor) = actor {
            let actor = self.verify_proof(target, &actor, &rights, now)?;
            if !vouched_kinds(&chain).is_disjoint(&vouched_kinds(&actor.chain)) {
                let why = "the subject's and the actor's proofs vouch for links of one kind";
                return Err(Error::Request(why));
            }
            chain = PrincipalChain::new([chain.links(), actor.chain.links()].concat())?;
            expires_at = expires_at.min(actor.expires_at);
        }
        if chain.links().iter().any(|link| link.kind == Kind::Job) {
            expires_at = expires_at.min(now + CI);
        }
        // A token is taken for a minute after it ends. What it is given for
        // would be over.
        if expires_at <= now {
            return Err(Error::Expired);
        }

        let mut policies = BTreeSet::new();
        for action in &rights {
            let decision = target.policies.evaluate(&chain, *action, core, now)?;
            if !decision.allowed {
                return Err(Error::Denied {
                    action: *action,
                    policies: decision.policies,
                });
            }
            policies.extend(decision.policies);
        }
        Ok(Grant {
            organisation: core.organisation.clone(),
            core: core.id.clone(),
            rights,
            expires_at,
            chain,
            policies: policies.into_iter().collect(),
        })
    }

    fn verify_proof(
        &self,
        target: &Target<'_>,
        proof: &Proof,
        #[cfg_attr(not(feature = "passes"), allow(unused_variables))] rights: &[Action],
        now: SystemTime,
    ) -> Result<Verified, Error> {
        let organisation = target.organisation;
        match proof {
            Proof::Token(token) => self.verify(organisation, token, now),
            Proof::Aws(login) => self.verify_aws(organisation, login, target.aws, now),
            Proof::Certificate(login) => self.verify_certificate(organisation, login, now),
            Proof::Device(login) => {
                self.verify_device_for(target.devices, login, Some(target.core), now)
            }
            #[cfg(feature = "passes")]
            Proof::Pass(pass) if let Some(key) = target.passes => {
                self.verify_pass(key, pass, target.core, rights, now)
            }
            Proof::Pass(_) => Err(Error::Request("this server takes no passes")),
        }
    }
}

fn vouched_kinds(chain: &PrincipalChain) -> BTreeSet<Kind> {
    let links = chain.links().iter();
    let vouched = links.filter(|link| link.vouch != Vouch::SelfAsserted);
    vouched.map(|link| link.kind).collect()
}

#[cfg(feature = "passes")]
impl Grant {
    /// A pass that allows as much as this grant and ends with it, for its
    /// holder to [`narrow`](Pass::narrow) and give to the agents it starts.
    ///
    /// `chain` is the grant's own, or one that
    /// [`extends`](PrincipalChain::extends) it with the links the holder says
    /// it has: its harness, its session, itself. The sub-agents' links come
    /// after those.
    ///
    /// Sign passes with a key that signs nothing else.
    pub fn pass(&self, key: &SigningKey, chain: PrincipalChain) -> Result<Pass, Error> {
        if !chain.extends(&self.chain) {
            return Err(Error::Request("the chain is not the one that was granted"));
        }
        let Grant {
            organisation,
            core,
            rights,
            expires_at,
            ..
        } = self;
        let pass = Pass::root(key, organisation, core, rights, *expires_at, chain)?;
        Ok(pass)
    }
}
