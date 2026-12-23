//! From a proof of who someone is to what they may do in a core, for each kind
//! of proof.

mod common;

use common::spiffe::{bundle, p384_key, Signer, BUNDLE, DOMAIN, ID};
use common::store::Store;
use common::sts::{credentials, Sts, REGION, ROLE};
use common::{at, new_key, Key, Web, NOW, SERVER};
use crag_crypto::ed25519::{self, SigningKey};
use crag_crypto::KeyStore;
use crag_principal::server::{
    Core, Device, Error, Grant, Organisation, Person, Policies, Scope, Target, Verifier,
};
use crag_principal::{
    Action, AwsLogin, CertificateLogin, ChainLink, DeviceLogin, Kind, Method, Pass, PrincipalChain,
    Proof, TokenRequest, Vouch,
};
use serde_json::{json, Value};
use Action::{Admin, Append, Check, Export, Read};

const GITHUB: &str = "https://token.actions.githubusercontent.com";
const SSO: &str = "https://login.acme.example";
const CORE: &str = "9f2c41d7";

/// What the owner of the core `acme/notes` trusts, and the server it is on.
struct World {
    server: Verifier,
    trust: Organisation,
    core: Core,
    devices: Store,
    aws: Sts,
    passes: ed25519::SigningKey,
    /// Signs GitHub's tokens, the people's and the trust domain's.
    issuer: Key,
    authority: Signer,
}

fn world() -> World {
    let issuer = Key::es256("key");
    let authority = Signer::new(&rcgen::PKCS_ECDSA_P384_SHA384);
    let web = Web::of(GITHUB, &[&issuer]);
    web.publish(SSO, &[&issuer]);
    let mut bundle = bundle(&[&authority]);
    let mut key = issuer.jwk();
    key["use"] = "jwt-svid".into();
    bundle["keys"].as_array_mut().unwrap().push(key);
    web.put(BUNDLE, bundle);

    let trust = format!(
        "
        [[issuer]]
        preset = 'github-actions'
        require = {{ repository_owner_id = '123456' }}
        longest_lifetime_seconds = 7200

        [[issuer]]
        preset = 'custom'
        issuer = '{SSO}'
        kind = 'person'
        require = {{}}

        [[issuer]]
        preset = 'spiffe'
        issuer = '{DOMAIN}'
        jwks_url = '{BUNDLE}'
        require = {{ sub = '{DOMAIN}/agents/*' }}

        [[issuer]]
        preset = 'aws'
        require = {{ account = '123456789012' }}
        "
    );
    World {
        server: Verifier::new(SERVER, web),
        trust: Organisation::from_toml(&trust).unwrap(),
        core: Core {
            id: CORE.into(),
            name: "acme/notes".into(),
            organisation: "acme".into(),
            personal: false,
        },
        devices: Store::default(),
        aws: Sts::of(ROLE),
        passes: ed25519::SigningKey::generate().unwrap(),
        issuer,
        authority,
    }
}

impl World {
    fn token(&self, iss: &str, claims: Value) -> Proof {
        let mut all = json!({ "iss": iss, "aud": SERVER, "iat": NOW, "exp": NOW + 600 });
        for (name, value) in claims.as_object().unwrap() {
            all[name] = value.clone();
        }
        Proof::Token(self.issuer.token(&all))
    }

    fn job(&self, id: &str, lasts: i64) -> Proof {
        self.job_of(id, "octo-org/app", "refs/heads/main", lasts)
    }

    fn job_of(&self, id: &str, repository: &str, git_ref: &str, lasts: i64) -> Proof {
        let claims = json!({
            "jti": id,
            "repository": repository,
            "repository_owner": "octo-org",
            "repository_owner_id": "123456",
            "run_id": id,
            "ref": git_ref,
            "exp": NOW + lasts,
        });
        self.token(GITHUB, claims)
    }

    fn alice(&self) -> Proof {
        // A new one each time.
        self.token(SSO, json!({ "sub": "alice", "jti": self.challenge() }))
    }

    fn challenge(&self) -> String {
        self.server.challenge(at(NOW)).unwrap()
    }

    fn aws_role(&self) -> Proof {
        let login = AwsLogin::new(SERVER, &self.challenge(), &credentials(), REGION, at(NOW));
        Proof::Aws(login.unwrap())
    }

