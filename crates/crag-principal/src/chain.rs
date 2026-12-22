//! The chain itself: what a device writes and every reader reads.

use crate::Error;
use crag_crypto::{encoding::bytes, sha256, Domain, PublicKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const CHAIN: Domain = Domain::new("crag-principal/chain/v1");
const EVIDENCE: Domain = Domain::new("crag-principal/evidence/v1");

/// What a link of a chain is. A person and a job are called what the record
/// calls them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Person,
    Agent,
    /// The program an agent runs in: Claude Code, Codex, a script.
    Harness,
    Session,
    /// A service that runs by itself: a pod, a virtual machine, whatever has
    /// an AWS role.
    Workload,
    /// A job of a CI service.
    Job,
    Repository,
    Organisation,
    Device,
    /// An agent that another agent started.
    SubAgent,
}

/// How an issuer vouched for a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// An OpenID Connect token.
    Oidc,
    /// A SPIFFE identity as a JWT.
    JwtSvid,
    /// AWS's answer to a signed `GetCallerIdentity`.
    AwsSts,
    /// A SPIFFE identity as a certificate.
    X509Svid,
    /// A key an administrator enrolled.
    EnrolledKey,
    /// An account of the service that keeps them for the server, on that
    /// service's signed word.
    Account,
    /// A [`Pass`](crate::Pass) narrowed for a sub-agent. The issuer is the
    /// server that made it for the links before; the name is the word of the
    /// agent before.
    Biscuit,
    /// An OpenID Connect token that names it among those who acted before
    /// whoever acts now (RFC 8693, section 4.1). It is for the record: the
    /// rules do not see it.
    PriorActor,
}

/// Who says that a link is true.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Vouch {
    /// Someone else does, and a server checked the evidence.
    Issuer {
        /// The issuer: an OIDC issuer's URL, `spiffe://` and a trust domain,
        /// `https://sts.amazonaws.com`, or for an enrolled key and a pass the
        /// URL of the server.
        iss: String,
        method: Method,
        /// The [`evidence_digest`] of what was checked. It finds the token or
        /// the login in an audit store without the chain carrying it.
        #[serde(with = "bytes")]
        evidence_digest: [u8; 32],
    },
    /// Only the one who wrote it down.
    SelfAsserted,
}

/// One link: a person, a program or a place that the action came through.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainLink {
    pub kind: Kind,
    /// Its name, unique among the links of this kind from this issuer.
    pub subject: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attributes: BTreeMap<String, String>,
    pub vouch: Vouch,
}

impl ChainLink {
    /// A link nobody else vouches for. Add attributes to it directly.
    pub fn self_asserted(kind: Kind, subject: impl Into<String>) -> ChainLink {
        ChainLink {
            kind,
            subject: subject.into(),
            attributes: BTreeMap::new(),
            vouch: Vouch::SelfAsserted,
        }
    }
}

/// Who acted, outermost first: the organisation or the person it was done for
/// comes first, and whoever did it last.
///
/// It has 1 to [`MAX_LINKS`](Self::MAX_LINKS) links, and is as valid when it
/// is read back as when it was made. Its JSON is the list of its links.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "Vec<ChainLink>")]
pub struct PrincipalChain(Vec<ChainLink>);

impl PrincipalChain {
    /// Sub-agents start sub-agents, so a chain has no natural end.
    pub const MAX_LINKS: usize = 32;
    /// The most bytes of text in all links together.
    pub const MAX_TEXT: usize = 16 << 10;

    /// Refuses a chain that is empty or too large, a link without a subject,
    /// and text with characters that could make a chain read as another one.
    pub fn new(links: Vec<ChainLink>) -> Result<PrincipalChain, Error> {
        if links.is_empty() {
            return Err(Error("it has no links"));
        }
        if links.len() > Self::MAX_LINKS {
            return Err(Error("it has more than 32 links"));
        }
        let mut size = 0;
        for link in &links {
            if link.subject.is_empty() {
                return Err(Error("a link has no subject"));
            }
            let iss = match &link.vouch {
                Vouch::Issuer { iss, .. } if iss.is_empty() => {
                    return Err(Error("a link is vouched for by nobody"))
                }
                Vouch::Issuer { iss, .. } => Some(iss),
                Vouch::SelfAsserted => None,
            };
            let attributes = link.attributes.iter().flat_map(|(k, v)| [k, v]);
            for text in attributes.chain([&link.subject]).chain(iss) {
                if text.chars().any(rewrites_a_line) {
                    return Err(Error("it has control characters in its text"));
                }
                size += text.len();
            }
        }
        if size > Self::MAX_TEXT {
            return Err(Error("it has more than 16 KiB of text"));
        }
        Ok(PrincipalChain(links))
    }

