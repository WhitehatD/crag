//! Each platform's own example token, and the settings that trust it.

mod common;

use common::{at, jwks, Key, Web, NOW, SERVER};
use crag_principal::server::{Error, Organisation, Verifier};
use crag_principal::{Kind, Method, PrincipalChain, Vouch};
use serde_json::{json, Value};

const GITHUB: &str = "https://token.actions.githubusercontent.com";

/// Adds what every token here has: its issuer, this server and the time.
fn token(iss: &str, claims: Value) -> Value {
    let mut all = claims;
    all["iss"] = iss.into();
    all["aud"] = SERVER.into();
    all["iat"] = NOW.into();
    all["exp"] = (NOW + 300).into();
    all
}

fn organisation(settings: &str) -> Result<Organisation, Error> {
    Organisation::from_toml(&format!("[[issuer]]\n{settings}"))
}

fn verify(settings: &str, claims: &Value) -> Result<PrincipalChain, Error> {
    let key = Key::rs256("key");
    let web = Web::of(claims["iss"].as_str().unwrap(), &[&key]);
    let organisation = organisation(settings).unwrap();
    let verified = Verifier::new(SERVER, web).verify(&organisation, &key.token(claims), at(NOW));
    verified.map(|verified| verified.chain)
}

/// A chain as lines of `kind subject name=value ...`.
fn lines(chain: &PrincipalChain, iss: &str, method: Method) -> Vec<String> {
    let line = |link: &crag_principal::ChainLink| {
        assert!(
            matches!(&link.vouch, Vouch::Issuer { iss: i, method: m, .. } if i == iss && *m == method),
            "{link:?}"
        );
        let kind = serde_json::to_value(link.kind).unwrap();
        let mut line = format!("{} {}", kind.as_str().unwrap(), link.subject);
        for (name, value) in &link.attributes {
            line += &format!(" {name}={value}");
        }
        line
    };
    chain.links().iter().map(line).collect()
}

fn github() -> Value {
    let claims = json!({
        "jti": "example-id",
        "sub": "repo:octo-org@123456/octo-repo@456789:environment:prod",
        "environment": "prod",
        "ref": "refs/heads/main",
        "sha": "0f2c3e8c1f6e9d6c6a5b0a7e4f1d2c3b4a596877",
        "repository": "octo-org/octo-repo",
        "repository_owner": "octo-org",
        "actor_id": "12",
        "repository_visibility": "private",
        "repository_id": "456789",
        "repository_owner_id": "123456",
        "run_id": "30433642",
        "run_number": "10",
        "run_attempt": "2",
        "runner_environment": "github-hosted",
        "actor": "octocat",
        "workflow": "example-workflow",
        "head_ref": "",
        "base_ref": "",
        "event_name": "workflow_dispatch",
        "ref_type": "branch",
        "workflow_ref": "octo-org/octo-repo/.github/workflows/release.yml@refs/heads/main",
        "job_workflow_ref": "octo-org/octo-automation/.github/workflows/oidc.yml@refs/heads/main",
    });
    token(GITHUB, claims)
}

#[test]
fn github_actions() {
    let settings = "preset = 'github-actions'\nrequire = { repository_owner_id = '123456' }";
    let chain = verify(settings, &github()).unwrap();
    let expected = [
        "organisation octo-org id=123456",
        "repository octo-org/octo-repo id=456789 visibility=private",
        "ci_job 30433642 actor=octocat actor_id=12 environment=prod event_name=workflow_dispatch \
         job_workflow_ref=octo-org/octo-automation/.github/workflows/oidc.yml@refs/heads/main \
         ref=refs/heads/main run_attempt=2 runner_environment=github-hosted \
         sha=0f2c3e8c1f6e9d6c6a5b0a7e4f1d2c3b4a596877 \
         workflow_ref=octo-org/octo-repo/.github/workflows/release.yml@refs/heads/main",
    ];
    assert_eq!(lines(&chain, GITHUB, Method::Oidc), expected);

    // Anyone on GitHub can get a token for this server.
    let mut other = github();
    other["repository_owner_id"] = "666".into();
    assert_eq!(
        verify(settings, &other),
        Err(Error::Claim("repository_owner_id".into()))
    );
}

