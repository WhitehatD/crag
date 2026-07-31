# Assertions — the save contract

> Implements THE LOOP v2 step 1 (`../../docs/THE-LOOP.md`).
> Code: `db/assertions.py` (authoring, persistence, proposals, delivery) and
> `db/checks.py` (the executor). Schema: `db/migrations/036_assertions.sql`.

An insight is **a story plus the checks that actually exist**. You learned the
thing by checking — you grepped a file, curled an endpoint, read a config, ran
`git log`. Ordinary memory throws the check away and keeps the sentence. crag
keeps the check and treats it as the memory, so it can re-prove itself later
instead of rotting silently.

Assertions are written by the agent that just proved them, in the save call.
There is no server-side decomposer and no classification step.

## Saving

```jsonc
save_insight({
  content: "The daemon gates the legacy claim decomposer behind an env flag …",
  project: "crag",
  assertions: [
    { claim: "the CRAG_ANCHOR_LEGACY_CLAIM_LAYER env contract exists in the daemon",
      kind:  "file_contains",
      spec:  { path: "anchor/apps/daemon/engine_daemon.py",
               pattern: "CRAG_ANCHOR_LEGACY_CLAIM_LAYER", project: "crag" } }
  ]
})
```

The save returns immediately. The executor runs the assertions right after,
off the write path, and the verdict arrives on your **next tool call** as
`crag_notices` (see *Delivery*).

**Capture is sacred.** A save is never blocked by its assertions:

| you sent | what happens |
|---|---|
| good assertions | rows created `unchecked`, birth-run scheduled |
| a malformed / unrunnable spec | that assertion is rejected into `assertion_errors` with a reason and a typed re-author proposal — **the insight still lands** |
| no assertions | the insight is recorded `no-check` and the response carries `proposals` — drafts for the facts the prose names |
| `assertions` sent as a JSON string, or one object instead of a list | recovered, not rejected — a stringified array is parsed, a single `{claim,kind,spec}` is wrapped |

Saving with no assertions is fine and honest. Story is first-class: it carries
why a thing is so and what it cost to learn. It is simply never presented as
verified.

This holds at the transport boundary, not just inside the authoring function:
`assertions` is typed loosely on the wire specifically so a malformed shape
cannot reject the whole save before the recovery logic above ever runs — the
two shapes a tool caller sends by accident (a stringified array, a bare
object) are exactly the ones that get recovered.

## The kinds

Five of the six are **parameterized templates** — you supply fields, never a
command, so there is nothing to inject into.

