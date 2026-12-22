# crag-principal

Who acted. An agent's note came through an organisation, a repository, a CI
job, a program and perhaps another agent; this crate writes that down as a
chain of links, outermost first, and says for each link who vouches for it. On
a server it also checks what proves a link: a platform's token, an AWS role, a
SPIFFE certificate, or a key the device enrolled.

It has two sides:

| Side | What | How to get it |
| --- | --- | --- |
| Device | `PrincipalChain` and its links; the device's own key (`FileKey`, `KeyStore`) and what it signs (`Enrollment`, `DeviceLogin`, `CertificateLogin`) | the crate as it is |
| Device with an AWS role | `AwsLogin` | `features = ["aws"]` |
| Server | `server`: `Verifier`, `Organisation`, `DeviceStore`, `Https`, and chains as token claims | `features = ["server"]` |

The server's side brings ureq, rustls, webpki, toml and url. A device must not
turn it on. This prints nothing when a program is clean:

```text
cargo tree -p PROGRAM -e normal -f "{p} {f}" | grep "crag-principal.*server"
```

## A chain

```json
[
  {"kind": "organisation", "subject": "octo-org", "attributes": {"id": "123456"}, "vouch": {"issuer": {
    "iss": "https://token.actions.githubusercontent.com", "method": "oidc", "evidence_digest": "3Ck3..."}}},
  {"kind": "agent", "subject": "main", "vouch": "self_asserted"}
]
```

- The kinds are `human`, `agent`, `harness`, `session`, `workload`, `ci_job`,
  `repository`, `organisation`, `device` and `sub_agent`.
- The methods are `oidc`, `jwt_svid`, `aws_sts`, `x509_svid`, `enrolled_key`
  and `biscuit`. This crate checks all but the last so far.
- `evidence_digest` is the SHA-256, under a crag domain, of what was signed. It
  finds the evidence in an audit store. The chain never carries it.

  | For | the evidence is |
  | --- | --- |
  | a token | its header and claims: the text before the last dot |
  | an AWS role | the presigned URL that was sent |
  | a certificate, an enrolled key | the message the login signs |

- A chain has 1 to 32 links and at most 16 KiB of text, and none of the text
  has control characters. That is checked when it is made and when it is read.

`to_claims` and `from_claims` turn a chain into the claims of a token and back,
in the form of RFC 8693: `sub` is the first link, `act` is whoever acts now,
and earlier actors are nested inside it, the oldest deepest.

## Whom an organisation trusts

Settings are TOML, one `[[issuer]]` for each. Nothing is trusted without one.

```toml
[[issuer]]
preset = "github-actions"
require = { repository_owner_id = "123456" }

[[issuer]]
preset = "gitlab-ci"
issuer = "https://gitlab.acme.example"   # leave it out for gitlab.com
require = { namespace_path = ["acme", "acme/*"], ref_protected = "true" }
longest_lifetime_seconds = 7200          # jobs there may run for two hours

[[issuer]]
preset = "kubernetes"
issuer = "https://oidc.eks.eu-west-1.amazonaws.com/id/EXAMPLE"
require = { "/kubernetes.io/namespace" = "agents" }

[[issuer]]
preset = "google-cloud"
require = { email = "agent@acme.iam.gserviceaccount.com" }

[[issuer]]
preset = "circleci"
issuer = "https://oidc.circleci.com/org/4b3f2a10-7c1d-4e9a-8f55-0a1b2c3d4e5f"
require = {}

[[issuer]]
preset = "buildkite"
require = { organization_id = "0184990a-477b-4fa8-9968-496074483cec" }

[[issuer]]
preset = "spiffe"
issuer = "spiffe://prod.acme.example"
jwks_url = "https://spire.acme.example/bundle"
require = { sub = "spiffe://prod.acme.example/agents/*" }

[[issuer]]
preset = "aws"
require = { account = "123456789012", role = ["agents", "ci"] }

[[issuer]]
preset = "custom"
issuer = "https://login.acme.example"
kind = "human"
actor_kind = "agent"
attributes = ["email"]
require = {}
```

