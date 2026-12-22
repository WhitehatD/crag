//! What the rules allow, to whom, and which rules are refused.

mod common;

use common::{at, NOW};
use crag_principal::server::{Core, Decision, Error, Policies};
use crag_principal::{evidence_digest, Action, ChainLink, Kind, Method, PrincipalChain, Vouch};
use Action::{Admin, Append, Check, Export, Read};

const ALL: [Action; 5] = [Read, Append, Admin, Check, Export];

fn vouched(kind: Kind, subject: &str, attributes: &[(&str, &str)]) -> ChainLink {
    vouched_by(Method::Oidc, kind, subject, attributes)
}

fn vouched_by(method: Method, kind: Kind, subject: &str, attributes: &[(&str, &str)]) -> ChainLink {
    let mut link = ChainLink::self_asserted(kind, subject);
    link.vouch = Vouch::Issuer {
        iss: "https://issuer.example".into(),
        method,
        evidence_digest: evidence_digest(b"a token"),
    };
    let attributes = attributes.iter();
    link.attributes = attributes
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
    link
}

fn claimed(kind: Kind, subject: &str) -> ChainLink {
    ChainLink::self_asserted(kind, subject)
}

fn chain(links: &[ChainLink]) -> PrincipalChain {
    PrincipalChain::new(links.to_vec()).unwrap()
}

fn job(git_ref: &str) -> Vec<ChainLink> {
    vec![
        vouched(Kind::Organisation, "octo-org", &[("id", "123456")]),
        vouched(Kind::Repository, "octo-org/app", &[]),
        vouched(Kind::Job, "42", &[("ref", git_ref)]),
    ]
}

fn device(role: &str) -> Vec<ChainLink> {
    let enrolled = |kind, subject, attributes: &[(&str, &str)]| {
        vouched_by(Method::EnrolledKey, kind, subject, attributes)
    };
    vec![
        enrolled(Kind::Organisation, "acme", &[]),
        enrolled(
            Kind::Device,
            "ed25519:AAAA",
            &[("core", "9f2c41d7"), ("role", role)],
        ),
        claimed(Kind::Agent, "main"),
    ]
}

fn core(personal: bool) -> Core {
    Core {
        id: "9f2c41d7".into(),
        name: "acme/notes".into(),
        organisation: "acme".into(),
        personal,
    }
}

fn evaluate(own: &str, links: &[ChainLink], action: Action) -> Result<Decision, Error> {
    let policies = Policies::from_cedar(own).unwrap();
    policies.evaluate(&chain(links), action, &core(false), at(NOW))
}

/// What a chain may do in a team's core.
fn allowed(own: &str, links: &[ChainLink]) -> Vec<Action> {
    let may = |action: &Action| evaluate(own, links, *action).unwrap().allowed;
    ALL.into_iter().filter(may).collect()
}

#[test]
fn the_first_rules_say_who_may_do_what() {
    let policies = Policies::from_cedar("").unwrap();
    let nobody_vouches = vec![claimed(Kind::Person, "alice"), claimed(Kind::Agent, "main")];
    let sub_agent = vouched(Kind::SubAgent, "reviewer", &[]);
    let with = |links: Vec<ChainLink>, link: &ChainLink| [links, vec![link.clone()]].concat();
    let reads = [Read, Check, Export];
    let writes = [Read, Append, Check, Export];
    for (who, links, in_a_team, in_a_personal) in [
        ("nobody", nobody_vouches, &[][..], &writes[..]),
        ("a job", job("refs/heads/main"), &writes, &writes),
        ("a reader", device("reader"), &reads, &writes),
        ("a writer", device("writer"), &writes, &writes),
        ("an owner", device("owner"), &ALL, &ALL),
        ("another role", device("Owner"), &reads, &writes),
        // Its issuer chose the role, and no administrator of this server.
        (
            "an issuer's device",
            vec![vouched(Kind::Device, "laptop-7", &[("role", "owner")])],
            &writes,
            &writes,
        ),
        (
            "an admin's sub-agent",
            with(device("owner"), &sub_agent),
            &writes,
            &writes,
        ),
        (
            "a reader's sub-agent",
            with(device("reader"), &sub_agent),
            &reads,
            &writes,
        ),
    ] {
        for (personal, expected) in [(false, in_a_team), (true, in_a_personal)] {
            for action in ALL {
                let decision = policies
                    .evaluate(&chain(&links), action, &core(personal), at(NOW))
                    .unwrap();
                let expected = expected.contains(&action);
                assert_eq!(decision.allowed, expected, "{who}: {action}, {personal}");
                assert_eq!(decision.policies.is_empty(), !expected, "{decision:?}");
            }
        }
    }
}

