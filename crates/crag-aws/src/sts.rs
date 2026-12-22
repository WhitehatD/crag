//! The AWS Security Token Service: proving who a caller is to someone else,
//! and exchanging a Kubernetes token for credentials.
//!
//! A proof takes three steps. The caller makes one with [`caller_identity`]
//! or [`caller_identity_url`] and hands it over. The server passes it through
//! [`check_caller_identity`] and sends it to AWS as it is. The server reads
//! AWS's answer with [`read_caller_identity`]. A server that leaves out either
//! of its two checks can be told it is talking to anyone.

use crate::http::authority;
use crate::sigv4::{decode, encode, is_signed, ALGORITHM};
use crate::{Credentials, Error, Request, Response, Signer};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use zeroize::Zeroizing;

const CALLER_IDENTITY: &str = "Action=GetCallerIdentity&Version=2011-06-15";
const FORM: &str = "application/x-www-form-urlencoded";

/// The URL of the STS endpoint of a region, in the region's own partition.
///
/// A region is two or more words and a number, such as `eu-west-1`. Any other
/// name is refused, because it can lead to a host that is not STS:
/// `sts.s3-us-west-2.amazonaws.com` is the S3 bucket named `sts`.
pub fn endpoint(region: &str) -> Result<String, Error> {
    let word = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_lowercase());
    let number = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit());
    let parts: Vec<&str> = region.split('-').collect();
    if !matches!(parts.as_slice(), [words @ .., last]
        if words.len() >= 2 && words.iter().all(|part| word(part)) && number(last))
    {
        return Err(Error::Request("not the name of an AWS region".into()));
    }
    let partitions = [
        ("cn-", "amazonaws.com.cn"),
        ("eusc-", "amazonaws.eu"),
        ("us-iso-", "c2s.ic.gov"),
        ("us-isob-", "sc2s.sgov.gov"),
        ("us-isof-", "csp.hci.ic.gov"),
        ("eu-isoe-", "cloud.adc-e.uk"),
    ];
    let domain = partitions
        .iter()
        .find(|(start, _)| region.starts_with(start))
        .map_or("amazonaws.com", |(_, domain)| domain);
    Ok(format!("https://sts.{region}.{domain}/"))
}

/// A signed `sts:GetCallerIdentity` request that is not sent: the caller hands
/// it to a server, the server forwards it to AWS, and AWS's answer tells the
/// server which account and role signed it. The server never holds a key.
///
/// The signature is in the headers. `bind` adds headers that are signed with
/// it; name the server the request is meant for there, or that server could
/// pass it on to another one that trusts the same proof.
///
/// STS takes the proof for 15 minutes after `at`, from whoever holds it. A
/// server that wants less has to check the date itself;
/// [`check_caller_identity`] allows 5 minutes.
pub fn caller_identity(
    credentials: &Credentials,
    region: &str,
    bind: &[(&str, &str)],
    at: SystemTime,
) -> Result<Request, Error> {
    let mut request = Request::new("POST", &endpoint(region)?)
        .header("Content-Type", FORM)
        .body(CALLER_IDENTITY.as_bytes());
    bind_headers(&mut request, bind)?;
    sts(credentials, region).sign(&mut request, at)?;
    Ok(request)
}

/// The same proof as a presigned URL. Whoever uses it sends a `GET` with the
/// headers of `bind`.
///
/// It too is good for 15 minutes after `at`. STS takes no other time: it
/// ignores `X-Amz-Expires`, so this function does not offer to set it.
pub fn caller_identity_url(
    credentials: &Credentials,
    region: &str,
    bind: &[(&str, &str)],
    at: SystemTime,
) -> Result<Request, Error> {
    let url = format!("{}?{CALLER_IDENTITY}", endpoint(region)?);
    let mut request = Request::new("GET", &url);
    bind_headers(&mut request, bind)?;
    sts(credentials, region).presign(&mut request, Duration::from_secs(900), at)?;
    Ok(request)
}

