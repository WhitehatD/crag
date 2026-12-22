# crag check

When a pull request changes a file your team made a decision about, crag shows the
decision and waits for the person who made it. It never says that the change is wrong.

> **Emily Carter**, December 18, 2026. Signed
>
> Prices include tax. Don't add it at checkout.

The check is called `crag / decisions`. It is red while it waits, and it turns green
when that person approves the pull request or replaces the decision with a newer one.

## Turn it on

You need a [shared core](https://crag.sh/docs/teams), and `.crag/core` in the
repository. `crag core use acme/backend` writes that file.

1. **Make a key.** On the machine that shared the core, run

   ```
   crag check key acme/backend
   ```

   It prints one line. The line reads your team's decisions and can do nothing else.

2. **Save it on GitHub.** Under Settings, Environments, make an environment called
   `crag`, allow only your default branch to use it, and add the line there as the
   secret `CRAG_CHECK_KEY`.

   Private repositories on GitHub's free plan have no environments. There, add it under
   Settings, Secrets and variables, Actions, and take the part called `environment` out
   of `crag.yml`. Anybody who can push to the repository can then read the key.

3. **Say who is who.** Put this on your default branch as `.crag/check.toml`, with a
   part for each person. `crag core writers acme/backend` lists the names of the
   writers.

   ```toml
   stand_in = []                          # who may answer for anybody

   [people.emilycarter]                   # her name on GitHub
   name = "Emily Carter"
   writers = ["emily", "emily-desktop"]
   stand_in = ["joshmiller"]              # who may answer while she is away

   [files]
   ignore = ["**/*.lock"]                 # files that bring no decision up

   [decisions]
   wait_for = ["*"]                       # subjects that wait, the others are shown
   ```

4. **Add the two workflows.** Copy [`crag-asks.yml`](workflows/crag-asks.yml) and
   [`crag.yml`](workflows/crag.yml) to `.github/workflows/` on your default branch.
   Then start the workflow `crag` once by hand, and every open pull request gets its
   answer.

5. **Make it required.** In the rules for your default branch, require the status check
   `crag / decisions`. Now the merge button waits too.

To try it first, set `warn: true` in `crag.yml`. It shows the decisions and holds nothing
back.

## When it waits for too long

- **The person is away.** Nobody else is asked unless `.crag/check.toml` names somebody
  under `stand_in`. An administrator of the repository can merge past a required check,
  unless you have turned that off.
- **The decision was replaced.** GitHub is not told of that. Tick "Look again now" in the
  comment, or wait: it looks again by itself every two hours on weekdays.
- **The approval does not count.** An approval counts when the version it was for
  already changed the file.
- **A newer note of whoever opened the pull request** does not answer for somebody
  else's decision. Agents save notes while they work, and the pull request would answer
  for itself.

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

## Who can read what

- **Everybody who can see the pull request** reads the decisions about its files. In a
  public repository that is everybody on the internet, and anybody can open a pull
  request that touches every file. So there the comment names the person, the date and the
  file, and leaves out what was decided until you set `show-words`.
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
- The workflow that has the key runs as it is on the default branch.
- Somebody who can push to the repository can set a status of the same name by hand. Only
  a check that a GitHub App owns stops that.
