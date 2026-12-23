//! One line of the audit log, as the server keeps it.

use crate::{Reason, Scope};
use crag_crypto::PublicKey;
use crag_principal::PrincipalChain;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::net::IpAddr;
use std::num::NonZeroU32;

/// Something that happened, or was refused, on a server.
///
/// The server stores it as the JSON that serde makes of it, and [`page`] turns
/// it into OCSF when it is read. So a better mapping also applies to what was
/// recorded before.
///
/// What a later version wrote is read as far as it can be: what is new to this
/// one is `None` here, or an `Other`. [`page`] takes what was stored, and so
/// passes that on as well.
///
/// [`page`]: crate::page()
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub at: u64,
    /// The name of the core it was in. `None` for a sign-in to no core in
    /// particular, and for what was done to a whole account.
    #[serde(default, deserialize_with = "if_known")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    pub by: Actor,
    /// The address the request came from. `None` when the server does not
    /// record addresses, or sees only its proxy's.
    #[serde(default, deserialize_with = "if_known")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<IpAddr>,
    pub what: Action,
    /// The rules that allowed it or forbade it, by their ids: what a `Grant` of
    /// crag-principal and its `Error::Denied` name. Empty when none was asked.
    #[serde(default, deserialize_with = "list_if_known")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub policies: Vec<String>,
    /// Why it was not done. `None` when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refused>,
}

/// A field in a form that this version does not know is `None`, and no error.
fn if_known<'de, T: DeserializeOwned, D: Deserializer<'de>>(
    from: D,
) -> Result<Option<T>, D::Error> {
    let stored = Value::deserialize(from)?;
    Ok(serde_json::from_value(stored).ok())
}

fn list_if_known<'de, T: DeserializeOwned, D: Deserializer<'de>>(
    from: D,
) -> Result<Vec<T>, D::Error> {
    Ok(if_known(from)?.unwrap_or_default())
}

/// Who did it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    /// A member of the core who came with a token of this server, by the label
    /// it has there.
    Member {
        label: String,
        /// What stays the same when the label does not.
        #[serde(skip_serializing_if = "Option::is_none")]
        key: Option<PublicKey>,
        /// The account behind it, where an account service said whose it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        /// What people call that account. The feed names them by it, with the computer
        /// beside it. A server that has to forget names puts it in when the event is read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        login: Option<String>,
    },
    /// Whoever signed in with a proof. In the feed an enrolled device has the
    /// same `uid` as the member with its key, and a sub-agent that of whoever
    /// started it.
    Granted {
        /// What the core's owner calls it, if anything: the chain of an enrolled
        /// device has its key and no name.
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// The chain of the grant they came with.
        chain: PrincipalChain,
    },
    /// Whoever has the server's admin token.
    Admin,
    /// A program, by its name: this server when it acts by itself, a witness.
    Service(String),
    /// Nobody this server knows.
    Unknown,
    /// What this version does not know, as it was stored.
    #[serde(untagged)]
    Other(Value),
}

/// Why something was not done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refused {
    /// Legal holds keep it, and which: see [`Refused::held`].
    Held(String),
    /// In words. A core's owner reads them too.
    #[serde(untagged)]
    Because(String),
    /// What this version does not know, as it was stored.
    #[serde(untagged)]
    Other(Value),
}