    fn certificate(&self) -> Proof {
        let key = p384_key();
        let certificate = self.authority.issue(&key, |_| {});
        let login = CertificateLogin::new(SERVER, &self.challenge(), &[certificate], &key);
        Proof::Certificate(login.unwrap())
    }

    /// Enrolls a device for this core.
    fn device(&self, role: &str) -> SigningKey {
        self.device_for("acme", CORE, role)
    }

    fn device_for(&self, organisation: &str, core: &str, role: &str) -> SigningKey {
        let key = new_key();
        self.devices.put_device(&Device {
            key: key.public_key(),
            name: "laptop".into(),
            scope: Scope {
                organisation: organisation.into(),
                core: core.into(),
                role: role.into(),
            },
            approved: true,
            person: None,
        });
        key
    }

    fn sign_in(&self, key: &SigningKey) -> Proof {
        Proof::Device(DeviceLogin::new(SERVER, &self.challenge(), key).unwrap())
    }

    fn exchange(&self, request: &TokenRequest, now: i64) -> Result<Grant, Error> {
        self.exchange_with(&Policies::from_cedar("").unwrap(), request, now)
    }

    fn exchange_with(
        &self,
        policies: &Policies,
        request: &TokenRequest,
        now: i64,
    ) -> Result<Grant, Error> {
        // As it goes over the wire.
        let request = serde_json::to_string(request).unwrap();
        let request = serde_json::from_str(&request).unwrap();
        let target = Target {
            core: &self.core,
            organisation: &self.trust,
            policies,
            devices: &self.devices,
            aws: &self.aws,
            passes: Some(&self.passes.verifying_key()),
        };
        self.server.exchange(&target, &request, at(now))
    }

    fn ask(&self, actions: &[Action], proof: &Proof) -> Result<Grant, Error> {
        self.exchange(&TokenRequest::new(CORE, actions, proof, None), NOW)
    }

    /// A pass for the agent on an enrolled laptop.
    fn pass(&self, actions: &[Action]) -> Pass {
        let grant = self.ask(actions, &self.sign_in(&self.device("owner")));
        let grant = grant.unwrap();
        let chain = grant.chain.clone();
        let chain = chain.with(ChainLink::self_asserted(Kind::Harness, "claude-code"));
        let chain = chain
            .unwrap()
            .with(ChainLink::self_asserted(Kind::Agent, "main"));
        grant.pass(&self.passes, chain.unwrap()).unwrap()
    }
}

/// A chain in one line: each link's subject, and how it is vouched for.
fn line(chain: &PrincipalChain) -> String {
    let link = |link: &ChainLink| match &link.vouch {
        Vouch::Issuer { method, .. } => {
            let method = serde_json::to_value(method).unwrap();
            format!("{}:{}", method.as_str().unwrap(), link.subject)
        }
        Vouch::SelfAsserted => link.subject.clone(),
    };
    let links: Vec<String> = chain.links().iter().map(link).collect();
    links.join(" > ")
}

fn refused(result: Result<Grant, Error>) -> String {
    result.unwrap_err().to_string()
}