#[test]
fn a_requirement_is_met_by_any_of_its_values_and_each_must_be_met() {
    let check = |require: &str| {
        let settings = format!("preset = 'github-actions'\nrequire = {{ {require} }}");
        verify(&settings, &github()).map(|_| ())
    };
    assert_eq!(check("repository_owner = ['acme', 'octo-org']"), Ok(()));
    assert_eq!(check("repository = 'octo-org/*'"), Ok(()));
    assert_eq!(
        check("repository = 'octo-org/*', environment = 'prod'"),
        Ok(())
    );
    for (require, claim) in [
        (
            "repository = 'octo-org/*', environment = 'test'",
            "environment",
        ),
        (
            "repository = 'octo-org/*', enterprise = 'octo'",
            "enterprise",
        ),
        ("repository = 'octo/*'", "repository"),
        ("repository = 'octo-org/octo-repo/*'", "repository"),
        ("repository_owner = 'Octo-Org'", "repository_owner"),
        (
            "repository_owner = 'octo-org', head_ref = ['a', 'b']",
            "head_ref",
        ),
    ] {
        assert_eq!(check(require), Err(Error::Claim(claim.into())), "{require}");
    }
    let mut nameless = github();
    nameless["repository"] = "octo-org/".into();
    let below = "preset = 'github-actions'
require.repository = 'octo-org/*'";
    assert_eq!(
        verify(below, &nameless),
        Err(Error::Claim("repository".into()))
    );
}

#[test]
fn gitlab_ci() {
    let iss = "https://gitlab.example.com";
    let claims = token(
        iss,
        json!({
            "namespace_id": "72",
            "namespace_path": "my-group",
            "project_id": "20",
            "project_path": "my-group/my-project",
            "user_id": "1",
            "user_login": "sample-user",
            "user_email": "sample-user@example.com",
            "user_identities": [{ "provider": "github", "extern_uid": "2435223452345" }],
            "pipeline_id": "574",
            "pipeline_source": "push",
            "job_id": "302",
            "ref": "feature-branch-1",
            "ref_type": "branch",
            "ref_path": "refs/heads/feature-branch-1",
            "ref_protected": "false",
            "runner_id": 1,
            "runner_environment": "self-hosted",
            "sha": "714a629c0b401fdce83e847fc9589983fc6f46bc",
            "project_visibility": "public",
            "ci_config_ref_uri": null,
            "jti": "235b3a54-b797-45c7-ae9a-f72d7bc6ef5b",
            "nbf": NOW - 5,
            "sub": "project_path:my-group/my-project:ref_type:branch:ref:feature-branch-1",
        }),
    );
    let settings = format!("preset = 'gitlab-ci'\nissuer = '{iss}'\nrequire.namespace_id = '72'");
    let expected = [
        "organisation my-group id=72",
        "repository my-group/my-project id=20 visibility=public",
        "ci_job 302 pipeline_id=574 pipeline_source=push ref=refs/heads/feature-branch-1 \
         ref_protected=false runner_environment=self-hosted \
         sha=714a629c0b401fdce83e847fc9589983fc6f46bc user_id=1 user_login=sample-user",
    ];
    let chain = verify(&settings, &claims).unwrap();
    assert_eq!(lines(&chain, iss, Method::Oidc), expected);

    // GitLab also signs tokens for people who log in with it. They have no
    // project.
    let login = token(iss, json!({ "sub": "1", "namespace_id": "72" }));
    let refused = verify(&settings, &login);
    assert_eq!(refused, Err(Error::Claim("namespace_path".into())));
}

