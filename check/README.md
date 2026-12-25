# Ask me first

Say "ask me first" to your agent about a decision. Every agent on your team is then told
to ask you, and a pull request that changes the files it is about waits until you approve
it.

> **Ask Emily Carter first**
>
> Emily Carter asked to be asked before this changes. This pull request changes
> `.env.test`.
>
> Tests never run on the live database. They delete everything.
>
> It waits until Emily Carter approves this pull request or no longer asks.

Every other note your agents saved about those files is there too, folded away. It never
holds anything up, whoever wrote it.

crag can tell an agent to ask you. It cannot stop one. The pull request is where it waits,
and there the check says who wants to be asked and what about. It never says that the
change is wrong.

## Share your notes first

A pull request can only wait for a note your team shares. For that you need a server of
your own that GitHub can reach, and [its guide](../deploy/serve/README.md) sets one up.
Then, on the machine that has your notes, in your copy of the repository, run

```
crag core new acme/backend
crag core share acme/backend --server https://cores.example.com --admin-token <the token>
crag core use acme/backend
crag core invite acme/backend --label "Josh Miller"
```

`share` puts the core on your server, sealed with a key the server never gets. Sharing
through crag.sh, without a server of your own, is not open yet. `use` has this
repository save there from now on, and writes `.crag/core` for you to commit. `invite`
prints one line for one person, who types `crag core join` and that line. The name after
`--label` is what agents call that person. Whoever made the core is called after their
computer.

A note you saved before that is only on your computer, and so is a mark on it. `crag
ask-first` says so, and `crag core move acme/backend 12` puts note 12 in the core.

## Mark a decision

Talk to your agent as you always do. You need no command, no number and no certain words, and
it is the same in every tool and in any language.

- **To be asked.** "Tests never run on the live database. Run it by me before anyone changes
  that." The same goes for something you decided long ago. "From now on nobody changes the
  refunds without me."
- **To end it.** "You can change the test database on your own from now on." Or for several at
  once, "you don't have to ask me about any of these anymore."
- **To see it.** "What do I want to be asked about?"

Your agent understands you and hands crag your sentence. crag looks whether you really typed
it, so an agent cannot do either without you. When one ended because of words crag does not
know itself, the agent is told to tell you, and "ask me first about the test database" brings
it back.

Whoever prefers commands has `crag ask-first`, `crag ask-first 12` and `crag ask-first --stop
12`. The number is that of the note.

crag looks in the session the agent works in. When no hook of the tool says which session
that is, it looks at what you typed in that tool in the last day.

Claude Code, Codex, Qwen Code and OpenCode tell crag which messages you wrote and which the
tool wrote itself. The others do not, and there every message they pass on counts as yours.

The mark stays when somebody saves a newer note about the same thing. Whoever changes the
decision still has to ask you, and you see both notes. When you mark your own newer note,
that one counts from then on.

It also stays when somebody else deletes the note. Its words are gone then, but a pull
request that changes its files still waits for you. `crag ask-first` lists it, and you can
end it there. When you delete the note yourself, that ends it.

## Turn on the check

In your copy of the repository, on a machine that has the shared core, run

```
crag check setup --core acme/backend
```

It writes the two workflows, `.crag/core` and `.crag/check.toml`, and then says the same
steps as here with the names of your repository in them. A file that is there already stays
as it is. Run it again when somebody joins, and it shows the part to add for them.

1. **Keep the key on GitHub.** The key is one line. It reads your team's notes and can do
   nothing else. It belongs in an environment that only your default branch can use.

   ```
   gh api -X PUT repos/acme/shop/environments/crag -F "deployment_branch_policy[protected_branches]=false" -F "deployment_branch_policy[custom_branch_policies]=true"
   gh api repos/acme/shop/environments/crag/deployment-branch-policies -f name=main
   crag check key acme/backend | gh secret set CRAG_CHECK_KEY --env crag --repo acme/shop
   ```

   The website can do the same. Under Settings, Environments, make an environment called
   `crag`, allow only your default branch to use it, and add the line there as the secret
   `CRAG_CHECK_KEY`.

   Private repositories on GitHub's free plan have no environments. There, add it under
   Settings, Secrets and variables, Actions, and take the part called `environment` out
   of `crag.yml`. Anybody who can push to the repository can then read the key.

2. **See who is who, and merge.** `.crag/check.toml` has a part for each person who writes
   in the core. `crag check setup` guesses their names on GitHub from the commits, and marks
   each guess.

   ```toml
   stand_in = []                          # who may answer for anybody

   [people.emilycarter]                   # her name on GitHub
   name = "Emily Carter"
   writers = ["emily", "emily-desktop"]   # as `crag core writers` lists them
   stand_in = ["joshmiller"]              # who may answer while she is away
   guess = true                           # take this line out when it is her

   [files]
   ignore = ["**/*.lock"]                 # files that bring no note up
   ```

   A guess counts for nothing. Anybody on GitHub could have that name, and would answer
   for her.

   Say "ask me first" about `.crag/check.toml` and `.github/workflows/crag.yml` as well.
   Whoever changes those can change who answers for you. A pull request that edits
   `.crag/check.toml` or `.crag/core` always gets a comment that says so.

   Then merge the files into your default branch. Without crag at hand, copy
   [`crag-asks.yml`](workflows/crag-asks.yml) and [`crag.yml`](workflows/crag.yml) to
   `.github/workflows/`.

   In a public repository GitHub does not run `crag.yml` for a pull request until you
   allow it. Under Settings, Actions, Policies, allow `pull_request_target` for this one
   file.