    /// The links, outermost first. The last one is who acted.
    pub fn links(&self) -> &[ChainLink] {
        &self.0
    }

    /// The same chain with one more link: whoever acts now.
    pub fn with(mut self, link: ChainLink) -> Result<PrincipalChain, Error> {
        self.0.push(link);
        PrincipalChain::new(self.0)
    }

    /// Whether this chain claims no more than a server checked: it begins with
    /// exactly the links of `vouched`, and all after them are self-asserted.
    ///
    /// Anyone can write [`Vouch::Issuer`] into a chain. A server asks this of
    /// every chain it is sent, with the chain it granted the sender. A
    /// sub-agent's has self-asserted links in it, of the agent before.
    pub fn extends(&self, vouched: &PrincipalChain) -> bool {
        let rest = self.0.strip_prefix(vouched.links());
        rest.is_some_and(|rest| rest.iter().all(|link| link.vouch == Vouch::SelfAsserted))
    }

    /// The key with which the device in this chain is enrolled at the server
    /// that vouches for it. That key is the device: it signs what the device
    /// writes and is its key in a team. `None` when no device signed in.
    ///
    /// The chain is one the server made: anyone can write a link.
    pub fn enrolled_key(&self) -> Option<PublicKey> {
        let enrolled = |link: &&ChainLink| {
            let method = match link.vouch {
                Vouch::Issuer { method, .. } => Some(method),
                Vouch::SelfAsserted => None,
            };
            (link.kind, method) == (Kind::Device, Some(Method::EnrolledKey))
        };
        self.0.iter().find(enrolled)?.subject.parse().ok()
    }

    /// What names this chain. A chain is the same for a whole session: a
    /// record keeps it once and each note carries these 32 bytes.
    pub fn digest(&self) -> [u8; 32] {
        let json = serde_json::to_vec(self).expect("strings and enums always serialise");
        sha256(CHAIN.over(&[&json]))
    }
}

impl TryFrom<Vec<ChainLink>> for PrincipalChain {
    type Error = Error;

    fn try_from(links: Vec<ChainLink>) -> Result<PrincipalChain, Error> {
        PrincipalChain::new(links)
    }
}

