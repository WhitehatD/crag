# crag-audit

Two things a company asks of a crag server before it keeps records there:

- **What may be destroyed.** A core keeps its entries for a number of days, and
  a legal hold stops the destruction of what it is on. A hold always wins.
- **What happened.** Every change, read and refusal is an event. A company's own
  log collector pulls them in the
  [Open Cybersecurity Schema Framework](https://schema.ocsf.io) (OCSF), which
  Splunk, Amazon Security Lake and others read.

This crate decides and translates. It opens no file and no connection, reads no
clock and deletes nothing: the server does, and this file says where.

## This is for the server

All of it. A device does not link this crate. This prints nothing when a program
is clean:

```text
cargo tree -p PROGRAM -e normal | grep crag-audit
```

| | A device | A server |
| --- | --- | --- |
| Added to a stripped release program | nothing | 375 KB, for one that has serde_json, crag-crypto and crag-principal already |
| Memory | nothing | 32 bytes for a core's policy and 96 for each hold, besides their text |
| On the wire, for each note | nothing | nothing; a collector gets 750 bytes for each event, or 1.3 KB with the chain of an enrolled device, before compression |
| On disk, for each note | nothing | nothing; the log grows by about 230 bytes for each event, or 670 with such a chain |

A push or a pull is one event, however many notes are in it.

Measured on Windows x64 with the workspace's release profile. Reading an event
from its stored form and mapping it takes 40 microseconds, and an entry is
judged against 20 holds in less than one.

## Retention and legal holds

```rust
use crag_audit::{Entry, Hold, Policy, Reason, Scope, Verdict};
use crag_crypto::ed25519::SigningKey;
use crag_crypto::KeyStore;
use std::num::NonZeroU32;

const DAY: u64 = 86_400_000;

fn main() -> Result<(), crag_audit::Error> {
    let now = 1_850_000_000_000;
    let joshs = SigningKey::from_seed(&[7; 32]).expect("any seed is a key");
    let on = Scope::Person("Sarah Lopez".into());
    let hold = Hold::new(on, "Acme v. Initech", "Emily Carter", now)?;
    let policy = Policy { keep_days: NonZeroU32::new(365), holds: vec![hold] };

    let old = Entry {
        received_at: Some(now - 400 * DAY),
        subject: Some("deploy.database"),
        writer_key: Some(joshs.public_key()),
        writer_label: Some("josh-laptop"),
        person: Some("Josh Miller"),
    };
    assert!(matches!(policy.evaluate(&old, now), Verdict::MayShred { .. }));

    // As old, and by somebody the hold is on.
    let held = Entry { person: Some("Sarah Lopez"), ..old };
    let Verdict::Keep(why) = policy.evaluate(&held, now) else { panic!() };
    assert_eq!(why, [Reason::Held(&policy.holds[0])]);
    assert_eq!(why[0].to_string(), "legal hold by Emily Carter: Acme v. Initech");

    // The server has the key and the label. They may be Sarah's.
    let unclear = Entry { person: None, ..old };
    let Verdict::Keep(why) = policy.evaluate(&unclear, now) else { panic!() };
    assert_eq!(why, [Reason::MayBeHeld(&policy.holds[0])]);
    Ok(())
}
```

- **An entry stays until its time is over.** The days count from when the server
  got it. The time in an entry is its writer's own claim.
- **Without a number of days it stays for ever.** There is no 0, which some
  would mean as "no limit" and others as "at once".
- **An entry of unknown age stays** (`UnknownAge`). Every time is in milliseconds.
  One that is missing, or from before crag existed, as 0 and a time in seconds
  are, says nothing.
- **A hold is on a core, a subject, a key, a label or a person.** Several can be on
  one entry, and it stays until the last one is released. Every one is named in
  the answer.
- **What the server cannot tell is held.** If a hold is on a person and the server
  does not know which person an entry is from, the entry stays (`MayBeHeld`),
  whatever else it knows of the writer. The same goes for a subject, a key and a
  label.
- **A name that is spelled wrong holds nothing,** where the server knows the right
  one. So when a hold is placed, ask `holding` for the core's entries, show how
  many it is on, and refuse one that is on none.

What a server can tell of a sealed entry:

- **Not its subject.** In a shared core a hold on one subject holds every entry.
- **Its writer's key, with some work.** The key is sealed as well. But an envelope
  shows the entry's id and the writer's signature of it, so the server can try the
  keys that were registered with it until one fits. Do that once, when the entry is
  pushed, and keep the key with the entry. If none fits, it has no key, and a hold
  on any key holds it.
- **The label,** when that key is a member's. Keep the label with the entry as well,
  since a label can be given to somebody else later.
- **The person only if somebody says who it is,** a sign-in for example. Without
  that, a hold on a person holds every entry in the core. If that is too much and
  you are sure of all the keys a person and their agents used, place a hold on each
  key.

`evaluate` is for what the server destroys by itself. When a member asks for
something to be destroyed, only holds matter: `holding` gives them.

## The audit feed

One event a line, as JSON. This is a push that was refused, with line breaks
added:

```json
{
  "class_uid": 6003, "class_name": "API Activity",
  "category_uid": 6, "category_name": "Application Activity",
  "activity_id": 1, "activity_name": "Create", "type_uid": 600301,
  "severity_id": 2, "severity": "Low",
  "status_id": 2, "status": "Failure",
  "status_detail": "acme/notes holds 4000 of its 4096 bytes; this push would pass the quota",
  "time": 1797926400123,
  "metadata": {
    "version": "1.5.0", "uid": "42-1797926400123", "event_code": "core.push",
    "product": { "name": "crag serve", "vendor_name": "crag", "version": "1.0.8" }
  },
  "actor": { "user": { "type_id": 99, "type": "Core member", "name": "emily", "uid": "ed25519:4f1c..." } },
  "src_endpoint": { "ip": "203.0.113.9" },
  "api": { "operation": "core.push" },
  "resources": [{ "type": "Core", "uid": "acme/notes", "name": "acme/notes" }],
  "unmapped": { "entries": 3, "bytes": 4120, "core": "acme/notes" }
}
```

| `Action` | `metadata.event_code` | Class | Activity |
| --- | --- | --- | --- |
| `SignIn` | `sign_in` | 3002 Authentication | Logon |
| `AccountDelete`, `AccountRevoke` | `account.delete`, `account.revoke` | 3001 Account Change | Delete, Disable |
| `CoreCreate`, `CoreDelete` | `core.create`, `core.delete` | 3004 Entity Management | Create, Delete |
| `MemberAdd`, `MemberOwner`, `MemberRemove` | `core.member.add`, `core.member.owner`, `core.member.remove` | 3004 | Create, Update, Delete |
| `WriterAdd` | `core.writer.add` | 3004 | Create |
| `KeyChange` | `core.key.change` | 3004 | Update |
| `CompanyKeySet`, `CompanyKeyRemove` | `company_key.set`, `company_key.remove` | 3004 | Update, Delete |
| `HoldPlace`, `HoldRelease` | `core.hold.place`, `core.hold.release` | 3004 | Create, Delete |
| `RetentionSet` | `core.retention.set` | 3004 | Update |
| `Push` | `core.push` | 6003 API Activity | Create |
| `Pull`, `Export` | `core.pull`, `core.export` | 6003 | Read |
| `Check` | `core.check` | 6003 | Read |
| `Cosign` | `core.cosign` | 6003 | Create |
| `EntriesDelete` | `core.entries.delete` | 6003 | Delete |
| `EntriesRestore` | `core.entries.restore` | 6003 | Update |
| `Call`: a refused call that has no kind of its own | `call` | 6003 | 99, by its code |
| `Other`: a later version wrote it | as it was written | 6003 | 99, by its code |

- **`metadata.uid` is the event's number and its time.** A collector that gets an
  event twice knows it by that. The number alone would not do: it is given again
  after a backup was restored, and every server has an event 42.
- **Refused is `status_id` 2 and `severity_id` 2,** with the reason in
  `status_detail`. Everything else is 1 in both.
- **Who did it is one `uid`,** however they came in. A member has its key there.
  Whoever signed in with a proof has the last link of its chain that somebody
  vouches for: an enrolled device its key, the same one, and anybody else
  `ISSUER#SUBJECT`. An agent that another started counts as whoever started it.
  The whole chain, with its name, is in `unmapped.chain`.
- **`src_endpoint` is where it came from.** With an address it is that. Without one it
  is the member's computer, by its label and its key, as crag.sh gives a linked one.
- **`unmapped` has the details** that OCSF has no place for, as the server
  recorded them, and in `policies` the rules that allowed the request or forbade
  it.
- **What a later version wrote is passed on.** After a server went back to this
  version, its log can have an event, an actor or a field that this one does not
  know. Such an actor has the `type_id` 99 and its own name for its type, and a
  field is in `unmapped.unknown`, where it was in the event.
- **The version is 1.5.0,** the one crag.sh gives in its own feed. The codes
  there are the same for the same events. The cursor is not. OCSF deprecated
  Account Change in 1.9.0 for a class that 1.5.0 does not have; it is still valid
  in 1.10.0, the newest.

## How `crag serve` uses it

`crates/crag/src/serve/audit.rs` does what this section says, but for destroying by
age, which is not wired yet. It has the feed, the holds and what was refused. It gives
no addresses: crag serve keeps none, so an event says from which computer it came.

**A core gets an id that no other core has later.** Its name is not one: when a
core is deleted, its name is free, and whoever makes the next one with it would
own the log of the first. The record names a core by the id of its first entry.
Where there is none, make one with the core: `lower(hex(randomblob(16)))` in
SQLite. The log, the holds, crag-keys' `Place`, crag-mls and crag-principal all go by it.

**The log** is one table in place of `events`:

```sql
CREATE TABLE audit (
    id      INTEGER PRIMARY KEY AUTOINCREMENT,
    core_id TEXT,
    event   TEXT NOT NULL);
CREATE INDEX idx_audit_core ON audit (core_id, id);
```

`event` is the JSON that serde makes of an `Event`. It is turned into OCSF only
when it is read, so a better mapping also applies to old events. `core_id` is
`NULL` for what is about no core that exists, such as a name that was asked for
without a valid grant. `AUTOINCREMENT` keeps SQLite from giving the number of a
deleted row again. crag serve also keeps the organization of each event, so that an
account service reads all of one, and the time, to let go of events after two years.

Write an event in the transaction of the change it is about, and let the change
fail if the event cannot be written. Write it once it is known whose a new member is,
and before that is forgotten with a core: the event names the account.

| Handler | Event | `refused` |
| --- | --- | --- |
| `create` | `CoreCreate`, with the grant's account | the grant is not valid, the name is taken |
| `join`, `token` | `SignIn`: with an invite, or with a proof and the rules that allowed it | the invite is used or taken back, the rules say no |
| `invite`, `co_owner` | `MemberAdd`, `MemberOwner` | not the owner |
| `add_writer` | `WriterAdd` | the key is not proven |
| a change of the team | `KeyChange`, and a `MemberRemove` for whoever is out with it | not the owner |
| `push` | `Push` | over the quota, an old key |
| `pull` | `Pull`, when it gave entries: devices ask all the time | |
| `forget` | `EntriesDelete` | a hold |
| `delete_core` | `CoreDelete` | not the owner, a hold |
| `delete_account` | `AccountDelete`, and a `CoreDelete` for each core | a hold |

- Any request with a wrong token is a refusal by `Actor::Unknown`. Anyone can
  send those, and 120 a minute fill a disk in the end. Record them for a core
  that exists, and at most a few a minute.
- A refusal because of a hold is `Refused::held`, with what `holding` gave. Any
  other is `Refused::Because`, and the core's owner reads its words.
- A core's events outlive it: they are what the admin's collector has not pulled yet,
  and the only trace of who had been in it. The next owner of the name does not get
  them, because the core has another id.
- `Actor::Member` takes the key the member registered. `Actor::Granted` takes the
  chain of a `Grant` and the label of the member with that key, and
  `Event::policies` its policies. When the rules refuse,
  they are those of `Error::Denied`.
- `from` is the client's address, not the proxy's. An address and a label are
  personal data, so tell the customer, or leave `from` out.

**Events from before** come out of the old table with `Event::from_v1`. Move them
in one transaction, before the first new event. `tests/sqlite.rs` has the query,
with the times in milliseconds. What is older than the last deletion of a core with
that name gets no `core_id`: it is of another core.

**The feed** is one route, `GET /v1/audit?core=...&org=...&cursor=...&limit=...`. A
core's owner reads that core's events, and the admin those of the whole server, of a
core or of an organization:

```rust
use crag_audit::{page, Cursor, Error, Page, Reader};

/// `rows` runs: SELECT id, event FROM audit
///               WHERE id >= ?1 AND core_id = ?2 ORDER BY id LIMIT 1000 + 1
/// For the admin it is without the `core_id`, and the reader is `Admin`.
fn feed(
    cursor: Option<&str>,
    rows: impl Fn(i64) -> Vec<(i64, String)>,
) -> Result<Page, Error> {
    let after = cursor.map_or(Ok(Cursor::default()), str::parse)?;
    page(after, rows(after.id()), Reader::Owner)
}

let deleted = r#"{"at":5,"core":"acme/notes","by":"admin","what":{"kind":"core.delete"}}"#;
let log = |from| vec![(1, deleted.to_string())].into_iter().filter(|row| row.0 >= from).collect();
let first = feed(None, log).unwrap();
assert_eq!(first.lines.lines().count(), 1);

// The next page is empty. The cursor stays where it was.
let next = first.next.to_string();
assert_eq!(next, "ZToxOjU");
assert_eq!(feed(Some(&next), log).unwrap().lines, "");
// Another log has another event 1, or none.
assert_eq!(feed(Some(&next), |_| vec![]), Err(Error::Cursor));
```

**The rows begin with the event the cursor stands at,** `>=` and not `>`, so one
more than the limit. `page` does not send it again. It checks that it is still the
event the collector had last.

Answer with `page.lines` as `application/x-ndjson`, and with `page.next` in a
header, as crag.sh does: `Link: </v1/audit?core=...&cursor=ZToxOjU>; rel="next"`.
It is there when there is nothing new as well. The collector keeps it and asks
again later. If it lost an answer, it asks with the cursor it still has and gets
the same one.

- **`Error::Cursor` is a 400.** The cursor is from another server, or a backup was
  restored and the events after it are gone. Do not start over without a word: the
  collector has events this log never had, and somebody should know. To go on it
  asks without a cursor, and drops what it has by `metadata.uid`.
- **`Error::Row` is a 500.** A row that is no event was changed or damaged, and
  skipped it would be hidden. An event of a later version is not that.
- **An owner reads less than the admin,** by `Reader::Owner`. They can be whom a hold
  is about, so what it is on and why is left out, in the event that placed it and in
  a refusal. What a later version added is left out too, as nobody can say what it
  is. `unmapped.withheld` is `true` there.
- **To make the log shorter,** delete the oldest events when every collector is past
  them, and always keep the last one. A cursor at an event that is gone is an error.

**Holds** need a table: the core's id, and the hold as JSON. Make each with
`Hold::new`, which refuses one without a reason or a
name. Placing and releasing one is an event. Releasing deletes the row; the log
says who did it. A row that cannot be read may be from a later version: destroy
nothing in that core until somebody has looked at it.

**What the server knows of an entry** can be one row for each entry, whoever sealed
it: when it came first, its writer's key, label and person, and its subject where
that is not sealed. A time that cannot be read is `None` and never 0. `entries.at`
is text; `tests/sqlite.rs` has the conversion. crag serve keeps no such row. It tries
the keys it knows when somebody wants to delete and there is a hold, and a sweep by age
would need the row.

**Destroying by age is not wired yet.** Nothing sets a number of days, and no sweep
runs. This is how it goes.

It is decided in one transaction and done after it. A data key cannot
be destroyed inside one: SQLite does not overwrite it before the end, and a
rollback would leave a signed record of something that did not happen. The table
`destroyed` from crag-keys' README says what was decided on, by the core's and the
entry's id and with `finished` 0. A timer goes through each core that has a
retention time:

1. In one transaction, `BEGIN IMMEDIATE`, read the core's holds and what is known
   of its entries that are not in `destroyed`. Put each one that `evaluate` answers
   with `MayShred` there. Take a few hundred at a time.
2. With no transaction open, destroy the keys of each of them: crag-keys'
   `EntryKeys::destroy` for each sealer's copy. It does not ask the KMS. An entry
   from before the customer had a key gives `NoKey`, and that is fine.
3. In one transaction set the payloads of those that worked to `NULL`, set
   `finished`, and write one `EntriesDelete` by `Actor::Service("crag serve")` with
   how many they were.

Three rules go with it:

- **From step 1 on nobody can push the entry,** under their own seal either. Look
  its id up in `destroyed` when an entry is pushed. Other members have it, and it
  would come back for another term.
- **A hold cannot be placed on what is being destroyed.** In the transaction that
  places it, ask `holding` with that hold alone for each entry that is not
  `finished`. If it gives anything, refuse, and say to try again in a moment. So a
  hold never promises what is already going.
- **When the server starts,** do steps 2 and 3 for what is not `finished`, before
  anything is served.

`tests/sweep.rs` does all of this with crag-keys' store: it stops the server in the
middle, pushes an entry again and places a hold meanwhile. A server whose clock runs
ahead destroys too early, so skip the sweep when the clock is far from the last
event's time.

**Everything else that destroys asks too.** `forget` goes the same three steps, with
`holding` in place of `evaluate`, and refuses when it gives anything. `delete_core`
and `delete_account` refuse when a core has any hold at all. Tell the member that a
hold is in the way and no more, also when they own the core: the matter can be
confidential, and may be about them.

## Threat model

What it protects against:

- **Destruction by mistake.** Doubt keeps an entry: a subject, key, label or
  person the server does not know, a time that is missing, in the wrong unit or in
  the future, no retention time set.
- **A destroyed entry that comes back,** when the server keeps the rules above.
- **An entry with a false time.** Only the server's own time counts.
- **A forged event.** A label or a reason is what somebody typed. JSON escapes
  it, so it cannot end its line and begin another.
- **A lost event.** A page has every event after the cursor, and what this version
  does not know is passed on. A cursor from another server, or from before a
  backup was restored, is an error: `page` looks for the event it stands at.
- **Somebody else's log.** An owner reads the events of their own core, and not of
  an earlier one with its name. They do not read what a hold is on or why.

What it does not:

- **A server that lies.** Whoever runs it can leave an event out or change one,
  and release a hold. A collector that pulls often has a copy that they cannot
  change.
- **Who may do it.** The server decides who may place a hold or read the feed.
  The admin's feed has the reasons of holds.
- **That there is a hold.** The core's owner reads that one was placed, when and by
  whom, and learns it as well when something cannot be deleted.
- **What is on devices.** A hold keeps the server's copy. A member can still
  delete their own.
- **What the server never sees.** What members do with an entry they have pulled
  is in no log here.

## FIPS

Nothing here is cryptography. From crag-crypto it takes base64, for the cursor,
and what a public key is.

## Tests

`tests/schema.rs` makes each kind of event, done and refused, by each kind of
actor, for the admin and for an owner, with and without a core and an address. It
checks them all against OCSF's own definitions of 1.5.0 and 1.10.0: classes,
attributes, types, numbers and the names beside them, what is required and what
is deprecated. The definitions are in `tests/ocsf/`, cut down to what is used;
`excerpt.py` there says how.
`tests/sqlite.rs` runs the log and the feed on a real database, with a backup that
is restored, a name that is used again and the old rows. `tests/sweep.rs` runs
retention there, with crag-keys. `tests/together.rs` takes a company's core
through crag-principal, crag-mls, crag-keys, crag-tlog and this crate, with one
key for each device. No test opens a connection.

By hand, on 2026-12-22, when `metadata.uid` was the number alone: 20 events, with
every kind in the table but `Other`, sent to the validator of schema.ocsf.io. For
1.5.0 it had no error and no warning. For 1.10.0 it had no error, and warned that
the events are of an earlier version and that Account Change is deprecated.

No collector has pulled the feed yet.