#[test]
fn kubernetes() {
    let iss = "https://my-cluster.example.com";
    let mut claims = token(
        iss,
        json!({
            "jti": "aed34954-b33a-4142-b1ec-389d6bbb4936",
            "kubernetes.io": {
                "namespace": "my-namespace",
                "node": { "name": "my-node", "uid": "646e7c5e-32d6-4d42-9dbd-e504e6cbe6b1" },
                "pod": { "name": "my-pod", "uid": "5e0bd49b-f040-43b0-99b7-22765a53f7f3" },
                "serviceaccount": {
                    "name": "my-serviceaccount",
                    "uid": "14ee3fa4-a7e2-420f-9f9a-dbc4507c3798"
                }
            },
            "nbf": NOW,
            "sub": "system:serviceaccount:my-namespace:my-serviceaccount",
        }),
    );
    claims["aud"] = json!([SERVER]);
    let settings = format!(
        "preset = 'kubernetes'\nissuer = '{iss}'\n\
         require = {{ '/kubernetes.io/namespace' = 'my-namespace' }}"
    );
    let expected = [
        "workload system:serviceaccount:my-namespace:my-serviceaccount \
         namespace=my-namespace node=my-node pod=my-pod \
         pod_uid=5e0bd49b-f040-43b0-99b7-22765a53f7f3 \
         service_account_uid=14ee3fa4-a7e2-420f-9f9a-dbc4507c3798",
    ];
    let chain = verify(&settings, &claims).unwrap();
    assert_eq!(lines(&chain, iss, Method::Oidc), expected);

    claims["kubernetes.io"]["namespace"] = "other".into();
    let refused = verify(&settings, &claims);
    assert_eq!(
        refused,
        Err(Error::Claim("/kubernetes.io/namespace".into()))
    );

    // The same file is read again and again.
    let key = Key::rs256("key");
    let everyone = format!("preset = 'kubernetes'\nissuer = '{iss}'\nrequire = {{}}");
    let everyone = organisation(&everyone).unwrap();
    let server = Verifier::new(SERVER, Web::of(iss, &[&key]));
    let token = key.token(&claims);
    for _ in 0..2 {
        assert!(server.verify(&everyone, &token, at(NOW)).is_ok());
    }
}

#[test]
fn google_cloud() {
    let iss = "https://accounts.google.com";
    let mut claims = token(
        iss,
        json!({
            "sub": "107517467455664443765",
            "azp": "107517467455664443765",
            "email": "123456789012-compute@developer.gserviceaccount.com",
            "email_verified": true,
            "google": {
                "compute_engine": {
                    "project_id": "my-project",
                    "project_number": 739419398126_i64,
                    "zone": "us-west1-a",
                    "instance_id": "152986662232938449",
                    "instance_name": "example",
                    "instance_creation_timestamp": 1496952205,
                    "instance_confidentiality": 1,
                    "license_id": ["1000204"]
                }
            }
        }),
    );
    let settings = |require: &str| format!("preset = 'google-cloud'\nrequire = {{ {require} }}");
    let project = settings("'/google/compute_engine/project_number' = '739419398126'");
    let expected = ["workload 107517467455664443765 \
         email=123456789012-compute@developer.gserviceaccount.com \
         instance_id=152986662232938449 instance_name=example project_id=my-project \
         zone=us-west1-a"];
    let chain = verify(&project, &claims).unwrap();
    assert_eq!(lines(&chain, iss, Method::Oidc), expected);

    let email = settings("email = '123456789012-compute@developer.gserviceaccount.com'");
    assert!(verify(&email, &claims).is_ok());
    // An address nobody checked is no one's.
    for unchecked in [json!(false), json!("false"), json!(null)] {
        claims["email_verified"] = unchecked;
        assert_eq!(verify(&email, &claims), Err(Error::Claim("email".into())));
        let pointer = "'/email' = '123456789012-compute@developer.gserviceaccount.com'";
        let pointer = settings(&format!("sub = '107517467455664443765', {pointer}"));
        let refused = verify(&pointer, &claims);
        assert_eq!(refused, Err(Error::Claim("/email".into())));
        let chain = verify(&project, &claims).unwrap();
        assert!(!chain.links()[0].attributes.contains_key("email"));
    }
}

