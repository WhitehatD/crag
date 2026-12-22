//! A chain as the claims of a token, in the form of OAuth 2.0 Token Exchange
//! (RFC 8693, section 4.1).
//!
//! The token's `sub` is the outermost link. Its `act` is whoever acts now, the
//! `act` inside that one is who acted before, and the least recent actor is
//! the most deeply nested. A reader that knows only RFC 8693 sees who acts and
//! for whom. What it does not define, the kind, the attributes and the vouch,
//! is in a member named `crag` beside each `sub`.
//!
//! It is on the server's side because a device hands tokens on and makes none.

use crate::{ChainLink, Error, Kind, PrincipalChain, Vouch};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A link without its subject.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rest {
    kind: Kind,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    attributes: BTreeMap<String, String>,
    vouch: Vouch,
}

impl PrincipalChain {
    /// The claims `sub`, `crag` and, when there is more than one link, `act`.
    /// The caller adds the token's own: `iss`, `aud`, `exp`.
    pub fn to_claims(&self) -> Map<String, Value> {
        let mut act: Option<Value> = None;
        for link in &self.links()[1..] {
            let mut claims = claims(link);
            // "The combination of the two claims "iss" and "sub" might be
            // necessary to uniquely identify an actor." At the top `iss` is
            // the token's own issuer, so it is only here.
            if let Vouch::Issuer { iss, .. } = &link.vouch {
                claims.insert("iss".into(), iss.as_str().into());
            }
            if let Some(before) = act.take() {
                claims.insert("act".into(), before);
            }
            act = Some(claims.into());
        }
        let mut all = claims(&self.links()[0]);
        if let Some(act) = act {
            all.insert("act".into(), act);
        }
        all
    }

    /// Reads the claims [`to_claims`](Self::to_claims) makes; others at the
    /// top are left alone. A `sub` or an actor without a `crag` member is an
    /// error, not a guess.
    ///
    /// What comes back is worth as much as the token around it: check that
    /// first.
    pub fn from_claims(claims: &Map<String, Value>) -> Result<PrincipalChain, Error> {
        let nodes = nodes(claims)?;
        let link = |(i, node): (usize, &&Map<String, Value>)| {
            let rest = node.get("crag").ok_or(Error("a link has no kind"))?;
            let rest = Rest::deserialize(rest)
                .map_err(|_| Error("a link is not in this version's form"))?;
            let iss = match &rest.vouch {
                Vouch::Issuer { iss, .. } => Some(iss.as_str()),
                Vouch::SelfAsserted => None,
            };
            if i > 0 && node.get("iss").map(Value::as_str) != iss.map(Some) {
                return Err(Error("an actor has two issuers"));
            }
            Ok(ChainLink {
                kind: rest.kind,
                subject: subject(node)?.into(),
                attributes: rest.attributes,
                vouch: rest.vouch,
            })
        };
        let links: Result<_, _> = nodes.iter().enumerate().map(link).collect();
        PrincipalChain::new(links?)
    }
}

fn claims(link: &ChainLink) -> Map<String, Value> {
    let rest = Rest {
        kind: link.kind,
        attributes: link.attributes.clone(),
        vouch: link.vouch.clone(),
    };
    let rest = serde_json::to_value(rest).expect("strings and enums always serialise");
    let sub = link.subject.as_str().into();
    Map::from_iter([("sub".into(), sub), ("crag".into(), rest)])
}

/// The token's own claims, then those of each actor from the first to the one
/// who acts now.
pub(crate) fn nodes(claims: &Map<String, Value>) -> Result<Vec<&Map<String, Value>>, Error> {
    let mut nodes = Vec::new();
    let mut inside = claims;
    while let Some(act) = inside.get("act") {
        inside = act
            .as_object()
            .ok_or(Error("an actor is not a set of claims"))?;
        nodes.push(inside);
        if nodes.len() >= PrincipalChain::MAX_LINKS {
            return Err(Error("it has more than 32 links"));
        }
    }
    nodes.push(claims);
    nodes.reverse();
    Ok(nodes)
}