impl Refused {
    /// For what [`Policy::holding`] gives. A core's owner reads that a hold is
    /// in the way, and only the admin which one and why.
    ///
    /// [`Policy::holding`]: crate::Policy::holding
    pub fn held(holds: &[Reason<'_>]) -> Refused {
        let holds: Vec<String> = holds.iter().map(Reason::to_string).collect();
        Refused::Held(holds.join("; "))
    }
}

/// What was done or asked for. The serde name of each is the event's code.
/// Where crag.sh has the same event in its own feed, it has the same code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Action {
    /// With what: `token`, `grant`, `invite`, `key`, `oidc`, `account`.
    #[serde(rename = "sign_in")]
    SignIn { with: String },
    #[serde(rename = "core.create")]
    CoreCreate {
        /// The account whose grant allowed it, if it took one.
        #[serde(skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    #[serde(rename = "core.delete")]
    CoreDelete,
    #[serde(rename = "core.member.add")]
    MemberAdd {
        member: String,
        /// The member can read the core and do nothing else.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        reads: bool,
    },
    /// Whoever takes the open invite with this label owns the core too.
    #[serde(rename = "core.member.owner")]
    MemberOwner { member: String },
    #[serde(rename = "core.member.remove")]
    MemberRemove {
        member: String,
        /// When it was nobody in the core who did it: they left the company, say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// A member told the server a key that it signs with from now on.
    #[serde(rename = "core.writer.add")]
    WriterAdd { key: PublicKey },
    /// The core has a new key, with this number.
    #[serde(rename = "core.key.change")]
    KeyChange { epoch: u64 },
    #[serde(rename = "core.push")]
    Push { entries: u64, bytes: u64 },
    #[serde(rename = "core.pull")]
    Pull { entries: u64 },
    /// Entries were destroyed, by a member or because their time was over.
    #[serde(rename = "core.entries.delete")]
    EntriesDelete { entries: u64 },
    /// The core's owner sent the words of entries again that were deleted here.
    #[serde(rename = "core.entries.restore")]
    EntriesRestore { entries: u64, bytes: u64 },
    /// `crag check` judged a change to a repository by what the core says.
    #[serde(rename = "core.check")]
    Check {
        repository: String,
        commit: String,
        conclusion: String,
    },
    /// The core left the server whole, as it was at a time or as it is.
    #[serde(rename = "core.export")]
    Export {
        entries: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        as_of: Option<u64>,
    },
    /// A witness signed the log's checkpoint, of this size and root hash.
    #[serde(rename = "core.cosign")]
    Cosign { size: u64, root: String },
    #[serde(rename = "core.hold.place")]
    HoldPlace { on: Scope, reason: String },
    #[serde(rename = "core.hold.release")]
    HoldRelease { on: Scope, reason: String },
    /// `None` when entries are kept for ever from now on.
    #[serde(rename = "core.retention.set")]
    RetentionSet { keep_days: Option<NonZeroU32> },
    /// A company named the key that locks its entries, or another one.
    #[serde(rename = "company_key.set")]
    CompanyKeySet {
        /// Whose cores it is for, as the server knows them.
        whose: String,
        provider: String,
        key_id: String,
        version: u32,
    },
    /// The entries of a company are under no key of its own any more.
    #[serde(rename = "company_key.remove")]
    CompanyKeyRemove { whose: String },
    /// Everything an account had here is gone.
    #[serde(rename = "account.delete")]
    AccountDelete { account: String, cores: u64 },
    /// Somebody left an organization: what they could do in its cores has ended.
    #[serde(rename = "account.revoke")]
    AccountRevoke {
        account: String,
        org: String,
        members: u64,
    },
    /// A call that has no kind of its own here, by its path. Only a refused one is
    /// ever recorded as this.
    #[serde(rename = "call")]
    Call { path: String },
    /// What this version does not know, as it was stored: a later version
    /// wrote it. It stays in the feed, so that no event is left out of it.
    #[serde(untagged)]
    Other(Map<String, Value>),
}

impl Event {
    /// A row of the `events` table as crag serve 1.0.8 writes it, with its
    /// time in milliseconds.
    pub fn from_v1(core: &str, at: u64, actor: &str, action: &str, detail: Option<&str>) -> Event {
        let number = detail.and_then(|d| d.parse().ok());
        let what = match (action, detail, number) {
            ("created", account, _) => Action::CoreCreate {
                account: account.map(Into::into),
            },
            ("deleted the core", ..) => Action::CoreDelete,
            ("invited", Some(member), _) => Action::MemberAdd {
                reads: false,
                member: member.into(),
            },
            ("removed", Some(member), _) => Action::MemberRemove {
                member: member.into(),
                why: None,
            },
            ("key changed", _, Some(epoch)) => Action::KeyChange { epoch },
            ("deleted entries", _, Some(entries)) => Action::EntriesDelete { entries },
            _ => Action::Other(Map::from_iter([
                ("kind".into(), action.into()),
                ("detail".into(), detail.into()),
            ])),
        };
        // That is what it writes when the admin deletes an account. An owner
        // whose label is the same cannot be told from it.
        let by = if what == Action::CoreDelete && actor == "account deleted" {
            Actor::Admin
        } else {
            Actor::Member {
                label: actor.into(),
                key: None,
                account: None,
                login: None,
            }
        };
        Event {
            at,
            core: Some(core.into()),
            by,
            from: None,
            what,
            policies: Vec::new(),
            refused: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn member(label: &str) -> Actor {
        Actor::Member {
            label: label.into(),
            key: None,
            account: None,
            login: None,
        }
    }

    #[test]
    fn what_is_stored_has_one_form() {
        let key = format!("ed25519:{}", "4f".repeat(32));
        let event = Event {
            at: 1_797_926_400_123,
            core: Some("acme/notes".into()),
            by: Actor::Member {
                label: "emily".into(),
                key: Some(key.parse().unwrap()),
                account: Some("acct-1".into()),
                login: None,
            },
            from: Some("203.0.113.9".parse().unwrap()),
            what: Action::HoldPlace {
                on: Scope::Subject("payroll".into()),
                reason: "matter 7".into(),
            },
            policies: vec!["crag-owner".into()],
            refused: Some(Refused::Because("only the core's owner".into())),
        };
        let stored = r#"{"at":1797926400123,"core":"acme/notes","by":{"member":{"label":"emily","key":"KEY","account":"acct-1"}},"from":"203.0.113.9","what":{"kind":"core.hold.place","on":{"type":"subject","name":"payroll"},"reason":"matter 7"},"policies":["crag-owner"],"refused":"only the core's owner"}"#;
        let stored = &stored.replace("KEY", &key);
        assert_eq!(&serde_json::to_string(&event).unwrap(), stored);
        assert_eq!(serde_json::from_str::<Event>(stored).unwrap(), event);

        let short = r#"{"at":5,"by":"admin","what":{"kind":"core.delete"}}"#;
        let event: Event = serde_json::from_str(short).unwrap();
        assert_eq!(
            (&event.by, &event.what),
            (&Actor::Admin, &Action::CoreDelete)
        );
        assert_eq!(
            (&event.core, &event.from, &event.refused),
            (&None, &None, &None)
        );
        assert_eq!(serde_json::to_string(&event).unwrap(), short);
    }

    #[test]
    fn a_refusal_for_a_hold_is_told_from_the_others() {
        let hold = |matter| crate::Hold::new(Scope::Core, matter, "sarah", 5).unwrap();
        let holds = [hold("matter 7"), hold("matter 8")];
        let held = Refused::held(&[Reason::Held(&holds[0]), Reason::Held(&holds[1])]);
        let because = Refused::Because("not the owner".into());
        let other = Refused::Other(json!({"policy": 7}));
        for (refused, stored) in [
            (
                held,
                r#"{"held":"legal hold by sarah: matter 7; legal hold by sarah: matter 8"}"#,
            ),
            (because, r#""not the owner""#),
            (other, r#"{"policy":7}"#),
        ] {
            assert_eq!(serde_json::to_string(&refused).unwrap(), stored);
            assert_eq!(serde_json::from_str::<Refused>(stored).unwrap(), refused);
        }
    }

    #[test]
    fn an_event_of_a_later_version_is_kept_as_it_was() {
        for what in [
            json!({"kind": "core.rename", "to": "acme/memos"}),
            // A kind it knows, in a form it does not.
            json!({"kind": "core.push", "parts": 3}),
        ] {
            let stored = json!({"at": 5, "by": "unknown", "what": what.clone()});
            let event: Event = serde_json::from_value(stored.clone()).unwrap();
            assert_eq!(event.what, Action::Other(what.as_object().unwrap().clone()));
            assert_eq!(serde_json::to_value(&event).unwrap(), stored);
        }
    }

    #[test]
    fn the_rows_of_today_are_read() {
        let read = |actor, action, detail| {
            let event = Event::from_v1("acme/notes", 5, actor, action, detail);
            assert_eq!((event.at, event.core.as_deref()), (5, Some("acme/notes")));
            (event.by, event.what)
        };
        let laptop = member("laptop");
        let desktop = || "desktop".to_string();
        let account = Some("acct-1".to_string());
        for (action, detail, what) in [
            ("created", None, Action::CoreCreate { account: None }),
            ("created", Some("acct-1"), Action::CoreCreate { account }),
            (
                "invited",
                Some("desktop"),
                Action::MemberAdd {
                    member: desktop(),
                    reads: false,
                },
            ),
            (
                "removed",
                Some("desktop"),
                Action::MemberRemove {
                    member: desktop(),
                    why: None,
                },
            ),
            ("key changed", Some("3"), Action::KeyChange { epoch: 3 }),
            (
                "deleted entries",
                Some("12"),
                Action::EntriesDelete { entries: 12 },
            ),
            ("deleted the core", None, Action::CoreDelete),
        ] {
            assert_eq!(read("laptop", action, detail), (laptop.clone(), what));
        }
        let gone = read("account deleted", "deleted the core", None);
        assert_eq!(gone, (Actor::Admin, Action::CoreDelete));

        let odd = json!({"kind": "key changed", "detail": "three"});
        let odd = Action::Other(odd.as_object().unwrap().clone());
        assert_eq!(read("laptop", "key changed", Some("three")).1, odd);
    }
}
