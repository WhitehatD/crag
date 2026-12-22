# crag check

When a pull request changes a file your team made a decision about, crag shows the
decision and waits for the person who made it. It never says that the change is wrong.

> **Emily Carter**, December 18, 2026. Signed
>
> Prices include tax. Don't add it at checkout.

The check is called `crag / decisions`. It asks that person for a review, is red while it
waits, and turns green when they approve the pull request or replace the decision with a
newer one.

## Turn it on

You need a [shared core](https://crag.sh/docs/teams). In your copy of the repository,
on a machine that has the core, run

```
crag check setup --core acme/backend
```

It writes the two workflows, `.crag/core` and `.crag/check.toml`, and then says the same
steps as here with the addresses of your repository in them. A file that is there already
stays as it is. Run it again when somebody joins, and it shows the part to add for them.

1. **See who is who.** `.crag/check.toml` has a part for each person who writes in the
   core. `crag check setup` guesses their names on GitHub from the commits, and marks each
   guess.

   ```toml
   stand_in = []                          # who may answer for anybody

   [people.emilycarter]                   # her name on GitHub
   name = "Emily Carter"
   writers = ["emily", "emily-desktop"]   # as `crag core writers` lists them
   stand_in = ["joshmiller"]              # who may answer while she is away
   guess = true                           # take this line out when it is her

   [files]
   ignore = ["**/*.lock"]                 # files that bring no decision up

   [decisions]
   wait_for = ["*"]                       # subjects that wait, the others are shown
   only_show = ["progress.*"]             # subjects that hold nothing back
   ```

   A guess counts for nothing. Anybody on GitHub could have that name, and would answer
   for her.

2. **Make a key.** On the machine that shared the core, run

   ```
   crag check key acme/backend
   ```

   It prints one line. The line reads your team's decisions and can do nothing else.

3. **Save it on GitHub.** Under Settings, Environments, make an environment called
   `crag`, allow only your default branch to use it, and add the line there as the
   secret `CRAG_CHECK_KEY`.

   Private repositories on GitHub's free plan have no environments. There, add it under
   Settings, Secrets and variables, Actions, and take the part called `environment` out
   of `crag.yml`. Anybody who can push to the repository can then read the key.

4. **Merge the files** into your default branch. Without crag at hand, copy
   [`crag-asks.yml`](workflows/crag-asks.yml) and [`crag.yml`](workflows/crag.yml) to
   `.github/workflows/`.

   In a public repository GitHub does not run `crag.yml` for a pull request until you
   allow it. Under Settings, Actions, Policies, allow `pull_request_target` for this one
   file.

5. **Start it once.** Under Actions, run the workflow `crag` by hand. Every open pull
   request gets its answer. It shows the decisions and holds nothing back.

6. **Have pull requests wait.** Look at what it shows for some days first. Your agents
   save many notes, and one about progress is no decision. Say which subjects wait under
   `wait_for`, or which do not under `only_show`. Then take the line `warn: true` out of
   `crag.yml`, run the workflow by hand once more, and in the rules for your default
   branch require the status check `crag / decisions`. Now the merge button waits too.

## What counts as an answer

- **An approval of whoever decided.** It counts while the files the decision is about are
  as they were when that person approved. When one of them is changed again, or the pull
  request goes into another branch, crag asks again. What else changes in the pull request
  does not matter, and neither does bringing the branch up to date.
- **A newer note of whoever decided**, on the same subject, saved while the pull request
  is open. A newer note that names no file is about the files of the one before it.
- **The same of somebody who stands in**, when `.crag/check.toml` names them. Nobody else
  is ever asked, and nobody stands in for a pull request with their own commits in it.

A newer note of anybody else is shown, and does not answer. Agents save notes while they
work, and one that says "tests pass" was not meant as an answer.

An approval counts only from somebody who may write in the repository. In a private one it
is enough that they can see it. Somebody who has left the core answers for nothing.

Nobody is asked about a decision of their own. When it took the place of somebody else's,
the comment says whose.

## Read everything that was decided

```
crag check --page
```

writes one page with every decision about the files of the repository. It shows who
decided, when, whether it is signed, what is still open, and what stood before. It opens
with a double click and needs no internet, so your agent can make one for somebody who
never opens a terminal.

The page is a file because no server can read your notes. Only your account can read it
where it is written. Whoever you give it to can read everything in it.

## When it waits for too long

- **The person is away, or has left.** Nobody else is asked unless `.crag/check.toml`
  names somebody under `stand_in`. An administrator of the repository can merge past a
  required check, unless you have turned that off.
- **The decision was replaced.** GitHub is not told of that. Tick "Look again now" in the
  comment, or wait. It looks at every open pull request by itself every two hours.
- **It is no decision.** Add its subject to `only_show`. The comment says what the subject
  is.
- **Another pull request has the same commit.** The two share one status, and it is the
  worse one. Close the other one, or add a commit to yours.
- **crag could not look.** The red line then leads to the reason. A required check stops
  every merge while the server of your core is away. A pull request that has passed stays
  green.

A decision that is made after a pull request passed is asked about at its next push.

## Settings of the action

| | | |
|---|---|---|
| `key` | | The line `crag check key` printed, from a secret |
| `record` | | A file on the default branch that `crag core export` wrote, instead of a key |
| `warn` | `false` | Show the decisions and hold nothing back |
| `show-words` | `false` | Write what was decided in a public repository too |
| `token` | the workflow's own | The token of a GitHub App, to have the comment and the check in its name |

It gives `state` (`passed`, `waiting` or `unreadable`), `decisions` (how many) and
`waiting-for` (names on GitHub). It runs on Linux x64 runners.

Each look takes about a minute of GitHub Actions, the ones every two hours as well. To use
less, change the line under `schedule` in `crag.yml`.

## Who can read what

- **Everybody who can see the pull request** reads the decisions about its files, each with
  the whole note. In a public repository that is everybody on the internet, and anybody can
  open a pull request that touches every file. So there the comment names the person, the
  date and the file, and leaves out what was decided until you set `show-words`.
- **The key** reads every note of the core. The check opens them in memory on the machine
  that runs the workflow, checks every signature, and keeps nothing: no file, no cache,
  nothing in the log. `crag core remove-member acme/backend github` takes the key back.
- **With `record`** no key is needed, and everybody who has the repository can read the
  whole core.

## Pull requests from strangers

- No code of a pull request is checked out or run. Git fetches its commits, for the names
  of the files.
- Who is who, which core is meant and the record file are read from the default branch. A
  pull request that changes them changes nothing until it is merged.
- The workflow that has the key runs as it is on the default branch, and GitHub wakes it
  when a pull request is opened, changed, closed or goes into another branch.
- **An approval that is taken back** GitHub tells only to workflows the pull request itself
  can change. One that keeps `crag-asks.yml` from running can stay green for up to two
  hours after that.
- **Anybody who opens a pull request can add a job called `crag / decisions`** and have it
  pass. GitHub then wants both to pass, so the red one of crag holds. Until crag has
  answered, about a minute, theirs is the only one. Somebody who can push to the repository
  can also set a status of that name by hand. To rule both out, give the action the `token`
  of a GitHub App of yours, and require the check from that app.

## What it cannot know

- **Whoever writes in the core is trusted.** They can delete any note, and the date of a
  note is their own word. crag asks all the same when whoever works on a pull request
  deleted somebody else's note while it was open, and never takes a note for older than what
  it replaces.
- **A server that holds back the newest notes** cannot be noticed. One that lost some of
  the others can, and then the check is red.
- **Files in another repository**, also in a submodule, are not part of a decision here.
- **What became of a file** crag works out from your history. When it cannot tell, the log
  says which file, so that somebody can save the decision again.
