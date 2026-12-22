//! HashiCorp Vault's transit engine.
//!
//! <https://developer.hashicorp.com/vault/api-docs/secret/transit#encrypt-data>
//! <https://developer.hashicorp.com/vault/api-docs/secret/transit#decrypt-data>

use crate::provider::{is_name, json, usual, Meaning, Remote};
use crate::{DataKey, Error, KeyEncryptionKey, Place, Request, Transport};
use crag_crypto::encoding::{base64, unbase64};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::SystemTime;
use zeroize::Zeroizing;

/// Where a transit key is.
#[derive(Debug, Clone, Copy)]
pub struct TransitKey<'a> {
    /// `https://vault.example:8200`.
    pub address: &'a str,
    /// The namespace, `team-a` or `team-a/project-b`, in Vault Enterprise and
    /// HCP Vault.
    pub namespace: Option<&'a str>,
    /// Where the engine is mounted: `transit`, unless somebody chose
    /// otherwise.
    pub mount: &'a str,
    pub name: &'a str,
}

/// An AES-GCM or ChaCha20-Poly1305 key in Vault's transit engine.
/// [`Place::aad`] goes along as `associated_data`, which needs Vault 1.13 or
/// OpenBao.
pub struct VaultTransit {
    remote: Remote,
    /// The URL up to the action, and from the action on.
    url: (String, String),
    namespace: Option<String>,
    token: Box<dyn Fn() -> Option<String> + Send + Sync>,
}

#[derive(Serialize)]
struct Encrypt<'a> {
    plaintext: &'a str,
    associated_data: &'a str,
}

#[derive(Serialize)]
struct Decrypt<'a> {
    ciphertext: &'a str,
    associated_data: &'a str,
}

/// Every answer of Vault has its fields in `data`.
#[derive(Deserialize)]
struct Answer<T> {
    data: T,
}

#[derive(Deserialize)]
struct Encrypted {
    ciphertext: String,
}

#[derive(Deserialize)]
struct Decrypted {
    plaintext: Zeroizing<String>,
}

impl VaultTransit {
    /// `token` gives a Vault token and is asked before each request, so one
    /// that Vault Agent renews in a file is picked up:
    /// `|| std::fs::read_to_string("/run/vault/token").ok()`.
    pub fn new(
        key: TransitKey<'_>,
        transport: Arc<dyn Transport>,
        token: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Result<VaultTransit, Error> {
        let bad = |what: &str, text: &str| Error::Setup(format!("{text:?} is not {what}"));
        let address = key.address.trim_end_matches('/');
        let host = address.strip_prefix("https://").unwrap_or("");
        // An IPv6 address is in brackets.
        if !is_name(&host.replace(['[', ']'], "")) {
            let what = "the address of a Vault server: https://HOST:PORT";
            return Err(bad(what, key.address));
        }
        let path = |text: &str| text.trim_matches('/').split('/').all(is_name);
        if let Some(namespace) = key.namespace.filter(|namespace| !path(namespace)) {
            return Err(bad("a Vault namespace", namespace));
        }
        if !path(key.mount) {
            return Err(bad("where a transit engine is mounted", key.mount));
        }
        if !is_name(key.name) {
            return Err(bad("the name of a transit key", key.name));
        }
        let mount = key.mount.trim_matches('/');
        let namespace = key.namespace.map(|text| text.trim_matches('/').to_string());
        let within = namespace.as_ref().map(|text| format!("{text}/"));
        Ok(VaultTransit {
            url: (format!("{address}/v1/{mount}/"), format!("/{}", key.name)),
            token: Box::new(token),
            remote: Remote {
                provider: "vault-transit",
                key_id: format!(
                    "{address}/v1/{}{mount}/keys/{}",
                    within.unwrap_or_default(),
                    key.name
                ),
                transport,
                read,
            },
            namespace,
        })
    }

    fn ask<T: DeserializeOwned>(&self, action: &str, body: &impl Serialize) -> Result<T, Error> {
        let token = (self.token)().map(Zeroizing::new);
        let token = token.as_ref().map_or("", |token| token.trim());
        if token.is_empty() {
            let key = self.key_id();
            return Err(Error::Setup(format!("there is no Vault token for {key}")));
        }
        let mut request = Request::new("POST", &[&self.url.0, action, &self.url.1].concat())
            .header("Content-Type", "application/json")
            .header("X-Vault-Token", token)
            .body(&json(body));
        if let Some(namespace) = &self.namespace {
            request = request.header("X-Vault-Namespace", namespace);
        }
        let answer: Answer<T> = self.remote.ask(&request)?;
        Ok(answer.data)
    }
}

impl KeyEncryptionKey for VaultTransit {
    fn provider(&self) -> &'static str {
        self.remote.provider
    }

