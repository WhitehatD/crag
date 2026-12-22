//! Azure Key Vault and Managed HSM.
//!
//! <https://learn.microsoft.com/en-us/rest/api/keyvault/keys/wrap-key/wrap-key>
//! <https://learn.microsoft.com/en-us/rest/api/keyvault/keys/unwrap-key/unwrap-key>

use crate::provider::{is_name, json, said, text, usual, Meaning, Remote};
use crate::token::Tokens;
use crate::{DataKey, Error, KeyEncryptionKey, Place, Request, Transport};
use crag_aws::Kept;
use crag_crypto::encoding::{base64url, unbase64url};
use crag_crypto::{ct_eq, sha256, Message};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use std::time::SystemTime;
use zeroize::Zeroizing;

/// Where vaults and managed HSMs are, in Azure's three clouds. A token goes to
/// one of these and nowhere else: a customer names the vault, and the token is
/// this server's.
/// <https://learn.microsoft.com/en-us/azure/key-vault/general/about-keys-secrets-certificates#dns-suffixes-for-object-identifiers>
const DOMAINS: [&str; 6] = [
    "vault.azure.net",
    "managedhsm.azure.net",
    "vault.azure.cn",
    "managedhsm.azure.cn",
    "vault.usgovcloudapi.net",
    "managedhsm.usgovcloudapi.net",
];

const ALGORITHM: &str = "RSA-OAEP-256";

/// An RSA key in Azure Key Vault or in a Managed HSM.
///
/// RSA-OAEP takes no associated data. So what is wrapped is the SHA-256 of
/// [`Place::aad`] followed by the data key, and the hash is compared after
/// unwrapping. OAEP does not let anyone change the one and keep the other.
///
/// The stored form begins with the version of the key that wrapped it, because
/// Azure unwraps with the version it is told: 32 characters, then the
/// ciphertext.
///
/// Its token is in the variable `AZURE_KEY_VAULT_TOKEN`, or comes from the
/// managed identity of the virtual machine. `AZURE_CLIENT_ID` says which one,
/// on a machine that has several.
pub struct AzureKeyVault {
    remote: Remote,
    tokens: Tokens,
}

#[derive(Serialize)]
struct Operation<'a> {
    alg: &'static str,
    value: &'a str,
}

#[derive(Deserialize)]
struct Wrapped {
    kid: String,
    value: String,
}

#[derive(Deserialize)]
struct Unwrapped {
    value: Zeroizing<String>,
}

impl AzureKeyVault {
    /// `key` is the key's URL without a version,
    /// `https://VAULT.vault.azure.net/keys/NAME`: the newest one wraps. `env`
    /// reads a variable: `|name| std::env::var(name).ok()`.
    pub fn new(
        key: &str,
        transport: Arc<dyn Transport>,
        env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Result<AzureKeyVault, Error> {
        let domain = domain(key).ok_or_else(|| {
            Error::Setup(format!(
                "{key:?} is not the URL of a key in Azure Key Vault, without its version: \
                 https://VAULT.vault.azure.net/keys/NAME"
            ))
        })?;
        let mut url = format!(
            "http://169.254.169.254/metadata/identity/oauth2/token\
             ?api-version=2018-02-01&resource=https%3A%2F%2F{domain}"
        );
        if let Some(id) = env("AZURE_CLIENT_ID").filter(|id| is_name(id)) {
            url += &format!("&client_id={id}");
        }
        Ok(AzureKeyVault {
            tokens: Tokens {
                env: Box::new(env),
                variable: "AZURE_KEY_VAULT_TOKEN",
                question: Request::new("GET", &url).header("Metadata", "true"),
                transport: transport.clone(),
                kept: Kept::default(),
            },
            remote: Remote {
                provider: "azure-key-vault",
                key_id: key.into(),
                transport,
                read,
            },
        })
    }

    fn request(&self, action: &str, value: &str) -> Request {
        let url = format!("{}/{action}?api-version=7.4", self.key_id());
        let alg = ALGORITHM;
        Request::new("POST", &url)
            .header("Content-Type", "application/json")
            .body(&json(&Operation { alg, value }))
    }

    fn foreign(&self) -> Error {
        self.remote
            .rejected("this is not a data key it wrapped for this entry")
    }
}

/// Which of [`DOMAINS`] a key's URL is in, if it is a key's URL.
fn domain(key: &str) -> Option<&'static str> {
    let (host, name) = key.strip_prefix("https://")?.split_once("/keys/")?;
    let (vault, domain) = host.split_once('.')?;
    let plain = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-';
    let good = !vault.is_empty() && vault.bytes().all(plain) && is_name(name);
    DOMAINS.into_iter().find(|known| good && *known == domain)
}

/// How long a key's version is.
const VERSION: usize = 32;

/// "A system-generated, 32 character string identifier."
fn is_version(text: &str) -> bool {
    text.len() == VERSION && text.bytes().all(|c| c.is_ascii_alphanumeric())
}

