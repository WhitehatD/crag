# crag-tlog

A transparency log: a list that anyone can check was only ever added to. The
one who keeps it signs a *checkpoint*, which is the number of entries and one
hash that stands for all of them. From then on, removing, changing or moving an
entry leaves the keeper with a signed checkpoint that no longer fits.

It uses the public C2SP formats, so programs that know nothing of crag can
read, copy and witness the log:

| Part | Specification |
| --- | --- |
| The tree and its proofs | RFC 6962 section 2.1, RFC 9162 section 2.1 |
| Signatures and keys | [signed-note v1.1.0](https://c2sp.org/signed-note@v1.1.0), Ed25519 only |
| What is signed | [tlog-checkpoint v1.1.0](https://c2sp.org/tlog-checkpoint@v1.1.0) |
| Files and URLs | [tlog-tiles v1.0.0](https://c2sp.org/tlog-tiles@v1.0.0) |

## Two sides

A **device** checks checkpoints and proofs. That is the crate as it comes.

A **server** keeps the log. That is the feature `log`, off unless asked for. A
program that runs on a device must not ask for it.

```rust
use crag_crypto::ed25519::SigningKey;
use crag_tlog::log::{Log, MemStore};
use crag_tlog::note::Signer;
use crag_tlog::{verify_consistency, verify_inclusion, Checkpoint};

// The server. The name is the log's identity, and its key is given out as text.
let signer = Signer::new("crag.sh/log/4f2a", SigningKey::generate()?)?;
let vkey = signer.verifier_key().to_string();
let log = Log::create(MemStore::default(), signer)?; // FsStore::new(dir) on disk
let (_, earlier) = log.append(&[b"entry one"])?;
let (index, latest) = log.append(&[b"entry two", b"entry three"])?;

// The device. It has the key from before, and the checkpoint it saw last.
let key = vkey.parse()?;
let seen = Checkpoint::open(earlier.note.as_bytes(), &key)?;
let now = Checkpoint::open(latest.note.as_bytes(), &key)?;

// The log still holds all it held then.
let proof = log.consistency_proof(seen.tree.size, now.tree.size)?;
verify_consistency(&proof, &seen.tree, &now.tree)?;

// This entry is in it.
let proof = log.inclusion_proof(index, now.tree.size)?;
verify_inclusion(&proof, index, b"entry two", &now.tree)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Threat model

The keeper of the log is who it guards against, together with whoever breaks
into the keeper's server.

What a device can catch, with the key it pinned and the last checkpoint it saw:

- **An entry removed, changed, moved or slipped in earlier.** No consistency
  proof fits. The two signed checkpoints are the evidence: keep both.
- **An entry said to be in the log that is not.** No inclusion proof fits.
- **A checkpoint of another log**, even one signed with the same key: the name
  is in the signed text and in the key's id.

What the server side does so that an honest keeper is never caught by accident:

- **It never signs two histories.** A new checkpoint replaces only the one it
  was made from, also between processes. A log is made by `create` and never by
  `open`, so a disk that is not mounted is an error and not an empty log.
- **It stops anywhere without harm.** Tiles are on disk before the checkpoint
  that needs them, and the checkpoint is there before anyone is given it.
- **It signs and proves nothing from damaged files.** Each append and proof is
  checked against the last signed checkpoint first.

What it does not do:

- **Show that everyone sees the same log.** A keeper can sign one history for
  one device and another for the rest. Catching that takes devices that compare
  checkpoints, or witnesses that co-sign them (tlog-witness).
- **Make the keeper log an entry.** A device that wrote one asks for its
  inclusion proof.
- **Say when.** These checkpoints have no time in them. A witness's signature
  does.
- **Forget.** A leaf stays for good, and whoever can read the log can read it.
- **Survive a stolen key**, or an old backup. Storage put back to an earlier
  day signs a second history at the next append. If the storage is lost, start
  a new log under a new name.

## Wiring it into crag

**The leaves.** The caller gives their bytes. They must have one encoding, say
what kind of thing they are, and hold nothing that must stay private or be
erased later: for a record entry its id and little more. An id is safe because
the payload it commits to is blinded.

**`crag serve`.**

- Turn on `log` in the server's build alone.
- Give each core a log of its own, `<host>/log/<core id>`. In one log for all,
  each team could read how many entries the others write, and when. One signing
  key will do for all of them.
- Call `Log::create` when the core is made and `Log::open` at every start.
- After the entries of a push are stored, call `append` once with all their
  leaves and store the index of each. It writes files and waits for the disk:
  use `spawn_blocking`.
- If the server stops between the two, the log is ahead of the database. At
  start, read `leaves` from the first index the database does not know, record
  those, then append the entries that still have none. Do the same after an
  append that failed with `Error::Store`.
- Serve `Log::read(path)` under a prefix, for who may read the core. `None` is a
  404. It takes any path as it comes.

  | Path | `Content-Type` | Cache |
  | --- | --- | --- |
  | `checkpoint` | `text/plain; charset=utf-8` | a few seconds at most |
  | `tile/...` | `application/octet-stream` | for good |

  Do not serve `FsStore`'s directory itself. It has only the tiles of the
  current checkpoint; `read` cuts those of earlier ones from them.
- To keep a log in the server's database, implement `TileStore`: a table of
  paths and bytes, and one transaction.

**Sync.** The invitation to a core carries the log's key. A device keeps it with
the last checkpoint. At each sync it opens the new one, checks the consistency
proof from the size it knew, and only then replaces it. If that fails it keeps
both, and says so.

**The record.** An entry's index and inclusion proof, with a checkpoint of at
least that size, show offline that it was logged.

## What it costs

On a device, measured on Windows x86-64 with crag's release profile:

| | |
| --- | --- |
| Program | 28 KB, on top of crag-crypto |
| Memory | what is being checked, and nothing between checks |
| To keep, for each log | its key and last checkpoint: about 300 bytes |
| To receive, for each checkpoint | about 180 bytes, and 32 for each hash of the consistency proof |
| To receive, for each entry proved | 32 bytes for each hash: 17 in a log of 100,000 entries, 20 in one of a million |

On a server, `FsStore` on an NVMe disk under Windows, 96-byte leaves:

| | |
| --- | --- |
| Disk | 34 bytes for each leaf besides its own |
| One append of 100,000 leaves | 0.65 s |
| One append of one leaf | 5 ms, nearly all of it waiting for the disk |
| One proof, in a log of 100,000 | 0.4 to 0.5 ms |

A partial tile is one file, replaced as it grows, so a small log is four small
files. Memory is a few tiles for each call, and the leaves of the append.

It depends on crag-crypto and `thiserror`. The published crates `tlog_tiles`
and `signed_note` were not used: they bring `sha2` and `ed25519-dalek`, which
would keep these signatures out of the FIPS module.

## FIPS

`--features fips` is crag-crypto's switch: every hash and signature here is then
made in the AWS-LC FIPS module. No other crate here does cryptography. The tests
pass with it on Linux x86-64; crag-crypto's README says where it builds.

## Tests

| What | Against |
| --- | --- |
| Checks of proofs | the 196 inclusion and consistency cases of [transparency-dev/merkle](https://github.com/transparency-dev/merkle) at `6287513c`, in `tests/vectors/ct_merkle.json` (Apache License 2.0) |
| Trees, proofs and tiles, to 70,000 leaves | Go's `golang.org/x/mod/sumdb/tlog` v0.44.0, in `go_sumdb.json`, which `gen.go` writes |
| Notes, keys and checkpoints | the examples in the specifications, and the cases of Go's `sumdb/note` tests |

Two of the 196 cases are answered differently, and the test says why. The rest
of the tests stop an append at each of its steps, damage each file, and run
several writers and readers on one directory at once.

By hand, a log of 100,300 leaves that `FsStore` wrote was read over HTTP and
checked whole by an independent client,
[torchwood](https://github.com/FiloSottile/torchwood) v0.11.0.