#[test]
fn every_kind_of_proof_gets_a_grant() {
    let w = world();
    let device = w.device("writer");
    let id = device.public_key().to_string();
    let id_token = |proof: &Proof| {
        let request = TokenRequest::new(CORE, &[Read], proof, None);
        let mut request = serde_json::to_value(request).unwrap();
        let jwt = "urn:ietf:params:oauth:token-type:jwt";
        assert_eq!(request["subject_token_type"], jwt);
        request["subject_token_type"] = "urn:ietf:params:oauth:token-type:id_token".into();
        serde_json::from_value(request).unwrap()
    };
    let reads = |proof: Proof| TokenRequest::new(CORE, &[Read], &proof, None);
    let role = "arn:aws:sts::123456789012:assumed-role/my-role-name";
    let pass = w.pass(&[Read]).narrow("reviewer", &[Read], at(NOW + 60));
    for (request, ends_after, chain) in [
        (
            reads(w.job("1", 600)),
            600,
            "oidc:octo-org > oidc:octo-org/app > oidc:1".to_string(),
        ),
        (id_token(&w.alice()), 600, "oidc:alice".into()),
        (
            reads(w.token("", json!({ "sub": ID }))),
            600,
            format!("jwt_svid:{ID}"),
        ),
        (
            reads(w.aws_role()),
            3600,
            format!("aws_sts:123456789012 > aws_sts:{role}"),
        ),
        (reads(w.certificate()), 3600, format!("x509_svid:{ID}")),
        (
            reads(w.sign_in(&device)),
            3600,
            format!("enrolled_key:acme > enrolled_key:{id}"),
        ),
    ] {
        let grant = w.exchange(&request, NOW).unwrap();
        assert_eq!(line(&grant.chain), chain);
        let expected = Grant {
            organisation: "acme".into(),
            core: CORE.into(),
            rights: vec![Read],
            expires_at: at(NOW + ends_after),
            chain: grant.chain.clone(),
            policies: vec!["crag-read".into()],
        };
        assert_eq!(grant, expected);
    }

    let grant = w.ask(&[Read], &Proof::Pass(pass.unwrap())).unwrap();
    let chain = line(&grant.chain);
    assert!(chain.starts_with("enrolled_key:acme > enrolled_key:ed25519:"));
    assert!(chain.ends_with(" > claude-code > main > biscuit:reviewer"));
    assert_eq!(grant.expires_at, at(NOW + 60));
    let Vouch::Issuer { iss, method, .. } = &grant.chain.links()[4].vouch else {
        panic!("{chain}")
    };
    assert_eq!((iss.as_str(), *method), (SERVER, Method::Biscuit));
}

/// RFC 8693, section 2.1: the parameters come as a form.
#[test]
fn a_request_is_a_form_as_well_as_json() {
    let w = world();
    let request = TokenRequest::new(CORE, &[Read, Append], &w.alice(), Some(&w.aws_role()));
    let fields = serde_json::to_value(&request).unwrap();
    let fields = fields.as_object().unwrap().iter();
    let fields = fields.map(|(name, value)| (name.as_str(), value.as_str().unwrap()));
    let form = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        // Parameters that nobody here knows are ignored: RFC 6749, section 3.2.
        .append_pair("resource", "https://crag.example/")
        .finish();
    let expected = "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange\
                    &audience=9f2c41d7&scope=read+append&subject_token=";
    assert!(form.starts_with(expected), "{form}");

    let read = url::form_urlencoded::parse(form.as_bytes());
    let read: serde_json::Map<String, Value> = read
        .map(|(name, value)| (name.into_owned(), value.into_owned().into()))
        .collect();
    let read: TokenRequest = serde_json::from_value(read.into()).unwrap();
    assert_eq!(w.exchange(&read, NOW).unwrap().rights, [Read, Append]);
}

#[test]
fn a_ci_job_gets_fifteen_minutes_at_most() {
    let w = world();
    let ends = |proof: &Proof| w.ask(&[Check], proof).unwrap().expires_at;
    assert_eq!(ends(&w.job("1", 7200)), at(NOW + 900));
    assert_eq!(ends(&w.job("2", 300)), at(NOW + 300));

    // So does whoever acts for one or through one.
    let request = TokenRequest::new(CORE, &[Read], &w.job("3", 7200), Some(&w.certificate()));
    assert_eq!(w.exchange(&request, NOW).unwrap().expires_at, at(NOW + 900));
    let grant = w.ask(&[Read], &w.job("4", 7200)).unwrap();
    let pass = grant.pass(&w.passes, grant.chain.clone()).unwrap();
    let pass = pass.narrow("fixer", &[Read], at(NOW + 7200)).unwrap();
    assert_eq!(ends_in(&w, &pass, NOW + 800), at(NOW + 900));
}

fn ends_in(w: &World, pass: &Pass, now: i64) -> std::time::SystemTime {
    let request = TokenRequest::new(CORE, &[Read], &Proof::Pass(pass.clone()), None);
    w.exchange(&request, now).unwrap().expires_at
}

#[test]
fn a_check_gives_the_right_to_check_and_no_other() {
    let w = world();
    let grant = w.ask(&[Check], &w.job("1", 300)).unwrap();
    assert_eq!(grant.rights, [Check]);
    // A pass from it cannot give more than it has.
    let pass = grant.pass(&w.passes, grant.chain.clone()).unwrap();
    let pass = pass.narrow("a", &[Check, Append], at(NOW + 300)).unwrap();
    let why = refused(w.ask(&[Append], &Proof::Pass(pass.clone())));
    assert!(why.contains("does not allow append in acme/notes"), "{why}");
    assert!(w.ask(&[Check], &Proof::Pass(pass)).is_ok());
}

