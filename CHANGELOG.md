# Changelog

All notable changes to crag are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- A note's `subject`: a short key its agent names. The newest live note on a
  subject is its current value; a search that finds an older one is answered
  by the newest, with the older said under it (`earlier on this subject`).
  The agent never has to find or cite the note it supersedes.
- A note's `headline`, one line written by the saving agent, shown first.
  Each note's sentences are embedded with it, and a hit is delivered by the
  sentence nearest the query.
- The prompt hook searches with the prompt, the end of the agent's last
  reply (recorded at each turn's end from Claude Code's and Codex's `Stop`)
  and, fused, the session's last touched files and recall queries.
- Mid-turn delivery: when a session saves a note, the files it edited are
  recorded with it (`note_edits`). A tool call that touches one of those
  files gets that note, once, by an indexed path lookup.
- `crag init` keeps a marked block in each harness's instruction file.
- `crag index` embeds every note at once, at idle priority.
- `bench/`: the replay of real prompts against Mem0, Graphiti, vector search
  and BM25, and the STALE runner.

### Changed

- `save` takes `headline` and `subject`, and optional `refs` (`replaces`,
  `builds_on`, `see`, `unrelated`) and `files`, as fields, never read from
  the story. A save is refused for a missing or malformed field and for a
  file git cannot follow, never for what the note says. `save(note, refs)` declares relations on a note that already exists.
- A replacement carries its whole chain of older values, and an older value
  is quoted, windowed on the query, under the note that replaced it. Lines
  under a note use plain verbs: `replaces #N, which said: "..."`,
  `replaced by #N`, `git since saved:`.
- The daemon serves two calls, `save` and `recall`.

### Removed

- Live checks. A note carries no checks and crag asks nothing of a note's
  words: `propose`, `report`, `retire`, `crag check`, `scan`, `pending`,
  `backfill`, `replay` and `bench`, and the readers, verdicts and status
  blocks behind them. The old tables stay in the ledger as history.
- Any similarity judgement between notes: crag infers no relation from words.
- The prompt hook's word-coverage floor: it delivers recall's top three as
  ranked.

## [1.0.0-alpha.1] - Unreleased

The first release of crag as one Rust binary. A prerelease: the loop runs
end to end on its author's machine; `1.0.0` follows once outside users
have run it.

### Latest

- **Day one.** A repository crag has never seen is a project from its
  first prompt, named after its directory (`my-shop`; `work-crag` when
  another repository on this machine already holds `crag`). Before this, it
  stayed nameless and nothing was delivered or checked in it. Each session's
  first prompt also names the instruction files whose statements no
  `propose` has answered, with the call that checks them, until they are
  answered.
- **The daemon runs at normal priority.** Task Scheduler starts a task
  below normal, and with every core busy (a build, other agents) a
  below-normal daemon answered a prompt's recall in up to 8.5 s, past the
  hook's wait, where at normal it answered in 0.3 s. The daemon raises
  itself at start, and the task `crag init` registers asks for normal.
- **`crag bench <repo>...`** replays a repository's history and counts how
  often its instruction files went on naming a path that was gone: begun
  when the path was removed under the line (or the line was written about a
  path already gone), ended when a person fixed the line or the path came
  back, else open and never counted as confirmed. At each drift's first
  commit crag's own reader is asked whether the path is there. Over 59
  public repositories (77,135 commits): 25 drifts, 7 confirmed, a fixed one
  stayed a median 14 days, and crag's reader names 7 of 7 at the commit it
  began. `--json` for the drifts themselves.
- **Reviewed.** A check is reviewed once a session was shown it beside its
  statement, or when it replaced a check a session was shown. `crag status`
  counts them and `recall(check_id)` says when. The agent reading a
  delivery is the judge of whether a check means its statement, and the MCP
  instructions say to replace or retire one that does not.
- **Fidelity.** A check whose pattern matches only in a comment is refused
  at birth; `crag status` counts placed checks that do not mean what their
  statement means.
- **One fact vocabulary.** What a person or an agent reads about a statement
  is one of five facts: `VIOLATED`, `CHANGED`, `ANSWER`, `HOLDS`, `UNKNOWN`
  (with why: never seen to hold, cannot look from here, not read yet). It is
  decided in one place, `crag-core/src/fact.rs`, and every surface renders it:
  the prompt block, the post-tool line, every MCP reply, the status block,
  `crag check`. The labels `OUT OF DATE`, `VERIFIED`, `PARTLY VERIFIED`,
  `DUE AGAIN`, `UNVERIFIED` and the internal `word`, `dated` and note
  standing are gone. crag says what it saw and never concludes that a
  statement is false: a reading that no longer finds what a statement names
  is `CHANGED`, the agent's to judge.
- A note is summarised by counts per fact (`2 changed · 6 hold`), never by a
  verdict of its own. Recall replies carry `facts` in place of `standing`,
  and each statement `fact` (and `unknown`) in place of `verdict`.
- A check crag has never seen hold no longer counts against its note in
  ranking: crag draws nothing from a reading it has not established.
- An unanswered question is not put in the prompt block; it is asked where
  the agent works on what it reads. An answer that is due again still is.
- A pattern that left a file is attributed to the commit that removed it,
  and "where it went" is only what that same commit (or the working tree)
  added. The search of the whole repository is gone: it offered whatever file
  mentioned the pattern, a test or a doc, as its new home.
- **Anchors.** A check's claim must name what the check reads, word for
  word (`crag-core/src/anchor.rs`): a path or its file name, a pattern (a
  regex by one of its literal runs), a config key or its leaf, a port, a URL
  or its host. `save` and `propose` refuse an unanchored check with the
  reason and the name to use. Every fact takes `anchored` as an input, so an
  existing check that does not name its target is `UNKNOWN (not named by its
  statement)` whatever it reads: it can no longer produce a `CHANGED` about a
  statement that never mentioned the thing that changed.
- **A reading is reused while its file is byte for byte the same.** A
  `path`, single-file `file_contains` or `config_key` check whose target
  hashes to what it held at the reading shown is not read or recorded again:
  that reading is exact. Measured on a copy of the live ledger, the re-read
  phase of a warm recall fell from 76-219 ms to 14-110 ms, and a cold one
  from 656-1466 ms to 137-281 ms.
- **A prompt the harness wrote is not recalled for.** Claude Code hands a
  finished background task to the model as a `<task-notification>` prompt;
  the hook now delivers nothing for it, instead of a full recall that could
  time out while agents run.
- **The daemon is the only writer.** The hook writes nothing: its run tally
  (seen, read, failed, how long) goes to a new `/sighting` route when the run
  ends, the once-per-session post-tool mark to `/shown`, and a tool call to
  `/touch` as before, with no direct fallback. With no daemon, nothing is
  written and nothing is delivered. The hook no longer creates or migrates
  the ledger. A test fails the build if the hook or the MCP bridge gains a
  write.
- **A session's first prompt opens with where the last one left off**: the
  newest session record (handoff) of the projects it stands in, its opening
  and the call that returns it whole.
- **Nothing is said twice to one session.** The daemon records what each
  prompt block showed (`session_delivered`, migration 23); a statement shown
  to a session with the same fact is not shown to it again. A changed fact
  is news, and is shown.
- **The tool list every session carries is half its size**, 14.5 KB to 7.1
  KB. `propose`'s rules for answering a section travel with its listing
  reply (`how_to_answer`, `spec_fields`), read when needed; each tool's
  description is at most 420 characters; the server gives `instructions` at
  `initialize`. A test holds both budgets.
- **`crag scan`, and the first look at `crag init`.** With no agent and no
  model, crag reads a repository's instruction files, finds what they name
  (paths in backticks, `npm`/`pnpm`/`yarn`/`bun run` scripts, `make`
  targets), and checks each. A reference is reported `CHANGED` only with
  git's proof: the commit that renamed or deleted the path, or removed the
  script or target (with what it added in its place). A missing reference
  the history never had is an example or a plan and is not reported. On this
  machine's repositories it read 103 references in under 4 s and found one
  real change: infra-playbook's AGENTS.md names `.crag/governance.src.md`,
  deleted in cee4787.
- The recall log line carries `embed_ms`, `rank_ms` and `read_ms`.
- A history note (superseded, or naming tools that no longer exist) is never
  put in the prompt block. It is still found by `recall`.

### The product

crag is one Rust binary. It keeps, beside every claim an agent can check
(a line of an instruction file, or a note the agent saved), the answer to
whether it still holds, and writes that answer where the agent reads it.

#### What it is
- **One binary, six commands.** `crag init`, `uninstall`, `daemon`, `mcp`,
  `hook`, `check`. Everything else goes through the agent.
- **Five tools.** `save`, `recall`, `propose`, `report`, `retire`, over a
  stdio MCP bridge to one daemon on `127.0.0.1`. The daemon is the one
  writer of one SQLite ledger.
- **Two kinds of source, one engine.** A note the agent saves, and an
  instruction file the repository holds (`AGENTS.md`, `CLAUDE.md`,
  `.cursorrules`, `.github/copilot-instructions.md`). Their checks are read,
  recorded and judged the same way.
- **Eight kinds of check.** `path`, `file_contains` (with an optional
  `glob` over a directory), `config_key`, `git_history`, `port`, `http`,
  `session` (a rule about what the agent did, read from the tool log) and
  `judged` (answered by the agent; may name a `command` the agent runs).
- **One vocabulary.** A reading is `found`, `missing` or `unreachable`;
  against the one before it, `first`, `same` or `changed`; and a claim
  `holds`, is `stale`, `violated`, `unproven` or `not_here`.
- **Trust is earned.** A check is trusted from the first reading crag took
  in which it held: at birth, at the commit its line was written in, or
  later. Prohibitions are trusted at birth. An unproven check is never
  reported as a finding, and no call accepts one by fiat.
- **Born failing, resolved on the spot.** Every new check is read once at
  birth; `save` and `propose` return those that did not hold, with what was
  found and the ways out. A malformed check is refused at birth, never
  stored.
- **The status block.** After every `propose`, crag writes between its own
  markers in the instruction file: stale rules grouped by the commit that
  broke them, violated rules, unproven checks, judged answers, uncheckable
  statements, partly covered checks with their gap, and the sections edited
  since they were proposed.
- **Two moments in the harness.** Each prompt recalls what is relevant
  with its checks read again, and the first prompt of a session says once
  what the session before it broke; every tool call is logged, and names
  once a check it touched that needs proving. The daemon does the rest on
  its own: it reconciles a checkout whose HEAD moved, answers a session's
  rules once it goes quiet, and retires checks that never read anything. A
  hook that fails says so in one line and never fails the session.
- **Recall by words and by meaning**, with a local embedding model and a
  relevance floor; notes that no longer hold, and older handoffs, rank lower.
- **CI.** `crag check` answers the committed `.crag/checks.json` in any
  checkout and fails on a trusted rule that is stale or violated.
- **Harnesses.** Claude Code, Codex and Cursor, declared once each and
  watched for drift.

#### Since the entry above
- **One recall per prompt, however many projects are in scope.** The prompt
  hook used to recall once per project, in series: standing in a workspace
  directory above nine registered repositories cost nine daemon calls and
  blew Claude Code's eight-second hook timeout. `/recall` takes `projects`,
  a list searched as one scope with one ranking (`Scope` in
  `crag-core/src/recall`), and `reread_ms`, how long the caller can wait for
  the delivered checks to be read again; the hook sends half of its own
  wait. Measured on a copy of the live ledger: the workspace prompt fell
  from 2.3 s to 0.15 s, a repository prompt from 0.69 s to 0.42 s.
- **A refresh that fails is said, not hidden.** A recall whose delivered
  checks could not be read again (a ledger error while recording) used to
  return the note with an empty statements list, indistinguishable from a
  note with no checks. It now returns the last readings with
  `refresh_failed` on the hit and on the reply, and logs the cause.
- **A read answers about the checkout the agent stands in.** `save`,
  `recall`, `propose` and `recall(check_id)` pin every project of the
  caller's repository chain (`x-crag-cwd`) to that checkout before reading,
  so an agent in a linked worktree is answered about its worktree, never
  about whichever checkout of the project crag saw last.
- **Recall ranks by what it just read.** The candidate pool is half again
  wider than the reply, every candidate's checks are read, and the pool is
  ranked again on those readings before it is cut: a note that broke since
  it was last read falls on the first recall after the break.
- **`crag status` and `crag --version`.** One read-only screen: the binary,
  the ledger and its schema, whether the daemon answers and which ledger it
  serves, how many notes carry a check, how many checks are trusted, and
  per harness and moment how often the hooks ran, failed, and how long they
  took on average and at worst.
- **A judged answer comes due.** A check the agent answers was answered once
  and stood forever; `every_days` was read by nothing and nothing compared
  what the agent looked at with what is there now. Every `report` is now
  stamped with a fingerprint of the content under the check's declared
  `reads` (`check_results.reads_fp`, migration 22; git's index entries plus
  any modified or untracked file, a plain hash outside a repository), and
  every delivery compares: a change there, or an answer older than
  `every_days` (default 7), makes the check `due`: `DUE AGAIN` in the prompt
  block beside the out of date statements, `due` in `recall` with the way
  out, a `DUE` group in the status block, and a post-tool line when the agent
  touches what it reads. An older checkout moves the fingerprint back, so it
  comes due where a timestamp would not.
- **A session rule needs a genuinely earlier call.** `precedes` and
  `before_any` accepted one call that matched both sides (`git commit &&
  cargo test` held "tests before commit"): the log records a call, not what
  ran inside it, so such a call proves no order and no longer licenses
  itself. A call that was itself preceded still arms the rule for the next.
- **Every hook run and every recall is timed.** `harness_sightings` gains
  `elapsed_ms`, `elapsed_max_ms` and `elapsed_runs` (migration 21), one row
  per harness and moment; the daemon's recall log line carries `scope=` and
  `ms=`, and `refresh_failed=` when it happened. `crag hook` takes `--url`
  so a hook can be measured against a daemon serving a copy.
- **Two hooks, prompt and post-tool.** Session start and session end are
  gone from the hooks, the harness declarations and `crag init`, which now
  removes the entries an older crag wrote for them. Their work moved into
  the daemon: any call from a checkout whose HEAD differs from its
  watermark reconciles it (one comparison when it does not); a session with
  no tool call for thirty minutes, or the next session's first prompt,
  whichever comes first, has its `session` checks answered
  (`sessions_answered`, migration 20; `sweep_shown` is dropped); the first
  prompt of a session records it, links the conversation it resumes, and
  opens its `<crag-memory>` block once with the rules the session before it
  broke. The housekeeping list, the unread-sections line and the "since you
  were last here" digest are gone.
- **crag retires what it can prove dead.** In each reconcile pass the
  daemon retires every check that never held on any lane, whose file never
  existed in any reading, and that is at least seven days old, with
  `retired_reason` (migration 19) `never held, target never existed`, which
  `recall(check_id)` shows. On a copy of the live ledger it retires 49 of
  755 live checks.
- **Every tool reply an agent reads is plain text** (`crag-core/src/text.rs`):
  `recall` in its three shapes, `save`, `report`, `retire` and `propose`'s
  reply and refusals. A check id appears only where an action is expected,
  with the call that takes it. `propose`'s listing stays JSON, trimmed to
  what a verdict is answered from (no `start_line`, `end_line` or `owed`).
  `recall(check_id)` shows a retired check, and says why when crag retired
  it.
- **Partly verified is delivered.** A holding statement whose check's
  verdict said `covers: "partial"` is `PARTLY VERIFIED` with `Not checked:
  <gap>.` in the prompt block and in `recall`.
- **No em dash in anything crag prints.** The status block's separator is
  a colon; a test walks both crates and keeps every code line free of one.
- Every text crag puts in front of an agent is rewritten, and pinned whole
  by golden tests (`hook.rs`, `mod contract`). The prompt hook delivers
  verified statements only: a statement that holds, or one out of date as
  a correction, each with what crag saw just now in one sentence, inside
  `<crag-memory>`; at most five from three notes, no prose. A note with no
  checks, or none crag has seen hold, is never delivered unasked. With no
  daemon the prompt says `crag: daemon down; memory not delivered this
  turn.`, and the full-text fallback is gone.
- Post-tool names, once per session, a check the tool just touched that is
  unproven, unanswered or out of date, through the envelope that reaches
  the model (Claude Code and Codex); migration 17 adds `post_tool_shown`.
- A failing `path`, `file_contains` or `config_key` reading looks once,
  within 700 ms, for where the thing went (the commit that renamed or
  deleted it, the files holding the pattern now, the config files setting
  the key) and keeps it in `check_results.whereabouts` (migration 17).
- `recall` gives each note its standing and statements and how its story
  opens; `recall(source_id)` returns one note whole; `recall(check_id)`
  reads the check again and gives what it reads, its last five readings and
  its whereabouts. Default `limit` is 5. Recall's re-read is bounded to two
  seconds; a check past it is delivered with its last reading, dated.
- Every hook entry `crag init` writes carries a timeout (8 s at a prompt,
  5 s after a tool), the hook waits on the daemon two thirds
  of it, and a failure line reads `crag: prompt hook failed: the daemon did
  not answer within 5 s.`
- `session` rules say what the session did: "ran `rm -rf build` at 22:14".
  No `(s)` plural is left in what a hook prints.
- No acceptance survives: the engine's `accept`, the `accepted`
  corroboration and its "trusted by acceptance" line are gone; migration 16
  deletes the stored acceptances.
- `save` and `propose` name every spec field each reader takes, and
  `born_failing` carries `verdict`; a test holds the text to the readers.
- A `judged` check is never `unproven`: it is born trusted (migration 16
  rewrites older rows), counted only as judged, swept only when unanswered,
  and a note's `dated` weighs its last answer.
- An `http` check on the daemon's own loopback port is answered in-process,
  so a save no longer times out reading the daemon's own `/health`.
- A file over the 8 MB read cap reads `unreachable`, "too large", never
  `missing`, and a check on its content is refused at birth.
- `check_results.delivered_at` is documented: one writer and one reader,
  both for `session` answers.
- **Statements are the unit.** A section is read into statements (list
  item, sentence, command, table row) and `propose` owes one verdict per
  statement, with any number of checks; headings, blanks, fences, comments
  and rules are owed nothing. A `#` line inside a fence no longer splits a
  section.
- **Adequacy.** Every verdict with checks says `covers`: `full`, `partial`
  with the `gap` named, or `existence`. A `path`, `port` or patternless
  `git_history` alone is refused as `full`: a file existing proves nothing
  about its contents. The gap shows in the status block, `recall(check_id)`
  and `.crag/checks.json` (version 2, which carries each rule's statement).
- A check whose statement changed is listed in the status block with the
  section to propose again, never dropped.
- Migration 17 re-sites every `check_sites` row and line reason onto the
  statement holding it, renames `line_reasons` to `statement_reasons`, and
  adds `checks.covers` and `checks.gap`.

## Retired: the JS CLI, the Python engine and everything before the Rust cutover

Everything below describes the product before 2026-09-06, when the Rust
binary replaced it: the `crag` Node CLI (`bin/`, `src/`), the Python
`anchor/` memory engine, and the `gate/` plane. None of it ships. It is kept
as it was written.

## [Unreleased]

### Added
- **MCP spec sync gate**: `anchor/packages/mcp-spec/generate.py` regenerates
  `openmcp.json` from the live `tools/list` response, and
  `anchor/apps/mcp/tests/test_openmcp_spec_sync.py` fails CI when the
  committed descriptor drifts from the real 21-tool surface (the descriptor
  had rotted to the pre-trim 30-tool surface).

### Changed
- **One product, one version.** `gate/` and `anchor/` no longer carry versions
  of their own. Both had a hand-written `0.1.0` that was never published
  anywhere (`crag-anchor` on PyPI and `@whitehatd/crag-gate` on npm both 404)
  and that nothing kept in step with the real version. The root
  `package.json` is now the only hand-edited version: `gate/package.json` is
  versionless + `"private": true`, `anchor/pyproject.toml` uses
  `dynamic = ["version"]` resolved from a generated `crag_anchor/_version.py`
  (written by `scripts/bump-version.js`, semver → PEP 440), and
  `anchor/apps/console/package.json` is versionless too.
  `test/version-cohesion.test.js` makes drift a red build. Bumping a plane now
  means bumping crag.
- **"Organs" are now "planes".** The three parts of crag are named by *when and
  where they act*: the **control plane** (`bin/`, `src/`, the CLI),
  the **memory plane** (`anchor/`), and the **enforcement plane** (`gate/`).
  "Organ" described nothing actionable; "module" and "component" already mean
  other things in this codebase. Docs, the `no-cross-plane-imports` CI job, and
  `src/commands/up.js` use the new term: pidfile names on disk are unchanged.
- **Private overlay convention**: the operator/ops overlay is a nested,
  git-ignored `ops/` repo attaching through the documented module seam
  (`CRAG_ANCHOR_MODULES` + `PYTHONPATH`), and the engine venv lives in-repo
  (`.venv/`, git-ignored). Shipped source carries no operator paths.
- **Dependency pin: `mcp>=1.0,<2`** for the Anchor MCP server. mcp 2.0
  removes APIs the stdio server relies on; an unpinned install would break
  the server on the next major.

## JS CLI 1.0.0-alpha.1 (never tagged or published) - 2026-07-19

First complete-loop prerelease. This is a SemVer prerelease, not GA, see
"GA criteria" below for what still has to happen before `1.0.0` ships.

### BREAKING
- **Skills subsystem removed end-to-end**: `crag demo`, `crag init`,
  `crag upgrade`, `crag skills` and the `.claude/skills/` scaffolding are
  gone. Agent-facing behavior moves to hooks + MCP (crag-anchor), not a
  bundled skill file.
- **Inspect commands consolidated**: `crag check`, `crag doctor`, and
  `crag diff` are folded into the `crag audit` umbrella, use
  `crag audit --env` (was `check`/`doctor`) and `crag audit --diff` (was
  `diff`). The standalone commands now print a redirect hint and exit
  non-zero instead of running.
- **`governance.md` retired as the compile source.** `AGENTS.md` is now
  canonical, with crag-managed sections delimited by fences; `governance.md`
  becomes a generated/legacy artifact rather than the thing you hand-edit.
  Migration path: run `crag migrate`: it folds an existing
  `.claude/governance.md` into a fence-model `AGENTS.md` and nothing is
  lost (rules, gates, and principles all carry over).

### Added
- **Monorepo organs**: `anchor/` (the crag-anchor memory engine) and
  `gate/` join the CLI at the repo root; `crag up` / `crag down` /
  `crag up --status` start, stop, and probe the whole loop (anchor + gate)
  from a single monorepo checkout.
- **`crag compile --check`**: report compile drift without writing, for
  CI (`crag audit --ci` already covered drift; `--check` is the narrower,
  compile-only entry point).
- **Memory sync v1**: the device↔cloud relay contract
  (`anchor/docs/memory-sync-v1.md`) and the engine-side `/sync/export` +
  `/sync/import` endpoints that back it.
- **Machine-global governance**: `crag compile --global` composes
  `~/.crag/governance.{src,gen}.md` into `~/.agents/AGENTS.md` and each
  tool's own global config path, for rules that apply across every repo on
  a machine, not just one.
- **crag-anchor console v3**, shipped as part of the `anchor/` organ.
- **Front-door launch materials**: a regenerated README, a vhs-recorded
  demo GIF, and the self-migration story (`crag migrate` dogfooded on this
  repo).

### GA criteria
`1.0.0` (dropping the `-alpha.N` suffix) ships once all of the following
hold, not on a calendar date:
- Public 3-OS CI (Linux/macOS/Windows) green for two consecutive weeks.
- The anchor↔CLI coupling introduced in this release is generalized
  (today it assumes the exact layout this monorepo ships with).
- Console v3 is flipped on as the default cockpit surface, not opt-in.
- External issue triage has run at least one full cycle (someone other
  than the maintainer has filed and had a bug/feature request actioned).

## [0.6.8] - 2026-07-18

## [0.6.7] - 2026-07-18

## [0.6.6] - 2026-07-17

### Changed
- **Relicensed from MIT to Apache-2.0.** All contributions are owned by
  Alexandru Cioc (WhitehatD), so the relicense is legally clean. Adds a
  `NOTICE` file per Apache convention. `package.json` `license` field updated.
- README refreshed to the converged product story: crag is the reliability
  layer for AI coding agents: the deterministic compiler plus an opt-in
  verified-memory loop (`crag memory` / `crag distill` / `crag audit --memory`).
  Added an ecosystem section (crag-engine, crag.nvim, crag-audit-action,
  app.crag.sh).

## [0.6.5] - 2026-07-17

## [0.6.4] - 2026-07-17

## [0.6.3] - 2026-07-17

## [0.6.2] - 2026-07-17

## [0.6.1] - 2026-07-03

## [0.6.0] - 2026-06-02

## [0.5.45] - 2026-05-16

## [0.5.44] - 2026-05-16

## [0.5.43] - 2026-05-16

## [0.5.42] - 2026-05-16

## [0.5.41] - 2026-05-16

## [0.5.40] - 2026-05-15

## [0.5.39] - 2026-05-15

## [0.5.38] - 2026-05-13

## [0.5.37] - 2026-05-07

## [0.5.36] - 2026-04-19

## [0.5.35] - 2026-04-19

## [0.5.34] - 2026-04-19

## [0.5.33] - 2026-04-19

## [0.5.32] - 2026-04-19

## [0.5.31] - 2026-04-19

## [0.5.30] - 2026-04-19

## [0.5.29] - 2026-04-19

## [0.5.28] - 2026-04-17

## [0.5.27] - 2026-04-17

## [0.5.26] - 2026-04-17

## [0.5.25] - 2026-04-17

## [0.5.24] - 2026-04-16

## [0.5.23] - 2026-04-15

## [0.5.22] - 2026-04-15

## [0.5.21] - 2026-04-15

## [0.5.20] - 2026-04-15

## [0.5.19] - 2026-04-15

## [0.5.18] - 2026-04-15

## [0.5.17] - 2026-04-14

## [0.5.16] - 2026-04-14

## [0.5.15] - 2026-04-14

## [0.5.14] - 2026-04-13

## [0.5.13] - 2026-04-13

### Fixed
- 5 false-positive drift detection bugs: `checkSubdirs` only scanned 1 level (missed nested workspace packages), `node_modules/` paths failed in shallow clones, nx-cloud CI orchestration not filtered as noise, `make -jN` parallelism flags not normalized, autotools `Makefile.in` not recognized by make verifier
- `checkSubdirs` → `getWorkspaceDirs`: 2-level scan with container detection
- 15 new command patterns in `checkGateReality` (`uv`, `make`, `mix`, `bundle`, etc.)
- `isNoise`: filter `node_modules/`, `nx-cloud`, `make install/clean/-C`
- `normalizeCmd`: strip `make -jN`, normalize `pnpm`/`yarn` to `npm`
- README: corrected "99% drift" → "55% zero AI config" (verified on 100 repos, 3,620 gates)
- 5 new tests (593 → 598)

## [0.5.12] - 2026-04-13

### Fixed
- Stale test counts in README and docs (591/589 → 593)

## [0.5.11] - 2026-04-13

### Added
- `crag diff --ci`: exits non-zero when CI has gates governance doesn't know about
- `crag diff --json`: machine-readable output for programmatic use
- `compile --target github` now generates `governance-guard.yml` alongside `gates.yml`, triggers on CI config file changes, runs `crag diff --ci`
- Same guard workflow generated for Forgejo target
- `isGateCommand()` excludes crag's own meta-tooling commands

## [0.5.10] - 2026-04-13

### Added
- Forgejo / Gitea Actions support: analyze extracts from `.forgejo/workflows/` and `.gitea/workflows/`, compile generates `.forgejo/workflows/gates.yml` with Forgejo action mirrors (`code.forgejo.org`)
- New compile target: `crag compile --target forgejo` (14 total targets)

## [0.5.9] - 2026-04-12

## [0.5.8] - 2026-04-11

## [0.5.7] - 2026-04-11

## [0.5.6] - 2026-04-11

## [0.5.5] - 2026-04-11

## [0.5.4] - 2026-04-11

## [0.5.3] - 2026-04-11

## [0.5.2] - 2026-04-11

## [0.5.1] - 2026-04-11

## [0.5.0] - 2026-04-11

### Added
- `crag upgrade --siblings`: upgrade skills in all sibling repos in one pass
- `crag check` update nudge: amber box shown when installed skills are behind the bundled version
- `crag audit` unmanaged CI: commands in workflow files without `# crag:auto-start` are shown as an informational footnote, not counted as issues

## [0.4.6] - 2026-04-11

## [0.4.5] - 2026-04-11

## [0.4.4] - 2026-04-10

## [0.4.3] - 2026-04-10

## [0.4.2] - 2026-04-10

## [0.4.1] - 2026-04-10

## [0.3.12] - 2026-04-10

## [0.3.11] - 2026-04-10

## [0.3.10] - 2026-04-10

## [0.3.9] - 2026-04-10

## [0.3.8] - 2026-04-10

## [0.3.7] - 2026-04-09

## [0.3.6] - 2026-04-09

## [0.3.5] - 2026-04-09

## [0.3.4] - 2026-04-08

## [0.3.3] - 2026-04-08

## [0.3.2] - 2026-04-08

## [0.3.1] - 2026-04-08

### Fixed
- **Governance gates**: removed 4 broken CI gates inferred from stale `ci.yml`
  (`npm run lint`, `npm run build`, `npx tsc --noEmit`, `node --check "$f"`);
  recompiled `gates.yml` to match.
- **Commit convention detection**: extracted shared `detectCommitConvention()`
  and `classifyGitCommitConvention()` to `drift-utils.js`; `diff` and `doctor`
  were maintaining duplicate regex/threshold logic that could diverge.
- **"No governance.md" guard**: unified across 4 commands via shared
  `requireGovernance()` in `cli-errors.js` (previously each command had its own
  wording).
- **Dead re-exports**: removed backward-compat re-exports from `diff.js`
  (`extractRunCommands`, `isGateCommand`) and `doctor.js` (`countFeatureBranches`,
  `detectBranchStrategy`); tests now import from canonical modules.
- **ANSI color naming**: standardized to single-letter convention (`G`, `R`, `Y`,
  `C`, `B`, `D`, `X`) across `analyze.js`, `demo.js`, and `doctor.js`.
- **docs/commands.md**: documented undocumented `--force` flag on
  `crag hook install` and `--dry-run` on bare `crag`.
- **SECURITY.md**: added `install` command to in-scope list (writes to
  `~/.claude/agents/` outside project).
- **Deleted stale `ci.yml`**: untracked workflow referencing nonexistent
  `npm run lint` and `npm run build` scripts.

### Added
- **`preserve.js` tests**: 12 tests covering marker preservation, idempotency,
  edge cases (directory at path, missing end marker, legacy files).

## [0.3.0] - 2026-04-08

### Added
- **`crag audit`**: drift detection across governance, compiled configs, and
  codebase reality. Three axes: (1) staleness: compiled configs older than
  governance.md, (2) reality, governance references tools that don't exist,
  (3) missing: AI tool directories present but no compiled config. JSON output
  via `--json`, auto-fix via `--fix`.
- **`crag hook`**: pre-commit hook management. `crag hook install` wires
  auto-recompile on governance change. `crag hook install --drift-gate` also
  blocks commits when drift is detected. `crag hook uninstall` and
  `crag hook status` for lifecycle management.
- **`crag auto`** (bare `crag` command): runs `analyze` + `compile --target all`
  in one shot when invoked in a project directory. Auto-detects whether the
  current directory looks like a project.
- **Amazon Q compile target** (`crag compile --target amazonq`), generates
  `.amazonq/rules/governance.md`. Replaces the previous `cody` target.
- **Per-path glob-scoped file splitting** for Cursor, Windsurf, Copilot, and
  Continue generators when governance.md has path-scoped sections.
- **Custom section preservation** with `<!-- crag:custom -->` markers,
  hand-written content survives recompilation (except frontmatter files).
- **8 new project mining functions** in `crag analyze`: architecture type, key
  directories, testing profile, code style, import conventions, dependency
  policy, anti-patterns, framework conventions.

### Changed
- `crag analyze` output expanded from ~20 lines to ~80 lines per project,
  covering architecture, testing, style, and framework conventions.
- Replaced `cody` compile target with `amazonq` (Cody wrote to a path no tool
  discovers; Amazon Q uses `.amazonq/rules/`).
- Zed target now writes `.rules` at repo root (was `.zed/rules.md`).
- Windsurf target now writes `.windsurf/rules/` with YAML frontmatter.

## [0.2.12] - [0.2.43]: 2026-04-05 through 2026-04-08

Auto-release bumps. No user-visible changes between `[0.2.11]` and `[0.3.0]`;
consolidated here rather than keeping 32 empty version headers.

## [0.2.11] - 2026-04-05

### Fixed: 28 findings from the 101-repo stress-test audit

**Correctness**
- `cli-args.js` (new): shared `validateFlags()` with typo suggestions,
  wired into `analyze`, `compile`, `diff`, `doctor`, `upgrade`, `workspace`,
  `check`. Unknown flags were previously accepted silently; `crag analyze
  --garbage-flag` wrote governance with no warning. Now exits 1 with a
  "did you mean?" hint for close matches.
- `normalize.js` `isNoise`: extended with 11 new rules: standalone shell
  builtins (`break`, `exit`, `continue`, `shift`, `trap`), backslash line
  continuations, version probes (`node --version`, `which`,
  `shellcheck --version`), variable assignments from embedded code
  (`rake_version = File.read(...)`), subshell fragments, cross-language
  prints (`puts`, `print`, `console.log`, `die`), and `curl | bash`
  installers. Regression examples: vscode no longer gets `break` as a
  gate; duckdb no longer gets `make \`; ruby no longer gets
  `rake_version = ...` leaked from a ruby `run: |` block.
- `normalize.js` `extractMainCommand`: now splits on `;` in addition to
  `&&`, and returns `''` when every part of the compound is noise so the
  caller rejects the whole line instead of leaking the last fragment.
- `analyze.js`: emits `- true  # TODO: …` placeholder under `### Test`
  when zero gates are detected. Previously crag wrote a valid file with
  an empty `## Gates` section and every downstream doctor/compile/diff
  call failed with "0 gates declared". 20 repos in the stress test hit
  this path (bitcoin, postgres, sqlite, cabal, flutter, jint, nginx, …).
- `diff.js`: deduplicate EXTRA commands across workflows via
  `normalizeCiGates`; reuse analyze-side `extractCiCommands` so
  non-GitHub CI systems (Jenkins, GitLab, CircleCI, Azure, Buildkite,
  Cirrus, Drone, Woodpecker, Bitbucket) actually participate in drift
  detection. Previously `diff.js` only scanned `.github/workflows/`.
- `diff.js` `normalizeCmd`: strips YAML-style wrapping quotes
  iteratively so `"npm test"` compares equal to `npm test`.

**Coverage: 14 new stack detectors**
- `stacks.js`: C/CMake (`CMakeLists.txt`), C/autotools (`configure.ac`,
  `autogen.sh`), C/Meson (`meson.build`), Haskell (cabal/stack/hpack),
  OCaml (dune/opam), Zig (`build.zig`), Crystal (`shard.yml`), Nim
  (`*.nimble`), Julia (uuid-sniffed `Project.toml`), Dart/Flutter
  (`pubspec.yaml`), Erlang (rebar3/erlang.mk), Lua (rockspec), expanded
  .NET (`.slnx`, `Directory.Build.props`, `Directory.Packages.props`,
  `global.json`). C/C++ Makefile detection is guarded so Node/Python/Go
  projects with a convenience `Makefile` aren't mislabelled.
- `stacks.js` `detectNestedStacks`: now skips fixture directories
  (`examples/`, `samples/`, `fixtures/`, `docs/`, `testdata/`,
  `benchmarks/`, `node_modules/`, `target/`, `dist/`, …) so nx no longer
  reports 7 stacks because of fixture sub-apps. Added symlink cycle
  protection via realpath identity (`lstatSync` + visited `Set`).
- `stacks.js` `detectKotlin`: Kotlin-only `build.gradle.kts` now also
  adds `java/gradle` + detects `gradleWrapper` so `inferKotlinGates` has
  a build system hook.
- `gates.js`: new `inferGates` implementations for 12 languages
  (Erlang, Haskell, OCaml, Zig, Crystal, Nim, Julia, Dart, Flutter,
  C-family CMake/Meson/autotools/Makefile).

**Coverage: CI systems**
- `ci-extractors.js`: added Cirrus CI extractor (`.cirrus.yml` `*_script:`
  keys), used by bitcoin, postgres, flutter, and many embedded / systems
  projects. Added ad-hoc `ci/*.sh`, `.ci/*.sh`, `scripts/ci-*.sh` scanner
  for canonical gate names (test.sh, lint.sh, check.sh).
- `ci-extractors.js`: block-scalar quote stripping is now consistent
  across every extractor path. Previously CircleCI (`run: |` form),
  Azure (`script: |`), and the generic `extractYamlListField` path used
  by GitLab/Travis/Buildkite/Drone/Bitbucket all dropped `stripYamlQuotes`
  on block scalars, leaking quoted strings. Regression guard: new
  parametrized test in `test/analyze-ci-extractors.test.js` asserts
  inline + block-scalar quote stripping across 7 CI systems.
- `ci-extractors.js` `extractCircleCommands`: now handles the `run: |`
  block scalar form. Previously only `command: |` was parsed, so any
  CircleCI job using `- run: |\n  <commands>` dropped its entire body.
- `yaml-run.js` `extractRunCommands`: block scalars on GitHub Actions
  paths now also call `stripYamlQuotes`.

**Coverage: task runners**
- `task-runners.js`: `GATE_TARGET_NAMES` expanded with 20+ names
  including `kselftest`, `selftest`, `sanity`, `smoke`, `regress`,
  `integration`, `e2e`, `unit`, `itest`, `validate`, `audit`, `security`,
  `sec`, `sast`. Removed ambiguous `'style'` (often a CSS build artifact
  target, not a linter).

**UX**
- `compile.js`: target validation is now the first thing `compile()`
  does, so `crag compile --target zzzunknown` fails fast without the
  previous "Compiling → zzzunknown / 0 gates, 0 runtimes" noise that
  used to precede the error.
- `compile.js`: refuses to emit executable targets
  (`github`, `husky`, `pre-commit`) when `gateCount === 0`. Previously
  crag would write a valid-YAML-but-no-steps workflow file. Doc-only
  targets (`cursor`, `agents-md`, `gemini`, …) still work.
- `compile.js`: help text uses `${ALL_TARGETS.length}` instead of a
  hardcoded "12".
- `analyze.js`: cross-section gate dedup via `normalizeCmd`. Fixes
  chalk regression where both `### Test - npm run test` and
  `### CI - npm test` showed up.
- `analyze.js`: auto-installs universal skills after writing
  governance.md (opt out with `--no-install-skills`). Closes the UX gap
  where `crag check` always failed right after `crag analyze`.
- `check.js`: new `--governance-only` mode that only requires
  `governance.md`, for the post-analyze path.
- `analyze.js`: rotates `.bak.<millis>` files to the 3 newest. Previous
  behaviour accumulated one backup per run.
- `analyze.js`: warns when invoked from a known infra subdirectory
  (`.claude/`, `.github/`, `.buildkite/`, `.gitlab/`, `.cursor/`,
  `.vscode/`, `.idea/`, `.husky/`). Previous behaviour was to silently
  treat the subdirectory as its own project.
- `analyze.js`: drains malformed-JSON warnings from `stacks.js` and
  reports them via `cliWarn`. Users now see when a root `package.json`
  failed to parse.

**Audit items**
- `parse.js`: `MAX_CONTENT_SIZE` truncation now cuts at the last `\n## `
  section boundary instead of mid-line, preserving gate integrity on
  oversize files.
- `doctor.js`: `rtk-hook-version` marker window 5 → 20 lines.
- `doctor.js`: git command timeouts (`git branch -a`, `git log`) now
  surface as `warn` with a clear detail instead of silent skip.

### Testing
- **498 tests passing** (from 357). 141 new cases covering every new
  rule above, including a parametrized cross-CI quote-stripping
  regression test against GitHub Actions, GitLab, CircleCI, Travis,
  Azure, Drone, Bitbucket with both inline and block-scalar forms.
- New test files: `cli-args.test.js`, `compile-validation.test.js`,
  `workspace.test.js`, `upgrade.test.js`.

### Stress-test evidence
- 101 open-source repositories × 21 main commands + 23 edge-case
  commands = ~4,400 invocations. 0 crashes, 0 unexpected exit codes.
- Verified post-fix: all 17 previously-failing `doctor --ci` repos now
  pass; vscode/duckdb/ruby/gatsby/elixir leaks are gone;
  bitcoin/postgres/cabal/flutter/jint/duckdb now get correct stacks
  instead of `unknown`.

## [0.2.4] - [0.2.10]: 2026-04-05

Auto-release bumps. No user-visible changes between `[0.2.3]` and
`[0.2.11]`; consolidated here rather than keeping empty version headers.

## [0.2.3] - 2026-04-05

### Security
- **Shell injection in `pre-commit.js`**: `gate.path` and `gate.condition` from `governance.md` were interpolated into `cd "..."` and `[ -e "..." ]` without escaping. An adversarial governance file could break out of the shell context. Both values now go through `shellEscapeDoubleQuoted` (backslash-first escape order). The whole `bash -c '...'` body is wrapped with `shellEscapeSingleQuoted`.
- **YAML injection in `github-actions.js`**: `gate.path` was concatenated into `working-directory:` and `gate.condition` into `hashFiles('...')` without escaping. Both now route through `yamlScalar()`. The `hashFiles` argument additionally has single-quote-doubling (`''`) for GHA expression syntax.
- **Path traversal in governance annotations**: `parseGovernance()` now validates `path:` and `if:` annotation values via `isValidAnnotationPath()`. Rejects absolute POSIX paths, Windows drive-letter paths, UNC paths, `..` segments, newlines, and null bytes. Invalid values are dropped and a warning is recorded.
- **Husky backslash-ordering fix**: `gate.path`/`gate.condition` in husky hooks are now escaped via `shellEscapeDoubleQuoted` which handles `\` before `"` so a trailing backslash cannot eat the closing quote.
- **`atomicWrite` temp suffix is now crypto-random**: previously `${pid}.${Date.now()}` was predictable. Now uses `crypto.randomBytes(8).toString('hex')` + the `wx` open flag as a defense-in-depth against symlink races on shared tmpfs.
- **Stricter `yamlScalar`**: also quotes strings beginning with YAML flow indicators (`[`, `]`, `{`, `}`, `,`), block-sequence markers (`- `), tag/complex-key markers (`?`, `!`), and control characters. Previously a classification-prefixed name like `[OPTIONAL] test` could have been interpreted as a flow sequence.
- **`SECURITY.md`**: published threat model, supported versions, disclosure process.

### Added
- **`crag compile --dry-run`**: preview target output paths without writing files.
- **`crag check --json`**: machine-readable infrastructure report.
- **Test runner filter**: `node test/all.js parse diff` runs only matching files.
- **Structured exit codes**: `src/cli-errors.js` exports `EXIT_USER=1` and `EXIT_INTERNAL=2`. Scripts can now distinguish user-recoverable errors from environmental failures. All commands route through `cliError()`.
- **Windows shell handling in `init`**: `spawn('claude', ...)` now uses `shell: bash` on Windows instead of defaulting to `cmd.exe`, which could not always resolve the claude binary.
- **`os.homedir()` fallback in `init`**: crash-hardens against containers/CI where both `HOME` and `USERPROFILE` are unset.
- **`.gitattributes`**: pins shell scripts, hooks, and YAML to LF so Windows contributors cannot commit CRLF into generated artifacts.
- **69 new tests** (159 → 228) covering: path-traversal annotation rejection (10), injection regression for pre-commit and github-actions (8), `isTrustedSource` symlink protection (7), `check` command logic (6), shared `yaml-run` helper (13), `resolveHomeDir`, `atomicWrite` edge cases (5), expanded `yamlScalar` rules (6), pre-commit + agents-md + cursor-rules + gemini-md compile targets (12).

### Changed
- **GitHub Actions generator**: the Python setup step now uses `shell: bash` explicitly so `2>/dev/null` redirects work on Windows runners (previously silently failed in `cmd.exe`).
- **`extractRunCommands` / `isGateCommand`**: moved from duplicated copies in `analyze.js` and `diff.js` into a shared `src/governance/yaml-run.js`. Both commands import from the shared module; public exports remain for test compatibility.
- **Error handling at file I/O boundaries**: `init`, `compile`, `diff`, `analyze` now wrap `fs.copyFileSync`, `fs.readFileSync`, and `fs.writeFileSync` with try/catch and emit actionable errors via `cliError` instead of raw Node stack traces.
- **Parser warnings are surfaced**: `compile` and `diff` print `parsed.warnings` to stderr before proceeding, so invalid annotations are visible.
- **Skill source_hash sync**: skill frontmatter `version:` fields updated to `0.2.2`.

## [0.2.2] - 2026-04-05

### Added
- **Fully automated release pipeline** (`.github/workflows/release.yml`). Triggers on every push to `master`. Runs all gates + 159 tests + compile-all smoke test, detects whether the `package.json` version is new, and if so publishes to npm with SLSA provenance, creates the git tag, and creates a GitHub release with notes auto-extracted from `CHANGELOG.md`. Zero manual steps between commit and package-on-npm.
- **Auto skill-hash sync workflow** (`.github/workflows/sync-hashes.yml`). Recomputes `source_hash` frontmatter whenever `src/skills/*.md` content changes. Commits updates as `github-actions[bot]` with `[skip ci]` to avoid loops. Contributors never manually track hashes.
- **Version bump helper** (`scripts/bump-version.js`). One-command semver bump via `npm run release:patch | :minor | :major`. Updates `package.json` and converts the `[Unreleased]` CHANGELOG header into a dated version section. Accepts explicit versions too.
- **Skill hash sync script** (`scripts/sync-skill-hashes.js`). Reusable CLI: `npm run sync-hashes`. Reads every skill, computes SHA-256 of body with CRLF normalization, updates frontmatter if drifted.
- **Maintainer workflow docs** in `CONTRIBUTING.md` covering the three-command release flow and troubleshooting.

### Changed
- **Removed** `.github/workflows/publish.yml` (the old manual-trigger release workflow). `release.yml` replaces it with full push-driven automation.

### Fixed
- `bump-version.js` now inserts a blank line between version sections and uses the maintainer's local date (not UTC date).
- `circuit-breaker.sh` counter now lives under `.claude/.tmp/` instead of `/tmp/`, avoids stale-state issues on Windows + Git Bash where `/tmp` persists across sessions.

## [0.2.1] - 2026-04-05

### Fixed
- **README rendering on npm.** Replaced 4 mermaid diagrams with ASCII art / markdown tables. npm's markdown renderer doesn't support mermaid, so the diagrams were showing as raw YAML text on the package page. GitHub still renders mermaid natively, but the canonical README is now cross-platform (GitHub, npm, text readers, terminals).

## [0.2.0] - 2026-04-05

Renamed and expanded. First release under the `@whitehatd/crag` name.

### Added
- **Four new commands**: `analyze`, `diff`, `upgrade`, `workspace`.
- **`crag analyze`**: zero-interview governance generation. Reads CI workflows (recursively, including `run: |` multiline blocks), `package.json` scripts, linter configs (ESLint/Biome/Prettier/Ruff/Clippy/Rustfmt/Mypy/TypeScript), git log for branch/commit patterns, and deployment configs (Docker, k8s, Vercel, Fly, Netlify, Render, Terraform).
- **`crag diff`**: governance vs reality comparison with MATCH/DRIFT/MISSING/EXTRA verdicts, memoized package.json + bin reads, command alias normalization (`npm test` ⇔ `npm run test`, `./gradlew` ⇔ `gradlew`).
- **`crag upgrade`**: version-tracked skill updates. Skills carry `version` and `source_hash` (SHA-256 CRLF-normalized). Only overwrites unmodified skills unless `--force` (with timestamped backup).
- **`crag workspace`**: workspace inspector. Prints detected type, root, members, tech stacks per member, governance hierarchy. JSON output mode via `--json`.
- **Workspace detection for 11+ types**: pnpm, npm/yarn, Cargo, Go, Gradle (kts + groovy), Maven, Nx, Turborepo, Bazel, git submodules, independent nested repos.
- **Multi-level governance** with `## Gates (inherit: root)` marker. Root gates prepended, member gates appended, runtimes deduped.
- **Governance v2 format** (backward-compatible):
  - `### Section (path: dir/)`: path-scoped gates (cd before running)
  - `### Section (if: file)`: conditional sections (skip if file missing)
  - `# [MANDATORY]` / `# [OPTIONAL]` / `# [ADVISORY]`, gate classifications
  - `## Gates (inherit: root)`: inheritance marker
- **12 compile targets** (was 3):
  - CI / git hooks: `github`, `husky`, `pre-commit`
  - AI agents (native): `agents-md`, `cursor`, `gemini`
  - AI agents (additional): `copilot`, `cline`, `continue`, `windsurf`, `zed`, `cody`
- **Runtime version inference**: CI generator reads `package.json engines.node`, `pyproject.toml requires-python`, `build.gradle.kts` toolchain, `pom.xml maven.compiler.source`, `go.mod go X.Y` directive instead of hardcoding defaults.
- **Auto-update system**: skills track version + SHA-256 source_hash in YAML frontmatter. CRLF normalization for Windows/Unix portability. Global cache at `~/.claude/crag/update-check.json` with 24h TTL. Graceful offline failure. Opt-out via `CRAG_NO_UPDATE_CHECK=1`.
- **159 tests** across 12 test files (was 0). Zero dependencies. Run via `npm test` or `node test/all.js`.
- **Atomicity**: all compile targets use `atomicWrite()` (temp file + rename). Partial failures leave old state intact.

### Changed
- **Renamed from `scaffold-cli` to `@whitehatd/crag`.** npm blocked the unscoped `crag` name via its short-name similarity policy; scoped package under the user's npm scope is the recommended fallback.
- **Rebranded tagline** to "The bedrock layer for AI coding agents. One governance.md. Any project. Never stale."
- **Modular architecture**: split 397-line `bin/scaffold.js` into 24+ modules across 6 directories (`commands/`, `governance/`, `workspace/`, `compile/`, `update/`, `cli.js`). Zero new dependencies.
- **Post-start skill**: added concrete runtime instructions for v2 annotations (`path:`, `if:`, classifications, `inherit:`).
- **Pre-start skill**: added Section 0.05 (skill currency check) and Section 1.5 (workspace detection).

### Fixed
- **Shell injection** in `gateToShell()` when processing `Verify "..."` patterns. All interpolated values now escape `\`, `` ` ``, `$`, and `"`.
- **CRLF hash mismatch**: same content now produces identical hashes on Windows and Unix.
- **Path traversal** in workspace glob expansion. `expandGlobs()` now uses `fs.realpathSync` and rejects `..` patterns.
- **Symlink attack** on source skills. `isTrustedSource()` requires a regular file inside `src/skills/`.
- **YAML injection** in GitHub Actions compile target. Uses block scalars for `run:` and `yamlDqEscape()` for labels.
- **YAML injection** in frontmatter writes. `yamlScalar()` quotes colons, newlines, boolean-like, and number-like strings.
- **ReDoS** in governance parser. 256 KB input cap, line-scan `extractSection()` replaces the regex.
- **HTTPS cleanup**: request unref, timeout, 100 KB response cap, atomic cache write.
- **Conditional gate shell precedence**: now uses `if [ -e f ]; then cmd || exit 1; fi` instead of `[ -e f ] && cmd || exit 1` which fails when the file is missing.
- **`crag upgrade --check` was not actually dry-run**: it was silently writing files. Now honors `dryRun` option.
- **`init.js` `claude --version` timeout** (5s): prevents CLI hang if the binary crashes.
- **`init.js` pre-flight checks**: warns if not a git repo, warns if existing `governance.md` would be overwritten, handles subprocess errors gracefully.
- **`diff.js` memoization**: single `package.json` read per diff run; `node_modules/.bin` scanned once.
- **`mergeGovernance()` defensive normalization**: never throws on malformed member input.
- **`analyze.js` multi-line `run: |` block extraction** from GitHub Actions workflows.
- **`analyze.js` recursive workflow walking**: finds nested `.github/workflows/ci/*.yml`.
- **`analyze.js` `mergeWithExisting` preserves section order**, new sections added in their original order from the generated template, not reshuffled.
- **Windows stderr noise** on git commands (`execSync` stdio pipes instead of `2>/dev/null`).

### Security
- Added `sandbox-guard.sh` style hard-blocks at hook level (already existed in scaffold-cli, verified for crag).
- Security-reviewer agent gained 4 new checks: shell injection, path traversal, symlink validation, YAML injection.
- `dependency-scanner` agent added for package vulnerability audits (Node, Rust, Python, Go, Java).

### Infrastructure
- **Zero dependencies**, Node 18+ required.
- Package `files` whitelist: `bin`, `src`, `README.md`, `LICENSE` (excludes `.claude/`, `test/`, settings, hooks).
- 30 files, 52 KB tarball.
- Published as `@whitehatd/crag` on npm registry.
- GitHub repo at `github.com/WhitehatD/crag` with 14 topic tags for discoverability.

## [0.1.0] - 2026-04-03 (pre-rename, as `scaffold-cli`)

Initial release under the `scaffold-cli` name.

Initial capabilities: universal skills (pre-start-context, post-start-validation), interview-driven governance generation, 3 compile targets (github, husky, pre-commit), basic workspace support for monorepos via multi-level `governance.md`.

[Unreleased]: https://github.com/WhitehatD/crag/compare/v1.0.0-alpha.1...HEAD
[1.0.0-alpha.1]: https://github.com/WhitehatD/crag/compare/v0.6.8...v1.0.0-alpha.1
[0.6.8]: https://github.com/WhitehatD/crag/compare/v0.6.7...v0.6.8
[0.6.7]: https://github.com/WhitehatD/crag/compare/v0.6.6...v0.6.7
[0.6.6]: https://github.com/WhitehatD/crag/compare/v0.6.5...v0.6.6
[0.6.5]: https://github.com/WhitehatD/crag/compare/v0.6.4...v0.6.5
[0.6.4]: https://github.com/WhitehatD/crag/compare/v0.6.3...v0.6.4
[0.6.3]: https://github.com/WhitehatD/crag/compare/v0.6.2...v0.6.3
[0.6.2]: https://github.com/WhitehatD/crag/compare/v0.6.1...v0.6.2
[0.6.1]: https://github.com/WhitehatD/crag/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/WhitehatD/crag/compare/v0.5.45...v0.6.0
[0.5.45]: https://github.com/WhitehatD/crag/compare/v0.5.44...v0.5.45
[0.5.44]: https://github.com/WhitehatD/crag/compare/v0.5.43...v0.5.44
[0.5.43]: https://github.com/WhitehatD/crag/compare/v0.5.42...v0.5.43
[0.5.42]: https://github.com/WhitehatD/crag/compare/v0.5.41...v0.5.42
[0.5.41]: https://github.com/WhitehatD/crag/compare/v0.5.40...v0.5.41
[0.5.40]: https://github.com/WhitehatD/crag/compare/v0.5.39...v0.5.40
[0.5.39]: https://github.com/WhitehatD/crag/compare/v0.5.38...v0.5.39
[0.5.38]: https://github.com/WhitehatD/crag/compare/v0.5.37...v0.5.38
[0.5.37]: https://github.com/WhitehatD/crag/compare/v0.5.36...v0.5.37
[0.5.36]: https://github.com/WhitehatD/crag/compare/v0.5.35...v0.5.36
[0.5.35]: https://github.com/WhitehatD/crag/compare/v0.5.34...v0.5.35
[0.5.34]: https://github.com/WhitehatD/crag/compare/v0.5.33...v0.5.34
[0.5.33]: https://github.com/WhitehatD/crag/compare/v0.5.32...v0.5.33
[0.5.32]: https://github.com/WhitehatD/crag/compare/v0.5.31...v0.5.32
[0.5.31]: https://github.com/WhitehatD/crag/compare/v0.5.30...v0.5.31
[0.5.30]: https://github.com/WhitehatD/crag/compare/v0.5.29...v0.5.30
[0.5.29]: https://github.com/WhitehatD/crag/compare/v0.5.28...v0.5.29
[0.5.28]: https://github.com/WhitehatD/crag/compare/v0.5.27...v0.5.28
[0.5.27]: https://github.com/WhitehatD/crag/compare/v0.5.26...v0.5.27
[0.5.26]: https://github.com/WhitehatD/crag/compare/v0.5.25...v0.5.26
[0.5.25]: https://github.com/WhitehatD/crag/compare/v0.5.24...v0.5.25
[0.5.24]: https://github.com/WhitehatD/crag/compare/v0.5.23...v0.5.24
[0.5.23]: https://github.com/WhitehatD/crag/compare/v0.5.22...v0.5.23
[0.5.22]: https://github.com/WhitehatD/crag/compare/v0.5.21...v0.5.22
[0.5.21]: https://github.com/WhitehatD/crag/compare/v0.5.20...v0.5.21
[0.5.20]: https://github.com/WhitehatD/crag/compare/v0.5.19...v0.5.20
[0.5.19]: https://github.com/WhitehatD/crag/compare/v0.5.18...v0.5.19
[0.5.18]: https://github.com/WhitehatD/crag/compare/v0.5.17...v0.5.18
[0.5.17]: https://github.com/WhitehatD/crag/compare/v0.5.16...v0.5.17
[0.5.16]: https://github.com/WhitehatD/crag/compare/v0.5.15...v0.5.16
[0.5.15]: https://github.com/WhitehatD/crag/compare/v0.5.14...v0.5.15
[0.5.14]: https://github.com/WhitehatD/crag/compare/v0.5.13...v0.5.14
[0.5.13]: https://github.com/WhitehatD/crag/compare/v0.5.12...v0.5.13
[0.5.12]: https://github.com/WhitehatD/crag/compare/v0.5.11...v0.5.12
[0.5.11]: https://github.com/WhitehatD/crag/compare/v0.5.10...v0.5.11
[0.5.10]: https://github.com/WhitehatD/crag/compare/v0.5.9...v0.5.10
[0.5.9]: https://github.com/WhitehatD/crag/compare/v0.5.8...v0.5.9
[0.5.8]: https://github.com/WhitehatD/crag/compare/v0.5.7...v0.5.8
[0.5.7]: https://github.com/WhitehatD/crag/compare/v0.5.6...v0.5.7
[0.5.6]: https://github.com/WhitehatD/crag/compare/v0.5.5...v0.5.6
[0.5.5]: https://github.com/WhitehatD/crag/compare/v0.5.4...v0.5.5
[0.5.4]: https://github.com/WhitehatD/crag/compare/v0.5.3...v0.5.4
[0.5.3]: https://github.com/WhitehatD/crag/compare/v0.5.2...v0.5.3
[0.5.2]: https://github.com/WhitehatD/crag/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/WhitehatD/crag/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/WhitehatD/crag/compare/v0.4.6...v0.5.0
[0.4.6]: https://github.com/WhitehatD/crag/compare/v0.4.5...v0.4.6
[0.4.5]: https://github.com/WhitehatD/crag/compare/v0.4.4...v0.4.5
[0.4.4]: https://github.com/WhitehatD/crag/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/WhitehatD/crag/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/WhitehatD/crag/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/WhitehatD/crag/compare/v0.3.12...v0.4.1
[0.3.12]: https://github.com/WhitehatD/crag/compare/v0.3.11...v0.3.12
[0.3.11]: https://github.com/WhitehatD/crag/compare/v0.3.10...v0.3.11
[0.3.10]: https://github.com/WhitehatD/crag/compare/v0.3.9...v0.3.10
[0.3.9]: https://github.com/WhitehatD/crag/compare/v0.3.8...v0.3.9
[0.3.8]: https://github.com/WhitehatD/crag/compare/v0.3.7...v0.3.8
[0.3.7]: https://github.com/WhitehatD/crag/compare/v0.3.6...v0.3.7
[0.3.6]: https://github.com/WhitehatD/crag/compare/v0.3.5...v0.3.6
[0.3.5]: https://github.com/WhitehatD/crag/compare/v0.3.4...v0.3.5
[0.3.4]: https://github.com/WhitehatD/crag/compare/v0.3.3...v0.3.4
[0.3.3]: https://github.com/WhitehatD/crag/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/WhitehatD/crag/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/WhitehatD/crag/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/WhitehatD/crag/compare/v0.2.43...v0.3.0
[0.2.43]: https://github.com/WhitehatD/crag/compare/v0.2.11...v0.2.43
[0.2.11]: https://github.com/WhitehatD/crag/compare/v0.2.10...v0.2.11
[0.2.10]: https://github.com/WhitehatD/crag/compare/v0.2.9...v0.2.10
[0.2.9]: https://github.com/WhitehatD/crag/compare/v0.2.8...v0.2.9
[0.2.8]: https://github.com/WhitehatD/crag/compare/v0.2.7...v0.2.8
[0.2.7]: https://github.com/WhitehatD/crag/compare/v0.2.6...v0.2.7
[0.2.6]: https://github.com/WhitehatD/crag/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/WhitehatD/crag/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/WhitehatD/crag/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/WhitehatD/crag/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/WhitehatD/crag/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/WhitehatD/crag/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/WhitehatD/crag/releases/tag/v0.2.0
[0.1.0]: https://github.com/WhitehatD/crag/releases/tag/v0.1.0
