# Legacy grounding & claim stack — inventory before retirement

> Written 2026-08-01, immediately after THE LOOP v2 step 1 (the save contract,
> migration 036) shipped. Its purpose is narrow and specific: **capture what
> the previous generation of this system knows, while the code is still here
> to read.**
>
> This is not a design doc and not a plan. It records what exists, what it
> cost to learn, and — separately and explicitly labelled — my judgment about
> what carries forward. Every factual claim cites `file:line` so it can be
> re-checked against source rather than believed.
>
> Canonical current design: [`../../docs/THE-LOOP.md`](../../docs/THE-LOOP.md).
> Current model: [`assertions.md`](assertions.md).

## Why this document exists

The assertions layer replaces a system that was not naive. It was tuned over
months against a real corpus, and most of its complexity is scar tissue from
specific, dated incidents — an infinite LLM loop, a leaked credential, a
queue that starved, a race that double-processed 23 of 50 insights. Deleting
the code deletes the record of what caused each scar.

The failure mode this document prevents is not "we lose some code." It is
**re-learning an expensive lesson by re-making the mistake it taught.** Read
the "Traps" section before building anything in this area.

---

## Status summary

Status is my judgment (see [Judgments](#judgments-mine-not-the-codes)); the
citations behind each are in the per-module sections.

| module | lines | status | one-line reason |
|---|---:|---|---|
| `claim_layer.py` | 1083 | **retired (write) / live (read)** | decomposer gated off; `claim_rollup`/`_claim_verdict` still serve read paths |
| `claim_taxonomy.py` | 775 | **superseded before shipping** | never wired to any live path; obsoleted by THE-LOOP v2 D4 |
| `claim_verify.py` | 325 | **retired with the write path** | only reachable for pre-existing claim rows |
| `claim_contradiction.py` | 170 | **dead by nesting** | config says on, call site sits behind an off gate |
| `grounding_queue_v2.py` | 864 | **live infrastructure** | queue/worker/orphan-recovery still running; `_is_read_only` reused |
| `grounding_author.py` | 750 | **retired** | LLM-authored falsifiers superseded by agent-authored in-band checks |
| `grounding_resolve.py` | 761 | **retired as policy, lessons carry** | its safety gates are the blueprint for any future auto-mutation |
| `grounding_cost.py` | 165 | **keep — needed again** | model-agnostic cost ledger + budget cap; step 4 (judged lane) needs it |
| `grounding_config.py` | 262 | **live, needs a home decision** | single config source for both generations |
| `disposition.py` | 529 | **live and unrelated** | governs capture triage, not grounding — not superseded by anything |
| `contradiction.py` | 477 | **retired 2026-08-04** | insight-level detector; deleted outright by explicit operator directive (see below) — this document's "do not retire" judgment (line ~385, written 2026-08-01) did not survive contact with the corpus's measured ~75% false-positive rate |

---

## The finding that frames everything: three generations, stacked

The claim layer has the same shape as the console (documented in the console
rebuild plan): **not one stale system, but three unaligned generations, where
the newest never displaced the oldest.**

1. **P1–P5 predicate taxonomy** (`claim_layer.py`) — the live classifier.
   Decomposes an insight into ≤10 atomic claims, types each into a closed
   five-class taxonomy. Write path disabled by default 2026-07-31
   (`engine_daemon.py:1450`, `CRAG_ANCHOR_LEGACY_CLAIM_LAYER`).
2. **Four-family / twelve-class taxonomy** (`claim_taxonomy.py`, 2026-07-28) —
   explicitly "replaced the P1-P5 numbering" (`claim_taxonomy.py:4`) — but
   `claim_layer.py` "is untouched" (`:8`), and the only caller is an operator
   CLI command (`engine-cli.py:2821-2846`). **It never ran in production.**
3. **THE LOOP v2** (2026-07-31, D4) — "no decomposition step, no classes, no
   families in the agent-facing model." This obsoleted generation 2 three days
   after it was written, before it shipped.

`claim_taxonomy.py` is 775 lines of carefully-built, admission-gated taxonomy
that was superseded before it was ever wired in. That is worth noticing as a
pattern, not just an artifact: **both the console and the claim layer grew a
new generation without retiring the old one, and in both cases a third
generation arrived before the second landed.** The consolidation instinct
behind this document is the correct response to that pattern.

### A config that lies

`stack.toml:309` sets `claim_contradiction_enabled = true`. The code default
is `False` (`grounding_config.py:74`). But the only call site,
`engine_daemon.py:1481-1482`, is nested *inside* the
`if _CLAIM_LAYER and _LEGACY_CLAIM_LAYER_ENABLED:` block at
`engine_daemon.py:1450` — which is off by default.

So the claim-level contradiction detector reads as enabled in config and is
unreachable in fact. Anything auditing this system by reading config would
conclude it is running. **When the legacy stack is finally removed, remove
this flag with it** — a live-looking switch wired to nothing is worse than no
switch.

---

## Per-module record

### `claim_layer.py` — decomposition + P1-P5 classification

**Purpose** (`:2-25`): "An insight is a NARRATIVE. This module decomposes it
into ATOMIC CLAIMS, canonicalizes+dedups them into a shared pool, types each
claim with the closed P1-P5 predicate taxonomy, and links parents to claims."

**Design decisions worth keeping in mind**
- *Fail-soft, total by construction* (`:21-24`): every stage degrades to a
  safe default and never raises — the save already returned 200. Decompose
  fails → one summary claim; classify fails → P5; author fails → NULL spec.
- *Classification order is safety-driven* (`:287-308`, "fixed 2026-07-17 per
  insight #3589"): P5 first; P3 temporal before P2 documentary "so a temporal
  fact … is not falsely tagged P2 against a current file it predates"; P2
  requires non-empty load-bearing substrings, because "a hollow file-exists
  check verifies nothing."
- *Local-only authoring, no network, no path guessing* (`:464-482`): rejects
  `curl`/`https://`/`nslookup` and POSIX system paths.
- *Routing isolation enforced in code* (`:970-1027`, `assert_no_interactive_proxy`):
  background grounding must never route through `:8788`/`:8787` — "a
  background burst behind the same bucket as a live session steals that
  session's rate limit." Raises rather than warns.

**Measured** — `CANONICAL_DEDUP_THRESHOLD = 0.92` (`:70`); `MAX_CLAIMS_PER_INSIGHT = 10`
(`:66`); `P5_REVIEW_DAYS = 180` (`:64`); **31% of authored P4 specs guessed
non-local paths** (`:476`, pilot 2026-07-17, incl. an invented
`/var/log/dex_requisitions.log`); 2/50 P1 specs were no-op stubs (`:497`);
**23/50 insights double-decomposed** under a two-worker race (`:871`).

**Still live on read paths**: `claim_rollup`, `_claim_verdict` are called
unconditionally by `aggregates.py` — this is what feeds the console's
`trust_score`. Retiring the write path did not retire these.

### `claim_taxonomy.py` — the taxonomy that never shipped

**Purpose** (`:2-26`): the four-family/twelve-class taxonomy per THE-LOOP §2
(2026-07-28), "a MEASUREMENT INSTRUMENT, not a migration: nothing here writes
to the database, nothing here is called by the daemon's save path."

**Two ideas here are genuinely better than what replaced them and are worth
carrying forward** (judgment — see below):
- *`unclassified` is allowed* (`:15-17`): "v1 was total by construction (every
  claim got a class), which meant the taxonomy could never be shown to be
  wrong." A classifier that cannot fail cannot be measured.
- *Two-sided birth test* (`:72-76`): "a falsifier that passes on current
  reality AND on the null world is a tautology and is rejected at save." Each
  class declares the null world it must fail against — e.g. `auto.anchor`'s is
  "empty file (a bare file-exists check passes here, which is exactly the
  vacuous-falsifier hole this gate closes)."
- Admission enforced structurally at import (`:90-125`): `TaxonomyAdmissionError`
  if a non-attested class ships without a falsifier template or null world.

`LEGACY_MAP` (`:283-289`) is a total P1-P5 → v2 mapping, useful if the
historical corpus is ever re-read: P1→auto.shell, P2→auto.anchor,
P3→auto.temporal, P4→judged.semantic, P5→attested.decision.

### `claim_verify.py` — per-class executors

**Purpose** (`:2-18`): one executor per predicate class, each returning
`{verdict: pass|fail|uncertain, …}`. Three lanes: `local` (P2/P3, free),
`shell` (P1, sandboxed read-only), `llm` (P4, background-only).

**The direct ancestor of `unverifiable_here`** (`:257-280`): "if the claim is
scoped to a project we cannot locate here, do NOT run the falsifier in a
random dir (that fabricates a fail) — yield the neutral `unverifiable_here`
verdict … leaving last_verdict/grounding_due UNTOUCHED (zero trust-math
impact; re-attempted if the repo later appears)."

Also: *device-independence via per-claim `cwd`* (`:60-66`) — "a repo-relative
falsifier … is meaningless unless it runs in the project the claim came
from"; *P3 defaults to pass* (`:147-152`) — "events don't un-happen," fail only
when a referenced artifact is demonstrably absent.

### `claim_contradiction.py` — claim-level detection (dead by nesting)

**Purpose** (`:2-20`): moves contradiction detection from insight level to
claim level — "two ATOMIC assertions about the SAME canonical subject … that
DISAGREE."

**Why it exists** (`:4-12`): "The v2 detector ran at INSIGHT topicality and had
a ~75% FP rate: topically adjacent insights (same subsystem, different
concern) flagged as contradictions." Structural precision: "the claims have to
be ABOUT THE SAME THING and SAY OPPOSITE THINGS."

*Fail-open, not fail-soft* (`:18`, `:105`): any error → no flag at all.
*Antipodality is a tiebreaker, never a trigger* (`:85-88`, `:143-148`).
*Value mismatch requires ≥2 shared non-number tokens* (`:70-82`) — so "port
8786 vs 8788" flags but two unrelated numbers don't.

### `grounding_queue_v2.py` — the durable job queue

**Purpose** (`:1-32`): enqueue/dedup, read-only recipe execution, history
append, and `drain_one_job`.

- *In-process `threading.Lock` on top of `BEGIN IMMEDIATE`* (`:49-61`): two
  threads of the same process both reported a successful `BEGIN IMMEDIATE`
  under a synchronized `Barrier` — "not reproducible when run sequentially or
  across separate processes."
- *`SQLITE_BUSY` is lost-the-race, not success* (`:301-314`): the old code
  returned True on a locked claiming UPDATE, double-counting **~20% of runs**.
- *Orphan recovery* (`:152-181`): a crash mid-job strands rows in `running`
  forever — "observed 2026-07-06: two author jobs stuck 'running' since the
  previous day's process."
- ***`TransientLLMError` must never become a verdict*** (`:502-525`, `:813-818`):
  re-raised past broad `except Exception` handlers on purpose, so a 401/429
  reaches the requeue path "never as a grounding_history 'uncertain' row that
  would re-flag the claim and churn the queue forever."

Measured: **5 real verdicts/24h vs 3,948 author-nulls** pre-autoresolve
(`:776-778`); `_MAX_ATTEMPTS = 3` (`:288`); backoff priority 7/4/1 (`:840`).

### `grounding_author.py` — Tier-A/B classification + LLM authoring

**Purpose** (`:1-28`): Tier A = free mechanical existence probes; Tier B = LLM
authors a `falsification_question` + structured recipe, a second LLM call
adjudicates against real step outputs.

- *When in doubt → Tier B* (`:221-253`): "LLM authoring is better than silence."
- ***The 952-failure incident was a parser bug, not an LLM problem*** (`:120-153`):
  the fence-stripper only handled a closing fence on the last line, but Haiku
  routinely appends a trailing sentence → `JSONDecodeError: Extra data`.
  Stated flatly at `:135`: "This was the PRIMARY cause of the 952-failure
  incident, not an LLM-availability problem."
- *Two-layer secret guard* (`:73-113`): one blocks steps that would *fetch* a
  secret; the other redacts a credential already verbatim in claim content
  that the model might echo back — added because "2026-07-05: insight #2048's
  stored Anthropic key was echoed into 3 falsification questions and written
  to daemon.stderr.log before this guard existed."
- ***The poison pill*** (`:530-546`): an empty steps list passed validation →
  infinite author→reground→author loop; **`recipe_version` reached 156** on one
  claim (`:534`). Zero-step recipes now route to `mechanically_unverifiable`.

### `grounding_resolve.py` — the graded resolution policy

**Purpose** (`:1-43`): "a verdict alone is detection, not resolution." Before
it, "every flagged claim just sat in grounding_queue waiting for a human
(**449 live, 2026-07-05**)."

This module is the most safety-dense in the stack and its lessons are the ones
most likely to be needed again:

- *Mechanical stakes-detection is a backstop, never the gate* (`:68-202`): an
  adversarial review found **10/10 dangerous-prose slips** — "wiping the boot
  disk" — plus regex holes (plural "secrets" past a singular pattern, gerund
  "force-pushing" past `\bforce.?push\b`). The real gate is an LLM classifier
  that is **fail-safe by construction**: "If you are not certain, answer
  'high'" (`:154-157`); unavailable/erroring/ambiguous all resolve to `high`.