| Setting | Meaning |
| --- | --- |
| `preset` | The platform. It decides which claims become which links. |
| `issuer` | The `iss` of its tokens, or `spiffe://` and the trust domain. Needed where each customer has another. |
| `require` | Claims a token must have, each with one value or a list of them. A value that ends in `/*` allows everything below. A name that starts with `/` is a JSON pointer. |
| `algorithms` | Which of `RS256`, `ES256`, `ES384` and `EdDSA` to take, in tokens and in certificates. All four when left out. |
| `jwks_url`, `jwks` | Where the keys are, or the keys themselves as JSON, for an issuer the server cannot reach. Without either they come from the issuer's OpenID Connect metadata. A trust domain needs one: its bundle. |
| `longest_lifetime_seconds` | How long a token may be good for, and how long a login with AWS or a certificate lasts. 3600 when left out, 86400 at most. |
| `single_use` | Whether a token is taken once. The preset knows. Set it to `false` for GitLab jobs that sign in twice with one token. |
| `kind`, `actor_kind`, `attributes` | For `custom` alone: what `sub` is, what an `act` is, and which claims to keep. A token with an `act` is refused without `actor_kind`. |

`require` cannot be left out. GitHub, gitlab.com, Google and Buildkite sign
tokens for anyone, for any server they name, and AWS says of anyone who they
are. So for these it must have a claim that says whose token it is, and
`from_toml` refuses settings without one. Use the ids. A name can be given up
and registered by someone else.

One `spiffe` entry covers a trust domain's tokens and its certificates: the
bundle has the keys for both, and `sub` is the SPIFFE ID in both.

For `aws` the claims are what AWS answers: `account`, `arn`, `user_id`,
`partition`, and `role` with `session`, or `user` with its path. AWS leaves a
role's path out. Whoever assumes a role chooses the session's name. An account
outside the `aws` partition, in China or GovCloud, is refused unless `require`
names the `partition`, because its number means something else there. It has no
other settings but `longest_lifetime_seconds`.

How a job asks for a token for this server:

| Platform | |
| --- | --- |
| GitHub Actions | `permissions: id-token: write`, then `core.getIDToken("https://crag.example")` |
| GitLab CI | `id_tokens: CRAG_TOKEN: aud: https://crag.example` |
| Kubernetes | a projected `serviceAccountToken` volume with `audience: https://crag.example` |
| Google Cloud | the metadata server's `identity?audience=https://crag.example&format=full` |
| CircleCI | `circleci run oidc get --aud https://crag.example` |
| Buildkite | `buildkite-agent oidc request-token --audience https://crag.example` |
| SPIFFE | `FetchJWTSVID` with that audience, or a certificate: next section |

## Signing in without a token

The client asks the server for a challenge and answers it. A challenge is the
server's time and 16 random bytes, good for five minutes and one login. What is
signed has the challenge in it and the server's URL, as the client was set up
with it. It must be the `Verifier`'s audience, letter for letter.

**With an AWS role** (EC2, ECS, EKS, Lambda, CodeBuild, a laptop with a
profile). The client signs a `GetCallerIdentity` request and does not send it.
The server sends it to AWS, and AWS says who signed it.

```rust,no_run
use crag_aws::{Chain, Error, Http};
use crag_principal::AwsLogin;
use std::{sync::Arc, time::SystemTime};

fn aws_login(server: &str, challenge: &str) -> Result<AwsLogin, Error> {
    let now = SystemTime::now();
    let chain = Chain::new(Arc::new(Http::new()));
    let region = chain.region().unwrap_or("us-east-1".into());
    AwsLogin::new(server, challenge, &chain.credentials(now)?, &region, now)
}
```

**With a SPIFFE certificate** (an X.509-SVID). The Workload API's
`FetchX509SVID` gives the certificates and the key in DER. A certificate is
public, so the login also signs with its key. This is instead of TLS client
certificates, which end at the proxy in front of the server.

