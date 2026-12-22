# crag-principal

Who acted. An agent's note came through an organisation, a repository, a CI
job, a program and perhaps another agent; this crate writes that down as a
chain of links, outermost first, and says for each link who vouches for it. On
a server it also checks the tokens that prove a link.

It has two sides:

| Side | What | How to get it |
| --- | --- | --- |
| Device | `PrincipalChain`, `ChainLink`, `Kind`, `Vouch` | the crate as it is |
| Server | `server`: `Verifier`, `Organisation`, `Https`, and chains as token claims | `features = ["server"]` |

The server's side brings ureq, rustls, toml and url. A device must not turn it
on. This prints nothing when a program is clean:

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
  and `biscuit`. This crate checks the first two so far.
- `evidence_digest` is the SHA-256 of the token's header and claims, under a
  crag domain. It finds the token in an audit store. The chain never carries
  the token.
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
| `algorithms` | Which of `RS256`, `ES256` and `EdDSA` to take. All three when left out. |
| `jwks_url`, `jwks` | Where the keys are, or the keys themselves as JSON, for an issuer the server cannot reach. Without either they come from the issuer's OpenID Connect metadata. A trust domain needs one: its bundle. |
| `longest_lifetime_seconds` | 3600 when left out, 86400 at most. |
| `single_use` | Whether a token is taken once. The preset knows. Set it to `false` for GitLab jobs that sign in twice with one token. |
| `kind`, `actor_kind`, `attributes` | For `custom` alone: what `sub` is, what an `act` is, and which claims to keep. A token with an `act` is refused without `actor_kind`. |

`require` cannot be left out. GitHub, gitlab.com, Google and Buildkite sign
tokens for anyone, for any server they name, so for these it must have a claim
that says whose token it is, and `from_toml` refuses settings without one. Use
the ids. A name can be given up and registered by someone else.

How a job asks for a token for this server:

| Platform | |
| --- | --- |
| GitHub Actions | `permissions: id-token: write`, then `core.getIDToken("https://crag.example")` |
| GitLab CI | `id_tokens: CRAG_TOKEN: aud: https://crag.example` |
| Kubernetes | a projected `serviceAccountToken` volume with `audience: https://crag.example` |
| Google Cloud | the metadata server's `identity?audience=https://crag.example&format=full` |
| CircleCI | `circleci run oidc get --aud https://crag.example` |
| Buildkite | `buildkite-agent oidc request-token --audience https://crag.example` |
| SPIFFE | `FetchJWTSVID` with that audience |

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
    verifier
        .verify(&organisation, token, SystemTime::now())
        .map_err(|e| match e {
            // The reason names addresses: log it, do not send it.
            Error::Keys(_) | Error::Busy => (503, "try again later".into()),
            other => (401, other.to_string()),
        })
}
```

Most tokens are taken once. A caller that lost the answer asks its platform for
a new token.

Give the caller a short session for `verified.chain`. If the session is a JWT,
its claims are `chain.to_claims()` and the server's own `iss`, `aud` and `exp`.

**Sync.** Anyone can write `"issuer"` into a chain. Take an entry only when
`entry_chain.extends(&session_chain)`: it begins with exactly the links the
server verified, and all it adds is self-asserted.

**The record.** A chain is the same for a whole session. Store its JSON once
under `chain.digest()` and put those 32 bytes in each entry's signed header. A
reader hashes the chain it is given and compares.

What a reader may believe: the entry's signature proves which key wrote the
chain. That an issuer vouched for a link is the word of the server that took
the entry. A party that wants to check for itself needs the token, so a server
with that duty keeps tokens in an audit store under their `evidence_digest`.
They name people and projects.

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
- **A server used against others.** Made-up tokens cause at most one fetch
  per issuer in 30 seconds, and none for an issuer that is not trusted.
- **A server used against its own network.** `Https::public_only()` refuses
  private, loopback and link-local addresses after the name is resolved, and
  connects to the addresses it checked. No redirect is followed. SPIFFE
  Federation suggests following them and allows this.

What it does not:

- A token that can be used again (Kubernetes, Google Cloud, SPIFFE) works for
  whoever holds it until it expires.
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

| | |
| --- | --- |
| Device: added to the stripped binary | 46 to 55 KB, by how much of it is called |
| Device: memory | 1.2 KB for a laptop's chain of 5 links, 2.9 KB for a GitHub job's of 6. No threads, no caches. |
| Device: each note | 32 bytes, the digest |
| Device: each session | 373 bytes of JSON for the laptop's chain, 1.2 KB for the GitHub job's |
| Server: added to the binary | 0.65 MB |
| Server: memory for each issuer | its keys, a few KB, and the used tokens that have not expired, at most 6 MB |

## FIPS

`--features fips` sends all hashing and signature checks to the AWS-LC module;
see `crag-crypto`'s README. TLS is not covered: `Https` uses rustls over ring.
A deployment that needs FIPS TLS brings its own `Fetch`. With the feature every
test here passes on Linux x86-64 (Debian 12). It was not tried elsewhere, and
CI does not build it.

## Tests

Tokens are signed in the tests, with keys made there. The RSA key is the one
printed in RFC 7515. No test leaves the machine. In `tests/vectors`:

| File | From |
| --- | --- |
| `rfc.json` | RFC 7515, appendices A.2, A.3 and A.5, and RFC 8037, appendices A.2 and A.4, taken from the RFC texts by a script |
| `wycheproof_*.json` | [C2SP/wycheproof](https://github.com/C2SP/wycheproof) at `cb2308fa`, unchanged, under the Apache License 2.0 in `LICENSE-APACHE-2.0` |

The platforms' tokens in `tests/platforms.rs` have the claims that each
platform's documentation listed in December 2026. None is a recorded token.
