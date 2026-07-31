-- 036 - Assertions: the save contract (THE LOOP v2, docs/THE-LOOP.md step 1)
--
-- WHY: "The check is the memory's body. The prose is the story of why anyone
-- cared." An insight becomes a story plus zero or more ASSERTIONS, authored by
-- the agent that just proved them, in the save call itself. There is no
-- server-side decomposer and no classification step -- whether a check greps a
-- file, hits a port, reads a config key or queries git history is DISPATCH,
-- the executor's business, never a category anyone classifies into.
--
-- This migration adds the two tables that layer holds:
--   assertions      -- the checks themselves, one row per check
--   assertion_runs  -- append-only receipt ledger, one row per execution
--
-- ADDITIVE ONLY. The legacy grounding stack (claims, falsifiers,
-- grounding_queue, grounding_jobs) is NOT touched, NOT dropped and NOT
-- migrated here: it stays queryable history, and the ~600 falsifiers carrying
-- real specs convert during the corpus repair pass (THE-LOOP step 6). Two
-- layers coexist during the transition by design.
--
-- Timestamp convention: ALL TEXT timestamp columns use the canonical Python
-- _utcnow_iso() output. NEVER datetime('now').
--
-- Idempotency: cmd_migrate skips this file if schema_version already has 36.
-- CREATE TABLE/INDEX use IF NOT EXISTS so a partial application re-runs clean.

-- ---------------------------------------------------------------------------
-- assertions -- one row per check attached to an insight.
--
--   insight_id      : owning insight. Assertions are SURGICAL: one red
--                     assertion is exactly one red assertion, it does not
--                     smear across its neighbours or its story.
--   claim           : the proposition in words, self-contained (names its
--                     evidence AND states a concrete criterion). This is the
--                     admission bar -- a claim that cannot name both sides is
--                     story, not a check.
--                     IMMUTABLE. See proposition_fp.
--   proposition_fp  : sha256 of the normalized claim, stamped at birth and
--                     NEVER recomputed. This is the assertion's IDENTITY.
--
--                     Why it exists: re-anchoring (THE-LOOP step 4) repairs a
--                     check whose evidence disappeared -- a renamed symbol, a
--                     moved file. The failure mode is subtle and severe: a
--                     model looks for new evidence, finds something NEARBY,
--                     and re-anchors onto it. "The decomposer is gated behind
--                     a flag that defaults OFF" quietly becomes "there is a
--                     flag named X" -- a different, weaker proposition, now
--                     wearing the original's history and confidence. Semantic
--                     re-anchoring is where model drift can rewrite what you
--                     believed you had proved.
--
--                     The structural answer: THE PROPOSITION IS FIXED, THE
--                     EVIDENCE SPECIFICATION IS VERSIONED. A re-anchor may
--                     rewrite spec_json and bump spec_version; it may never
--                     touch claim or proposition_fp. Deciding the proposition
--                     changed is not an edit -- it is a NEW assertion that
--                     supersedes this one (supersedes_assertion_id), leaving
--                     both auditable. Enforced in db/assertions.py, recorded
--                     in assertion_anchors, and the burden the re-anchor must
--                     discharge is ENTAILMENT (the new evidence implies the
--                     ORIGINAL proposition), not similarity.
--   kind            : dispatch selector --
--                     file_contains | config_key | port | http | git_history
--                     | command_output | judged
--                     The first five are PARAMETERIZED TEMPLATES: the author
--                     supplies fields, never a command. command_output is the
--                     single escape hatch (argv allowlist, no shell). judged
--                     is stored but never executed without a key.
--   spec_json       : the typed fields for this kind. JSON object, validated
--                     at authoring time by db/assertions.py. MUTABLE, but only
--                     through a recorded re-anchor (see spec_version).
--   spec_version    : 1 at birth, +1 per accepted re-anchor. Every prior spec
--                     survives in assertion_anchors -- an evidence change is
--                     never silent.
--   substrate_fp    : normalized identity of WHAT THIS READS
--                     ("file:D:/x/y.py", "http:GET https://...", "port:h:1234").
--                     Populated now, consumed by THE-LOOP step 2: fifty
--                     assertions about one unchanged file must cost one grep.
--   host_scope      : 'portable' | 'device:<device_id>'. A check naming a
--                     device-absolute path is perfectly valid HERE and useless
--                     elsewhere; it runs only on a matching host and returns
--                     unverifiable_here everywhere else -- never a fail.
--   state           : passing | failing | unchecked.
--                     There is NO 'no-check' value: no-check is DERIVED (an
--                     insight with zero assertion rows is story). A state that
--                     cannot be stored cannot drift.
--                     NOTE: state is only ever moved by a RUN. No TTL, ever --
--                     time is not evidence.
--   last_outcome    : pass | fail | unverifiable_here | error.
--                     Distinct from `state` on purpose: a run that COULD NOT
--                     EXECUTE (repo absent here, host unreachable, transient
--                     DNS, host_scope mismatch) yields unverifiable_here and
--                     leaves state 'unchecked'. False failures corrode trust
--                     exactly like false alarms.
--   target_present  : 0 | 1 | NULL -- did the thing the check NAMES exist?
--                     This is the unsupported-vs-refuted split at the source:
--                       target_present=0            -> spec unresolved, re-author
--                       target_present=1 + fail     -> BORN REFUTED, the memory
--                                                      contradicts reality
--                     Step 3 reads this column instead of re-deriving it.
--   last_receipt    : the exact rendered check that ran ("grep -n X in Y",
--                     the argv, the URL). Trust is a timestamp plus a receipt
--                     you can go re-run yourself, not a confidence score.
--   last_evidence   : head of what came back, secret-scanned before storage.
--   last_reason     : machine-readable why for unverifiable_here / error.
--   authored_by     : agent | background | imported.
--   trust           : local | imported. An imported command_output NEVER
--                     auto-runs -- it lands unchecked awaiting adoption. Built
--                     now so Sharing ("ship the check, not the answer") needs
--                     no retrofit later.
--   notified_at     : NULL until this row's state change has ridden along on
--                     an MCP tool result. The mailbox is DERIVED from this
--                     column -- there is no separate queue table to drift.
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS assertions (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    insight_id          INTEGER NOT NULL,
    claim               TEXT    NOT NULL,
    proposition_fp      TEXT    NOT NULL,
    kind                TEXT    NOT NULL,
    spec_json           TEXT    NOT NULL,
    spec_version        INTEGER NOT NULL DEFAULT 1,
    anchored_at         TEXT,
    anchor_reason       TEXT,
    supersedes_assertion_id INTEGER,
    substrate_fp        TEXT,
    host_scope          TEXT    NOT NULL DEFAULT 'portable',
    state               TEXT    NOT NULL DEFAULT 'unchecked',
    last_outcome        TEXT,
    last_run_at         TEXT,
    last_receipt        TEXT,
    last_evidence       TEXT,
    last_reason         TEXT,
    target_present      INTEGER,
    run_count           INTEGER NOT NULL DEFAULT 0,
    unverifiable_count  INTEGER NOT NULL DEFAULT 0,
    authored_by         TEXT    NOT NULL DEFAULT 'agent',
    trust               TEXT    NOT NULL DEFAULT 'local',
    origin_device       TEXT,
    notified_at         TEXT,
    created_at          TEXT    NOT NULL,
    updated_at          TEXT    NOT NULL
);

