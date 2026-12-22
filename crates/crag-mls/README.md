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
- `Op::Renew` starts an epoch for the same members: somebody who is not one of
  them was given the key by other means, and must not have the next.

It has two sides:

| Side | What | How to get it |
| --- | --- | --- |
| Device | `OpenMls`, the keys; `Client`, which keeps them up to date with the server | the crate as it is |
| Server | `server`: the log of commits, the welcomes and the key packages, in SQLite | `features = ["server"]` |

The server's side uses no cryptography and nothing of OpenMLS: a release build
of a program with that side alone has no OpenMLS in it. A program for a device
leaves the feature off.

## Use

A device makes one call to keep up with a core, and one to change its members:

```rust
use crag_mls::{AuthenticationService, Client, DeliveryService, Error, Member, Op, OpenMls};

fn add_a_laptop(
    keys: &OpenMls,
    server: &impl DeliveryService,
    team: &impl AuthenticationService,
    core: &str,
    laptop: Member,
) -> Result<(), Error> {
    let client = Client { keys, server, team };
    for change in client.sync(core)? {
        println!("{} changed the team", change.by.name);
    }
    client.change(core, &Op::Add(laptop))?;
    Ok(())
}
```

`sync` leaves key packages with the server when new ones are due, joins the core
if someone added this device, applies the commits it has not seen in their
order, and finishes a change of its own that a crash or a lost connection left
undone. `change` does that and then adds or removes someone. If another
member's commit gets there first, it applies that one and makes its own again
on top, unless someone changed the same member the other way in the meantime,
the author's right to it has ended, or the device does not want it any more
(`wants`). A change that has to be made again is saved until it is made, or until
a call has said why it will not be.

Several processes of a device, a daemon and a hook say, can do all this at once
on one directory. What one of them applies counts for the others: they ask the
server what it was before they make a change again.

## Wiring it in

You write two things: `DeliveryService`, four requests to the server, and
`AuthenticationService`, what you know about the team. The front page of the
crate docs has both in use.

**A member** is one device, agent or service, with one signature key.
`OpenMls::open` takes the key the device already signs its entries with, or one
in hardware: any `KeyStore` of crag-crypto with an Ed25519 or a P-256 key. The
caller stores it, not this crate. A person with three devices is three members.
`Member::name` is whatever the core's roster calls the device.

**A core** is named by its id in every call, here as in crag-principal,
crag-keys and crag-audit, and never by its name. In the record that is the id of
its first entry, in hex. A name is free again when its core is deleted, and what
the old one left here would be taken for the new one's.

A core whose keys have to be made again gets a new group: call it by the core's
id, a `#` and something that was not there before. MLS binds the welcome to that
name, so nothing of one group is taken for the other's. Key packages are filed
under what is before the `#`. The members are the same, and what they left to be
added with is good for the new group too: whoever makes it adds them at once.

**`crag serve`** calls `server::create_tables` on the database it has, and
answers each request with the method of the same name:

| Request | `Session` | Answer |
| --- | --- | --- |
| Make a core | `start`, in the transaction that makes the core | |
| `fetch` | `fetch` | `News` |
| `publish` | `publish` | |
| `key_package` | `key_package` | a key package, or nothing |
| `post` | `post` | `Posted` |

What goes over the wire is for serde. In JSON, bytes are URL-safe base64 and a
key is the text of a `PublicKey`. Every request
names the core and gives the device's `Member`:

```rust
use crag_mls::server::{Error, Session};
use crag_mls::{AuthenticationService, Member, News};
use rusqlite::{Connection, TransactionBehavior::Immediate};

fn fetch<A: AuthenticationService>(
    db: &mut Connection,
    team: &A,
    core: &str,
    caller: &A::Principal,
    member: &Member,
    at: Option<u64>,
) -> Result<News, Error> {
    let session = Session::open(team, core, caller, member)?;
    let tx = db.transaction_with_behavior(Immediate)?;
    let news = session.fetch(&tx, at)?;
    tx.commit()?;
    Ok(news)
}
```

- `caller` is whom the request's token is for. `Session::open` refuses it unless
  the `Member` is that principal's.
- You commit the transaction, so put into it what belongs with the change: the
  audit log's line, and for a removal the end of that device's rights.
- `Error::Refused` is a 403 and `Error::Invalid` a 400. `Posted` is always a
  200: a device has to tell "too late" and "refused" from "did not arrive".
- Take an entry only if it is sealed under `server::epoch(db, core)`, with the
  epoch next to it. A device that was offline during a removal seals under the
  old key, which the removed member still has: send the entry back, and the
  device catches up first.
- Limit the rate of requests, and of `key_package` above all (RFC 9420, section
  16.8). `server::delete_core` goes with a core that is deleted, and
  `server::delete_group` with a group that another takes the place of.
