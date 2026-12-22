//! Signing in with an AWS role, against an STS made here that checks
//! signatures as the real one does.

mod common;

use common::{at, Key, Web, NOW, SERVER};
use crag_aws::{sts, Credentials, Request, Response, Transport};
use crag_principal::server::{Error, Organisation, Verified, Verifier};
use crag_principal::{evidence_digest, AwsLogin, Kind, Method, Vouch};
use serde_json::json;
use std::sync::Mutex;

const REGION: &str = "eu-west-1";
const ROLE: &str = "arn:aws:sts::123456789012:assumed-role/my-role-name/my-role-session-name";
const ALICE: &str = "arn:aws:iam::123456789012:user/Alice";
const ACCOUNT: &str = "require = { account = '123456789012' }";

fn credentials() -> Credentials {
    Credentials::new("AKIDEXAMPLE", "secret", Some("to/ken="), None)
}

/// STS with one identity in it.
struct Sts {
    arn: &'static str,
    /// Answers with this instead.
    instead: Mutex<Option<Result<(u16, String), crag_aws::Error>>>,
    asked: Mutex<usize>,
}

impl Sts {
    fn of(arn: &'static str) -> Sts {
        Sts {
            arn,
            instead: Mutex::new(None),
            asked: Mutex::new(0),
        }
    }

    fn asked(&self) -> usize {
        *self.asked.lock().unwrap()
    }
}

impl Transport for Sts {
    /// Signs the request again, with the headers as they arrived, and answers
    /// only if that gives the same signature.
    fn send(&self, request: &Request) -> Result<Response, crag_aws::Error> {
        *self.asked.lock().unwrap() += 1;
        if let Some(instead) = self.instead.lock().unwrap().take() {
            return instead.map(|(status, body)| response(status, &body));
        }
        assert_eq!(request.method, "GET");
        let headers = request.headers.iter();
        let headers: Vec<(&str, &str)> = headers.map(|(n, v)| (n.as_str(), v.as_str())).collect();
        let signed_at = |after: i64| {
            let bind = &headers;
            sts::caller_identity_url(&credentials(), REGION, bind, at(NOW + after)).unwrap()
        };
        if !(-400..=400).any(|after| signed_at(after).url == request.url) {
            let body = "<ErrorResponse><Error><Code>SignatureDoesNotMatch</Code></Error>\
                        </ErrorResponse>";
            return Ok(response(403, body));
        }
        Ok(response(200, &answer(self.arn)))
    }
}

fn response(status: u16, body: &str) -> Response {
    Response {
        status,
        body: body.as_bytes().to_vec().into(),
    }
}

/// Example 2 of the GetCallerIdentity API reference, for another ARN.
fn answer(arn: &str) -> String {
    format!(
        r#"<GetCallerIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <GetCallerIdentityResult>
    <Arn>{arn}</Arn>
    <UserId>ARO123EXAMPLE123:my-role-session-name</UserId>
    <Account>123456789012</Account>
  </GetCallerIdentityResult>
  <ResponseMetadata>
    <RequestId>01234567-89ab-cdef-0123-456789abcdef</RequestId>
  </ResponseMetadata>
</GetCallerIdentityResponse>
"#
    )
}

fn trusting(settings: &str) -> Organisation {
    try_trusting(settings).unwrap()
}

fn try_trusting(settings: &str) -> Result<Organisation, Error> {
    Organisation::from_toml(&format!("[[issuer]]\npreset = 'aws'\n{settings}"))
}

fn server() -> Verifier {
    Verifier::new(SERVER, Web::default())
}

/// A login for this server as it goes over the wire.
fn login(server: &Verifier) -> AwsLogin {
    let challenge = server.challenge(at(NOW)).unwrap();
    let login = AwsLogin::new(SERVER, &challenge, &credentials(), REGION, at(NOW)).unwrap();
    serde_json::from_str(&serde_json::to_string(&login).unwrap()).unwrap()
}

fn verify(settings: &str, arn: &'static str) -> Result<Verified, Error> {
    let server = server();
    server.verify_aws(&trusting(settings), &login(&server), &Sts::of(arn), at(NOW))
}

#[test]
fn a_role_and_a_user_become_links() {
    let verified = verify(ACCOUNT, ROLE).unwrap();
    assert_eq!(verified.expires_at, at(NOW + 3600));
    let [account, role] = verified.chain.links() else {
        panic!("{:?}", verified.chain)
    };
    assert_eq!(account.kind, Kind::Organisation);
    assert_eq!(account.subject, "123456789012");
    assert_eq!(account.attributes["partition"], "aws");
    assert_eq!(role.kind, Kind::Workload);
    let without_session = "arn:aws:sts::123456789012:assumed-role/my-role-name";
    assert_eq!(role.subject, without_session);
    assert_eq!(role.attributes["session"], "my-role-session-name");
    let id = "ARO123EXAMPLE123:my-role-session-name";
    assert_eq!(role.attributes["user_id"], id);
    for link in [account, role] {
        let Vouch::Issuer { iss, method, .. } = &link.vouch else {
            panic!("{link:?}")
        };
        assert_eq!(iss, "https://sts.amazonaws.com");
        assert_eq!(*method, Method::AwsSts);
    }

    let verified = verify(ACCOUNT, ALICE).unwrap();
    let user = &verified.chain.links()[1];
    assert_eq!((user.kind, user.subject.as_str()), (Kind::Workload, ALICE));
    assert!(!user.attributes.contains_key("session"));

    let day = format!("{ACCOUNT}\nlongest_lifetime_seconds = 86400");
    assert_eq!(verify(&day, ROLE).unwrap().expires_at, at(NOW + 86_400));
}