- *FIX1/FIX2/FIX2b/FIX3* (`:546-602`) — named, tracked safety patches:
  auto-confidence-mutation restricted to low-stakes insights only (a `pass` on
  a *principle* used to silently bump confidence); auto-content-mutation gated
  by the LLM stakes call; **the same gate mirrored onto the pass path**, because
  probes found "deleting the customer records permanently" and "rotate the AWS
  access key" slipping through *even on pass*; credential redaction on any
  drafted correction.
- ***Head-of-line starvation*** (`:353-360`): skip conditions lived in the Python
  loop, so "9 of the head-10 awaiting review and one poison-pill claim" meant
  "the other ~410 flagged claims were NEVER reached ('Calls today 0' while the
  backlog sat at 428)." Fix: move skip conditions into SQL.

### `grounding_cost.py` — cost ledger + budget cap

**Purpose** (`:1-34`): append-only per-call usage/cost trail plus a hard budget
cap, checked "once per job at the top of `drain_one_job()`" — "the worker
refuses to start a new LLM-calling job rather than risk starving the
operator's own Claude usage" (`:6-11`).

*A model absent from the pricing table gets `est_cost_usd=NULL` rather than a
fabricated guess* (`:51-54`) — the same no-black-box-numbers doctrine the
console rebuild is being held to. *"Today" is derived from ledger row
timestamps, not wall-clock* (`:123-127`), for deterministic tests.