```rust,no_run
use crag_crypto::{p256, p384};
use crag_principal::{CertificateLogin, KeyError, KeyStore};

fn svid_login(
    server: &str,
    challenge: &str,
    certificates: &[Vec<u8>],
    pkcs8: &[u8],
) -> Result<CertificateLogin, KeyError> {
    let p384 = p384::SigningKey::from_pkcs8(pkcs8).map(|k| Box::new(k) as Box<dyn KeyStore>);
    let key = p384.or_else(|_| p256::SigningKey::from_pkcs8(pkcs8).map(|k| Box::new(k) as _));
    let key = key.map_err(|e| KeyError(e.to_string()))?;
    CertificateLogin::new(server, challenge, certificates, &*key)
}
```

The workload's key is P-256, P-384 or Ed25519. Its authorities' may be RSA too.
P-384 goes with SHA-384, and P-256 and RSA with SHA-256, as Go and SPIRE sign.
A workload with an RSA key signs in with a JWT-SVID. ML-DSA is not read at all.

**With a key of its own**, where no platform vouches for anything:

1. An administrator calls `join_token()` and stores the grant under the id it
   returns: organisation, core, role, when it expires, and whether the device
   has to be approved. The token itself, 32 random bytes, is shown once.
2. The device makes its key with `FileKey::open_or_create`, and sends
   `Enrollment::new(server, token, name, &key)`.
3. The server calls `Verifier::enroll`. That uses up the token and stores the
   device with the grant's scope. The device has no say in it.
4. If it has to be approved, an administrator compares the key's text with what
   the device shows, and stores the device with `approved` set.
5. For each session: a challenge, `DeviceLogin::new`, and
   `Verifier::verify_device`.

`FileKey` is an Ed25519 key in a file. On Unix the file is its owner's alone
(mode 0600), and one that other users can read is refused. On Windows it gets
the permissions of its folder, which are not checked: keep it in the user's
profile, where the user, the system and its administrators can read it.

For a key in a TPM or the Secure Enclave, implement `KeyStore`: two functions,
and the server's side takes P-256 keys already. Its documentation says what each
of them returns. This crate has no such implementation.

## Wiring it in

**crag serve.** Make one `Verifier` when the server starts, with the server's
own URL as the audience. Use `Https::public_only()` where customers write the
settings, as on crag.sh, and `Https::any_address()` where the operator does.
Check settings with `Organisation::from_toml` when they are saved.

```rust,no_run
use crag_principal::server::{Error, Organisation, Verified, Verifier};
use std::time::SystemTime;

/// Blocks while it fetches keys: call it inside `spawn_blocking`.
fn sign_in(verifier: &Verifier, settings: &str, token: &str) -> Result<Verified, (u16, String)> {
    let organisation = Organisation::from_toml(settings).map_err(|e| (500, e.to_string()))?;
    let verified = verifier.verify(&organisation, token, SystemTime::now());
    verified.map_err(status)
}

fn status(error: Error) -> (u16, String) {
    match error {
        // The reason names addresses: log it, do not send it.
        Error::Keys(_) | Error::Aws(_) | Error::Store(_) | Error::Busy | Error::Crypto(_) => {
            (503, "try again later".into())
        }
        Error::NotApproved => (403, error.to_string()),
        other => (401, other.to_string()),
    }
}
```

The other proofs fit the same shape. Everyone may ask for a challenge, so limit
the rate of that and of the logins: each `verify_aws` with a well-formed proof
is one request to AWS.

| The client sends | The server calls |
| --- | --- |
| nothing | `verifier.challenge(now)` and returns the text |
| a token | `verifier.verify(&organisation, token, now)` |
| `AwsLogin` | `verifier.verify_aws(&organisation, &login, &crag_aws::Http::new(), now)`, with one `Http` for the server. It waits for AWS up to 30 seconds. |
| `CertificateLogin` | `verifier.verify_certificate(&organisation, &login, now)` |
| `Enrollment` | `verifier.enroll(&store, &request, now)` |
| `DeviceLogin` | `verifier.verify_device(&store, &login, now)` |

