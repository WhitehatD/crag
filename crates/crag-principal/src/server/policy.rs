//! The rules: who may do what in a core, in Cedar
//! (<https://docs.cedarpolicy.com>).

use super::{since_1970, Error};
use crate::{Action, ChainLink, Kind, Method, PrincipalChain, Vouch};
use cedar_policy::{
    Authorizer, Context, Entities, Entity, EntityId, EntityTypeName, EntityUid, Policy, PolicyId,
    PolicySet, Request, RestrictedExpression as Value, Schema, ValidationMode, Validator,
};
use crag_crypto::encoding::hex;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::str::FromStr;
use std::sync::LazyLock;
use std::time::SystemTime;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

/// What a rule can speak of.
static SCHEMA: LazyLock<Schema> = LazyLock::new(|| {
    let schema = Schema::from_cedarschema_str(include_str!("policy/crag.cedarschema"));
    schema.expect("the tests read it").0
});

/// A core as the server knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Core {
    /// What names it for good: in the record, the id of its first entry in hex.
    /// A name is free again when its core is deleted. So what is given for one
    /// core, a device's scope or a pass, is for this.
    pub id: String,
    /// Such as `acme/notes`. A rule names a core by it.
    pub name: String,
    /// Whose it is: an organisation, or the person.
    pub organisation: String,
    /// Whether it is one person's.
    pub personal: bool,
}

/// Whether something is allowed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub allowed: bool,
    /// The `@id`s of the policies that decided. Empty when none allowed it,
    /// which is a refusal.
    pub policies: Vec<String>,
}

/// An organisation's rules: the ones every core starts with, which are in
/// `policy/default.cedar`, and its own.
///
/// In Cedar something is allowed when a `permit` applies and no `forbid` does.
/// So its own can allow more, and take away what the first ones allow.
#[derive(Debug, Clone)]
pub struct Policies(PolicySet);

impl Policies {
    /// Adds an organisation's own policies, in Cedar's language, to the first
    /// ones. An empty text adds none.
    ///
    /// Each needs an `@id`, which a [`Decision`] names. They are checked
    /// against the schema, `policy/crag.cedarschema`, and refused when they
    /// speak of something that is not in it or can never apply.
    pub fn from_cedar(own: &str) -> Result<Policies, Error> {
        let mut all = PolicySet::new();
        for text in [include_str!("policy/default.cedar"), own] {
            let set = PolicySet::from_str(text).map_err(wrong)?;
            if set.num_of_templates() > 0 {
                return Err(wrong("a template has nothing to fill it in here"));
            }
            for policy in set.policies() {
                all.add(named(policy)?).map_err(wrong)?;
            }
        }
        let checked = Validator::new(SCHEMA.clone()).validate(&all, ValidationMode::Strict);
        // To Cedar `principal has vouched.jbo` is no error: it is never so. In
        // a `forbid` that would go unseen, so its warnings count too.
        let errors = checked.validation_errors().map(ToString::to_string);
        let warnings = checked.validation_warnings().map(ToString::to_string);
        let found: Vec<String> = errors.chain(warnings).collect();
        if !found.is_empty() {
            return Err(wrong(found.join("; ")));
        }
        Ok(Policies(all))
    }

    /// Whether whoever this chain says may do this in this core, at this time.
    ///
    /// The chain is one the server made or checked with
    /// [`extends`](PrincipalChain::extends): here an issuer's vouch is taken as
    /// it is written.
    pub fn evaluate(
        &self,
        chain: &PrincipalChain,
        action: Action,
        core: &Core,
        now: SystemTime,
    ) -> Result<Decision, Error> {
        let principal = uid("Chain", &hex(&chain.digest()))?;
        let resource = uid("Core", &core.name)?;
        let mut entities = links(chain, &principal)?;
        let attributes = [
            ("id", Value::new_string(core.id.clone())),
            ("name", Value::new_string(core.name.clone())),
            ("organisation", Value::new_string(core.organisation.clone())),
            ("personal", Value::new_bool(core.personal)),
        ];
        let attributes = attributes.map(|(name, value)| (name.to_string(), value));
        entities.push(Entity::new(resource.clone(), attributes.into(), [].into()).map_err(wrong)?);
        let entities = Entities::from_entities(entities, Some(&SCHEMA)).map_err(wrong)?;

        let now = OffsetDateTime::from_unix_timestamp(since_1970(now)).map_err(wrong)?;
        let now = Value::new_datetime(now.format(&Rfc3339).map_err(wrong)?);
        let context = Context::from_pairs([("now".to_string(), now)]).map_err(wrong)?;
        let action = uid("Action", action.as_str())?;
        let request = Request::new(principal, action, resource, context, Some(&SCHEMA));
        let request = request.map_err(wrong)?;

        let answer = Authorizer::new().is_authorized(&request, &self.0, &entities);
        // Cedar leaves out a policy that fails. A `forbid` must not be.
        if let Some(error) = answer.diagnostics().errors().next() {
            return Err(wrong(error));
        }
        let mut policies: Vec<String> = answer
            .diagnostics()
            .reason()
            .map(ToString::to_string)
            .collect();
        policies.sort();
        Ok(Decision {
            allowed: answer.decision() == cedar_policy::Decision::Allow,
            policies,
        })
    }
}