#[test]
fn the_evidence_is_the_url_that_was_sent() {
    let server = server();
    let login = login(&server);
    let url = serde_json::to_value(&login).unwrap()["url"].clone();
    let verified = server
        .verify_aws(&trusting(ACCOUNT), &login, &Sts::of(ROLE), at(NOW))
        .unwrap();
    let Vouch::Issuer {
        evidence_digest: digest,
        ..
    } = &verified.chain.links()[0].vouch
    else {
        panic!()
    };
    let url = url.as_str().unwrap();
    assert!(url.starts_with("https://sts.eu-west-1.amazonaws.com/?Action=GetCallerIdentity&"));
    assert_eq!(*digest, evidence_digest(url.as_bytes()));
}

#[test]
fn the_settings_say_which_account_and_which_role() {
    let check = |require: &str| {
        verify(&format!("require = {{ {require} }}"), ROLE).map(|v| v.chain.links().len())
    };
    for good in [
        "account = ['210987654321', '123456789012']",
        "arn = 'arn:aws:sts::123456789012:assumed-role/my-role-name/*'",
        "account = '123456789012', role = 'my-role-name'",
        "account = '123456789012', session = 'my-role-session-name'",
    ] {
        assert_eq!(check(good), Ok(2), "{good}");
    }
    for (bad, claim) in [
        ("account = '210987654321'", "account"),
        (
            "arn = 'arn:aws:sts::123456789012:assumed-role/my-role/*'",
            "arn",
        ),
        ("account = '123456789012', role = 'other'", "role"),
        ("account = '123456789012', user = 'my-role-name'", "user"),
    ] {
        assert_eq!(check(bad), Err(Error::Claim(claim.into())), "{bad}");
    }

    // AWS answers for every account there is.
    for bad in [
        "",
        "require = {}",
        "require = { role = 'my-role-name' }",
        "require = { account = '123456789012' }\nissuer = 'https://sts.amazonaws.com'",
        "require = { account = '123456789012' }\nalgorithms = ['ES256']",
        "require = { account = '123456789012' }\nsingle_use = false",
        "require = { account = '123456789012' }\njwks_url = 'https://a.example/'",
        "require = { account = '123456789012' }\njwks = '{\"keys\":[]}'",
        "require = { account = '123456789012' }\nkind = 'human'",
    ] {
        let result = try_trusting(bad);
        assert!(matches!(result, Err(Error::Settings(_))), "{bad}");
    }
}

#[test]
fn an_account_in_another_partition_is_another_account() {
    const CHINA: &str = "arn:aws-cn:sts::123456789012:assumed-role/my-role-name/s";
    let claim = |name: &str| Err(Error::Claim(name.into()));
    assert_eq!(verify(ACCOUNT, CHINA), claim("partition"));
    let named = "require = { account = '123456789012', partition = 'aws-cn' }";
    let verified = verify(named, CHINA).unwrap();
    let account = &verified.chain.links()[0];
    assert_eq!(account.attributes["partition"], "aws-cn");
    assert_eq!(verify(named, ROLE), claim("partition"));
}

#[test]
fn the_root_user_and_federated_users_are_refused() {
    for arn in [
        "arn:aws:iam::123456789012:root",
        "arn:aws:sts::123456789012:federated-user/my-federated-user-name",
    ] {
        let result = verify(ACCOUNT, arn);
        assert!(matches!(result, Err(Error::AwsProof(_))), "{arn}");
    }
}

/// This server puts its own name into the request, so AWS finds that the
/// signature was made for another one.
#[test]
fn a_proof_for_another_server_is_refused() {
    let server = server();
    let aws = Sts::of(ROLE);
    let challenge = server.challenge(at(NOW)).unwrap();
    let relayed = AwsLogin::new(
        "https://evil.example",
        &challenge,
        &credentials(),
        REGION,
        at(NOW),
    )
    .unwrap();
    let result = server.verify_aws(&trusting(ACCOUNT), &relayed, &aws, at(NOW));
    let why = Error::AwsProof("STS answered 403: SignatureDoesNotMatch".into());
    assert_eq!(result, Err(why.clone()));

    // Nor does another challenge fit a proof.
    let mut swapped = serde_json::to_value(login(&server)).unwrap();
    swapped["challenge"] = server.challenge(at(NOW)).unwrap().into();
    let swapped = serde_json::from_value(swapped).unwrap();
    let result = server.verify_aws(&trusting(ACCOUNT), &swapped, &aws, at(NOW));
    assert_eq!(result, Err(why));
    assert_eq!(aws.asked(), 2);
}

