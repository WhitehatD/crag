//! Where credentials come from: the first of five sources that is set up.

use crate::http::{AGENTS, METADATA};
use crate::kept::Kept;
use crate::profile::{self, Settings};
use crate::{sts, Credentials, Error, Request, Response, Transport};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

type Env = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;
type Found = Result<Option<Credentials>, Error>;

/// The credential chain, in the order the AWS SDK for Rust uses:
///
/// 1. `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, with
///    `AWS_SESSION_TOKEN` when there is one.
/// 2. The profile `AWS_PROFILE` names, or `default`, in the shared
///    `credentials` and `config` files.
/// 3. A web identity: `AWS_WEB_IDENTITY_TOKEN_FILE` and `AWS_ROLE_ARN`, as
///    EKS sets them for a service account with a role (IRSA).
/// 4. The ECS or EKS agent: `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` or
///    `AWS_CONTAINER_CREDENTIALS_FULL_URI`.
/// 5. The EC2 instance metadata service, version 2 only.
///
/// A source that is set up and fails ends the search with an error. Going on
/// would answer with another identity than the one the machine was given. A
/// default profile file that cannot be opened is not a source that is set up,
/// unless `AWS_PROFILE` asks for what is in it.
pub struct Chain {
    transport: Arc<dyn Transport>,
    env: Env,
    kept: Kept<Credentials, Error>,
}

/// How long before they expire credentials are asked for again.
const EARLY: Duration = Duration::from_secs(5 * 60);

/// Profile settings that mean "get the credentials another way", each of
/// them a way this chain does not have.
const NOT_READ: [&str; 5] = [
    "role_arn",
    "web_identity_token_file",
    "sso_session",
    "sso_start_url",
    "login_session",
];

impl Chain {
    /// A chain over this process's environment.
    pub fn new(transport: Arc<dyn Transport>) -> Chain {
        Chain::with_env(transport, |name| std::env::var(name).ok())
    }

    /// A chain that reads its variables from `env`.
    pub fn with_env(
        transport: Arc<dyn Transport>,
        env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Chain {
        Chain {
            transport,
            env: Box::new(env),
            kept: Kept::default(),
        }
    }

    /// Credentials to sign with at `now`.
    ///
    /// Temporary ones are kept and asked for again 5 minutes before they
    /// expire; when that fails, the ones in hand serve until they do expire.
    /// Long-lived keys are read again each time, so a rotated key is picked
    /// up. Threads that ask together wait for one answer, and an error stands
    /// for 5 seconds: see [`Kept`].
    pub fn credentials(&self, now: SystemTime) -> Result<Credentials, Error> {
        self.credentials_at(now, Instant::now())
    }

    fn credentials_at(&self, now: SystemTime, asked: Instant) -> Result<Credentials, Error> {
        self.kept.get(now, asked, EARLY, || {
            let found = self.find(now)?;
            let until = found.expires_at;
            Ok((found, until))
        })
    }

    /// The region from `AWS_REGION`, `AWS_DEFAULT_REGION` or the profile.
    pub fn region(&self) -> Option<String> {
        self.var("AWS_REGION")
            .or_else(|| self.var("AWS_DEFAULT_REGION"))
            .or_else(|| {
                let (_, settings) = self.profile().ok()?;
                Some(settings?.get("region")?.to_string())
            })
            .filter(|region| !region.is_empty())
    }

    fn find(&self, now: SystemTime) -> Result<Credentials, Error> {
        if let Some(found) = self.environment()? {
            return Ok(found);
        }
        if let Some(found) = self.shared_profile()? {
            return Ok(found);
        }
        if let Some(found) = self.web_identity(now)? {
            return Ok(found);
        }
        if let Some(found) = self.container_agent()? {
            return Ok(found);
        }
        self.instance_role()
    }

    /// A variable's value, trimmed; one that is empty counts as not set.
    fn var(&self, name: &str) -> Option<String> {
        let value = Zeroizing::new((self.env)(name)?);
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_string())
    }