#[test]
fn circleci() {
    let iss = "https://oidc.circleci.com/org/4b3f2a10-7c1d-4e9a-8f55-0a1b2c3d4e5f";
    let settings = format!("preset = 'circleci'\nissuer = '{iss}'\nrequire = {{}}");
    let common = json!({
        "sub": "org/4b3f2a10/project/9c0d/user/77aa",
        "oidc.circleci.com/org-id": "4b3f2a10",
        "oidc.circleci.com/project-id": "9c0d",
        "oidc.circleci.com/context-ids": ["c1", "c2"],
        "oidc.circleci.com/job-id": "j1",
        "oidc.circleci.com/workflow-id": "w1",
        "oidc.circleci.com/ssh-rerun": false,
    });
    let with = |more: &[(&str, &str)]| {
        let mut claims = common.clone();
        for (name, value) in more {
            claims[format!("oidc.circleci.com/{name}")] = (*value).into();
        }
        token(iss, claims)
    };
    let first = with(&[
        ("vcs-origin", "github.com/my-org/my-repo"),
        ("vcs-ref", "refs/heads/main"),
    ]);
    let third = with(&[
        ("checkout-source", "github.com/my-org/my-repo"),
        ("checkout-ref", "refs/heads/main"),
    ]);
    let expected = [
        "organisation 4b3f2a10",
        "repository github.com/my-org/my-repo id=9c0d",
        "ci_job j1 ref=refs/heads/main ssh_rerun=false sub=org/4b3f2a10/project/9c0d/user/77aa \
         workflow_id=w1",
    ];
    for claims in [first, third] {
        let chain = verify(&settings, &claims).unwrap();
        assert_eq!(lines(&chain, iss, Method::Oidc), expected);
    }
    // A pipeline that nothing in a repository started.
    let chain = verify(&settings, &with(&[])).unwrap();
    assert_eq!(chain.links()[1].subject, "9c0d");

    // One of the contexts in a list.
    let context = |id: &str| {
        format!(
            "preset = 'circleci'\nissuer = '{iss}'\n\
             require = {{ 'oidc.circleci.com/context-ids' = '{id}' }}"
        )
    };
    assert!(verify(&context("c2"), &with(&[])).is_ok());
    assert!(verify(&context("c3"), &with(&[])).is_err());
}

#[test]
fn buildkite() {
    let iss = "https://agent.buildkite.com";
    let claims = token(
        iss,
        json!({
            "sub": "organization:acme-inc:pipeline:super-duper-app:ref:refs/heads/main:commit:9f3182061f1e2cca4702c368cbc039b7dc9d4485:step:build",
            "nbf": NOW,
            "jti": "0184990a-4550-7000-8000-000000000001",
            "organization_id": "0184990a-477b-4fa8-9968-496074483cec",
            "organization_slug": "acme-inc",
            "pipeline_id": "0184990a-4782-42b5-afc1-16715b10b1b0",
            "pipeline_slug": "super-duper-app",
            "build_number": 1,
            "build_branch": "main",
            "build_commit": "9f3182061f1e2cca4702c368cbc039b7dc9d4485",
            "step_key": "build",
            "job_id": "0184990a-477b-4fa8-9968-496074483cee",
            "agent_id": "0184990a-4782-42b5-afc1-16715b10b8ff",
            "build_source": "ui",
            "runner_environment": "buildkite-hosted",
        }),
    );
    let settings = "preset = 'buildkite'\nrequire = { organization_slug = 'acme-inc' }";
    let expected = [
        "organisation acme-inc id=0184990a-477b-4fa8-9968-496074483cec",
        "ci_job 0184990a-477b-4fa8-9968-496074483cee agent_id=0184990a-4782-42b5-afc1-16715b10b8ff \
         branch=main build_number=1 build_source=ui pipeline=super-duper-app \
         pipeline_id=0184990a-4782-42b5-afc1-16715b10b1b0 runner_environment=buildkite-hosted \
         sha=9f3182061f1e2cca4702c368cbc039b7dc9d4485 step_key=build",
    ];
    let chain = verify(settings, &claims).unwrap();
    assert_eq!(lines(&chain, iss, Method::Oidc), expected);
}

/// A SPIFFE bundle: the keys say which kind of identity they are for.
fn bundle(keys: &[&Key]) -> Value {
    let mut bundle = jwks(keys);
    for key in bundle["keys"].as_array_mut().unwrap() {
        key["use"] = "jwt-svid".into();
    }
    bundle["spiffe_sequence"] = 1.into();
    bundle["spiffe_refresh_hint"] = 300.into();
    bundle
}