#[test]
fn a_decision_names_the_policies_that_made_it() {
    let own = r#"
        @id("everyone-reads") permit (principal, action == Crag::Action::"read", resource);
        @id("no-exports") forbid (principal, action == Crag::Action::"export", resource);
    "#;
    let decide = |action| evaluate(own, &job("refs/heads/main"), action).unwrap();
    let expected = |allowed, policies: &[&str]| Decision {
        allowed,
        policies: policies.iter().map(ToString::to_string).collect(),
    };
    assert_eq!(
        decide(Read),
        expected(true, &["crag-read", "everyone-reads"])
    );
    assert_eq!(decide(Append), expected(true, &["crag-append"]));
    assert_eq!(decide(Export), expected(false, &["no-exports"]));
    assert_eq!(decide(Admin), expected(false, &[]));
}

#[test]
fn the_rules_in_the_readme_do_what_it_says() {
    let readme = include_str!("../README.md");
    let (_, own) = readme.split_once("```cedar").unwrap();
    let (own, _) = own.split_once("```").unwrap();
    let appends = |links: &[ChainLink]| allowed(own, links).contains(&Append);
    assert!(appends(&job("refs/heads/main")));
    assert!(!appends(&job("refs/pull/7/merge")));
    let alice = |link: ChainLink| allowed(own, &[link]);
    assert_eq!(alice(vouched(Kind::Person, "alice@acme.example", &[])), ALL);
    assert_eq!(alice(claimed(Kind::Person, "alice@acme.example")), []);
    let agent = chain(&[claimed(Kind::Agent, "main")]);
    let mut scratch = core(false);
    for (name, open) in [("acme/scratch", true), ("acme/notes", false)] {
        scratch.name = name.into();
        let policies = Policies::from_cedar(own).unwrap();
        let decision = policies.evaluate(&agent, Append, &scratch, at(NOW));
        assert_eq!(decision.unwrap().allowed, open, "{name}");
    }
}

#[test]
fn a_rule_can_ask_for_a_repository_and_a_branch() {
    let own = r#"
        @id("jobs-append-from-main")
        forbid (principal, action == Crag::Action::"append", resource)
        when { principal has vouched.job }
        unless {
          principal in Crag::Repository::"octo-org/app" &&
          principal.vouched.job.hasTag("ref") &&
          principal.vouched.job.getTag("ref") == "refs/heads/main"
        };
    "#;
    let appends = |links: &[ChainLink]| allowed(own, links).contains(&Append);
    assert!(appends(&job("refs/heads/main")));
    assert!(!appends(&job("refs/pull/7/merge")));
    let mut other = job("refs/heads/main");
    other[1].subject = "octo-org/other".into();
    assert!(!appends(&other));
    let mut without = job("");
    without[2].attributes.clear();
    assert!(!appends(&without));
    assert!(appends(&device("writer")));
}

/// Whoever writes a link that nobody vouches for writes what they like.
#[test]
fn a_name_that_is_only_claimed_opens_nothing() {
    let own = r#"
        @id("alice") permit (principal in Crag::Person::"alice", action, resource);
        @id("alice-too") permit (principal, action, resource)
        when { principal has vouched.person && principal.vouched.person.subject == "alice" };
    "#;
    assert_eq!(allowed(own, &[claimed(Kind::Person, "alice")]), []);
    assert_eq!(allowed(own, &[vouched(Kind::Person, "alice", &[])]), ALL);
    let by_mallory = [
        vouched(Kind::Person, "mallory", &[]),
        claimed(Kind::Person, "alice"),
    ];
    assert!(!allowed(own, &by_mallory).contains(&Admin));

    // A rule can still speak of it, to keep something out.
    let own = r#"
        @id("no-experiments") forbid (principal, action, resource)
        when { principal has claimed.harness && principal.claimed.harness.subject == "beta" };
    "#;
    let mut links = device("owner");
    assert_eq!(allowed(own, &links), ALL);
    links.insert(2, claimed(Kind::Harness, "beta"));
    assert_eq!(allowed(own, &links), []);

    // And let in what the first rules keep out.
    let own = r#"
        @id("anyone") permit (principal, action == Crag::Action::"append", resource)
        when { resource.organisation == "acme" };
    "#;
    assert_eq!(allowed(own, &[claimed(Kind::Agent, "main")]), [Append]);
}

/// Otherwise a sub-agent would escape a rule by starting one of its own.
#[test]
fn a_rule_about_an_agent_holds_for_those_it_starts() {
    let own = r#"
        @id("crawler-reads")
        forbid (principal in Crag::SubAgent::"crawler", action, resource)
        unless { action in Crag::Action::"read_only" };
    "#;
    let mut links = device("owner");
    links.push(vouched(Kind::SubAgent, "crawler", &[]));
    let reads = [Read, Check, Export];
    assert_eq!(allowed(own, &links), reads);
    links.push(vouched(Kind::SubAgent, "helper", &[]));
    assert_eq!(allowed(own, &links), reads);
    // One with the same name is one more.
    links.push(vouched(Kind::SubAgent, "crawler", &[]));
    assert_eq!(allowed(own, &links), reads);
}

