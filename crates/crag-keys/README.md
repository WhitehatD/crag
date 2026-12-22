# crag-keys

A key for each entry, under a master key the customer holds.

A crag server uses this crate to store entries that it can read back only while
the customer lets it:

- Each entry is sealed with a random 32-byte **data key** of its own, with
  AES-256-GCM.
- The data key is wrapped, which means encrypted, by the **customer's key**.
  That one stays in the customer's KMS. The server stores the wrapped data key
  and asks the KMS to unwrap it when the entry is read.
- Both are bound to the core's id, the entry's id, the key of who sealed what the
  server got and the number of the customer's key. Neither opens in the place of another.

That gives a customer two things:

- **They can stop it.** They take away the server's access to their key, and
  the server can open nothing any more. No entry has to be found or deleted.
- **One entry can be destroyed.** Its wrapped data key is deleted, and the
  server signs a record of what was destroyed, when, and who asked for it.

| The customer's key | Type | How the server signs in |
| --- | --- | --- |
| AWS KMS, symmetric | `AwsKms` | crag-aws's credential chain |
| Google Cloud KMS, symmetric | `GoogleKms` | `GOOGLE_OAUTH_ACCESS_TOKEN`, or the metadata service of a Google Cloud machine |
| Azure Key Vault or Managed HSM, RSA | `AzureKeyVault` | `AZURE_KEY_VAULT_TOKEN`, or the managed identity of an Azure VM |
| HashiCorp Vault 1.13 or later, or OpenBao, transit engine | `VaultTransit` | a Vault token, in a namespace or not |
| A file on the server, for development only | `LocalKek` | |

Any other key, such as one in an HSM behind PKCS#11, takes one implementation of
the trait `KeyEncryptionKey`.

## This is for the server

All of it. A device does not link this crate, holds no data key and never talks
to a KMS. This prints nothing when a program is clean:

```text
cargo tree -p PROGRAM -e normal | grep crag-keys
```

A device seals what it pushes with the core's epoch key, which its server does
not have. The server puts this crate's seal around that. So crag.sh still cannot
read the words, though it is the one that unwraps the data keys: under the outer
seal is one it has no key for. The customer's KMS decides whether the server can
hand anything out, and the members' devices alone can read it.

| | A device | A server |
| --- | --- | --- |
| Added to a stripped release program | nothing | 420 KB, for one that has HTTPS, AES-GCM, Ed25519 and serde_json already |
| Memory | nothing | 216 bytes for each data key kept, 10,000 at most: 2.2 MB. At most 76 bytes for each key destroyed in the last two hours |
| On the wire, for each note | nothing | one request to the KMS to seal it, and one to open it |
| On disk, for each note | nothing | 28 bytes for the seal, and the wrapped data key |

Measured on Windows x64 with the workspace's release profile. Sealing or opening
1,336 bytes takes 5 microseconds besides the request.