- `server::waiting` says who left key packages and is not a member yet,
  `server::forget` drops those of somebody who has no business there any more, and
  `server::size` is what the log takes of a quota.

**`AuthenticationService`** is asked on both sides whose a key is
(`validate`) and what they may do (`may`). `Principal` is yours to choose. Take
what stays the same from one login to the next. In a chain of `crag-principal`
that is the issuer, kind and subject of a vouched link, not the whole chain,
whose evidence is new each time. A device is asked two more things: how far the
core is known to have come (`reached`), and whether a change it is about to make is
still to be made (`wants`). A server can answer 0 to the first and leaves out the
second.

- *On the server.* An enrolled device's key is its own identity: the subject of
  its `device` link is that key, and `PrincipalChain::enrolled_key` gives it. So
  `validate` looks the key up among the core's enrolled devices, and the key is
  the principal. crag-audit's `tests/together.rs` has it written out. A workload that a platform
  vouches for has no key in its token. Write down which key is its own the first
  time it signs in and proves that it has one, and never change that row. `may`
  is the core's policy for `admin`.
- *On a device.* Answer from the record of members and roles that the core's
  owner signed, never from what the server says now. All devices have to agree
  on each change, however late one of them hears of it: a key that was
  someone's stays theirs, and a role holds from an epoch to an epoch. **The role
  of someone who was removed ends with the epoch that removed them.** Fetch the
  sealed entries before calling `sync`. What you need to judge the commit that
  starts an epoch is sealed under an earlier one, whose key `core_key` has by
  then. Someone who is joining has no key yet, so for them it has to be
  something signed and not sealed, or the invitation.
- *`reached`, on a device,* is the latest epoch in that record. **An invitation
  must carry the epoch the core was in when it was made**, and that is the
  answer for a device that has nothing else yet. Without it a removed member and
  the server can together let the device in at an epoch from before the removal.
  See the threat model.

It runs while the device's directory is locked, so it must not call a method of
`GroupKeys` that changes something.

**Making a core**: `create` on the device first, and then `start` on the server, or
`start_with` the `fingerprint` of its first key, so that of two copies of one device
only one can.
If an answer is lost, do both again: `AlreadyAMember` from `create` says that it
was done. To make a core's keys again, make a group with another name (above) and
call `server::delete_group` for the old one. Or `set_aside` the old keys on each
device and call `server::delete_core` first. Either way its epochs begin at 0
again, and `reached` must follow. crag does the first: it numbers a core's keys
through all of its groups and has the number of the group's first key in the name.

**Sync** calls `Client::sync` before it seals or opens entries. If the answer to
another request has the core's epoch in it and that is `epoch(core)`, there is
nothing to ask for.

**The record** seals an entry with `crag_crypto::aead::Key::new` over the key
from `Client::sealing_key`, with its own `Domain` and the epoch next to it. That
gives no key in an epoch the core is known to be past, which matters for a
device that was offline or whose first `sync` failed. It opens an entry with
`core_key(core, epoch)`. If that does not open it and the device ever set the
core aside, it tries `old_keys(core, epoch)`. Read a key once and keep it while
there are entries to open: each call reads the file.

When something goes wrong:

| Error | What it means, and what to do |
| --- | --- |
| `NotAMember`, from `epoch` after a `sync` | Nobody has added this device yet. |
| `Removed` | The device keeps the keys it had, to read with. `forget` deletes them, for someone who must not have them any more. |
| `NoKeyPackage` | The device to add has not called `sync` for this core yet. |
| `Overtaken` | Someone added or removed the same member after this change was asked for. Or the device cannot know, because it was removed and added again since, or the server does not say what was done. Look, and ask again if it is still wanted. |
| `Server` | The change may be made or not. The next `sync` finds out, and finishes it if its commit was ever saved and the server has not refused it. If it is still not made after that, ask again. From `sync` it can also be that the server does not take the device's key packages: everything else is done then. |
| `Storage` | The text says what failed, and on which file. The change may be made or not, as after `Server`: it can be in the server's log already, and the next `sync` finds out. |
| `Refused`, `Credential` | A change the team does not allow. If it is in the server's log already, no device goes past it, its author's neither: see the last row. |
| `LeftBehind` | The device's directory was lost, or the server keeps something back. Someone whose device is in step removes this one and adds it again. It has the whole history back. |
| `OutOfStep` | The server's history ends before this device's or before `reached`, or is another one: its database was lost or put back from a backup, or it means to deceive. **Delete nothing: this may be true on every device, and then theirs are the only keys left.** Ask whether another device is in step. If one is, `set_aside` the core on this device, and have it removed and added again from there. If none is, `set_aside` it on all of them and make the core again. Either way each device still reads what it could, with `old_keys`, and the owner's record has to say where the core is now, or `reached` is still past it. |
| `Invalid` or `History`, from `sync` | This device cannot apply a commit. If the others can, someone removes it and adds it again. |
| No device can apply a commit | Its author's program is broken or hostile, and the server cannot see that. The core's owner has it dropped with `server::rewind`, and the author's rights end in the same transaction. Whoever did apply it gets `OutOfStep`. If the owner's record spoke of a dropped epoch already, it has to say where the core is now. |