#[test]
fn a_spiffe_workload_is_checked_with_the_bundle_of_its_trust_domain() {
    let (ours, theirs) = (Key::es256("a"), Key::es256("a"));
    let url = "https://bundles.example/acme";
    let settings = format!(
        "preset = 'spiffe'\nissuer = 'spiffe://acme.example'\njwks_url = '{url}'\nrequire = {{}}\n\
         [[issuer]]\npreset = 'spiffe'\nissuer = 'spiffe://other.example'\njwks = '{}'\n\
         require = {{ sub = 'spiffe://other.example/ns/ci/*' }}",
        bundle(&[&theirs])
    );
    let organisation = organisation(&settings).unwrap();
    let web = Web::default();
    web.put(url, bundle(&[&ours]));
    let server = Verifier::new(SERVER, web.clone());
    let check = |key: &Key, sub: &str| {
        // No `iss`, no `iat`, and the `kid` is optional.
        let claims = json!({ "sub": sub, "aud": [SERVER], "exp": NOW + 300 });
        let token = key.token_with(&json!({ "alg": "ES256" }), &claims);
        let verified = server.verify(&organisation, &token, at(NOW));
        verified.map(|verified| verified.chain)
    };

    let chain = check(&ours, "spiffe://acme.example/ns/prod/sa/agent").unwrap();
    let expected = ["workload spiffe://acme.example/ns/prod/sa/agent"];
    assert_eq!(
        lines(&chain, "spiffe://acme.example", Method::JwtSvid),
        expected
    );
    let chain = check(&theirs, "spiffe://other.example/ns/ci/runner").unwrap();
    assert_eq!(chain.links()[0].kind, Kind::Workload);

    // One domain's keys do not speak for another.
    let forged = check(&theirs, "spiffe://acme.example/ns/prod/sa/agent");
    assert_eq!(forged, Err(Error::Signature));
    let refused = check(&theirs, "spiffe://other.example/ns/prod/runner");
    assert_eq!(refused, Err(Error::Claim("sub".into())));

    for bad in [
        "spiffe://acme.example",
        "spiffe://acme.example/",
        "spiffe://acme.example//a",
        "spiffe://acme.example/a/",
        "spiffe://acme.example/a/../b",
        "spiffe://acme.example/%61",
        "spiffe://acme.example/a?b",
        "spiffe://acme.example.evil/a",
        "SPIFFE://acme.example/a",
        "https://acme.example/a",
    ] {
        assert_eq!(check(&ours, bad), Err(Error::Issuer), "{bad}");
    }

    // A key for certificates signs no tokens.
    let mut certificates = bundle(&[&ours]);
    certificates["keys"][0]["use"] = "x509-svid".into();
    for unusable in [certificates, jwks(&[&ours]), json!({ "keys": [] })] {
        let web = Web::default();
        web.put(url, unusable);
        let claims = json!({ "sub": "spiffe://acme.example/a", "aud": SERVER, "exp": NOW + 300 });
        let result =
            Verifier::new(SERVER, web).verify(&organisation, &ours.token(&claims), at(NOW));
        assert_eq!(result, Err(Error::UnknownKey));
    }
}

/// JWT-SVID, section 2.1, lists the algorithms, and EdDSA is not one. A
/// certificate may have an Ed25519 key: that is another specification.
#[test]
fn a_jwt_svid_is_not_signed_with_ed25519() {
    let (ed25519, p256) = (Key::eddsa("a"), Key::es256("b"));
    let url = "https://bundles.example/acme";
    let spiffe = "preset = 'spiffe'\nissuer = 'spiffe://acme.example'\nrequire = {}";
    let web = Web::default();
    web.put(url, bundle(&[&ed25519, &p256]));
    let server = Verifier::new(SERVER, web);
    let claims = json!({ "sub": "spiffe://acme.example/a", "aud": SERVER, "exp": NOW + 300 });
    for more in ["", "\nalgorithms = ['EdDSA', 'ES256']"] {
        let organisation = organisation(&format!("{spiffe}\njwks_url = '{url}'{more}")).unwrap();
        let verify = |token: &str| server.verify(&organisation, token, at(NOW)).map(|_| ());
        assert_eq!(verify(&p256.token(&claims)), Ok(()));
        let without_kid = ed25519.token_with(&json!({ "alg": "EdDSA" }), &claims);
        for token in [ed25519.token(&claims), without_kid] {
            assert_eq!(verify(&token), Err(Error::UnknownKey));
        }
    }
    // As the only key it could sign nothing.
    let alone = format!("{spiffe}\njwks = '{}'", bundle(&[&ed25519]));
    assert!(matches!(organisation(&alone), Err(Error::Settings(why)) if why.contains("no key")));
}

