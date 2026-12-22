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
| Added to a stripped release program | nothing | 305 KB, for one that has serde_json and crag-crypto already |
| Memory | nothing | 32 bytes for a core's policy and 88 for each hold, besides their text |
| On the wire, for each note | nothing | nothing; a collector gets 700 bytes for each event, before compression |
| On disk, for each note | nothing | nothing; the log grows by about 230 bytes for each event |

A push or a pull is one event, however many notes are in it.

Measured on Windows x64 with the workspace's release profile. Reading an event
from its stored form and mapping it takes 20 microseconds, and an entry is
judged against 20 holds in half a microsecond.

## Retention and legal holds

```rust
use crag_audit::{Entry, Hold, Policy, Reason, Scope, Verdict};
use std::num::NonZeroU32;

const DAY: u64 = 86_400_000;

fn main() -> Result<(), crag_audit::Error> {
    let now = 1_797_926_400_000;
    let on = Scope::Writer("Sarah Lopez".into());
    let hold = Hold::new(on, "Acme v. Initech", "Emily Carter", now)?;
    let policy = Policy { keep_days: NonZeroU32::new(365), holds: vec![hold] };

    let old = Entry {
        received_at: now - 400 * DAY,
        subject: Some("deploy.database"),
        writer: &["josh-laptop", "Josh Miller"],
    };
    assert!(matches!(policy.evaluate(&old, now), Verdict::MayShred { .. }));

    // As old, and by somebody the hold is on.
    let held = Entry { writer: &["sarah-laptop", "Sarah Lopez"], ..old };
    let Verdict::Keep(why) = policy.evaluate(&held, now) else { panic!() };
    assert_eq!(why, [Reason::Held(&policy.holds[0])]);
    assert_eq!(why[0].to_string(), "legal hold by Emily Carter: Acme v. Initech");
    Ok(())
}
```

- **An entry stays until its time is over.** The days count from when the server
  got it. The time in an entry is its writer's own claim.
- **Without a number of days it stays for ever.** There is no 0, which some
  would mean as "no limit" and others as "at once".
- **A hold is on a core, a subject or a writer.** Several can be on one entry,
  and it stays until the last one is released. Every one is named in the answer.
- **What the server cannot tell is held.** If a hold is on a subject and the
  server cannot read an entry's subject, the entry stays (`MayBeHeld`). The same
  goes for a writer.
- **A hold on an unknown writer holds nothing.** The server compares names. When
  a hold is placed, refuse a writer that the core has never had. Prefer the
  writer's key to a label, since a label can be given to somebody else.

What a server can tell of a sealed entry:

- **Not its subject.** In a shared core a hold on one subject holds every entry.
- **Its writer, with some work.** The key that wrote it is sealed as well. But an
  envelope shows the entry's id and the writer's signature of it, so the server
  can try the keys that were registered with it until one fits. Do that once,
  when the entry is pushed, and keep the key with the entry. If none fits, give
  no names, and a hold on any writer holds it.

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
    "version": "1.5.0", "uid": "42", "event_code": "core.push",
    "product": { "name": "crag serve", "vendor_name": "crag", "version": "1.0.8" }
  },
  "actor": { "user": { "type_id": 99, "type": "Core member", "name": "emily", "uid": "4f1c" } },
  "src_endpoint": { "ip": "203.0.113.9" },
  "api": { "operation": "core.push" },
  "resources": [{ "type": "Core", "uid": "acme/notes", "name": "acme/notes" }],
  "unmapped": { "entries": 3, "bytes": 4120, "core": "acme/notes" }
}
```

| `Action` | `metadata.event_code` | Class | Activity |
| --- | --- | --- | --- |
| `SignIn` | `sign_in` | 3002 Authentication | Logon |
| `AccountDelete` | `account.delete` | 3001 Account Change | Delete |
| `CoreCreate`, `CoreDelete` | `core.create`, `core.delete` | 3004 Entity Management | Create, Delete |
| `MemberAdd`, `MemberRemove` | `core.member.add`, `core.member.remove` | 3004 | Create, Delete |
| `KeyChange` | `core.key.change` | 3004 | Update |
| `HoldPlace`, `HoldRelease` | `core.hold.place`, `core.hold.release` | 3004 | Create, Delete |
| `RetentionSet` | `core.retention.set` | 3004 | Update |
| `Push` | `core.push` | 6003 API Activity | Create |
| `Pull`, `Export` | `core.pull`, `core.export` | 6003 | Read |
| `Check` | `core.check` | 6003 | Read |
| `Cosign` | `core.cosign` | 6003 | Create |
| `EntriesDelete` | `core.entries.delete` | 6003 | Delete |
| `Other`: a later version wrote it | as it was written | 6003 | 99, by its code |

- **`metadata.uid` is the event's number.** A collector that gets an event twice
  knows it by that.
- **Refused is `status_id` 2 and `severity_id` 2,** with the reason in
  `status_detail`. Everything else is 1 in both.
- **`unmapped` has the details** that OCSF has no place for, as the server
  recorded them.
- **The version is 1.5.0,** the one crag.sh gives in its own feed. The codes
  there are the same for the same events, and so is the cursor. OCSF deprecated
  Account Change in 1.9.0 for a class that 1.5.0 does not have; it is still valid
  in 1.10.0, the newest.

## Wiring it into `crag serve`

**The log** is one table in place of `events`:

```sql
CREATE TABLE audit (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    core  TEXT,
    event TEXT NOT NULL);
CREATE INDEX idx_audit_core ON audit (core, id);
```

`event` is the JSON that serde makes of an `Event`. It is turned into OCSF only
when it is read, so a better mapping also applies to old events. `AUTOINCREMENT`
matters: without it SQLite gives a deleted row's number again, and a collector
that is past that number would never see the new event.

Write an event in the transaction of the change it is about, and let the change
fail if the event cannot be written. Today's `event()` ignores the error.

| Handler | Event | `refused` |
| --- | --- | --- |
| `create` | `CoreCreate`, with the grant's account | the grant is not valid, the name is taken |
| `invite`, `revoke` | `MemberAdd`, `MemberRemove` | not the owner |
| `rotate` | `KeyChange` | not the owner, not the next number |
| `push` | `Push` | over the quota, an old key |
| `pull` | `Pull`, when it gave entries: devices ask all the time | |
| `forget` | `EntriesDelete` | a hold |
| `delete_core` | `CoreDelete` | not the owner, a hold |
| `delete_account` | `AccountDelete`, and a `CoreDelete` for each core | a hold |

- Any request with a wrong token is a refusal by `Actor::Unknown`. Anyone can
  send those, and 120 a minute fill a disk in the end. Record them for a core
  that exists, and at most a few a minute.
- `erase_core` deletes the core's events today. Leave them: they are what a
  collector has not pulled yet, and the only trace of who had been in it.
- `Actor::Member` takes the key the member registered as `uid`.
- `from` is the client's address, not the proxy's. An address and a label are
  personal data, so tell the customer, or leave `from` out.

**Events from before** come out of the old table with `Event::from_v1`. Move them
in one transaction, before the first new event. `tests/sqlite.rs` has the query,
with the times in milliseconds.

**The feed** is one route, `GET /v1/audit?core=...&cursor=...&limit=...`. A
core's owner reads that core's events, and the admin those of the whole server:

```rust
use crag_audit::{page, Cursor, Error, Event, Page};

/// `rows` runs: SELECT id, event FROM audit
///               WHERE id > ?1 AND core = ?2 ORDER BY id LIMIT 1000
fn feed(
    cursor: Option<&str>,
    rows: impl Fn(i64) -> Vec<(i64, String)>,
) -> Result<Page, Error> {
    // An error here is a 400: starting over would send everything twice.
    let after = cursor.map_or(Ok(Cursor::default()), str::parse)?;
    let events = rows(after.after()).into_iter();
    let events = events.map(|(id, text)| {
        // A row that cannot be read stops the feed. Skipped, it would be hidden.
        let event = serde_json::from_str::<Event>(&text).expect("this server wrote it");
        (id, event)
    });
    Ok(page(after, events))
}