3. **Have the merge button wait.** The check is called `crag / decisions`. It is red while
   somebody has to be asked. The merge button waits for it once you require it, in the rules
   for your default branch. `crag check setup` prints the command. An administrator can
   still merge by changing the rule.

Then try it. Mark a note, and have somebody else open a pull request that changes a file it
is about. One you open yourself passes at once, because GitHub lets nobody approve their own.

## What counts as an answer

- **An approval of whoever asked.** It counts while the files are as they were when that
  person approved. When one of them is changed again, or the pull request goes into another
  branch, crag asks again. What else changes in the pull request does not matter, and
  neither does bringing the branch up to date.
- **They no longer ask.** GitHub is not told of that. Tick "Look again now" in the comment,
  or wait. It looks at every open pull request by itself every two hours.
- **An approval of somebody who stands in**, when `.crag/check.toml` names them. Nobody else
  is ever asked, and nobody stands in for a pull request with their own commits in it.

A newer note answers nothing, whoever saved it. Agents save notes while they work, and one
that says "tests pass" was not meant as an answer.

An approval counts only from somebody who may write in the repository. In a private one it
is enough that they can see it.

A pull request you opened does not wait for you, also when your agent opened it in your
name. That is so for everything in it, also for commits somebody else pushed to your branch.
The check and the comment name whoever GitHub knows those to be by.

## Let an agent repair it

Nobody has to answer when the pull request no longer changes the files a marked note is
about. The check is then green at the next push. So an agent that repairs pull requests
can take the change back and find another way, before the person who asked has looked.
The comment has what it needs, which is the decision, the file and who asked.

[`crag-fix.yml`](workflows/crag-fix.yml) does that on GitHub. When a pull request waits, an
agent gets crag's comment and changes the branch, and crag looks again. `crag check setup`
does not write this file, so that nobody gets an agent they did not ask for.

1. **Copy the file** to `.github/workflows/` on your default branch, beside `crag.yml`. At
   the top of it, `TEST` is the one command the agent may run. Put in what runs your tests.
   The file says where to add what they need, such as `npm ci`.

2. **Give the agent a key.** It belongs in an environment that only your default branch can
   use, and not in the one that has `CRAG_CHECK_KEY`.

   ```
   gh api -X PUT repos/acme/shop/environments/crag-fix -F "deployment_branch_policy[protected_branches]=false" -F "deployment_branch_policy[custom_branch_policies]=true"
   gh api repos/acme/shop/environments/crag-fix/deployment-branch-policies -f name=main
   gh secret set ANTHROPIC_API_KEY --env crag-fix --repo acme/shop
   ```

   The last line asks for the key. Make one for this alone, with a limit on what it may
   spend. With a Claude subscription, call the secret `CLAUDE_CODE_OAUTH_TOKEN` and paste
   the line that `claude setup-token` prints.

   Private repositories on GitHub's free plan have no environments. There, add the secret
   to the repository and take the part called `environment` out of the file.

3. **Or take another agent.** The file starts Claude Code in one step. Any agent that runs
   in a terminal can take its place, and a comment there says what it gets.

**What it costs.** Every look of crag starts a run, which takes GitHub Actions about a
minute. A repair takes about three more, and what your tests need. The agent cost about 10
cents with Sonnet and 1 cent with Haiku, in a sample of a few small files. In a large
repository it costs more. `--model` in the file says which one it is.

**What it leaves to people.**

- Pull requests from forks, and drafts. Whoever opens one from a fork can write into it what
  your agent then reads. To keep an agent off a branch of your own, make it a draft.
- A pull request opened by the person who asked, one they approved in an earlier version,
  and one where crag does not know who they are on GitHub.
- Everything after the second try. An agent tries once on a commit and twice on a pull
  request, and then says so there. Delete its comment to let it start again.
- `.crag` and `.github`. When the agent changes something in there, nothing is pushed.

It repairs one pull request after each look of crag. So when many wait, or for a second try,
it can take two hours or more until it is their turn.

**What the agent can do.** It reads your repository, edits files and runs your tests. It has
no token that can write on GitHub, so it cannot push, approve or change the check. A second
job, which runs nothing of the pull request, pushes what it changed.

It cannot answer for the person who asked. It cannot approve in their name, and a newer note
answers nothing. What it writes into `.crag/check.toml` counts only once that is merged, and
the comment says that the file was edited.

**What to know before you turn it on.**

- **Read what the agent did.** The check goes by files. It does not see a change that comes
  to the same thing in a file no note is about.
- **Your other checks wait after the push** until somebody presses "Approve workflows to
  run" in the pull request. GitHub asks for that when a workflow pushes.
