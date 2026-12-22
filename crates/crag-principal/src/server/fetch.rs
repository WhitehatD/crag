//! The one door to the network: an issuer's metadata and keys.

use crag_aws::{Request, Transport};
use std::time::Duration;
use url::Url;

/// Gets the documents an issuer publishes. Whatever is a
/// [`Transport`](crag_aws::Transport) does, [`crag_aws::Http`] first of all.
///
/// Another implementation checks the server's certificate, follows no redirect,
/// limits the time it takes and the size of what it returns, and gives an
/// error for any status but 200. The error is for the server's log.
///
/// Where customers write the trust settings, pass an `Http` that is
/// [`public_only`](crag_aws::Http::public_only).
pub trait Fetch: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// The JWK Sets of the large platforms are under 10 KiB.
const MAX_BODY: usize = 1 << 20;

/// An issuer that takes longer holds up whoever signs in with it.
const PATIENCE: Duration = Duration::from_secs(10);

impl<T: Transport> Fetch for T {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        // `Http` sends a URL in its final form or not at all, and an issuer
        // may write another.
        let parsed = Url::parse(url).map_err(|e| format!("{url} is not a URL: {e}"))?;
        // It takes plain HTTP to the machine's own services.
        if parsed.scheme() != "https" {
            return Err(format!("{url} is not an https URL"));
        }
        let request = Request::new("GET", parsed.as_str()).header("Accept", "application/json");
        let response = self.send(&request.within(PATIENCE, MAX_BODY));
        let response = response.map_err(|e| e.to_string())?;
        match response.status {
            200 => Ok(response.body.to_vec()),
            status => Err(format!("{url} answered {status}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_aws::{Error, Http, Response};
    use std::sync::Mutex;

    /// Answers with this status, and keeps the URL it was asked for.
    struct Web(u16, Mutex<Option<String>>);

    impl Transport for Web {
        fn send(&self, request: &Request) -> Result<Response, Error> {
            assert_eq!((request.patience, request.most), (PATIENCE, MAX_BODY));
            *self.1.lock().unwrap() = Some(request.url.clone());
            Ok(Response {
                status: self.0,
                body: b"{}".to_vec().into(),
            })
        }
    }

    fn web(status: u16) -> Web {
        Web(status, Mutex::default())
    }

    #[test]
    fn only_a_200_is_an_answer() {
        assert_eq!(web(200).get("https://a.example/keys").unwrap(), b"{}");
        for status in [204, 302, 404, 500] {
            let error = web(status).get("https://a.example/keys").unwrap_err();
            assert_eq!(error, format!("https://a.example/keys answered {status}"));
        }
    }

    #[test]
    fn a_url_is_asked_for_in_its_final_form() {
        let web = web(200);
        web.get("https://A.example:443/a b").unwrap();
        let asked = web.1.lock().unwrap().take();
        assert_eq!(asked.as_deref(), Some("https://a.example/a%20b"));
    }

    /// The metadata service of a cloud machine is one that `Http` would ask.
    #[test]
    fn plain_http_is_never_used() {
        for url in ["http://a.example/keys", "http://169.254.169.254/"] {
            assert!(web(200).get(url).unwrap_err().contains("not an https URL"));
            assert!(Http::new().get(url).unwrap_err().contains("not an https"));
        }
        assert!(web(200).get("keys").is_err());
    }

    #[test]
    fn a_server_for_customers_stays_off_its_own_network() {
        let error = Http::new().public_only().get("https://127.0.0.1:1/keys");
        let error = error.unwrap_err();
        assert!(error.contains("not a public address"), "{error}");
    }
}
