# The pages a prompt is about

A project's own notes, rules, docs and memories are Markdown files, whichever tool keeps them. How crag finds
the ones a prompt is about (`crag_find::pages`), how the program uses that (`crag_core::pages`), what it costs, and
what was tried for it. Measured on 23 December 2026 on the open questions of `bench/pages`: three invented projects
with 460 pages, 270 prompts with an answer in them, 60 that need no page. The finder was made without the sealed
questions.

## How

1. **A page is read when it changes** (`Reader::entry`): its words, the word pieces the encoder of notes adds, and
   vectors of a second network, one for each 700 bytes under the page's title and one for each 300 bytes of its sentences alone.
2. **The entries of a project become one shelf** (`shelf`), a single run of bytes that holds all a prompt needs.
3. **A prompt is held against it** (`Shelf::find`): the spelling is put right by the project's own words, the network reads the
   prompt, and each page is weighed. At most three come back, each with how sure it is, or none.
4. **The best one is quoted** from the file as it is at that moment (`passages::hand_over`), under a sentence that says
   where the other pages are.

The second network is IBM's granite-embedding-107m-multilingual (Apache-2.0) cut down to 13.5 MB: 35,282 of its 250,002
vocabulary entries, and every weight in one of sixteen steps (`tools/encoder/vectors.py`). It knows English, German and Dutch.

## In the program

**When.** A prompt writes down in which project it was given, and that is all a hook does for it. `crag tidy` looks at
the files, has the networks read each page, and makes the shelf, in pieces of about half a second and at the lowest
priority. Nothing is read of a project nobody asked anything in; `crag index` in a project counts as asking. Until its shelf is there, a prompt gets no page. The files are looked at again
when an agent wrote a page, when a prompt found one that is not as it was, and otherwise at a prompt 20 minutes later.

**Which files.** All Markdown of the repository (`.md`, `.mdc`, `.mdx`, `.markdown`) that git keeps or does not
ignore, in any folder, so the rules of every tool are in it. Without git, or where git cannot answer, the folder is
searched and its `.gitignore` files are read by crag. One with more than 20,000 files and folders is then taken for no
project, and nothing is looked for on another computer. Then the folder an agent keeps for this project in the home
folder:

| | |
|---|---|
| Claude Code | `~/.claude/projects/<path>/memory`, one for all worktrees |
| Qwen Code | `~/.qwen/projects/<path and hash>/memory` |
| Gemini CLI | `~/.gemini/tmp/<name>/memory`, where the file `.project_root` names the project |
| Grok Build, its memory v2 | `~/.grok/memory-v2/workspaces/<name and hash>` |
| Codex | one folder for all projects: left out, since nothing says which note is about which |
| Cursor, Copilot, Kiro, Devin, Factory Droid, OpenCode | none that is a file and belongs to one project |

