# The four parts: who builds what

The product and the key modules are one branch, `rc/crag`. Four engineers now
wire the key modules in at the same time, each in a worktree of their own from
the commit that added this page:

| | Part | Libraries |
|---|---|---|
| **A** | The public list: every entry a server takes in is on it, and anyone can prove a note was there on a date | crag-tlog |
| **B** | Identity: whose computer signed, one person across their devices, accounts | crag-principal |
| **C** | Team keys: a shared core's keys come from its team, and change when somebody leaves | crag-mls |
| **D** | The company's own key, the audit feed, the plan, taking an account out | crag-keys, crag-audit |

What each needs of the shared files is called from there already. A part that is
not built does nothing, and crag works as it did. **Fill in the function, never
the place that calls it.** If a signature is wrong, change it on both sides and say
so in your result.

This page goes when the last part is in. Until then it is the contract.

## Files

Paths are under `crates/`. Everything in your column is yours alone.

| | Yours, whole | Your regions of shared files |
|---|---|---|
| **A** | `crag/src/serve/public_log.rs`, `crag/src/sync/public_log.rs`, `crag/src/wire/public_log.rs`, `crag-core/src/record/public_log.rs`, `crag-tlog/` | `core_cmd.rs`: `export`, `verify`, `check`, `verified_text`. A new command for one note's proof. `crag-record/README.md`, section 6: what a date shows now. `crag-core/src/record/{file,verify}.rs` if `--at` needs them |
| **B** | `crag/src/serve/identity.rs`, `crag/src/sync/identity.rs`, `crag/src/wire/identity.rs`, `crag-core/src/record/identity.rs`, `crag-principal/` | `serve.rs`: "Who is asking" and "Making a core". `sync.rs`: "Talking to the server". `core_cmd.rs`: `writers`, `note` and their texts. `crag-core/src/record/who.rs`. `crag/src/account.rs` |
| **C** | `crag/src/serve/team.rs`, `crag/src/sync/team.rs`, `crag/src/wire/team.rs`, `crag-core/src/record/team.rs`, `crag-mls/` | `serve.rs`: "Members and their keys". `sync.rs`: "What the ledger keeps", "One sync", "Sharing", "Inviting and joining", `remove_member` and `end_seat`, but for the lines there that call another part. `core_cmd.rs`: `share`, `invite`, `join`, `remove_member` and their texts. `crag-core/src/record/write.rs`: `let_in`, `take_seat`, `remove` |
| **D** | `crag/src/serve/{company,audit,account}.rs`, `crag-keys/`, `crag-audit/` | `serve.rs`: "Entries" and "The log, and the end of a core". `sync.rs`: `log` and `restore`. `core_cmd.rs`: `log`, `restore`, `delete` |

`crag-crypto` and `crag-aws` are nobody's: say what you need.

`daemon.rs` and `hook.rs` are being rewritten by feat/optimise. Do not touch them.

## Tables

The migrations of the ledger are in the list of `schema.rs` already, and the test
of its tables knows them. Change your own tables in place: no ledger outside a test
has them. 65 to 69 are feat/optimise's.

| | Ledger | Server, `tables` of your module |
|---|---|---|
| **A** | 70: `public_logs`, `list_proofs`, `record_proofs` (built) | `log_leaves`, `log_checkpoints`, `log_list`, and the list's files in `<data>/list/`, with its key for witnesses in `<data>/list.pub` (built) |
| **B** | 71: `core_sign_ins` | `member_accounts` (built), `sessions`, and what approving a device needs |
| **C** | 72: `core_teams`, and the folder `<ledger>.team/<core id>/` with one folder in it for each key | crag-mls's own, `team_cores`, `team_out`, `team_lost` |
| **D** | none | `entry_locks`, `company_keys`, `destroying`, `destroyed`, `audit`, `holds`, `core_orgs`, `core_plans`, `account_ends`, `account_news` |