fn sts<'a>(credentials: &'a Credentials, region: &'a str) -> Signer<'a> {
    Signer {
        credentials,
        region,
        service: "sts",
    }
}

fn bind_headers(request: &mut Request, bind: &[(&str, &str)]) -> Result<(), Error> {
    for (name, value) in bind {
        if !can_bind(name) {
            return Err(Error::Request(format!(
                "the header {name} cannot bind it: use one that starts with x-"
            )));
        }
        request.headers.push((name.to_string(), value.to_string()));
    }
    Ok(())
}

/// Whether a header of this name can bind a proof. One the signature leaves
/// out, or that signing overwrites, would bind nothing.
fn can_bind(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    is_signed(name) && lower.starts_with("x-") && !lower.starts_with("x-amz")
}

/// What a proof carries besides `Host` and the headers that bind it: these
/// headers when it is a `POST`, these parameters when it is a URL.
const PROOF_HEADERS: [&str; 4] = [
    "authorization",
    "content-type",
    "x-amz-date",
    "x-amz-security-token",
];
const PROOF_QUERY: [&str; 9] = [
    "Action",
    "Version",
    "X-Amz-Algorithm",
    "X-Amz-Credential",
    "X-Amz-Date",
    "X-Amz-Expires",
    "X-Amz-Security-Token",
    "X-Amz-Signature",
    "X-Amz-SignedHeaders",
];

/// How far a proof's date may be from the server's clock.
const WINDOW: Duration = Duration::from_secs(5 * 60);

/// Checks a proof that someone sent, before the server forwards it to AWS.
/// `bind` is what the server demands: its own name, in the header where its
/// callers put it.
///
/// `Ok` means that the proof is a request [`caller_identity`] or
/// [`caller_identity_url`] makes, and nothing more:
///
/// - It asks for `GetCallerIdentity` alone. The answer to another action can
///   carry text the sender chose.
/// - Its URL is one [`endpoint`] gives, and a `Host` header agrees. Any other
///   host could be the sender's own.
/// - Each header of `bind` has the value given here and is listed among the
///   signed ones. A header added to someone else's proof after it was signed
///   is not.
/// - It has no header or parameter that a proof does not have, and none twice.
///   With an `Accept` of the sender's choice, STS would answer in JSON.
/// - It is dated within 5 minutes of `now`.
///
/// It does not mean that the signature is good: only AWS can tell. Send the
/// request as it is, through a [`Transport`](crate::Transport), and give the
/// answer to [`read_caller_identity`].
///
/// The same proof passes again until its time is over. A server that takes
/// each one once hands out a random value first and demands it in `bind` too.
pub fn check_caller_identity(
    proof: &Request,
    bind: &[(&str, &str)],
    now: SystemTime,
) -> Result<(), Error> {
    let no = |why: &str| Err(Error::Proof(why.into()));
    if bind.is_empty() || !bind.iter().all(|(name, _)| can_bind(name)) {
        return no("this server demands no header that could bind one to it");
    }
    let (url, query) = match proof.url.split_once('?') {
        Some((url, query)) => (url, Some(query)),
        None => (proof.url.as_str(), None),
    };
    let region = url
        .strip_prefix("https://sts.")
        .and_then(|rest| rest.split('.').next());
    if endpoint(region.unwrap_or_default()).ok().as_deref() != Some(url) {
        return no("its URL is not the STS endpoint of a region");
    }

    let demanded: Vec<(String, &str)> = bind
        .iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), *value))
        .collect();
    let mut known: Vec<&str> = demanded.iter().map(|(name, _)| name.as_str()).collect();
    known.push("host");
    if query.is_none() {
        known.extend(PROOF_HEADERS);
    }
    let headers = proof.headers.iter();
    let headers = headers.map(|(name, value)| (name.to_ascii_lowercase(), value.as_str()));
    let Some(headers) = once(headers, &known) else {
        return no("it has a header that is not part of one, or has one twice");
    };
    let host = authority(url).map(|(_, host)| host);
    if headers.contains_key("host") && headers.get("host").copied() != host {
        return no("its Host is not the host of its URL");
    }

    let (asks_who, signed, date) = if let Some(query) = query {
        let pairs = query.split('&');
        let pairs = pairs.map(|pair| pair.split_once('=').unwrap_or((pair, "")));
        let Some(query) = once(pairs.map(|(n, v)| (n.to_string(), v)), &PROOF_QUERY) else {
            return no("its URL has a parameter that is not part of one, or has one twice");
        };
        // A value written in any other way could be read in another way.
        let plain = |value: &&str| encode(decode(value), false) == **value;
        let is = |name: &str, value: &str| query.get(name) == Some(&value);
        let asks_who = proof.method == "GET"
            && proof.body.is_empty()
            && query.values().all(plain)
            && is("Action", "GetCallerIdentity")
            && is("Version", "2011-06-15")
            && is("X-Amz-Algorithm", ALGORITHM);
        let signed = query.get("X-Amz-SignedHeaders").map(|list| decode(list));
        let signed = signed.and_then(|list| String::from_utf8(list).ok());
        (asks_who, signed, query.get("X-Amz-Date").copied())
    } else {
        let asks_who = proof.method == "POST"
            && proof.body == CALLER_IDENTITY.as_bytes()
            && headers.get("content-type") == Some(&FORM);
        let signed = headers.get("authorization").copied();
        let signed = signed.and_then(signed_headers).map(str::to_string);
        (asks_who, signed, headers.get("x-amz-date").copied())
    };
    if !asks_who {
        return no("it does not ask for GetCallerIdentity and nothing else");
    }
    let signed = signed.unwrap_or_default();
    let signed: Vec<&str> = signed.split(';').collect();
    for (name, value) in &demanded {
        if headers.get(name) != Some(value) || !signed.contains(&name.as_str()) {
            return no("it was not signed for this server");
        }
    }
    let Some(date) = date.and_then(read_stamp) else {
        return no("it has no date");
    };
    let apart = now
        .duration_since(date)
        .unwrap_or_else(|ahead| ahead.duration());
    if apart > WINDOW {
        return no("it is dated more than 5 minutes from now");
    }
    Ok(())
}