/// The `sub` of a set of claims.
pub(crate) fn subject(claims: &Map<String, Value>) -> Result<&str, Error> {
    let sub = claims.get("sub").and_then(Value::as_str);
    sub.ok_or(Error("a link has no subject"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evidence_digest, Method};
    use serde_json::json;

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn vouched(kind: Kind, subject: &str, iss: &str) -> ChainLink {
        ChainLink {
            vouch: Vouch::Issuer {
                iss: iss.into(),
                method: Method::Oidc,
                evidence_digest: evidence_digest(b"a token"),
            },
            ..ChainLink::self_asserted(kind, subject)
        }
    }

    fn chain() -> PrincipalChain {
        let mut agent = ChainLink::self_asserted(Kind::Agent, "claude");
        agent.attributes.insert("model".into(), "opus".into());
        PrincipalChain::new(vec![
            vouched(Kind::Person, "alice", "https://login.example"),
            vouched(Kind::Device, "laptop", "https://crag.example"),
            agent,
            ChainLink::self_asserted(Kind::SubAgent, "reviewer"),
        ])
        .unwrap()
    }

    #[test]
    fn the_newest_actor_is_outermost_and_the_oldest_deepest() {
        let claims = Value::Object(chain().to_claims());
        assert_eq!(claims["sub"], "alice");
        assert_eq!(claims.get("iss"), None, "the token's own issuer goes there");
        assert_eq!(claims["act"]["sub"], "reviewer");
        assert_eq!(claims["act"]["act"]["sub"], "claude");
        assert_eq!(claims["act"]["act"]["crag"]["attributes"]["model"], "opus");
        assert_eq!(claims["act"]["act"]["act"]["sub"], "laptop");
        assert_eq!(claims["act"]["act"]["act"]["iss"], "https://crag.example");
        assert_eq!(claims.pointer("/act/act/act/act"), None);
    }

    #[test]
    fn a_chain_survives_the_way_there_and_back() {
        let mut one = PrincipalChain::new(chain().links()[..1].to_vec()).unwrap();
        assert!(!one.to_claims().contains_key("act"));
        for i in 0..PrincipalChain::MAX_LINKS {
            let mut claims = one.to_claims();
            claims.insert("iss".into(), "https://crag.example".into());
            claims.insert("exp".into(), 1.into());
            let text = serde_json::to_string(&claims).unwrap();
            let read = object(serde_json::from_str(&text).unwrap());
            assert_eq!(PrincipalChain::from_claims(&read).unwrap(), one);
            let link = ChainLink::self_asserted(Kind::SubAgent, format!("{i}"));
            match one.clone().with(link) {
                Ok(longer) => one = longer,
                Err(_) => assert_eq!(one.links().len(), PrincipalChain::MAX_LINKS),
            }
        }
    }

    /// RFC 8693, figure 6.
    #[test]
    fn the_rfc_example_reads_from_the_subject_to_the_current_actor() {
        let claims = object(json!({
            "aud": "https://service26.example.com",
            "iss": "https://issuer.example.com",
            "exp": 1443904100,
            "nbf": 1443904000,
            "sub": "user@example.com",
            "act": {
                "sub": "https://service16.example.com",
                "act": { "sub": "https://service77.example.com" }
            }
        }));
        let subjects: Vec<&str> = nodes(&claims)
            .unwrap()
            .iter()
            .map(|node| subject(node).unwrap())
            .collect();
        let expected = [
            "user@example.com",
            "https://service77.example.com",
            "https://service16.example.com",
        ];
        assert_eq!(subjects, expected);
        // It does not say what any of them is.
        assert!(PrincipalChain::from_claims(&claims).is_err());
    }

    #[test]
    fn claims_that_do_not_hold_a_chain_are_refused() {
        let good = Value::Object(chain().to_claims());
        assert!(PrincipalChain::from_claims(&object(good.clone())).is_ok());
        let change = |path: &str, value: Value| {
            let mut claims = good.clone();
            let (at, name) = path.rsplit_once('/').unwrap();
            claims.pointer_mut(at).unwrap()[name] = value;
            PrincipalChain::from_claims(&object(claims))
        };
        assert!(change("/act/act/act/iss", "https://other.example".into()).is_err());
        assert!(change("/act/iss", "https://other.example".into()).is_err());
        assert!(change("/act/act", "claude".into()).is_err());
        assert!(change("/sub", 7.into()).is_err());
        assert!(change("/act/crag/kind", "robot".into()).is_err());
        assert!(change("/act/crag/more", 1.into()).is_err());

        let mut deep = json!({});
        for _ in 0..PrincipalChain::MAX_LINKS {
            deep = json!({ "sub": "a", "act": deep });
        }
        assert!(nodes(&object(deep)).is_err());
    }
}