- **The tests are code of the pull request.** Whoever can push a branch decides what runs
  next to the agent. Claude Code starts them in a sandbox that keeps its key from them, but
  they can reach the internet, and no sandbox is perfect. What you add to set up your tests
  runs without it. Another agent may have none.
- **In a public repository** crag's comment leaves out what the note says, and then the agent
  does not know it either. It can still put the file back.

To build your own, use what the action gives. `state` is `waiting` while somebody has to be
asked, and `waiting-for` names them. The same two are good for a message to that person.

## Read everything that was decided

```
crag check --page
```

writes one page with every note about the files of the repository. It shows who said it,
when, whether it is signed, who wants to be asked first, what is still open, and what stood
before. It opens with a double click and needs no internet, so your agent can make one for
somebody who never opens a terminal.

The page is a file because no server can read your notes. Only your account can read it
where it is written. Whoever you give it to can read everything in it.

## When it waits for too long

- **The person is away.** Nobody else is asked unless `.crag/check.toml` names somebody
  under `stand_in`.
- **The person's seat in the core has ended.** Whoever stands in is asked. Without one
  nobody is, the check is green, and the comment says so. When the person only has another
  computer now, add its name to their `writers` in `.crag/check.toml`. Then it waits for them
  as before.
- **Somebody marked too much.** Only they can take it back. `.crag/check.toml` can name
  somebody who may answer in their place, and an owner of the core can end their seat.
- **crag does not know who somebody is on GitHub.** The line beside the check says it. Add
  them to `.crag/check.toml`.
- **Another pull request has the same commit.** The two share one status, and it is the
  worse one. Close the other one, or add a commit to yours.
- **It says "before this goes into main" and is not green.** The pull request goes into a
  branch that takes everything, and passes there. What that branch has already changes
  something in `main` that somebody wants to be asked about. GitHub keeps one answer for a
  commit, so a green one here would be green there too. It turns green once `main` has the
  rest. For a branch that requires this check itself, crag looks no further.
- **crag could not look.** The red line then leads to the reason. A required check stops
  every merge while the server of your core is away. A pull request that has passed stays
  green.

Every look works out what is true now. When somebody says "ask me first" after a pull
request passed, it waits from the next look on.

## Who writes the comment

Install the crag app for the repository, and the comment, the check and the request for a
review come from crag. Without it they come from `github-actions`, and everything else is
the same.

The workflow says `id-token: write` for that. With it GitHub gives the run a signed line
that says which repository it is of. Our server reads that line and gives back a token of
the app for this one repository. crag writes the answer with it, reads nothing with it, and
ends it when it is done. To do without, take the line out of `crag.yml`.

A company can use an app of its own. Give the action its `token`.

## Settings of the action

| | | |
|---|---|---|
| `key` | | The line `crag check key` printed, from a secret |
| `record` | | A file on the default branch that `crag core export` wrote, instead of a key |
| `show-words` | `false` | Write what the notes say in a public repository too |
| `token` | | A token of your own GitHub App, to write the answer in its name |

It gives `state` (`passed`, `waiting` or `unreadable`), `asks` (how often somebody asked to
be asked), `notes` (how many others there are) and `waiting-for` (names on GitHub). It runs
on Linux x64 runners.

Each look takes about a minute of GitHub Actions, the ones every two hours as well. To use
less, change the line under `schedule` in `crag.yml`.

## Who can read what

- **Everybody who can see the pull request** reads the notes about its files. In a public
  repository that is everybody on the internet, and anybody can open a pull request that
  touches every file. So there the comment names the person, the date and the file, and
  leaves out what the note says until you set `show-words`. It writes nothing there about a
  note nobody asked to be asked about.
- **The key** reads every note of the core. The check opens them in memory on the machine
  that runs the workflow, checks every signature, and keeps nothing. No file, no cache,
  nothing in the log. `crag core remove-member acme/backend github` takes the key back.
- **Our server** learns the name of the repository and who started the run when the crag app
  is used. It is told nothing about the notes or the pull request. GitHub lets every app that
  may comment on pull requests read them as well. Ours is not used for that.
- **A mark** keeps the names of the files the note was about, also after the note is deleted.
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
  can also set a status of that name by hand. crag writes its own over it at the next look.
  A rule that takes the check from the crag app alone ends both.
- **A commit that passed into a branch that requires this check** is green for about a
  minute when it goes into another one, until crag has looked there.

## What it cannot know

- **Who sat at the computer.** A mark says that this person's computer signed it, after a
  message that was typed there. An agent that sets out to pretend can write such a message.
- **What you meant.** "Ask me first before you delete anything" has the words too. An agent
  that takes that for a note marks one note with it, and `crag ask-first` shows which.
- **Whoever writes in the core is trusted.** They can delete any note, and mark as many as
  they like. They cannot take back what you marked.
- **A server that holds back the newest notes** cannot be noticed. One that lost some of
  the others can, and then the check is red.
- **Files in another repository**, also in a submodule, are not part of a note here.
- **What became of a file** crag works out from your history. When it cannot tell, the log
  says which file, so that somebody can save the note again.
