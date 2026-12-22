# crag-mls

Team keys for a crag core. The members' devices decide who can read a core;
the server that carries it cannot.

The members of a core form a group under MLS, the IETF's protocol for this
([RFC 9420](https://www.rfc-editor.org/rfc/rfc9420.html)), run by
[OpenMLS](https://github.com/openmls/openmls). Each change of members starts a
new **epoch** with a new 32-byte **core key**:

- Someone removed cannot work out the next key.
- Someone added gets the current key and, sealed under it, the key of every
  epoch before. A newcomer reads the whole history, and no note is ever
  encrypted again.

**All of it runs on the device.** The server stores opaque bytes and links
none of this crate.

## Use

`GroupKeys` is the interface, `OpenMls` the implementation. The front page of
the crate docs has the whole exchange between two members; this is the part a
sync loop repeats:

```rust
use crag_mls::{Change, Error, GroupKeys};

/// What the server has for one epoch, as `Commit` has it.
struct Stored { commit: Vec<u8>, history: Vec<u8> }

fn catch_up(
    keys: &dyn GroupKeys,
    core: &str,
    after: impl Fn(u64) -> Option<Stored>,
    allowed: &dyn Fn(&Change) -> bool,
) -> Result<(), Error> {
    while let Some(next) = after(keys.epoch(core)?) {
        keys.process(core, &next.commit, &next.history, allowed)?;
    }
    // Still here once the server has nothing newer: it never arrived.
    if let Some(commit) = keys.pending(core)? {
        println!("send the commit for epoch {} again", commit.epoch);
    }
    Ok(())
}
```

## Wiring it in

**A member** is one device, agent or service, with one signature key.
`MemberKey` takes the Ed25519 key the device already signs its entries with, or
a P-256 key; the caller stores it, not this crate. A person with three devices
is three members. `Member::name` is whatever the core's roster calls the
device.

**`crag serve`** keeps, for each core:

- *Commits*, by epoch: the three parts of a `Commit` together. It accepts one
  only for the epoch after the last, in the same transaction that checks. The
  same bytes sent twice are a success, because a device that lost the answer
  sends again. The welcome is for the member added, and only once the commit
  is in.
- *Key packages*, by member: it hands each out once and deletes it. Each
  device keeps a few there and adds more when they run low.
- *Who may do what*. MLS lets any member add and remove. Whether this one may
  is for the server to check before it takes a commit, and for each device to
  check in `approve`.
- *Entries* only under the current epoch's key, with the epoch next to them.
  A device that was offline during a removal encrypts under the old key, which
  the removed member still has: the server sends it back to catch up first.

**Sync** catches up on commits before it opens entries, as above. An
`OpenMls` can be opened by several processes at once.

**The record** seals an entry with `crag_crypto::aead::Key::new` over
`core_key(core, epoch(core)?)?`, with its own `Domain`. Read a key once and keep
it while there are entries to open: each call reads the file.

**`approve`** answers from the core's own signed record of members and roles,
never from what the message says. It must look at both `by` and `added`: does
this name have this key, and may that member do this? It runs while the
directory is locked, so it must not call a method that changes something.

When something goes wrong:

| | Do |
| --- | --- |
| `Pending` | Catch up, then send `pending()` again. `discard_pending` only if the server says it will never take it. |
| Another member's commit came first | Nothing was changed by yours. Look at the new members, and make the change again if it is still wanted. |
| `OutOfOrder` | Ask the server for the commit after `at`. |
| `Removed` | Keep the old keys to read with, or `forget` the core. |
| The directory is lost, or a commit cannot be applied | Someone removes the device and adds it again. It has the whole history back. |
| No member can apply a commit | Its author's program is broken or hostile. The server drops it and what follows, and the epoch is free again. Whoever did apply it is added again. |

## Threat model

What it protects against:

- **The server, or whoever takes it over.** It sees core names, epochs, sizes,
  times and the key packages: names and public keys. It cannot read a core
  key, add a member, change a message or pass one core's welcome off as
  another's. Commits are encrypted, so who removed whom is not in the open.
- **A member who was removed.** The next key comes from a secret that is
  encrypted to everyone but them.
- **A key package that is not the person's.** `add_member` takes the name and
  key the caller expects, and refuses any other.
- **A member who misbehaves.** A commit can add and remove members and renew
  its author's keys. One that does anything else, gives its author another
  name or key, or passes on false earlier keys is refused by every other
  member. Nobody can let themselves in from outside.
- **A crash.** A change is one file replaced whole.

What it does not:

- **What a member already has.** Someone removed keeps the keys and the notes
  they had. No protocol takes those back.
- **Forward secrecy.** Whoever takes over one member's device can read the
  core from its first day. That is the price of newcomers reading history.
- **A copied device.** Whoever copies a member's directory and signature key
  can do what that member can, until that member is removed.
- **A server that hides things.** It can keep a commit from someone, or show
  two halves of a team two histories, which then have different keys. It takes
  the transparency log to notice.
- **A member who blocks the core** with a commit nobody can apply, which a
  server cannot recognise (RFC 9420, section 16.12). See the table.
- **Another user with administrator rights**, or a program running as the same
  user. The files are for their owner only and are not encrypted.
- **A quantum computer.** Both cipher suites use elliptic curves.

## Cryptography and FIPS

OpenMLS has no cryptography of its own. It asks for it through a trait, and
this crate answers with `crag_crypto`, so ring does the work, or the AWS-LC
FIPS module with `--features fips`. The one exception: ring cannot do key
agreement with a stored key, so without `fips` that step is `x25519-dalek` and
RustCrypto's `p256`. The HPKE around it is some 150 lines in
`crag_crypto::mls`, checked against the vectors of RFC 9180. (OpenMLS's own
provider was not used: its HPKE is under the MPL, and it would have been a
second set of ciphers in the program.)

| `MemberKey` | Cipher suite | |
| --- | --- | --- |
| `Ed25519` | 0x0001, X25519, AES-128-GCM, SHA-256, Ed25519 | The default, which every MLS implementation has |
| `P256` | 0x0002, P-256, AES-128-GCM, SHA-256, P-256 | Only algorithms NIST approves |

A core has the suite of the member who made it, for life. The sealed history
uses AES-256-GCM.

For an organisation that needs FIPS: a P-256 core in a `fips` build does all of
its cryptography inside the module. One point is for their auditor. MLS says
which nonce goes with each message, and the module counts AES-GCM as an
approved service only when it draws the nonce itself. That comes from the
standard, so another MLS library has the same question. The sealed history is
not affected: there the module draws it.

## What it costs

Measured on 22 December 2026 with crag's release profile, against a program
that already uses `crag_crypto`. Names were 23 characters long.

| On the device | |
| --- | --- |
| Program, Windows x86-64 | 1,158 KB |
| Program, Linux x86-64 | 1,018 KB |
| Memory, at its highest | 1 MB more, for a core of 2 or of 100 |
| Threads | one, while a call runs |
| Making or applying a change, on a desktop PC | 1 to 4 ms |
| Removing one of 100 | 12 ms, or 40 ms with P-256 |
| Joining a core of 100 | 9 ms, or 12 ms with P-256 |
| Reading a core key | 0.1 to 0.2 ms |

OpenMLS is most of the program's share. It is compiled for size, by two lines
in the workspace's `Cargo.toml`.

| Bytes | Ed25519 | P-256 |
| --- | --- | --- |
| Per note | 0 | 0 |
| Key package, once per member and core | 297 | 412 |
| Commit that adds, at any size of core | 486 | 609 |
| Commit that removes, in a core of 100 | 8,685 | 12,338 |
| Welcome, once per member: 2 members | 744 | 935 |
| Welcome, for each further member | 192 | 267 |
| History, with each commit | 28 + 32 per earlier epoch | the same |
| State on disk, alone in a core | 1,537 | 1,643 |
| State on disk, for each further member | 196 | 269 |
| State on disk, for each epoch | 32 | 32 |

The server keeps a history with every commit, so they add up with the square of
the number of changes: 160 KB after 100, 16 MB after 1,000.

## On disk

The directory holds one file for each core and one for each key package not yet
used. Only the user it was made by can open it (mode 0700; on Windows, an
access list with that one entry). It must not be shared between machines or
restored from a backup. Two devices in one place in the group, or one that went
back in time, cannot follow it; add the device again instead.

A key package lasts a year. A device that is off when a member is added, and
stays off until that member's key package has run out, cannot apply the
addition any more and is added again.

OpenMLS lays out most of a core's file and may change that in a new version.
A test reads a file saved by the first version of this crate, and fails if
that happens.

## Tests

- Cores of three and four members in both cipher suites, with an in-process
  server: `tests/members.rs`.
- What a hostile member could send, and key packages that run out:
  `src/device.rs`.
- `tests/vectors/crypto-basics.json`: the MLS working group's vectors for the
  two suites, from the copy in OpenMLS 0.9.2 (MIT). The vectors for whole
  groups are run by OpenMLS itself.

All of them pass on Windows and Linux, and on Linux in a `fips` build.