#[test]
fn of_two_links_of_a_kind_the_nearer_is_the_attribute_and_both_are_names() {
    let links = [
        vouched(Kind::Organisation, "octo-org", &[]),
        vouched(Kind::Organisation, "123456789012", &[]),
    ];
    for (name, is_name, is_attribute) in [
        ("octo-org", true, false),
        ("123456789012", true, true),
        ("acme", false, false),
    ] {
        let by_name = format!(
            r#"@id("a") permit (principal in Crag::Organisation::"{name}", action, resource);"#
        );
        assert_eq!(
            allowed(&by_name, &links).contains(&Admin),
            is_name,
            "{name}"
        );
        let by_attribute = format!(
            r#"@id("a") permit (principal, action, resource) when {{
                 principal has vouched.organisation &&
                 principal.vouched.organisation.subject == "{name}" }};"#
        );
        let admin = allowed(&by_attribute, &links).contains(&Admin);
        assert_eq!(admin, is_attribute, "{name}");
    }
}

#[test]
fn a_rule_can_ask_who_vouches_how_and_when() {
    let check = |condition: &str| {
        let own = format!(
            r#"@id("a") permit (principal, action, resource)
               when {{ principal has vouched.person && {condition} }};"#
        );
        allowed(&own, &[vouched(Kind::Person, "alice", &[])]).contains(&Admin)
    };
    let person = "principal.vouched.person";
    for (condition, expected) in [
        ("issuer == \"https://issuer.example\"", true),
        ("issuer == \"https://other.example\"", false),
        ("method == \"oidc\"", true),
        ("method == \"x509_svid\"", false),
    ] {
        let (field, _) = condition.split_once(' ').unwrap();
        let condition = format!("{person} has {field} && {person}.{condition}");
        assert_eq!(check(&condition), expected, "{condition}");
    }
    // NOW is 2027-01-15T08:00:00Z.
    assert!(check(r#"context.now < datetime("2027-01-15T08:00:01Z")"#));
    assert!(!check(r#"context.now < datetime("2027-01-15T08:00:00Z")"#));
}

/// The kinds, their names and any text a chain can hold fit the schema.
#[test]
fn every_kind_and_any_text_can_be_asked_about() {
    let kinds = [
        (Kind::Person, "Person", "person"),
        (Kind::Agent, "Agent", "agent"),
        (Kind::Harness, "Harness", "harness"),
        (Kind::Session, "Session", "session"),
        (Kind::Workload, "Workload", "workload"),
        (Kind::Job, "Job", "job"),
        (Kind::Repository, "Repository", "repository"),
        (Kind::Organisation, "Organisation", "organisation"),
        (Kind::Device, "Device", "device"),
        (Kind::SubAgent, "SubAgent", "sub_agent"),
    ];
    let odd = [("__entity", "\"]\\"), ("", "a b"), ("__extn", "")];
    for (kind, name, field) in kinds {
        let own = format!(
            r#"@id("a") permit (principal in Crag::{name}::"q\"\\x", action, resource)
               when {{ principal has claimed.{field} && principal has vouched.{field} }};"#
        );
        let links = [vouched(kind, "q\"\\x", &odd), claimed(kind, "__entity")];
        let admin = evaluate(&own, &links, Admin).unwrap();
        assert!(admin.allowed, "{name}");
    }
}

#[test]
fn rules_that_would_not_do_what_they_seem_to_are_refused() {
    let why = |own: &str| match Policies::from_cedar(own) {
        Err(Error::Policy(why)) => why,
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("{own}"),
    };
    assert!(why("permit (principal, action, resource);").contains("no @id"));
    assert!(why(r#"@id("") permit (principal, action, resource);"#).contains("no @id"));
    let twice = r#"@id("a") permit (principal, action, resource);
                   @id("a") forbid (principal, action, resource);"#;
    assert!(why(twice).contains("a"));
    // Nor can one take the place of a first one.
    why(r#"@id("crag-read") forbid (principal, action, resource);"#);
    let template = r#"@id("a") permit (principal in ?principal, action, resource);"#;
    assert!(why(template).contains("template"));
    why("permit");
    for condition in [
        // Misspelt.
        "principal has vouched.ci_jbo",
        "principal.vouched.job.subject == \"42\"",
        "principal has vouched.job && principal.vouched.job.ref == \"main\"",
        "principal has vouched.device && principal.vouched.device.getTag(\"role\") == \"owner\"",
        "resource.personal == \"yes\"",
        "context.ip.isLoopback()",
    ] {
        why(&format!(
            r#"@id("a") forbid (principal, action, resource) when {{ {condition} }};"#
        ));
    }
    why(r#"@id("a") forbid (principal, action == Crag::Action::"write", resource);"#);
    why(r#"@id("a") forbid (principal in Crag::Robot::"a", action, resource);"#);
    why(r#"@id("a") forbid (principal == User::"alice", action, resource);"#);
}

/// Cedar goes on without a policy that fails. That could be the one that
/// forbids it.
#[test]
fn a_rule_that_fails_allows_nothing() {
    let own = r#"
        @id("overflow") forbid (principal, action, resource)
        when { context.now.offset(duration("9223372036854775807ms")) > context.now };
    "#;
    let result = evaluate(own, &job("refs/heads/main"), Read);
    let Err(Error::Policy(why)) = result else {
        panic!("{result:?}")
    };
    assert!(why.contains("overflow"), "{why}");
}