/// The pairs by name; `None` when a name is not in `known` or comes twice, or
/// a value could end a header line early.
fn once<'a>(
    pairs: impl Iterator<Item = (String, &'a str)>,
    known: &[&str],
) -> Option<BTreeMap<String, &'a str>> {
    let mut found = BTreeMap::new();
    for (name, value) in pairs {
        let odd = !known.contains(&name.as_str()) || value.bytes().any(|c| c.is_ascii_control());
        if odd || found.insert(name, value).is_some() {
            return None;
        }
    }
    Some(found)
}

/// The names in an `Authorization` header, which has to be written exactly as
/// [`Signer::sign`] writes it: AWS then reads the same names.
fn signed_headers(authorization: &str) -> Option<&str> {
    let rest = authorization.strip_prefix(ALGORITHM)?;
    let rest = rest.strip_prefix(" Credential=")?;
    let (credential, rest) = rest.split_once(", SignedHeaders=")?;
    let (names, signature) = rest.split_once(", Signature=")?;
    let plain = |text: &str| !text.contains([' ', ',', '=']);
    (plain(credential) && plain(names) && plain(signature)).then_some(names)
}

/// The time in `X-Amz-Date`: `20150830T123600Z`.
fn read_stamp(text: &str) -> Option<SystemTime> {
    if text.len() != 16 || !text.is_ascii() {
        return None;
    }
    let (year, month, day_and_hour) = (&text[..4], &text[4..6], &text[6..11]);
    let (minute, second) = (&text[11..13], &text[13..]);
    read_time(&format!("{year}-{month}-{day_and_hour}:{minute}:{second}"))
}