    fn secret(&self, name: &str) -> Option<Zeroizing<String>> {
        self.var(name).map(Zeroizing::new)
    }

    fn environment(&self) -> Found {
        let id = self.secret("AWS_ACCESS_KEY_ID");
        let secret = self.secret("AWS_SECRET_ACCESS_KEY");
        let token = self.secret("AWS_SESSION_TOKEN");
        match (id, secret) {
            (Some(id), Some(secret)) => {
                let token = token.as_ref().map(|t| t.as_str());
                Ok(Some(Credentials::new(&id, &secret, token, None)))
            }
            (None, None) => Ok(None),
            _ => source(
                "the environment",
                "AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are set only together",
            ),
        }
    }

    /// The profile's name and its settings, when either file has it.
    fn profile(&self) -> Result<(String, Option<Settings>), Error> {
        let named = self.var("AWS_PROFILE");
        let name = named.clone().unwrap_or_else(|| "default".into());
        let config = self.aws_file("AWS_CONFIG_FILE", "config")?;
        let credentials = self.aws_file("AWS_SHARED_CREDENTIALS_FILE", "credentials")?;
        let settings = profile::read(&config, &credentials, &name);
        if named.is_some() && settings.is_none() {
            return source(
                "the shared profile files",
                format!("no profile is named {name:?}, which AWS_PROFILE asks for"),
            );
        }
        Ok((name, settings))
    }

