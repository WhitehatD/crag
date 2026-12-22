# crag-aws

Signs requests to AWS (Signature Version 4) and finds the credentials to sign
them with. It is not an AWS SDK: it has no retries, no service models and no
async.

- `Signer::sign` puts the signature in the headers, `Signer::presign` in the
  URL.
- `Chain` finds credentials and keeps temporary ones until shortly before
  they expire. When it fails, every thread that waited gets that one error, and
  so does whoever asks in the next 5 seconds. `Kept` is that rule by itself, for
  other tokens.
- `sts::caller_identity` makes a proof of who the caller is, for a server that
  forwards it to AWS. `sts::caller_identity_url` makes the same proof as a URL.
- `sts::check_caller_identity` and `sts::read_caller_identity` are that
  server's two checks: of the proof, and of AWS's answer to it.
- `Transport` is the one door to the network. `Http` is the real one; tests
  use a script. `Http::trusting` reaches a server whose certificate comes from
  an organisation's own authority, and `Http::public_only` keeps to public
  addresses, for a URL that a customer chose. crag-keys and crag-principal send
  all they send through it.
- `endpoint` is the URL of a service in a region.

The crate's front page has a whole example, and says how long a call can take.
The caller passes the time of day; nothing here reads it.

## Where credentials come from

The first of these that is set up is used:

1. `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`
2. The profile `AWS_PROFILE` names, or `default`, in `~/.aws/credentials` and
   `~/.aws/config`. Keys only: a profile that uses SSO, a role or a credential
   process gives an error that says what to run instead.
3. `AWS_WEB_IDENTITY_TOKEN_FILE` and `AWS_ROLE_ARN` (EKS service accounts)
4. The ECS or EKS agent, from `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` or
   `AWS_CONTAINER_CREDENTIALS_FULL_URI`
5. The EC2 instance's role

If a source is set up and fails, the search stops with an error.

A profile file that does not exist is not set up. Nor is one at the default path
that exists and cannot be opened, such as another user's; the search goes on.
That is an error only when `AWS_PROFILE` is set. A file named by
`AWS_CONFIG_FILE` or `AWS_SHARED_CREDENTIALS_FILE` that cannot be opened is
always an error, and so is any file that is not text.

## Proving who you are to a server

The caller makes a proof with the server's name in a header, and hands it over:

```rust
let proof = sts::caller_identity(&creds, region, &[("X-Crag-Server", "crag.example")], now)?;
```

The server never sees a key. It does all of this, in this order:

```rust
sts::check_caller_identity(&proof, &[("X-Crag-Server", "crag.example")], now)?;
let who = sts::read_caller_identity(&http.send(&proof)?)?;
```

The first call lets a proof through only if:

- the method and body, or the URL's `Action` and `Version`, ask for
  `GetCallerIdentity` and nothing else;
- the URL is one `sts::endpoint` gives (before the `?`, for a proof that is a
  URL), and a `Host` header agrees;
- the server's own name is in its header, and that header is listed in
  `SignedHeaders`;
- it has only the headers and parameters a proof has, each once, so no
  `Accept`;
- `X-Amz-Date` is within 5 minutes of now.

The second takes an answer only if the whole of it is a
`GetCallerIdentityResponse`. A server that skips one of these can be made to
believe it is talking to anyone: with another action and an `Accept` of the
sender's choice, STS itself returns text the sender wrote.

## Threat model

What it protects against:

- **Acting as someone else.** A broken source never falls through to the next
  one. A pod whose role is misconfigured gets an error, not the node's role.
  The one exception is the default profile file above.
- **A forged or borrowed proof of identity.** See the section before this one.
- **Credentials sent to the wrong host.** The container agent is asked only at
  `169.254.170.2`, `169.254.170.23` and `[fd00:ec2::23]`, over plain HTTP. The
  AWS SDKs also allow HTTPS to any host, and loopback; this crate does not, so
  it finds no credentials in CloudShell, Greengrass or Lambda SnapStart. `Http`
  sends plain HTTP to those hosts and the metadata service alone, and follows
  no redirect.
- **A server sent into its own network.** `Http::public_only` refuses private,
  loopback, link-local and other special addresses after the name is resolved,
  and connects to the addresses it checked.
- **A server tricked into reading instance metadata.** Only version 2 of the
  metadata service is used, with a token that lives 60 seconds. If the token
  does not arrive there is no fallback to version 1. In a container on EC2 that
  means the instance's metadata response hop limit must be 2, and the error
  says so.
- **A changed request.** Every header is signed except five that proxies
  rewrite. `Host` comes from the URL. `Http` refuses a URL it would have to
  rewrite.
- **A secret in a log.** Credentials, requests and responses print without
  their secrets. Errors name variables, files, hosts, status codes and STS's
  error code, never a value.
- **A secret left in memory.** Credentials, requests and responses are
  overwritten when dropped.

What it does not:

- Whoever can set the process's environment chooses its identity.
- A signed request works for whoever holds it: at most services 5 minutes for
  headers, and until it expires for a URL.
- STS takes both forms of the identity proof for 15 minutes after its
  `X-Amz-Date`, whatever a URL says about its expiry. A server that wants less
  must check the date itself; `check_caller_identity` allows 5 minutes. Within
  them the same proof passes again. A server that must take each once hands out
  a random value and demands it in a second header.
- A proof made without the server's name works at every server that does not
  ask for one.
- Copies inside ureq, rustls and the operating system are not overwritten. Nor
  are the texts a signature is computed over, which hold the session token but
  never the secret key.
- Files with keys are read whatever their permissions.

## FIPS

`--features fips` signs with the FIPS module; see `crag-crypto`'s README. TLS is
not covered: `Http` uses rustls over ring. A deployment that needs FIPS TLS
brings its own `Transport`, and its own FIPS endpoint URLs for `Signer`.
`sts` uses the standard endpoints.

## Tests

- `tests/aws-signing-test-suite` is AWS's own suite, from
  [awslabs/aws-c-auth](https://github.com/awslabs/aws-c-auth) at `24bae874`,
  under the Apache License 2.0 (`LICENSE` and `NOTICE` beside it). Line endings
  are changed to LF, and the `v4a` cases and `*-signed-request.txt` files are
  left out. All 38 cases are checked, in the headers and in the URL: canonical
  request, string to sign and signature.
- `tests/profile-parser-tests` is the profile file cases of AWS's SDK for Rust,
  from [awslabs/aws-sdk-rust](https://github.com/awslabs/aws-sdk-rust) at
  `b4ebe2eb`, unchanged, under the same license. 54 of the 65 are checked. The
  other 11 are files or settings AWS calls malformed; this crate skips the
  line and reads on.
- The worked examples of the Amazon S3 documentation.
- Each credential source against scripted answers. No test leaves this
  machine.

`Http` itself is tested for the URLs it refuses, the headers it sets and the
certificates it trusts, and for keeping to public addresses, to the time and
to the size a request allows, against a TLS server on this machine.