#[test]
fn a_proof_is_taken_once_and_for_five_minutes() {
    let server = server();
    let aws = Sts::of(ROLE);
    let who = trusting(ACCOUNT);
    let first = login(&server);
    let check = |login: &AwsLogin, after: i64| {
        server
            .verify_aws(&who, login, &aws, at(NOW + after))
            .map(|_| ())
    };
    assert_eq!(check(&first, 0), Ok(()));
    assert_eq!(check(&first, 1), Err(Error::Replayed));

    let second = login(&server);
    assert_eq!(check(&second, 300), Err(Error::Challenge));
    assert_eq!(check(&second, 299), Ok(()));

    // A new challenge does not help a proof with an old date.
    let old = |age: i64| {
        let challenge = server.challenge(at(NOW)).unwrap();
        let signed_at = at(NOW - age);
        AwsLogin::new(SERVER, &challenge, &credentials(), REGION, signed_at).unwrap()
    };
    assert_eq!(check(&old(300), 0), Ok(()));
    let Err(Error::AwsProof(why)) = check(&old(301), 0) else {
        panic!()
    };
    assert!(why.contains("more than 5 minutes"), "{why}");
}

/// Whatever a stranger sends, the server asks nobody but STS, and STS nothing
/// but who signed.
#[test]
fn nothing_is_sent_that_is_not_a_proof() {
    let server = server();
    let aws = Sts::of(ROLE);
    let who = trusting(ACCOUNT);
    let good = serde_json::to_value(login(&server)).unwrap();
    let url = good["url"].as_str().unwrap().to_string();
    let with = |name: &str, value: String| {
        let mut login = good.clone();
        login[name] = value.into();
        let login = serde_json::from_value(login).unwrap();
        server.verify_aws(&who, &login, &aws, at(NOW)).map(|_| ())
    };
    for bad in [
        url.replace("sts.eu-west-1.amazonaws.com", "evil.example"),
        url.replace("sts.eu-west-1.amazonaws.com", "169.254.169.254"),
        url.replace("sts.eu-west-1", "sts.s3-eu-west-1"),
        url.replace("https:", "http:"),
        url.replace("GetCallerIdentity", "GetSessionToken"),
        format!("{url}&Accept=application%2Fjson"),
        url.replace("%3Bx-crag-server-id", ""),
        url.replace("%3Bx-crag-challenge", "")
            .replace("x-crag-challenge%3B", ""),
        String::new(),
    ] {
        assert_ne!(bad, url);
        let result = with("url", bad.clone());
        assert!(matches!(result, Err(Error::AwsProof(_))), "{bad}");
    }
    let long = format!("{url}{}", "x".repeat(16 << 10));
    assert!(matches!(with("url", long), Err(Error::Malformed(_))));
    let elsewhere = Verifier::new(SERVER, Web::default());
    let foreign = elsewhere.challenge(at(NOW)).unwrap();
    assert_eq!(with("challenge", foreign), Err(Error::Challenge));

    // An organisation that trusts nobody at AWS.
    let nobody = Organisation::from_toml("").unwrap();
    let good: AwsLogin = serde_json::from_value(good).unwrap();
    let result = server.verify_aws(&nobody, &good, &aws, at(NOW));
    assert_eq!(result, Err(Error::Issuer));
    assert_eq!(aws.asked(), 0);
    assert!(server.verify_aws(&who, &good, &aws, at(NOW)).is_ok());
}

#[test]
fn trouble_at_aws_does_not_use_up_the_login() {
    let server = server();
    let aws = Sts::of(ROLE);
    let who = trusting(ACCOUNT);
    let login = login(&server);
    let check = || server.verify_aws(&who, &login, &aws, at(NOW));
    let instead = |answer| *aws.instead.lock().unwrap() = Some(answer);

    instead(Err(crag_aws::Error::Http("it did not answer".into())));
    assert_eq!(check(), Err(Error::Aws("it did not answer".into())));
    instead(Ok((503, answer(ROLE))));
    assert_eq!(check(), Err(Error::Aws("STS answered 503".into())));
    // An answer to another question is not one to this.
    for body in [String::new(), format!("<x>{}</x>", answer(ROLE))] {
        instead(Ok((200, body)));
        assert!(matches!(check(), Err(Error::AwsProof(_))));
    }
    assert!(check().is_ok());
}

/// AWS vouches by its answer alone. A token that names STS as its issuer is
/// not that, and no keys are looked for.
#[test]
fn a_token_that_names_sts_is_refused() {
    let web = Web::of("https://sts.amazonaws.com", &[&Key::es256("k")]);
    let server = Verifier::new(SERVER, web.clone());
    let token = Key::es256("k").token(&json!({
        "iss": "https://sts.amazonaws.com",
        "aud": SERVER,
        "account": "123456789012",
        "principal": ALICE,
        "iat": NOW,
        "exp": NOW + 60,
    }));
    let result = server.verify(&trusting(ACCOUNT), &token, at(NOW));
    assert_eq!(result, Err(Error::Issuer));
    assert_eq!(web.asked(), 0);
}
