# crag-principal

Who acted. An agent's note came through an organisation, a repository, a CI
job, a program and perhaps another agent; this crate writes that down as a
chain of links, outermost first, and says for each link who vouches for it. On
a server it also checks what proves a link: a platform's token, an AWS role, a
SPIFFE certificate, a key the device enrolled, or a pass from another agent.
Then it decides by the organisation's rules what whoever that is may do in a
core.

It has two sides:

| Side | What | How to get it |
| --- | --- | --- |
| Device | `PrincipalChain` and its links; what the device signs with its key to get in (`Enrollment`, `DeviceLogin`, `CertificateLogin`); `TokenRequest`, which asks for rights in a core; `Pass`, for sub-agents | the crate as it is |
| Device with an AWS role | `AwsLogin` | `features = ["aws"]` |
| Server | `server`: `Verifier` and its `exchange`, `Organisation`, `Policies`, `DeviceStore`, and chains as token claims | `features = ["server"]` |
| Server that gives agents passes | the same, `Grant::pass`, and `exchange` for one | `features = ["passes"]` |

The server's side brings Cedar, biscuit-auth, ureq, rustls, webpki, toml and
url. A device must not turn it on. This prints nothing when a program is clean:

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

- The kinds are `person`, `agent`, `harness`, `session`, `workload`, `job`,
  `repository`, `organisation`, `device` and `sub_agent`.
- The methods are `oidc`, `jwt_svid`, `aws_sts`, `x509_svid`, `enrolled_key`,
  `account`, `biscuit`, and `prior_actor` for an actor that a token names as an earlier
  one. The rules do not see those.
- `evidence_digest` is the SHA-256, under a crag domain, of what was signed. It
  finds the evidence in an audit store. The chain never carries it.

  | For | the evidence is |
  | --- | --- |
  | a token | its header and claims: the text before the last dot |
  | an AWS role | the presigned URL that was sent |
  | a certificate, an enrolled key | the message the login signs |
  | an account | its id, which the server's store has with the device |
  | a sub-agent's pass | the Biscuit up to that sub-agent's block, without the secret at its end |

- A chain has 1 to 32 links and at most 16 KiB of text, and none of the text
  has control characters. That is checked when it is made and when it is read.

`to_claims` and `from_claims` turn a chain into the claims of a token and back,
in the form of RFC 8693: `sub` is the first link, `act` is whoever acts now,
and earlier actors are nested inside it, the oldest deepest.

## Whom an organisation trusts

Settings are TOML, one `[[issuer]]` for each and 50 at most. Nothing is trusted
without one.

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
kind = "person"
actor_kind = "agent"
attributes = ["email"]
require = {}
```

| Setting | Meaning |
| --- | --- |
| `preset` | The platform. It decides which claims become which links. |
| `issuer` | The `iss` of its tokens, or `spiffe://` and the trust domain. Needed where each customer has another. |
| `require` | Claims a token must have, each with one value or a list of them. A value that ends in `/*` allows everything below. A name that starts with `/` is a JSON pointer. |
| `algorithms` | Which of `RS256`, `ES256`, `ES384` and `EdDSA` to take, in tokens and in certificates. All four when left out. A JWT-SVID with `EdDSA` is refused in any case, because its specification does not have it. |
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
use crag_crypto::{p256, p384, KeyError, KeyStore};
use crag_principal::CertificateLogin;

