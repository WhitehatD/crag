//! The AWS Security Token Service: proving who a caller is to someone else,
//! and exchanging a Kubernetes token for credentials.

use crate::sigv4::{encode, is_signed};
use crate::{Credentials, Error, Request, Response, Signer};
use std::time::{Duration, SystemTime};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use zeroize::Zeroizing;

const CALLER_IDENTITY: &str = "Action=GetCallerIdentity&Version=2011-06-15";
const FORM: &str = "application/x-www-form-urlencoded";

/// The URL of the STS endpoint of a region, in the region's own partition.
///
/// Whoever receives a [`caller_identity`] request forwards it only when its
/// URL is one this function gives: a request to any other host would let the
/// sender answer it.
pub fn endpoint(region: &str) -> Result<String, Error> {
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    if region.is_empty() || !region.bytes().all(plain) {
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
/// pass it on to another one that trusts the same proof. The proof is good for
/// minutes after `at`, for whoever holds it; a server that wants a shorter
/// time checks `X-Amz-Date` itself.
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
/// It is good for 15 minutes after `at`. STS takes no other time: it ignores
/// `X-Amz-Expires`, so this function does not offer to set it.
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
        // A name the signature leaves out, or that signing overwrites, would
        // bind nothing.
        if !is_signed(name) || !name.to_ascii_lowercase().starts_with("x-") || is_amz(name) {
            return Err(Error::Request(format!(
                "the header {name} cannot bind it: use one that starts with x-"
            )));
        }
        request.headers.push((name.to_string(), value.to_string()));
    }
    Ok(())
}

fn is_amz(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("x-amz")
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

/// The credentials in an STS answer, or why there are none. STS answers in
/// XML; the few elements read here hold base64 or a date, which XML never
/// escapes, so they are the text between their tags.
pub(crate) fn read_credentials(response: &Response) -> Result<Credentials, String> {
    let text = std::str::from_utf8(&response.body).unwrap_or_default();
    if response.status != 200 {
        let code = element(text, "Code").filter(|c| c.bytes().all(|c| c.is_ascii_alphanumeric()));
        let code = code.unwrap_or("no reason given");
        return Err(format!("STS answered {}: {code}", response.status));
    }
    let found = element(text, "Credentials").and_then(|xml| {
        Some(Credentials::new(
            element(xml, "AccessKeyId")?,
            element(xml, "SecretAccessKey")?,
            Some(element(xml, "SessionToken")?),
            Some(read_time(element(xml, "Expiration")?)?),
        ))
    });
    found.ok_or_else(|| "STS answered without credentials".into())
}

fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    let (inside, _) = rest.split_once(&format!("</{name}>"))?;
    let inside = inside.trim();
    (!inside.is_empty() && !inside.contains('&')).then_some(inside)
}

/// A time as every AWS credential source writes it: `2026-01-02T03:04:05Z`.
pub(crate) fn read_time(text: &str) -> Option<SystemTime> {
    OffsetDateTime::parse(text, &Rfc3339).ok().map(Into::into)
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

    /// The sample answer of the AssumeRoleWithWebIdentity API reference.
    #[test]
    fn credentials_are_read_from_the_documented_answer() {
        let answer = |status, body: &str| Response {
            status,
            body: Zeroizing::new(body.as_bytes().to_vec()),
        };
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