-- Every read path starts from an insight ("what does this memory prove?").
CREATE INDEX IF NOT EXISTS idx_assertions_insight
    ON assertions(insight_id);

-- The red list + the continuous suite's work queue (step 3) scan by state.
CREATE INDEX IF NOT EXISTS idx_assertions_state
    ON assertions(state);

-- The mailbox drain: undelivered state changes only. Partial index keeps it
-- proportional to what is PENDING, not to corpus size.
CREATE INDEX IF NOT EXISTS idx_assertions_undelivered
    ON assertions(notified_at)
    WHERE notified_at IS NULL;

-- Step 2's execution dedup ("one unchanged file = one grep") groups by this.
CREATE INDEX IF NOT EXISTS idx_assertions_substrate
    ON assertions(substrate_fp)
    WHERE substrate_fp IS NOT NULL;

-- Proposition identity: find every assertion that ever carried this claim,
-- across re-anchors and supersessions.
CREATE INDEX IF NOT EXISTS idx_assertions_proposition
    ON assertions(proposition_fp);

-- ---------------------------------------------------------------------------
-- assertion_anchors -- APPEND-ONLY history of EVIDENCE changes.
--
-- One row per accepted re-anchor. The proposition never appears here because
-- it never changes; what is recorded is which evidence spec was replaced by
-- which, who proposed it, and on what grounds it was accepted.
--
--   entailment_basis : the justification that the NEW evidence implies the
--                      ORIGINAL proposition -- not that it looks related.
--                      'birth' for the initial spec, 'operator' when a human
--                      adopted it, 'mechanical:<detail>' when the substitution
--                      is itself checkable (a git-tracked rename is the clean
--                      case: git IS a rename oracle), 'model:<model>' when a
--                      judged step supplied it.
--   accepted_by      : agent | operator | background
--
-- A re-anchor with no entailment_basis is not accepted. This is the row that
-- makes "did something quietly rewrite what I proved?" an answerable question
-- instead of a worry.
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS assertion_anchors (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    assertion_id      INTEGER NOT NULL,
    proposition_fp    TEXT    NOT NULL,
    from_spec_version INTEGER,
    to_spec_version   INTEGER NOT NULL,
    from_kind         TEXT,
    to_kind           TEXT    NOT NULL,
    from_spec_json    TEXT,
    to_spec_json      TEXT    NOT NULL,
    entailment_basis  TEXT    NOT NULL,
    accepted_by       TEXT    NOT NULL,
    note              TEXT,
    created_at        TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_assertion_anchors_assertion
    ON assertion_anchors(assertion_id, to_spec_version DESC);

-- ---------------------------------------------------------------------------
-- assertion_runs -- APPEND-ONLY receipt ledger. One row per execution.
--
-- Every unattended execution is auditable: what ran, when, what came back,
-- how long it took. This is also the drill-down behind any number a surface
-- ever shows about verification -- a metric without its underlying records is
-- a black box, and a black box is exactly what crag exists to replace.
--
-- Rows are NEVER updated or deleted. `assertions.last_*` is a denormalized
-- cache of the newest row here, for cheap reads.
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS assertion_runs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    assertion_id    INTEGER NOT NULL,
    ran_at          TEXT    NOT NULL,
    outcome         TEXT    NOT NULL,
    target_present  INTEGER,
    receipt         TEXT,
    evidence        TEXT,
    reason          TEXT,
    duration_ms     INTEGER,
    error           TEXT
);

CREATE INDEX IF NOT EXISTS idx_assertion_runs_assertion
    ON assertion_runs(assertion_id, ran_at DESC);

-- Record the schema version (mirrors prior migrations' convention).
INSERT OR IGNORE INTO schema_version (version) VALUES (36);
