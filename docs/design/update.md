# How crag updates itself

crag runs inside every agent on a computer. Whoever can hand it a program can hand it to all
of them, on every computer that has crag. So the question here is not how to fetch a file. It is
who may say what the next crag is, and what happens when somebody says it who should not.

`crates/crag-release` decides whether a release is taken. `crates/crag/src/update.rs` and the
files under it do the rest. `SECURITY.md` has what a person wants to know.

## Who may say it

Two of three have to sign a release.

| Lock | What it is | What it takes to get it |
|---|---|---|
| The release workflow | GitHub says which workflow runs, Sigstore gives it a certificate for ten minutes, and the signature is in a public log | The right to push a tag to crag's repository |
| The owner's key | An SSH key on the owner's computer, and on no server | That computer |
| The spare key | Another one, for the day one of the first two is gone | That computer as well |

- Somebody has the GitHub account, or a server of crag: they can build and publish whatever they
  like, and install.sh would give it to new people. No crag that is out there takes it.
- Somebody controls the owner's computer: they have both keys. The day a release waits, and the mail
  about each that is let out, are what is left then. `tools/release/keys.py` can also make a key with
  a passphrase, or one in a chip that wants a finger, and the spare one is worth more in another
  place. Both can be changed with any later release.
- The owner's key is gone: the workflow and the spare key let out a release with a new one.
- Sigstore changes its keys, or its log stands still: the two keys do without.

One key for everything would be less to write. It would also be one thing to steal, and one to
lose for good.

## What is checked

A small file, `update.json`, names every program of a release by its SHA-256. Only that file is
signed, and nothing in it is acted on before it was checked. The workflow's signature counts when

1. the certificate is signed by Sigstore's authority, whose key is in the program
2. it was given to `release.yml` of this repository, known by its number as well as its name, at the
   tag of the version in the file, on a machine of GitHub's own
3. the signature fits the file
4. the log took it in while the certificate was good, and it is in the tree the log signed

That is some 300 lines over the cryptography crag has anyway, with no new library. A key counts
when it signed for `update@crag.sh` and nothing else, and one in a chip only when the chip saw who
was there.

## The day between

crag looks once a day. What it finds goes in at the next look, if it is still out and still
signed. In that day the people who update by hand have it, and the owner. If something is wrong with
it, `tools/release/let_out.py --take-back` takes the signature away, and it stops there. The owner
also gets a mail for each release that is let out, from a watcher that is on neither GitHub nor
their computer, so one they did not sign is noticed while it can still be stopped.

A version that comes out every day does not hold them all up: the one that waited goes in, and the
newer one waits.

The look is the first thing `crag tidy` does, before it opens the ledger. A release that fails at its
work has to be able to ask for the next one.

## How it goes in

The old program fetches, checks, and starts the new one. The new one does everything else, because a
mistake in the old one cannot be put right any more.

1. It saves a note in a ledger made for that, finds it again, and answers a prompt as an agent's hook.
2. If the real ledger has to change for it, it copies it, changes the copy, looks whether every note
   is there, and takes that back. The copy stays for two weeks. `crag forget` erases it.
3. It takes the old one's place in one step, and the old one keeps a name beside it. On Windows that
   works for a program that is running too, with the kind of rename every other system has. In the
   middle of it there is always a whole crag at that path.
4. It is started once more from there. If that fails, the old one is put back.

One that does not get in is tried again on the next two days, since it can be the network or a full
disk. After that it is left for the next release, or for a person.

What is running goes on with the program it began with. So there is a rule for every release: **the
one before it can go on working with the ledger it leaves behind.** A change that would break it is
made in two releases, or the release is not taken by itself (`FROM` in `tools/build/pack.py`) and a
person installs it.

## What it asks, and whom

One request a day for one small file, from GitHub or the mirror crag was installed from. It says
"crag" and nothing else: not the version, not the system, no number of the computer. The server sees
the address it comes from, as it does of every request. GitHub counts how often a file was fetched
and shows that number to everybody.

The first one is a day after crag is first used. A container that is thrown away after its work
never asks.

## What it does not do

- **It does not notice that it is kept in the dark.** Somebody who controls the network or a mirror
  can go on serving an old answer. crag then stays as it is, which was good when it came. It never
  goes back to an older version. A date on every answer would show it, and would need somebody to
  sign a new one all the time.
- **It does not find a release that is bad and signed.** A mistake, or something hidden in a library
  crag is built from, is signed like everything else. The day between is there for that.
- **Nobody independent watches the log.** Sigstore's log has no witnesses, so a log that lied to one
  computer alone would not be caught. That one lock would be open then, and it takes two.
- **It does not guard the first install.** `install.sh` and the npm package compare a checksum from
  the same place as the program. `SECURITY.md` says how to check more than that.

## What was left out, and why

- **The Update Framework (TUF)**, the usual answer, has four roles, files that run out and a server
  that signs new ones. What crag needs of it is here: several keys, none of which is enough, and
  keys that can be replaced by a release that two of the old ones signed.
- **A log with witnesses (Sigsum)** would show every use of the owner's key to the world. Its
  trusted list changes from year to year, and a crag that was asleep for two years could then not be
  updated by anybody. It is worth another look when that list is steady.