## Threat model

What it protects against:

- **The server, or whoever takes it over.** It sees core names, the members'
  names and public keys, who adds and removes whom, epochs, sizes and times. It
  cannot read a core key, add a member, change a message, pass one core's
  welcome off as another's or say that a change did something else than it did.
- **A member who was removed.** The next key comes from a secret that is
  encrypted to everyone but them. The server takes no commit of theirs, gives
  them none after the one that removed them and no sign that there are any, and
  gives them no key packages.
- **A member who was removed and has the server's help.** They kept a copy of
  their directory, and the server goes back to what it had then. A device that
  was in the core past that point sees that its epoch is gone. One that is
  joining has seen nothing, and the two could let it in at an epoch whose key
  the removed member has. It refuses, because the server is not at the epoch in
  its invitation, and it does not take what the removed member did later,
  because their role had ended. Both answers are yours to give: see `reached`
  and `may`. What is left is the time between the invitation and the first
  `sync`. Someone removed in it can do this until the device has the owner's
  record, so an invitation should not hold for long.
- **Someone who says they are another's device.** The server asks the
  authentication service whose the key is before it does anything.
- **A key package that is not the person's.** `add_member` takes the name and
  key the caller expects, and refuses any other.
- **A member who misbehaves.** A commit adds one member or removes one, and
  says so to the server. One that does something else, that its author has no
  right to, that gives its author another name or key, or that passes on false
  earlier keys is refused by every other member. The one it adds checks that it
  says so, and the author's right to do it. Nobody can let themselves in from
  outside.
- **Two changes at once.** The server takes one commit for each epoch, and what
  belongs to the other, its welcome too, is never handed out.
- **A crash, or an answer that is lost.** A change is one file replaced whole
  on the device and one transaction on the server, and sending it twice does
  nothing.
- **A server that forgot.** If its database comes from a backup, the devices
  that had seen more are told, and do not go on with keys that nobody else has.
  Nothing they are told to do deletes a key.
- **A server or a member that uses up key packages.** A device makes a new set
  once an hour at the most and keeps eight for a core. A server that says it has
  none is given the same set again. If it does not take them, the device still
  applies what it is given.
- **Another user of the machine.** The directory is refused if it belongs to
  someone else or if others can open it, each time and not only when it is made.

What it does not:

- **What a member already has.** Someone removed keeps the keys and the notes
  they had. No protocol takes those back.
- **Forward secrecy.** Whoever takes over one member's device can read the
  core from its first day. That is the price of newcomers reading history.
- **A copied device.** Whoever copies a member's directory and signature key
  can do what that member can, until that member is removed. After that the
  device comes back with a new signature key, as a new member. With the old one
  its next welcome might be for a key package that the copy has too.
- **A server that hides things.** It can keep a commit from someone until the
  owner's record speaks of its epoch, or show two halves of a team two
  histories, which then have different keys. It takes the transparency log to
  notice.
- **A server that lost commits which every device had applied.** The devices are
  told, but none of them is where the server is, so none can go on. The core has
  to be made again. The devices that had the keys still have them and read the
  entries as before; for those who join later, one of them seals the entries
  again. Back up the `mls_` tables with every commit, not once a day.
- **A member who blocks the core** with a commit nobody can apply, which a
  server cannot recognise (RFC 9420, section 16.12). See the table.
- **A member who uses up another's key packages.** They can then be added with
  the last resort alone until their device leaves new ones, which it does at its
  next `sync` if it left the last an hour ago or more. RFC 9750 (section 5.1)
  advises to renew a member's keys after a last resort was used, and to delete
  the last resort's secret half when a new one takes its place. This crate does
  neither: whoever has the old ones has the device's directory, and with it the
  core's whole history. The secret half stays because a welcome made with it may
  still be waiting.
- **Another user with administrator rights**, or a program running as the same
  user. The files are for their owner only and are not encrypted. The same goes
  for anyone who can rename things where the directory is: they can put one of
  theirs in its place while a program runs. Keep it in the user's profile.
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

| The member's key | Cipher suite | |
| --- | --- | --- |
| Ed25519 | 0x0001, X25519, AES-128-GCM, SHA-256, Ed25519 | The default, which every MLS implementation has |
| P-256 | 0x0002, P-256, AES-128-GCM, SHA-256, P-256 | Only algorithms NIST approves |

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
that already uses `crag_crypto`, and for the server SQLite and JSON too. Names
were 23 characters long. Times are on a desktop PC with the server in the same
process, so without the network.