**Which not.** What an agent is given anyway (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`), skills and commands, what only points
to pages (`MEMORY.md`, a list of links), licences, lists of versions, forms, vendored folders, what says that a program made it, links to
other files, files with less than a sentence, and files over 100 KB.

**The limit.** 2,000 pages and 4 MB of text a project. Above either, the pages that changed longest ago are left out, and
`crag status` says how many.

**Worktrees.** What was read of a text goes by its name and its words, so it is read once however many worktrees have it. Each
worktree has a list of its files, and those with the same pages share a shelf. A new worktree uses the shelf of another one until it
has its own, with its own paths. The pages of a folder nobody used for 30 days go, and so do those beyond the 64 folders used last.

**When a page changed** is what the page says (`modified:`, `updated:`), or else the last commit that touched it. Only without
both, or when it differs from that commit, it is the time of the file.

**At a prompt.** The page is looked for on a second thread, while the notes are. Once the notes are there they wait 400 ms at the
most. The best page is read from the disk at that moment. If it changed, it is quoted as it is now; if it is gone, the next one is
taken. A page that was quoted in the session gets its line alone the second time, unless it changed since. A shelf that is
damaged or of another version is silence and is made again. A page that makes the reading fail costs that page only.

**Who gets it.** Every agent whose prompt hook takes text. Cursor, Grok Build and any client without crag's hooks get the same block
with the reply to `recall`, once a session.

**What is left alone.** Every page is asked about with the same rules as everything else, when it is read and when it is handed over, so a
folder that is kept out later is silent at once. Its words go from the file when it is put on the list, or with the next `crag tidy` for a repository
that carries `.crag/keep-out`. `crag forget folder` erases what was read there. A part of a project that was forgotten is read again only when a page
in it is written anew. Secrets are blacked out before a page is read and again before it is quoted, and a key of many lines leaves as many lines, so the numbers of the lines stay right.
Nothing of it is signed, shared or sent.

**The switch.** `crag pause pages` turns it off and erases what was read. `crag resume pages` turns it on. It is `pages = false` in `~/.crag/config.toml`.

**The tables** (migration 83): `page_place`, a folder somebody works in; `page_file`, its pages; `page_text`, what was read of each different text; `page_shelf`.

## What it finds

A right page among the three shown, of 270:

| | right | right page first | quiet of 60 that need none | outdated page shown |
|---|---|---|---|---|
| plain word search | 125 (46.3%) | 30.7% | 0 | 20.4% |
| an outside tester's hook: words and vectors of a 2.3 GB model | 141 (52.2%) | 37.4% | 30 | 16.7% |
| **`pages`** | **199 (73.7%)** | 50.7% | 34 | 5.9% |
| `pages` built without the network | 164 (60.7%) | 44.4% | 18 | 5.9% |

The program itself, asked through its prompt hook with an empty memory, comes to the same: 199 of 270 and 34 of 60 quiet, and without the
network 164 and 18. It adds 347 tokens to a prompt on average, silent ones counted as none.

Against the hook that is +21.5 points, 95% interval +16.3 to +27.0. With weights and floor set on two projects and used on the
third it is 196 of 270, and 34 of 60 quiet.

`Found::sure` is a chance and can be taken for one. With weights fitted on the other projects: where it said 0.60 on average the first
page was right on 59%, at 0.80 on 78%, at 0.39 on 39%, at 0.96 on 90%. It does not say whether the answer is written down at all: on prompts that no page
answers it says 0.59 in the middle.

## What each part is worth

One taken away at a time, weights fitted anew without the judged questions. Hits of 270 are coarse, so the change of the
mean log-likelihood of the right page is what decides. No floor here, so that the whole finds 201:

| Without | right | right page first | likelihood, 95% |
|---|---|---|---|
| nothing | 201 | 137 | |
| the network | 163 | 120 | -0.76 (-0.91 to -0.62) |
| its vectors of long passages | 190 | 132 | -0.23 (-0.30 to -0.15) |
| its vectors of a few sentences | 194 | 123 | -0.10 (-0.15 to -0.05) |
| replaced pages | 193 | 129 | -0.12 (-0.18 to -0.07) |
| spelling (measured before the vectors of sentences were there) | 186 of 193 | 119 | -0.11 (-0.19 to -0.04) |
| the number of a page's long passages, which counts against it | 193 | 135 | -0.09 (-0.13 to -0.05) |
| word pieces | 199 | 132 | -0.07 (-0.12 to -0.03) |
| words | 193 | 138 | -0.04 (-0.09 to -0.00) |

## What won nothing beside the rest, and is not here

- the prompts after which an agent opened a page, as words of the page or as vectors of it
- word pieces of a page's best part instead of all of it, or beside it; the page's words as one text without its labels
- a second way to put spelling right
- other cuts of the long passages: 150 to 1,500 bytes, under the title alone, with the path. Every sentence alone finds a little
  more than 300 bytes of them together, within chance, for four times the room
- vectors taken around the middle of their project, or less what a page is near to on average
- teaching the network further, on 238,000 public pairs of texts, how two large ones order them (snowflake-arctic-embed-m-v2.0 and
  bge-m3, 2.5 hours on 4 vCPU). It finds more of such pairs then, and no more of these pages: 201 as before, and 195 when it learns from the first one
  alone. Nearness also tells less well whether any page is meant: 20 and 19 of 60 prompts stay quiet instead of 34. The two large
  ones themselves, in its place and before the vectors of sentences were there, found 205 where it found 193
- a page's age, its links, its folder, what the session asked before
- text in quotation marks left out when it is decided whether to be quiet: 42 instead of 34 of 60 stay quiet, but a prompt that quotes an
  error message would be silenced too, and the set has none

## What it costs

The finder alone (crag-find's example `pages`): x86-64, one core of a sandbox, a static program, a new process for each prompt as a hook is:

| | with the network | without |
|---|---|---|
| program, Linux x64 | 22,156,624 bytes | 8,577,200 bytes, 0.18 MB over the 8 MB of `footprint.md` |
| a prompt, all of it: shelf read, pages found, the best one read and quoted | 8.6 ms, 95th percentile 11.1 | 0.8 ms, 1.4 |
| the same in a project of 3,680 pages | 11.9 ms, 14.5 | not measured |
| a page, when it changes | 0.35 s of a processor | 0.06 s |
| kept for a page | about 6.5 KB, and 5 KB on the shelf | 3.3 KB, 2 KB |
| a project's shelf made anew, 225 pages; 3,680 pages | 25 ms; 265 ms | 17 ms |
| memory of a prompt, at most | 11 MB; 17 MB with 3,680 pages | 11 MB |

The whole prompt hook, as a harness starts it, against the same program without pages. The memory is made up (6,000 notes, 20,000
things seen), the project has 225 pages, 200 prompts:

| in the middle, 95th percentile | without pages | with | turned off |
|---|---|---|---|
| Linux, 4 vCPU of a sandbox | 12.6 ms, 21.1 | 17.0 ms, 29.5 | 12.4 ms |
| the same again | 12.7 ms, 27.3 | 17.4 ms, 30.0 | 12.7 ms |
| Windows, a laptop, 300 prompts | 16.6 ms, 22.9 | 21.0 ms, 27.1 | 17.2 ms |

On the same laptop while it was busy with other work, an earlier build took 40.1 ms against 31.8.

A project over the limit, 2,000 pages of 2 KB: 1,951 were read and 49 left out. In an otherwise empty memory a prompt took 17.1 ms there
(95th percentile 23.1), and 6.7 (9.4) with pages turned off. Reading them took ten minutes on 4 vCPU at the lowest priority. The ledger's file had 32 MB
then, 7.4 of them the shelf. A prompt took 36 MB of memory at most, and 13 without pages.

- Most of what the finder takes is the network reading the prompt: 8 of 11 ms on one thread. So the hook begins with it before the ledger is
  open, and shares it over two threads on a computer with four processors and three on one with eight. The bytes that come
  out are the same. The shelf is read in half a millisecond, on Windows in 1.2.
- A page costs by its length: a quarter of a second of a processor for each 1,000 bytes. Those of the set have 1,400.
- All of a shelf is read for each prompt. With the vectors of sentences 3,680 pages would take 18.4 ms at the 95th percentile, so projects of
  more than 1,500 pages do without them and find what they found before: 190 of the 270.

## What is not known

- **The figures are kind to what was built.** Every choice was made on these 270 prompts. Only the weights and the floor were also tried on a
  project they were not set on.
- **Nobody has measured it on long documents.** The pages of the set have 1,400 bytes. crag's own repository has 27 pages, some of 20 to
  90 KB. Of six questions we asked there, five brought the right page among the three, and three of them quoted it. Six questions
  are no measurement.
- In the set the newer page is always the right one. Somebody who asks how a thing used to be gets the newer page.
- Of 49 pages that are replaced 36 are seen, and one is taken for replaced that is not. This needs to know which page is newer:
  after a fresh checkout every file is equally old, so the date has to come from git or from the page.
- Without the network a floor hardly works: 18 of 60 stay quiet.
- Most prompts still missed say another word for the thing ("credential" for "key"), or are in another language than the page.