impl KeyEncryptionKey for AzureKeyVault {
    fn provider(&self) -> &'static str {
        self.remote.provider
    }

    fn key_id(&self) -> &str {
        &self.remote.key_id
    }

    fn wrap(&self, key: &DataKey, place: &Place<'_>, now: SystemTime) -> Result<Vec<u8>, Error> {
        let mut plain = Zeroizing::new([0; 64]);
        plain[..32].copy_from_slice(&sha256(Message::external(&place.aad())));
        plain[32..].copy_from_slice(key.expose());
        let value = Zeroizing::new(base64url(&*plain));
        let request = self.request("wrapkey", &value);
        let answer: Wrapped = self.tokens.ask(&self.remote, request, now)?;

        let version = answer.kid.rsplit('/').next().unwrap_or("");
        if !is_version(version) {
            let why = "it does not say which version of the key it used";
            return Err(self.remote.rejected(why));
        }
        let ciphertext = self.remote.bytes(unbase64url(&answer.value))?;
        Ok([version.as_bytes(), &ciphertext].concat())
    }

    fn unwrap(&self, wrapped: &[u8], place: &Place<'_>, now: SystemTime) -> Result<DataKey, Error> {
        let version = wrapped.get(..VERSION).map(std::str::from_utf8);
        let version = match version {
            Some(Ok(version)) if is_version(version) => version,
            _ => return Err(self.foreign()),
        };
        let action = format!("{version}/unwrapkey");
        let request = self.request(&action, &base64url(&wrapped[VERSION..]));
        let answer: Unwrapped = self.tokens.ask(&self.remote, request, now)?;

        let plain = self.remote.bytes(unbase64url(&answer.value))?;
        let hash = sha256(Message::external(&place.aad()));
        match plain.split_at_checked(hash.len()) {
            Some((bound, key)) if ct_eq(bound, &hash) => self.remote.data_key(key),
            _ => Err(self.foreign()),
        }
    }
}