    /// One of the shared files; empty when there is none.
    ///
    /// The default path is tried on every machine, so a file there that cannot
    /// be opened (in another user's home, or below `/dev/null`) counts as none,
    /// as in AWS's own SDKs. It is an error when someone named the file or a
    /// profile, or when the file opens and is not text.
    fn aws_file(&self, variable: &str, name: &str) -> Result<Zeroizing<String>, Error> {
        use std::io::ErrorKind::{InvalidData, NotFound};
        let home = self.var("HOME").or_else(|| self.var("USERPROFILE"));
        let home = home.map(PathBuf::from);
        let named = self.var(variable);
        let asked_for = named.is_some() || self.var("AWS_PROFILE").is_some();
        let path = match (named, home) {
            (Some(path), Some(home)) if path.starts_with("~/") => home.join(&path[2..]),
            (Some(path), _) => path.into(),
            (None, Some(home)) => home.join(".aws").join(name),
            (None, None) => return Ok(Zeroizing::default()),
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Zeroizing::new(text)),
            Err(e) if e.kind() == NotFound || !(asked_for || e.kind() == InvalidData) => {
                Ok(Zeroizing::default())
            }
            Err(e) => source(
                "the shared profile files",
                format!("{} cannot be read: {}", path.display(), e.kind()),
            ),
        }
    }

    fn shared_profile(&self) -> Found {
        const FROM: &str = "the shared profile files";
        let (name, Some(settings)) = self.profile()? else {
            return Ok(None);
        };
        let get = |setting: &str| {
            let value = settings.get(setting).map(|value| value.as_str());
            value.filter(|value| !value.is_empty())
        };
        let elsewhere = |setting: &str| {
            source(
                FROM,
                format!(
                    "profile {name:?} uses {setting}, which crag does not read. Put what \
                     `aws configure export-credentials --profile {name} --format env` \
                     prints in the environment instead"
                ),
            )
        };
        if let Some(setting) = NOT_READ.iter().find(|setting| get(setting).is_some()) {
            return elsewhere(setting);
        }
        match (get("aws_access_key_id"), get("aws_secret_access_key")) {
            (Some(id), Some(secret)) => {
                let token = get("aws_session_token");
                Ok(Some(Credentials::new(id, secret, token, None)))
            }
            (None, None) if get("credential_process").is_some() => elsewhere("credential_process"),
            (None, None) => Ok(None),
            _ => source(FROM, format!("profile {name:?} has half of a key pair")),
        }
    }

    fn web_identity(&self, now: SystemTime) -> Found {
        const FROM: &str = "the web identity token";
        let (file, role) = match (
            self.var("AWS_WEB_IDENTITY_TOKEN_FILE"),
            self.var("AWS_ROLE_ARN"),
        ) {
            (Some(file), Some(role)) => (file, role),
            (None, _) => return Ok(None),
            (Some(_), None) => return source(FROM, "AWS_ROLE_ARN is not set"),
        };
        let token = read_token(FROM, &file)?;
        let session = self.var("AWS_ROLE_SESSION_NAME").unwrap_or_else(|| {
            let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            format!("crag-{seconds}")
        });
        let region = self.region();
        let request =
            sts::assume_role_with_web_identity(region.as_deref(), &role, &session, &token)?;
        let response = self.ask(FROM, &request)?;
        sts::read_credentials(&response)
            .map(Some)
            .or_else(|why| source(FROM, why))
    }

    fn container_agent(&self) -> Found {
        const FROM: &str = "the container agent";
        let url = match (
            self.var("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI"),
            self.var("AWS_CONTAINER_CREDENTIALS_FULL_URI"),
        ) {
            // Without the slash the value could become part of the host.
            (Some(path), _) if path.starts_with('/') => format!("http://{}{path}", AGENTS[0]),
            (Some(_), _) => {
                return source(
                    FROM,
                    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI does not start with /",
                )
            }
            (None, Some(url)) => url,
            (None, None) => return Ok(None),
        };
        // The token below goes to whoever answers this address.
        if !AGENTS.iter().any(|host| {
            let rest = url.strip_prefix("http://");
            rest.and_then(|rest| rest.strip_prefix(host))
                .is_some_and(|rest| rest.starts_with('/'))
        }) {
            return source(
                FROM,
                format!(
                    "AWS_CONTAINER_CREDENTIALS_FULL_URI is not plain HTTP to one of {}",
                    AGENTS.join(", ")
                ),
            );
        }
        let token = match self.var("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE") {
            Some(file) => Some(read_token(FROM, &file)?),
            None => self.secret("AWS_CONTAINER_AUTHORIZATION_TOKEN"),
        };
        let mut request = Request::new("GET", &url).header("Accept", "application/json");
        if let Some(token) = token {
            if token.bytes().any(|c| c.is_ascii_control()) {
                return source(FROM, "its authorization token is more than one line");
            }
            request = request.header("Authorization", &token);
        }
        let response = self.ask(FROM, &request)?;
        if response.status != 200 {
            return source(FROM, format!("it answered {}", response.status));
        }
        read_json(FROM, &response).map(Some)
    }

    /// The role of the EC2 instance, from its metadata service.
    ///
    /// Version 2 only: a token is asked for with a `PUT`, and every read
    /// carries it. The answer to that `PUT` makes as many network hops as the
    /// instance allows, which is 1 unless changed, so it does not come back
    /// into a container with a network of its own. That is said and not worked
    /// around: version 1 is what the limit protects against.
    fn instance_role(&self) -> Result<Credentials, Error> {
        const FROM: &str = "the instance metadata service";
        const NOWHERE_ELSE: &str = "nothing in the environment, no keys in a readable profile, \
            no web identity and no container agent";
        let none = |why: String| Err(Error::NoCredentials(format!("{NOWHERE_ELSE}; {why}")));
        let off = self.var("AWS_EC2_METADATA_DISABLED");
        if off.is_some_and(|off| off.eq_ignore_ascii_case("true")) {
            return none("AWS_EC2_METADATA_DISABLED is set".into());
        }
        let mode = self.var("AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE");
        let host = match mode {
            Some(mode) if mode.eq_ignore_ascii_case("ipv6") => METADATA[1],
            _ => METADATA[0],
        };
        let url = |path: &str| format!("http://{host}/latest/{path}");

        let request = Request::new("PUT", &url("api/token"))
            .header("X-aws-ec2-metadata-token-ttl-seconds", "60");
        let token = match self.transport.send(&request) {
            Ok(response) if response.status == 200 => response.body,
            Ok(response) => {
                return none(format!(
                    "the instance metadata service refused a token with {}",
                    response.status
                ))
            }
            Err(e) => {
                return none(format!(
                    "{e} (in a container on EC2, the instance's metadata response hop limit \
                     must be 2)"
                ))
            }
        };
        let token = String::from_utf8(token.to_vec()).map(Zeroizing::new);
        let Ok(token) = token else {
            return source(FROM, "its token is not text");
        };
        let get = |path: &str| {
            let request =
                Request::new("GET", &url(path)).header("X-aws-ec2-metadata-token", &token);
            self.ask(FROM, &request)
        };

        const ROLES: &str = "meta-data/iam/security-credentials/";
        let roles = get(ROLES)?;
        if roles.status == 404 {
            return none("this EC2 instance has no role".into());
        }
        // The name of a role: letters, digits and +=,.@-_
        let name = std::str::from_utf8(&roles.body).unwrap_or_default();
        let name = name.lines().next().unwrap_or_default().trim();
        let plain = |c: u8| c.is_ascii_alphanumeric() || b"+=,.@-_".contains(&c);
        if roles.status != 200 || name.is_empty() || !name.bytes().all(plain) {
            return source(FROM, format!("it answered {} for the role", roles.status));
        }
        let response = get(&format!("{ROLES}{name}"))?;
        if response.status != 200 {
            return source(FROM, format!("it answered {}", response.status));
        }
        read_json(FROM, &response)
    }

    fn ask(&self, from: &'static str, request: &Request) -> Result<Response, Error> {
        let sent = self.transport.send(request);
        sent.or_else(|e| source(from, e.to_string()))
    }
}

