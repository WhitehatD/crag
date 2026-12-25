# Installing crag for each agent, on a clean machine

    sh tests/install/run.sh <crag program> <agent> [options]

Give it a crag built for Linux and one of the names `crag agents` lists,
`cursor-cli` or `grok-cli` for the older programs their maker calls legacy, or
`all`. In a new home folder for each scene it installs crag as a new person
would, checks every file, runs every hook and the MCP server the way that agent
runs them, installs again, uninstalls, and compares the person's files with
what they were. It prints one line per check and a count, and exits 1 when a
check failed. A run of one agent takes about 10 seconds.

It needs Linux, Python 3.11, git, and Node.js for OpenCode's plugin. Use a
container or a sandbox. Reports to crag are off (`DO_NOT_TRACK`).

## Scenes

| Scene | What it is |
|---|---|
| `clean` | crag was never here, and nobody is at a terminal. Files, hooks, MCP, eight sessions, a second install, uninstall |
| `terminal` | Somebody types the installer into a terminal, answers what it asks, and closes it |
| `own` | The person already has hooks, servers and instructions of their own, in files they wrote by hand, private, one of them a link into a dotfiles folder |
| `commented` | Their settings file has comments. Only for agents that document they read them |
| `family` | The two programs of Grok Build beside each other: the desktop app, once Cursor, and the CLI. The CLI alone where an older crag saw a Cursor, and the old Cursor CLI after it has become the new one. Only for the CLI and the one before it |
| `real` | The agent's own program, with `--real` |
| `beside` | The same with what the desktop app leaves in the home. Only for Grok Build CLI and the one before it |
| `codespace` | `systemctl` does nothing and ends with 0, as in GitHub Codespaces and Microsoft's dev container images. Only when asked for |

`--scene NAME` runs one, and may be repeated. `--json FILE` writes every check
with its full reason. `--keep` leaves the homes behind. `--answer 'PATTERN=TEXT'`
is what the person at the terminal says to a question; one that no pattern
matches gets a yes if it offers one, else Enter. `run.sh -h` lists the rest.

`install.sh` is run as it is, with a `curl` in front of it that serves the
program under test as the latest release. `--no-install-sh` runs `crag init`
alone. The agents that are installed on the computer this runs on are kept out
of the test: their programs are taken off its PATH.

## What is checked

`tools.py` says, for each agent, which files, hooks and keys there should be,
what the agent sends for each event and how it reads the answer. It is written
from the agents' own pages and source, named there with the date or commit, and
not from crag's code. What no page or source says is listed as `unconfirmed`
and printed at the end of a run: a failed check that rests on one of those needs
the real payload before it is believed.

To get a payload, give the agent a hook of your own that runs
`cat >> payloads.jsonl`, use it once, and correct `tools.py`.

## The real program

    npm install --prefix ~/agent @anthropic-ai/claude-code
    sh tests/install/run.sh crag claude-code --real ~/agent/node_modules/.bin/claude

Somebody uses the program once before crag. After the install it is asked what
it made of crag's entries, and then it runs three sessions: one reads a file,
changes it and saves a note, one asks about it, and one only touches the file.
Then its agent tries to mark a decision "ask me first" by itself, somebody asks for it in
Romanian, ends it, and asks once more by the number of the note while the agent does nothing.
What reached the model is read from the requests themselves, because the model
is a script on the same machine (`fake_model.py`). No account is used: the key
it is given is not one.

`REAL` in `tools.py` says how to run each program, and where it comes from.
The Grok Build desktop app, the old Cursor CLI and Devin run no prompt before a
login, so of those only what they make of crag's entries is asked: the app is
started on a screen of its own (`xvfb` and `dbus` are needed) and its logs are
read. Kiro does not say even that. To add one, say
how it runs a single prompt with no terminal, how it is pointed at another API
address, and what its own tools to read, edit and save are called.

Some programs run more than one way, chosen with a variable: `CODEX_MODEL`
(whose settings to run with) and `DROID_MODEL` (`scripted`, `script` or `gpt`:
how it hands its tools to a model).