fn svid_login(
    server: &str,
    challenge: &str,
    certificates: &[Vec<u8>],
    pkcs8: &[u8],
) -> Result<CertificateLogin, KeyError> {
    let p384 = p384::SigningKey::from_pkcs8(pkcs8).map(|k| Box::new(k) as Box<dyn KeyStore>);
    let key = p384.or_else(|_| p256::SigningKey::from_pkcs8(pkcs8).map(|k| Box::new(k) as _));
    CertificateLogin::new(server, challenge, certificates, &*key?)
}
```

The workload's key is P-256, P-384 or Ed25519. Its authorities' may be RSA too.
P-384 goes with SHA-384, and P-256 and RSA with SHA-256, as Go and SPIRE sign.
A workload with an RSA key signs in with a JWT-SVID. ML-DSA is not read at all.

**With a key of its own**, where no platform vouches for anything:

1. An administrator calls `join_token()` and stores the grant under the id it
   returns: organisation, core, role, when it expires, and whether the device
   has to be approved. The token itself, 32 random bytes, is shown once.
2. The device sends `Enrollment::new(server, token, name, &key)`. The name is for the
   administrator's list of devices. It is the device's own word, so it is not in
   the link the server vouches for. A device that wants it in the record adds a
   self-asserted link with it.
3. The server calls `Verifier::enroll`. That uses up the token and stores the
   device with the grant's scope. The device has no say in it.
4. If it has to be approved, an administrator compares the key's text with what
   the device shows, and stores the device with `approved` set.
5. For each session: a challenge, `DeviceLogin::new`, and
   `Verifier::verify_device`.

A server that knows whose a device is says so in the store, as `Device::person`:
the id of an account and what people call it. The chain then has a `person` link
before the device's, the same on every device of that person, and the rules see
it. It is not for the device to say.

The key is the one the device has already: the Ed25519 key its ledger signs with.
This crate makes no key and keeps none. So whoever signs in, whoever wrote an
entry and whoever is in the team are one key, and an administrator approves the
one that the record shows. `PrincipalChain::enrolled_key` gives it back.

For a key in a TPM or the Secure Enclave, implement crag-crypto's `KeyStore`: two
functions, and the server's side takes P-256 keys already. Its documentation
says what each of them returns. There is no such implementation yet.

## Sub-agents

An agent that starts another gives it a *pass*. The first one is the server's:
`grant.pass(&key, chain)` makes it from what the agent was granted, for the
agent's whole chain. The agent narrows it for each sub-agent, offline, and a
sub-agent can do the same for its own.

```rust,no_run
use crag_principal::{Action, Pass, PassError};
use std::time::{Duration, SystemTime};

/// `pass` is what the server sent, read from its JSON.
fn for_the_reviewer(pass: &Pass) -> Result<Pass, PassError> {
    let until = SystemTime::now() + Duration::from_secs(15 * 60);
    pass.narrow("reviewer", &[Action::Append], until)
}
```

The sub-agent sends its pass like any other proof. Its chain is the agent's with
a `sub_agent` link after it, and one more for each time the pass was narrowed.
A pass is for the grant's one core, ends with the grant at the latest, and
allows what every block of it allows.

A pass is a [Biscuit](https://www.biscuitsec.org) next to the chain it was made
for. This is what the server's block says, and a sub-agent's:

```text
organisation("acme"); core("77c1e0..."); right("read"); right("append");
chain(hex:e92fe15dda241b3e043afe10615afd2651db31627d9a51750ac908be99f8f3ff);
expires(2027-01-15T09:00:00Z);
check if time($time), $time <= 2027-01-15T09:00:00Z;

expires(2027-01-15T08:15:00Z);
check if time($time), $time <= 2027-01-15T08:15:00Z;
check if operation("append");
```

`chain` is `PrincipalChain::digest`. A sub-agent's name is the `context` of its
block, and a block without one is refused. So is one that ends the pass earlier
and does not say so with `expires`, because a grant would outlive it. The server
tells the checks the `time`, the `operation` and the `resource`, which is the
core's id.

Any Biscuit library can narrow a pass too, with this much of its language:

- Facts, and checks: `check if`, `check all` and `reject if`. No rules.
- In a check `==`, `!=`, `===`, `!==`, `<`, `<=`, `>`, `>=`, `!`, parentheses
  and `.contains()`. Join conditions with a comma or `or`. `&&` and `||` are not
  taken.
- At most 8 predicates and 8 expressions between two `or`, 8 values and
  operators in an expression, 8 terms in a predicate and 8 elements in a list.
  No list in a list, and no map.
- Texts and `hex:` values of at most 256 bytes.

A pass with anything else in it is refused before any of it is run. Whoever
holds a pass can add a block, and the library does not bound what `.matches()`
or `+` cost: 7 KB of `.matches()` took 25 seconds.

## The rules

What someone may do is decided in [Cedar](https://www.cedarpolicy.com). The
actions are `read`, `append`, `admin`, `check` and `export`. These are the
rules every core starts with, in `src/server/policy/default.cedar`:

| Who | In a team's core | In a personal core |
| --- | --- | --- |
| Someone an issuer vouches for | read, check, export, append | the same |
| An enrolled device with the role `reader`, or one these rules do not know | read, check, export | read, check, export, append |
| An enrolled device with the role `owner` | everything | everything |
| A sub-agent of that device | read, check, export, append | the same |
| An enrolled device, or its sub-agent, in any core but the device's own | nothing | nothing |
| A chain that nobody vouches for | nothing | read, check, export, append |

The roles are the record's, `owner` and `writer`, and `reader`. Only a device
that an administrator enrolled on this server has one. One that
another issuer vouches for is like everyone else an issuer vouches for, even if
its token has a claim named `role`.

An organisation adds its own with `Policies::from_cedar`. A `permit` allows
more, and a `forbid` takes away, whatever else allows it. What keeps a device to
its own core is a `forbid`, so no `permit` changes that.

```cedar
// Jobs append from the main branch of one repository.
@id("jobs-append-from-main")
forbid (principal, action == Crag::Action::"append", resource)
when { principal has vouched.job }
unless {
  principal in Crag::Repository::"octo-org/app" &&
  principal.vouched.job.hasTag("ref") &&
  principal.vouched.job.getTag("ref") == "refs/heads/main"
};

