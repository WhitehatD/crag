//! What the providers in the cloud have in common: a JSON request, its answer,
//! and what an error in the answer means.

use crate::{DataKey, Error, Request, Transport};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;
use zeroize::Zeroizing;

/// What a provider's error means for whoever asked. See [`Error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Meaning {
    Refused,
    Rejected,
    Unavailable,
    Setup,
}

/// Reads an error: its HTTP status and its body, which is `Null` when it is
/// not JSON. Gives its meaning and the provider's own words.
pub(crate) type Read = fn(u16, &Value) -> (Meaning, String);

/// A key at a provider.
pub(crate) struct Remote {
    pub provider: &'static str,
    pub key_id: String,
    pub transport: Arc<dyn Transport>,
    pub read: Read,
}

impl Remote {
    fn error(&self, meaning: Meaning, why: String) -> Error {
        let key = format!("{} {}", self.provider, self.key_id);
        match meaning {
            Meaning::Refused => Error::Refused { key, why },
            Meaning::Rejected => Error::Rejected { key, why },
            Meaning::Unavailable => Error::Unavailable { key, why },
            Meaning::Setup => Error::Setup(format!("cannot use {key}: {why}")),
        }
    }

    pub fn rejected(&self, why: &str) -> Error {
        self.error(Meaning::Rejected, why.into())
    }

    /// Sends a request and reads the fields of `T` from the answer.
    pub fn ask<T: DeserializeOwned>(&self, request: &Request) -> Result<T, Error> {
        let response = self
            .transport
            .send(request)
            .map_err(|e| self.error(Meaning::Unavailable, e.to_string()))?;
        if response.status == 200 {
            // serde_json's own error can quote the answer, which has the key.
            return serde_json::from_slice(&response.body).map_err(|_| self.garbled());
        }
        let body = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
        let (meaning, words) = (self.read)(response.status, &body);
        let words = printable(&words);
        let why = match words.is_empty() {
            true => format!("HTTP status {}", response.status),
            false => words,
        };
        Err(self.error(meaning, why))
    }

    /// The error of an answer that is not one, from a proxy for example.
    fn garbled(&self) -> Error {
        self.error(Meaning::Unavailable, "its answer makes no sense".into())
    }

    /// Bytes out of an answer.
    pub fn bytes(
        &self,
        decoded: Result<Vec<u8>, crag_crypto::Error>,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        decoded.map(Zeroizing::new).map_err(|_| self.garbled())
    }

    /// A data key out of an answer.
    pub fn data_key(&self, bytes: &[u8]) -> Result<DataKey, Error> {
        DataKey::from_bytes(bytes).ok_or_else(|| self.rejected("what it unwraps is no data key"))
    }
}

/// What a status means where the provider gives it no other meaning.
pub(crate) fn usual(status: u16) -> Meaning {
    match status {
        400 => Meaning::Rejected,
        403 | 404 => Meaning::Refused,
        408 | 429 | 500..=599 => Meaning::Unavailable,
        _ => Meaning::Setup,
    }
}

/// The text at a path of an answer, or nothing.
pub(crate) fn text<'a>(body: &'a Value, path: &str) -> &'a str {
    body.pointer(path).and_then(Value::as_str).unwrap_or("")
}

/// An error's name and message on one line. Either can be missing.
pub(crate) fn said(name: &str, message: &str) -> String {
    match (name, message) {
        (one, "") | ("", one) => one.into(),
        _ => format!("{name}: {message}"),
    }
}

/// Someone else's words, fit for one line of a log.
fn printable(words: &str) -> String {
    let one_line = |c: char| if c.is_control() { ' ' } else { c };
    words.trim().chars().take(400).map(one_line).collect()
}

/// A request's body. It can hold a data key, so it is written into a buffer
/// that has room for it: one that grew would leave its first copy behind.
pub(crate) fn json(body: &impl Serialize) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(4 << 10));
    serde_json::to_writer(&mut *out, body).expect("texts are always JSON");
    out
}

/// Whether a part of a key's name can go into a URL as it is.
pub(crate) fn is_name(part: &str) -> bool {
    let plain = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b':');
    part.bytes().all(plain) && part.bytes().any(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Script;

    fn remote(answers: &[(u16, &str)]) -> Remote {
        Remote {
            provider: "test-kms",
            key_id: "k1".into(),
            transport: Script::new(answers),
            read: |status, body| (usual(status), text(body, "/error").into()),
        }
    }

    #[test]
    fn an_error_says_which_key_and_why_on_one_line() {
        let long = format!(r#"{{"error":"no\nno {}"}}"#, "x".repeat(1000));
        let remote = remote(&[(403, &long), (502, "<html>"), (302, "")]);
        let request = Request::new("POST", "https://kms.example/");
        let ask = || remote.ask::<Value>(&request).unwrap_err();
        let Error::Refused { key, why } = ask() else {
            panic!()
        };
        assert_eq!(key, "test-kms k1");
        assert!(why.starts_with("no no x") && why.len() == 400);
        assert_eq!(
            ask().to_string(),
            "no answer from test-kms k1: HTTP status 502"
        );
        assert_eq!(ask().to_string(), "cannot use test-kms k1: HTTP status 302");
    }

    #[test]
    fn an_answer_that_is_not_one_is_not_quoted() {
        #[derive(Debug, serde::Deserialize)]
        struct Wanted {
            #[allow(dead_code)]
            plaintext: u8,
        }
        let remote = remote(&[(200, r#"{"plaintext":"s3cret"}"#), (200, "s3cret")]);
        for _ in 0..2 {
            let request = Request::new("POST", "https://kms.example/");
            let error = remote.ask::<Wanted>(&request).unwrap_err();
            assert!(matches!(error, Error::Unavailable { .. }));
            assert!(!format!("{error} {error:?}").contains("s3cret"));
        }
    }

    #[test]
    fn a_name_cannot_change_the_url_it_goes_into() {
        for good in ["crag", "example.com:my-project", "Key_1"] {
            assert!(is_name(good), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "a?b", "a#b", "a%2fb", "a b", "é"] {
            assert!(!is_name(bad), "{bad}");
        }
    }
}
