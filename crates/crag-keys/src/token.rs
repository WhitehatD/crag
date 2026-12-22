//! Access tokens for Google Cloud and Azure: from a variable, or from the
//! machine's metadata service.

use crate::provider::Remote;
use crate::{Error, Request, Transport};
use crag_aws::Kept;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use zeroize::Zeroizing;

/// How long before it expires a token is asked for again. Google's metadata
/// service hands out the same token until it has 5 minutes left, so asking
/// any earlier would give the old one:
/// <https://docs.cloud.google.com/compute/docs/access/authenticate-workloads>
const EARLY: Duration = Duration::from_secs(4 * 60);

/// Reads a variable of the environment.
type Env = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub(crate) struct Tokens {
    pub env: Env,
    /// The variable that has a token, if one is set. It is read each time.
    pub variable: &'static str,
    /// What to ask the metadata service.
    pub question: Request,
    pub transport: Arc<dyn Transport>,
    pub kept: Kept<Zeroizing<String>, String>,
}

/// The answer of both services. `expires_in` is a number at Google and a text
/// at Azure.
#[derive(Deserialize)]
struct Answer {
    access_token: Zeroizing<String>,
    expires_in: Value,
}

impl Tokens {
    /// Sends the request to the key's provider with a token.
    pub fn ask<T: DeserializeOwned>(
        &self,
        remote: &Remote,
        request: Request,
        now: SystemTime,
    ) -> Result<T, Error> {
        let token = self.get(now, Instant::now())?;
        let bearer = Zeroizing::new(format!("Bearer {}", *token));
        let answer = remote.ask(&request.header("Authorization", &bearer));
        // It may be the token that was not good: the next call gets another.
        if matches!(answer, Err(Error::Setup(_))) {
            self.kept.clear();
        }
        answer
    }

    /// `asked` is when this was asked for, by the clock that nobody sets.
    fn get(&self, now: SystemTime, asked: Instant) -> Result<Zeroizing<String>, Error> {
        let set = (self.env)(self.variable).map(Zeroizing::new);
        if let Some(token) = set.filter(|token| !token.trim().is_empty()) {
            return Ok(Zeroizing::new(token.trim().into()));
        }
        let token = self.kept.get(now, asked, EARLY, || self.fetch(now));
        token.map_err(|why| {
            Error::Setup(format!(
                "no access token: {} is not set, and this machine's metadata service {why}",
                self.variable
            ))
        })
    }

    /// A token and when it expires.
    fn fetch(&self, now: SystemTime) -> Result<(Zeroizing<String>, Option<SystemTime>), String> {
        let response = self.transport.send(&self.question);
        let response = response.map_err(|e| format!("did not answer ({e})"))?;
        if response.status != 200 {
            return Err(format!("answered with HTTP status {}", response.status));
        }
        let answer = serde_json::from_slice::<Answer>(&response.body).ok();
        answer
            .and_then(|answer| {
                let seconds = &answer.expires_in;
                let seconds = seconds
                    .as_u64()
                    .or_else(|| seconds.as_str()?.parse().ok())?;
                let until = now.checked_add(Duration::from_secs(seconds))?;
                Some((answer.access_token, Some(until)))
            })
            .ok_or_else(|| "sent something else".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Meaning;
    use crate::testing::{at, header, Script};

    const TOKEN: &str = r#"{"access_token":"one","expires_in":3599,"token_type":"Bearer"}"#;
    const LATER: &str = r#"{"access_token":"two","expires_in":"3599","expires_on":"1506484173"}"#;

    fn tokens(answers: &[(u16, &str)], variable: Option<&str>) -> (Arc<Script>, Tokens) {
        let script = Script::new(answers);
        let variable = variable.map(str::to_string);
        let tokens = Tokens {
            env: Box::new(move |name| variable.clone().filter(|_| name == "TOKEN")),
            variable: "TOKEN",
            question: Request::new("GET", "http://169.254.169.254/token"),
            transport: script.clone(),
            kept: Kept::default(),
        };
        (script, tokens)
    }

    /// Asks at a time after 1970, with as much time gone by on both clocks.
    fn get(tokens: &Tokens, seconds: u64) -> Result<String, String> {
        let asked = Instant::now() + Duration::from_secs(seconds);
        let token = tokens.get(at(seconds), asked);
        token.map(|t| t.to_string()).map_err(|e| e.to_string())
    }

    #[test]
    fn a_token_is_kept_until_shortly_before_it_expires() {
        let (script, tokens) = tokens(&[(200, TOKEN), (0, ""), (200, LATER)], None);
        assert_eq!(get(&tokens, 0).unwrap(), "one");
        assert_eq!(get(&tokens, 3599 - 241).unwrap(), "one");
        assert_eq!(script.asked().len(), 1);
        // Nobody answers, and the token in hand is still good.
        assert_eq!(get(&tokens, 3599 - 240).unwrap(), "one");
        assert_eq!(get(&tokens, 3599 - 230).unwrap(), "two");
        assert_eq!(script.asked().len(), 2);
    }

    /// Or every thread that waited would ask it in its turn, 5 seconds each.
    #[test]
    fn a_metadata_service_that_does_not_answer_is_not_asked_again_at_once() {
        let (script, tokens) = tokens(&[(0, "")], None);
        for _ in 0..20 {
            assert!(get(&tokens, 0).unwrap_err().contains("nobody answered"));
        }
        assert_eq!(script.asked().len(), 1);
    }

    #[test]
    fn the_variable_comes_first_and_is_not_kept() {
        let (script, tokens) = tokens(&[], Some(" from-env\n"));
        assert_eq!(get(&tokens, 0).unwrap(), "from-env");
        assert!(script.asked().is_empty());
    }

    #[test]
    fn a_token_the_provider_does_not_know_is_not_used_again() {
        let answers = [(200, TOKEN), (401, "{}"), (200, LATER), (200, "{}")];
        let (script, tokens) = tokens(&answers, None);
        let remote = Remote {
            provider: "test-kms",
            key_id: "k1".into(),
            transport: script.clone(),
            read: |_, _| (Meaning::Setup, String::new()),
        };
        let request = Request::new("POST", "https://kms.example/");
        let ask = || tokens.ask::<Value>(&remote, request.clone(), at(0));
        assert!(ask().is_err());
        assert!(ask().is_ok());
        let asked = script.asked();
        assert_eq!(header(&asked[1], "Authorization"), "Bearer one");
        assert_eq!(header(&asked[3], "Authorization"), "Bearer two");
    }

    #[test]
    fn without_a_token_the_error_says_where_it_looked() {
        let no_expiry = r#"{"access_token":"s3cret"}"#;
        let (_, tokens) = tokens(&[(0, ""), (404, "{}"), (200, no_expiry)], None);
        for (seconds, end) in [
            (0, "did not answer (nobody answered)"),
            (10, "answered with HTTP status 404"),
            (20, "sent something else"),
        ] {
            let error = get(&tokens, seconds).unwrap_err();
            assert!(error.contains("TOKEN is not set"), "{error}");
            assert!(error.ends_with(end), "{error}");
        }
    }
}