/// Who signed a proof, in AWS's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerIdentity {
    pub account: String,
    /// `arn:aws:iam::123456789012:user/Alice`, or for a role
    /// `arn:aws:sts::123456789012:assumed-role/NAME/SESSION`. Whoever assumed
    /// the role chose the session's name.
    pub arn: String,
    pub user_id: String,
}

/// Reads STS's answer to a proof that [`check_caller_identity`] let through.
///
/// The answer has to be a `GetCallerIdentityResponse` from its first tag to
/// its last. One that only contains such a thing may be the answer to another
/// question, quoting the sender.
pub fn read_caller_identity(response: &Response) -> Result<CallerIdentity, Error> {
    let xml = answer(response).map_err(Error::Proof)?;
    let found = root(xml, "GetCallerIdentityResponse").and_then(|xml| {
        let xml = element(xml, "GetCallerIdentityResult")?;
        let get = |name| element(xml, name).map(str::to_string);
        Some(CallerIdentity {
            account: get("Account")?,
            arn: get("Arn")?,
            user_id: get("UserId")?,
        })
    });
    found.ok_or_else(|| Error::Proof("STS did not say who signed it".into()))
}

/// The unsigned request that exchanges a web identity token for a role's
/// credentials. Without a region it goes to the global endpoint.
pub(crate) fn assume_role_with_web_identity(
    region: Option<&str>,
    role_arn: &str,
    session: &str,
    token: &str,
) -> Result<Request, Error> {
    let url = match region {
        Some(region) => endpoint(region)?,
        None => "https://sts.amazonaws.com/".to_string(),
    };
    let mut request = Request::new("POST", &url).header("Content-Type", FORM);
    let token = Zeroizing::new(encode(token, false));
    let form = Zeroizing::new(format!(
        "Action=AssumeRoleWithWebIdentity&Version=2011-06-15\
         &RoleArn={}&RoleSessionName={}&WebIdentityToken={}",
        encode(role_arn, false),
        encode(session, false),
        *token,
    ));
    request.body = form.as_bytes().to_vec();
    Ok(request)
}

/// The XML of an STS answer, or the reason STS gives for not having one.
fn answer(response: &Response) -> Result<&str, String> {
    let text = std::str::from_utf8(&response.body).unwrap_or_default();
    if response.status != 200 {
        let code = element(text, "Code").filter(|c| c.bytes().all(|c| c.is_ascii_alphanumeric()));
        let code = code.unwrap_or("no reason given");
        return Err(format!("STS answered {}: {code}", response.status));
    }
    Ok(text)
}

/// The credentials in an STS answer, or why there are none.
pub(crate) fn read_credentials(response: &Response) -> Result<Credentials, String> {
    let found = element(answer(response)?, "Credentials").and_then(|xml| {
        Some(Credentials::new(
            element(xml, "AccessKeyId")?,
            element(xml, "SecretAccessKey")?,
            Some(element(xml, "SessionToken")?),
            Some(read_time(element(xml, "Expiration")?)?),
        ))
    });
    found.ok_or_else(|| "STS answered without credentials".into())
}

/// What is inside the element that is the whole document.
fn root<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let xml = xml.trim();
    let xml = match xml.strip_prefix("<?xml ") {
        Some(rest) => rest.split_once("?>")?.1.trim_start(),
        None => xml,
    };
    let rest = xml.strip_prefix('<')?.strip_prefix(name)?;
    let (attributes, inside) = rest.split_once('>')?;
    let named = attributes.is_empty() || attributes.starts_with(' ');
    let inside = inside.strip_suffix('>')?.strip_suffix(name)?;
    inside.strip_suffix("</").filter(|_| named)
}

/// The text of the first element of this name. The few read here hold base64,
/// a date or a name, which XML does not escape; one that is escaped is `None`.
fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    let (inside, _) = rest.split_once(&format!("</{name}>"))?;
    let inside = inside.trim();
    (!inside.is_empty() && !inside.contains('&')).then_some(inside)
}