#[test]
fn an_actor_comes_after_whom_it_acts_for() {
    let w = world();
    let ask = |policies: &Policies, actor: &Proof| {
        let request = TokenRequest::new(CORE, &[Append], &w.alice(), Some(actor));
        w.exchange_with(policies, &request, NOW)
    };
    let first = Policies::from_cedar("").unwrap();
    let grant = ask(&first, &w.aws_role()).unwrap();
    let chain = line(&grant.chain);
    assert!(chain.starts_with("oidc:alice > aws_sts:123456789012 > aws_sts:arn:aws:sts::"));
    // It ends with the first proof that does.
    assert_eq!(grant.expires_at, at(NOW + 600));

    // The rules see both.
    let own = r#"@id("not-for-alice")
        forbid (principal in Crag::Person::"alice", action, resource)
        when { principal has vouched.workload };"#;
    let not_for_alice = Policies::from_cedar(own).unwrap();
    let denied = Error::Denied {
        action: Append,
        policies: vec!["not-for-alice".into()],
    };
    assert_eq!(ask(&not_for_alice, &w.aws_role()), Err(denied));

    // An actor has to prove who it is as well.
    let other = world();
    assert_eq!(ask(&first, &other.aws_role()), Err(Error::Challenge));
    // A sub-agent can be one, and gets no more for it.
    let pass = w.pass(&[Read, Append]);
    let reader = pass.narrow("a", &[Read], at(NOW + 60)).unwrap();
    let why = ask(&first, &Proof::Pass(reader)).unwrap_err().to_string();
    assert!(why.contains("does not allow append"), "{why}");
    let pass = pass.narrow("a", &[Append], at(NOW + 60)).unwrap();
    let grant = ask(&first, &Proof::Pass(pass)).unwrap();
    assert!(line(&grant.chain).ends_with("> main > biscuit:a"));
    assert!(line(&grant.chain).starts_with("oidc:alice > enrolled_key:acme >"));
    assert_eq!(grant.expires_at, at(NOW + 60));
}

/// One token has the repository a rule asks for and the other the branch. Each
/// is refused alone, and so they are together, whichever of them acts.
#[test]
fn two_proofs_do_not_make_up_for_what_the_other_lacks() {
    let w = world();
    let (_, readme) = include_str!("../README.md").split_once("```cedar").unwrap();
    let (readme, _) = readme.split_once("```").unwrap();
    // The same conditions in a rule that allows something.
    let own = r#"@id("admin-from-main")
        permit (principal in Crag::Repository::"octo-org/app",
                action == Crag::Action::"admin", resource)
        when {
          principal has vouched.job &&
          principal.vouched.job.hasTag("ref") &&
          principal.vouched.job.getTag("ref") == "refs/heads/main"
        };"#;
    let policies = Policies::from_cedar(&format!("{readme}\n{own}")).unwrap();
    let ask = |action, subject: &Proof, actor: Option<&Proof>| {
        let request = TokenRequest::new(CORE, &[action], subject, actor);
        w.exchange_with(&policies, &request, NOW)
    };
    // A new token each time.
    let job = |repository, git_ref| w.job_of(&w.challenge(), repository, git_ref, 600);
    let feature = || job("octo-org/app", "refs/heads/feature");
    let other = || job("octo-org/other", "refs/heads/main");
    let good = || job("octo-org/app", "refs/heads/main");

    for (action, forbidden_by) in [
        (Append, vec!["jobs-append-from-main".to_string()]),
        (Admin, vec![]),
    ] {
        for alone in [feature(), other()] {
            let policies = forbidden_by.clone();
            let denied = Error::Denied { action, policies };
            assert_eq!(ask(action, &alone, None), Err(denied));
        }
        for (subject, actor) in [(feature(), other()), (other(), feature())] {
            let why = refused(ask(action, &subject, Some(&actor)));
            assert!(why.contains("links of one kind"), "{action}: {why}");
        }
        // The one that has both is enough, and may act for a person.
        assert!(ask(action, &good(), None).is_ok());
        assert!(ask(action, &w.alice(), Some(&good())).is_ok());
    }

    // That goes for any kind. Here the server's name of the organisation would
    // stand in for that of the job's.
    let device = w.sign_in(&w.device("reader"));
    let why = refused(ask(Read, &device, Some(&good())));
    assert!(why.contains("links of one kind"), "{why}");
}

