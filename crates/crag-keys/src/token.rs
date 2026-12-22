//! Access tokens for Google Cloud and Azure: from a variable, or from the
//! machine's metadata service.

use crate::provider::Remote;
use crate::{Error, Request, Transport};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};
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
    pub kept: Mutex<Option<Token>>,
}

pub(crate) struct Token {
    text: Zeroizing<String>,
    until: SystemTime,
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
        let bearer = Zeroizing::new(format!("Bearer {}", *self.get(now)?));
        let answer = remote.ask(&request.header("Authorization", &bearer));
        // It may be the token that was not good: the next call gets another.
        if matches!(answer, Err(Error::Setup(_))) {
            *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        answer
    }

    /// Threads that ask together wait for one answer. When there is none, the
    /// token in hand serves until it expires.
    fn get(&self, now: SystemTime) -> Result<Zeroizing<String>, Error> {
        let set = (self.env)(self.variable).map(Zeroizing::new);
        if let Some(token) = set.filter(|token| !token.trim().is_empty()) {
            return Ok(Zeroizing::new(token.trim().into()));
        }
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let good_at = |time: SystemTime| {
            let token = kept.as_ref().filter(|token| token.until > time);
            token.map(|token| token.text.clone())
        };
        if let Some(token) = good_at(now + EARLY) {
            return Ok(token);
        }
        match self.fetch(now) {
            Ok(token) => Ok(kept.insert(token).text.clone()),
            Err(why) => good_at(now).ok_or_else(|| {
                Error::Setup(format!(
                    "no access token: {} is not set, and this machine's metadata service {why}",
                    self.variable
                ))
            }),
        }
    }

    fn fetch(&self, now: SystemTime) -> Result<Token, String> {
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
                Some(Token {
                    text: answer.access_token,
                    until: now.checked_add(Duration::from_secs(seconds))?,
                })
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
            kept: Mutex::default(),
        };
        (script, tokens)
    }

    #[test]
    fn a_token_is_kept_until_shortly_before_it_expires() {
        let (script, tokens) = tokens(&[(200, TOKEN), (0, ""), (200, LATER)], None);
        assert_eq!(*tokens.get(at(0)).unwrap(), "one");
        assert_eq!(*tokens.get(at(3599 - 241)).unwrap(), "one");
        assert_eq!(script.asked().len(), 1);
        // Nobody answers, and the token in hand is still good.
        assert_eq!(*tokens.get(at(3599 - 240)).unwrap(), "one");
        assert_eq!(*tokens.get(at(3599 - 240)).unwrap(), "two");
        assert_eq!(script.asked().len(), 2);
    }

    #[test]
    fn the_variable_comes_first_and_is_not_kept() {
        let (script, tokens) = tokens(&[], Some(" from-env\n"));
        assert_eq!(*tokens.get(at(0)).unwrap(), "from-env");
        assert!(script.asked().is_empty());
        assert!(tokens.kept.lock().unwrap().is_none());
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
        for end in [
            "did not answer (nobody answered)",
            "answered with HTTP status 404",
            "sent something else",
        ] {
            let error = tokens.get(at(0)).unwrap_err().to_string();
            assert!(error.contains("TOKEN is not set"), "{error}");
            assert!(error.ends_with(end), "{error}");
        }
    }
}