fn source<T>(from: &'static str, why: impl Into<String>) -> Result<T, Error> {
    let why = why.into();
    Err(Error::Source { from, why })
}

fn read_token(from: &'static str, file: &str) -> Result<Zeroizing<String>, Error> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => Zeroizing::new(text),
        Err(e) => return source(from, format!("{file} cannot be read: {}", e.kind())),
    };
    match text.trim() {
        "" => source(from, format!("{file} is empty")),
        token => Ok(Zeroizing::new(token.to_string())),
    }
}

/// The JSON the container agents and the instance metadata service share.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    access_key_id: Zeroizing<String>,
    secret_access_key: Zeroizing<String>,
    token: Zeroizing<String>,
    expiration: String,
}

fn read_json(from: &'static str, response: &Response) -> Result<Credentials, Error> {
    // serde's own error would quote the value it stopped at.
    let answer: Option<Answer> = serde_json::from_slice(&response.body).ok();
    let read = answer.and_then(|a| {
        let expires = sts::read_time(&a.expiration)?;
        let token = Some(a.token.as_str());
        Some(Credentials::new(
            &a.access_key_id,
            &a.secret_access_key,
            token,
            Some(expires),
        ))
    });
    read.map_or_else(|| source(from, "it answered without credentials"), Ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Answers from a script and remembers what it was asked.
    #[derive(Default)]
    struct Script {
        answers: Mutex<Vec<Result<Response, Error>>>,
        asked: Mutex<Vec<Request>>,
    }

    impl Transport for Script {
        fn send(&self, request: &Request) -> Result<Response, Error> {
            self.asked.lock().unwrap().push(request.clone());
            let mut answers = self.answers.lock().unwrap();
            assert!(!answers.is_empty(), "nobody should ask {request:?}");
            answers.remove(0)
        }
    }

    fn answer(status: u16, body: &str) -> Result<Response, Error> {
        Ok(Response {
            status,
            body: Zeroizing::new(body.as_bytes().to_vec()),
        })
    }

    fn silence() -> Result<Response, Error> {
        Err(Error::Http("nobody answered".into()))
    }

    fn json(id: &str, expiration: &str) -> Result<Response, Error> {
        answer(
            200,
            &format!(
                r#"{{"Code":"Success","Type":"AWS-HMAC","AccessKeyId":"{id}",
                "SecretAccessKey":"s3cret","Token":"t0ken","Expiration":"{expiration}"}}"#
            ),
        )
    }

    const NOON: &str = "2026-01-01T12:00:00Z";

    fn time(text: &str) -> SystemTime {
        sts::read_time(text).unwrap()
    }

    fn chain(env: &[(&str, &str)], answers: Vec<Result<Response, Error>>) -> (Chain, Arc<Script>) {
        let script = Arc::new(Script {
            answers: Mutex::new(answers),
            ..Script::default()
        });
        let env: HashMap<String, String> = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let chain = Chain::with_env(script.clone(), move |name| env.get(name).cloned());
        (chain, script)
    }

    fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
        let mut headers = request.headers.iter();
        headers.find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// A directory of its own for a test's files, removed with it.
    struct Dir(PathBuf);

    impl Dir {
        fn new(test: &str) -> Dir {
            let name = format!("crag-aws-{test}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(dir.join(".aws")).unwrap();
            Dir(dir)
        }

        fn file(&self, name: &str, text: &str) -> String {
            let path = self.0.join(name);
            std::fs::write(&path, text).unwrap();
            path.to_str().unwrap().to_string()
        }

        fn path(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn why(result: Result<Credentials, Error>) -> String {
        let text = result.unwrap_err().to_string();
        assert!(
            !text.contains("s3cret") && !text.contains("t0ken"),
            "{text}"
        );
        text
    }

    #[test]
    fn the_environment_comes_first() {
        let dir = Dir::new("env");
        dir.file(
            ".aws/credentials",
            "[default]\naws_access_key_id=PROFILE\naws_secret_access_key=x\n",
        );
        let (chain, _) = chain(
            &[
                ("HOME", dir.path()),
                ("AWS_ACCESS_KEY_ID", " AKID\n"),
                ("AWS_SECRET_ACCESS_KEY", "s3cret"),
                ("AWS_SESSION_TOKEN", "t0ken"),
            ],
            vec![],
        );
        let found = chain.credentials(time(NOON)).unwrap();
        assert_eq!(found.access_key_id(), "AKID");
        assert_eq!(found.secret_access_key.as_str(), "s3cret");
        assert_eq!(found.session_token.unwrap().as_str(), "t0ken");
        assert_eq!(found.expires_at, None);
    }

    #[test]
    fn half_a_key_pair_is_an_error_and_an_empty_one_is_nothing() {
        let (half, _) = chain(&[("AWS_SECRET_ACCESS_KEY", "s3cret")], vec![]);
        assert!(why(half.credentials(time(NOON))).contains("only together"));

        let (empty, script) = chain(
            &[
                ("AWS_ACCESS_KEY_ID", ""),
                ("AWS_SECRET_ACCESS_KEY", " "),
                ("AWS_EC2_METADATA_DISABLED", "TRUE"),
            ],
            vec![],
        );
        let result = empty.credentials(time(NOON));
        assert!(matches!(result, Err(Error::NoCredentials(_))));
        assert!(script.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_profile_is_chosen_by_name() {
        let dir = Dir::new("profile");
        dir.file(
            ".aws/credentials",
            "[default]\naws_access_key_id=DEFAULT\naws_secret_access_key=x\n\
             [work]\naws_access_key_id=WORK\naws_secret_access_key=y\naws_session_token=z\n\
             [half]\naws_access_key_id=HALF\n",
        );
        let config = dir.file(
            "elsewhere",
            "[profile work]\nregion=eu-west-3\n[profile sso]\nsso_session=corp\n\
             [profile role]\nrole_arn=arn:x\naws_access_key_id=A\naws_secret_access_key=b\n\
             [profile process]\ncredential_process=/bin/x\n",
        );
        let get = |profile: Option<&str>| {
            let mut env = vec![("USERPROFILE", dir.path()), ("AWS_CONFIG_FILE", &config)];
            env.extend(profile.map(|name| ("AWS_PROFILE", name)));
            chain(&env, vec![]).0
        };
        let id = |chain: Chain| {
            let found = chain.credentials(time(NOON)).unwrap();
            found.access_key_id().to_string()
        };
        assert_eq!(id(get(None)), "DEFAULT");
        assert_eq!(id(get(Some("work"))), "WORK");
        assert_eq!(get(Some("work")).region().unwrap(), "eu-west-3");
        assert_eq!(get(None).region(), None);

        let fails = |name| why(get(Some(name)).credentials(time(NOON)));
        assert!(fails("absent").contains("no profile is named \"absent\""));
        assert!(fails("half").contains("half of a key pair"));
        assert!(fails("sso").contains("uses sso_session"));
        assert!(fails("role").contains("uses role_arn"));
        assert!(fails("process").contains("uses credential_process"));
    }

    const ASSUMED: &str = "<Credentials><AccessKeyId>ASIA</AccessKeyId>\
        <SecretAccessKey>s3cret</SecretAccessKey><SessionToken>t0ken</SessionToken>\
        <Expiration>2026-01-01T13:00:00Z</Expiration></Credentials>";

    #[test]
    fn a_web_identity_is_exchanged_at_sts() {
        let dir = Dir::new("web");
        let token = dir.file("token", "eyJ.a+b.c\n");
        let env = [
            ("AWS_WEB_IDENTITY_TOKEN_FILE", token.as_str()),
            ("AWS_ROLE_ARN", "arn:aws:iam::123456789012:role/crag"),
            ("AWS_REGION", "eu-west-1"),
        ];
        let (irsa, script) = chain(&env, vec![answer(200, ASSUMED)]);
        let found = irsa.credentials(time(NOON)).unwrap();
        assert_eq!(found.access_key_id(), "ASIA");
        assert_eq!(found.expires_at, Some(time("2026-01-01T13:00:00Z")));

        let asked = script.asked.lock().unwrap();
        assert_eq!(asked[0].method, "POST");
        assert_eq!(asked[0].url, "https://sts.eu-west-1.amazonaws.com/");
        assert_eq!(
            String::from_utf8(asked[0].body.clone()).unwrap(),
            "Action=AssumeRoleWithWebIdentity&Version=2011-06-15\
             &RoleArn=arn%3Aaws%3Aiam%3A%3A123456789012%3Arole%2Fcrag\
             &RoleSessionName=crag-1767268800&WebIdentityToken=eyJ.a%2Bb.c"
        );

        // Refused: an error, and never the node's own role instead.
        let refused = "<Error><Code>InvalidIdentityToken</Code><Message>t0ken</Message></Error>";
        let (irsa, script) = chain(&env, vec![answer(400, refused)]);
        assert!(why(irsa.credentials(time(NOON))).contains("400: InvalidIdentityToken"));
        assert_eq!(script.asked.lock().unwrap().len(), 1);

        let (no_role, _) = chain(&env[..1], vec![]);
        assert!(why(no_role.credentials(time(NOON))).contains("AWS_ROLE_ARN"));
        let (no_region, script) = chain(&env[..2], vec![answer(200, ASSUMED)]);
        no_region.credentials(time(NOON)).unwrap();
        let asked = script.asked.lock().unwrap();
        assert_eq!(asked[0].url, "https://sts.amazonaws.com/");
    }

    #[test]
    fn a_default_file_nobody_can_open_does_not_stop_the_chain() {
        let dir = Dir::new("unreadable");
        let token = dir.file("token", "eyJ");
        // No system reads a directory as a file, whoever runs the test.
        let config = dir.0.join(".aws").join("config");
        std::fs::create_dir(&config).unwrap();
        let config = config.to_str().unwrap();
        let get = |more: &[(&str, &str)], answers| {
            let mut env = vec![
                ("HOME", dir.path()),
                ("AWS_WEB_IDENTITY_TOKEN_FILE", token.as_str()),
                ("AWS_ROLE_ARN", "arn:aws:iam::123456789012:role/crag"),
            ];
            env.extend(more);
            chain(&env, answers).0.credentials(time(NOON))
        };
        let found = get(&[], vec![answer(200, ASSUMED)]).unwrap();
        assert_eq!(found.access_key_id(), "ASIA");

        // Someone asked for what is in it.
        for asked in [("AWS_CONFIG_FILE", config), ("AWS_PROFILE", "default")] {
            assert!(why(get(&[asked], vec![])).contains("config cannot be read"));
        }
        // Someone wrote it, and not as text: PowerShell's `>` makes UTF-16.
        std::fs::remove_dir(config).unwrap();
        std::fs::write(config, b"\xff\xfe[\0d\0").unwrap();
        assert!(why(get(&[], vec![])).contains("config cannot be read"));
    }

    #[test]
    fn container_credentials_come_from_the_agents_only() {
        let dir = Dir::new("container");
        let token = dir.file("token", "t0ken-from-file");
        let good = || vec![json("ASIA", "2026-01-01T13:00:00Z")];

        let ecs = ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/v2/id?a=1");
        let full = "AWS_CONTAINER_CREDENTIALS_FULL_URI";
        let (relative, script) = chain(&[ecs, (full, "http://evil.example/")], good());
        let found = relative.credentials(time(NOON)).unwrap();
        assert_eq!(found.access_key_id(), "ASIA");
        let asked = script.asked.lock().unwrap();
        assert_eq!(asked[0].url, "http://169.254.170.2/v2/id?a=1");
        assert_eq!(header(&asked[0], "Authorization"), None);

        for host in ["169.254.170.2", "169.254.170.23", "[fd00:ec2::23]"] {
            let url = format!("http://{host}/v1/credentials");
            let (eks, script) = chain(
                &[
                    (full, &url),
                    ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", &token),
                    ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "from the variable"),
                ],
                good(),
            );
            eks.credentials(time(NOON)).unwrap();
            let asked = script.asked.lock().unwrap();
            assert_eq!(asked[0].url, url);
            let sent = header(&asked[0], "Authorization");
            assert_eq!(sent, Some("t0ken-from-file"), "the file wins");
        }

        for bad in [
            "http://evil.example/",
            "https://169.254.170.2/",
            "http://169.254.170.2.evil.example/",
            "http://169.254.170.2@evil.example/",
            "http://169.254.170.2:81/",
            "http://169.254.170.234/",
            "http://169.254.169.254/",
            "http://localhost/",
        ] {
            let (eks, script) = chain(&[(full, bad)], vec![]);
            assert!(why(eks.credentials(time(NOON))).contains("is not plain HTTP"));
            assert!(script.asked.lock().unwrap().is_empty(), "{bad}");
        }
        for bad in [".evil.example/", "@evil.example/", "v2"] {
            let (ecs, _) = chain(&[(ecs.0, bad)], vec![]);
            assert!(why(ecs.credentials(time(NOON))).contains("does not start with /"));
        }
        let (split, _) = chain(
            &[ecs, ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "a\r\nHost: b")],
            vec![],
        );
        assert!(why(split.credentials(time(NOON))).contains("more than one line"));
        for reply in [
            answer(403, "s3cret"),
            answer(200, "{\"Token\":\"t0ken\"}"),
            json("ASIA", "0001-01-01T00:00:00Z"),
        ] {
            let (ecs, script) = chain(&[ecs], vec![reply]);
            why(ecs.credentials(time(NOON)));
            assert_eq!(script.asked.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn an_instance_role_takes_a_token_first() {
        let (ec2, script) = chain(
            &[],
            vec![
                answer(200, "imds-t0ken"),
                answer(200, "crag-role\n"),
                json("ASIA", "2026-01-01T18:00:00Z"),
            ],
        );
        let found = ec2.credentials(time(NOON)).unwrap();
        assert_eq!(found.access_key_id(), "ASIA");
        let asked = script.asked.lock().unwrap();
        let seen: Vec<_> = asked
            .iter()
            .map(|r| (r.method.as_str(), r.url.as_str()))
            .collect();
        let base = "http://169.254.169.254/latest";
        assert_eq!(
            seen,
            [
                ("PUT", format!("{base}/api/token").as_str()),
                (
                    "GET",
                    &format!("{base}/meta-data/iam/security-credentials/")
                ),
                (
                    "GET",
                    &format!("{base}/meta-data/iam/security-credentials/crag-role")
                ),
            ]
        );
        let ttl = header(&asked[0], "X-aws-ec2-metadata-token-ttl-seconds");
        assert_eq!(ttl, Some("60"));
        // The service refuses a PUT that a proxy forwarded.
        assert_eq!(header(&asked[0], "X-Forwarded-For"), None);
        for read in &asked[1..] {
            let token = header(read, "X-aws-ec2-metadata-token");
            assert_eq!(token, Some("imds-t0ken"));
        }
    }

    #[test]
    fn without_a_token_nothing_is_read_the_old_way() {
        for (reply, says) in [
            (silence(), "hop limit"),
            (answer(403, ""), "refused a token with 403"),
        ] {
            let (ec2, script) = chain(&[], vec![reply]);
            let result = ec2.credentials(time(NOON));
            assert!(matches!(result, Err(Error::NoCredentials(_))));
            assert!(why(result).contains(says));
            assert_eq!(script.asked.lock().unwrap().len(), 1);
        }
        let (no_role, _) = chain(&[], vec![answer(200, "imds-t0ken"), answer(404, "")]);
        assert!(why(no_role.credentials(time(NOON))).contains("has no role"));
        let odd = vec![answer(200, "imds-t0ken"), answer(200, "../../user-data")];
        let (odd, _) = chain(&[], odd);
        assert!(why(odd.credentials(time(NOON))).contains("for the role"));

        let ipv6 = [("AWS_EC2_METADATA_SERVICE_ENDPOINT_MODE", "IPv6")];
        let (ipv6, script) = chain(&ipv6, vec![silence()]);
        why(ipv6.credentials(time(NOON)));
        let asked = script.asked.lock().unwrap();
        assert_eq!(asked[0].url, "http://[fd00:ec2::254]/latest/api/token");
    }

    #[test]
    fn temporary_credentials_are_kept_until_five_minutes_before_they_expire() {
        let env = [("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/id")];
        let (ecs, script) = chain(
            &env,
            vec![
                json("FIRST", "2026-01-01T13:00:00Z"),
                silence(),
                json("SECOND", "2026-01-01T19:00:00Z"),
                silence(),
            ],
        );
        let start = Instant::now();
        let id_at = |text: &str| {
            let now = time(text);
            let asked = start + now.duration_since(time(NOON)).unwrap();
            let found = ecs.credentials_at(now, asked);
            found.map(|c| c.access_key_id().to_string())
        };
        let asked = || script.asked.lock().unwrap().len();
        assert_eq!(id_at(NOON).unwrap(), "FIRST");
        assert_eq!(id_at("2026-01-01T12:54:59Z").unwrap(), "FIRST");
        assert_eq!(asked(), 1);
        // The agent is down, and the first ones still have 4 minutes.
        assert_eq!(id_at("2026-01-01T12:56:00Z").unwrap(), "FIRST");
        assert_eq!(asked(), 2);
        assert_eq!(id_at("2026-01-01T12:57:00Z").unwrap(), "SECOND");
        assert_eq!(asked(), 3);
        // Down again, after the second ones expired.
        assert!(id_at("2026-01-01T19:00:00Z").is_err());
    }

    /// Or every thread that waited would ask the dead service in its turn.
    #[test]
    fn a_service_that_does_not_answer_is_not_asked_again_at_once() {
        let env = [("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/id")];
        let (ecs, script) = chain(&env, vec![silence()]);
        for _ in 0..20 {
            assert!(why(ecs.credentials(time(NOON))).contains("nobody answered"));
        }
        assert_eq!(script.asked.lock().unwrap().len(), 1);
    }
}