/// <https://learn.microsoft.com/en-us/azure/key-vault/general/rest-error-codes>.
/// 409 is a key that was deleted and can still be recovered.
fn read(status: u16, body: &Value) -> (Meaning, String) {
    let meaning = match status {
        409 => Meaning::Refused,
        _ => usual(status),
    };
    let code = match text(body, "/error/innererror/code") {
        "" => text(body, "/error/code"),
        inner => inner,
    };
    (meaning, said(code, text(body, "/error/message")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{at, body, header, Script, PLACE};
    use serde_json::json;

    const KEY: &str = "https://myvault.vault.azure.net/keys/sdktestkey";
    const NEWEST: &str = "0698c2156c1a4e1da5b6bab6f6422fd6";

    fn vault(answers: &[(u16, &str)], token: Option<&'static str>) -> (Arc<Script>, AzureKeyVault) {
        let script = Script::new(answers);
        let vault = AzureKeyVault::new(KEY, script.clone(), move |name| {
            token
                .filter(|_| name == "AZURE_KEY_VAULT_TOKEN")
                .map(str::to_string)
        });
        (script, vault.unwrap())
    }

    /// What is wrapped for a place.
    fn plain(place: &Place<'_>, key: &[u8]) -> String {
        base64url(&[&sha256(Message::external(&place.aad()))[..], key].concat())
    }

    fn answer(value: &str) -> String {
        json!({"kid": format!("{KEY}/{NEWEST}"), "value": value}).to_string()
    }

    #[test]
    fn a_data_key_is_wrapped_with_the_machines_own_token() {
        let token = r#"{"access_token":"eyJ0eXAi","refresh_token":"","expires_in":"3599",
            "expires_on":"1506484173","resource":"https://vault.azure.net","token_type":"Bearer"}"#;
        let ciphertext = [0xfb; 256];
        let answers = [(200, token), (200, &answer(&base64url(&ciphertext)))];
        let (script, vault) = vault(&answers, None);
        let key = DataKey::from_bytes(&[7; 32]).unwrap();
        let wrapped = vault.wrap(&key, &PLACE, at(0)).unwrap();
        assert_eq!(wrapped, [NEWEST.as_bytes(), &ciphertext].concat());

        let asked = script.asked();
        let [metadata, request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(metadata.method, "GET");
        assert_eq!(
            metadata.url,
            "http://169.254.169.254/metadata/identity/oauth2/token\
             ?api-version=2018-02-01&resource=https%3A%2F%2Fvault.azure.net"
        );
        assert_eq!(header(metadata, "Metadata"), "true");
        assert_eq!(request.method, "POST");
        assert_eq!(request.url, format!("{KEY}/wrapkey?api-version=7.4"));
        assert_eq!(header(request, "Authorization"), "Bearer eyJ0eXAi");
        assert_eq!(header(request, "Content-Type"), "application/json");
        assert_eq!(
            body(request),
            json!({"alg": "RSA-OAEP-256", "value": plain(&PLACE, &[7; 32])})
        );
    }

    #[test]
    fn a_data_key_is_unwrapped_with_the_version_that_wrapped_it() {
        let wrapped = [NEWEST.as_bytes(), b"rsa"].concat();
        let answer = answer(&plain(&PLACE, &[7; 32]));
        let (script, vault) = vault(&[(200, &answer)], Some("t"));
        let key = vault.unwrap(&wrapped, &PLACE, at(0)).unwrap();
        assert_eq!(key.expose(), &[7; 32]);

        let asked = script.asked();
        let [request] = asked.as_slice() else {
            panic!("{asked:?}")
        };
        assert_eq!(
            request.url,
            format!("{KEY}/{NEWEST}/unwrapkey?api-version=7.4")
        );
        assert_eq!(
            body(request),
            json!({"alg": "RSA-OAEP-256", "value": base64url(b"rsa")})
        );
    }

    #[test]
    fn a_data_key_of_another_place_is_not_given_out() {
        let wrapped = [NEWEST.as_bytes(), b"rsa"].concat();
        let other = Place {
            entry: "other",
            ..PLACE
        };
        for value in [
            plain(&other, &[7; 32]),
            plain(&PLACE, &[7; 31]),
            base64url(&[7; 32]),
            base64url(&[7; 31]),
        ] {
            let (_, vault) = vault(&[(200, &answer(&value))], Some("t"));
            let error = vault.unwrap(&wrapped, &PLACE, at(0)).err().unwrap();
            assert!(matches!(error, Error::Rejected { .. }), "{error}");
        }
    }

    /// The version goes into a URL, and the store it comes from may have been
    /// written to by someone else.
    #[test]
    fn a_version_that_is_not_one_is_not_asked_for() {
        let (script, vault) = vault(&[], Some("t"));
        let path = "../../secrets/admin?x=0123456789";
        assert_eq!(path.len(), VERSION);
        for bad in [
            &b""[..],
            &NEWEST.as_bytes()[1..],
            &[0xff; 288],
            &[path.as_bytes(), b"rsa"].concat(),
        ] {
            let error = vault.unwrap(bad, &PLACE, at(0)).err().unwrap();
            assert!(matches!(error, Error::Rejected { .. }), "{error}");
        }
        assert!(script.asked().is_empty());
    }

    #[test]
    fn a_wrapped_key_without_its_version_is_not_taken() {
        let answer = json!({"kid": KEY, "value": "AAAA"}).to_string();
        let (_, vault) = vault(&[(200, &answer)], Some("t"));
        let key = DataKey::from_bytes(&[7; 32]).unwrap();
        assert!(vault.wrap(&key, &PLACE, at(0)).is_err());
    }

    #[test]
    fn each_error_has_its_meaning() {
        use Meaning::*;
        for (status, meaning) in [
            (403, Refused),
            (404, Refused),
            (409, Refused),
            (400, Rejected),
            (429, Unavailable),
            (503, Unavailable),
            (401, Setup),
        ] {
            let answer = json!({"error": {"code": "Code", "message": "said Azure"}});
            assert_eq!(read(status, &answer), (meaning, "Code: said Azure".into()));
        }
        let answer = json!({"error": {
            "code": "Forbidden",
            "message": "Operation unwrapKey is not allowed on a disabled key.",
            "innererror": {"code": "KeyDisabled"},
        }});
        let why = "KeyDisabled: Operation unwrapKey is not allowed on a disabled key.";
        assert_eq!(read(403, &answer), (Refused, why.into()));
        assert_eq!(read(500, &Value::Null), (Unavailable, String::new()));
    }

    #[test]
    fn a_token_goes_to_azure_alone_and_says_whose_it_is() {
        let asked_for = |key: &str| {
            let env = |name: &str| (name == "AZURE_CLIENT_ID").then(|| "client-1".into());
            let vault = AzureKeyVault::new(key, Script::new(&[]), env);
            vault.map(|vault| vault.tokens.question.url.clone())
        };
        for (vault, domain) in [
            ("a-1", "managedhsm.azure.net"),
            ("a", "vault.azure.cn"),
            ("a", "vault.usgovcloudapi.net"),
        ] {
            let url = asked_for(&format!("https://{vault}.{domain}/keys/k")).unwrap();
            let end = format!("&resource=https%3A%2F%2F{domain}&client_id=client-1");
            assert!(url.ends_with(&end), "{url}");
        }
        for bad in [
            "",
            "http://a.vault.azure.net/keys/k",
            "https://evil.example/keys/k",
            "https://a.vault.azure.net.evil.example/keys/k",
            "https://evil.example/a.vault.azure.net/keys/k",
            "https://evil.example#.vault.azure.net/keys/k",
            "https://evil.example\\.vault.azure.net/keys/k",
            "https://user@a.vault.azure.net/keys/k",
            "https://.vault.azure.net/keys/k",
            "https://a.vault.azure.net/secrets/k",
            "https://a.vault.azure.net/keys/",
            "https://a.vault.azure.net/keys/k/0698c2156c1a4e1da5b6bab6f6422fd6",
        ] {
            assert!(matches!(asked_for(bad), Err(Error::Setup(_))), "{bad}");
        }
    }
}