| On the device | |
| --- | --- |
| Program, Windows x86-64 | 1,250 KB |
| Program, Linux x86-64 | 1,102 KB |
| Memory, at its highest | 1 MB more, for a core of 2 or of 100 |
| Threads | one, while a call runs |
| A `sync` with nothing new | one request, 155 bytes back, 0.3 to 1.5 ms |
| Reading a core key | 0.1 to 0.2 ms |
| In a core of 100: adding a member | 7 to 18 ms |
| Removing one | 14 to 50 ms, or 38 to 53 ms with P-256 |
| Joining | 7 to 30 ms |
| Applying another's change | 2 to 9 ms |

OpenMLS is most of the program's share. It is compiled for size, by two lines
in the workspace's `Cargo.toml`.

| On the server | |
| --- | --- |
| Program, beside SQLite | 123 KB on Windows, 115 KB on Linux; nothing of OpenMLS |
| A `fetch` with nothing new | 0.05 to 0.2 ms |
| Taking a commit | about 1 ms, most of it the disk |

| Bytes | Ed25519 | P-256 |
| --- | --- | --- |
| Per note | 0 | 0 |
| Key package | 297 | 412 |
| Key packages a device leaves for a core, as JSON | 1,277 | 1,739 |
| Commit that adds, at any size of core | 486 | 609 |
| Commit that removes, in a core of 100 | 8,685 | 12,338 |
| Welcome, once per member: 2 members | 744 | 935 |
| Welcome, for each further member | 192 | 267 |
| History, with each commit | 28 + 32 per earlier epoch | the same |
| State on disk, alone in a core | 1,537 | 1,643 |
| State on disk, for each further member | 196 | 269 |
| State on disk, for each epoch | 32 | 32 |
| Key packages on disk, for each set of the last year | 1,247 | 1,584 |

A commit's name, key and fingerprint add about 90 bytes to it, or 125, and JSON
a third to all of it. An author gets their own commit back like everyone else. A
device leaves a new set of key packages every three months, or when the one-time
ones are used up and an hour old. Where nobody uses them up that comes to five
sets on disk for a core, or 6.2 KB with Ed25519. There are never more than
eight. While a change of the device's own waits for the server, its commit is on
disk too, and the key package of whoever it adds.

The server keeps a history with every commit, so they add up with the square of
the number of changes: 160 KB after 100, 16 MB after 1,000. An answer to `fetch`
ends after 100 commits, or with the one that takes it over a megabyte.

## On disk

The directory holds one file for each core, one for each set of key packages,
and one for each time a core was set aside. A set goes after a year, or when
there are eight newer ones for the same core, and what a one-time package needs
goes out of it as soon as that is used. `forget` deletes a core's file and those
set aside.

Only the user it was made by can open the directory (mode 0700; on Windows, an
access list with that one entry). `open` checks this each time, and that the
directory is that user's. If not, it is an error that says so: a directory
someone else made is theirs to open again later, whatever it says now. On
Windows, one that a program with administrator rights made belongs to all
administrators, and is accepted. A file system without such rights, FAT or a
Windows drive in WSL, will not do.

On Windows another program, a virus scanner or an indexer, can have hold of a
file for a moment; a call waits up to a second for it.

The directory must not be shared between machines or restored from a backup. Two
devices in one place in the group, or one that went back in time, cannot follow
it; add the device again instead.

A key package lasts a year. A device that is off when a member is added, and
stays off until that member's key package has run out, cannot apply the
addition any more and is added again. So is one that was added itself, and does
not come to join until its own has run out.

OpenMLS lays out most of a core's file and may change that in a new version.
A test reads a file saved by the first version of this crate, and fails if
that happens.

## Tests

- Devices and the server together, with JSON between them and a database on
  disk: `tests/delivery.rs`. Two commits at once, four members and three
  processes of one device all at once, a member removed while a process that is
  adding them waits for the server, commits that arrive backwards, twice or not
  at all, lost requests and answers, one after the other too, key packages that
  are used up, months old or never taken, a right that ends while a change
  waits, a removed member who goes on sending or lets someone in with the
  server's help, a server that lost its last commits or an epoch every device
  was in, or that lies about what a commit does.
- The keys alone, in both cipher suites: `tests/members.rs`.
- What a hostile member could send, and key packages that run out or that
  someone uses up: `src/device.rs`.
- A directory that another user made or can open: `src/disk.rs`.
- `tests/vectors/crypto-basics.json`: the MLS working group's vectors for the
  two suites, from the copy in OpenMLS 0.9.2 (MIT). The vectors for whole
  groups are run by OpenMLS itself.

All of them pass on Windows and Linux, and on Linux in a `fips` build.