Defaults: `daily_budget_calls=500`, `daily_budget_tokens=2_000_000`.

### `grounding_config.py` — single config source

**Purpose** (`:1-21`): "nothing about the grounding LLM … is hardcoded in
Python"; every parameter in `stack.toml`, every parameter env-overridable, and
"Deleting stack.toml entirely must not break the daemon."

- *`temperature` omitted unless explicitly enabled* (`:148-153`): "Modern
  Anthropic models DEPRECATE `temperature` (a 400 … error)."
- *Legacy env spellings preserved deliberately* (`:82-86`) so existing ops
  scripts don't break.
- *No hot reload* (`:18-20`): a `stack.toml` edit needs a daemon restart.
- The `[claims]` block (`:67-79`) is where generation 2 attached itself — **the
  new system extended this config module rather than getting its own.**

### `disposition.py` — capture triage (not grounding)

**Purpose** (`:1-38`): every promotion in the loop is "ONE shape: a proposed
state transition needing a decision." Governs `insights_staging`, explicitly
"WRAPS/governs promotion, it does not replace" the existing lifecycle.

- *T0/T1/T2* (`:13-30`): T0 auto-executes; T1 agent-delegable when
  `capability="granted"`; T2 needs `human_approved` — "human approves, the
  AGENT PREPARES it" (`:154-174`).