The wrapped data key has 60 bytes with `LocalKek`, 89 with Vault, and with Azure
288, 416 or 544 for an RSA key of 2,048, 3,072 or 4,096 bits. With AWS it is
167 in the
[examples AWS publishes](https://docs.aws.amazon.com/encryption-sdk/latest/developer-guide/message-format-examples.html).
Google does not say, and it was not measured. The record's envelope has room for
1,024 bytes, more than any of these.

## Use

```rust,no_run
use crag_keys::{AwsKms, Chain, EntryKeys, Error, Http, Place};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

fn main() -> Result<(), Error> {
    let http = Arc::new(Http::new());
    let credentials = Arc::new(Chain::new(http.clone()));
    let arn = "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab";
    let kms = AwsKms::new(arn, credentials, http)?;
    // For a minute, an entry that was opened opens again without the KMS.
    let keys = EntryKeys::new(kms, Duration::from_secs(60));

    // Ids in hex, and the text of the sealer's `PublicKey`; here cut short.
    let place = Place { core: "77c1e0", entry: "9f2c41d7", sealer: "ed25519:4f1c", version: 1 };
    let sealed = keys.seal(&place, b"what the device pushed", SystemTime::now())?;
    // Store sealed.text and, in another table, sealed.wrapped_key.
    match keys.open(&place, &sealed, SystemTime::now()) {
        Ok(text) => println!("{} bytes", text.expose().len()),
        Err(Error::Refused { why, .. }) => println!("the customer stopped it: {why}"),
        Err(other) => return Err(other),
    }
    Ok(())
}
```

The others:

```rust,no_run
use crag_keys::{AzureKeyVault, Error, GoogleKms, Http, TransitKey, VaultTransit};
use std::sync::Arc;

fn others() -> Result<(), Error> {
    let env = |name: &str| std::env::var(name).ok();
    let http = Arc::new(Http::new());
    let name = "projects/acme/locations/europe-west1/keyRings/crag/cryptoKeys/notes";
    let _ = GoogleKms::new(name, http.clone(), env)?;
    let _ = AzureKeyVault::new("https://acme.vault.azure.net/keys/crag-notes", http, env)?;

    // A Vault inside a company has a certificate from the company's authority.
    // Where customers name the address, add `.public_only()`.
    let authority = std::fs::read("/etc/crag/vault-ca.pem").expect("it is there");
    let http = Http::trusting(&authority).map_err(|e| Error::Setup(e.to_string()))?;
    let key = TransitKey {
        address: "https://vault.acme.example:8200",
        namespace: Some("platform"), // None in Vault's community edition
        mount: "transit",
        name: "crag-notes",
    };
    // Read before each request, so a token that Vault Agent renews is found.
    let token = || std::fs::read_to_string("/run/vault/token").ok();
    let _ = VaultTransit::new(key, Arc::new(http), token)?;
    Ok(())
}
```

What an error means for the server:

| `Error` | Tell | Then |
| --- | --- | --- |
| `Refused` | the customer: their key says no, and why | Stop. The next entry gets the same answer. |
| `Unavailable` | the member: try again | Stop. The next entry would wait as long for the same answer. Nothing here tries again by itself. |
| `Setup` | the operator | Stop. This server has no credentials, or they or the key's name are wrong. |
| `Rejected`, `Crypto` | the operator | Go on. This entry was changed or is in the wrong place, and others can be fine. |

How long a call can take with `Http`:

- 30 seconds for the KMS.
- When the server's own credentials are asked for, on top: 5 seconds from the
  metadata service of Google Cloud or Azure, 15 from that of EC2, 30 from AWS STS.
  Threads that wait for them share one answer. A failure is an answer too, and
  stands for 5 seconds.
- Looking up a host's name, which nothing here can cut short.

So a call can take a minute, and more threads do not make it longer.

## What the customer sets up

**AWS.** A symmetric key, and in its key policy the server's role. The place is
the encryption context, so the policy can hold the server to the customer's own
core, by its id, and CloudTrail names the core and the entry of each request:

```json
{
  "Effect": "Allow",
  "Principal": {"AWS": "arn:aws:iam::444455556666:role/crag-serve"},
  "Action": ["kms:Encrypt", "kms:Decrypt"],
  "Resource": "*",
  "Condition": {"StringEquals": {"kms:EncryptionContext:crag:core": "77c1e0..."}}
}
```

A server for several customers should ask for that condition. Without it, one
customer who knows another's key ARN could have their own entries sealed with
that key.

**Google Cloud.** The role `roles/cloudkms.cryptoKeyEncrypterDecrypter` on the
key, for the server's service account.

**Azure.** An RSA key, and the role *Key Vault Crypto Service Encryption User*
for the server's identity.

**Vault.** A key of the default type, and a token with this policy:

```hcl
path "transit/encrypt/crag-notes" { capabilities = ["update"] }
path "transit/decrypt/crag-notes" { capabilities = ["update"] }
```

Not `create`: with that, Vault makes a new key when the old one was deleted.

To stop the server, take back what is above, disable the key or, with Vault,
revoke the token. Three times add up until nothing opens any more:

1. the provider's own delay. AWS says a few seconds and "in some cases" several
   minutes. Google says seconds for permissions, and for a disabled key version
   up to a minute and in rare cases several hours. Azure says several minutes
   for a role. For Vault it is the next request.
2. the time that `EntryKeys::new` was given, at most.
3. what is being answered at that moment.

If the key itself is deleted, every entry under it is gone for good.

## How `crag serve` uses it

`crates/crag/src/serve/company.rs` does what this section says, with these choices:

- It keeps no data key in memory: `EntryKeys::new(key, Duration::ZERO)`. So nothing
  opens any more with the first request that the customer's KMS refuses, and every
  time an entry goes out is in the customer's own log.
- It seals what follows the start of a payload part. The start, with the salt, is in
  `entry_keys` as it always was, and the wrapped key in a table of its own.
- `Place::version` is a key's number on the whole server, so no two customers have a
  key with the same number.
- A page without words, or with none under the key of now, goes out only after that
  key was tried.
- An owner can bring back the words of an entry that a member had dropped. They are
  sealed anew, with another data key: the one in the record stays destroyed.

One `EntryKeys` for each key a customer has set up, kept for as long as the
server runs. A customer without one has their entries stored as they come.

**Push.** After `Envelope::check`, for an envelope with a payload part:

1. `seal` the payload part, exactly as the device sent it. This is a request to
   the KMS: use `spawn_blocking`, and have no transaction open meanwhile.
2. In one transaction look up the entry's id in `destroyed`, and when it is not
   there, store `sealed.text` as `entries.payload`, `sealed.wrapped_key` in
   `entry_keys`, and the `version`. Store the payload part's hash now as well.
   It is what the server shows after the entry is destroyed, and it cannot be
   computed any more then.

- `Place::sealer` is the key that sealed the envelope, always as the text of a
  `PublicKey`: in another spelling the entry does not open. The server keeps a
  row for each entry and sealer, and each row has a data key.
- `Place::core` must never change, and never be another core's later. crag serve
  gives the name of a deleted core to whoever asks for it next, so use the
  core's id, as crag-principal, crag-mls and crag-audit do. The policy above then
  names that id.
- **Do not take back an entry that was destroyed, from any member.** Others
  have it too, and a device pushes what it has under its own seal. Leave its words
  out and say so in the answer. A push that was refused whole would come
  again for ever.

**Pull.** `open` each payload part and send what comes out. The device gets the
bytes it would get today and checks them as today. Each entry whose data key is
not in memory is a request. At 10 ms each, 5,000 of them take 50 seconds one
after the other: open a page of them on several threads, which can share the
`EntryKeys`. Azure allows 4,000 requests in 10 seconds for a vault, and AWS
10,000 or more each second for an account in a region. Stop all of them at the
first `Refused`, `Unavailable` or `Setup`.

**Give each customer's key a few threads and no more.** `spawn_blocking` has one
pool for the whole server. A KMS that takes connections and does not answer
holds a thread for 30 seconds each time, and the address of a Vault is the
customer's to choose. So give each `EntryKeys` a semaphore, of 8 for example,
and take a permit before `spawn_blocking`. Then it holds up that customer and
nobody else.

**Forget.** The keys cannot be destroyed inside a transaction, because SQLite
does not overwrite anything before it ends. So first decide, and then do it. A
table says what was decided on, for an entry and not for one sealer's copy:

```sql
CREATE TABLE destroyed (
    core TEXT NOT NULL, entry TEXT NOT NULL,
    finished INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (core, entry));
```

1. In one transaction, `BEGIN IMMEDIATE`, check the legal holds on the entry and
   put its id into `destroyed`. `Policy::holding` in crag-audit gives the holds.
   From then on nobody can push the entry.
2. With no transaction open, `destroy` for every row of the entry. It needs a
   `DekStore`, two functions over the table of keys, and the server's Ed25519
   key.
3. In one transaction set the payload to `NULL` as today, write the event and set
   `finished`.

```rust
use crag_crypto::ed25519::SigningKey;
use crag_keys::{DekStore, EntryKeys, Error, Place, Sanitised};
use std::time::SystemTime;

fn forget(
    keys: &EntryKeys,
    store: &mut dyn DekStore,
    place: &Place<'_>,
    member: &str,
    server: &SigningKey,
) -> Result<Sanitised, Error> {
    let record = keys.destroy(store, place, member, server, SystemTime::now())?;
    // Later, by whoever has the server's public key and the record's JSON:
    record.verify(&server.verifying_key())?;
    Ok(record)
}
```

`tests/store/mod.rs` has the tables and a `DekStore` in SQLite. `tests/sqlite.rs`
checks with them that a key's bytes are gone from the database's files, and that
nobody brings the entry back.

**When the server starts,** before it serves anything, run `PRAGMA
wal_checkpoint(TRUNCATE)`. If it had stopped in the middle, the record of a
destroyed key was there and the key's bytes were still in the write-ahead log.
Then go on with step 2 for each entry that is not `finished`.

**A timer** calls `drop_expired` every minute, so that a server nobody asks for
anything does not keep the last data keys.

**When the customer names another key,** give it the next `version`. For each
row, `open` with the old one and `seal` with the new one. Both keys have to work
until that is done. When a KMS rotates its key by itself there is nothing to do.

What stays outside the customer's key: the header part of an envelope, ids,
signatures and sizes. The header part is sealed with the epoch key and is not
for the server to read either.

## The record of a destroyed key

```json
{
  "core": "77c1e0...",
  "entry": "9f2c41d7...",
  "sealer": "ed25519:4f1c...",
  "version": 1,
  "provider": "aws-kms",
  "key_id": "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab",
  "wrapped_key_sha256": "de83518435479af840ab95cc25e3c43b7c3e4d30784b6067eeb5e5abeac63483",
  "at": 1797918536,
  "by": "emily",
  "signature": "tV1kCH--13ZPooeAMlderFDRVR3EE4NcsfB7adqPtza_l6k_ziT98r3IcieQTL7Ib_KWaxajAznnioKDSZUyBQ"
}
```

It is for one sealer's copy, so an entry that two members pushed gives two. It
says that the wrapped key is gone from the store, and that this process keeps no
unwrapped one and will not keep it again.

**This is destruction of a key: sanitisation. It is not, by itself, legal
erasure under the GDPR.** Do not tell a customer that it is.

- NIST calls it *cryptographic erase* and counts it as a way to sanitise storage
  ([SP 800-88 Rev. 2](https://nvlpubs.nist.gov/nistpubs/SpecialPublications/NIST.SP.800-88r2.pdf),
  section 3.2). All copies of the key have to go, and it "should not be trusted"
  on storage that was backed up, unless one knows well where the keys were kept
  outside of it.
- The sealed text still exists wherever nobody deleted it. The European Data
  Protection Board: "encrypted personal data is still personal data", and
  deleting its key makes it unintelligible "at least until the algorithm is
  broken"
  ([Guidelines 02/2025](https://www.edpb.europa.eu/system/files/2026-07/edpb_guidelines_202502_blockchain_v2_en.pdf),
  version 2.0, paragraph 51).

So to answer a request for erasure, delete the sealed text as well, wherever it
is, and ask the members' devices to. Leave the table of wrapped keys out of
backups that are kept for long. The record says what this server did to its own
store and memory. It cannot speak for a backup, a disk's freed blocks or a
device.

## Threat model

What it protects against:

- **A stolen database or backup.** The entries in it open only with the
  customer's KMS.
- **A customer who wants out.** See above for how soon.
- **An entry or a key moved elsewhere,** within a core or to another customer.
  Azure's RSA wrapping has no associated data, so a hash of the place is wrapped
  with the data key there.
- **A server's own token sent to a stranger.** A customer names the key, and the
  server signs in with its own identity. So the host is always the provider's:
  Azure's URL must be in one of Azure's six domains, AWS's host is made from a
  checked region, Google's is fixed. No part of a name can change the path.
  A Vault's address is the customer's to choose, and so is the token that goes
  there. A server that takes such addresses from strangers gives `VaultTransit`
  an `Http` that is `public_only()`. It connects to no address inside the
  server's own network.
- **A key used by mistake.** AWS is told which key to decrypt with, though it
  would find out by itself. Azure must name the version it used.
- **A changed record of destruction.** Every field is signed, with its length.
- **A secret in a log.** Errors carry the provider's code and message, never an
  answer that was not understood. Data keys cannot be printed.
- **A data key left in memory.** Kept keys are wiped when their time is over or
  the entry is destroyed. A pull that was under way at that moment still gives
  the entry out, and its key is wiped with it: for an hour at least, a key that
  was destroyed is not kept again.
- **A destroyed entry that comes back,** pushed by another member under their own
  seal. The store has to refuse it; see above.

What it does not:

- **A server that lies.** While the customer lets it, a server can keep every
  data key it gets, and sign a record of a destruction it did not do. The
  record holds the server to its word and proves no more.
- **What devices have already pulled.** Members keep it.
- **The KMS's keeper.** The provider sees every data key it wraps. Whoever runs
  the customer's KMS can open what the server stores, up to the epoch seal
  under it.
- **A KMS that is down.** Nothing opens until it is back.
- Copies in the buffers of ureq, rustls and the system are not wiped.

Not supported:

- The managed identity of Azure App Service and Container Apps, and AKS workload
  identity. There, give `AzureKeyVault::new` an `env` that gets a token and
  returns it as `AZURE_KEY_VAULT_TOKEN`: it is asked before each request.
- A Vault Agent that listens on plain HTTP. Every request goes over TLS, except
  those to the machine's own metadata service and to the credential agents of
  AWS.

## FIPS

`--features fips` seals, wraps, draws keys and signs in the AWS-LC module (see
crag-crypto's README) and uses AWS's `kms-fips` endpoints, which the regions in
China do not have. TLS is not covered: `Http` uses rustls over ring, as
crag-aws's README says, so a deployment that needs FIPS TLS brings its own
`Transport`. No other crate here has cryptography of its own.

Tested on Linux x86-64 (Debian 12), where every test passes.

## Tests

Each provider is tested for the exact request it sends, in the form of the
provider's documentation, for reading the documented answer, and for what each
documented error means. No test opens a connection. `tests/format.rs` holds an
entry, a wrapped key and a record made by the first version, which have to work
in every later one.

By hand, on 2026-12-22, when a place had no `sealer` yet:

- Vault 2.2.3, the real one, over TLS with its own authority: seal, open,
  another place, a changed key, a rotation, a raised `min_decryption_version`, a
  revoked token, a deleted key and an engine that was unmounted.
- moto, a stand-in for AWS KMS: seal, open, another place, a disabled key.
- Lowkey Vault 7.4.38, a stand-in for Azure Key Vault: the same and a rotation.
  It wants the key's version in the request to wrap, which Azure lets a caller
  leave out, so that was added on the way.

The services of AWS, Google and Azure themselves have not been tried yet.
