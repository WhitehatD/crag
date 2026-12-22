//! An STS made here, which checks signatures as the real one does.

use super::{at, NOW};
use crag_aws::{sts, Credentials, Request, Response, Transport};
use std::sync::Mutex;

pub const REGION: &str = "eu-west-1";
pub const ROLE: &str = "arn:aws:sts::123456789012:assumed-role/my-role-name/my-role-session-name";
pub const ALICE: &str = "arn:aws:iam::123456789012:user/Alice";
pub const ACCOUNT: &str = "require = { account = '123456789012' }";

pub fn credentials() -> Credentials {
    Credentials::new("AKIDEXAMPLE", "secret", Some("to/ken="), None)
}

/// STS with one identity in it.
pub struct Sts {
    pub arn: &'static str,
    /// Answers with this instead.
    pub instead: Mutex<Option<Result<(u16, String), crag_aws::Error>>>,
    pub asked: Mutex<usize>,
}

impl Sts {
    pub fn of(arn: &'static str) -> Sts {
        Sts {
            arn,
            instead: Mutex::new(None),
            asked: Mutex::new(0),
        }
    }

    pub fn asked(&self) -> usize {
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

pub fn response(status: u16, body: &str) -> Response {
    Response {
        status,
        body: body.as_bytes().to_vec().into(),
    }
}

/// Example 2 of the GetCallerIdentity API reference, for another ARN.
pub fn answer(arn: &str) -> String {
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