- ***Drain-SLA, stated non-negotiable*** (`:26-30`, `:428-494`): past-deadline t0
  auto-executes the policy default; past-deadline t1/t2 get the *safe* default
  (defer + extend + log), "NEVER a blind auto-accept/merge," explicitly
  contrasted with "the old grounding queue that rotted to **236 items**
  unattended" (`:439`).
- *Self-contained by rule* (`:203-206`): duplicates `_do_supersede` rather than
  importing the daemon — same pattern as `write_gate.py`.
- `suggest_tier_from_history` is a documented no-op stub (`:522-529`).

### `contradiction.py` — insight-level detection (retired 2026-08-04, see note below)

**Purpose** (`:1-48`): Phase 9. On save/distill, find top-3 cosine-similar
active rows in the same project, ask the LLM "does NEW contradict OLD?", flag
the *older* row on a high entailment score.

**The FP story, quantified twice**: "WS2 T4 raised both defaults (cosine
0.55→0.70, entail 0.70→0.90) to cut the **~75% false-positive rate** at SOURCE:
the FP-sweep cleared 0 in 7 days while the queue grew 16→25, **proving
precision has to move upstream of the detector, not downstream of it**"
(`:10-14`). And: "~75% of 33 flagged would have been caught by one of these
filters before the expensive Haiku call" (`:80-82`).