#[test]
fn everything_that_is_asked_for_is_allowed_or_nothing_is() {
    let w = world();
    let ask = |actions: &[Action]| w.ask(actions, &w.aws_role());
    // Each once, in one order.
    let grant = ask(&[Append, Read, Append]).unwrap();
    assert_eq!(grant.rights, [Read, Append]);
    assert_eq!(grant.policies, ["crag-append", "crag-read"]);
    let denied = Error::Denied {
        action: Admin,
        policies: vec![],
    };
    assert_eq!(ask(&[Read, Admin]), Err(denied));

    let own = r#"@id("aws-admins") permit (principal, action, resource)
        when { principal has vouched.workload };"#;
    let own = Policies::from_cedar(own).unwrap();
    let request = TokenRequest::new(CORE, &[Read, Admin], &w.aws_role(), None);
    let grant = w.exchange_with(&own, &request, NOW).unwrap();
    assert_eq!(grant.policies, ["aws-admins", "crag-read"]);
}

#[test]
fn a_device_gets_what_it_was_enrolled_for() {
    let w = world();
    let ask = |key: &SigningKey, action| w.ask(&[action], &w.sign_in(key)).map(|_| ());
    for (role, allowed) in [
        ("reader", &[Read, Check, Export][..]),
        ("writer", &[Read, Append, Check, Export]),
        ("owner", &[Read, Append, Admin, Check, Export]),
    ] {
        let key = w.device(role);
        for action in [Read, Append, Admin, Check, Export] {
            let result = ask(&key, action);
            assert_eq!(result.is_ok(), allowed.contains(&action), "{role} {action}");
        }
    }
    // Whatever the rules say.
    let all = r#"@id("all") permit (principal, action, resource);"#;
    let all = Policies::from_cedar(all).unwrap();
    for (organisation, core) in [("acme", "acme/ops"), ("other", CORE)] {
        let key = w.device_for(organisation, core, "owner");
        let request = TokenRequest::new(CORE, &[Read], &w.sign_in(&key), None);
        let result = w.exchange_with(&all, &request, NOW);
        assert_eq!(result, Err(Error::Core), "{organisation} {core}");
        // The challenge is still good for the core it is for.
        let result = w.exchange_with(&all, &request, NOW);
        assert_eq!(result, Err(Error::Core));
    }
}

#[test]
fn a_pass_is_narrowed_at_each_step_and_never_widened() {
    let w = world();
    let pass = w.pass(&[Read, Append, Check]);
    let writer = pass.narrow("writer", &[Append], at(NOW + 900)).unwrap();
    // The next one asks for more and for longer.
    let helper = writer.narrow("helper", &[Read, Append, Admin], at(NOW + 9000));
    let helper = helper.unwrap();
    let ask = |pass: &Pass, action| w.ask(&[action], &Proof::Pass(pass.clone()));

    let grant = ask(&helper, Append).unwrap();
    assert_eq!(grant.expires_at, at(NOW + 900));
    assert!(line(&grant.chain).ends_with("> main > biscuit:writer > biscuit:helper"));
    for action in [Read, Check, Export, Admin] {
        let why = refused(ask(&helper, action));
        assert!(why.contains(&format!("does not allow {action}")), "{why}");
        assert!(ask(&writer, action).is_err());
    }
    assert!(ask(&pass, Read).is_ok(), "the first is as it was");

    // It ends when it says, and works any number of times until then.
    let later = |now| {
        let request = TokenRequest::new(CORE, &[Append], &Proof::Pass(helper.clone()), None);
        w.exchange(&request, now).map(|grant| grant.expires_at)
    };
    assert_eq!(later(NOW + 899), Ok(at(NOW + 900)));
    assert_eq!(later(NOW + 900), Err(Error::Expired));

    // The links of the first sub-agent are the same in both.
    let writer = ask(&writer, Append).unwrap().chain;
    assert_eq!(grant.chain.links()[..5], writer.links()[..]);
    // What each of them writes extends its own chain, and claims no more.
    let entry = grant.chain.clone();
    let entry = entry
        .with(ChainLink::self_asserted(Kind::Session, "s"))
        .unwrap();
    assert!(entry.extends(&grant.chain));
    assert!(!grant.chain.extends(&writer), "a sub-agent signs in itself");
}