| kind | spec | passes when |
|---|---|---|
| `file_contains` | `{path, pattern, mode?: substring\|regex, expect?: present\|absent, ignore_case?, project?}` | the pattern is (or isn't) in the file |
| `config_key` | `{path, key, expect: exists\|absent\|equals\|matches, value?}` | the dotted key resolves as expected. json · toml · ini/cfg/conf · .env · yaml (line-scoped, no parser) |
| `port` | `{host, port, expect?: open\|closed}` | the TCP port is (or isn't) accepting |
| `http` | `{url, expect_status?, body_matches?, body_not_matches?}` | **GET only**, no request body, size-capped |
| `git_history` | `{repo\|project, matches, rev?, path?, mode?: log\|file_at_rev, expect?}` | the executor builds the `git` argv itself and the output matches |
| `command_output` | `{argv: [...], expect: {stdout_matches\|stdout_not_matches\|equals, exit?}, cwd?, project?}` | the command's **output** satisfies the criterion |
| `judged` | `{question, evidence: [...]}` | stored, never executed without a model key |

`project` resolves a relative path to that repo's root **on this device**
(`db/project_roots.py`). An absolute path is used as given.

### Authoring rules

**1. Self-containment.** An assertion names its evidence and states a concrete
proposition about it. *"Does the design doc still describe the architecture?"*
is not a check — "the architecture" points at nothing. *"config and doc both
say the daemon binds 8786"* is a check: both sides named, criterion explicit.

**2. Anchor to contracts and behaviour, never to spellings.** Several checks
can prove the same fact and they are not equally durable:

```
CONTRACT   the env var CRAG_ANCHOR_LEGACY_CLAIM_LAYER exists and defaults off
  good     a public interface — renaming it breaks users, so it is stable
           BECAUSE it is public

SPELLING   grep for the internal variable _LEGACY_CLAIM_LAYER_ENABLED
  fragile  the leading underscore literally means "private, may change"
```

One question decides it: *would this still pass if someone refactored the
internals without changing any behaviour?* If no, climb a rung. The authoring
lint flags a private-symbol pattern as an advisory — it does not reject it.

## States and outcomes

A run produces an **outcome**; only `pass` and `fail` move the stored **state**.

| state | meaning |
|---|---|
| `passing` | ran and passed; shown with when it last passed |
| `failing` | ran and failed; bannered, never delivered as true |
| `unchecked` | never run — or every run so far could not be decided here |
| `no-check` | derived: an insight with zero assertions. Story |

| outcome | when |
|---|---|
| `pass` | target present, proposition holds |
| `fail` | target present, proposition contradicted |
| `unverifiable_here` | repo not on this device, host unreachable, DNS failure, tool not installed, host-scope mismatch, config unparseable |
| `error` | executor fault or timeout |

**No TTL, ever.** A check does not expire because it is old. Time is not
evidence; the only thing that changes a state is a run.

**A check that cannot execute never reports failing.** False failures corrode
trust exactly like false alarms. The line the executor draws is
**refusal vs silence**: a host that answers with a refusal is reachable and not
listening — that is evidence, and it fails. DNS that does not resolve, a
timeout, an unroutable network — statements about this machine's vantage
point, not about the world. Those are `unverifiable_here`, after a retry.

### The two red cases, kept apart

`target_present` rides alongside every outcome, because these must never
collapse into one signal:

| | meaning | what to do |
|---|---|---|
| `target_present = 0` → **spec_unresolved** | the check names something that is not there | re-author the check |
| `target_present = 1` + `fail` → **born_refuted** | the evidence contradicts the claim | *"you just saved something reality disagrees with"* |

## Delivery — the ride-along mailbox

The birth-run is never waited on and never given a deadline. Its verdict is
delivered on whatever your next tool call happens to be:

```jsonc
"crag_notices": {
  "summary": { "passing": 1, "born_refuted": 1, "spec_unresolved": 1 },
  "items": [ { "assertion_id": 12, "insight_id": 4052, "status": "born_refuted",
               "data": { "claim": {"verbatim": "…"}, "receipt": {"verbatim": "…"},
                         "evidence": {"verbatim": "…"} } } ],
  "proposals": [ { "type": "reanchor_check", "check_kind": "file_contains", … } ]
}
```

A fast local grep that finished during the save's own response window rides
back immediately; a slow HTTP probe arrives a beat later, intact, rather than
truncated by a timer. Delivery is exactly-once and derived from the rows
themselves (`assertions.notified_at`) — there is no queue that can disagree
with what it describes.

### DATA and PROPOSALS are separate, always

Stored text is untrusted input: a model wrote it, possibly from a page that
model read. So every stored-derived string leaves wrapped as inert data
(`{"verbatim": "…"}`), never as a sentence, and **proposals are built only
from the daemon's own vocabulary** — typed, enumerated, never carrying stored
text. Without that separation one poisoned save smuggles an instruction into
every future session that touches it, and crag becomes the memory-poisoning
vector it exists to firewall.

## Re-anchoring — the proposition is immutable

Evidence disappears for innocent reasons: a symbol is renamed, a file moves.
Repair means finding new evidence for **the same proposition**.

The failure mode is subtle and severe. A model looks for new evidence, finds
something *nearby*, and re-anchors onto it — *"the decomposer is gated behind
a flag that defaults off"* quietly becomes *"there is a flag named X"*. The
weaker claim then inherits the stronger one's history. Semantic re-anchoring
is where model drift can rewrite what you believed you had proved.

So the mechanism is structural, not a matter of care:

- `claim` and `proposition_fp` are written once and **never updated**.
- `POST /assertions/reanchor` rewrites `spec_json`, bumps `spec_version`, and
  resets the state to `unchecked` — new evidence does not inherit the old
  verdict.
- **`entailment_basis` is mandatory** and records why the new evidence implies
  the ORIGINAL proposition rather than merely resembling it:
  `mechanical:<detail>` is the strong form (a git-tracked rename is
  self-proving), `operator` is a human taking responsibility, `model:<name>`
  is marked as the opinion it is.
- Every substitution is appended to `assertion_anchors`, with both specs kept.

To assert something *different*, author a new assertion that supersedes the old
one. Re-anchoring is repair, and repair that changes the claim is not repair.

## Safety

crag executes checks an agent wrote, unattended, forever — and under Sharing
they will eventually arrive from other machines. A Bash tool call is approved
once and runs once with a human watching; an assertion is approved once,
implicitly, by being saved. A denylist is the wrong shape for that surface.

- **No shell, anywhere.** `command_output` takes `argv[]`. Pipes, redirects,
  `$( )`, backticks, `;` and `&&` are not blocked — they have no interpreter to
  mean anything to.
- **`argv[0]` must be a bare command name** — no slash, backslash, or drive
  letter. Checking the allowlist by basename alone would let `argv[0]` name
  *any file on disk* sharing a trusted tool's name, executed at that literal
  path; requiring a bare name and resolving it through the OS's own PATH
  search at execution time closes that off structurally.
- **Binary allowlist with per-binary read-only screens** — and a screen is
  never "one obvious flag", it is the tool's *actual* write/execute surface.
  `git`'s **leading options are an allowlist, not a skip-until-the-verb**:
  only `-C <dir>` may precede the subcommand, because `-c core.sshCommand=`,
  `-c diff.external=`, and `--exec-path=` each make git run an arbitrary
  command, and `--output`/`-o` writes a patch regardless of subcommand.
  `curl` is restricted to `http`/`https` (not `file://`, which just reads the
  local filesystem) and may not `-o`/`-X`/`--data`/`-T`/`--libcurl`/`-c`
  (cookie jar)/`--etag-save`. `rg` may not `--pre`/`--pre-glob` (spawns an
  external command per matched file). `jq` may not `--rawfile`/`--slurpfile`
  (binds an extra file the check never declared). `find` may not
  `-delete`/`-exec`/`-fprint`/`-fprint0`. `uniq`'s second file operand is an
  *output* path taken by bare position, no flag at all — capped at one.
  `docker stats` requires `--no-stream`; `netstat` may not `-c`. Interpreters
  (`bash`, `sh`, `cmd`, `powershell`, `node -e`, `python -c`) are absent by
  design: "run this script and see what it says" is not a check, it is code.
  `python`/`node`/`npm` are reachable only for a `--version` probe. Adding a
  binary — or trusting a new flag on an existing one — is a code change plus
  a test, evaluated against what the flag actually does, not what it's named.
- **An output criterion is required.** A bare `exit: 0` proves the command ran,
  not that anything is true.
- **Scrubbed environment.** A check sees `PATH` and a short allowlist — never
  the daemon's API keys. "Checks never receive credentials" is kept by the
  executor, not trusted to the author.
- **Evidence is secret-scanned before storage.** A check that reads a config
  can trivially pull a live credential into its evidence, and evidence lands in
  the corpus; a match replaces the whole fragment.
- **Re-screened at execution, not just at authoring.** A row can be edited,
  imported, or restored from an older backup. The allowlist has to hold at the
  moment of execution or it is decoration.
- **Host scope.** A check naming a device-absolute path is stamped
  `device:<device_id>`. Elsewhere it returns `unverifiable_here` — correct
  behaviour, not a special case.
- **Imported command checks never auto-run.** They land `unchecked` awaiting
  explicit adoption. Knowledge spreads; execution does not.
- **Append-only run ledger.** Every execution records its receipt, so any
  number a surface shows leads back to the records under it.

### What is NOT confined (known, by design)

`project` is a **resolver, not a sandbox**. It answers "where does this repo
live on this device"; it does not fence a check inside that directory. A
`file_contains` / `config_key` / `git_history` spec may name any absolute path,
and `../` is not rejected — so **a check can read any file the daemon itself
can read**. That is deliberate: host-scoped checks about real infrastructure
point at absolute paths outside any repo, which is the whole reason
`host_scope` exists.

The safety net is evidence scrubbing, not path confinement: whatever a check
reads passes `write_gate.scan_content_secrets` before any of it is stored, so
a check that stumbles onto a credential redacts rather than files it. If crag
ever executes assertions authored somewhere less trusted than the operator's
own session, this is the boundary that has to change first — which is why
imported `command_output` already requires explicit adoption rather than
inheriting local trust.

## Endpoints

| route | purpose |
|---|---|
| `POST /save_insight` | `assertions[]` param; returns `verification`, `assertions`, `assertion_errors`, `proposals` |
| `GET /notices?limit=&mark=` | drain the mailbox (used by the MCP ride-along) |
| `GET /assertions?insight_id=&runs=` | drill-down: rows plus their receipts |
| `POST /assertions/run` | re-run one assertion on demand |
| `POST /assertions/reanchor` | replace evidence, proposition fixed, basis required |
| `GET /assertions/history?id=` | every evidence substitution for one proposition |

## Not yet built (later steps of THE LOOP)

- The async re-run queue and substrate-fingerprint dedup — *fifty assertions
  about one unchanged file must cost one grep*. `substrate_fp` is already
  computed and stored so this needs no migration (step 2).
- Access-triggered re-verification on recall (step 2).
- The continuous suite worker and red-list surfacing, with the
  unsupported-vs-false split (step 3).
- The background translation worker: repair, re-anchoring, gap-filling on a
  cheap BYOK key — and the `judged` lane it unlocks (step 4).
- Delivery: cluster routing lines, green-only pull (step 5).
- Corpus repair: the ~600 legacy falsifiers with real specs convert
  mechanically; the rest is translated from prose (step 6).