/// A time as every AWS credential source writes it: `2026-01-02T03:04:05Z`.
///
/// One before 1970, or later than this system can count, is `None`. The
/// conversion the `time` crate has would panic on some of those.
pub(crate) fn read_time(text: &str) -> Option<SystemTime> {
    let seconds = OffsetDateTime::parse(text, &Rfc3339).ok()?.unix_timestamp();
    let since_1970 = Duration::from_secs(seconds.try_into().ok()?);
    SystemTime::UNIX_EPOCH.checked_add(since_1970)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> SystemTime {
        read_time("2015-08-30T12:36:00Z").unwrap()
    }

    fn creds() -> Credentials {
        Credentials::new("AKIDEXAMPLE", "secret", Some("to/ken="), None)
    }

    #[test]
    fn each_partition_has_its_own_endpoint() {
        for (region, url) in [
            ("us-east-1", "https://sts.us-east-1.amazonaws.com/"),
            ("us-gov-west-1", "https://sts.us-gov-west-1.amazonaws.com/"),
            ("cn-north-1", "https://sts.cn-north-1.amazonaws.com.cn/"),
            ("eusc-de-east-1", "https://sts.eusc-de-east-1.amazonaws.eu/"),
            ("us-iso-east-1", "https://sts.us-iso-east-1.c2s.ic.gov/"),
        ] {
            assert_eq!(endpoint(region).unwrap(), url);
        }
        for bad in ["", "evil.example/", "us-east-1.evil", "x@y", "US-EAST-1"] {
            assert!(endpoint(bad).is_err(), "{bad}");
        }
        // Hosts of the S3 bucket named `sts`, which someone else owns.
        for bucket in ["s3", "s3-us-west-2", "s3-website-us-east-1"] {
            assert!(endpoint(bucket).is_err(), "{bucket}");
        }
        for bad in ["us", "us-1", "us-east", "us-east-", "-east-1", "us--1"] {
            assert!(endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_captured_identity_is_bound_to_the_server_it_names() {
        let bind = [("X-Crag-Server", "crag.example")];
        let request = caller_identity(&creds(), "eu-west-1", &bind, now()).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.url, "https://sts.eu-west-1.amazonaws.com/");
        assert_eq!(request.body, CALLER_IDENTITY.as_bytes());
        let (_, authorization) = request.headers.last().unwrap();
        assert!(authorization.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/eu-west-1/sts/aws4_request, \
             SignedHeaders=content-type;host;x-amz-date;x-amz-security-token;x-crag-server, "
        ));

        let request = caller_identity_url(&creds(), "eu-west-1", &bind, now()).unwrap();
        assert_eq!(request.method, "GET");
        assert!(request.url.starts_with(
            "https://sts.eu-west-1.amazonaws.com/?Action=GetCallerIdentity&Version=2011-06-15&"
        ));
        assert!(request.url.contains("&X-Amz-Security-Token=to%2Fken%3D&"));
        assert!(request.url.contains("&X-Amz-Expires=900&"));
        assert!(request
            .url
            .contains("&X-Amz-SignedHeaders=host%3Bx-crag-server&"));
    }

    #[test]
    fn a_header_that_would_bind_nothing_is_refused() {
        for name in ["User-Agent", "Host", "X-Amz-Date", "x-amzn-trace-id", ""] {
            assert!(caller_identity(&creds(), "eu-west-1", &[(name, "x")], now()).is_err());
        }
    }

    const HERE: [(&str, &str); 1] = [("X-Crag-Server", "crag.example")];

    /// A proof for this server in each form: in the headers and as a URL.
    fn proofs(bind: &[(&str, &str)]) -> [Request; 2] {
        [
            caller_identity(&creds(), "eu-west-1", bind, now()).unwrap(),
            caller_identity_url(&creds(), "eu-west-1", bind, now()).unwrap(),
        ]
    }

    fn refusal(proof: &Request) -> String {
        match check_caller_identity(proof, &HERE, now()) {
            Err(Error::Proof(why)) => why,
            other => panic!("{other:?} for {proof:?}"),
        }
    }

    #[test]
    fn a_proof_for_this_server_passes_for_five_minutes() {
        for mut proof in proofs(&HERE) {
            let check = |proof: &Request, time: &str| {
                check_caller_identity(proof, &HERE, read_time(time).unwrap()).is_ok()
            };
            assert!(check(&proof, "2015-08-30T12:36:00Z"));
            assert!(check(&proof, "2015-08-30T12:41:00Z"));
            assert!(!check(&proof, "2015-08-30T12:41:01Z"));
            assert!(check(&proof, "2015-08-30T12:31:00Z"));
            assert!(!check(&proof, "2015-08-30T12:30:59Z"));
            // As it may arrive: without its Host, names in another case.
            proof.headers.retain(|(name, _)| name != "Host");
            for (name, _) in &mut proof.headers {
                *name = name.to_uppercase();
            }
            assert!(check(&proof, "2015-08-30T12:36:00Z"));
        }
        // A server that demands nothing would take a proof made for anyone.
        for proof in proofs(&[]) {
            assert!(check_caller_identity(&proof, &[], now()).is_err());
            assert!(check_caller_identity(&proof, &[("Host", "x")], now()).is_err());
        }
        // A value the server handed out is demanded in the same way.
        let both = [HERE[0], ("X-Crag-Nonce", "n1")];
        for proof in proofs(&both) {
            assert!(check_caller_identity(&proof, &both, now()).is_ok());
            assert!(
                check_caller_identity(&proof, &[both[0], ("X-Crag-Nonce", "n2")], now()).is_err()
            );
        }
    }

    #[test]
    fn a_proof_made_for_someone_else_is_refused() {
        for mut proof in proofs(&[("X-Crag-Server", "evil.example")]) {
            assert!(refusal(&proof).contains("not signed for this server"));
            // Beside the signed value, or in its place.
            let (name, value) = (HERE[0].0.to_string(), HERE[0].1.to_string());
            proof.headers.push((name.clone(), value.clone()));
            assert!(refusal(&proof).contains("has one twice"));
        }
        // Signed without a name; this server's is added afterwards.
        for proof in proofs(&[]) {
            assert!(refusal(&proof).contains("not signed for this server"));
            let mut proof = proof.clone().header(HERE[0].0, HERE[0].1);
            assert!(refusal(&proof).contains("not signed for this server"));
            // And in a second list of signed names, before the one AWS reads.
            for (_, value) in &mut proof.headers {
                *value = value.replace(
                    "SignedHeaders=",
                    "SignedHeaders=x-crag-server;x, SignedHeaders=",
                );
            }
            assert!(refusal(&proof).contains("not signed for this server"));
        }
    }

    #[test]
    fn a_proof_that_could_mislead_aws_or_reach_someone_else_is_refused() {
        let [posted, url] = proofs(&HERE);
        type Change = fn(&mut Request);
        fn set(proof: &mut Request, name: &str, change: impl Fn(&str) -> String) {
            let mut headers = proof.headers.iter_mut();
            let (_, value) = headers.find(|(n, _)| n == name).unwrap();
            *value = change(value);
        }
        fn accept_json(proof: &mut Request) {
            proof
                .headers
                .push(("accept".into(), "application/json".into()));
        }
        fn host(proof: &mut Request) {
            set(proof, "Host", |_| "evil.example".into());
        }
        fn elsewhere(proof: &mut Request) {
            proof.url = proof
                .url
                .replace("amazonaws.com", "amazonaws.com.evil.example");
        }
        fn bucket(proof: &mut Request) {
            proof.url = proof.url.replace("eu-west-1.a", "s3-eu-west-1.a");
        }
        fn user(proof: &mut Request) {
            proof.url = proof
                .url
                .replace("amazonaws.com/", "amazonaws.com@evil.example/");
        }
        fn plain_http(proof: &mut Request) {
            proof.url = proof.url.replace("https:", "http:");
        }
        let both: [(Change, &str); 6] = [
            (accept_json, "a header that is not part"),
            (host, "its Host"),
            (elsewhere, "not the STS endpoint"),
            (bucket, "not the STS endpoint"),
            (user, "not the STS endpoint"),
            (plain_http, "not the STS endpoint"),
        ];
        let in_headers: [(Change, &str); 10] = [
            (
                |p| p.body = b"Action=AssumeRoleWithWebIdentity&Version=2011-06-15".to_vec(),
                "does not ask",
            ),
            (|p| p.body.extend(b"&Action=AssumeRole"), "does not ask"),
            (|p| p.body.clear(), "does not ask"),
            (|p| p.method = "GET".into(), "does not ask"),
            (
                |p| set(p, "Content-Type", |_| "application/json".into()),
                "does not ask",
            ),
            (
                |p| p.url.push_str("?Action=AssumeRole"),
                "a header that is not part",
            ),
            (|p| p.url.push('x'), "not the STS endpoint"),
            (
                |p| set(p, "X-Amz-Date", |_| "Sun, 30 Aug 2015".into()),
                "no date",
            ),
            (
                |p| p.headers.retain(|(name, _)| name != "X-Amz-Date"),
                "no date",
            ),
            (
                |p| {
                    set(p, "X-Amz-Security-Token", |t| {
                        format!("{t}\r\nAccept: a/json")
                    })
                },
                "a header that is not part",
            ),
        ];
        let in_url: [(Change, &str); 9] = [
            (
                |p| {
                    p.url = p
                        .url
                        .replace("GetCallerIdentity", "AssumeRoleWithWebIdentity")
                },
                "does not ask",
            ),
            (|p| p.url.push_str("&Action=AssumeRole"), "has one twice"),
            (
                |p| p.url.push_str("&%41ction=AssumeRole"),
                "a parameter that is not part",
            ),
            (
                |p| p.url.push_str("&WebIdentityToken=x"),
                "a parameter that is not part",
            ),
            (|p| p.url.push_str(";Action=AssumeRole"), "does not ask"),
            (|p| p.url.push_str("#x"), "does not ask"),
            (|p| p.method = "POST".into(), "does not ask"),
            (|p| p.body = b"Action=AssumeRole".to_vec(), "does not ask"),
            (
                |p| p.url = p.url.replace("&X-Amz-Date=2015", "&X-Amz-Date=2014"),
                "more than 5 minutes",
            ),
        ];
        let posted = both.iter().chain(&in_headers).map(|case| (&posted, case));
        let url = both.iter().chain(&in_url).map(|case| (&url, case));
        for (i, (good, (change, says))) in posted.chain(url).enumerate() {
            let mut proof = good.clone();
            change(&mut proof);
            let why = refusal(&proof);
            assert!(why.contains(says), "case {i}: {why}");
        }
    }

    fn answer(status: u16, body: &str) -> Response {
        Response {
            status,
            body: Zeroizing::new(body.as_bytes().to_vec()),
        }
    }

    /// The sample answer of the GetCallerIdentity API reference.
    const ALICE: &str = r#"<GetCallerIdentityResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/">
  <GetCallerIdentityResult>
  <Arn>arn:aws:iam::123456789012:user/Alice</Arn>
  <UserId>AIDACKCEVSQ6C2EXAMPLE</UserId>
  <Account>123456789012</Account>
  </GetCallerIdentityResult>
  <ResponseMetadata>
    <RequestId>01234567-89ab-cdef-0123-456789abcdef</RequestId>
  </ResponseMetadata>
</GetCallerIdentityResponse>
"#;

    #[test]
    fn an_identity_is_read_from_the_documented_answer() {
        let alice = CallerIdentity {
            account: "123456789012".into(),
            arn: "arn:aws:iam::123456789012:user/Alice".into(),
            user_id: "AIDACKCEVSQ6C2EXAMPLE".into(),
        };
        let declared = format!("<?xml version=\"1.0\"?>\n{ALICE}");
        for body in [ALICE, &declared] {
            assert_eq!(read_caller_identity(&answer(200, body)).unwrap(), alice);
        }
    }

    /// STS quotes the subject of a web identity token in its answer, so
    /// whoever writes the token can put Alice there.
    #[test]
    fn an_identity_quoted_in_another_answer_is_not_one() {
        let subject = "SubjectFromWebIdentityToken";
        let result = "AssumeRoleWithWebIdentityResult";
        for body in [
            format!("{{\"{result}\":{{\"{subject}\":\"{ALICE}\"}}}}"),
            format!("<{result}><{subject}>{ALICE}</{subject}></{result}>"),
            ALICE.replace("GetCallerIdentityResponse", "GetCallerIdentityResponses"),
            format!("{ALICE}<more/>"),
            ALICE.replace("Alice", "Al&#105;ce"),
            ALICE.replace("Account>", "Other>"),
            String::new(),
        ] {
            assert!(read_caller_identity(&answer(200, &body)).is_err(), "{body}");
        }
        let refused =
            "<ErrorResponse><Error><Code>InvalidClientTokenId</Code></Error></ErrorResponse>";
        let why = read_caller_identity(&answer(403, refused)).unwrap_err();
        assert!(why.to_string().contains("403: InvalidClientTokenId"));
        assert!(read_caller_identity(&answer(500, ALICE)).is_err());
    }

    /// Year 1 is what Go writes for a time nobody set. Windows counts from
    /// 1601.
    #[test]
    fn a_time_the_system_cannot_count_is_none() {
        let one = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        assert_eq!(read_time("1970-01-01T00:00:01Z"), Some(one));
        for text in ["0001-01-01T00:00:00Z", "1969-12-31T23:59:59Z", "soon", ""] {
            assert_eq!(read_time(text), None, "{text}");
        }
    }

    /// The sample answer of the AssumeRoleWithWebIdentity API reference.
    #[test]
    fn credentials_are_read_from_the_documented_answer() {
        let sample = "<AssumeRoleWithWebIdentityResponse \
            xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\">\
            <AssumeRoleWithWebIdentityResult><Credentials>\
            <SessionToken>AQoDYXdzEE0a8ANXXXXXXXXNO1ewxE5TijQyp+IEXAMPLE</SessionToken>\
            <SecretAccessKey>wJalrXUtnFEMI/K7MDENG/bPxRfiCYzEXAMPLEKEY</SecretAccessKey>\
            <Expiration>2014-10-24T23:00:23Z</Expiration>\
            <AccessKeyId>ASgeIAIOSFODNN7EXAMPLE</AccessKeyId></Credentials>\
            </AssumeRoleWithWebIdentityResult></AssumeRoleWithWebIdentityResponse>";
        let creds = read_credentials(&answer(200, sample)).unwrap();
        assert_eq!(creds.access_key_id(), "ASgeIAIOSFODNN7EXAMPLE");
        assert_eq!(creds.expires_at(), read_time("2014-10-24T23:00:23Z"));

        let refused = "<ErrorResponse><Error><Type>Sender</Type>\
            <Code>ExpiredTokenException</Code><Message>Token expired</Message>\
            </Error></ErrorResponse>";
        assert_eq!(
            read_credentials(&answer(400, refused)).unwrap_err(),
            "STS answered 400: ExpiredTokenException"
        );
        for body in ["", "<Credentials></Credentials>", "<html>"] {
            assert!(read_credentials(&answer(200, body)).is_err());
        }
    }
}
