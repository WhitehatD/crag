# crag check

When a pull request changes a file your team made a decision about, crag shows the
decision and waits for the person who made it. It never says that the change is wrong.

> **Emily Carter**, December 18, 2026. Signed
>
> Prices include tax. Don't add it at checkout.

The check is called `crag / decisions`. It is red while it waits, and it turns green
when that person approves the pull request or replaces the decision with a newer one.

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

5. **Start it once.** Under Actions, run the workflow `crag` by hand. Every open pull
   request gets its answer.

6. **Make it required.** In the rules for your default branch, require the status check
   `crag / decisions`. Now the merge button waits too.

To try it first, set `warn: true` in `crag.yml`. It shows the decisions and holds nothing
back.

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
