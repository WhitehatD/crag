//! Who may call the daemon.
//!
//! The daemon holds a whole memory and listens on loopback. Loopback keeps
//! other machines out; it does not keep out a web page the browser is
//! showing (a cross-origin request, or a DNS name rebound to 127.0.0.1), nor
//! another account on this machine. Three checks close those:
//!
//! * a **token**: 32 random bytes the daemon writes when it starts to a file
//!   only this account can read (`~/.crag/daemon-<port>.token`), and every
//!   caller sends as `Authorization: Bearer <token>`. A page in a browser
//!   cannot read the file; another account cannot either.
//! * the **Host** header must name loopback and this port, so a rebound DNS
//!   name never reaches a handler.
//! * a request carrying an **Origin** header is refused: browsers send one on
//!   every cross-origin request, and crag's own callers never do.
//!
//! A process running as this same account can read the token, as it can read
//! the ledger file itself: the account is the boundary, as for any file.

use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::path::{Path, PathBuf};

/// The header a caller names itself with.
const BEARER: &str = "Bearer ";

/// Where the daemon on `port` keeps its token, under `home`.
pub fn token_path(home: &Path, port: u16) -> PathBuf {
    home.join(".crag").join(format!("daemon-{port}.token"))
}

/// A fresh token for the daemon on `port`, written where its callers read it
/// and readable by this account alone. A new one at every start: a token
/// read from an earlier run is no use to anyone.
pub fn issue(home: &Path, port: u16) -> anyhow::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness for a token: {e}"))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let path = token_path(home, port);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("token.tmp");
    write_private(&tmp, &token)?;
    std::fs::rename(&tmp, &path)?;
    Ok(token)
}

/// `text` to `path`, readable and writable by this account only.
fn write_private(path: &Path, text: &str) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(text.as_bytes())?;
    }
    // On Windows a file under the user's profile takes the profile's access
    // list: the account, SYSTEM and administrators.
    #[cfg(not(unix))]
    std::fs::write(path, text)?;
    Ok(())
}

/// The token of the daemon at `url`, read now: a daemon that restarted has a
/// new one. `None` when no daemon on that port has written one.
pub fn token_for(home: &Path, url: &str) -> Option<String> {
    let port = url
        .trim_end_matches('/')
        .rsplit(':')
        .next()?
        .split('/')
        .next()?
        .parse()
        .ok()?;
    let token = std::fs::read_to_string(token_path(home, port)).ok()?;
    Some(token.trim().to_string()).filter(|t| !t.is_empty())
}

/// `req` with the token of the daemon at `url`, when there is one.
pub fn signed(req: ureq::Request, url: &str) -> ureq::Request {
    match token_for(&crate::home_dir(), url) {
        Some(token) => req.set("authorization", &format!("{BEARER}{token}")),
        None => req,
    }
}

/// What the daemon on `port` with `token` lets through.
#[derive(Clone)]
pub struct Gate {
    pub port: u16,
    pub token: String,
}

/// Refuse any request that is not from a caller on this account.
pub async fn guard(
    axum::extract::State(gate): axum::extract::State<std::sync::Arc<Gate>>,
    req: Request,
    next: Next,
) -> Response {
    let health = req.uri().path() == "/health";
    match refused(&gate, req.headers(), health) {
        Some((status, why)) => (
            status,
            axum::Json(serde_json::json!({ "ok": false, "error": why })),
        )
            .into_response(),
        None => next.run(req).await,
    }
}

/// Why a request with `headers` is refused, or `None` when it may pass.
/// `/health` says whether crag runs and which calls it serves, and carries
/// no memory: it asks for no token (`open`), so `crag status` and an
/// installer can ask it, but it is still refused to a web page.
fn refused(
    gate: &Gate,
    headers: &axum::http::HeaderMap,
    open: bool,
) -> Option<(StatusCode, &'static str)> {
    if headers.contains_key(header::ORIGIN) {
        return Some((
            StatusCode::FORBIDDEN,
            "requests from a web page are refused",
        ));
    }
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let loopback = [
        format!("127.0.0.1:{}", gate.port),
        format!("localhost:{}", gate.port),
        format!("[::1]:{}", gate.port),
    ];
    if !host.is_some_and(|h| loopback.iter().any(|l| l.eq_ignore_ascii_case(h))) {
        return Some((
            StatusCode::FORBIDDEN,
            "the Host header must name this machine's loopback and port",
        ));
    }
    if open {
        return None;
    }
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix(BEARER));
    match given {
        Some(t) if same(t.as_bytes(), gate.token.as_bytes()) => None,
        _ => Some((
            StatusCode::UNAUTHORIZED,
            "a token is required: crag's callers read it from ~/.crag",
        )),
    }
}

/// `a == b`, in time that does not depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};

    fn refused_(g: &Gate, h: &HeaderMap) -> Option<(StatusCode, &'static str)> {
        refused(g, h, false)
    }

    fn gate() -> Gate {
        Gate {
            port: 8786,
            token: "abc".into(),
        }
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn only_a_loopback_caller_with_the_token_and_no_origin_passes() {
        let g = gate();
        let ok = [("host", "127.0.0.1:8786"), ("authorization", "Bearer abc")];
        assert_eq!(refused_(&g, &headers(&ok)), None);
        assert_eq!(
            refused_(
                &g,
                &headers(&[("host", "localhost:8786"), ("authorization", "Bearer abc")])
            ),
            None
        );
        let no_token = refused_(&g, &headers(&[("host", "127.0.0.1:8786")])).unwrap();
        assert_eq!(no_token.0, StatusCode::UNAUTHORIZED);
        let wrong = refused_(
            &g,
            &headers(&[("host", "127.0.0.1:8786"), ("authorization", "Bearer abd")]),
        );
        assert_eq!(wrong.unwrap().0, StatusCode::UNAUTHORIZED);
        let rebound = refused_(
            &g,
            &headers(&[
                ("host", "evil.example:8786"),
                ("authorization", "Bearer abc"),
            ]),
        );
        assert_eq!(rebound.unwrap().0, StatusCode::FORBIDDEN);
        let other_port = refused_(
            &g,
            &headers(&[("host", "127.0.0.1:9000"), ("authorization", "Bearer abc")]),
        );
        assert_eq!(other_port.unwrap().0, StatusCode::FORBIDDEN);
        let page = [
            ("host", "127.0.0.1:8786"),
            ("authorization", "Bearer abc"),
            ("origin", "https://x.example"),
        ];
        assert_eq!(
            refused_(&g, &headers(&page)).unwrap().0,
            StatusCode::FORBIDDEN
        );
        // Health needs no token, but a web page is still refused.
        assert_eq!(
            refused(&g, &headers(&[("host", "127.0.0.1:8786")]), true),
            None
        );
        let page_health = [("host", "127.0.0.1:8786"), ("origin", "https://x.example")];
        assert_eq!(
            refused(&g, &headers(&page_health), true).unwrap().0,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn a_token_is_new_at_every_start_and_read_by_its_port() {
        let home = std::env::temp_dir().join(format!("crag-auth-{}", std::process::id()));
        let first = issue(&home, 8799).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(
            token_for(&home, "http://127.0.0.1:8799").as_deref(),
            Some(first.as_str())
        );
        let second = issue(&home, 8799).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            token_for(&home, "http://127.0.0.1:8799/").as_deref(),
            Some(second.as_str())
        );
        assert_eq!(token_for(&home, "http://127.0.0.1:8798"), None);
    }
}