@id("alice-is-admin")
permit (principal in Crag::Person::"alice@acme.example",
        action == Crag::Action::"admin", resource);

// Agents without anyone to vouch for them may append to one core.
@id("scratch-is-open")
permit (principal, action == Crag::Action::"append",
        resource == Crag::Core::"acme/scratch");
```

- `principal in Crag::Repository::"octo-org/app"` is true when any vouched link
  has that kind and name. So a rule about a sub-agent holds for those it starts.
  A name that is only claimed never counts, and neither does an earlier actor in
  a token's nested `act`: by RFC 8693, section 4.1, only who acts now does.
- `principal.vouched` and `principal.claimed` have the links by kind, each with
  its `subject`, `issuer` and `method`, and its attributes as tags.
- Names are the issuers'. Where two trusted issuers could use the same one for
  different things, compare `issuer` as well.
- Of a subject and an actor, each kind of link comes from one of the two, so a
  job's name and its `ref` are always of one token. A rule about two kinds can
  be met by both together. That is how to ask for a person and a workload. Where
  the two have to come from one token, compare their `issuer`.
- An enrolled device's `subject` is its key, and its tags are the `core` and the
  `role` its administrator gave it. No tag has the name it gave itself.
- A rule names a core by its name, as people do: `Crag::Core::"acme/notes"`. Its
  `id` is an attribute. A device's `core` and a pass are for the id, so what was
  given for a core that is gone opens nothing in the next one with its name.
- `context.now` is the time. The schema is `src/server/policy/crag.cedarschema`.

Each policy needs an `@id`. `from_cedar` refuses one without, one that does not
fit the schema and one that could never apply, which is what a misspelt name
looks like. A `Decision` and a `Grant` name the policies that decided, for the
audit log. A policy that fails while it runs refuses the request.

## Wiring it in

**crag serve.** Every client comes in through one endpoint, a token exchange
(RFC 8693). It sends a `TokenRequest` as a form or as JSON:

```rust,no_run
use crag_principal::{Action, Proof, TokenRequest};

fn ask(core_id: &str, token_of_this_job: String) -> TokenRequest {
    let proof = Proof::Token(token_of_this_job);
    TokenRequest::new(core_id, &[Action::Check], &proof, None)
}
```

| `subject_token_type`, `actor_token_type` | The token |
| --- | --- |
| `urn:ietf:params:oauth:token-type:jwt`, `...:id_token` | an OpenID Connect token or a JWT-SVID |
| `https://crag.sh/token-type/aws-login` | `AwsLogin` as JSON |
| `https://crag.sh/token-type/certificate-login` | `CertificateLogin` as JSON |
| `https://crag.sh/token-type/device-login` | `DeviceLogin` as JSON |
| `https://crag.sh/token-type/pass` | `Pass` as JSON |

`audience` is the core's id and `scope` the actions. The subject is whom it is done
for. With an actor, who does it, the chain is the subject's links and then the
actor's. The two have to vouch for links of different kinds, such as a person
and a workload. Two CI jobs are refused, and so are a CI job and an AWS role,
because both have an organisation. `grant_type` is the RFC's, and its other
parameters are ignored.

The server looks up the core and what its owner set, and calls `exchange`:

```rust,no_run
use crag_principal::server::{Error, Grant, Target, Verifier};
use crag_principal::TokenRequest;
use std::time::SystemTime;

/// The status, and the `error` and `error_description` of RFC 8693, section
/// 2.2.2. It can block for a minute: call it inside `spawn_blocking`.
fn token(
    verifier: &Verifier,
    target: &Target,
    request: &TokenRequest,
) -> Result<Grant, (u16, &'static str, String)> {
    let granted = verifier.exchange(target, request, SystemTime::now());
    granted.map_err(|error| match error {
        // The reason names addresses or quotes the rules: log it, do not send it.
        Error::Keys(_) | Error::Aws(_) | Error::Store(_) | Error::Busy | Error::Crypto(_) => {
            (503, "temporarily_unavailable", "try again later".into())
        }
        Error::Policy(_) => (500, "server_error", "the core's rules cannot be used".into()),
        Error::Core => (400, "invalid_target", error.to_string()),
        _ => (400, "invalid_request", error.to_string()),
    })
}
```

A `Target` holds the `Core`, its owner's `Organisation` and `Policies`, the
`DeviceStore`, one `crag_aws::Http` for the server, and the public half of the
key that signs passes. Give passes a key of their own that signs nothing else,
the same in every copy of the server. Read the `Organisation` and the `Policies`
once when they are saved, to refuse bad ones, and keep them in memory.

What comes back is a description. The server signs it with its grant key, or
keeps it as a session:

| `Grant` | |
| --- | --- |
| `organisation`, `core`, `rights` | all that was asked for. If the rules refuse any of it, the answer is an error. |
| `expires_at` | no later than any proof it was given for, and at most 15 minutes from now when a CI job is in the chain. The token in GitHub's documentation lasts five, so a job that works for longer asks again with a new one. |
| `chain` | sign its `digest()`, or `to_claims()` when the grant is a JWT |
| `policies` | for the audit log |

An endpoint that makes passes takes a grant and the chain the agent says it
has, and returns `grant.pass(&key, chain)?` as JSON. The chain can only add
self-asserted links to the grant's.

**The parts of it.** Make one `Verifier` when the server starts, with the
server's own URL as the audience, and the server's one `crag_aws::Http`. Use
`Http::new().public_only()` where customers write the settings, as on crag.sh,
and `Http::new()` where the operator does. Check settings with `Organisation::from_toml` when they are saved. Where
customers write them, limit how often: an issuer that was in them a moment ago
still has its keys in memory, for up to an hour.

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

That is one kind of proof without the rules. The others fit the same shape.
Everyone may ask for a challenge and send a request, so limit the rate of both,
and the size of a request to 128 KiB. Each well-formed AWS login is one request
to AWS.

| The client sends | The server calls |
| --- | --- |
| nothing | `verifier.challenge(now)` and returns the text |
| `TokenRequest` | `verifier.exchange(&target, &request, now)`, which checks any of the proofs below, or a pass, and then asks the rules |
| a token | `verifier.verify(&organisation, token, now)` |
| `AwsLogin` | `verifier.verify_aws(&organisation, &login, &crag_aws::Http::new(), now)`, with one `Http` for the server. It waits for AWS up to 30 seconds. |
| `CertificateLogin` | `verifier.verify_certificate(&organisation, &login, now)` |
| `Enrollment` | `verifier.enroll(&store, &request, now)` |
| `DeviceLogin` | `verifier.verify_device(&store, &login, now)` |

The bodies are JSON through serde. Most tokens are taken once and every login
is. A caller that lost the answer asks for a new token or challenge. Where
several copies of the server run, a login has to reach the copy that gave its
challenge.

A caller without `exchange` gives a short session for `verified.chain`, until
`verified.expires_at` at most, and has to ask the rules itself with
`policies.evaluate(&chain, action, &core, now)`, for each core it is used in. It
is the rules that keep a device to its own core: `verify_device` does not know
which one is meant. Do not join the chains of two proofs. `exchange` does that,
and refuses those that a rule could confuse.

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

**Sync.** Anyone can write `"issuer"` into a chain. Take an entry only when the
grant has the right `append`, is for this core, and
`entry_chain.extends(&grant.chain)`: the entry's chain begins with exactly the
granted links, and all it adds is self-asserted. Where the rules speak of
`claimed` links, ask them again with the entry's chain.

