//! Events in the Open Cybersecurity Schema Framework.
//!
//! The numbers and names are those of <https://schema.ocsf.io/1.5.0>, where
//! each class has its page under `classes/`. `tests/schema.rs` checks every
//! kind of event against the definitions of 1.5.0 and of 1.10.0.

use crate::{Action, Actor, Event, Reader, Refused};
use crag_principal::{Kind, Method, PrincipalChain, Vouch};
use serde_json::{json, Map, Value};

/// The version crag.sh's own feed has, so one collector reads both the same.
/// Later 1.x versions add to it and deprecate, and take nothing away.
const VERSION: &str = "1.5.0";
/// The product, and the service that is signed in to.
const PRODUCT: &str = "crag serve";

/// Deprecated since 1.9.0 for User Management, which 1.5.0 does not have.
const ACCOUNT_CHANGE: (u32, &str) = (3001, "Account Change");
const AUTHENTICATION: (u32, &str) = (3002, "Authentication");
const ENTITY_MANAGEMENT: (u32, &str) = (3004, "Entity Management");
const API_ACTIVITY: (u32, &str) = (6003, "API Activity");

/// An activity of a class. 1 to 4 mean the same in the two classes that use
/// these; every class has 99 for what it has no number for.
type Activity = (u32, &'static str);
const CREATE: Activity = (1, "Create");
const READ: Activity = (2, "Read");
const UPDATE: Activity = (3, "Update");
const DELETE: Activity = (4, "Delete");
const OTHER: u32 = 99;

/// The class of an event, its activity, and the attributes only that class has.
type Mapped = ((u32, &'static str), Activity, Value);

impl Event {
    /// The event as OCSF. `id` is its row's, and `unknown` is what the row has
    /// and `self` has not.
    pub(crate) fn to_ocsf(&self, id: i64, reader: Reader, unknown: Option<Value>) -> Value {
        let mut details = match serde_json::to_value(&self.what) {
            Ok(Value::Object(details)) => details,
            _ => Map::new(),
        };
        let kind = match details.remove("kind") {
            Some(Value::String(kind)) => kind,
            _ => "unknown".into(),
        };
        let all = reader == Reader::Admin;
        // What a hold is on and why is confidential, and what this version does
        // not know may be.
        let confidential = matches!(
            self.what,
            Action::HoldPlace { .. } | Action::HoldRelease { .. } | Action::Other(_)
        );
        let (told, why) = match &self.refused {
            None => (true, None),
            Some(Refused::Because(why)) if all || !confidential => (true, Some(why.clone())),
            Some(Refused::Held(which)) if all => (true, Some(which.clone())),
            Some(Refused::Other(stored)) if all => (true, Some(stored.to_string())),
            Some(Refused::Held(_)) => (false, Some("a legal hold is in the way".into())),
            Some(_) => (
                false,
                Some("only the admin of this server reads why".into()),
            ),
        };
        if confidential && !all {
            details.clear();
        }
        if !all && (confidential || unknown.is_some() || !told) {
            details.insert("withheld".into(), true.into());
        } else if let Some(unknown) = unknown {
            details.insert("unknown".into(), unknown);
        }
        if let Actor::Granted { chain, .. } = &self.by {
            details.insert("chain".into(), json!(chain));
        }
        if !self.policies.is_empty() {
            details.insert("policies".into(), json!(self.policies));
        }
        if let Actor::Member { account, login, .. } = &self.by {
            let said = [("actor_account", account), ("actor_login", login)];
            for (name, said) in said {
                if let Some(said) = said {
                    details.insert(name.into(), said.as_str().into());
                }
            }
        }
        let core = self.core.as_deref().unwrap_or("unknown");
        if let Some(core) = &self.core {
            details.insert("core".into(), core.as_str().into());
        }

        let ((class, class_name), (activity, activity_name), own) = self.mapped(core, &kind);
        let refused = self.refused.is_some();
        let mut event = json!({
            "class_uid": class,
            "class_name": class_name,
            "category_uid": class / 1000,
            "category_name": match class / 1000 {
                3 => "Identity & Access Management",
                _ => "Application Activity",
            },
            "activity_id": activity,
            "activity_name": if activity == OTHER { &kind } else { activity_name },
            "type_uid": class * 100 + activity,
            "severity_id": if refused { 2 } else { 1 },
            "severity": if refused { "Low" } else { "Informational" },
            "status_id": if refused { 2 } else { 1 },
            "status": if refused { "Failure" } else { "Success" },
            "time": self.at,
            "metadata": {
                "version": VERSION,
                // The id alone is given again after a backup was restored.
                "uid": format!("{id}-{}", self.at),
                "event_code": kind,
                "product": {
                    "name": PRODUCT,
                    "vendor_name": "crag",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            },
            "actor": { "user": self.by.to_ocsf() },
        });
        if let Some(why) = why {
            event["status_detail"] = why.into();
        }
        if let Some(address) = self.from {
            event["src_endpoint"] = json!({ "ip": address.to_canonical() });
        } else if let Actor::Member { label, key, .. } = &self.by {
            // Each member is one computer, and its label says which. crag.sh gives a
            // linked one the same way.
            let mut machine = json!({ "name": label, "type_id": OTHER, "type": "crag machine" });
            if let Some(key) = key {
                machine["uid"] = json!(key);
            }
            event["src_endpoint"] = machine;
        } else if let Actor::Granted {
            label: Some(label), ..
        } = &self.by
        {
            let machine = json!({ "name": label, "type_id": OTHER, "type": "crag machine" });
            event["src_endpoint"] = machine;
        } else if class == API_ACTIVITY.0 {
            // This class requires one.
            event["src_endpoint"] = json!({ "name": "not recorded" });
        }
        if let Value::Object(own) = own {
            for (name, value) in own {
                event[name] = value;
            }
        }
        event["unmapped"] = details.into();
        event
    }

    fn mapped(&self, core: &str, kind: &str) -> Mapped {
        let entity = |activity, entity| {
            let own = json!({ "entity": entity });
            (ENTITY_MANAGEMENT, activity, own)
        };
        let member = |activity, member: &str| {
            let uid = format!("{core}#{member}");
            let member = json!({
                "type_id": OTHER, "type": "Core member", "uid": uid, "name": member,
            });
            entity(activity, member)
        };
        let policy = |activity, name: &str| {
            let policy = json!({ "type_id": 5, "type": "Policy", "uid": core, "name": name });
            entity(activity, policy)
        };
        let call = |activity, more: Option<Value>| {
            let core = self.core.as_ref();
            let core = core.map(|core| json!({ "type": "Core", "uid": core, "name": core }));
            let mut own = json!({ "api": { "operation": kind } });
            let resources: Vec<Value> = core.into_iter().chain(more).collect();
            if !resources.is_empty() {
                own["resources"] = resources.into();
            }
            (API_ACTIVITY, activity, own)
        };

        match &self.what {
            Action::SignIn { with } => {
                let own = json!({
                    "user": self.by.to_ocsf(),
                    "service": { "name": PRODUCT },
                    "auth_protocol_id": OTHER,
                    "auth_protocol": with,
                });
                (AUTHENTICATION, (1, "Logon"), own)
            }
            Action::AccountDelete { account, .. } | Action::AccountRevoke { account, .. } => {
                let activity = match self.what {
                    Action::AccountDelete { .. } => (6, "Delete"),
                    _ => (5, "Disable"),
                };
                let own = json!({ "user": { "type_id": 1, "type": "User", "uid": account } });
                (ACCOUNT_CHANGE, activity, own)
            }
            Action::CompanyKeySet {
                whose,
                provider,
                key_id,
                version,
            } => {
                let key = json!({
                    "type_id": OTHER, "type": "Company key", "uid": key_id,
                    "name": format!("{provider} for {whose}"), "version": version.to_string(),
                });
                entity(UPDATE, key)
            }
            Action::CompanyKeyRemove { whose } => {
                let key = json!({ "type_id": OTHER, "type": "Company key", "uid": whose });
                entity(DELETE, key)
            }

            Action::CoreCreate { .. } | Action::CoreDelete => {
                let activity = match self.what {
                    Action::CoreDelete => DELETE,
                    _ => CREATE,
                };
                let core = json!({ "type_id": OTHER, "type": "Core", "uid": core, "name": core });
                entity(activity, core)
            }
            Action::MemberAdd { member: label, .. } => member(CREATE, label),
            Action::MemberOwner { member: label } => member(UPDATE, label),
            Action::MemberRemove { member: label, .. } => member(DELETE, label),
            Action::WriterAdd { key } => {
                let key = json!({ "type_id": OTHER, "type": "Writer key", "uid": key });
                entity(CREATE, key)
            }
            Action::KeyChange { epoch } => {
                let key = json!({
                    "type_id": OTHER, "type": "Core key", "uid": core,
                    "version": epoch.to_string(),
                });
                entity(UPDATE, key)
            }
            Action::HoldPlace { .. } => policy(CREATE, "Legal hold"),
            Action::HoldRelease { .. } => policy(DELETE, "Legal hold"),
            Action::RetentionSet { .. } => policy(UPDATE, "Retention"),

            Action::Push { .. } | Action::Cosign { .. } => call(CREATE, None),
            Action::Pull { .. } | Action::Export { .. } => call(READ, None),
            Action::Check {
                repository, commit, ..
            } => {
                let repository = json!({
                    "type": "Repository", "uid": repository, "name": repository, "version": commit,
                });
                call(READ, Some(repository))
            }
            Action::EntriesDelete { .. } => call(DELETE, None),
            Action::EntriesRestore { .. } => call(UPDATE, None),
            Action::Call { .. } | Action::Other(_) => call((OTHER, "Other"), None),
        }
    }
}

impl Actor {
    /// The `user` object. It names the person where one is known, and the computer they
    /// used is the event's `src_endpoint`. Of a computer nobody knows the owner of it is what
    /// the core calls that. A program is a user too, of the type "System": the attribute that
    /// was made for programs, `app_name`, is deprecated since 1.9.0.
    fn to_ocsf(&self) -> Value {
        match self {
            Actor::Member {
                label, key, login, ..
            } => {
                let mut user = match login {
                    Some(login) => json!({ "type_id": 1, "type": "User", "name": login }),
                    None => json!({ "type_id": OTHER, "type": "Core member", "name": label }),
                };
                if let Some(key) = key {
                    user["uid"] = json!(key);
                }
                user
            }
            Actor::Granted { label, chain } => {
                let mut user = who_acted(chain);
                let person = chain.links().iter().rev().find(|link| {
                    link.kind == Kind::Person && matches!(link.vouch, Vouch::Issuer { .. })
                });
                let name = person.and_then(|person| {
                    let mut names = ["login", "name", "email"].into_iter();
                    names.find_map(|name| person.attributes.get(name))
                });
                if let Some(name) = name.or(label.as_ref()) {
                    user["name"] = name.as_str().into();
                }
                user
            }
            Actor::Admin => json!({ "type_id": 2, "type": "Admin", "name": "admin" }),
            Actor::Service(name) => json!({ "type_id": 3, "type": "System", "name": name }),
            Actor::Unknown => json!({ "type_id": 0, "type": "Unknown", "name": "unknown" }),
            Actor::Other(stored) => {
                // `"auditor"`, or `{"workload": {...}}`: serde puts the kind first.
                let kind = stored.as_str().or_else(|| {
                    let mut kinds = stored.as_object()?.keys();
                    kinds.next().map(String::as_str)
                });
                let kind = kind.unwrap_or("unknown to this version");
                let name = match stored.as_str() {
                    Some(name) => name.into(),
                    None => stored.to_string(),
                };
                json!({ "type_id": OTHER, "type": kind, "name": name })
            }
        }
    }
}

/// Whoever acted, of all that a chain has: the last one that somebody vouches
/// for by name. What comes after is the word of a program about itself or about
/// an agent it started, and that one counts as whoever started it. The whole
/// chain is in `unmapped`.
fn who_acted(chain: &PrincipalChain) -> Value {
    let links = chain.links();
    let vouched = links.iter().rev().find_map(|link| match &link.vouch {
        // An earlier actor did not act now. The name in a pass is the choice of
        // the agent that narrowed it.
        Vouch::Issuer {
            method: Method::PriorActor | Method::Biscuit,
            ..
        } => None,
        Vouch::Issuer { iss, method, .. } => Some((link, Some((iss, *method)))),
        Vouch::SelfAsserted => None,
    });
    let (link, issuer) = vouched.unwrap_or((&links[links.len() - 1], None));
    let mut user = match link.kind {
        Kind::Person => json!({ "type_id": 1, "type": "User" }),
        kind => json!({ "type_id": OTHER, "type": kind }),
    };
    user["name"] = link.subject.as_str().into();
    // A subject is unique among those of its issuer. A key is so everywhere.
    match issuer {
        Some((_, Method::EnrolledKey)) => user["uid"] = link.subject.as_str().into(),
        Some((iss, _)) => user["uid"] = format!("{iss}#{}", link.subject).into(),
        None => {}
    }
    if let Some(email) = link.attributes.get("email") {
        user["email_addr"] = email.as_str().into();
    }
    user
}
