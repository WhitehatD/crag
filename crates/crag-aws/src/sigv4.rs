//! AWS Signature Version 4.
//!
//! <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html>

use crate::http::authority;
use crate::{Credentials, Error, Request};
use crag_crypto::encoding::hex;
use crag_crypto::{hmac_sha256, sha256, Message};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};
use time::OffsetDateTime;
use zeroize::Zeroizing;

/// Signs requests to one service in one region.
///
/// Every header the request has is signed, apart from the few that proxies
/// and clients rewrite: `connection`, `expect`, `transfer-encoding`,
/// `user-agent` and `x-amzn-trace-id`.
#[derive(Clone, Copy, Debug)]
pub struct Signer<'a> {
    pub credentials: &'a Credentials,
    pub region: &'a str,
    /// The service's signing name, such as `kms`, `sts` or `s3`.
    pub service: &'a str,
}

/// What differs between services.
#[derive(Clone, Copy)]
struct Rules {
    /// Dot segments and repeated slashes are resolved before signing.
    normalize_path: bool,
    /// The path, already encoded for the wire, is encoded once more.
    encode_path_twice: bool,
    /// The body's hash is sent as a header as well as signed.
    body_hash_header: bool,
    /// The body of a presigned request is left out of the signature.
    presign_without_body: bool,
}

impl Rules {
    /// Every service but S3 follows one rule. S3 signs a key as it is named.
    fn of(service: &str) -> Rules {
        let s3 = service == "s3";
        Rules {
            normalize_path: !s3,
            encode_path_twice: !s3,
            body_hash_header: s3,
            presign_without_body: s3,
        }
    }
}

pub(crate) const ALGORITHM: &str = "AWS4-HMAC-SHA256";

const NOT_SIGNED: [&str; 5] = [
    "connection",
    "expect",
    "transfer-encoding",
    "user-agent",
    "x-amzn-trace-id",
];

/// Whether a header of this name takes part in the signature.
pub(crate) fn is_signed(name: &str) -> bool {
    !NOT_SIGNED.contains(&name.to_ascii_lowercase().as_str())
}

/// The headers this module writes. Any the request already has are replaced,
/// so signing a request again signs it afresh.
const WRITTEN: [&str; 5] = [
    "authorization",
    "host",
    "x-amz-content-sha256",
    "x-amz-date",
    "x-amz-security-token",
];