**The FP taxonomy** — three named suppression classes:
1. *Provenance chain* (`:133-190`) — a consolidating insight flagged against
   the fragments it was distilled from. "33 flagged → 25 were complementary."
2. *Temporal cohort* (`:193-248`, 7200s) — "a session discovers a bug, files
   'BUG: X', fixes it, files 'FIX: X implemented' 28 minutes later. These are
   TRUE complementary." **A silent regression lived here**: a legacy `strptime`
   pair returned `None` on offset/microsecond ISO timestamps, so "the cohort
   check FAILED OPEN and this FP suppression stopped working (2026-07-02)."
3. *Same source file* (`:251-288`) — **off by default**, because "legitimate
   contradictions can still occur within one file (e.g., a refactor that
   inverts a claim)."

Cost by design: 3 calls × ~50 tokens ≈ 150 tokens/save (`:42`).

---

## What the assertions layer already inherits

Verified against actual imports, not assumed:

| inherited | from | how |
|---|---|---|
| `scan_content_secrets` | `write_gate.py` | direct import, `checks.py:94` — scrubs check evidence before storage |
| `extract_entities` | `entity_extract.py` | direct import, `assertions.py:59` — powers free proposals |
| `_utcnow_iso` | `lifecycle.py` | direct import, `assertions.py:56` |
| `resolve_root` | `project_roots.py` | **injected by the daemon**, `engine_daemon.py:3221-3222` |
| `get_device_id` | `device_identity.py` | **injected by the daemon**, `engine_daemon.py:3208` |

The last two matter architecturally: `checks.py` does **not** import them.
The daemon wires them into `checks.ExecContext`, so the executor stays a pure
function of its spec with no database dependency. That is a better property
than the legacy stack had, and it was deliberate — keep it.

**The conceptual inheritance is `unverifiable_here`**, and its true ancestor is
older than `claim_verify.py`: `lifecycle.py:49-71` defines the shared
predicate `falsifier_resolvable`, whose stated invariant is
**"flagged ⟺ checkable"** — the groundskeeper must never receive unflaggable
work. Today's executor states the same idea as "a check that cannot execute
must never report failing."

---

## Judgments (mine, not the code's)

Everything above is extracted and cited. What follows is my assessment and
should be argued with rather than inherited.

**Carry forward into the assertions layer:**
1. **The two-sided birth test** (`claim_taxonomy.py:72-76`). Today's executor
   runs a check once at birth and records pass/fail. It does **not** verify
   the check *could* fail — so a tautological assertion (`file_contains` with
   a pattern that matches anything) passes forever and proves nothing. The
   legacy taxonomy solved this and the solution never shipped. This is the
   single most valuable idea in the retired stack.