let page = feed(None, |_| {
    vec![(1, r#"{"at":5,"core":"acme/notes","by":"admin","what":{"kind":"core.delete"}}"#.into())]
}).unwrap();
assert_eq!(page.lines.lines().count(), 1);
assert_eq!(page.next.to_string(), "ZTox");
```

Answer with `page.lines` as `application/x-ndjson`, and with `page.next` in a
header, as crag.sh does: `Link: </v1/audit?core=...&cursor=ZTox>; rel="next"`. It
is there when there is nothing new as well. The collector keeps it and asks again
later. If it lost an answer, it asks with the cursor it still has and gets the
same one.

**Holds** need a table: the core, the scope as JSON, the reason, who placed it
and when. Make each with `Hold::new`, which refuses one without a reason or a
name. Placing and releasing one is an event. Releasing deletes the row; the log
says who did it.

**Destroying.** A timer goes through each core that has a retention time:

1. Begin a transaction, `BEGIN IMMEDIATE`. A hold that is placed meanwhile comes
   before all of it or after.
2. Read the core's holds, and its entries with `received_at` older than the
   retention time and their words still there.
3. For each one that `evaluate` answers with `MayShred`, do what `forget` does. With
   crag-keys that is `EntryKeys::destroy`, which does not ask the KMS and so can
   run here.
4. Write one `EntriesDelete` by `Actor::Service("crag serve")`, and commit.

`tests/sqlite.rs` has such a sweep. A server whose clock runs ahead destroys too
early, so skip the sweep when the clock is far from the last event's time.

**Everything else that destroys asks too.** `forget` calls `holding` for each
entry and refuses when it gives anything. `delete_core` and `delete_account`
refuse when a core has any hold at all. Tell the member that a hold is in the way
and no more: the matter can be confidential, and the reason goes to the log.

## Threat model

What it protects against:

- **Destruction by mistake.** Doubt keeps an entry: a subject or writer the
  server cannot see, an entry from the future, no retention time set.
- **An entry with a false time.** Only the server's own time counts.
- **A forged event.** A label or a reason is what somebody typed. JSON escapes
  it, so it cannot end its line and begin another.
- **A lost event.** A page has every event after the cursor, and an event this
  version does not know is passed on. A cursor this server did not make is an
  error and not a new start.

What it does not:

- **A server that lies.** Whoever runs it can leave an event out or change one,
  and release a hold. A collector that pulls often has a copy that they cannot
  change.
- **Who may do it.** The server decides who may place a hold or read the feed.
  The reasons of holds are in the feed.
- **What is on devices.** A hold keeps the server's copy. A member can still
  delete their own.
- **What the server never sees.** What members do with an entry they have pulled
  is in no log here.

## FIPS

Nothing here is cryptography. From crag-crypto it takes base64, for the cursor.

## Tests

`tests/schema.rs` makes each kind of event, done and refused, by each kind of
actor, with and without a core and an address. It checks them all against OCSF's
own definitions of 1.5.0 and 1.10.0: classes, attributes, types, numbers and the
names beside them, what is required and what is deprecated. The definitions are
in `tests/ocsf/`, cut down to what is used; `excerpt.py` there says how.
`tests/sqlite.rs` runs the log, the feed, the old rows and a sweep on a real
database. No test opens a connection.

By hand, on 2026-12-22: 20 events, with every kind in the table but `Other`, sent
to the validator of schema.ocsf.io. For 1.5.0 it had no error and no warning. For
1.10.0 it had no error, and warned that the events are of an earlier version and
that Account Change is deprecated.

No collector has pulled the feed yet.
