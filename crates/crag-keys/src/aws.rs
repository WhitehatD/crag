//! AWS KMS.
//!
//! <https://docs.aws.amazon.com/kms/latest/APIReference/API_Encrypt.html>
//! <https://docs.aws.amazon.com/kms/latest/APIReference/API_Decrypt.html>

use crate::provider::{json, said, text, usual, Meaning, Remote};
use crate::{Chain, DataKey, Error, KeyEncryptionKey, Place, Request, Transport};
use crag_aws::Signer;
use crag_crypto::encoding::{base64, unbase64};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::SystemTime;
use zeroize::Zeroizing;

/// In a FIPS build the requests go to AWS's FIPS endpoints. China has none.
const HOST: &str = if cfg!(feature = "fips") {
    "kms-fips"
} else {
    "kms"
};

/// A symmetric key in AWS KMS.
///
/// The [`Place`] goes along as the encryption context, under `crag:core`,
/// `crag:entry`, `crag:sealer` and `crag:version`. AWS writes it into the
/// CloudTrail log of the key's account, and the key's policy can demand a
/// certain core.
pub struct AwsKms {
    remote: Remote,
    region: String,
    url: String,
    credentials: Arc<Chain>,
}

#[derive(Serialize)]
struct Context<'a> {
    #[serde(rename = "crag:core")]
    core: &'a str,
    #[serde(rename = "crag:entry")]
    entry: &'a str,
    #[serde(rename = "crag:sealer")]
    sealer: &'a str,
    #[serde(rename = "crag:version")]
    version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Encrypt<'a> {
    key_id: &'a str,
    plaintext: &'a str,
    encryption_context: Context<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Encrypted {
    ciphertext_blob: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Decrypt<'a> {
    key_id: &'a str,
    ciphertext_blob: &'a str,
    encryption_context: Context<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Decrypted {
    plaintext: Zeroizing<String>,
}

impl AwsKms {
    /// `key` is the key's ARN, `arn:aws:kms:REGION:ACCOUNT:key/ID`. The ARN of
    /// an alias works too, until somebody points the alias at another key:
    /// what the first one wrapped does not open then.
    pub fn new(
        key: &str,
        credentials: Arc<Chain>,
        transport: Arc<dyn Transport>,
    ) -> Result<AwsKms, Error> {
        let parts: Vec<&str> = key.splitn(6, ':').collect();
        let region = match parts.as_slice() {
            ["arn", _, "kms", region, _, name]
                if name.starts_with("key/") || name.starts_with("alias/") =>
            {
                *region
            }
            _ => "",
        };
        let url = crag_aws::endpoint(HOST, region).map_err(|_| {
            Error::Setup(format!(
                "{key:?} is not the ARN of an AWS KMS key: arn:aws:kms:REGION:ACCOUNT:key/ID"
            ))
        })?;
        Ok(AwsKms {
            region: region.into(),
            url,
            credentials,
            remote: Remote {
                provider: "aws-kms",
                key_id: key.into(),
                transport,
                read,
            },
        })
    }

    fn ask<T: DeserializeOwned>(
        &self,
        action: &str,
        body: &impl Serialize,
        now: SystemTime,
    ) -> Result<T, Error> {
        let mut request = Request::new("POST", &self.url)
            .header("Content-Type", "application/x-amz-json-1.1")
            .header("X-Amz-Target", &format!("TrentService.{action}"))
            .body(&json(body));
        let unsigned = |e: crag_aws::Error| Error::Setup(e.to_string());
        Signer {
            credentials: &self.credentials.credentials(now).map_err(unsigned)?,
            region: &self.region,
            service: "kms",
        }
        .sign(&mut request, now)
        .map_err(unsigned)?;
        self.remote.ask(&request)
    }
}

fn context<'a>(place: &Place<'a>) -> Context<'a> {
    Context {
        core: place.core,
        entry: place.entry,
        sealer: place.sealer,
        version: place.version.to_string(),
    }
}

