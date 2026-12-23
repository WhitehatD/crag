# crag-crypto

The cryptography every crag crate uses. It is a small API over
[ring](https://crates.io/crates/ring), or over the AWS-LC FIPS module with one
feature. No cipher, hash or curve is implemented here.

| For | Use |
| --- | --- |
| Hashing | `sha256`, `Sha256` |
| Authenticating with a shared key | `hmac_sha256`, `hmac_sha256_verify` |
| Deriving keys | `hkdf_sha256` |
| Signing crag's own data | `ed25519` |
| A key of any kind: its public half, and what signs with it | `PublicKey`, `KeyStore` |
| Hardware keys, KMS keys, ES256 tokens | `p256` |
| ES384 tokens, SPIFFE certificates and their keys | `p384` |
| RS256 tokens (verify only) | `rsa` |
| Sealing | `aead` (AES-256-GCM) |
| Randomness, comparing secrets | `random`, `ct_eq` |
| MLS, for crag-mls alone | `mls`, with the feature of that name |
| Hex, base64 | `encoding`; with the feature `serde`, `encoding::bytes` for fields |

## Name the purpose

Every signature, hash, MAC and derived key is over a `Message`. Declare a
constant for each purpose and build messages from it. The name starts with the
crate that owns the purpose and ends with a version, so no two purposes share one.

```rust
use crag_crypto::{ed25519::SigningKey, Domain};

const ENTRY: Domain = Domain::new("my-crate/entry/v1");

let key = SigningKey::generate().unwrap();
let signature = key.sign(ENTRY.over(&[b"core id", b"entry body"]));

let public = key.verifying_key();
assert!(public.verify(ENTRY.over(&[b"core id", b"entry body"]), &signature).is_ok());
assert!(public.verify(ENTRY.over(&[b"core id", b"another"]), &signature).is_err());
```

A format defined elsewhere (a JWT, a signed note, an AWS request) already says
what it is for. Its bytes go in as they are, with `Message::external(bytes)`.

A signer outside this crate, such as a hardware key, signs
`message.to_bytes()`: `crag`, a zero byte, the name's length in one byte, the
name, then each part after its length in 8 big-endian bytes.

## One key for a device

A device has one key: the Ed25519 key its ledger signs with. The same key signs
it in to a server and makes it a member of a team, so an administrator, a rule,
the team's keys and the audit log all mean one thing by it. What needs a key
takes a `KeyStore`. A `SigningKey` of this crate is one, and a key in hardware
takes one implementation.

A `PublicKey` has one text, `ed25519:` and 64 hex characters, or `p256:` and
`p384:` with the uncompressed point. The hex is what the record shows of the
key. With the feature `serde` it is that text in JSON. In a database it can be
its bytes: no two kinds have the same length.

## MLS

`crag_crypto::mls` has the primitives of the two MLS cipher suites crag uses:
HKDF in its two halves, AES-128-GCM with the caller's nonce, and HPKE
(RFC 9180) in base mode. MLS derives its own nonces and writes the purpose into
what it derives, so the rules above cannot hold there, and nothing that is
crag's own format should use it. That is why it needs a feature.

ring cannot do key agreement with a stored key. In a ring build that one step is
`x25519-dalek` and `p256`; in a FIPS build it is the module's.

## Threat model

What it protects against:

- **A signature reused for something else.** The purpose and the length of
  each part are in the signed bytes.
- **One signature that fits many messages.** Ed25519 public keys of small
  order are refused when they are read, as is any `S`, `R` or key with a
  second spelling. Every verifier gives the same answer.
- **A repeated nonce.** `aead` draws each nonce itself (`mls` does not). The one
  limit left to the caller is 2^32 sealed texts for a key, on all machines
  together.
- **A sealed text moved elsewhere.** `seal` always takes a domain and
  associated data, and `open` needs the same.
- **Weak RSA keys.** The modulus is at least 2,048 bits and the exponent at
  least 65,537. A key with exponent 3 is refused.
- **A secret in a log.** Secret keys have no `Debug`, `Display` or `Clone`.
  Nor has `Secret`, which `random`, `hkdf_sha256` and `aead`'s `open` return:
  its bytes come out through `expose()` alone. `Secret::new` takes in one that
  came from a file or another library. A failed check gives one error,
  which does not say what failed.
- **A secret left in memory.** Keys and `Secret`s are held on the heap and
  overwritten when dropped.

What it does not:

- Whoever can read the process's memory, or a swap file, while a key is in
  use has the key. ring also leaves working copies on the stack that it does
  not clear; nothing here can reach those.
- Bytes from `expose`, `expose_seed` and `expose_pkcs8` are the caller's to
  protect.
- ECDSA signatures can be rewritten into a second valid form by anyone. Never
  use one as an identifier.
- A public key that is not on its curve is accepted when read and then
  verifies nothing.
- `encoding` does not run in constant time.
- Nothing here resists a quantum computer.

## FIPS

`--features fips` sends every operation to the AWS-LC FIPS module through
`aws-lc-rs`. The API and the bytes are the same, and a key stored under one
backend opens under the other. P-256 and P-384 keys are read in one PKCS#8 form
for that: of the other forms, each backend reads some that the other refuses.

`fips_mode()` asks the module whether it is in FIPS mode; a deployment that must
be refuses to start on `false`. In this build the module also draws the AES-GCM
nonces and makes the Ed25519 keys, because only then are those services approved
ones.

What was tested, with aws-lc-rs 1.20.0 and aws-lc-fips-sys 0.14.6:

- Linux x86-64 (Debian 12, CMake 3.25, Go 1.19): builds, and every test here
  passes, those of `mls` too.
- Windows x86-64: does not build without NASM. It was not tried with it.
- macOS and ARM: not tried.
- CI does not build it.

aws-lc-fips-sys 0.14.6 contains AWS-LC 4.3.0. NIST certificate
[5596](https://csrc.nist.gov/projects/cryptographic-module-validation-program/certificate/5596)
covers the AWS-LC 4 static module; whether it covers this exact release and
your platform is for its security policy and your auditor to say. ring is
still compiled in a FIPS build and nothing here calls it. `ct_eq`, hex and
base64 are plain Rust in both builds.

## Tests

Every algorithm is checked against published vectors, on whichever backend is
built. They are in `tests/vectors`:

| File | From |
| --- | --- |
| `rfc.json` | RFC 6234, 4231, 5869, 8032 and 6979, taken from the RFC texts by a script. The three SHA-256 cases that are not whole bytes are left out. |
| `rfc9180.json` | RFC 9180, appendices A.1.1 and A.3.1: the setup and the first message of each, taken from the text by a script |
| `nist_gcmDecrypt256_excerpt.rsp` | NIST CAVP `gcmtestvectors.zip`: three whole sections of `gcmDecrypt256.rsp`, 45 cases |
| `wycheproof_*.json` | [C2SP/wycheproof](https://github.com/C2SP/wycheproof) at `cb2308fa`, unchanged |
| `ed25519_speccheck.json` | [ed25519-speccheck](https://github.com/novifinancial/ed25519-speccheck) at `65519336`, the cases of "Taming the many EdDSAs" |

The Wycheproof and speccheck files are under the Apache License 2.0, in
`LICENSE-APACHE-2.0`. ECDSA signing picks a fresh random number each time, so
the RFC 6979 signatures are verified and not reproduced.