    fn key_id(&self) -> &str {
        &self.remote.key_id
    }

    /// Vault's own text, `vault:v1:...`, which says which version of the key
    /// it is under.
    fn wrap(&self, key: &DataKey, place: &Place<'_>, _: SystemTime) -> Result<Vec<u8>, Error> {
        let body = Encrypt {
            plaintext: &Zeroizing::new(base64(key.expose())),
            associated_data: &base64(&place.aad()),
        };
        let answer: Encrypted = self.ask("encrypt", &body)?;
        Ok(answer.ciphertext.into_bytes())
    }

    fn unwrap(&self, wrapped: &[u8], place: &Place<'_>, _: SystemTime) -> Result<DataKey, Error> {
        let ciphertext = std::str::from_utf8(wrapped)
            .map_err(|_| self.remote.rejected("this is not a text it made"))?;
        let body = Decrypt {
            ciphertext,
            associated_data: &base64(&place.aad()),
        };
        let answer: Decrypted = self.ask("decrypt", &body)?;
        let key = self.remote.bytes(unbase64(&answer.plaintext))?;
        self.remote.data_key(&key)
    }
}

/// <https://developer.hashicorp.com/vault/api-docs#http-status-codes>. An
/// error is a list of texts and has no code. A key that is gone, and one whose
/// old versions may no longer decrypt, have the status 400 like a ciphertext
/// that does not open, so those two are known by their text
/// (`path_decrypt.go` and `ErrTooOld` in Vault's source).
fn read(status: u16, body: &Value) -> (Meaning, String) {
    let errors = body["errors"].as_array().into_iter().flatten();
    let errors: Vec<&str> = errors.filter_map(Value::as_str).collect();
    let why = errors.join("; ");
    let gone = ["encryption key not found", "disallowed by policy"];
    let meaning = match status {
        400 if gone.iter().any(|text| why.contains(text)) => Meaning::Refused,
        // A replica that is behind or does not serve this.
        412 | 472 | 473 => Meaning::Unavailable,
        _ => usual(status),
    };
    (meaning, why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, body, header, Script, PLACE};
    use serde_json::json;

    const KEY: TransitKey<'static> = TransitKey {
        address: "https://vault.acme.example:8200",
        namespace: None,
        mount: "transit",
        name: "crag-notes",
    };

    fn vault(key: TransitKey<'_>, answers: &[(u16, &str)]) -> (Arc<Script>, VaultTransit) {
        let script = Script::new(answers);
        let vault = VaultTransit::new(key, script.clone(), || Some("hvs.t0ken\n".into()));
        (script, vault.unwrap())
    }

    #[test]
    fn a_data_key_is_encrypted_for_its_place() {
        let text = "vault:v1:XjsPWPjqPrBi1N2Ms2s1QM798YyFWnO4TR4lsFA=";
        let answer = json!({"data": {"ciphertext": text, "key_version": 1}}).to_string();
        let (script, vault) = vault(KEY, &[(200, &answer)]);
        let key = DataKey::from_bytes(&[7; 32]).unwrap();
        let wrapped = vault.wrap(&key, &PLACE, at(0)).unwrap();
        assert_eq!(wrapped, text.as_bytes());

        let asked = script.asked();
        let [request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            "https://vault.acme.example:8200/v1/transit/encrypt/crag-notes"
        );
        assert_eq!(header(request, "X-Vault-Token"), "hvs.t0ken");
        assert_eq!(header(request, "Content-Type"), "application/json");
        assert!(!format!("{request:?}").contains("Namespace"));
        assert_eq!(
            body(request),
            json!({
                "plaintext": base64(&[7; 32]),
                "associated_data": base64(&PLACE.aad()),
            })
        );
    }

    #[test]
    fn a_data_key_is_decrypted_in_its_namespace() {
        let answer = json!({"data": {"plaintext": base64(&[7; 32])}}).to_string();
        let key = TransitKey {
            address: "https://vault.acme.example:8200/",
            namespace: Some("team-a/project-b/"),
            mount: "/keys/transit/",
            ..KEY
        };
        let (script, vault) = vault(key, &[(200, &answer)]);
        let unwrapped = vault.unwrap(b"vault:v1:abc", &PLACE, at(0)).unwrap();
        assert_eq!(unwrapped.expose(), &[7; 32]);
        assert_eq!(
            vault.key_id(),
            "https://vault.acme.example:8200/v1/team-a/project-b/keys/transit/keys/crag-notes"
        );

        let asked = script.asked();
        let [request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(
            request.url,
            "https://vault.acme.example:8200/v1/keys/transit/decrypt/crag-notes"
        );
        assert_eq!(header(request, "X-Vault-Namespace"), "team-a/project-b");
        assert_eq!(
            body(request),
            json!({
                "ciphertext": "vault:v1:abc",
                "associated_data": base64(&PLACE.aad()),
            })
        );
    }

    /// The texts are those of Vault's source.
    #[test]
    fn each_error_has_its_meaning() {
        use Meaning::*;
        for (status, why, meaning) in [
            (403, "permission denied", Refused),
            (404, "no handler for route \"transit/decrypt/k\"", Refused),
            (400, "encryption key not found", Refused),
            (
                400,
                "ciphertext or signature version is disallowed by policy (too old)",
                Refused,
            ),
            (400, "cipher: message authentication failed", Rejected),
            (400, "invalid ciphertext: no prefix", Rejected),
            (412, "required index state not present", Unavailable),
            (
                429,
                "request path \"x\": rate limit quota exceeded",
                Unavailable,
            ),
            (503, "Vault is sealed", Unavailable),
            (307, "", Setup),
        ] {
            assert_eq!(
                read(status, &json!({"errors": [why]})),
                (meaning, why.into())
            );
        }
        let two = json!({"errors": ["permission denied", "invalid token"]});
        assert_eq!(read(403, &two).1, "permission denied; invalid token");
        assert_eq!(read(503, &Value::Null), (Unavailable, String::new()));
    }

    #[test]
    fn without_a_token_nothing_is_sent() {
        let script = Script::new(&[]);
        for token in [None, Some(" \n")] {
            let token = move || token.map(str::to_string);
            let vault = VaultTransit::new(KEY, script.clone(), token).unwrap();
            let error = vault.unwrap(b"vault:v1:abc", &PLACE, at(0)).err().unwrap();
            assert!(matches!(error, Error::Setup(_)), "{error}");
        }
        assert!(script.asked().is_empty());
    }

    #[test]
    fn a_place_that_cannot_be_one_is_not_taken() {
        let new = |key| VaultTransit::new(key, Script::new(&[]), || None);
        for address in ["https://10.0.0.5:8200", "https://[fd00::5]:8200"] {
            assert!(new(TransitKey { address, ..KEY }).is_ok(), "{address}");
        }
        for address in [
            "",
            "http://vault.example:8200",
            "https://",
            "https://vault.example/v1",
            "https://vault.example?x",
            "https://user@vault.example",
        ] {
            let made = new(TransitKey { address, ..KEY });
            assert!(matches!(made, Err(Error::Setup(_))), "{address}");
        }
        for bad in ["", "..", "a/../b", "a?b", "a//b"] {
            assert!(new(TransitKey { mount: bad, ..KEY }).is_err(), "{bad}");
            assert!(new(TransitKey { name: bad, ..KEY }).is_err(), "{bad}");
            let namespace = Some(bad);
            assert!(new(TransitKey { namespace, ..KEY }).is_err(), "{bad}");
        }
        assert!(new(TransitKey { name: "a/b", ..KEY }).is_err());
    }
}