#[test]
fn a_custom_issuer_says_what_its_subject_is() {
    let iss = "https://login.example";
    let settings = format!(
        "preset = 'custom'\nissuer = '{iss}'\nkind = 'human'\nattributes = ['email', 'groups', '/org/id']\n\
         require = {{ groups = 'engineering' }}"
    );
    let claims = token(
        iss,
        json!({
            "sub": "alice",
            "email": "alice@acme.example",
            "email_verified": "true",
            "groups": ["staff", "engineering"],
            "org": { "id": 7 },
        }),
    );
    let chain = verify(&settings, &claims).unwrap();
    let expected = ["human alice /org/id=7 email=alice@acme.example"];
    assert_eq!(lines(&chain, iss, Method::Oidc), expected);
}

#[test]
fn an_issuer_with_a_slash_at_its_end_is_found() {
    let iss = "https://acme.example/oidc/";
    let settings = format!("preset = 'custom'\nissuer = '{iss}'\nkind = 'human'\nrequire = {{}}");
    assert!(verify(&settings, &token(iss, json!({ "sub": "alice" }))).is_ok());
}

#[test]
fn the_settings_in_the_readme_are_taken() {
    let readme = include_str!("../README.md");
    let (_, rest) = readme
        .split_once(
            "```toml
",
        )
        .unwrap();
    let (settings, _) = rest.split_once("```").unwrap();
    assert_eq!(settings.matches("[[issuer]]").count(), 9);
    Organisation::from_toml(settings).unwrap();
}

/// What is remembered about each takes the server's memory.
#[test]
fn an_organisation_trusts_fifty_issuers_at_most() {
    let issuers = |count: usize| {
        let issuer = |i| {
            format!(
                "[[issuer]]\npreset = 'custom'\nissuer = 'https://login.example/{i}'\n\
                 kind = 'human'\nrequire = {{}}\n"
            )
        };
        Organisation::from_toml(&(0..count).map(issuer).collect::<String>()).map(|_| ())
    };
    assert_eq!(issuers(50), Ok(()));
    let Err(Error::Settings(why)) = issuers(51) else {
        panic!("51 were taken")
    };
    assert!(why.contains("more than 50"), "{why}");
}

