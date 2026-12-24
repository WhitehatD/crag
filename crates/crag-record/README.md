# crag-record

The format of crag's signed record, in version 2. It says what an entry is, byte
for byte, and which rules decide what it is worth.

A crag core is a memory with a name. It holds the notes agents saved and what was
said about them later, on one computer or shared by several. Every one of them is a
signed entry that is linked by hash to the entries it was written over. Whoever holds a copy can check, without crag and
without asking anybody, who signed each entry, that nothing in it changed, and
which notes on a subject nobody has settled.

This page is enough to write another implementation, and `tests/vectors/` is
there to test one with. To check a core you were given, start at
[section 7](#7-checking-a-core-without-crag). What a check does not prove is in
[section 6](#6-what-the-record-shows-and-what-it-does-not).

The crate takes bytes and gives bytes. It has no database, network, files,
clock, threads or environment, and it builds for `wasm32-unknown-unknown`, so a
browser or an edge function can sign and check entries with it.

1. [Words used here](#1-words-used-here)
2. [The bytes](#2-the-bytes)
3. [The rules](#3-the-rules)
4. [Which note answers a subject](#4-which-note-answers-a-subject)
5. [Sealing](#5-sealing)
6. [What the record shows, and what it does not](#6-what-the-record-shows-and-what-it-does-not)
7. [Checking a core without crag](#7-checking-a-core-without-crag)
8. [What an entry costs](#8-what-an-entry-costs)
9. [Using the crate](#9-using-the-crate)
10. [Vectors](#10-vectors)

## 1. Words used here

| Word | Meaning |
|---|---|
| core | a set of entries that starts with one genesis entry. Its id is that entry's id. Its name is a label. |
| entry | a signed header, and the words it commits to while they are kept |
| header | the fixed binary part, 148 bytes and 32 more for each parent |
| payload | the words: canonical JSON with everything that can reveal content |
| blinder | 32 random bytes hashed with the payload |
| commitment | the hash of blinder and payload, held in the header |
| id | the hash of the header, 32 bytes, written as 64 lower-case hex characters. People are shown the first 8. |
| writer | an Ed25519 public key that signs entries |
| seat | the place an owner gave someone in a core: a label, a role and a rank. It is named by the entry that made it. A key that continues another takes over its seat, so one seat can have had several keys. |
| copy | what one machine or one file holds of a core |
| links | the entries a header names: `prev` (the writer's own previous entry) and `parents` |
| height | 1 more than the highest height among the entry's links; 0 for genesis |
| place | the pair (height, id). Sorting by place, the id bytewise, puts every entry with a right height after all it links to, and is the same on every copy. |
| counts | an entry counts when its writer was let in, was allowed to write it, and had not been removed |
| heads | the live notes on a subject that no other live note stands over |
| open | a subject with two or more heads |
| behind | said of a note that was signed late, and whose place is under a note that was already there |
| signed late | a note signed some time after it was saved: because it was saved before the record began, was moved from another core, or could not be signed at the time |

## 2. The bytes

All integers are big-endian. `‖` joins bytes. A single number such as `00` is
one byte in hex.

### 2.1 Messages and purposes

Every hash, signature, key derivation and AEAD binding is over a message that
names its purpose:

```text
"crag" ‖ 00 ‖ len(name) in 1 byte ‖ name ‖ for each part: len(part) in 8 bytes ‖ part
```

`name` is `crag-record/<purpose>/v2`. Below, `message("payload", a, b)` is the
message with the purpose `payload` and the parts `a` and `b`. `message("payload")`
without any part is
`637261670016637261672d7265636f72642f7061796c6f61642f7632`.

| Purpose | Used for | Parts |
|---|---|---|
| `payload` | commitment | blinder, payload |
| `entry` | id | header |
| `signature` | the writer's signature | id |
| `seal-header-key` | HKDF info | core id, epoch (4 bytes) |
| `seal-payload-key` | HKDF info | core id, entry id, epoch |
| `sealed-header` | AEAD associated data | core id, entry id, epoch |
| `sealed-payload` | AEAD associated data | core id, entry id, epoch |
| `wrapped-data-key` | AEAD associated data, algorithm 02 | core id, entry id, epoch |
| `payload-part` | hash of a sealed payload part | the part |
| `envelope` | the sealer's signature | see 5.1 |
| `epoch-key` | HKDF info, handing a key to a member | core id, label, epoch |
| `wrapped-epoch-key` | AEAD associated data for the same | core id, label, epoch |
| `share` | making a core on a server | core id, name, the server's address, token hash |
| `register` | registering a key with a server | core id, the server's address, token hash |
| `leaf` | what a transparency log keeps of an entry | id, signature |

Ids and hashes are parts of 32 raw bytes, never hex. An epoch is 4 bytes, and
text is UTF-8.

### 2.2 The header

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | format, always 2 |
| 1 | 1 | kind: 0 genesis, 1 writer, 2 writer_removed, 3 note, 4 relation, 5 deletion, 6 identity, 7 ask |
| 2 | 32 | core id; 32 zero bytes in a genesis entry |
| 34 | 32 | writer: its Ed25519 public key |
| 66 | 4 | seq: 0 for the writer's first entry in this core, then 1 more each time |
| 70 | 4 | height |
| 74 | 8 | created_at: microseconds since the Unix epoch by the writer's clock |
| 82 | 32 | prev |
| 114 | 32 | commitment |
| 146 | 1 | number of parents, 0 to 255 |
| 147 | 1 | behind: 0, or the position, counted from 1, of the parent this note is behind |
| 148 | 32 each | parents |

A header has the right form when its first byte is 2, its length is 148 + 32
times byte 146, and `created_at` is at most 9007199254740991, the largest
number 2.3 allows (the year 2255). Nothing else is checked while reading, so a
kind this version does not know can be kept and passed on.

`prev` is the id of the writer's previous entry in this core. In a writer's
first entry it is the id of the `writer` entry that let the key in. In a
genesis entry it is 32 zero bytes.

`parents` by kind:

| Kind | Parents |
|---|---|
| genesis, writer, identity | none |
| writer_removed | the last entries of the removed seat that still count, ascending; the `writer` entry that made the seat when none does |
| note | the heads it was saved over and the notes it relates to, ascending, each once |
| note with `behind` | the note it is behind, and at most one other, which it stands over (4), ascending |
| relation | the note that relates, then the note it relates to, which is another. Then, when it corrects an earlier relation between the same two, that one. |
| deletion | exactly one: a note or an identity |
| ask | the note it is about. Then, when it corrects an earlier ask about that note, that one. |

`created_at` is the writer's own claim. No rule uses it.

### 2.3 Canonical JSON

A strict part of RFC 8785:

- One object at the top. Keys are 1 to 32 characters of `a-z 0-9 _`, in
  ascending byte order, each once.
- A value is a string, a whole number from 0 to 9007199254740991, or a list
  of values. Lists nest at most 4 deep. There are no nested objects, null,
  booleans, fractions or negative numbers.
- No whitespace outside strings. Numbers have no leading zeros.
- In strings, `"` and `\` are escaped with a backslash. The control
  characters use `\b \t \n \f \r`, and otherwise `\u00xx` with lower-case hex.
  Every other character is written as itself in UTF-8. Strings are kept as
  given: no Unicode normalisation.
- At most 1,048,576 bytes for a note, an identity, an ask or a kind this version
  does not know, and 4,096 for every other kind.

A reader refuses anything that is not written this way.
`json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)` in
Python gives these bytes.

A writer leaves an empty list out with its key. A reader takes one as canonical:
2.4 says what it means there.

### 2.4 Payloads

A **link** says who acted, outermost first, in the sense of an RFC 8693 actor
chain. A writer's own claim is `[kind, name]`. One an issuer vouches for is
`[kind, name, issuer, proof kind, proof]`. The kinds crag writes are
`person`, `machine`, `agent`, `session`, `repository`, `workflow`, `job`,
`service`, `device`, `shows` and `out`; any other string is kept and shown as it is. No
rule of section 3 checks a proof. Without that check every link is the writer's
own claim, including one that carries a proof.

**genesis**: makes the core and the creator's seat.

| Key | Type | |
|---|---|---|
| `name` | string | the core's name when it was made. Required. |
| `label` | string | what the creator is called in this core. Required. |

**writer**: lets a key in.

| Key | Type | |
|---|---|---|
| `key` | 64 hex | the new key. Required. |
| `how` | string | `added`: a new seat. `continues`: the key takes over the signer's seat, and the signer's key ends here. Required. |
| `role` | string | `owner` or `writer`. Required with `added`, not allowed with `continues`. |
| `label` | string | what the owner calls the new writer. Required with `added`, not allowed with `continues`. |

The label is the one name in the record that someone other than its bearer
chose, so it stays with the seat: a key that takes a seat over cannot change
it.

**writer_removed**: ends a seat.

| Key | Type | |
|---|---|---|
| `seat` | 64 hex | the id of the `added` entry that made the seat. Required. |
| `epoch` | number | entries sealed after this removal use at least this epoch (5.4). 0 for a core on no server. At most 4294967295. Required. |

**identity**: who the key that signs it says it is.

| Key | Type | |
|---|---|---|
| `chain` | links | Required. |

A key's identity is its newest `identity` entry that counts and has its words.
Repeating one renews it. No rule of section 3 reads it.

Three of its links are not about the writer alone:

- `["device", "ed25519:<64 hex>"]` says that a key of another seat is the same
  person's. It means something when the identity in that seat says the same of a
  key of this one. Both are signed, so neither can be made up by anybody else, and
  one without the other is a claim.
- `["shows", "people"]` or `["shows", "agents"]` from an owner says what agents are
  told of who wrote a note: the person and the computer as well, or the agent
  alone. In a core that is shared they are told of people unless an owner says `agents`,
  and in any other when an owner says `people` and none says `agents`.
- `["out", "ed25519:<64 hex> <number> <64 hex>"]` from an owner takes the computer that
  made the core out, which no removal can do (3.2). It names the key that made the core,
  the number of the first core key that one does not get (5.4), and the last entry of its
  seat that the owner had. Section 3.3 says when it has effect.

An identity with a link `device` or `out` that nobody vouches for is not erased: a
deletion of it is not permitted. Whoever could erase it could bring a computer back that
was taken out.

A link that the core's server vouches for has as its proof canonical JSON with these
keys, and as its proof kind how the server knows it: `account` for the account
service's word, `oidc` for a login of the company.

| Key | Type | |
|---|---|---|
| `by` | string | the key that made the signature, `ed25519:<64 hex>` |
| `of` | string | a key of the seat it is about |
| `digest` | 64 hex | finds what the server knows it from |
| `said` | list of `[name, value]` | what it says besides the name, such as `login`. Left out when there is nothing |
| `signature` | 128 hex | Ed25519 over the message (2.1) of domain `crag-record/says/v1` with the parts: the core's id, kind, name, issuer, proof kind, and this JSON without `signature` |

A reader believes it when the signature holds, `of` is a key of the seat that signed
the identity, and `by` is the key that the server showed this reader itself. It is
that server's word then, and no more: a server can lie about whose a key is.

**note**

| Key | Type | |
|---|---|---|
| `story` | string | Required. |
| `type` | string | Required. |
| `headline`, `subject`, `project`, `tags` | string | |
| `chain` | links | what follows the writer's identity: agent, session |
| `files` | list of `[path, sha256, commit]` | the path from the repository's top, the file's SHA-256 (64 hex) and the repository's commit at the save (40 or 64 hex), `""` when not known |
| `refs` | list of `[rel, i]` | how this note relates to parent `i`, counted from 0. Each `i` once. `rel` is one of those of a relation. |
| `entered` | string | present when the note was signed late. `migration`: saved before the record knew of it, so its place on its subject was worked out from dates. `late`: its place was recorded when it was saved, and only the signature came later. `moved`: put here from another core. |
| `saved_at` | number | only with `entered`: when the note was first saved, in microseconds. Left out when that is not known. |
| `written_by` | links of the form `[kind, name]` | only with `entered` `moved`: who wrote the words, as the mover says |

**relation**: `rel`, required: `replaces`, `builds_on`, `see` or `unrelated`.

**deletion**: no keys. Its payload is `{}`.

**ask**: its writer wants to be asked before something is changed about the note.

| Key | Type | |
|---|---|---|
| `ask` | string | `first`: ask me first. `none`: no longer. Required. |
| `how` | string | `said` to an agent, or `typed` as a command. Any other word is kept and shown as it is. Required. |
| `project`, `files` | as in a note | with `first`: the project of the note, and the files it was about when its writer asked. A note that names none is about those of the note it stands over. |
| `chain` | links | the agent and the session it was said to |

It says nothing about what the note says and has no part in section 4. Its files stay
when the note is deleted, or anybody could end what somebody else asked for by deleting
the note. For one
note and one seat, the ask with the highest place is the current one. One whose
words are gone counts as `first`. It shows what that writer's machine signed, not
who sat in front of it.

An entry's payload is **not understood** when a required key is missing, a
known key has the wrong form, an index is not one of its parents, or a
genesis, writer or writer_removed payload has a key not listed here. An empty
list is the wrong form for every key listed here. In any other kind a key not
listed here is kept and ignored, whatever it holds, and so is a `rel` not
listed here in a note's `refs`.

A person's full chain is the writer's identity followed by the note's `chain`.
The writer's part is said once. The chain of a moved note says who moved it.
`written_by` is the mover's word for who wrote it before that: it holds names
only, no proof is copied into it, and nothing in it ever counts as vouched for.

An `identity` or `ask` payload can be missing like a note's (3.6). A label and a core's
name cannot: they are part of who may write. An owner who must be able to
erase a person's name gives a label that is not one.

### 2.5 Commitment, id, signature

```text
commitment = SHA-256(message("payload", blinder, payload))
id         = SHA-256(message("entry", header))
signature  = Ed25519(writer's key, message("signature", id))
```

The signature is not part of the id. If two valid signatures of one id are
ever seen, the bytewise smaller one is kept, so that copies agree.

Ed25519 is that of RFC 8032, and every verifier has to give the same answer, or
copies would hold different entries:

- It checks the equation without the cofactor, `[S]B = R + [k]A`, with `S` below
  the group order. OpenSSL, BoringSSL, ring and Go do. A verifier that
  multiplies both sides by 8 accepts signatures these refuse.
- Neither the public key nor `R`, the first half of the signature, is of small
  order or written in a second way. To check either, read its 32 bytes as a
  little-endian number and clear the top bit: that must be below 2^255 - 19, and
  none of 0, 1, 2^255 - 20 and the two numbers with the little-endian bytes
  `c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a` and
  `26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05`. Few
  libraries do this by themselves.

An id says nothing about the words, even to someone who guesses them exactly:
the blinder is 256 random bits, and it is erased with the payload when a note
is deleted. The header, its signature and every link to it still verify after
that.

A core's id is its genesis entry's id. Because every other header carries the
core id, no entry can be replayed into another core, and two cores with one
name never mix.

### 2.6 Export lines

A file is JSON Lines. Every line ends with one `\n`.

```text
{"core":"<core id>","crag_core":2}
{"b":"<blinder>","h":"<header>","p":<payload>,"s":"<signature>"}
{"h":"<header>","s":"<signature>"}
```

The second form has its words, the third has lost them. `b`, `h` and `s` are
URL-safe base64 without padding. `p` is the payload's own bytes. Every line is
canonical JSON, with the payload as the one nested object. Entries are in
ascending order of place, each once. The file names the core by id only,
because each machine may call it something else.

A line is valid only when writing what was read from it gives the same bytes:
another spelling of the same base64, an extra key or a space makes it invalid.
A file with an invalid line, or with lines out of order, is refused whole. So
there is exactly one file for a set of entries.

The genesis entry is always the second line, because no other entry stands at
height 0 (3.1). A file without it can be taken in by a copy that has it. By
itself such a file is refused: nothing in it could count. Whether it is there is
seen from the kind in its header. One whose words are not understood is there
like any other: it makes the creator's seat, and what follows it can count.

## 3. The rules

### 3.1 Verified alone, then judged

An entry is first checked alone. It is **refused**, and never stored, when any
of these fails:

- the header has the right form (2.2), and the writer's key is neither of
  small order nor written in a second way
- the signature verifies over the id, and its first half, the point `R`, is
  neither of small order nor written in a second way (2.5)
- the header's core is this core; for a genesis entry, its core field is 32
  zero bytes and its id is the core id. A second genesis is therefore an entry
  of another core.
- the height is 0 in a genesis entry, and above 0 in every other
- the payload, when it is there, is canonical JSON within its limit (2.3) and
  matches the commitment
- the payload is there, unless the entry is a note, an identity, an ask or of a
  kind this version does not know: only those may have lost their words

Nobody can say who wrote an entry that fails, or what it says. Everything
else is stored, so two implementations hold the same set of entries.

It is then judged with the entries it links to. The verdict is a function of
the set of entries a copy holds, never of the order they arrived in.

| State | Number | Meaning | Effect |
|---|---|---|---|
| counts | 0 | | |
| waits | 1 | an entry it links to is missing, or is itself waiting | kept and exported; not used |
| unadmitted | 2 | its key was never let in, its place is wrong, or it links to an entry in this state | so is everything built on it |
| after removal | 3 | its seat was removed before it, as 3.3 defines | |
| not permitted | 4 | its writer may not write this | only this entry |
| not understood | 5 | the payload breaks 2.4, or needs a newer version | only this entry |

Every state is kept, exported and shown. Only entries that count are used.

An entry is judged once everything it links to is. In a file that is not always
the order of the lines: an entry whose height is wrong can stand before one it
links to. The rules are applied in this order, and the first that fails decides:

1. Genesis: seq, `behind` and prev are zero; no parents. Its writer
   gets the first seat: role owner, rank (0, id). Else unadmitted.
2. Any link absent or waiting: **waits**. Then any link unadmitted:
   **unadmitted**. An entry of another core is absent, also in a copy that
   holds that core: no key is let in, and nothing is deleted or replaced, by
   what another core says.
3. The height is 1 more than the highest among its links, computed so that
   it cannot wrap. A note with `behind` links to one or two entries, both
   notes; `behind` names one of them, and the other, if there is one, is a
   note that one already stands over (4). Else unadmitted.
4. seq 0: prev is a `writer` entry that counts or is after removal, and names
   this key. The key's seat is new when that entry says `added`, with that
   entry's place as its rank, and the signer's seat when it says `continues`.
   Else unadmitted.
5. seq above 0: prev is by the same writer, has seq one lower, and is not a
   `writer` entry that says `continues`, unless that one is itself not
   understood (state 5). The seat is prev's. Else unadmitted.
6. The kind is known; the parents have the number, order and kinds of 2.2,
   the relation a relation corrects starts with the same two parents, and the ask
   an ask corrects with the same note;
   `behind` is 0 in every kind but a note; every parent of a `writer_removed`
   entry is an entry of the seat it names, or the entry that made that seat;
   and the payload, when it is there, is understood (2.4). Else not
   understood.
7. The writer may do this. A `writer` entry with `added` needs role owner. A
   `writer_removed` entry needs role owner, and the named seat's role to be
   writer or its rank to be after the signer's. Else not permitted.
8. The removals (3.3): after removal, or counts.

Rule 2 is what makes heights mean something. Because no entry that counts
rests on one whose height nobody checked, every height is reached one step at
a time from the genesis entry, and nobody can write a note at the greatest
height and leave no room above it. An honest writer links only to entries that
count, so the rule costs it nothing.

Rules 1 to 5 read headers and `writer` payloads only, which are never lost. A
note without its words passes rule 6 and a malformed one with its words does
not, so the state of such a note depends on whether the words are here. That
changes nothing else: no rule asks of a link whether it is in state 5, paths
pass through it either way (4), and without words it is not live. The entry
is judged again when its words arrive or go.

### 3.2 Who may write

The creator is the first owner. Owners let in writers and further owners.
Ranks order the owners: by the place of the entry that made the seat. An owner
can remove any writer, and any owner ranked after it. Nobody can remove the
creator: its seat was made by no `writer` entry, so no removal can name it.
Nobody can remove an owner that was there before them.

A removal names a seat and not a key, for two reasons. One key can be let in
twice, so a removal by key could reach a seat its signer has no power over.
And a seat's older keys still sign: the one from the invite, and any that was
handed over. Removing the seat ends all of them at once, including keys let in
later on a branch the owner never saw.

That order is why two owners who remove each other cannot leave copies
disagreeing. It is also why a removed owner cannot undo the removal by writing
entries that look older: the right to remove goes by rank, which was fixed
when the seat was made.

If the creator's key is stolen and nobody notices, the core cannot be repaired from
inside. Make a new core and move the notes. When the creator has another computer in the
core, that one can take the lost or stolen one out (`out`, 2.4). It ends the creator's
seat as a removal ends any other (3.3), its server knows it no more, and it gets no later
key.

### 3.3 Removal, and what "after removal" proves

A `writer_removed` entry names a seat and, as parents, the last entries of
that seat that still count. An entry of the seat counts only when it is one of
those, or is reached from one of them by following `prev` back, across every
`continues` into the seat's earlier keys. When several removals name one seat,
whatever any of them keeps is kept. Everything the removed seat let in after
that point is after removal too.

Removals are taken in order of the signer's rank, then place. One is applied
only if it is itself still kept by the removals applied before it. An entry is
kept when its seat has no applied removal, or is reached as above from what
one of them names, and when the entry that made its seat is kept too.

**The computer that made the core** is taken out by a link `out` (2.4) in the identity of
an owner. The link has effect when all of this holds:

- The identity passes rules 1 to 7, and is of an owner's seat that is not the creator's.
- An identity of the creator's seat that passes them names, in a link `device`, a key of
  that owner's seat. So only another computer of the same person can say it. A key is of
  the seat that the first entry which let it in, by place, gave it.
- The link names the key that made the core, and its last entry is here, passes rules 1
  to 5 and is of the creator's seat.

Of each seat only the first such link counts, by place. They are taken before any
removal, in the order of their seats' ranks, and end the creator's seat after the last
entry they name. The first is applied when it is kept in the core with itself applied and
the removals after it, and a later one when it is kept with those before it. A removal
the creator's seat signed after that last entry is therefore not applied, and neither is
one by whoever it let in since.

There is one exception. When the creator's seat removed the very seat that takes it out,
and signed that after the entry the link names, each of two computers says that the other
is lost, and nothing in the record shows which of them is right. That removal is applied
too, and neither of the two goes on. Another owner can, and otherwise it takes a new core.

What this proves, and what it cannot:

- **An entry of the removed seat that counts was written before the removal.**
  The removal links to it by hash, directly or through later entries, so it
  existed when the removal was signed. No clock is involved.
- **An entry that does not count may have been written before the removal.**
  The owner's machine had not received it. A removed member who worked offline
  loses those notes from the core, although they may be honest. An owner who
  wants them signs another removal naming a later last entry.
- Nothing can show when an unaccepted entry was really written. Say "not held
  by the owner at the removal", never "written after".
- What a removed member already has stays on their machine.
- **A copy that lacks an entry the removal names has not applied it.** The
  removal waits, and the seat's entries count there until the missing one
  comes. Whoever hands over a file can cause that by leaving a line out, so a
  removal that waits has to be shown.

### 3.4 Forks, and a key used elsewhere

Two entries by one writer with the same seq in one core are a **fork**,
whatever state either of them is in. Both are kept, and the writer is marked as
forked from that seq. That alone keeps neither from counting: each is judged by
the rules like any other entry, so both can count, or one, or none. Whoever
looks for forks has to compare all entries a copy holds, and not only those that
count. Notes on the two branches are concurrent, so if they count and disagree
on a subject the subject is open, like any other two.

A machine can also receive an entry signed with its own key that it never
wrote. That makes no fork, and only that machine can notice. The key is then
**used elsewhere** from that seq.

The usual cause of both is innocent: a machine restored from a backup, or a
copy of its data, goes on from an old position. The other cause is a stolen
key. The record cannot tell them apart.

Recovery needs no owner. A machine that finds its key forked or used elsewhere
makes a new key and signs, with the old key and after the last entry of its own
branch, a `writer` entry with `continues`. The new key has the same seat. The
old key ends there on that branch. When a machine was copied, each copy does
this and both new keys share the seat. A restored machine that takes in what
others have before it writes finds its own later entries, hands over after the
last of them, and makes no fork.

If the key was stolen, a new key is not enough: the thief can still sign with
the old one, on a branch of its own, and that counts until the seat is removed.
The removal then names the last honest entry, and the member is let in again.

A core that never leaves its machine cannot show either: there is no second
copy to compare.

### 3.5 What notes say about each other

A **statement** is a `refs` item of a note that counts, or a relation entry
that counts. For one pair (note, target), the statement with the highest place
is the current one. A relation declared again links to the relation it
corrects, so its height is above that one's whoever wrote it. It therefore
corrects the earlier one on every copy, in any order of arrival.

A current statement that says `replaces` has effect only while the replacing
note counts and is not deleted. Say that note N *leads to* note M when N
replaces M, or replaces a note that leads to M, by statements that have effect.
A note is **replaced** when some note leads to it that it does not lead to in
turn.

The last half of that sentence is for circles. Two machines that settle an
open subject at the same time, one each way, have said that A replaces B and B
replaces A. Neither statement is later in any sense the record can stand
behind, and hiding both notes would leave the subject without an answer. So
neither is replaced, both stay live, and the subject stays open. The same goes
for a longer circle. A note that replaces any one of a circle from outside
replaces all of them.

Of the notes that replace a note directly, the one with the highest place is
shown as its replacement.

A deleted note's own refs went with its words, so a note it replaced stands
again.

### 3.6 Deletion

A deletion erases the target's payload and blinder. Like every other entry it
has effect only when it counts. What a removed writer signs after the removal
erases nothing. Any writer may delete any note. The record says who did.

Erased words cannot come back by themselves, so there is one case where two
copies with the same entries differ for a while. A removal can cut a deletion
that some copies had already carried out. No deletion then has effect, so
those copies take the words again from any copy that still has them, and once
the copies have exchanged entries they agree. A copy takes no words while it
still counts the deletion, and in a file the note stands before the removal. So
it gets the words back from the first exchange after the one that brought the
removal. Deletions the owner held when signing the removal are reached from what
the removal names, so they keep their effect.

An entry that arrives with words, for a note already deleted here, is stored
without them.

### 3.7 Kinds and keys from later versions

An unknown kind passes rules 1 to 5 or fails them like any other, and is then
**not understood**. It holds its place in its writer's chain and is passed on.

A later version that learns new kinds or keys judges again, once, every entry
from the first in state 5 on, in order of place. Entries further on have to be
included, because a `writer` entry that was not understood left every entry of
the key it lets in unadmitted.

`ask` is a kind that came later. A copy from before it keeps an ask, passes it on
and shows it as not understood. That is also why an ask may be without its words
and why they are sealed in the payload part (5.1): such a copy treats it as a
kind it does not know, and an entry laid out otherwise would not open there.

## 4. Which note answers a subject

A subject is a (core, project, subject) triple. `project` and `subject` are
compared byte for byte, and an absent project is the same as an empty one. Its
live notes are the notes that count, have their words, and are neither deleted
nor replaced (3.5).

- A note **stands over** each of its parents, and over whatever they stand
  over.
- A note with `behind` is the exception. The note it is behind stands over it,
  and it stands over its other parent. This holds only for a note that rule 3
  let in, which is one in any state but waits and unadmitted. The `behind` of any
  other note gives no step at all.

A note signed late is an older value, and `behind` puts it in its place
between two notes that were already there: under the oldest note saved after
it, and over the newest one saved before it.

The **heads** are the live notes that no other live note stands over. The
steps between two live notes may lead through notes that are replaced,
deleted, on another subject, after removal or not understood: their headers
are still there, and whoever wrote over them had seen what is under them.

The steps follow the parents of every entry they come to, whatever its kind and
state, and never `prev`. A note that is not understood can have a relation as a
parent. It then stands over what that relation links to.

No note can stand over itself. A step to a parent goes to a lower height.
Putting a note behind another adds a way between two notes only where there
already was one, because rule 3 lets it in only when the upper one already
stands over the lower. So `behind` never makes a circle, and never settles
between two notes that were concurrent before. This is why the state matters:
anybody who may write can sign a note that says it is behind one of two
concurrent notes and over the other. It is unadmitted, and if it gave a step all
the same, an open subject would look settled.

For the same reason a walk down never has to enter a note from the one it is
behind. To find whether one note stands over another, go down from the upper one
through every parent but the one named by `behind`. The lower one is found when
that comes to it. It is also found when that starts at or comes to the note it is
behind, or the one that note is behind, and so on up.

- No live note: the subject has no value.
- One head: it is current. The others are its earlier values.
- Two or more: the subject is **open**. A reader shows them all and chooses
  none.

An open subject closes in two ways, both written by somebody and signed. A
later note is saved over all the heads: every save links to every head its
machine holds. Or somebody declares that one head `replaces` another, and the
replaced one is no longer live.

## 5. Sealing

An entry is sealed when it goes to a server, which stores it and cannot read
it. A copy holds its entries unsealed. An export is not sealed.

A core has one key at a time, 32 bytes with a number, the **epoch**. The devices of
its team work it out among themselves (crag-mls), and it changes whenever somebody
comes to the team or leaves it. The first is epoch 0.

### 5.1 The envelope

| Size | Field |
|---|---|
| 1 | form: 1 whole, 2 payload dropped |
| 4 | epoch: the number of the core's key |
| 32 | entry id |
| 64 | the entry's own signature |
| 64 | sealer's signature |
| 2 | length of the header part |
| … | header part |
| 4 | length of the payload part, also after it was dropped |
| … | form 1: the payload part. Form 2: its hash, 32 bytes. |

```text
header part  = 01 ‖ nonce (12) ‖ AES-256-GCM(header ‖ words) with tag (16)
payload part = 01 ‖ salt (32) ‖ nonce (12) ‖ AES-256-GCM(blinder ‖ payload) with tag (16)
           or 02 ‖ length (2) ‖ wrapped data key ‖ nonce (12) ‖ AES-256-GCM(blinder ‖ payload) with tag (16)
```

For a note, an identity, an ask and a kind this version does not know, `words` is
empty and the payload part holds them. For every other kind `words` is
blinder ‖ payload and the payload part has length 0. An entry whose words are
gone has a payload part of length 0 as well. The header says where it ends, so
nothing marks the border.

This is why no member can break a core on its server. The server drops a
payload part when a member asks and cannot see what kind of entry it is. With
the words of a genesis, writer, removal, relation or deletion entry in the
header part there is nothing to drop, and the entries every copy needs in
order to judge the others always arrive whole.

The leading byte is the algorithm. **01** is HKDF-SHA256 with AES-256-GCM:

```text
header key  = HKDF-SHA256(epoch key, salt = entry id, info = message("seal-header-key", core id, epoch))
payload key = HKDF-SHA256(epoch key, salt = salt, info = message("seal-payload-key", core id, entry id, epoch))
```

The associated data of the two parts is `message("sealed-header", core id,
entry id, epoch)` and `message("sealed-payload", core id, entry id, epoch)`.

**02** is a random 32-byte data key for this entry alone, wrapped by a
key-encryption key. Where the epoch key is that key, the wrapped form is 60
bytes: nonce (12) ‖ AES-256-GCM(data key) with tag (16), bound to
`message("wrapped-data-key", core id, entry id, epoch)`. A KMS puts its own
form there, at most 1,024 bytes. This version reads the 60-byte form and
writes only 01.

The sealer signs

```text
message("envelope", core id, entry id, the entry's signature, sealer's public key, epoch (4),
        header part, length of the payload part (4), SHA-256(message("payload-part", payload part)))
```

The core and the sealer are not in the envelope. The request or reply that
carries it says them once. The sealer is usually the entry's writer, but not
when a member passes on entries that came in a file.

The signature is over the payload part's hash, so the server can drop the part
and keep the hash, and the envelope still verifies.

The entry's own signature is outside the sealed part so that a transparency log
can commit to it as well as the id: with ids alone a log would prove nothing
about when an entry was signed. It is over a blinded id and says nothing about
the words.

Opening opens the header part, checks that the header's id is the envelope's
id and its core is this core, checks that the words are in the part their kind
puts them in, opens the payload part if it is there, and then checks the entry
as in 3.1. The envelope's signature is checked apart, with the sealer's key and
without the epoch key. It is for the server, which has nothing else to go by.
Members check it to say who sealed what does not open, and rely on the entry's
own.

### 5.2 Handing an epoch key to a member

Whoever is on the team has its keys from the team, also those from before they came.
Somebody who was invited and whom no owner has let into the team yet gets each key
wrapped. The member and the owner share a secret of 32 bytes from the invite. The
result is 60 bytes.

```text
key     = HKDF-SHA256(member's secret, no salt, info = message("epoch-key", core id, label, epoch))
wrapped = nonce (12) ‖ AES-256-GCM(epoch key) with tag (16), bound to message("wrapped-epoch-key", core id, label, epoch)
```

The owner wraps each new key for itself as well, under its own label and with a
secret it never sent. Its place on the team is in no backup. One restored from before
a removal could otherwise read nothing that was sealed since, and nobody could help it.

### 5.3 What the server still learns

- the core's id and the name it was made under, member labels, their public
  keys, and which account owns the core
- the genesis header: the creator's public key, when the core was made, and a
  commitment that says nothing without its blinder
- each entry's id and signature, who sealed it, when it arrived, and its key's
  number. The signature lets it test which key it knows wrote an entry that
  someone else passed on.
- the size of each part. The header part gives away the number of parents. An
  empty payload part shows that an entry is not a note or an identity, or has
  lost its words. Otherwise its size gives the length of the words to the byte.
- which entries had their words dropped, and who asked
- who is on the core's team, who let them in or took them off, and when. It passes on
  the messages that do this and can read none of them.
- who pulls, and when
- that two cores share a writer: a machine signs with one public key in every
  core. Anyone who is in two cores learns the same.

It does not learn the words, subjects, projects, relations, what an entry
links to, or when it was written.

### 5.4 The epoch cannot be turned back

The server says which epoch is current, and the server is not trusted. One
that answered with an old number after a removal would have members seal new
notes with a key the removed member still holds.

So each copy keeps a floor for each core, and never seals below it. The floor is
the highest of: the `epoch` of every removal that counts, every epoch this copy
has sealed with, every epoch whose key the server has handed to it, and the
epoch the invite was made at. If the server's current epoch is lower, nothing is
sent.

A server that holds back the removal itself as well as the new key cannot be
caught by this.

A removal is sent before the team has the key it asks for, sealed with the last one:
every copy has to know who is out before it is asked to follow. A copy that is on the
team and finds somebody on it whose seat has ended sends nothing until they are off it.

## 6. What the record shows, and what it does not

It shows that the holder of a key signed exactly these words over exactly
these earlier entries; that the core's owner let that key in, and under what
label; and that nothing in a copy was changed, reordered or moved from another
core.

**A signature** does not show:

- **Who a key belongs to.** The label is the owner's word and the identity the
  writer's own, or with a proof that holds, a server's (2.4). That two keys are one
  person's is shown when each says so of the other.
- **That the key was not stolen or copied.** Two entries with one number show
  that two holders of a key went on from one place, and not which of them was
  meant to (3.4).
- **That the words are true.** The record keeps what was said.

**A date** does not show when something was written. `created_at` and `saved_at`
are what the writer's clock said, and whoever holds the key can put any time
there. Order is proven only along links: an entry was signed after every entry
it leads to by hash.

**The public list** shows by when an entry was there. A server that a core is
synced through puts a code for each entry on a list that only grows (crates/crag-tlog):

```text
code = SHA-256(message("leaf", id, signature))
```

It says nothing of the words or of whose they are, and stays when the words are
erased. Everyone who has the entry can make the code again, so a proof that it is on
the list, under a state of the list that somebody signed at a time, shows that this
signature existed by then. It does not show:

- **That it did not exist before.** A core that is shared after a year has all its
  codes on the list that day.
- **More than the word of whoever dated the state.** With witnesses, that is several
  who are not the server. A list without one is dated by its server alone, and crag
  says so wherever it shows such a date.
- **That the entry counts.** The server cannot read what it lists. A code whose
  entry does not verify proves nothing.
- **That nothing else was there.** The list has no names, so it does not tell a
  member that the server keeps an entry of the core back.

A core that is not shared is on no list.

**A late signature**, on a note with `entered`, shows that the signing machine
held these words when it signed them, and nothing earlier. It does not show when
the note was first saved, or which person, agent or session wrote it: `saved_at`,
`chain` and `written_by` are what that machine said then. With `migration` and
`moved` the note's place on its subject was worked out from such dates as well,
so the order of these notes is not proven either. With `late` the place was
recorded when the note was saved, and is still only that machine's word.

**A copy** does not show:

- **That it is complete.** A server or a member can hold entries back. A gap in
  a writer's seqs shows it only when a later entry arrives. An entry that
  replaces, deletes or removes can be among those that are missing.
- **Which core it is.** Anyone can make a core with any name, and every
  signature in it verifies. The id is what to compare.
- **That deleted words are gone everywhere.** They are gone from every copy
  that took the deletion in, and from the server. A backup, a removed member's
  machine and the session records of the machine that saved the note may still
  have them.

## 7. Checking a core without crag

You need an export (`crag core export` writes one), the core id from someone you
trust, SHA-256 and Ed25519. Nothing here needs crag's code.

1. The first line says `"crag_core":2` and the core id. Compare the id with
   the one you were given. Everything else follows from it.
2. Each further line is one entry. Decode `h`, `s` and, if there, `b` from
   URL-safe base64. `h` is laid out as in 2.2.
3. Hash `h` as 2.1 and 2.5 say. That is the entry's id. Check `s` with the
   public key at offset 34, over the message for `signature` with the id. Use
   a verifier that refuses a point of small order or in a non-canonical
   encoding, both as the public key and as the first half of the signature,
   or refuse them yourself (2.5).
4. If the line has `p`, take its bytes exactly as they stand in the line and
   check the commitment at offset 114.
5. The entry whose id is the core id is the genesis. Its writer is the owner.
6. For every other entry, look up what it links to, and apply rules 1 to 7 of
   3.1.
7. Apply the links `out` and the removals (3.3), then find the heads of each subject
   (4).
8. Look for two entries with one writer and one seq. That key is forked: it was
   copied, restored from a backup or stolen (3.4).

[`tests/verify_core.py`](tests/verify_core.py) does steps 2 to 8 in about 270
lines of Python, which are short enough to read before trusting them. It shares
no code with crag and refuses what crag refuses of a file alone, one without its
first entry included. If the two disagree about
anything in an export, one of them has a bug. It needs Python 3.11 and the
`cryptography` package, reads the whole file into memory, and takes about 6
seconds for 5,600 entries. The first step is yours: the program cannot know
which core you meant.

```sh
head -n 1 core.jsonl
python3 verify_core.py core.jsonl
```

On [`tests/vectors/sample.jsonl`](tests/vectors/sample.jsonl) the first prints

```text
{"core":"7040a48beeffe7e0cf38118b6871c5c364d77888bb14e4e8c975da882797cbc3","crag_core":2}
```

and the second

```text
17 entries verify. Not counted: 2. Deleted: 1.
  7c10fa61 (writer) does not count: its writer had been removed
  64859f7c (note) does not count: its writer had been removed
  ed4928c6 signed two entries numbered 0
  deploy.key: stands at d72745a5
```

It stops at the first line that is refused, with the line's number and the
reason, and exits 1. Entries that do not count are not an error: they are listed
with the reason. Nor is a forked key, which is named by the first characters of
the key with the lowest number it used twice. In this file that is the key of an
invite.

One entry by hand, the genesis of that file. Its line has this header, blinder,
payload and signature:

```text
header      0200000000000000000000000000000000000000000000000000000000000000
            00008a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f
            6f5c0000000000000000000646880c8800000000000000000000000000000000
            000000000000000000000000000000000000628933617fe49c39e9cac93aef4d
            4ef83ece8b85f58a09467910a52eeac6e81c0000
blinder     a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0
payload     {"label":"laptop","name":"acme/backend"}
signature   b5e490d831f41c1953b342f6fb17ed0ac10e3bf2a918a8f02ba47b02a09f6bc6
            5858c875da1c389025ab5146158483cdfa29e245a90671102738fea284ebaa02
```

Its writer, at offset 34, is
`8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c`. The
commitment, at offset 114, is the SHA-256 of
`"crag" ‖ 00 ‖ 16 ‖ "crag-record/payload/v2" ‖ 0000000000000020 ‖ blinder ‖ 0000000000000028 ‖ payload`:

```text
628933617fe49c39e9cac93aef4d4ef83ece8b85f58a09467910a52eeac6e81c
```

The id is the SHA-256 of
`"crag" ‖ 00 ‖ 14 ‖ "crag-record/entry/v2" ‖ 0000000000000094 ‖ header`. As this
is the genesis entry, it is the id of the core as well:

```text
7040a48beeffe7e0cf38118b6871c5c364d77888bb14e4e8c975da882797cbc3
```

The signature is over
`"crag" ‖ 00 ‖ 18 ‖ "crag-record/signature/v2" ‖ 0000000000000020 ‖ id`.

## 8. What an entry costs

In bytes, beyond the text itself (headline, story, subject, tags, file
references), for a note with one parent, its agent and its session:

| | |
|---|---|
| header | 180 |
| signature, blinder | 96 |
| the payload's keys, punctuation, type, project, agent and session | 172 |
| **signed** | **448** |
| **sealed, added to that** | **197** |
| as a line of an export, which is base64 | 569 |

Each further parent adds 32. A note signed at migration is 498. A relation
declared later is 326, or 358 when it corrects one, a deletion 278, an identity
about 294. Adding a writer is about 366, and a key that takes over a seat 336: a
member who joins costs about 1,000 bytes, once. Sealing adds 136 to an entry
whose words are in the header part, and 227 to a note with algorithm 02.

Checking an entry takes one signature check and two hashes, and judging it needs
the entries it links to and nothing else. A removal needs the chain of the seat
it ends.

## 9. Using the crate

The caller passes in the time, the blinder and the key. The blinder has to be 32
fresh random bytes for every entry: it is what keeps an id from giving the words
away. The one thing the crate draws itself is the nonce of a sealed text.

```rust
use crag_crypto::ed25519::SigningKey;
use crag_record::{line, sign, Draft, Entry, Genesis, Id, Note, Payload};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let key = SigningKey::generate()?;
let blinder = || crag_crypto::random::<32>().map(|bytes| *bytes.expose());
let now = 1_766_400_000_000_000;

// The first entry makes the core, and its id is the core's.
let genesis = Payload::Genesis(Genesis {
    name: "acme/backend".into(),
    label: "laptop".into(),
});
let draft = Draft {
    core: None,
    seq: 0,
    height: 0,
    created_at: now,
    prev: Id::NONE,
    parents: vec![],
    behind: None,
    payload: &genesis,
};
let (core, first) = sign(&draft, &key, blinder()?)?;

// Every other entry names the core and its writer's previous entry.
let note = Payload::Note(Note {
    story: "The deploy key is in the vault.".into(),
    note_type: "decision".into(),
    subject: Some("deploy.key".into()),
    ..Note::default()
});
let draft = Draft {
    core: Some(core),
    seq: 1,
    height: 1,
    prev: core,
    payload: &note,
    ..draft
};
let (id, entry) = sign(&draft, &key, blinder()?)?;

// Whoever gets it as a line checks it alone, then judges it with what it
// links to.
let entry: Entry = line::read(&line::write(&entry))?;
let (same, header) = entry.check(&core)?;
assert_eq!((same, header.prev), (id, core));
# assert!(first.check(&core).is_ok());
# Ok(())
# }
```

`judge` and `cuts` are the rules of section 3, `heads` and `replaced` those of
section 4, and `seal` is section 5. They ask the caller for each entry they need,
so none of them holds a core in memory.

The `fips` feature takes all cryptography from the AWS-LC FIPS module. The bytes
are the same. A wasm build needs `clang`, because ring is partly C.

## 10. Vectors

They were made by a separate implementation in Python before this one was
written. The crate has to make the same bytes, and read them back.

| File | Holds |
|---|---|
| `record.json` | 17 entries of one core, of every kind, with the seeds of the keys, the blinders, and every header, commitment, id and signature. Then three envelopes, one of them with algorithm 02, a wrapped epoch key, the proofs a server asks for and the leaf of a log. |
| `sample.jsonl` | the export of those 17 entries, with entry 10 without its words. Its SHA-256 is `56eb54cf8ad899bca93836cb31584906efaf151a6cd5fc04d36dc26a64edd141`. |
| `asks.json` | 12 entries of another core in the same form, made like the others when asks were added. Two people ask to be asked first about one note, one takes it back, and the last five break a rule. With its export and what verify_core.py prints of it. |
| `refused.json` | 54 exports with one thing wrong in each, the line at fault and the reason verify_core.py gives. An `@` in a file stands for the byte in `at`, repeated as often as it says. |
| `read.json` | 6 exports that are read, each on a point where this page can be misread, with what verify_core.py prints of them. |

`tests/rules.rs` builds a core for every way an entry can fail each rule, and
for each attack on them that is known, and 100 random ones. It gives all of them
to verify_core.py too, and the two have to agree on every state and every head.