#[test]
fn a_pass_is_for_the_core_and_the_server_it_was_made_for() {
    let mut w = world();
    let pass = Proof::Pass(w.pass(&[Read]).narrow("a", &[Read], at(NOW + 60)).unwrap());
    let ask = |w: &World| {
        let request = TokenRequest::new(&w.core.id, &[Read], &pass, None);
        w.exchange(&request, NOW).map(|_| ())
    };
    assert_eq!(ask(&w), Ok(()));
    // Another core, made later under the name of the first.
    w.core.id = "4f1c".into();
    let why = ask(&w).unwrap_err().to_string();
    assert!(why.contains("does not allow read in acme/notes"), "{why}");
    w.core.id = CORE.into();
    w.core.organisation = "other".into();
    assert!(matches!(ask(&w), Err(Error::Pass(_))));
    w.core.organisation = "acme".into();
    w.passes = ed25519::SigningKey::generate().unwrap();
    assert_eq!(ask(&w), Err(Error::Signature));
}

#[test]
fn a_pass_is_made_for_the_chain_that_was_granted() {
    let w = world();
    let grant = w.ask(&[Read], &w.aws_role()).unwrap();
    let made = |chain: PrincipalChain| grant.pass(&w.passes, chain).map(|_| ());
    let agent = ChainLink::self_asserted(Kind::Agent, "main");
    assert_eq!(made(grant.chain.clone()), Ok(()));
    assert_eq!(
        made(grant.chain.clone().with(agent.clone()).unwrap()),
        Ok(())
    );
    let other = PrincipalChain::new(vec![agent]).unwrap();
    assert!(matches!(made(other), Err(Error::Request(_))));
    let vouched = grant.chain.links()[0].clone();
    let forged = grant.chain.clone().with(vouched).unwrap();
    assert!(matches!(made(forged), Err(Error::Request(_))));

    // And it cannot be given another one after that.
    let pass = w.pass(&[Read]);
    let mut json = serde_json::to_value(&pass).unwrap();
    json["chain"][3]["subject"] = "someone else".into();
    let changed = Proof::Pass(serde_json::from_value(json).unwrap());
    assert!(matches!(w.ask(&[Read], &changed), Err(Error::Pass(_))));
}

/// A chain has 32 links at most, and so many sub-agents fit in a pass.
#[test]
fn sub_agents_start_sub_agents_until_the_chain_is_full() {
    let w = world();
    let mut pass = w.pass(&[Read]);
    for i in 4..PrincipalChain::MAX_LINKS {
        pass = pass
            .narrow(&format!("agent {i}"), &[Read], at(NOW + 60))
            .unwrap();
    }
    let ask = |pass: &Pass| w.ask(&[Read], &Proof::Pass(pass.clone()));
    let grant = ask(&pass).unwrap();
    assert_eq!(grant.chain.links().len(), PrincipalChain::MAX_LINKS);
    pass = pass.narrow("one more", &[Read], at(NOW + 60)).unwrap();
    assert!(matches!(ask(&pass), Err(Error::Chain(_))));
}