/// Each would trust more than it seems to say, or nothing at all.
#[test]
fn settings_that_cannot_be_meant_are_refused() {
    let custom = "preset = 'custom'\nkind = 'human'\nrequire = {}\nissuer";
    let good = format!("{custom} = 'https://login.example'");
    assert!(organisation(&good).is_ok());
    let key = Key::es256("a");
    let spiffe = "preset = 'spiffe'\nrequire = {}\nissuer = 'spiffe://acme.example'";
    let bundle = bundle(&[&key]);
    let jwks = jwks(&[&key]);
    for (settings, why) in [
        // An issuer that signs for everyone, without saying who we are.
        ("preset = 'github-actions'".into(), "require"),
        (
            "preset = 'github-actions'\nrequire = {}".into(),
            "signs tokens for everyone",
        ),
        (
            "preset = 'github-actions'\nrequire = { sub = 'repo:octo-org/*' }".into(),
            "for everyone",
        ),
        (
            "preset = 'github-actions'\nrequire.job_workflow_ref = 'a/b/*'".into(),
            "for everyone",
        ),
        (
            "preset = 'gitlab-ci'\nrequire.ref = 'main'".into(),
            "for everyone",
        ),
        (
            "preset = 'buildkite'\nrequire.sub = 'organization:acme'".into(),
            "for everyone",
        ),
        (
            "preset = 'google-cloud'\nrequire = {}".into(),
            "for everyone",
        ),
        // The same, through the back door.
        (format!("{custom} = '{GITHUB}'"), "preset of its own"),
        (
            "preset = 'kubernetes'\nrequire = {}\nissuer = 'https://accounts.google.com'".into(),
            "preset of its own",
        ),
        (
            "preset = 'circleci'\nrequire = {}\nissuer = 'https://oidc.circleci.com'".into(),
            "/org/ID",
        ),
        (
            "preset = 'kubernetes'\nissuer = 'https://k8s.example'".into(),
            "require = {}",
        ),
        // Patterns that are not.
        (
            "preset = 'github-actions'\nrequire.repository = '*'".into(),
            "/*",
        ),
        (
            "preset = 'github-actions'\nrequire.repository = '/*'".into(),
            "/*",
        ),
        (
            "preset = 'github-actions'\nrequire.repository = 'octo*'".into(),
            "/*",
        ),
        (
            "preset = 'github-actions'\nrequire.repository = 'o/*/x'".into(),
            "/*",
        ),
        (
            "preset = 'github-actions'\nrequire.repository = ''".into(),
            "/*",
        ),
        (
            "preset = 'github-actions'\nrequire.repository = []".into(),
            "no value",
        ),
        (
            "preset = 'gitlab-ci'
require = { ref_protected = true }"
                .into(),
            "text in quotes",
        ),
        // Issuers that are not.
        (
            "preset = 'kubernetes'\nrequire = {}".into(),
            "needs `issuer`",
        ),
        (format!("{custom} = 'http://login.example'"), "https"),
        (format!("{custom} = 'https://a@login.example'"), "https"),
        (format!("{custom} = 'https://login.example?a'"), "https"),
        (format!("{custom} = 'https://login.example#a'"), "https"),
        (format!("{custom} = 'login'"), "not a URL"),
        (format!("{good}\n[[issuer]]\n{good}"), "twice"),
        // SPIFFE.
        (spiffe.into(), "its bundle"),
        (format!("{spiffe}\njwks = '{jwks}'"), "no key"),
        (
            format!("{spiffe}/\njwks = '{bundle}'").replace("example'/", "example/'"),
            "trust domain",
        ),
        (
            format!("{spiffe}\njwks = '{bundle}'").replace("acme.example", "ACME.example"),
            "trust domain",
        ),
        // Keys.
        (format!("{good}\njwks = '{{}}'"), "not a JWK Set"),
        (format!("{good}\njwks = '{{\"keys\":[]}}'"), "no key"),
        (
            format!("{good}\njwks_url = 'http://login.example/keys'"),
            "https",
        ),
        (
            format!("{good}\njwks_url = 'https://a.example'\njwks = '{jwks}'"),
            "both",
        ),
        (format!("{good}\nalgorithms = []"), "allows none"),
        (format!("{good}\nalgorithms = ['HS256']"), "HS256"),
        (format!("{good}\nalgorithms = ['none']"), "none"),
        // The rest.
        (
            format!("{good}\nlongest_lifetime_seconds = 0"),
            "from 1 to 86400",
        ),
        (
            format!("{good}\nlongest_lifetime_seconds = 86401"),
            "from 1 to 86400",
        ),
        (good.replace("kind = 'human'", ""), "needs `kind`"),
        (good.replace("human", "robot"), "robot"),
        (format!("{good}\naudience = 'x'"), "audience"),
        (
            "preset = 'github-actions'\nkind = 'human'\nrequire.repository = 'a/b'".into(),
            "custom issuers alone",
        ),
        ("preset = 'jenkins'".into(), "jenkins"),
        ("issuer = 'https://login.example'".into(), "preset"),
    ] {
        match organisation(&settings) {
            Err(Error::Settings(said)) => assert!(said.contains(why), "{settings}\n{said}"),
            Err(other) => panic!("{settings}\n{other}"),
            Ok(_) => panic!("{settings}\nwas taken"),
        }
    }
}