`tables` runs at every start, so each statement is `IF NOT EXISTS`. The server's
file stays at version 2. A new column of a shared table is a new table of yours.

## Settings and keys of the server

Read them in `open` of your module with `Setup::setting`, and make a key with
`Setup::key(name)`. Say yours in `deploy/serve/Dockerfile`, at the end of the list.

| | Settings | Keys |
|---|---|---|
| **A** | `CRAG_SERVE_WITNESSES`, a file with a key and a URL on each line; `CRAG_SERVE_QUORUM`. No list without `CRAG_SERVE_URL` | `list` |
| **B** | `CRAG_SERVE_TRUST`, a TOML file, for a server without an account service; `CRAG_SERVE_RULES`, a Cedar file | `passes`, and `people` for whose a computer is |
| **D** | `CRAG_SERVE_ACCOUNTS_URL` (built); `CRAG_SERVE_COMPANY_KEYS`, a TOML file | `destroyed` |

## What calls what

**On the server.**

| When | Called | For |
|---|---|---|
| something happened to a core, in its transaction | `heard(tx, &Told)` of every part, through `tell` | A: `Did::Stored` gives the leaves. B: whose a member is. C: `Did::Removed` says whose token ended. D: every line of the feed |
| the database changed | `Parts::changed`: `subscribe()`, then `changed().await` in your `keep_up` | A: put on the list what is new. D: tell the account service |
| a request, before its body is read | `identity::allows` | B |
| a token that is no member's and no invite's | `identity::known` | B |
| a push was checked, no database at hand | `company::lock` | D |
| a page was made, no database at hand | `company::unlock` | D |
| before a push is read and a page is made | `account::covers` | D |
| before words or a core are destroyed, in the transaction | `audit::may_destroy` | D |
| a request was refused | `audit::refused` | D |
| a core is made with a grant | `account::takes` | D |

**On a device,** in one sync, in this order: keys, pull, the key this ledger seals
with is registered, `team::follow` (which pulls again after each key it gets),
`identity::sign_in`, sign what waits, push, forget, `public_log::check`.
`Synced::team` and `Synced::list` are what C and A found, and their `text` is printed.

A pull stops at an entry under a key this machine has not got. What comes before it on
the page is taken in, because the next change of the team is judged by that. What a
change is judged by is always under an earlier key. An owner signs and pushes who gets
or loses a seat first, and changes the team after it. If it stops in between, the next
`team::follow` finds a seat and no place on the team, or the other way round, and does
the rest. Until it has, a device that knows somebody was removed sends nothing.

An invite carries `public_log::about` and pins it with `public_log::pin`. A join
sends `identity::account`. `crag core verify` prints `public_log::verified`.

**From one part to another.** All of these are built.

| Whoever needs | calls |
|---|---|
| what a server puts on the list for an entry | `crag_record::leaf(id, signature)` |
| which of the keys it knows wrote a sealed entry | `crag_record::signed_by(id, signature, key)` |
| the device's key as a `KeyStore` | `Sealer::signer()`, after `record::writer` or `record::newcomer` |
| to end what a member may do | `serve::end_member` |
| the members an account has in a core | `serve::identity::members_of` |
| the organization of a core | `serve::account::org_of` |
| the account service | `Accounts::ask`: blocks, so inside `spawn_blocking`; `None` when there is none |
| who did something, for the feed | `serve::audit::actor` |

## Decided, so that nobody waits for anybody

Change one only with a reason, and say so.

1. **One public list for a server, not one for each core.** The site says the list
   does not show whose a code is, and that independent witnesses sign it. A list
   under each core's id would show one team's pace to whoever reads `.crag/core` in
   their repository, and no outside witness can be told of a new list each time
   somebody makes a core. What it costs: the list by itself does not tell a member
   that the server kept an entry back. Do not promise that.
2. **A leaf is known by core, id and signature.** A member can push another
   signature under the id of a real entry. With the id alone that would keep the
   real one off the list.