2. **`unclassified` as a first-class outcome** (`claim_taxonomy.py:15-17`).
   The principle generalizes past classification: any judgment the system
   makes should have an "I don't know" that is recorded, not coerced.
3. **Precision moves upstream, not downstream** (`contradiction.py:10-14`).
   Earned the hard way: a downstream sweep cleared 0 in 7 days while the queue
   grew. Applies directly to the assertions red list.
4. **Fail-safe defaults on any auto-mutation gate** (`grounding_resolve.py:154-157`).
   If step 4 (background repair) ever auto-applies a correction, "if not
   certain, answer high-stakes" is the pattern, and FIX2b's lesson — *gate the
   pass path too* — is the non-obvious half.
5. **`grounding_cost.py` essentially as-is.** Step 4's judged lane needs a cost
   ledger and a budget cap; this one is model-agnostic and already correct,
   including the refusal to guess a price it doesn't know.

**Retire without ceremony:** LLM-authored falsifiers (`grounding_author.py`) —
superseded by the agent authoring its own checks in-band, which removes the
952-failure parser bug, the poison-pill loop, and the secret-echo class
entirely by removing the LLM from the authoring path. P1-P5 (`claim_layer.py`
classification). Volatility TTLs (time is not evidence, per D6).

**Do not retire (VOIDED 2026-08-04):** this section originally recommended
keeping `contradiction.py` and `disposition.py`, on the grounds that neither
is replaced by assertions. The operator overrode that judgment for
`contradiction.py` specifically — insight #2194 measured a ~75% false-positive
rate across the whole contradiction-flagged queue, and insight #4245 records
the direct correction: "those i use every session because im forced to. they
need to be GONE" / "FP TRIAGE LOOP IS AN OLD PIECE OF SHIT THAT HAS NEVER
WORKED PROPERLY." `contradiction.py`, its `suspect_*` columns, and
`contradiction_events` were deleted outright (migration 041) — no flag, no
soft-disable. `disposition.py` is unaffected and remains live: it governs
capture triage, not grounding, and was never part of this judgment's
rationale. Its T0/T1/T2 tiering is still the natural home for any future
"what do I do about this red assertion" triage — it already encodes the
answer to "who is allowed to act on this without a human."

**Open, undecided:**
- `aggregates.py` reads `claim_rollup`/`_claim_verdict` unconditionally. The
  console rebuild removes the `trust_score` these feed — but confirm nothing
  else depends on them before deleting `claim_layer.py`.
- `grounding_config.py` owns config for both generations. Either the
  assertions layer adopts it or it needs a successor; it should not be left
  half-owning a retired system.
- `grounding_queue_v2.py` is live infrastructure (orphan recovery, the
  read-only guard `claim_layer.py` reuses). Step 2 needs an async re-run
  queue — decide whether to reuse this proven one or write a new one, but
  decide deliberately. It has already paid for its concurrency lessons.

## Traps — do not re-learn these

1. A parser bug looks exactly like an unreliable LLM. **952 failures** were a
   fence-stripping bug (`grounding_author.py:135`).
2. Validation that accepts an empty work item creates an infinite loop.
   `recipe_version` hit **156** (`:534`).
3. Skip conditions in the loop instead of in SQL starve the tail. **~410 of
   428** items were never reached (`grounding_resolve.py:357-359`).
4. A transient error recorded as a verdict churns the queue forever
   (`grounding_queue_v2.py:502-525`).
5. `SQLITE_BUSY` on a claiming UPDATE means *lost the race*, not *success* —
   **~20%** double-counting (`:301-314`).
6. A timestamp parser that returns `None` on a valid format fails **open** and
   silently disables the suppression built on it (`contradiction.py:193-248`).
7. An LLM asked for a path will invent one. **31%** of authored specs guessed
   (`claim_layer.py:476`).
8. A credential in stored content gets echoed into whatever the model writes
   next, including logs (`grounding_author.py:96-98`).
9. Background LLM work sharing the interactive proxy steals the live session's
   rate limit (`claim_layer.py:970-1027`).
10. A classifier that cannot say "I don't know" cannot be shown to be wrong
    (`claim_taxonomy.py:15-17`).