impl Signer<'_> {
    /// Signs the request in its headers: adds `Host`, `X-Amz-Date`,
    /// `X-Amz-Security-Token` for temporary credentials and `Authorization`.
    /// Most services accept it for 5 minutes after `at`, and STS for 15.
    pub fn sign(&self, request: &mut Request, at: SystemTime) -> Result<(), Error> {
        self.sign_by(Rules::of(self.service), request, at)
            .map(|_| ())
    }

    /// Signs the request in its URL, which then works by itself until
    /// `expires` has passed, 7 days at most. Headers the request has are
    /// signed too, and whoever uses the URL must send them.
    pub fn presign(
        &self,
        request: &mut Request,
        expires: Duration,
        at: SystemTime,
    ) -> Result<(), Error> {
        self.presign_by(Rules::of(self.service), request, expires, at)
            .map(|_| ())
    }

    /// Signs in the headers and returns the canonical request.
    fn sign_by(
        &self,
        rules: Rules,
        request: &mut Request,
        at: SystemTime,
    ) -> Result<String, Error> {
        let stamp = Stamp::new(self, at)?;
        let body_hash = hex(&sha256(Message::external(&request.body)));
        let mut add = vec![("X-Amz-Date", stamp.time.clone())];
        if rules.body_hash_header {
            add.push(("X-Amz-Content-Sha256", body_hash.clone()));
        }
        if let Some(token) = &self.credentials.session_token {
            add.push(("X-Amz-Security-Token", token.to_string()));
        }
        set_headers(request, add)?;

        let headers = Headers::of(&request.headers)?;
        let query = join_query(query_pairs(&request.url));
        let canonical = canonical_request(rules, request, &query, &headers, &body_hash);
        let authorization = format!(
            "{ALGORITHM} Credential={}/{}, SignedHeaders={}, Signature={}",
            self.credentials.access_key_id(),
            stamp.scope,
            headers.names,
            self.signature(&stamp, &canonical),
        );
        request
            .headers
            .push(("Authorization".into(), authorization));
        Ok(canonical)
    }

    /// Signs in the URL and returns the canonical request.
    fn presign_by(
        &self,
        rules: Rules,
        request: &mut Request,
        expires: Duration,
        at: SystemTime,
    ) -> Result<String, Error> {
        if !(1..=604_800).contains(&expires.as_secs()) {
            return bad("a presigned URL lasts from 1 second to 7 days");
        }
        let stamp = Stamp::new(self, at)?;
        set_headers(request, Vec::new())?;
        let headers = Headers::of(&request.headers)?;
        let body_hash = if rules.presign_without_body {
            "UNSIGNED-PAYLOAD".to_string()
        } else {
            hex(&sha256(Message::external(&request.body)))
        };

        let credential = format!("{}/{}", self.credentials.access_key_id(), stamp.scope);
        let mut pairs = query_pairs(&request.url);
        if pairs.iter().any(|(name, _)| name.starts_with("X-Amz-")) {
            return bad("its URL is already signed");
        }
        let mut add = |name: &str, value: &str| pairs.push((name.into(), encode(value, false)));
        add("X-Amz-Algorithm", ALGORITHM);
        add("X-Amz-Credential", &credential);
        add("X-Amz-Date", &stamp.time);
        add("X-Amz-Expires", &expires.as_secs().to_string());
        add("X-Amz-SignedHeaders", &headers.names);
        if let Some(token) = &self.credentials.session_token {
            add("X-Amz-Security-Token", token);
        }
        let query = join_query(pairs);
        let canonical = canonical_request(rules, request, &query, &headers, &body_hash);
        let signature = self.signature(&stamp, &canonical);
        let bare = request.url.split('?').next().unwrap_or_default();
        request.url = format!("{bare}?{query}&X-Amz-Signature={signature}");
        Ok(canonical)
    }

    fn signature(&self, stamp: &Stamp, canonical: &str) -> String {
        let hmac = |key: &[u8], text: &str| {
            Zeroizing::new(hmac_sha256(key, Message::external(text.as_bytes())))
        };
        let secret = &self.credentials.secret_access_key;
        let secret = Zeroizing::new(["AWS4", secret].concat());
        let key = hmac(secret.as_bytes(), &stamp.time[..8]);
        let key = hmac(&*key, self.region);
        let key = hmac(&*key, self.service);
        let key = hmac(&*key, "aws4_request");
        hex(&*hmac(&*key, &stamp.string_to_sign(canonical)))
    }
}

fn canonical_request(
    rules: Rules,
    request: &Request,
    query: &str,
    headers: &Headers,
    body_hash: &str,
) -> String {
    let path = canonical_path(&request.url, rules);
    let Headers { names, lines } = headers;
    format!(
        "{}\n{path}\n{query}\n{lines}\n{names}\n{body_hash}",
        request.method
    )
}

fn bad<T>(why: &str) -> Result<T, Error> {
    Err(Error::Request(why.into()))
}

/// The time of a signature and what it is good for.
struct Stamp {
    /// `20150830T123600Z`
    time: String,
    /// `20150830/us-east-1/service/aws4_request`
    scope: String,
}

impl Stamp {
    fn new(signer: &Signer<'_>, at: SystemTime) -> Result<Stamp, Error> {
        for (what, name) in [("region", signer.region), ("service", signer.service)] {
            let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
            if name.is_empty() || !name.bytes().all(plain) {
                return bad(&format!("the {what} is not a lower-case AWS name"));
            }
        }
        let id = signer.credentials.access_key_id();
        if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return bad("the access key id is malformed");
        }
        let t = OffsetDateTime::from(at);
        let (year, month, day) = (t.year(), u8::from(t.month()), t.day());
        let (hour, minute, second) = t.to_hms();
        let time = format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z");
        let scope = format!(
            "{}/{}/{}/aws4_request",
            &time[..8],
            signer.region,
            signer.service
        );
        Ok(Stamp { time, scope })
    }

    fn string_to_sign(&self, canonical: &str) -> String {
        let hash = hex(&sha256(Message::external(canonical.as_bytes())));
        format!("{ALGORITHM}\n{}\n{}\n{hash}", self.time, self.scope)
    }
}