3. **An invitation works as today, and nobody has to be online.** The newcomer gets
   the core's keys wrapped for the invite, reads and writes at once, and leaves its
   key packages. The next owner's computer that syncs lets it into the team. From
   then on its keys come from the team, and what was wrapped for it is deleted on the
   server. Until then an owner who changes the key wraps the new one for it, as for
   any invite that is still open.
4. **`core_keys` stays the one place the rest of crag reads a core's keys from.**
   `team::follow` writes each new key there. So sealing, opening and
   `wrap_epoch` do not know where a key came from.
5. **A key that only reads is not on the team.** feat/check makes one for a machine
   that keeps nothing between two runs. An owner wraps each new key for it, as long as
   its ledger has the secret in `core_members`, so `/v2/keys` and `key_envelopes`
   stay. `/v2/rotate` passes such keys on, and makes none any more: the team does.
6. **The number of a key is the team's epoch plus `first`.** 0 for a core shared for
   the first time, and one more than its last key for one that was shared before.
   `cores.epoch` on the server is that number, as today. A team is known by `first`,
   which is in the name crag-mls has for it, so a server cannot say another one. An
   owner makes a team, and makes it again when its own place on it is gone, with
   `POST /v2/team/start`.
7. **The team's folder is one for each core,** because a device has another label,
   and after a hand-over another key, in each. A ledger that hands over to a new key is
   a new member of the team, and the old one is taken out.
8. **A person is one link, the same on every computer of theirs,** vouched for by
   their company's login or by the account service. Without either, two computers are
   one person's when each names the other's key in a `device` link: that takes no
   server's word, and no server can make it up. The device's own key is in the header
   of what it signs, so its identity does not repeat it. `crag core writers` groups by
   person, and says on whose word.
9. **What a link says beside its name goes in `proof`,** as canonical JSON, with a
   signature: `{"by", "digest", "of", "said": [["login", "emily"]], "signature"}`. The
   server signs it for the core and the key, because anybody can write an issuer into a
   link, and the server cannot see what is written. So format 2 stays as it is.
10. **A member's own token is not asked the rules.** Joining proves the key, and is
    what enrolls it. Only whoever signs in with a proof is asked.
11. **crag.sh writes whom a company trusts as JSON.** Nothing reads that yet: a job that
    signs in gets what the server has, sealed, and has no key to open it with. TOML is
    for those who run their own server.
12. **Who is taken out of their company loses the token at once**
    (`POST /v1/admin/revoke-account`, D). The core gets a new key when an owner's
    computer syncs next: it asks `wire::team::OUT` who that was and removes them (C).
    `end_member` is all that takes: it tells `team::heard`.
    A computer that joined without anybody saying whose it is can be theirs: then the
    answer is 409 and names it, so that crag.sh goes on asking and its owner looks.
13. **When the company's key cannot be asked, nothing goes out.** 503 with
    `the key of <core> cannot be used now`, for a pull and for a push. Never a page
    with some of its entries, and none without words either: the key is tried first.
14. **Entries go nowhere without a yes about the plan,** on a server that has an
    account service. The last yes stands for a day when nobody answers, and then the
    answer is 503. A 404 is no answer: `CRAG_SERVE_ACCOUNTS_URL` is set once crag.sh has
    the call.

## What the site says, which has to be true

**A.** /record: "When a note is synced or shared, a short code for it goes on a
public list. Never your words. Independent witnesses sign the list." "On one
computer, nothing is published." "The list shows that a code was added and when. It
does not show whose it is." /privacy: "It cannot be turned back into words, or into
who you are." The list is drawn "signed by three witnesses": nobody runs one yet, so
report that sentence unless three outside witnesses sign.

**B.** /record: "Working for Emily. Signed by Emily's laptop." "We can't sign for
you, and neither can anyone without your computer." /security: the key is "in a file
only your user account can read. It is never sent." An invitation "works once, for
one device, within seven days."