The bodies are JSON through serde. Most tokens are taken once and every login
is. A caller that lost the answer asks for a new token or challenge. Where
several copies of the server run, a login has to reach the copy that gave its
challenge.

Give the caller a short session for `verified.chain`, until
`verified.expires_at` at most. If the session is a JWT, its claims are
`chain.to_claims()` and the server's own `iss`, `aud` and `exp`.

**The store of devices.** Implement `DeviceStore` over the server's database.
The grant and the device can be kept as JSON:

```sql
CREATE TABLE join_grants (token BLOB PRIMARY KEY, record TEXT NOT NULL);
CREATE TABLE devices (key TEXT PRIMARY KEY, record TEXT NOT NULL);
```

`enroll` is one transaction: delete the grant, `INSERT OR IGNORE` the device,
and if either changed no row, roll back and return `false`. A token works once
because of that. To list, approve and delete devices is the server's own
business. A deleted device keeps its session until that ends, so end its
sessions too.

**Sync.** Anyone can write `"issuer"` into a chain. Take an entry only when
`entry_chain.extends(&session_chain)`: it begins with exactly the links the
server verified, and all it adds is self-asserted.

**The record.** A chain is the same for a whole session. Store its JSON once
under `chain.digest()` and put those 32 bytes in each entry's signed header. A
reader hashes the chain it is given and compares.

What a reader may believe: the entry's signature proves which key wrote the
chain. That an issuer vouched for a link is the word of the server that took
the entry. A party that wants to check for itself needs the token or the login,
so a server with that duty keeps them in an audit store under their
`evidence_digest`. They name people and projects. With AWS even that is not
enough: only AWS can check such a signature, and for 15 minutes. After that the
record is the server's word and, in the account's CloudTrail, AWS's.

## Threat model

What it protects against:

- **A forged token.** The key is one the issuer publishes and its type decides
  the algorithm. `none`, shared-secret algorithms and keys or addresses in the
  token's own header are never used.
- **A real token of someone else's.** See `require` above.
- **A token meant for another server**, or for this one and another.
- **A stolen token used again**, where the platform makes a new one each time.
  It is known by its `jti`, or by its signed text when it has none.
- **An agent recorded as the person it acts for.** A token with an `act` gives
  a chain with the actor in it, or is refused.
- **An address nobody checked.** `email` counts only with `email_verified`.
- **A login passed on.** What a client signs names the server it is for. One
  that was signed for another server, or for another challenge, does not verify.
- **A login used again.** Each challenge is taken once. The key it is made with
  is this process's, so after a restart, and at another copy of the server, a
  challenge is refused.
- **A forged AWS identity.** `crag-aws` lets through only a request that asks STS
  who signed it, at STS's own address, and reads only a whole answer to that.
- **A certificate that proves too much.** One with two URIs, a CA's, one whose
  key may sign certificates, and one from another trust domain's authority are
  refused. So is a path through a certificate that may not sign others. webpki
  does not look at that; this crate does.
- **A stolen list of join tokens.** The server has their hashes only.
- **A device that enrolls someone else's key, or gives itself a role.** It signs
  with the key, and the role comes from the join token.
- **A server used against others.** Made-up tokens and certificates cause at
  most one fetch per issuer in 30 seconds, and none for an issuer that is not
  trusted.
- **A server used against its own network.** `Https::public_only()` refuses
  private, loopback and link-local addresses after the name is resolved, and
  connects to the addresses it checked. No redirect is followed. SPIFFE
  Federation suggests following them and allows this.

What it does not:

- A token that can be used again (Kubernetes, Google Cloud, SPIFFE) works for
  whoever holds it until it expires.
- Whoever can read the file of a `FileKey` is the device, until it is deleted at
  the server.
- Whoever has a join token first uses it. Send it like a password, let it expire
  soon, or ask for approval and compare the keys.
- Nothing shows that a key is in hardware. A device says so or not; there is no
  attestation.
