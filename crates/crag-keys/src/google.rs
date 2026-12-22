//! Google Cloud KMS.
//!
//! <https://docs.cloud.google.com/kms/docs/reference/rest/v1/projects.locations.keyRings.cryptoKeys/encrypt>
//! <https://docs.cloud.google.com/kms/docs/reference/rest/v1/projects.locations.keyRings.cryptoKeys/decrypt>

use crate::provider::{is_name, json, said, text, usual, Meaning, Remote};
use crate::token::Tokens;
use crate::{DataKey, Error, KeyEncryptionKey, Place, Request, Transport};
use crag_aws::Kept;
use crag_crypto::encoding::{base64, unbase64};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::SystemTime;
use zeroize::Zeroizing;

/// A symmetric key in Google Cloud KMS. [`Place::aad`] goes along as the
/// additional authenticated data.
///
/// Its token is in the variable `GOOGLE_OAUTH_ACCESS_TOKEN`, or comes from the
/// metadata service of a machine in Google Cloud, for the service account the
/// machine runs as.
pub struct GoogleKms {
    remote: Remote,
    tokens: Tokens,
}

// The CRC32C fields of both calls are optional and left out. TLS covers the
// way, and a data key that changed on it opens nothing.

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Encrypt<'a> {
    plaintext: &'a str,
    additional_authenticated_data: &'a str,
}

#[derive(Deserialize)]
struct Encrypted {
    ciphertext: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Decrypt<'a> {
    ciphertext: &'a str,
    additional_authenticated_data: &'a str,
}

#[derive(Deserialize)]
struct Decrypted {
    plaintext: Zeroizing<String>,
}

impl GoogleKms {
    /// `key` is the key's resource name,
    /// `projects/P/locations/L/keyRings/R/cryptoKeys/K`, without a version:
    /// Google encrypts with the primary one and knows which one to decrypt
    /// with. `env` reads a variable: `|name| std::env::var(name).ok()`.
    pub fn new(
        key: &str,
        transport: Arc<dyn Transport>,
        env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Result<GoogleKms, Error> {
        let parts: Vec<&str> = key.split('/').collect();
        let named = matches!(parts.as_slice(),
            ["projects", project, "locations", location, "keyRings", ring, "cryptoKeys", name]
                if [project, location, ring, name].iter().all(|part| is_name(part)));
        if !named {
            return Err(Error::Setup(format!(
                "{key:?} is not the name of a Google Cloud KMS key: \
                 projects/P/locations/L/keyRings/R/cryptoKeys/K"
            )));
        }
        // By its address, which needs no DNS and is one that crag_aws::Http
        // reaches without TLS.
        let question = Request::new(
            "GET",
            "http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/token",
        );
        Ok(GoogleKms {
            tokens: Tokens {
                env: Box::new(env),
                variable: "GOOGLE_OAUTH_ACCESS_TOKEN",
                question: question.header("Metadata-Flavor", "Google"),
                transport: transport.clone(),
                kept: Kept::default(),
            },
            remote: Remote {
                provider: "google-cloud-kms",
                key_id: key.into(),
                transport,
                read,
            },
        })
    }

    fn request(&self, action: &str, body: &impl Serialize) -> Request {
        let key = self.key_id();
        let url = format!("https://cloudkms.googleapis.com/v1/{key}:{action}");
        Request::new("POST", &url)
            .header("Content-Type", "application/json")
            .body(&json(body))
    }
}

impl KeyEncryptionKey for GoogleKms {
    fn provider(&self) -> &'static str {
        self.remote.provider
    }

    fn key_id(&self) -> &str {
        &self.remote.key_id
    }

    fn wrap(&self, key: &DataKey, place: &Place<'_>, now: SystemTime) -> Result<Vec<u8>, Error> {
        let body = Encrypt {
            plaintext: &Zeroizing::new(base64(key.expose())),
            additional_authenticated_data: &base64(&place.aad()),
        };
        let request = self.request("encrypt", &body);
        let answer: Encrypted = self.tokens.ask(&self.remote, request, now)?;
        let ciphertext = self.remote.bytes(unbase64(&answer.ciphertext))?;
        Ok(ciphertext.to_vec())
    }

    fn unwrap(&self, wrapped: &[u8], place: &Place<'_>, now: SystemTime) -> Result<DataKey, Error> {
        let body = Decrypt {
            ciphertext: &base64(wrapped),
            additional_authenticated_data: &base64(&place.aad()),
        };
        let request = self.request("decrypt", &body);
        let answer: Decrypted = self.tokens.ask(&self.remote, request, now)?;
        let key = self.remote.bytes(unbase64(&answer.plaintext))?;
        self.remote.data_key(&key)
    }
}

