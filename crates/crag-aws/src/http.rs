//! The one door to the network: a request, a response, and the trait between
//! them, so everything above it is tested without a connection.

use crate::Error;
use std::fmt;
use std::io::Read;
use std::time::Duration;
use zeroize::{Zeroize, Zeroizing};

/// An HTTP request. It is wiped when dropped, because its headers and body
/// carry tokens and its URL may carry a signature.
#[derive(Clone)]
pub struct Request {
    pub method: String,
    /// The URL exactly as it is sent: percent-encoded, with a space in the
    /// query as `%20` and not `+`.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn new(method: &str, url: &str) -> Request {
        Request {
            method: method.to_string(),
            url: url.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Request {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn body(mut self, body: &[u8]) -> Request {
        self.body = body.to_vec();
        self
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.url.zeroize();
        self.body.zeroize();
        for (_, value) in &mut self.headers {
            value.zeroize();
        }
    }
}

/// The method, the URL without its query, and the names of the headers.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url.split('?').next())
            .field("headers", &names)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// What came back, whatever its status. The body is wiped when dropped.
pub struct Response {
    pub status: u16,
    pub body: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// Sends a request once and returns the answer.
///
/// An implementation does not follow redirects, does not change the URL or
/// the headers, returns a 4xx or 5xx as a [`Response`], and gives up on its
/// own. A header that comes twice may be sent as one, its values joined by
/// commas. It reaches link-local addresses directly, never through a proxy.
pub trait Transport: Send + Sync {
    fn send(&self, request: &Request) -> Result<Response, Error>;
}

/// The EC2 instance metadata service, over IPv4 and IPv6. Like the agents
/// below it answers in plain HTTP and only on the machine itself.
pub(crate) const METADATA: [&str; 2] = ["169.254.169.254", "[fd00:ec2::254]"];

/// The ECS agent, then the EKS Pod Identity agent over IPv4 and IPv6.
pub(crate) const AGENTS: [&str; 3] = ["169.254.170.2", "169.254.170.23", "[fd00:ec2::23]"];

/// The host of a URL, with its port when it has one.
pub(crate) fn authority(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    Some((scheme, &rest[..end]))
}

/// HTTPS over ureq and rustls, and plain HTTP to the five link-local hosts
/// alone. It uses no proxy; a deployment that needs one brings its own
/// [`Transport`].
pub struct Http {
    remote: ureq::Agent,
    local: ureq::Agent,
}

/// More than any answer this crate or a KMS caller reads.
const MAX_BODY: usize = 16 << 20;

impl Http {
    pub fn new() -> Http {
        let agent = |connect, whole| {
            ureq::AgentBuilder::new()
                .redirects(0)
                .try_proxy_from_env(false)
                .timeout_connect(Duration::from_secs(connect))
                .timeout(Duration::from_secs(whole))
                .build()
        };
        Http {
            remote: agent(5, 30),
            // Off AWS these hosts do not exist and nothing refuses the
            // connection, so the wait is what a laptop pays to find out.
            local: agent(1, 5),
        }
    }

    fn agent(&self, url: &str) -> Result<&ureq::Agent, Error> {
        match authority(url) {
            // ureq would quietly rewrite such a URL, and the signature is
            // over the one it was given.
            _ if url::Url::parse(url).map_or(true, |parsed| parsed.as_str() != url) => Err(
                Error::Http("the URL is not in its final, percent-encoded form".into()),
            ),
            Some(("https", _)) => Ok(&self.remote),
            Some(("http", host)) if METADATA.contains(&host) || AGENTS.contains(&host) => {
                Ok(&self.local)
            }
            _ => Err(Error::Http("only HTTPS leaves this machine".into())),
        }
    }

    fn prepare(&self, request: &Request) -> Result<ureq::Request, Error> {
        let mut call = self
            .agent(&request.url)?
            .request(&request.method, &request.url);
        for (i, (name, _)) in request.headers.iter().enumerate() {
            let same = |other: &&(String, String)| other.0.eq_ignore_ascii_case(name);
            if request.headers[..i].iter().any(|other| same(&other)) {
                continue;
            }
            // ureq sends the last of a repeated header alone. The signature
            // covers all its values, joined by commas.
            let values = request.headers.iter().filter(same);
            let values: Vec<&str> = values.map(|(_, value)| value.as_str()).collect();
            call = call.set(name, &Zeroizing::new(values.join(",")));
        }
        Ok(call)
    }
}

impl Default for Http {
    fn default() -> Http {
        Http::new()
    }
}

impl Transport for Http {
    fn send(&self, request: &Request) -> Result<Response, Error> {
        let (_, host) = authority(&request.url).unwrap_or_default();
        let call = self.prepare(request)?;
        let sent = if request.body.is_empty() && request.method == "GET" {
            call.call()
        } else {
            call.send_bytes(&request.body)
        };
        let response = match sent {
            Ok(response) | Err(ureq::Error::Status(_, response)) => response,
            // Its text would quote the URL.
            Err(ureq::Error::Transport(e)) => {
                return Err(Error::Http(format!("{host} did not answer: {}", e.kind())))
            }
        };
        let status = response.status();
        // Room for any answer with credentials in it: a buffer that grew
        // would leave its first copy behind.
        let mut body = Zeroizing::new(Vec::with_capacity(16 << 10));
        response
            .into_reader()
            .take(MAX_BODY as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| Error::Http(format!("{host} stopped answering: {}", e.kind())))?;
        if body.len() > MAX_BODY {
            return Err(Error::Http(format!("{host} sent more than 16 MiB")));
        }
        Ok(Response { status, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_reaches_the_link_local_hosts_only() {
        let http = Http::new();
        for host in METADATA.iter().chain(&AGENTS) {
            assert!(http.agent(&format!("http://{host}/x")).is_ok(), "{host}");
        }
        assert!(http.agent("https://sts.amazonaws.com/").is_ok());
        for bad in [
            "http://sts.amazonaws.com/",
            "http://localhost/",
            "http://169.254.170.2.example.com/",
            "http://169.254.170.2@example.com/",
            "http://169.254.169.254:8080/",
            "ftp://169.254.169.254/",
            "169.254.169.254",
        ] {
            let sent = http.send(&Request::new("GET", bad));
            assert!(matches!(sent, Err(Error::Http(_))), "{bad}");
        }
    }

    #[test]
    fn a_repeated_header_is_sent_as_it_is_signed() {
        let request = Request::new("GET", "https://example.com/")
            .header("Accept", "a")
            .header("X-Crag", "1")
            .header("accept", "b")
            .header("Range", "bytes=0-9")
            .header("x-crag", "2");
        let sent = Http::new().prepare(&request).unwrap();
        for (name, value) in [("accept", "a,b"), ("x-crag", "1,2"), ("range", "bytes=0-9")] {
            assert_eq!(sent.all(name), [value], "{name}");
        }
    }

    #[test]
    fn a_url_that_would_change_on_its_way_is_not_sent() {
        let http = Http::new();
        for bad in [
            "https://example.com",
            "https://example.com/a b",
            "https://example.com/a/../b",
            "https://EXAMPLE.com/",
        ] {
            assert!(http.agent(bad).is_err(), "{bad}");
        }
    }
}