- A certificate that was revoked works until it expires. SPIFFE has no
  revocation but short lifetimes and the bundle. An intermediate limited to some
  URIs by name constraints is refused, because webpki does not know them; the
  specification allows that.
- An account with an AWS role is trusted to say who assumes it.
- Used tokens are remembered in this process. After a restart, or at another
  copy of the server, a token can be used once more until it expires.
- A key that its issuer withdrew works for 5 more minutes, or for an hour when
  the issuer cannot be reached.
- Whoever controls an issuer, or its https address, is whoever they like.
- A self-asserted link is what its writer says it is.
- Private certificate authorities are not known to `Https`. An issuer behind
  one needs `jwks`, or a `Fetch` of your own.
- An RSA key from a faulty generator (ROCA) looks like any other.

## Footprint

Measured on Windows x86-64 with crag's release profile, against a program that
already has serde_json, `crag-crypto` and ureq.

| Added to the stripped binary | |
| --- | --- |
| Device: chains | 46 to 55 KB, by how much of it is called |
| Device: its own key, enrolling and signing in | 21 KB |
| Device: signing in with a SPIFFE certificate, when it is called | 14 KB |
| Device: signing in with an AWS role (`aws`), with finding the credentials | 153 KB |
| Server: everything | 0.7 MB more |

| Device | |
| --- | --- |
| Memory: a chain | 1.2 KB for a laptop's of 5 links, 2.9 KB for a GitHub job's of 6. No threads, no caches. |
| Memory: its key | 144 bytes |
| Disk: its key | 51 bytes |
| Wire: enrolling, once | 248 bytes |
| Wire: each session | 252 bytes for the login of a device, about 1 KB with one SPIFFE certificate, 2 KB with an AWS role. Before it, a challenge of 75 bytes. |
| Wire and disk: each session's chain | 373 bytes of JSON for the laptop's, 1.2 KB for the GitHub job's, 470 bytes for the two links of an enrolled device |
| Wire and disk: each note | 32 bytes, the digest |

| Server | |
| --- | --- |
| Memory for each issuer | its keys, a few KB, and the used tokens that have not expired, at most 6 MB |
| Memory for logins | the challenges used in the last five minutes, at most 6 MB. One that nobody answers takes none. |
| Disk for each device | 164 bytes of JSON. A join token's grant is as long. |

## FIPS

`--features fips` sends all hashing, signing and signature checks to the AWS-LC
module, those of certificates and AWS requests too; see `crag-crypto`'s README.
webpki finds the path to an authority and is built without cryptography of its
own. TLS is not covered: `Https` and `crag_aws::Http` use rustls over ring. A
deployment that needs FIPS TLS brings its own `Fetch` and `Transport`. With the
feature every test here passes on Linux x86-64 (Debian 12). It was not tried
elsewhere, and CI does not build it.

## Tests

Tokens, certificates and AWS requests are signed in the tests, with keys made
there. The RSA key is the one printed in RFC 7515. The STS in `tests/aws.rs`
signs each request again and compares, as the real one does. No test leaves the
machine. In `tests/vectors`:

| File | From |
| --- | --- |
| `rfc.json` | RFC 7515, appendices A.2, A.3 and A.5, and RFC 8037, appendices A.2 and A.4, taken from the RFC texts by a script |
| `wycheproof_*.json` | [C2SP/wycheproof](https://github.com/C2SP/wycheproof) at `cb2308fa`, unchanged |
| `go-spiffe/*` | the test certificates and bundles of [spiffe/go-spiffe](https://github.com/spiffe/go-spiffe) at `ebb649b4`, unchanged, without their keys |

The Wycheproof and go-spiffe files are under the Apache License 2.0, in
`LICENSE-APACHE-2.0`.

The platforms' tokens in `tests/platforms.rs` have the claims that each
platform's documentation listed in December 2026. None is a recorded token.

What was not tried: a login with a real AWS role or with a running SPIRE. By
hand, a proof with made-up credentials went to the real STS in two regions. It
read the request and refused the key (`InvalidClientTokenId`).
