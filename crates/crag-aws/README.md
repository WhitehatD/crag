# crag-aws

Signs requests to AWS (Signature Version 4) and finds the credentials to sign
them with. It is not an AWS SDK: it has no retries, no service models and no
async.

- `Signer::sign` puts the signature in the headers, `Signer::presign` in the
  URL.
- `Chain` finds credentials and keeps temporary ones until shortly before
  they expire.
- `sts::caller_identity` makes a proof of who the caller is, for a server that
  forwards it to AWS. `sts::caller_identity_url` makes the same proof as a URL.
- `Transport` is the one door to the network. `Http` is the real one; tests
  use a script.

The crate's front page has a whole example. The caller passes the time;
nothing here reads the clock.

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

## Threat model

What it protects against:

- **Acting as someone else.** A broken source never falls through to the next
  one. A pod whose role is misconfigured gets an error, not the node's role.
- **Credentials sent to the wrong host.** The container agent is asked only at
  `169.254.170.2`, `169.254.170.23` and `[fd00:ec2::23]`, over plain HTTP. The
  AWS SDKs also allow HTTPS to any host, and loopback; this crate does not, so
  it finds no credentials in CloudShell, Greengrass or Lambda SnapStart. `Http`
  sends plain HTTP to those hosts and the metadata service alone, and follows
  no redirect.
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
- A signed request works for whoever holds it: about 5 minutes for headers,
  until it expires for a URL. STS ignores the expiry and takes its URLs for 15
  minutes.
- `sts::caller_identity` takes headers to sign with it. Name the receiving
  server there. That server must check the name, the date, and that the URL is
  one `sts::endpoint` gives before it forwards the request. This crate makes
  the proof and does not check one.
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
- The worked examples of the Amazon S3 documentation.
- Each credential source against scripted answers. No test opens a connection.

`Http` itself has no automated test beyond the URLs it refuses.
