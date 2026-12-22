//! What the tests ask instead of a provider.

use crate::{DataKey, Error, KeyEncryptionKey, Place, Request, Response, Transport};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub(crate) const PLACE: Place<'static> = Place {
    core: "acme/notes",
    entry: "9f2c41d7",
    sealer: "4f1c",
    version: 3,
};

pub(crate) fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// A provider that answers from a script.
pub(crate) struct Script {
    answers: Mutex<VecDeque<(u16, String)>>,
    asked: Mutex<Vec<Request>>,
}

impl Script {
    /// The answers in the order they are given, each a status and a body. A
    /// status of 0 is a request that gets no answer.
    pub fn new(answers: &[(u16, &str)]) -> Arc<Script> {
        let answers = answers
            .iter()
            .map(|(status, body)| (*status, body.to_string()));
        Arc::new(Script {
            answers: Mutex::new(answers.collect()),
            asked: Mutex::default(),
        })
    }

    /// The requests since the last time this was called.
    pub fn asked(&self) -> Vec<Request> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

impl Transport for Script {
    fn send(&self, request: &Request) -> Result<Response, crag_aws::Error> {
        // Http refuses a URL that it would have to rewrite.
        let url = url::Url::parse(&request.url).unwrap();
        assert_eq!(url.as_str(), request.url);
        self.asked.lock().unwrap().push(request.clone());
        let answer = self.answers.lock().unwrap().pop_front();
        match answer.unwrap_or_else(|| panic!("nobody should ask {request:?}")) {
            (0, _) => Err(crag_aws::Error::Http("nobody answered".into())),
            (status, body) => Ok(Response {
                status,
                body: Zeroizing::new(body.into_bytes()),
            }),
        }
    }
}

/// The value of a request's header.
pub(crate) fn header<'a>(request: &'a Request, name: &str) -> &'a str {
    let mut found = request.headers.iter().filter(|(n, _)| n == name);
    match (found.next(), found.next()) {
        (Some((_, value)), None) => value,
        _ => panic!("not one header {name} in {request:?}"),
    }
}

/// A request's body.
pub(crate) fn body(request: &Request) -> serde_json::Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// A customer's key that counts how often it unwraps and can be taken away.
/// "Wrapping" puts the place in front of the data key.
#[derive(Clone, Default)]
pub(crate) struct Kms {
    revoked: Arc<AtomicBool>,
    unwrapped: Arc<AtomicUsize>,
}

impl Kms {
    pub fn revoke(&self) {
        self.revoked.store(true, SeqCst);
    }

    pub fn unwrapped(&self) -> usize {
        self.unwrapped.load(SeqCst)
    }

    fn allowed(&self) -> Result<(), Error> {
        let (key, why) = ("test-kms k1".into(), "access was removed".into());
        match self.revoked.load(SeqCst) {
            true => Err(Error::Refused { key, why }),
            false => Ok(()),
        }
    }
}

impl KeyEncryptionKey for Kms {
    fn provider(&self) -> &'static str {
        "test-kms"
    }

    fn key_id(&self) -> &str {
        "k1"
    }

    fn wrap(&self, key: &DataKey, place: &Place<'_>, _: SystemTime) -> Result<Vec<u8>, Error> {
        self.allowed()?;
        Ok([&place.aad()[..], key.expose()].concat())
    }

    fn unwrap(&self, wrapped: &[u8], place: &Place<'_>, _: SystemTime) -> Result<DataKey, Error> {
        self.allowed()?;
        self.unwrapped.fetch_add(1, SeqCst);
        let key = wrapped.strip_prefix(&place.aad()[..]);
        key.and_then(DataKey::from_bytes)
            .ok_or_else(|| Error::Rejected {
                key: "test-kms k1".into(),
                why: "it is of another place".into(),
            })
    }
}

/// A folder of its own, gone at the end.
pub(crate) struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Folder {
        let folder = format!("crag-keys-{name}-{}", std::process::id());
        let path = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
