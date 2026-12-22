//! The one door to the network: a request, a response, and the trait between
//! them, so everything above it is tested without a connection.

use crate::Error;
use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};
use std::error::Error as _;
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

/// The URL of a service's endpoint in a region, in the region's own partition:
/// `https://kms.eu-west-1.amazonaws.com/`. `service` is the first part of the
/// host's name and comes from the program, never from outside it.
///
/// A region is two or more words and a number, such as `eu-west-1`. Any other
/// name is refused, because it can lead to a host that is not the service:
/// `sts.s3-us-west-2.amazonaws.com` is the S3 bucket named `sts`.
pub fn endpoint(service: &str, region: &str) -> Result<String, Error> {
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
    Ok(format!("https://{service}.{region}.{domain}/"))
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

/// What every connection has in common, with the seconds to wait for it and
/// for the whole answer.
fn builder(connect: u64, whole: u64) -> ureq::AgentBuilder {
    ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout_connect(Duration::from_secs(connect))
        .timeout(Duration::from_secs(whole))
}

impl Http {
    /// Trusts the public certificate authorities.
    pub fn new() -> Http {
        Http::over(builder(5, 30))
    }

    /// Trusts the certificate authorities in this PEM text and no others, for
    /// a server whose certificate comes from an organisation's own.
    // rustls 0.23.48 and later call ring's provider deprecated, for having no
    // post-quantum key exchange. It is the one ureq links and uses.
    #[allow(deprecated)]
    pub fn trusting(authorities: &[u8]) -> Result<Http, Error> {
        let bad = || Error::Http("not a PEM text with certificates".into());
        let mut roots = RootCertStore::empty();
        for certificate in CertificateDer::pem_slice_iter(authorities) {
            let added = certificate.map(|certificate| roots.add(certificate));
            added.map_err(|_| bad())?.map_err(|_| bad())?;
        }
        if roots.is_empty() {
            return Err(bad());
        }
        // The provider ureq uses. Another crate may have linked a second one,
        // and rustls would then not choose.
        let tls = ClientConfig::builder_with_provider(ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .expect("ring has the ciphers of TLS 1.2 and 1.3")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Http::over(builder(5, 30).tls_config(tls.into())))
    }

    fn over(remote: ureq::AgentBuilder) -> Http {
        Http {
            remote: remote.build(),
            // Off AWS these hosts do not exist and nothing refuses the
            // connection, so the wait is what a laptop pays to find out.
            local: builder(1, 5).build(),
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
            // Its text would quote the URL. The error under it does not, and
            // says which certificate or connection it was.
            Err(ureq::Error::Transport(e)) => {
                let kind = e.kind();
                let why = e.source().map_or(String::new(), |e| format!(" ({e})"));
                return Err(Error::Http(format!("{host} did not answer: {kind}{why}")));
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
    #[allow(deprecated)]
    fn a_private_authority_is_trusted_only_when_it_is_named() {
        use rustls::pki_types::PrivateKeyDer;
        use rustls::{ServerConfig, ServerConnection, StreamOwned};
        use std::io::{BufRead, BufReader, Write};

        let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_string()]).unwrap();
        let key = PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
        let server = ServerConfig::builder_with_provider(ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap();
        let server = std::sync::Arc::new(server);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "https://127.0.0.1:{}/",
            listener.local_addr().unwrap().port()
        );
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let tls = ServerConnection::new(server.clone()).unwrap();
                let mut stream = BufReader::new(StreamOwned::new(tls, connection.unwrap()));
                let mut line = String::new();
                // Up to the empty line that ends the request, unless the
                // client went away over the certificate.
                while stream.read_line(&mut line).is_ok_and(|read| read > 2) {
                    line.clear();
                }
                let answer = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = stream.get_mut().write_all(answer.as_bytes());
                let _ = stream.get_mut().flush();
            }
        });

        let request = Request::new("GET", &url);
        let http = Http::trusting(made.cert.pem().as_bytes()).unwrap();
        assert_eq!(*http.send(&request).unwrap().body, b"ok");
        let error = Http::new().send(&request).unwrap_err().to_string();
        assert!(error.contains("UnknownIssuer"), "{error}");
        for bad in [
            "",
            "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
        ] {
            assert!(Http::trusting(bad.as_bytes()).is_err(), "{bad}");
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