/// Replaces the headers this module writes: `Host` from the URL, so what is
/// signed is where the request goes, then `add`.
fn set_headers(request: &mut Request, add: Vec<(&str, String)>) -> Result<(), Error> {
    let host = match authority(&request.url) {
        Some(("https" | "http", host)) if !host.is_empty() && !host.contains('@') => host,
        _ => return bad("its URL is not http or https with a plain host"),
    };
    if request.url.contains('#') || request.url.bytes().any(|c| c.is_ascii_control()) {
        return bad("its URL has a fragment or a control character");
    }
    let host = host.to_string();
    request
        .headers
        .retain(|(name, _)| !WRITTEN.contains(&name.to_ascii_lowercase().as_str()));
    request.headers.insert(0, ("Host".into(), host));
    request
        .headers
        .extend(add.into_iter().map(|(name, value)| (name.into(), value)));
    Ok(())
}

/// The signed headers as the signature covers them.
struct Headers {
    /// Their lower-case names, sorted and joined by `;`.
    names: String,
    /// A `name:value` line for each. A repeated header is one line, its
    /// values joined by commas.
    lines: String,
}

impl Headers {
    fn of(headers: &[(String, String)]) -> Result<Headers, Error> {
        let mut sorted: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, value) in headers {
            let token = |c: u8| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c);
            if name.is_empty() || !name.bytes().all(token) {
                return bad("a header's name is not a valid one");
            }
            if value.bytes().any(|c| c.is_ascii_control() && c != b'\t') {
                return bad(&format!("the header {name} has a control character"));
            }
            if is_signed(name) {
                let words: Vec<&str> = value.split_ascii_whitespace().collect();
                sorted
                    .entry(name.to_ascii_lowercase())
                    .or_default()
                    .push(words.join(" "));
            }
        }
        let names: Vec<&str> = sorted.keys().map(String::as_str).collect();
        let line = |(name, values): (_, &Vec<String>)| format!("{name}:{}\n", values.join(","));
        Ok(Headers {
            names: names.join(";"),
            lines: sorted.iter().map(line).collect(),
        })
    }
}

fn canonical_path(url: &str, rules: Rules) -> String {
    let (_, rest) = url.split_once("://").unwrap_or_default();
    let path = rest.split('?').next().unwrap_or_default();
    let path = path.find('/').map_or("/", |at| &path[at..]);
    let path = if rules.normalize_path {
        normalize(path)
    } else {
        path.to_string()
    };
    if rules.encode_path_twice {
        encode(&path, true)
    } else {
        path
    }
}

/// Resolves `.` and `..` and drops repeated slashes (RFC 3986, 5.2.4).
fn normalize(path: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                kept.pop();
            }
            name => kept.push(name),
        }
    }
    let end = if !kept.is_empty() && path.ends_with('/') {
        "/"
    } else {
        ""
    };
    format!("/{}{end}", kept.join("/"))
}

/// The query's pairs, each name and value in the one encoding AWS signs.
fn query_pairs(url: &str) -> Vec<(String, String)> {
    let query = url.split_once('?').map_or("", |(_, query)| query);
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (encode(decode(name), false), encode(decode(value), false))
        })
        .collect()
}

fn join_query(mut pairs: Vec<(String, String)>) -> String {
    pairs.sort();
    let pairs: Vec<String> = pairs.iter().map(|(n, v)| format!("{n}={v}")).collect();
    pairs.join("&")
}