#[test]
fn a_request_that_makes_no_sense_is_refused_and_uses_nothing_up() {
    let w = world();
    let good = TokenRequest::new(CORE, &[Read], &w.job("1", 300), None);
    let good = serde_json::to_value(good).unwrap();
    let ask = |change: &[(&str, Value)]| {
        let mut request = good.clone();
        for (name, value) in change {
            request[*name] = value.clone();
        }
        w.exchange(&serde_json::from_value(request).unwrap(), NOW)
            .map(|_| ())
    };
    let token = &good["subject_token"];
    for (change, why) in [
        (
            vec![("grant_type", json!("client_credentials"))],
            "grant_type",
        ),
        (vec![("scope", json!(""))], "asks for nothing"),
        (vec![("scope", json!("read write"))], "another word"),
        (vec![("scope", json!("Read"))], "another word"),
        (vec![("scope", json!("read,append"))], "another word"),
        (vec![("audience", json!("acme/ops"))], "another core"),
        (
            vec![(
                "subject_token_type",
                json!("urn:ietf:params:oauth:token-type:access_token"),
            )],
            "no token of this type",
        ),
        (
            vec![(
                "subject_token_type",
                json!("https://crag.sh/token-type/pass"),
            )],
            "not what its type says",
        ),
        (vec![("actor_token", token.clone())], "a token and its type"),
        (
            vec![(
                "actor_token_type",
                json!("urn:ietf:params:oauth:token-type:jwt"),
            )],
            "a token and its type",
        ),
    ] {
        let message = ask(&change).unwrap_err().to_string();
        assert!(message.contains(why), "{message}");
        assert!(!message.contains(token.as_str().unwrap()));
    }
    // One token is one party.
    let twice = [
        ("actor_token", token.clone()),
        ("actor_token_type", good["subject_token_type"].clone()),
    ];
    assert_eq!(ask(&twice), Err(Error::Replayed));

    let w = world();
    let good = TokenRequest::new(CORE, &[Read], &w.job("1", 300), None);
    let mut bad = good.clone();
    bad.audience = "acme/ops".into();
    assert_eq!(w.exchange(&bad, NOW), Err(Error::Core));
    assert!(w.exchange(&good, NOW).is_ok());
    assert_eq!(w.exchange(&good, NOW), Err(Error::Replayed));
}

/// A token is taken for a minute after it ends, because clocks differ. There
/// is nothing left to grant then.
#[test]
fn a_token_in_its_last_minute_gives_no_grant_that_is_over() {
    let w = world();
    let ask = |proof: &Proof, now| {
        let request = TokenRequest::new(CORE, &[Read], proof, None);
        w.exchange(&request, now).map(|grant| grant.expires_at)
    };
    assert_eq!(ask(&w.job("1", 300), NOW + 299), Ok(at(NOW + 300)));
    assert_eq!(ask(&w.job("2", 300), NOW + 300), Err(Error::Expired));
}

/// Whose a device is comes from the server's store, and the rules can speak of them.
#[test]
fn the_person_behind_a_device_is_in_its_chain() {
    let w = world();
    let key = new_key();
    let mut device = Device {
        key: key.public_key(),
        name: "laptop".into(),
        scope: Scope {
            organisation: "acme".into(),
            core: CORE.into(),
            role: "writer".into(),
        },
        approved: true,
        person: Some(Person {
            account: "a7".into(),
            login: Some("emily".into()),
        }),
    };
    w.devices.put_device(&device);
    let ask = |actions: &[Action], rules: &str| {
        let request = TokenRequest::new(CORE, actions, &w.sign_in(&key), None);
        w.exchange_with(&Policies::from_cedar(rules).unwrap(), &request, NOW)
    };
    let grant = ask(&[Read], "").unwrap();
    let [organisation, person, laptop] = grant.chain.links() else {
        panic!("{:?}", grant.chain)
    };
    assert_eq!(
        (organisation.kind, laptop.kind),
        (Kind::Organisation, Kind::Device)
    );
    assert_eq!((person.kind, person.subject.as_str()), (Kind::Person, "a7"));
    assert_eq!(person.attributes["login"], "emily");
    let Vouch::Issuer { iss, method, .. } = &person.vouch else {
        panic!("nobody vouches for her")
    };
    assert_eq!((iss.as_str(), *method), (SERVER, Method::Account));
    assert_eq!(grant.chain.enrolled_key(), Some(key.public_key()));

    let emily_owns = r#"@id("emily-owns")
        permit (principal in Crag::Person::"a7", action == Crag::Action::"admin", resource);"#;
    assert!(ask(&[Admin], "").is_err());
    assert_eq!(ask(&[Admin], emily_owns).unwrap().policies, ["emily-owns"]);
    // Another device of hers has the same link, and one of nobody's has none.
    let again = ask(&[Read], "").unwrap();
    assert_eq!(again.chain.links()[1], *person);
    device.person = None;
    w.devices.put_device(&device);
    assert_eq!(ask(&[Read], "").unwrap().chain.links().len(), 2);
}
