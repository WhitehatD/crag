# crag

**Your rules. Every agent. Verified.**

Your AI agents keep making the same mistakes because everything you teach them lives in nine different files that drift apart — and half of what they "learn" between sessions is already stale. crag is the loop that fixes both: lessons get captured, decomposed into claims with **executable tests re-run against reality**, and only the proven ones become rules — compiled into exactly the files your tools read and injected into every model request.

**Never explain the same thing to your AI agent twice.**

```bash
npx @whitehatd/crag
```

![crag detects your AI tools and compiles only what they need](https://raw.githubusercontent.com/WhitehatD/crag/master/assets/poster-demo.gif)

[![npm version](https://img.shields.io/npm/v/%40whitehatd%2Fcrag?color=%23e8bb3a&label=npm&logo=npm)](https://www.npmjs.com/package/@whitehatd/crag)
[![Test](https://github.com/WhitehatD/crag/actions/workflows/test.yml/badge.svg)](https://github.com/WhitehatD/crag/actions/workflows/test.yml)
[![License: Apache 2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](./LICENSE)
[![Zero dependencies](https://img.shields.io/badge/CLI%20dependencies-0-brightgreen)](./package.json)
[![99 repos audited](https://img.shields.io/badge/benchmark-99%20repos%20%C2%B7%200%20crashes-brightgreen)](./benchmarks/leaderboard.md)

**[crag.sh](https://crag.sh)** · [Audit Tool](https://crag.sh/audit) · [Leaderboard](https://crag.sh/leaderboard) · [Docs](https://crag.sh/docs)

---

## Install

```bash
npx @whitehatd/crag     # one-shot: analyze + compile — this is the whole install
crag up                 # dogfooders/contributors: start the full loop from a monorepo checkout
```

The compiler itself is zero-dependency, zero-network, zero-key — it never phones home. (`crag up` starts Anchor + Gate from *this* source tree; a normal `npm install` user opts into memory separately with `crag memory up`, see below.)

<details>
<summary>🤖 Reading this inside an AI agent? Paste this to it.</summary>

> You are working in a repository that should use **crag** to keep every AI agent's rules in sync.
>
> 1. Run `npx @whitehatd/crag analyze` — this scans the CI and codebase and writes the quality-gate rules into `AGENTS.md` (scaffolding `AGENTS.md` if it doesn't exist). `AGENTS.md` is the single human-owned source of truth.
> 2. Run `npx @whitehatd/crag compile` — this detects which AI tools this repo actually uses and writes only their files (e.g. `CLAUDE.md` as a `@AGENTS.md` import, Cursor/Copilot path rules, CI gate workflows). It never blasts all targets.
> 3. Run `npx @whitehatd/crag audit --env` to confirm the environment is healthy.
> 4. Show the human the diff before committing. Edit rules in `AGENTS.md` only — everything else is generated. Re-run `crag compile` after any edit.
>
> Do not invent rules. crag infers them from the repo. Your job is to run it and surface the result.

</details>

---

## The loop

crag is one tool, always on. Five steps, closing on themselves:

```mermaid
flowchart LR
    A["1. remember<br/>agent lessons captured"] --> B["2. verify<br/>claims + executable tests<br/>re-run against reality"]
    B --> C["3. compile rules<br/>only proven lessons →<br/>AGENTS.md + tool files"]
    C --> D["4. enforce<br/>rules injected into<br/>every model request"]
    D --> E["5. learn<br/>violations flow back<br/>as memory"]
    E --> A
```

1. **Remember** — every gotcha, root cause, and convention your agents hit gets captured.
2. **Verify** — each lesson is decomposed into atomic claims, and each claim gets a cheap, read-only **executable test**. A background loop re-runs those tests against reality, so a lesson counts as true only while it *stays* true.
3. **Compile rules** — proven lessons distill into rules and compile into exactly the files your tools read: `AGENTS.md` canonical, `CLAUDE.md` as a 3-line import, Cursor/Copilot path rules, CI gates — nothing shadowed, nothing duplicated.
4. **Enforce** — the local Gate injects your compiled rules into *every* model request. The agent can't skip a rule that rides the request it's answering.
5. **Learn** — violations and failures flow back into memory, and the loop closes.

**One product, three planes.** crag's parts are distinguished by *when and where they act*, not by packaging. Each is standalone-runnable, and they are connected only by versioned contracts — never by imports:

| Plane | Path | Acts | One-liner |
|---|---|---|---|
| **Control** — the `crag` CLI | root (`bin/`, `src/`) | at author/compile time | The deterministic compiler + CLI + MCP gateway. Rules in, exactly-what-your-tools-read out. |
| **Memory** — crag Anchor | `anchor/` | continuously, out of band | Unit tests for your agent's memory: claims with executable tests, grounded against reality. |
| **Enforcement** — crag Gate | `gate/` | inline, in the request path | The rule rides the request: an OpenAI/Anthropic-compatible proxy that injects your rules into every call. |

**crag has exactly one version** — the `version` in the root `package.json`. Planes are parts of that version, never separately versioned: bumping Anchor means bumping crag. Neither plane is published on its own today (`crag-anchor` on PyPI and `@whitehatd/crag-gate` on npm both 404), and both are excluded from the `@whitehatd/crag` tarball — so the source tree is the only way to run them: clone the monorepo and start both with `crag up`. If they are ever published separately, they ship crag's version rather than one of their own.

---

## The problem

You told Cursor to run the linter. You told Claude Code too, in a different file. Copilot has a third file. Then you changed the rule — in one of them.

Now every agent follows a different version of your rules, your CI enforces a fourth, and nobody diffs config files. Each bad AI suggestion costs 30 seconds; across a team and a workday that's hours — invisible, because it leaks two seconds at a time.

And config is only half of it. Agents also *learn* things between sessions — root causes, gotchas, conventions. Almost none of it is ever re-checked against reality, so stale lessons quietly poison every future prompt at full confidence.

crag is an amplifier, not a cop. The point isn't compliance — it's relief. Nothing drifts.

---

## What crag does

**One source of truth, compiled to exactly what your tools read.**

In 2026, [AGENTS.md](https://agents.md) won: it's the Linux Foundation standard (60K+ repos) read natively by Codex, Cursor, Copilot, Gemini, Windsurf, Aider, Zed, Junie, and more. crag leans all the way in — AGENTS.md is **both** the human-edited source and the canon:

- `crag analyze` reads your CI and codebase and writes the quality-gate rules into a managed fence in **`AGENTS.md`** (scaffolding one if none exists). No LLM, no network, no keys, zero dependencies. Deterministic — byte-identical output on Linux, macOS, and Windows.
- `crag compile` writes exactly two files, always: **`AGENTS.md`** (the canonical file, full rules, read natively by almost everything) and **`CLAUDE.md`** (a 3-line `@AGENTS.md` import — Claude Code is the one holdout that doesn't read AGENTS.md itself).
- Anything else — **path-scoped rules** for Cursor / Copilot / Windsurf, or **executable gates** for GitHub Actions, Forgejo, Husky, pre-commit, and friends — is opt-in via `crag compile --target <id>` (or `--target all`). Nothing is auto-detected or auto-generated for a tool you didn't ask for; run `crag compile list` to see every available target.

The committed layer — `AGENTS.md` + its managed gates fence + tool satellites + CI workflows — **works for teammates and CI with zero crag runtime.** A collaborator who never installs crag still gets a correct `AGENTS.md`, working CI gates, and their editor's rules. That's the adoption wedge: crag is invisible infrastructure, not a dependency you force on the team.

---

## Quick start

```bash
npm install -g @whitehatd/crag     # or: npx @whitehatd/crag

cd your-repo
crag analyze      # reads CI + codebase → AGENTS.md gates fence   (~1 second)
crag compile      # AGENTS.md + CLAUDE.md import stub, always
crag audit        # drift report
crag hook install  # keep it in sync on every commit
```

That's it. Need a specific tool's format too (Cursor rules, a GitHub workflow, a pre-commit hook)? `crag compile --target <id>` — see `crag compile list` for the full set.

Coming from a legacy `.claude/governance.md`? `crag migrate` folds it into the fence-model `AGENTS.md` (with a banner, never deleting your file). Want a preview first? `crag analyze --dry-run` prints the inferred governance without writing a byte.

---

## Verified memory — unit tests for your agent's memory

The compiler answers *"do all my agents have the same rules?"* The memory layer (**crag Anchor**) answers a harder question: *"is what my agent learned actually true?"*

Engineers don't trust untested code. crag Anchor treats memory the same way — **untested memory is broken memory:**

```
agent failure → insight → atomic claims, each with an executable test
  → grounding (the test re-run against reality, on a schedule)
  → verified principle → crag distill → machine-local rules
  → crag compile / Gate → an enforced rule, in every agent's request
```

- A lesson becomes law only after its test has been re-run against reality. **Stale claims stop counting by omission** — no rot, no manual cleanup.
- Recall returns a per-hit **liveness verdict** (`fresh` / `aging` / `unverified` / `revalidating` / `stale`) so the agent knows what to discount. Trust is *how recently a claim was re-grounded against reality*, not a number that only rises.
- Every rule answers `crag why <id>` with its full evidence chain: session → insight → claim → verification → principle → rule.
- A rule is never trusted on vibes: it carries assertions — executable checks authored at save time — and its pass rate is what re-runs against your live system, not a smoothed score that hides a failing check inside an average.

**Memory rules are never committed to your repo.** They ride requests via Gate, and land machine-locally in `.crag/AGENTS.local.md` (git-ignored automatically). Your teammates never see your personal, machine-verified lessons in a diff — but your agents always do.

```bash
crag memory up        # start the Anchor backend, wire .crag/mcp.json
crag status           # pass rate + corpus counts + red list (--json)
crag inbox            # the few decisions that genuinely need a human
crag why <id>         # the receipt behind any rule
crag distill          # verified principles → .crag/AGENTS.local.md
crag audit --memory   # add the claim-health axis to audit
```

**The trust boundary is sacred.** The compile/audit core never touches a network, an LLM, or a key — if you never run `crag memory`, crag behaves byte-for-byte like the pure compiler it is. All memory/LLM machinery lives in the separate, opt-in Anchor backend.

---

## Commands

Regenerated from `crag --help` (v1.0.0-alpha.1):

| Command | What it does |
|---|---|
| `crag` | analyze + compile in one shot (auto-detects the project) |
| `crag analyze` | Infer gates from the repo → update the `AGENTS.md` gates fence (scaffolds one if none) |
| `crag compile` | Always exactly `AGENTS.md` + `CLAUDE.md`'s `@AGENTS.md` import stub |
| `crag compile --check` | Report drift without writing — the CI drift gate (exit non-zero on drift) |
| `crag compile --global` | Machine-global user layer → `~/.agents/AGENTS.md` (+ tool globals) |
| `crag compile --target <id>` / `all` | One specific format (Cursor, GitHub Actions, ...) / every registry target |
| `crag compile list` | Show all targets grouped by class |
| `crag migrate` | Fold a legacy `.claude/governance.md` into a fence-model `AGENTS.md` |
| `crag audit` | Inspect umbrella: drift, gate reality, fences, environment |
| `crag audit --json` / `--fix` / `--ci` | Machine output / auto-recompile stale targets / exit non-zero on drift |
| `crag audit --diff` / `--env` / `--strict` | Gate-vs-reality view / environment + infra + hook health / warnings-as-failures |
| `crag audit --memory` | Also re-check distilled rules against the live backend (opt-in) |
| `crag hook install` / `--drift-gate` | Pre-commit hook: recompile on governance change / also block on drift |
| `crag distill` / `--check` | Verified principles → `.crag/AGENTS.local.md` / CI-safe preview |
| `crag memory up` / `status` / `down` | Manage the opt-in Anchor backend |
| `crag up` / `--status` / `down` | Start / probe / stop the loop (anchor + gate) from a monorepo checkout |
| `crag status` / `inbox` / `why <id>` | Verified-memory cockpit (needs Anchor) |
| `crag hooks install` | Wire SessionStart/SessionEnd into `.claude/settings.json` |
| `crag workspace` | Monorepo map: workspace type, members, governance hierarchy |
| `crag login` / `sync` / `team` | crag cloud: sync governance + verified-memory snapshots to [app.crag.sh](https://app.crag.sh) |
| `crag sync push` / `crag sync pull` | Device↔cloud memory bridge: relay verified insights/principles through your org (see [memory-sync-v1](./anchor/docs/memory-sync-v1.md)) |

<details>
<summary><b>All compile targets (registry)</b></summary>

Every target is classified in [`src/compile/targets.js`](./src/compile/targets.js) — data, not code. As of the 2026-08-03 collapse, `claude` is the ONLY satellite target — every other tool (Gemini, Zed, Aider, Junie, Cline, Amazon Q, Goose, Kiro, ...) reads `AGENTS.md` natively and gets no generated file at all; a bespoke mirror for a tool that already reads the canonical file was pure duplication, not a feature.

| Class | Targets | Behavior |
|---|---|---|
| **Canonical** | `agents-md` | Full rules. The file (almost) everything reads. |
| **Satellite** | `claude` | 3-line `@AGENTS.md` import for Claude Code (the one holdout that needs a file at all) |
| **Structural** | `cursor`, `windsurf`, `continue`, `copilot` | Path-scoped / glob rules AGENTS.md can't express |
| **Structural — CI** | `github`, `forgejo`, `husky`, `pre-commit`, `lefthook`, `gitlab`, `circleci`, `azuredevops`, `coderabbit` | Executable gates |

Standalone `--target claude` always emits a self-contained mirror (no dangling import) for a repo with no `AGENTS.md` in the same run.
</details>

---

## Why teams trust it

| Property | What it means for you |
|---|---|
| **Deterministic** | SHA-verified byte-identical output across Ubuntu, macOS, Windows. Safe to run in CI, safe to diff, safe to review. |
| **Zero dependencies (CLI)** | `npm ls --all` shows nothing. Nothing to supply-chain-audit but crag itself. |
| **No LLM, no network, no keys** | The compiler core never phones home. Air-gapped friendly. |
| **Refuses to destroy work** | A hand-edited `AGENTS.md` fence is never silently overwritten; hand-written global files are never touched. |
| **Everything answers "why"** | With Anchor: full lineage receipts per rule (`crag why`). Supersede, never delete. |
| **Proven at scale** | [99 popular OSS repos, 0 crashes, 3,540 gates inferred](./benchmarks/leaderboard.md) · [101-repo stress test, ~4,400 invocations, 0 crashes](./benchmarks/stress-test.md) · 780+ tests · Apache-2.0 |

---

## CI integration

Gate CI on drift with a single step — no crag runtime state, no network:

```yaml
# .github/workflows/crag-drift.yml
name: crag drift gate
on: [pull_request]
jobs:
  drift:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: npx @whitehatd/crag compile --check    # exits non-zero if any file drifted
```

`crag compile --check` is the drift gate: it re-derives every target from `AGENTS.md` and fails the build if a committed file is out of sync — so a stale `CLAUDE.md` or Cursor rule can never merge. `crag compile --target github` also generates a governance-guard workflow that re-checks CI ↔ governance sync whenever workflow files change.

Prefer a hosted report? [crag-audit-action](https://github.com/WhitehatD/crag-audit-action) posts a drift comment on every PR. Or audit any public repo in the browser at [crag.sh/audit](https://crag.sh/audit).

---

## Benchmark: 99 repos, zero crashes

We ran crag against 100 of the most popular open-source repos (1 clone timeout). 20+ languages, every major CI system, monorepos to single-file libraries.

| Metric | Result |
|---|---|
| Repos audited | 99 |
| Crashes | **0** |
| Zero AI config files | 54 (55%) |
| Repos with genuine drift | 13 (13%) |
| Total gates inferred | 3,540 (35.8 mean per repo) |

Over half of the most popular repos on GitHub have **no AI agent configuration at all** — every agent session there starts blind. That's the gap.

Full results: [`benchmarks/leaderboard.md`](./benchmarks/leaderboard.md) · [Live leaderboard](https://crag.sh/leaderboard)

---

## Roadmap (honest tense)

**Shipped:**
- Deterministic compiler — `AGENTS.md` canonical, always compiled to `CLAUDE.md`'s import stub, plus 13 opt-in structural targets (Cursor, Copilot, CI/hook formats — `crag compile list`).
- crag Anchor — verified memory: assertions (executable checks authored at save time), a red list of failing ones with receipts, grounding, memory sync.
- crag Gate — rule-injecting, spend-capping OpenAI/Anthropic-compatible proxy.
- **Memory Sync v1** — cross-device principle relay with **local re-verification**: a lesson proven on one machine replicates as a hypothesis and is re-tested per environment before it counts as truth there.

**In flight / planned:**
- **Console v3** — five decision-surfaces (Memory · Needs You · Browser · Rules · Systems) on the live read-model, flipped in via the nav manifest as they pass their Playwright gate.
- **Gate v2** — proxy the OpenAI `/responses` API and true streaming tool-deny (buffer `tool_use` blocks, validate on block-stop), lifting today's non-streaming-only limit.
- **One-binary direction** — collapse the loop into a single distributable so `crag up` is the only thing you install.

---

## The ecosystem

Beyond the three planes above: [VS Code extension](https://marketplace.visualstudio.com/items?itemName=whitehatd.vscode-crag) · [crag.nvim](https://github.com/WhitehatD/crag.nvim) · [GitHub Action](https://github.com/WhitehatD/crag-audit-action) · [app.crag.sh](https://app.crag.sh) cloud console. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the sovereignty rule (no cross-plane imports — contracts only).

---

## Contributing

Issues and PRs at [github.com/WhitehatD/crag](https://github.com/WhitehatD/crag).

The most valuable bug report: a public repo where `crag analyze` misses a language, CI system, or gate pattern — file it with the repo URL and `crag analyze --dry-run` output.

crag governs its own repository: the `AGENTS.md` you see here, the `CLAUDE.md` import, the CI guard — all compiled by crag itself. **Dogfood is law.**

---

Apache-2.0 — [Alexandru Cioc (WhitehatD)](https://github.com/WhitehatD)
