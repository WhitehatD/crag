# crag-tlog

A transparency log: a list that anyone can check was only ever added to. The
one who keeps it signs a *checkpoint*, which is the number of entries and one
hash that stands for all of them. From then on, removing, changing or moving an
entry leaves the keeper with a signed checkpoint that no longer fits.

A *witness* is somebody else, who signs each checkpoint too once it is shown
that it extends the last. The keeper then cannot show one history to some and
another to the rest, and there is a time on what it shows.

It uses the public C2SP formats, so programs that know nothing of crag can
read, copy and witness the log:

| Part | Specification |
| --- | --- |
| The tree and its proofs | RFC 6962 section 2.1, RFC 9162 section 2.1 |
| Signatures and keys | [signed-note v1.1.0](https://c2sp.org/signed-note@v1.1.0), Ed25519 only |
| What is signed | [tlog-checkpoint v1.1.0](https://c2sp.org/tlog-checkpoint@v1.1.0) |
| Files and URLs | [tlog-tiles v1.0.0](https://c2sp.org/tlog-tiles@v1.0.0) |
| What witnesses sign | [tlog-cosignature v1.1.0](https://c2sp.org/tlog-cosignature@v1.1.0), Ed25519 only |
| How they are asked | [tlog-witness v1.1.0](https://c2sp.org/tlog-witness@v1.1.0), without the optional `sign-subtree` |

## Two sides

A **device** checks checkpoints, cosignatures, proofs and bundles. That is the
crate as it comes.

A **server** keeps the log, or is a witness of others' logs. That is the feature
`log`, off unless asked for. The feature `server` adds the witness's HTTP
interface, an axum router. A program that runs on a device must ask for neither.

```rust
use crag_crypto::ed25519::SigningKey;
use crag_tlog::log::{Log, MemStore};
use crag_tlog::witness::{read_answer, Witness};
use crag_tlog::{note, verify_consistency, verify_inclusion, witness, Bundle, Policy, WitnessKey};
# let dir = std::env::temp_dir().join(format!("crag-tlog-readme-{}", std::process::id()));
# let time = 1_800_000_000;

// The server. The name is the log's identity, and its key is given out as text.
let signer = note::Signer::new("crag.sh/log/4f2a", SigningKey::generate()?)?;
let log_key = signer.verifier_key().to_string();
let log = Log::create(MemStore::default(), signer)?; // FsStore::new(dir) on disk

// A witness, elsewhere. `witness::router(it)` puts it on HTTP.
let signer = witness::Signer::new("witness.example", SigningKey::generate()?)?;
let witness_key = signer.verifier_key().to_string();
let it = Witness::create(&dir, signer, vec![log_key.parse()?])?;

// The server asks it for each checkpoint, from the size it cosigned last.
let key: WitnessKey = witness_key.parse()?;
let ask = |old, checkpoint: &str| -> Result<String, Box<dyn std::error::Error>> {
    let request = log.witness_request(old, checkpoint)?;
    // Here `POST <prefix>/add-checkpoint`, for a status and a body.
    let (status, body) = match it.add_checkpoint(request.as_bytes(), time) {
        Ok(line) => (200, line),
        Err(error) => (error.status(), String::new()),
    };
    // `witness::Error::Conflict(size)` says to ask again from that size.
    Ok(read_answer(checkpoint, &key, status, body.as_bytes())?)
};
let (_, head) = log.append(&[b"entry one"])?;
let earlier = ask(0, &head.note)?;
let (index, head) = log.append(&[b"entry two", b"entry three"])?;
let latest = ask(1, &head.note)?;

// The device. It has the keys from before, and the checkpoint it saw last.
let log_key = log_key.parse()?;
let policy = Policy::new(1, vec![witness_key.parse()?])?;
let seen = policy.check(earlier.as_bytes(), &log_key)?.checkpoint;
let now = policy.check(latest.as_bytes(), &log_key)?.checkpoint;

// The log still holds all it held then.
let proof = log.consistency_proof(seen.tree.size, now.tree.size)?;
verify_consistency(&proof, &seen.tree, &now.tree)?;

// This entry is in it.
let proof = log.inclusion_proof(index, now.tree.size)?;
verify_inclusion(&proof, index, b"entry two", &now.tree)?;

// The same in one file, for somebody offline who has the two keys.
let file = log.bundle(&latest, [index])?.to_string();
let shown = file.parse::<Bundle>()?.verify(&[b"entry two"], &log_key, &policy)?;
assert_eq!(shown.time(), Some(time)); // it was in the log by then
# std::fs::remove_dir_all(dir)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## The bundle

A text file, in UTF-8, that shows what was in a log to somebody who has the
log's key and the witnesses':

```text
crag.sh/tlog-bundle@v1
index 2
index 5
WL0UluFoSqySAcLmh+565PUclqiw2B7zWDYouT0800U=
/F9riP+FVPdbsvnm85wxsZNtRLaSdu33sSBalVuXYeM=
gxFfiUeVX6/cKifn9MCFS72Nonuxs+NAXbVxya+Nvho=
+3+GnOi3tR/fcZ/IwhpHNsmMwWCoJWBqgfeKf00iYdk=

log.example
7
WmH8K1T5z6cXdPJDIUPdQMbLKxGUf69lp9PaXLZRmcg=

— log.example iRusLe/gDlNj8TVs[...]
— w1.example shLj9QAAAAAAAAPo5myb[...]
— w2.example Cj5P8gAAAAAAAAPpNh8M[...]
```

1. The format and its version.
2. The number of each leaf it is about, counted from 0, in order and each once.
   There may be none: then it is about the checkpoint alone.
3. The proof: hashes in base64.
4. An empty line, and then the signed checkpoint to the end of the file.

Every line ends in a newline alone. Numbers are decimal, without leading zeros,
and base64 is the standard kind with padding, in its one spelling. The same
checkpoint and leaves always give the same bytes.

`Bundle::only` makes the file of one leaf from a file of many, for somebody who is
shown that one and told nothing of the rest.

The leaves are not in it. Whoever checks it makes them from the entries they
stand for, so the proof of one entry cannot pass for that of another.

To check the proof, compute the root of the tree of all the checkpoint's leaves.
A tree of one leaf has that leaf's hash. Any other parts in two after the
largest power of two of leaves that is smaller than the whole. A half with
leaves of the bundle in it is computed the same way, the left one first. A half
with none takes the next hash of the proof, after the other half is done. The
result must be the checkpoint's root, with no hash left over.

For one leaf that is the inclusion proof of RFC 9162. Such a file, with
`c2sp.org/tlog-proof@v1` as its first line, is a C2SP
[tlog-proof](https://c2sp.org/tlog-proof), which other programs check. For more
leaves, what their proofs would share is there once. A bundle of a whole log
needs no hash at all.

## As of a time

A log says no time. A witness says that at a time, by its clock, it knew of no
larger tree. So a checkpoint cosigned at or before T shows what the log held by
T, and `Policy::as_of` finds the last such one.

Under a policy of K witnesses, the time of a checkpoint is the K-th earliest of
its cosignatures: by then enough had signed. With K of 2 or more, one witness
whose clock is wrong can neither date a checkpoint nor hide it, as long as K
others cosigned it.

A log without a witness has no such time. `Log::dated` puts one on a checkpoint
that the log says itself, as a cosignature under its own name and key
(`VerifierKey::clock`). It is the keeper's word, signed: `Cosigned::said` gives it,
`Cosigned::time` does not, and a policy that names the log's own key as a witness
is refused. A device can hold the keeper to it: the times of a list that grows
never go back.

Two things it does not show. What was added after that cosignature and before T
is missing, and the times are there so the reader sees how long that was. And
the one who exports chooses the checkpoint: an earlier one is as genuine.

To keep the first short on a quiet log, have the last checkpoint cosigned
again from time to time: `witness_request` with `old` as its own size.

## Threat model

The keeper of the log is who it guards against, together with whoever breaks
into the keeper's server.

What a device can catch, with the keys it pinned and the last checkpoint it saw:

- **An entry removed, changed, moved or slipped in earlier.** No consistency
  proof fits. The two signed checkpoints are the evidence: keep both.
- **An entry said to be in the log that is not.** No inclusion proof fits.
- **A checkpoint of another log**, even one signed with the same key: the name
  is in the signed text and in the key's id.
- **One history for it and another for others**, with a policy of K of N
  witnesses. To get both histories cosigned, 2K - N of them must cheat. So K
  must be more than half of N: at 1 of 2, two honest witnesses can each have
  been shown another history.
- **A false date.** The time is part of what a witness signs. For a checkpoint
  to pass for older than it is, K of their clocks must be wrong.

What the server side does so that an honest keeper is never caught by accident:

- **It never signs two histories.** A new checkpoint replaces only the one it
  was made from, also between processes. A log is made by `create` and never by
  `open`, so a disk that is not mounted is an error and not an empty log.
- **It stops anywhere without harm.** Tiles are on disk before the checkpoint
  that needs them, and the checkpoint is there before anyone is given it. So are
  the names of the directories `FsStore` made for them. A `create` or `open`
  that failed or was stopped can be repeated.
- **It signs and proves nothing from damaged files.** Each append and proof is
  checked against the last signed checkpoint first.

A witness is held to the same. Its last checkpoint is on disk before the
cosignature leaves it, and is replaced only by one that extends it, also between
processes. It keeps on record every log it was ever started for, so one whose
stored checkpoint is gone is not taken for a new log. It cosigns nothing for a
log whose checkpoint is damaged or gone, nothing at all where the record is, and
nothing while its clock is behind its last cosignature.

What it does not do:

- **Outlast its witnesses.** Enough of them together with the keeper can show
  any history, at any time they like. Choose ones the keeper does not run.
- **Make the keeper log an entry.** A device that wrote one asks for its
  inclusion proof.
- **Forget.** A leaf stays for good, and whoever can read the log can read it.
- **Survive an old backup.** Storage put back to an earlier day signs a second
  history at the next append, and a witness's cosigns one. If the storage is
  lost, start a new log, or witness, under a new name and key.
- **Resist a quantum computer.** The specification has an ML-DSA-44 cosignature
  for that and prefers it. crag-crypto has no ML-DSA yet. The public witnesses
  take and give Ed25519 today.

A stolen log key lets the thief sign checkpoints, and the witnesses still
cosign one history only.

## How crag uses it

`crag serve` keeps one with `crates/crag/src/serve/public_log.rs`, and a device
checks it with `crates/crag/src/sync/public_log.rs`. What follows is what whoever
wires it in has to do, and what those two do.

**The leaves.** The caller gives their bytes. They must have one encoding, say
what kind of thing they are, and hold nothing that must stay private or be
erased later: for a record entry its id and little more. An id is safe because
the payload it commits to is blinded.

**`crag serve`.**

- Turn on `log` in the server's build alone.
- Keep one log for the server, `<host>/log/<start of its key>`, with the leaves of
  all its cores. A log that has to be started again has another key, and so another
  name. Its witnesses are told of it once. A log for each core would have to be told to them
  each time somebody makes a core. A leaf does not say whose it is. What everybody
  can see is how many entries the server takes in, and when. A log for each core
  would show that of one team, to whoever knows the core's id.
- Call `Log::create` the first time the server starts, and `Log::open` after that.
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
- Leaves that arrive together go in the order of their bytes and not of their
  cores, or the list would show which came from one place.
- To keep a log in the server's database, implement `TileStore`: a table of
  paths and bytes, and one transaction.

**Its witnesses.** For each one the server is given a URL and a key.

- After an append, and not while the push waits, send each witness
  `witness_request(old, &head.note)` as `POST <url>/add-checkpoint`, and give the
  status and body to `read_answer`. It returns the checkpoint with the line on
  it; pass that on to the next one's `read_answer`. `old` is the size that
  witness cosigned last, or 0 if that is not known.
- On `Conflict(size)` ask once more, from that size. If it is larger than the
  checkpoint, a newer one was cosigned meanwhile and this one is done with.
- On `Inconsistent` raise an alarm. The proof came from the log's own tiles, so
  this witness saw another history of it: storage was put back, or the key is
  in use elsewhere.
- Once enough have answered, store the cosigned checkpoint in a row of its own,
  with its size and its `Cosigned::time` under the policy the devices have. The
  line of a witness that answers later may be added to the row. That never makes
  its time later, but may make it earlier: store the time again.
- A witness the server cannot reach takes the body of its request away and brings
  back what it answered: `GET /v2/log/request?old=<its last size>` and
  `POST /v2/log/cosignature?size=<this size>` in crag. It needs no token, because
  its signature says who it is.
- While no witness is named, date each checkpoint with `Log::dated` and store it.
- Serve the last stored one as `checkpoint`, in place of what `Log::read` gives.
  Devices refuse one without a quorum.

**A witness.** Any that speaks tlog-witness will do. crag's own is
`witness::router(Witness::open(dir, signer, logs)?)`, in a process and on a
machine that the log's keeper does not run. Its key and URL go on a line of the
file `CRAG_SERVE_WITNESSES` names, and `<data>/list.pub` is the key it is told.
`Witness::create` makes its
directory, once. It must be told the key of each log, and may be told of more at
any start. It asks nobody who they are, so limit requests as for any public
address.

**Sync.** The invitation to a core carries the log's key and the policy: the
witnesses' keys and how many it takes. A device keeps them with the last
checkpoint. At each sync it checks the new one with `Policy::check`, then the
consistency proof from the size it knew, and only then replaces it. If that
fails it keeps both, and says so. In the same answer it gets a bundle for each
state of the log that was the first to have some of its entries, with the proof that
the newest one extends that state. Without that proof the keeper could date an entry
by a log that nobody else is shown. It keeps the bundles, so everything below works
without a network.

**`crag core verify`.** Make the leaf of each entry and call `Bundle::verify` on what
is kept, with the device's own copy of the log's key and policy.

**`crag core prove`.** One entry with the bundle of its leaf alone, the log's key and
the witnesses', inside a page of plain words that are made from nothing else.
Whoever checks it has to compare those keys with what they know from elsewhere: the
one who made the page chose them.

`tests/check_page.py` checks such a page without crag, in some hundred lines of Python
that were written from the formats alone. The tests compare the two.

**`crag core export --at T`.** The entries whose bundle has a time not after T, and
beside them those bundles. This shows what was there by T, and not that nothing
else was.

## What it costs

On a device, measured on Windows x86-64 with crag's release profile:

| | |
| --- | --- |
| Program | 48 KB, on top of crag-crypto: 27 for checkpoints and proofs, 9 for witnesses, 10 for bundles, 2 for `as_of` |
| Memory | what is being checked, and nothing between checks. A bundle takes 40 bytes for each leaf besides its own text |
| To keep, for each log | its key and last checkpoint, 260 bytes, and 200 for each witness |
| To receive, for each checkpoint | about 190 bytes, 130 for each witness, and 32 for each hash of the consistency proof |
| To receive, for each entry proved | 32 bytes for each hash: 17 in a log of 100,000 entries, 20 in one of a million |
| To check a checkpoint with 3 witnesses | 0.3 ms |

A bundle, from a log of 100,000 entries and with 3 witnesses:

| Leaves | Size | To check |
| --- | --- | --- |
| 1 | 1.4 KB | 0.2 ms |
| 1,000 in a row | 13 bytes for each | 0.6 ms |
| 1,000 far apart | 307 bytes for each | 2 ms |
| all of them | 12 bytes for each | 45 ms |

On a server, `FsStore` on an NVMe disk under Windows, 96-byte leaves:

| | |
| --- | --- |
| Disk | 34 bytes for each leaf besides its own |
| One append of 100,000 leaves | 0.65 s |
| One append of one leaf | 5 ms, nearly all of it waiting for the disk |
| One proof, in a log of 100,000 | 0.4 to 0.5 ms |
| To a witness and back | under 1 KB, and 130 bytes |
| At the witness | 2 ms a request, one small file for each log, and one with all their names |

A partial tile is one file, replaced as it grows, so a small log is four small
files. Memory is a few tiles for each call, and the leaves of the append.

It depends on crag-crypto and `thiserror`, and with `server` on the workspace's
axum and tokio. The published crates `tlog_tiles` and `signed_note` were not
used: they bring `sha2` and `ed25519-dalek`, which would keep these signatures
out of the FIPS module.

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
| The witness | the requests and answers [torchwood](https://github.com/FiloSottile/torchwood) tests its own with, at `7ab3d248`, in `litewitness.hurl` (BSD 3-Clause), and a cosignature it made |
| Cosignatures and the policy | a checkpoint of a public log, `keyserver.geomys.org`, that two public witnesses cosigned, in `geomys_keyserver.txt` |
| The bundle | `bundle.txt`, which fixes the format |

Two of the 196 cases are answered differently, and one of torchwood's: the tests
say why. The rest of the tests stop an append at each of its steps, damage each
file, run several writers and readers on one directory at once, send a witness
every kind of step back and aside, take away what it stored, and change every
byte of a bundle.

By hand, with torchwood:

- a log of 100,300 leaves that `FsStore` wrote was read over HTTP and checked
  whole (v0.11.0);
- its witness cosigned the checkpoints of a log kept here, asked over HTTP;
- the witness here answered a log kept with it, and it checked the cosignatures;
- it checked a bundle of one leaf as a tlog-proof with a cosignature.