impl KeyEncryptionKey for AwsKms {
    fn provider(&self) -> &'static str {
        self.remote.provider
    }

    fn key_id(&self) -> &str {
        &self.remote.key_id
    }

    fn wrap(&self, key: &DataKey, place: &Place<'_>, now: SystemTime) -> Result<Vec<u8>, Error> {
        let body = Encrypt {
            key_id: self.key_id(),
            plaintext: &Zeroizing::new(base64(key.expose())),
            encryption_context: context(place),
        };
        let answer: Encrypted = self.ask("Encrypt", &body, now)?;
        Ok(self
            .remote
            .bytes(unbase64(&answer.ciphertext_blob))?
            .to_vec())
    }

    fn unwrap(&self, wrapped: &[u8], place: &Place<'_>, now: SystemTime) -> Result<DataKey, Error> {
        let body = Decrypt {
            // Without it, KMS would take any key that this server may use.
            key_id: self.key_id(),
            ciphertext_blob: &base64(wrapped),
            encryption_context: context(place),
        };
        let answer: Decrypted = self.ask("Decrypt", &body, now)?;
        let key = self.remote.bytes(unbase64(&answer.plaintext))?;
        self.remote.data_key(&key)
    }
}

/// The names are in the errors of the two actions and in KMS's common errors.
/// AWS can put a namespace before a name and a URL after it:
/// <https://smithy.io/2.0/aws/protocols/aws-json-1_1-protocol.html#operation-error-serialization>
fn read(status: u16, body: &Value) -> (Meaning, String) {
    let name = text(body, "/__type");
    let name = name.split(':').next().unwrap_or("");
    let name = name.rsplit('#').next().unwrap_or("");
    let meaning = match name {
        "AccessDeniedException"
        | "DisabledException"
        | "KMSInvalidStateException"
        | "NotFoundException" => Meaning::Refused,
        "InvalidCiphertextException" | "IncorrectKeyException" => Meaning::Rejected,
        "ThrottlingException" => Meaning::Unavailable,
        // What is left of 4xx is about how the request is made or signed.
        _ => match usual(status) {
            Meaning::Unavailable => Meaning::Unavailable,
            _ => Meaning::Setup,
        },
    };
    let message = match text(body, "/message") {
        "" => text(body, "/Message"),
        message => message,
    };
    (meaning, said(name, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, body, header, Script, PLACE};
    use serde_json::json;

    const KEY: &str = "arn:aws:kms:us-west-2:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab";

    fn kms(key: &str, answers: &[(u16, &str)]) -> (Arc<Script>, AwsKms) {
        let script = Script::new(answers);
        let chain = Chain::with_env(script.clone(), |name| match name {
            "AWS_ACCESS_KEY_ID" => Some("AKIDEXAMPLE".into()),
            "AWS_SECRET_ACCESS_KEY" => Some("s3cret".into()),
            _ => None,
        });
        let kms = AwsKms::new(key, Arc::new(chain), script.clone()).unwrap();
        (script, kms)
    }

    /// The form of the example in the documentation of `Encrypt`.
    #[test]
    fn a_data_key_is_encrypted_for_its_place() {
        let answer = format!(
            r#"{{"CiphertextBlob":"CiDPoCH188S6","KeyId":"{KEY}","EncryptionAlgorithm":"SYMMETRIC_DEFAULT"}}"#
        );
        let (script, kms) = kms(KEY, &[(200, &answer)]);
        let key = DataKey::from_bytes(&[7; 32]).unwrap();
        let wrapped = kms.wrap(&key, &PLACE, at(1_463_517_505)).unwrap();
        assert_eq!(wrapped, unbase64("CiDPoCH188S6").unwrap());

        let asked = script.asked();
        let [request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        let url = match cfg!(feature = "fips") {
            true => "https://kms-fips.us-west-2.amazonaws.com/",
            false => "https://kms.us-west-2.amazonaws.com/",
        };
        assert_eq!(
            (request.method.as_str(), request.url.as_str()),
            ("POST", url)
        );
        assert_eq!(header(request, "X-Amz-Target"), "TrentService.Encrypt");
        assert_eq!(
            header(request, "Content-Type"),
            "application/x-amz-json-1.1"
        );
        assert_eq!(header(request, "X-Amz-Date"), "20160517T203825Z");
        let signed =
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20160517/us-west-2/kms/aws4_request, \
                      SignedHeaders=content-type;host;x-amz-date;x-amz-target, Signature=";
        assert!(header(request, "Authorization").starts_with(signed));
        assert_eq!(
            body(request),
            json!({
                "KeyId": KEY,
                "Plaintext": base64(&[7; 32]),
                "EncryptionContext": {
                    "crag:core": "acme/notes", "crag:entry": "9f2c41d7",
                    "crag:sealer": "4f1c", "crag:version": "3",
                },
            })
        );
    }

    #[test]
    fn a_data_key_is_decrypted_with_this_key_alone() {
        let answer = format!(r#"{{"KeyId":"{KEY}","Plaintext":"{}"}}"#, base64(&[7; 32]));
        let short = r#"{"Plaintext":"VGhpcyBpcyBEYXkgMSBmb3IgdGhlIEludGVybmV0Cg=="}"#;
        let (script, kms) = kms(KEY, &[(200, &answer), (200, short)]);
        let key = kms.unwrap(b"wrapped", &PLACE, at(1_463_517_505)).unwrap();
        assert_eq!(key.expose(), &[7; 32]);

        let asked = script.asked();
        let [request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(header(request, "X-Amz-Target"), "TrentService.Decrypt");
        assert_eq!(
            body(request),
            json!({
                "KeyId": KEY,
                "CiphertextBlob": base64(b"wrapped"),
                "EncryptionContext": {
                    "crag:core": "acme/notes", "crag:entry": "9f2c41d7",
                    "crag:sealer": "4f1c", "crag:version": "3",
                },
            })
        );
        let no_key = kms.unwrap(b"wrapped", &PLACE, at(1_463_517_505));
        assert!(matches!(no_key, Err(Error::Rejected { .. })));
    }

    #[test]
    fn each_error_has_its_meaning() {
        use Meaning::*;
        let cases = [
            (400, "AccessDeniedException", Refused),
            (400, "DisabledException", Refused),
            (400, "KMSInvalidStateException", Refused),
            (400, "NotFoundException", Refused),
            (400, "InvalidCiphertextException", Rejected),
            (400, "IncorrectKeyException", Rejected),
            (400, "ThrottlingException", Unavailable),
            (500, "KeyUnavailableException", Unavailable),
            (500, "DependencyTimeoutException", Unavailable),
            (503, "ServiceUnavailable", Unavailable),
            (400, "InvalidKeyUsageException", Setup),
            (400, "ExpiredTokenException", Setup),
            (403, "UnrecognizedClientException", Setup),
        ];
        for (status, name, meaning) in cases {
            for full in [
                name.to_string(),
                format!("com.amazonaws.kms#{name}:http://x/"),
            ] {
                let answer = json!({"__type": full, "message": "said AWS"});
                let expected = (meaning, format!("{name}: said AWS"));
                assert_eq!(read(status, &answer), expected);
            }
        }
        assert_eq!(read(502, &Value::Null), (Unavailable, String::new()));
        assert_eq!(read(400, &json!({"__type": "X"})), (Setup, "X".into()));
    }

    #[test]
    fn a_customer_who_removed_access_is_named() {
        let answer = r#"{"__type":"AccessDeniedException","Message":"no resource-based policy allows the kms:Decrypt action"}"#;
        let (_, kms) = kms(KEY, &[(400, answer)]);
        let error = kms.unwrap(b"w", &PLACE, at(0)).err().unwrap();
        assert_eq!(
            error.to_string(),
            format!(
                "the owner of aws-kms {KEY} does not let this server use it: \
                 AccessDeniedException: no resource-based policy allows the kms:Decrypt action"
            )
        );
    }

    #[test]
    fn the_arn_says_where_the_key_is() {
        let url = |key: &str| kms(key, &[]).1.url;
        assert!(url("arn:aws-cn:kms:cn-north-1:1:key/a").ends_with(".cn-north-1.amazonaws.com.cn/"));
        assert!(url("arn:aws:kms:eu-west-1:1:alias/crag").ends_with(".eu-west-1.amazonaws.com/"));
        for bad in [
            "",
            "alias/crag",
            "1234abcd-12ab-34cd-56ef-1234567890ab",
            "arn:aws:s3:eu-west-1:1:key/a",
            "arn:aws:kms:eu-west-1:1:user/a",
            "arn:aws:kms:evil.example/#:1:key/a",
            "arn:aws:kms::1:key/a",
        ] {
            let script = Script::new(&[]);
            let chain = Arc::new(Chain::new(script.clone()));
            let made = AwsKms::new(bad, chain, script);
            assert!(matches!(made, Err(Error::Setup(_))), "{bad}");
        }
    }

    #[test]
    fn without_credentials_nothing_is_sent() {
        let script = Script::new(&[(0, "")]);
        let chain = Chain::with_env(script.clone(), |name| {
            (name == "AWS_ACCESS_KEY_ID").then(|| "AKIDEXAMPLE".into())
        });
        let kms = AwsKms::new(KEY, Arc::new(chain), script.clone()).unwrap();
        let error = kms.unwrap(b"w", &PLACE, at(0)).err().unwrap();
        assert!(matches!(error, Error::Setup(_)), "{error}");
        assert!(script.asked().is_empty());
    }
}