/// An error is a `google.rpc.Status`. A key version that is disabled or
/// destroyed is a `FAILED_PRECONDITION`, which has the HTTP status 400 like a
/// ciphertext that does not open.
fn read(status: u16, body: &Value) -> (Meaning, String) {
    let name = text(body, "/error/status");
    let meaning = match name {
        "FAILED_PRECONDITION" => Meaning::Refused,
        _ => usual(status),
    };
    (meaning, said(name, text(body, "/error/message")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, body, header, Script, PLACE};
    use serde_json::json;

    const KEY: &str = "projects/acme/locations/europe-west1/keyRings/crag/cryptoKeys/notes";

    fn kms(answers: &[(u16, &str)], token: Option<&'static str>) -> (Arc<Script>, GoogleKms) {
        let script = Script::new(answers);
        let kms = GoogleKms::new(KEY, script.clone(), move |name| {
            assert_eq!(name, "GOOGLE_OAUTH_ACCESS_TOKEN");
            token.map(str::to_string)
        });
        (script, kms.unwrap())
    }

    #[test]
    fn a_data_key_is_encrypted_with_the_machines_own_token() {
        let token = r#"{"access_token":"ya29.t0ken","expires_in":3599,"token_type":"Bearer"}"#;
        let answer = json!({
            "name": format!("{KEY}/cryptoKeyVersions/1"),
            "ciphertext": base64(b"wrapped"),
            "protectionLevel": "SOFTWARE",
        });
        let (script, kms) = kms(&[(200, token), (200, &answer.to_string())], None);
        let key = DataKey::from_bytes(&[7; 32]).unwrap();
        assert_eq!(kms.wrap(&key, &PLACE, at(0)).unwrap(), b"wrapped");

        let asked = script.asked();
        let [metadata, request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(metadata.method, "GET");
        assert_eq!(
            metadata.url,
            "http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/token"
        );
        assert_eq!(header(metadata, "Metadata-Flavor"), "Google");
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.url,
            format!("https://cloudkms.googleapis.com/v1/{KEY}:encrypt")
        );
        assert_eq!(header(request, "Authorization"), "Bearer ya29.t0ken");
        assert_eq!(header(request, "Content-Type"), "application/json");
        assert_eq!(
            body(request),
            json!({
                "plaintext": base64(&[7; 32]),
                "additionalAuthenticatedData": base64(&PLACE.aad()),
            })
        );
    }

    #[test]
    fn a_data_key_is_decrypted() {
        let answer = json!({"plaintext": base64(&[7; 32]), "usedPrimary": true});
        let (script, kms) = kms(&[(200, &answer.to_string())], Some("from-env"));
        let key = kms.unwrap(b"wrapped", &PLACE, at(0)).unwrap();
        assert_eq!(key.expose(), &[7; 32]);

        let asked = script.asked();
        let [request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(
            request.url,
            format!("https://cloudkms.googleapis.com/v1/{KEY}:decrypt")
        );
        assert_eq!(header(request, "Authorization"), "Bearer from-env");
        assert_eq!(
            body(request),
            json!({
                "ciphertext": base64(b"wrapped"),
                "additionalAuthenticatedData": base64(&PLACE.aad()),
            })
        );
    }

    #[test]
    fn each_error_has_its_meaning() {
        use Meaning::*;
        let cases = [
            (403, "PERMISSION_DENIED", Refused),
            (404, "NOT_FOUND", Refused),
            (400, "FAILED_PRECONDITION", Refused),
            (400, "INVALID_ARGUMENT", Rejected),
            (429, "RESOURCE_EXHAUSTED", Unavailable),
            (500, "INTERNAL", Unavailable),
            (503, "UNAVAILABLE", Unavailable),
            (504, "DEADLINE_EXCEEDED", Unavailable),
            (401, "UNAUTHENTICATED", Setup),
        ];
        for (code, name, meaning) in cases {
            let answer = json!({"error": {"code": code, "message": "said Google", "status": name}});
            let expected = (meaning, format!("{name}: said Google"));
            assert_eq!(read(code, &answer), expected);
        }
    }

    #[test]
    fn a_disabled_key_is_refused() {
        let version = format!("{KEY}/cryptoKeyVersions/1");
        let answer = json!({"error": {
            "code": 400,
            "message": format!("{version} is not enabled, current state is: DISABLED."),
            "status": "FAILED_PRECONDITION",
            "details": [{
                "@type": "type.googleapis.com/google.rpc.PreconditionFailure",
                "violations": [{"type": "KEY_DISABLED", "subject": version}],
            }],
        }});
        let (_, kms) = kms(&[(400, &answer.to_string())], Some("t"));
        let error = kms.unwrap(b"w", &PLACE, at(0)).err().unwrap();
        assert!(matches!(error, Error::Refused { .. }));
        assert!(error.to_string().ends_with("current state is: DISABLED."));
    }

    #[test]
    fn only_the_name_of_a_key_is_taken() {
        let new = |key: &str| GoogleKms::new(key, Script::new(&[]), |_| None);
        assert!(new("projects/example.com:p/locations/global/keyRings/r/cryptoKeys/k").is_ok());
        for bad in [
            "",
            "notes",
            "projects/p/locations/global/keyRings/r/cryptoKeys/",
            "projects/p/locations/global/keyRings/../cryptoKeys/k",
            "projects/p/locations/global/keyRings/r/cryptoKeys/k?x=",
            "projects/p/locations/global/keyRings/r/cryptoKeys/k/cryptoKeyVersions/1",
        ] {
            assert!(matches!(new(bad), Err(Error::Setup(_))), "{bad}");
        }
    }
}
