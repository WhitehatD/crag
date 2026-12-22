//! The one door to the network: an issuer's metadata and keys.

use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::time::Duration;

/// Gets the documents an issuer publishes.
///
/// An implementation checks the server's certificate, follows no redirect,
/// limits the time it takes and the size of what it returns, and gives an
/// error for any status but 200. The error is for the server's log.
pub trait Fetch: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// HTTPS over ureq and rustls, with the public certificate authorities.
pub struct Https(ureq::Agent);

/// The JWK Sets of the large platforms are under 10 KiB.
const MAX_BODY: u64 = 1 << 20;

impl Https {
    /// Connects to public addresses only. This is for a server whose customers
    /// name their issuers: without it they could have the server knock on
    /// doors inside its own network.
    pub fn public_only() -> Https {
        Https(agent(|host: &str| {
            let addresses: Vec<_> = host.to_socket_addrs()?.collect();
            // One is enough to refuse them all: a name with a public and a
            // private address is how the check would be got round.
            if addresses.iter().any(|a| !is_public(a.ip())) {
                return Err(io::Error::other("not a public address"));
            }
            Ok(addresses)
        }))
    }

    /// Connects to any address. This is for a server whose own operator writes
    /// the trust settings, and whose issuers are on its network.
    pub fn any_address() -> Https {
        Https(agent(|host: &str| Ok(host.to_socket_addrs()?.collect())))
    }
}

impl Fetch for Https {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        if !url.starts_with("https://") {
            return Err(format!("{url} is not an https URL"));
        }
        get(&self.0, url)
    }
}

fn agent(
    resolver: impl Fn(&str) -> io::Result<Vec<SocketAddr>> + Send + Sync + 'static,
) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        // A proxy would resolve the name again, out of reach of the check.
        .try_proxy_from_env(false)
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .resolver(resolver)
        .build()
}

fn get(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let response = match agent.get(url).set("Accept", "application/json").call() {
        Ok(response) if response.status() == 200 => response,
        Ok(response) | Err(ureq::Error::Status(_, response)) => {
            return Err(format!("{url} answered {}", response.status()))
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut body = Vec::new();
    response
        .into_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("{url} stopped answering: {e}"))?;
    if body.len() as u64 > MAX_BODY {
        return Err(format!("{url} sent more than 1 MiB"));
    }
    Ok(body)
}

/// Whether an address is on the public internet: none of the blocks the IANA
/// registries for special-purpose addresses (RFC 6890) set aside. An IPv6
/// address that carries an IPv4 one is as public as that one.
fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let shared = a == 100 && (64..128).contains(&b);
    let protocols = (a, b, c) == (192, 0, 0);
    let benchmarks = a == 198 && (b == 18 || b == 19);
    !(a == 0
        || a >= 240
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_documentation()
        || shared
        || protocols
        || benchmarks)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let inside = |high: u16, low: u16| {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        is_public_v4(Ipv4Addr::new(a, b, c, d))
    };
    match ip.segments() {
        // Mapped (RFC 4291), and translated by NAT64 (RFC 6052).
        [0, 0, 0, 0, 0, 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
            inside(high, low)
        }
        // 6to4 (RFC 3056).
        [0x2002, high, low, ..] => inside(high, low),
        // Documentation, and the block of protocol assignments, which has
        // Teredo in it.
        [0x2001, 0xdb8, ..] => false,
        [0x2001, second, ..] => second >= 0x200,
        [0x3fff, second, ..] => second >= 0x1000,
        // All that is assigned to the public internet so far.
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    /// Answers one request in plain HTTP on this machine.
    fn serve(answer: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/keys", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            // The client may hang up before the end of a long answer.
            let _ = stream.write_all(&answer);
        });
        url
    }

    fn answer(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let length = body.len();
        let head = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\n\r\n");
        [head.as_bytes(), body].concat()
    }

    #[test]
    fn only_a_200_of_a_sane_size_is_an_answer() {
        let Https(agent) = Https::any_address();
        let url = serve(answer("200 OK", "", b"{}"));
        assert_eq!(get(&agent, &url).unwrap(), b"{}");

        let moved = "Location: https://example.com/keys\r\n";
        for (status, headers) in [
            ("302 Found", moved),
            ("404 Not Found", ""),
            ("204 None", ""),
        ] {
            let url = serve(answer(status, headers, b""));
            let error = get(&agent, &url).unwrap_err();
            assert!(error.contains(&status[..3]), "{error}");
        }

        let full = vec![b' '; MAX_BODY as usize];
        assert_eq!(
            get(&agent, &serve(answer("200 OK", "", &full))).unwrap(),
            full
        );
        let over = vec![b' '; MAX_BODY as usize + 1];
        assert!(get(&agent, &serve(answer("200 OK", "", &over))).is_err());
    }

    #[test]
    fn a_server_for_customers_stays_off_its_own_network() {
        let Https(agent) = Https::public_only();
        let url = serve(answer("200 OK", "", b"{}"));
        let error = get(&agent, &url).unwrap_err();
        assert!(error.contains("not a public address"), "{error}");
        let https = url.replace("http://", "https://");
        assert!(Https::public_only()
            .get(&https)
            .unwrap_err()
            .contains("not a public address"));
    }

    #[test]
    fn plain_http_is_never_used() {
        let url = serve(answer("200 OK", "", b"{}"));
        let error = Https::any_address().get(&url).unwrap_err();
        assert!(error.contains("not an https URL"), "{error}");
    }

    #[test]
    fn special_addresses_are_not_public() {
        for ip in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.0.0.8",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "203.0.113.9",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:db8::1",
            "2002:a00:1::1",
            "3fff::1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "ff02::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "1.1.1.1",
            "100.63.0.1",
            "100.128.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "198.20.0.1",
            "2001:4860:4860::8888",
            "2606:4700::1111",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
            "2002:101:101::1",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