fn wrong(why: impl Display) -> Error {
    Error::Policy(why.to_string())
}

/// The policy under the name its `@id` gives it. Cedar numbers them.
fn named(policy: &Policy) -> Result<Policy, Error> {
    let id = policy.annotation("id").filter(|id| !id.is_empty());
    let id = id.ok_or_else(|| wrong(format!("this policy has no @id: {policy}")))?;
    Ok(policy.new_id(PolicyId::new(id)))
}

fn uid(name: &str, id: &str) -> Result<EntityUid, Error> {
    let name = EntityTypeName::from_str(&format!("Crag::{name}")).map_err(wrong)?;
    Ok(EntityUid::from_type_name_and_id(name, EntityId::new(id)))
}

/// The chain as the schema has it, `Crag::Chain`, and its links.
fn links(chain: &PrincipalChain, uid_of_chain: &EntityUid) -> Result<Vec<Entity>, Error> {
    let mut entities = Vec::new();
    let mut names = HashSet::new();
    // Each by kind, so that a later one takes the place of an earlier.
    let (mut vouched, mut claimed) = (BTreeMap::new(), BTreeMap::new());
    for (i, link) in chain.links().iter().enumerate() {
        let uid_of_link = uid("Link", &i.to_string())?;
        let half = match link.vouch {
            // RFC 8693, section 4.1: earlier actors "are informational only and
            // are not to be considered in access control decisions".
            Vouch::Issuer {
                method: Method::PriorActor,
                ..
            } => continue,
            Vouch::Issuer { .. } => {
                names.insert(uid(type_of(link.kind), &link.subject)?);
                &mut vouched
            }
            Vouch::SelfAsserted => &mut claimed,
        };
        half.insert(name(&link.kind), Value::new_entity_uid(uid_of_link.clone()));
        entities.push(entity(link, uid_of_link)?);
    }
    let mut halves = HashMap::new();
    for (half, links) in [("vouched", vouched), ("claimed", claimed)] {
        if !links.is_empty() {
            halves.insert(half.into(), Value::new_record(links).map_err(wrong)?);
        }
    }
    entities.push(Entity::new(uid_of_chain.clone(), halves, names).map_err(wrong)?);
    Ok(entities)
}

/// A link: `Crag::Link` in the schema.
fn entity(link: &ChainLink, uid: EntityUid) -> Result<Entity, Error> {
    let mut attributes = vec![("subject", link.subject.clone())];
    if let Vouch::Issuer { iss, method, .. } = &link.vouch {
        attributes.push(("issuer", iss.clone()));
        attributes.push(("method", name(method)));
    }
    let text = |(name, value): (&str, String)| (name.to_string(), Value::new_string(value));
    let attributes = attributes.into_iter().map(text);
    let tags = link.attributes.iter();
    let tags = tags.map(|(name, value)| text((name, value.clone())));
    Entity::new_with_tags(uid, attributes, [], tags).map_err(wrong)
}

/// The name a kind or a method has in JSON, which is also the schema's.
fn name(of: &impl Serialize) -> String {
    let name = serde_json::to_value(of).expect("enums always serialise");
    name.as_str().unwrap_or_default().into()
}

/// The schema's type for the names of this kind.
fn type_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Person => "Person",
        Kind::Agent => "Agent",
        Kind::Harness => "Harness",
        Kind::Session => "Session",
        Kind::Workload => "Workload",
        Kind::Job => "Job",
        Kind::Repository => "Repository",
        Kind::Organisation => "Organisation",
        Kind::Device => "Device",
        Kind::SubAgent => "SubAgent",
    }
}