/// Percent-encodes everything but letters, digits and `-._~`, and `/` when
/// the text is a path.
pub(crate) fn encode(text: impl AsRef<[u8]>, path: bool) -> String {
    let mut out = String::new();
    for &c in text.as_ref() {
        if c.is_ascii_alphanumeric() || b"-._~".contains(&c) || (path && c == b'/') {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// Undoes percent-encoding. A `%` without two hex digits after it stays.
pub(crate) fn decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let digit = |at: usize| bytes.get(at).and_then(|c| (*c as char).to_digit(16));
        match (bytes[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high << 4 | low) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use time::format_description::well_known::Rfc3339;

    fn at(text: &str) -> SystemTime {
        OffsetDateTime::parse(text, &Rfc3339).unwrap().into()
    }

    /// A request as the suite writes it: raw HTTP, folded headers included.
    fn parse(text: &str) -> Request {
        let (head, body) = text.split_once("\n\n").unwrap_or((text, ""));
        let mut lines = head.lines();
        let (line, _) = lines.next().unwrap().rsplit_once(" HTTP/").unwrap();
        let (method, target) = line.split_once(' ').unwrap();
        let mut request = Request::new(
            method,
            &format!("https://example.amazonaws.com{}", target.trim()),
        )
        .body(body.as_bytes());
        for line in lines {
            match line.split_once(':') {
                Some((name, value)) if !line.starts_with(' ') => {
                    request.headers.push((name.into(), value.into()));
                }
                _ => {
                    let folded = &mut request.headers.last_mut().unwrap().1;
                    *folded = format!("{folded} {line}");
                }
            }
        }
        request
    }

    /// AWS's own suite: the canonical request, the string to sign and the
    /// signature of each case, in the headers and in the URL.
    #[test]
    fn aws_signing_test_suite() {
        let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/aws-signing-test-suite/v4");
        let mut seen = 0;
        for case in std::fs::read_dir(suite).unwrap() {
            let case = case.unwrap().path();
            let read = |name: &str| {
                let text = std::fs::read_to_string(case.join(name)).unwrap();
                text.replace('\r', "")
            };
            let context: serde_json::Value = serde_json::from_str(&read("context.json")).unwrap();
            let get = |name: &str| context[name].as_str().unwrap();
            let on = |name: &str| context[name] == true;
            let creds = &context["credentials"];
            // Some services want the token added after signing. The signature
            // is then the one made without a token.
            let token = creds["token"].as_str();
            let token = token.filter(|_| !on("omit_session_token"));
            let credentials = Credentials::new(
                creds["access_key_id"].as_str().unwrap(),
                creds["secret_access_key"].as_str().unwrap(),
                token,
                None,
            );
            let signer = Signer {
                credentials: &credentials,
                region: get("region"),
                service: get("service"),
            };
            let rules = Rules {
                normalize_path: on("normalize"),
                encode_path_twice: true,
                body_hash_header: on("sign_body"),
                presign_without_body: false,
            };
            let expires = context["expiration_in_seconds"].as_u64().unwrap();
            let time = at(get("timestamp"));

            let stamp = Stamp::new(&signer, time).unwrap();
            let check = |form: &str, canonical: String, signature: &str| {
                for (file, ours) in [
                    ("string-to-sign", stamp.string_to_sign(&canonical).as_str()),
                    ("canonical-request", &canonical),
                    ("signature", signature.rsplit_once("Signature=").unwrap().1),
                ] {
                    let theirs = read(&format!("{form}-{file}.txt"));
                    assert_eq!(ours, theirs.trim_end(), "{} {form}-{file}", case.display());
                }
            };
            let mut request = parse(&read("request.txt"));
            let canonical = signer.sign_by(rules, &mut request, time).unwrap();
            check("header", canonical, &request.headers.last().unwrap().1);
            let mut request = parse(&read("request.txt"));
            let expires = Duration::from_secs(expires);
            let canonical = signer.presign_by(rules, &mut request, expires, time);
            check("query", canonical.unwrap(), &request.url);
            seen += 1;
        }
        assert_eq!(seen, 38);
    }

    fn s3_example() -> (Credentials, SystemTime) {
        let secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
        (
            Credentials::new("AKIAIOSFODNN7EXAMPLE", secret, None, None),
            at("2013-05-24T00:00:00Z"),
        )
    }

    /// The worked examples of the Amazon S3 API reference, "Signature
    /// Calculations for the Authorization Header" and "Using Query
    /// Parameters".
    #[test]
    fn s3_documentation_examples() {
        let (credentials, time) = s3_example();
        let signer = Signer {
            credentials: &credentials,
            region: "us-east-1",
            service: "s3",
        };
        let bucket = "https://examplebucket.s3.amazonaws.com";
        let get = |path: &str| Request::new("GET", &format!("{bucket}{path}"));
        for (mut request, signature) in [
            (
                get("/test.txt").header("Range", "bytes=0-9"),
                "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
            ),
            (
                Request::new("PUT", &format!("{bucket}/test%24file.text"))
                    .header("Date", "Fri, 24 May 2013 00:00:00 GMT")
                    .header("x-amz-storage-class", "REDUCED_REDUNDANCY")
                    .body(b"Welcome to Amazon S3."),
                "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd",
            ),
            (
                get("/?lifecycle"),
                "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543",
            ),
            (
                get("/?max-keys=2&prefix=J"),
                "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
            ),
        ] {
            signer.sign(&mut request, time).unwrap();
            let (name, value) = request.headers.last().unwrap();
            assert_eq!(name, "Authorization");
            assert!(
                value.ends_with(&format!("Signature={signature}")),
                "{value}"
            );
        }

        let mut request = get("/test.txt");
        let day = Duration::from_secs(86_400);
        signer.presign(&mut request, day, time).unwrap();
        assert_eq!(
            request.url,
            "https://examplebucket.s3.amazonaws.com/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request\
             &X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host\
             &X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
        );
    }

    #[test]
    fn a_path_is_signed_by_the_rule_of_its_service() {
        let path = |service, url| canonical_path(url, Rules::of(service));
        let url = "https://h/a%20b//c/../d/";
        assert_eq!(path("kms", url), "/a%2520b/d/");
        assert_eq!(path("s3", url), "/a%20b//c/../d/");
        assert_eq!(path("kms", "https://h"), "/");
        assert_eq!(path("kms", "https://h?a=/b"), "/");
    }

    #[test]
    fn signing_again_replaces_the_first_signature() {
        let (credentials, time) = s3_example();
        let signer = Signer {
            credentials: &credentials,
            region: "eu-west-1",
            service: "kms",
        };
        let mut once = Request::new("POST", "https://kms.eu-west-1.amazonaws.com/").body(b"{}");
        signer.sign(&mut once, time).unwrap();
        let mut twice = once.clone();
        twice.headers.push(("host".into(), "evil.example".into()));
        signer.sign(&mut twice, time).unwrap();
        assert_eq!(once.headers, twice.headers);
    }

    #[test]
    fn what_cannot_be_signed_faithfully_is_refused() {
        let (credentials, time) = s3_example();
        let try_sign = |url: &str, header: (&str, &str), region: &str, id: &str| {
            let credentials = Credentials::new(id, &credentials.secret_access_key, None, None);
            let signer = Signer {
                credentials: &credentials,
                region,
                service: "sts",
            };
            let mut request = Request::new("GET", url).header(header.0, header.1);
            signer.sign(&mut request, time)
        };
        let (url, header, region, id) = ("https://h/", ("A", "b"), "us-east-1", "AKID");
        assert_eq!(try_sign(url, header, region, id), Ok(()));
        for url in [
            "h/",
            "https:///x",
            "https://a@b/",
            "https://h/#x",
            "https://h/\n",
        ] {
            assert!(try_sign(url, header, region, id).is_err(), "{url}");
        }
        for header in [("A", "b\r\nHost: x"), ("A b", "c"), ("", "c"), ("A:", "c")] {
            assert!(try_sign(url, header, region, id).is_err(), "{header:?}");
        }
        for region in ["", "us/east", "US-EAST-1", "a.example/"] {
            assert!(try_sign(url, header, region, id).is_err(), "{region}");
        }
        for id in ["", "A/B", "A, B", "A\n"] {
            assert!(try_sign(url, header, region, id).is_err(), "{id}");
        }
        for seconds in [0, 604_801] {
            let signer = Signer {
                credentials: &credentials,
                region,
                service: "sts",
            };
            let mut request = Request::new("GET", url);
            let expires = Duration::from_secs(seconds);
            assert!(signer.presign(&mut request, expires, time).is_err());
        }
    }
}