/// Control characters, and those that turn the direction of the text after
/// them. Either could make one link look like two, or like another.
fn rewrites_a_line(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The digest a chain carries of the evidence for a link.
///
/// The evidence is what was signed: for a token the text before its last dot,
/// for a certificate or an enrolled key the message its login signs. The
/// signature is left out because anyone can turn an ES256 one into a second
/// that is also valid. For AWS it is the presigned URL as it is, whose
/// signature has one form. For a pass it is the Biscuit up to the sub-agent's
/// block, without the secret at its end.
pub fn evidence_digest(evidence: &[u8]) -> [u8; 32] {
    sha256(EVIDENCE.over(&[evidence]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_crypto::encoding::hex;

    fn vouched(kind: Kind, subject: &str) -> ChainLink {
        ChainLink {
            vouch: Vouch::Issuer {
                iss: "https://issuer.example".into(),
                method: Method::Oidc,
                evidence_digest: evidence_digest(b"a token"),
            },
            ..ChainLink::self_asserted(kind, subject)
        }
    }

    fn chain() -> PrincipalChain {
        let mut job = vouched(Kind::Job, "42");
        job.attributes
            .insert("ref".into(), "refs/heads/main".into());
        PrincipalChain::new(vec![
            vouched(Kind::Organisation, "acme"),
            job,
            ChainLink::self_asserted(Kind::SubAgent, "reviewer"),
        ])
        .unwrap()
    }

    /// The JSON is stored and its digest is signed, so neither may change.
    #[test]
    fn the_json_and_its_digest_stay_as_they_are() {
        let json = serde_json::to_string(&chain()).unwrap();
        let vouch = r#""vouch":{"issuer":{"iss":"https://issuer.example","method":"oidc","evidence_digest":"3Ck342v2Ws6DYHNZn_d8QlutgdUffIL2JTL4spGBoro"}}"#;
        let expected = [
            r#"[{"kind":"organisation","subject":"acme","#,
            vouch,
            r#"},{"kind":"job","subject":"42","attributes":{"ref":"refs/heads/main"},"#,
            vouch,
            r#"},{"kind":"sub_agent","subject":"reviewer","vouch":"self_asserted"}]"#,
        ];
        assert_eq!(json, expected.concat());
        assert_eq!(
            serde_json::from_str::<PrincipalChain>(&json).unwrap(),
            chain()
        );
        assert_eq!(
            hex(&chain().digest()),
            "e92fe15dda241b3e043afe10615afd2651db31627d9a51750ac908be99f8f3ff"
        );
    }

    #[test]
    fn the_digest_does_not_depend_on_how_the_json_is_written() {
        let json = serde_json::to_string_pretty(&chain()).unwrap();
        let read: PrincipalChain = serde_json::from_str(&json).unwrap();
        assert_eq!(read.digest(), chain().digest());
        let other = chain().with(ChainLink::self_asserted(Kind::SubAgent, "b"));
        assert_ne!(other.unwrap().digest(), chain().digest());
    }

    #[test]
    fn a_chain_that_is_not_one_is_refused_when_made_and_when_read() {
        let link = |subject: &str| ChainLink::self_asserted(Kind::Agent, subject);
        let mut attribute = link("a");
        attribute.attributes.insert("k\u{7}".into(), "v".into());
        let mut nobody = vouched(Kind::Agent, "a");
        if let Vouch::Issuer { iss, .. } = &mut nobody.vouch {
            iss.clear();
        }
        let half = "x".repeat(PrincipalChain::MAX_TEXT / 2);
        for bad in [
            vec![],
            vec![link("a"); PrincipalChain::MAX_LINKS + 1],
            vec![link("")],
            vec![link("alice\nbob")],
            vec![link("alice\u{202e}bob")],
            vec![attribute],
            vec![nobody],
            vec![link(&half), link(&half), link("x")],
        ] {
            let json = serde_json::to_string(&bad).unwrap();
            assert!(PrincipalChain::new(bad).is_err(), "{json}");
            assert!(serde_json::from_str::<PrincipalChain>(&json).is_err());
        }
        assert!(PrincipalChain::new(vec![link("a"); PrincipalChain::MAX_LINKS]).is_ok());
        assert!(PrincipalChain::new(vec![link(&half), link(&half)]).is_ok());
    }

    #[test]
    fn json_with_something_this_version_does_not_know_is_refused() {
        for bad in [
            r#"[{"kind":"robot","subject":"a","vouch":"self_asserted"}]"#,
            r#"[{"kind":"agent","subject":"a","vouch":"self_asserted","more":1}]"#,
            r#"[{"kind":"agent","subject":"a"}]"#,
            r#"[{"kind":"agent","subject":"a","vouch":{"issuer":{"iss":"i","method":"oidc","evidence_digest":"AAAA"}}}]"#,
        ] {
            assert!(
                serde_json::from_str::<PrincipalChain>(bad).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn only_a_device_that_was_enrolled_has_a_key_in_the_chain() {
        let key = format!("ed25519:{}", hex(&[0x4f; 32]));
        let link = |kind, method, subject: &str| {
            let mut link = vouched(kind, subject);
            if let Vouch::Issuer { method: of, .. } = &mut link.vouch {
                *of = method;
            }
            link
        };
        let of = |link| {
            let chain = PrincipalChain::new(vec![vouched(Kind::Organisation, "acme"), link]);
            chain.unwrap().enrolled_key().map(|key| key.to_string())
        };
        let enrolled = link(Kind::Device, Method::EnrolledKey, &key);
        assert_eq!(of(enrolled), Some(key.clone()));
        for other in [
            ChainLink::self_asserted(Kind::Device, &key),
            link(Kind::Device, Method::Oidc, &key),
            link(Kind::Agent, Method::EnrolledKey, &key),
            link(Kind::Device, Method::EnrolledKey, "laptop"),
        ] {
            assert_eq!(of(other), None);
        }
    }

    #[test]
    fn a_chain_extends_what_was_verified_and_claims_no_more() {
        let verified = PrincipalChain::new(chain().links()[..2].to_vec()).unwrap();
        assert!(verified.extends(&verified) && chain().extends(&verified));

        let forged = chain().with(vouched(Kind::Agent, "a")).unwrap();
        assert!(!forged.extends(&verified), "a vouch nobody checked");
        let dropped = PrincipalChain::new(chain().links()[1..].to_vec()).unwrap();
        assert!(!dropped.extends(&verified), "its organisation left out");
        let mut renamed = chain().links().to_vec();
        renamed[1].subject = "43".into();
        let renamed = PrincipalChain::new(renamed).unwrap();
        assert!(!renamed.extends(&verified), "another job");
        let alone = PrincipalChain::new(vec![ChainLink::self_asserted(Kind::Agent, "a")]);
        assert!(!alone.unwrap().extends(&verified), "nothing vouched for");
    }
}