**C.** /teams: "Only your team's computers can open them. Our server never can."
"Ashley joins. She gets every note, from day one." "Josh can't open what was saved
after he left." "Josh signs in. His agents have the notes." /security: "The team
gets a new key, and everything saved after that is sealed with it. Older notes keep
their old key."

**D.** /company and /docs/company: "Take your key away. crag.sh locks up. It can
pass on nothing, to anyone." The four clouds in the table of /docs/company#key.
"Somebody leaves: they are signed out everywhere, their computers too, and the team
gets a new key." The feed: "Who did what, and when. Never the words of a note", with
the lines of `components/site-pages/company/feed.tsx` (`Read` with how many entries,
`Create` with how many). "You cancel: every computer keeps its own copy of the notes.
They stop syncing."

## What crag.sh has to add

Report these; its repository is not ours to change. Until they exist the part does
without, and nobody is stopped by it.

- `POST /v1/machine/core-seat { core, key }` for a linked machine, answered with
  `{ seat }`: `payload.signature` like a grant, by the same key, over
  `{ aud: "crag-cores", seat: true, core, key, account, login, iat, exp }`. `core` is
  the core's id and `key` the machine's, as they were sent: whoever sees a seat can do
  nothing with it. A machine brings one when it joins (`wire::Join::account`) and when
  it signs in (`wire::identity::SignIn::account`), so members from before get their
  account too. Without it an account is known for the member that made a core and for
  nobody who joined, and `revoke-account` finds only the first.
- `login` in a grant, beside `account`: what people call it.
- `GET /v1/cores/covered/<core id>` with the admin token, answered with
  `{ covered, error? }`. Its `may-sync` takes calls from its proxy alone, and asks
  this server again with the caller's token, which would never end. It has to be there
  before the server is told where crag.sh is (14).
- Where a company names its key: a route, a table and a screen. A server takes it by
  `PUT /v1/admin/company-key { org, key }`, and `GET ...?org=` says how many entries
  are still to come under it.
- It takes four of the feed's events, for cores of an organization, in a form of its
  own (`POST /v1/cores/events`). They are sent, beside the feed. What was read and saved
  is not among them, and the page for companies shows both: it can read them at
  `GET /v1/audit?org=<id>&cursor=` with the admin token.

## Tests

- Yours go beside your module. `serve::tests::{Bed, Ledger, OWNER}` is a server on a
  free port with a ledger that shares a core, and `sync::tests::{Bed, Machine}` is
  whole machines that sync through one. Both can be used from your tests.
- `crates/crag-audit/tests/together.rs` has all five libraries at work with one key
  for each device. Start there.
- Each part has one test from end to end through `sync::tests::Bed`: what the site
  says, in the order a person would do it.
- A test must not need the network. A company's key is `LocalKek` or a transport that
  answers from memory; a witness is crag-tlog's own.

## Merging

The gates are in `AGENTS.md`, and all of them pass before each merge. In this order,
each brought up to the branch first: **A**, it touches least. **C**. **B**. **D**
last: its feed names who signed in, and its removals end in C's.

- Nobody edits `README.md`, `CHANGELOG.md` or `SECURITY.md`. Put the lines you want
  there in your result.
- `AGENTS.md` names every new file already. Correct your own words there.
- `Cargo.lock` is made again by cargo in the sandbox, never merged by hand.
- An `#![allow(dead_code)]` at the top of a module goes with its last body. So does
  `not_built`, in `crag-core/src/lib.rs` and in `serve.rs`.
- `Did`, `Told`, `Parts` and `Setup` in `serve.rs` are complete as far as we know. If
  you need one more field, add it at the end.

Other branches that will meet this one: feat/check (`members.reads`, a member that
only reads, in "Who is asking" and "Members and their keys"; `Pass` in the invite),
feat/optimise (a feature `daemon`, `server` no longer on by default, a file `wire.rs`
of its own that has to take another name), feat/privacy.