A member who has only a bearer token has a chain nobody vouches for. The first
rules let it do nothing in a team's core. crag serve does not ask them about such
a token: joining proved the key, and is what enrolls a device there.

**The record.** crag signs a chain once, as the identity of a key, and the notes
of that key do not repeat it. The server signs each link that says whose the
device is, for the core and the device's key, so that every member can check who
said it (crag-record's README, 2.4). A program with a record of its own can store
a chain's JSON once under `chain.digest()` and put those 32 bytes in each entry's
signed header. A reader hashes the chain it is given and compares.

What a reader may believe: the entry's signature proves which key wrote the
chain. That an issuer vouched for a link is the word of the server that took
the entry. A sub-agent's name is the word of the agent that started it; the
server vouches that this agent held a pass for the links before. A party that
wants to check for itself needs the token or the login, so a server with that
duty keeps them in an audit store under their `evidence_digest`. They name people and projects. With AWS even that is not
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
- **Two proofs that make up for what the other lacks**, such as a job in the
  right repository and another on the right branch. See the rules above.
- **An actor that gets what an earlier one may do.** The earlier actors in a
  token are in the record, and no rule sees them.
- **A device that goes to another core**, or one that another issuer calls an
  administrator. The first rules forbid the one and do not know the other.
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
- **A sub-agent that takes more than it was given.** Each block of a pass is
  signed with a key that the holder before threw away. A block can add checks
  and cannot take any out, and the server listens to its own block alone about
  who, where and what. A pass for another core, chain or server is refused.
- **A sub-agent that leaves out who started it, or hides behind one of its
  own.** Its chain has every agent before it, and the rules see them all: this
  server signed the pass, and each of them could only narrow it.
- **A sub-agent that keeps the server busy.** The holder of a pass writes blocks
  that the server runs, so only cheap ones are taken: see "Sub-agents". The
  dearest one we could write within those limits takes 13 ms to check for two
  rights.
- **A name that nobody vouches for.** The rules keep claimed links apart from
  vouched ones, and a vouched link has nothing in it that a device chose but its
  key.
- **A rule that does not do what it seems to.** See the rules above.
- **A grant that outlives its proof.** It ends with the first of them.
- **A server used against others.** Made-up tokens and certificates cause at
  most one fetch per issuer in 30 seconds, and none for an issuer that is not
  trusted.
- **An organisation that fills the server's memory.** It has 50 issuers at most.
  Keys and authorities too large to keep are passed over, and all of an issuer's
  are let go when they are an hour old.
- **A server used against its own network.** `Http::public_only` refuses
  private, loopback and link-local addresses after the name is resolved, and
  connects to the addresses it checked. It is crag-aws's, and crag-keys sends to
  a customer's Vault through it too. No redirect is followed. SPIFFE
  Federation suggests following them and allows this.

What it does not:

- A token that can be used again (Kubernetes, Google Cloud, SPIFFE) works for
  whoever holds it until it expires.
- A pass, narrowed or not, works for whoever holds it, as often as they like,
  until it ends. An agent that hands on its own pass hands on its own name.
- Nothing calls a pass or a grant back. A device that was deleted, an issuer no
  longer trusted: what was given out works until it ends, for an hour at most
  unless the settings allow tokens a longer life. A pass is asked about again at
  each exchange, so a new rule counts from the next one.
- An agent that starts another may give it any name.
- Whoever can read the file with the ledger's key is the device, until it is
  deleted at the server.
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
- `Http::new()` knows the public certificate authorities alone. An issuer behind
  a private one needs `Http::trusting`, or its keys in `jwks`.
- An RSA key from a faulty generator (ROCA) looks like any other.

## Footprint

Measured on Windows x86-64 with crag's release profile, against a program that
already has serde_json, `crag-crypto` and ureq.

| Added to the stripped binary | |
| --- | --- |
| Device: chains | 46 to 55 KB, by how much of it is called |
| Device: enrolling and signing in with its key | 21 KB, measured with a file for the key, which the ledger has now |
| Device: signing in with a SPIFFE certificate, when it is called | 14 KB |
| Device: signing in with an AWS role (`aws`), with finding the credentials | 153 KB |
| Device: asking for a grant (`TokenRequest`) | 6 KB |
| Device: reading, sending and narrowing a pass | 33 KB. With biscuit-auth it would be 0.9 MB, which is why the crate writes a block itself. |
| Server: checking tokens, logins and certificates | 0.7 MB more |
| Server: the rules | 6.8 MB more, all of it Cedar |
| Server: passes (`passes`) and the exchange | 1.1 MB more |

A program that reads chains both from text and from a `serde_json::Value` pays
45 KB for the second way. Pick one.

| Device | |
| --- | --- |
| Memory: a chain | 1.2 KB for a laptop's of 5 links, 2.9 KB for a GitHub job's of 6. No threads, no caches. |
| Memory: a pass | 2 KB |
| Wire: enrolling, once | 269 bytes |
| Wire: each session | 273 bytes for the login of a device, about 1 KB with one SPIFFE certificate, 2 KB with an AWS role, and 0.2 KB for the request around it. Before it, a challenge of 75 bytes. |
| Wire: a pass | 399 bytes and about 195 for each sub-agent, in base64, with the chain it was made for. For a laptop's agent and its sub-agent that is 1.5 KB. |
| Wire and disk: each session's chain | 373 bytes of JSON for the laptop's, 1.2 KB for the GitHub job's, 526 bytes for the two links of an enrolled device, 180 for each sub-agent |
| Wire and disk: each note | 32 bytes, the digest |

| Server | |
| --- | --- |
| Memory for each issuer | its keys until they are an hour old: a few KB for the platforms above, 0.2 MB for the most and largest that are taken, so 11 MB for an organisation with 50 of those. And the used tokens that have not expired, at most 6 MB, which takes 100,000 tokens it signed. |
| Memory for logins | the challenges used in the last five minutes, at most 6 MB. One that nobody answers takes none. |
| Memory for the rules | 110 KB for the schema and the first rules, and 34 KB for each organisation's `Policies` that is kept |
| Disk for each device | 242 bytes of JSON, and 213 for a join token's grant. |
| Time | 0.5 ms for the exchange of a device's login, 0.8 ms for that of a pass, 0.15 ms to ask the rules once, 1 ms to read them |

## FIPS

`--features fips` sends all hashing, signing and signature checks to the AWS-LC
module, those of certificates, AWS requests and passes too; see `crag-crypto`'s
README. webpki finds the path to an authority and is built without cryptography
of its own. biscuit-auth has its own, ed25519-dalek with p256 and p384, and
cannot be built without. None of it runs: `crag-crypto` signs each block and
checks each signature, and the library only reads what is in them. An auditor
will find those crates in the server's program. They are not in a device's.

TLS is not covered: `crag_aws::Http` uses rustls over ring. A deployment that
needs FIPS TLS brings its own `Transport`, which is a `Fetch` too. With the
feature every test here passes on Linux x86-64 (Debian 12). It was not tried
elsewhere, and CI does not build it.

## Tests

Tokens, certificates and AWS requests are signed in the tests, with keys made
there. The RSA key is the one printed in RFC 7515. The STS in
`tests/common/sts.rs` signs each request again and compares, as the real one
does. The blocks this crate writes are compared, byte for byte, with those
`biscuit-auth` writes. No test leaves the machine. In `tests/vectors`:

| File | From |
| --- | --- |
| `rfc.json` | RFC 7515, appendices A.2, A.3 and A.5, and RFC 8037, appendices A.2 and A.4, taken from the RFC texts by a script |
| `wycheproof_*.json` | [C2SP/wycheproof](https://github.com/C2SP/wycheproof) at `cb2308fa`, unchanged |
| `biscuit/*` | the tokens of the [Biscuit specification](https://github.com/eclipse-biscuit/biscuit/tree/main/samples) whose signatures or keys differ, as `biscuit-auth` 7.0.0 has them. Those about Datalog alone are the library's to test. |
| `go-spiffe/*` | the test certificates and bundles of [spiffe/go-spiffe](https://github.com/spiffe/go-spiffe) at `ebb649b4`, unchanged, without their keys |

The Wycheproof, Biscuit and go-spiffe files are under the Apache License 2.0, in
`LICENSE-APACHE-2.0`.

The platforms' tokens in `tests/platforms.rs` have the claims that each
platform's documentation listed in December 2026. None is a recorded token.

What was not tried: a login with a real AWS role or with a running SPIRE. By
hand, a proof with made-up credentials went to the real STS in two regions. It
read the request and refused the key (`InvalidClientTokenId`).
