-- 045 - checks / check_lanes / check_results: THE-LOOP (docs/THE-LOOP.md,
-- frozen at 1de6dc0), build order item 1 -- "results replace verdicts."
--
-- WHY: THE-LOOP v2's `assertions` table (migration 036) stored a pass/fail
-- VERDICT against a declared `expect`, cached as one global `state` column
-- per check. THE-LOOP's frozen design stores REPLIES -- what came back,
-- verbatim -- diffed against the previous reply IN THE SAME LANE. There is
-- no `expect` anywhere in this schema: a check asks a question and records
-- whatever answer it gets, forever. "Passing"/"failing" do not exist as
-- concepts here; "same"/"different"/"baseline" do.
--
-- Three tables replace the old `assertions` + `assertion_runs` +
-- `assertion_anchors`:
--
--   checks         -- one row per question (was `assertions`, minus state
--                     and minus `expect` inside spec_json).
--   check_lanes    -- opaque identity for "this vantage" (this clone, this
--                     worktree, this declared connection). New concept --
--                     v2 had no lanes, one global state per check.
--   check_results  -- append-only replies, sequenced per lane, (was
--                     `assertion_runs`, but the row IS the unit of state
--                     now instead of feeding a cached column).
--
-- `assertion_anchors` (v2's in-place evidence-repair audit trail) has NO
-- successor table. THE-LOOP §8 has no `reanchor` call: repairing a check
-- whose evidence broke is `replaces` -- retire the old check, attach a new
-- one, link the two (`checks.replaces_check_id`). Every lane of the
-- replacement starts at baseline, on purpose (§8: "a new question has no
-- history behind it"). This is a real behavior change, not a renaming: v2
-- could silently widen what a check proves while keeping its history; this
-- schema cannot, by construction.
--
-- Corpus: the operator's 492 live `assertions` rows (233 passing / 47
-- failing / 212 never-run) plus 94,488 `assertion_runs` and 493
-- `assertion_anchors` were dumped in full (schema + rows) to an
-- operator-local archive OUTSIDE this repo entirely (not merely
-- gitignored -- see 041/042's own reasoning for why that distinction
-- matters) before this migration was authored, integrity-checked (row
-- counts + column sets against the live tables) -- same discipline as
-- 041/042. The 492 CHECKS
-- (the durable, questions-worth-keeping part) are backfilled into this
-- schema by anchor/scripts/backfill-checks-v3-from-assertions-v2.py, run
-- BY HAND once, BEFORE this file is applied (mirrors the 039/040 precedent:
-- a data-shape migration with cross-referencing logic is a by-hand Python
-- script outside the auto-chain, not a .sql file). The 94,488 assertion_runs
-- are NOT replayed -- confirmed sweep noise from a cadence-less background
-- timer (`_assertion_sweep_loop`, deleted in this same change), not real
-- deliveries; replaying it would seed every lane with thousands of `same`
-- results nobody ever saw. `assertion_anchors` has no successor and is not
-- migrated -- its job is superseded by `replaces_check_id`, not carried
-- forward as data.
--
-- The old tables are dropped in 046, a separate migration, AFTER this one
-- creates the tables the backfill script needs and AFTER the backfill has
-- run -- never in the same file as the CREATE, so a fresh install (nothing
-- to back fill, nothing to drop) and this operator's install (backfill
-- already done by hand) both apply 045 then 046 safely.
--
-- Timestamp convention: ALL TEXT timestamp columns use the canonical Python
-- _utcnow_iso() output. NEVER datetime('now').
--
-- Idempotency: cmd_migrate skips this file if schema_version already has 45.
-- CREATE TABLE/INDEX use IF NOT EXISTS so a partial application re-runs clean.

-- ---------------------------------------------------------------------------
-- checks -- one row per question attached to an insight.
--
--   insight_id      : owning insight (a THE-LOOP "note"). Surgical: one
--                      check is exactly one question, never smeared across
--                      neighbours.
--   label           : what the check is called, in words ("the daemon port
--                      setting"). Short, for delivery/offer text.
--   asks            : the question itself, self-contained (names its
--                      evidence AND its criterion). Was `claim` in v2.
--                      IMMUTABLE -- see proposition_fp.
--   proposition_fp  : sha256 of the normalized `asks`, stamped at birth,
--                      NEVER recomputed. Unchanged concept from v2
--                      (db/assertions.py:proposition_fp), unchanged
--                      function, carried forward as-is.
--   kind            : dispatch selector -- file_contains | config_key |
--                      port | http | git_history | command_output | judged.
--                      Unchanged from v2; still the only taxonomy axis
--                      (who runs the check), never a classification step.
--   spec_json       : typed fields for this kind. NO `expect` key, ever --
--                      that is the whole point of this migration. A check
--                      reads and records; it does not compare against a
--                      declared expectation.
--   reads_json      : the declared read surface -- everything the answer
--                      depends on (THE-LOOP §5's gate input, §8's `reads`
--                      parameter). Derived from spec_json for the five
--                      mechanical kinds (crag can read it itself); REQUIRED
--                      as an explicit declaration for command_output and
--                      judged, since crag cannot ask either of those and the
--                      gate has nothing else to compare against. v2 kept
--                      this only implicitly, inside spec_json -- making it
--                      a first-class column is new in this migration.
--   substrate_fp    : normalized identity of the read surface
--                      ("file:D:/x/y.py", "http:GET https://...",
--                      "port:h:1234"). Unchanged concept from v2 (already
--                      populated on every row); consumed here as the
--                      read-surface-gate digest for command/judged checks.
--   host_scope      : 'portable' | 'device:<device_id>'. Unchanged from v2.
--   authored_by     : agent | background | imported. Unchanged from v2.
--   trust           : local | imported. Unchanged from v2 -- an imported
--                      command_output still never auto-runs.
--   replaces_check_id : THE-LOOP §8's `replaces` -- this check is the
--                      replacement half of a retire+attach+lineage call.
--                      Both the old and new row stay readable and linked.
--                      No versioned spec history here (that was
--                      `assertion_anchors`'s job) -- a replacement is a NEW
--                      check with its own id, starting at baseline in every
--                      lane, never a patched-in-place spec.
--   retired_at      : set by `retire` (§8). NULL = still offered on
--                      delivery. History is never deleted -- retiring stops
--                      future offers, nothing else.
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS checks (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    insight_id          INTEGER NOT NULL,
    label               TEXT    NOT NULL,
    asks                TEXT    NOT NULL,
    proposition_fp      TEXT    NOT NULL,
    kind                TEXT    NOT NULL,
    spec_json           TEXT    NOT NULL,
    reads_json          TEXT    NOT NULL,
    substrate_fp        TEXT,
    host_scope          TEXT    NOT NULL DEFAULT 'portable',
    authored_by         TEXT    NOT NULL DEFAULT 'agent',
    trust               TEXT    NOT NULL DEFAULT 'local',
    replaces_check_id   INTEGER,
    retired_at          TEXT,
    created_at          TEXT    NOT NULL,
    updated_at          TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_checks_insight
    ON checks(insight_id);

CREATE INDEX IF NOT EXISTS idx_checks_substrate
    ON checks(substrate_fp)
    WHERE substrate_fp IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_checks_proposition
    ON checks(proposition_fp);

-- Delivery filters retired checks out of every offer/gate pass; partial
-- index keeps that scan proportional to what is LIVE, not to corpus size.
CREATE INDEX IF NOT EXISTS idx_checks_live
    ON checks(insight_id)
    WHERE retired_at IS NULL;

-- ---------------------------------------------------------------------------
-- check_lanes -- opaque identity for one vantage on one check.
--
-- "One machine is not one lane" (THE-LOOP §8): two worktrees, two clones or
-- two declared connections on the same laptop are different vantages that
-- can honestly return different answers. Minted when a check's binding is
-- first made for this vantage; NEVER inferred from names.
--
--   device_id     : device_identity.get_device_id() -- stable, hardware-
--                    agnostic per-DB-directory id. Reused as-is from v2's
--                    memory-sync provenance work, repurposed here as the
--                    lane's device axis.
--   binding_desc  : human-readable vantage label ("this worktree", "this
--                    clone", a declared connection's name). Descriptive
--                    only -- identity is (check_id, device_id, binding_desc)
--                    as a whole, never re-derived from this text.
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS check_lanes (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    check_id      INTEGER NOT NULL,
    device_id     TEXT    NOT NULL,
    binding_desc  TEXT,
    created_at    TEXT    NOT NULL,
    UNIQUE(check_id, device_id, binding_desc)
);

CREATE INDEX IF NOT EXISTS idx_check_lanes_check
    ON check_lanes(check_id);

-- ---------------------------------------------------------------------------
-- check_results -- APPEND-ONLY. One row per attempted refresh that produced
-- an outcome. (check_lane_id, seq) is allocated at measurement, unique --
-- this is what makes comparison strictly intra-lane, always (THE-LOOP §8:
-- "Ingestion order never decides anything, by construction").
--
--   outcome        : the reader contract's three outcomes (THE-LOOP §4) --
--                     UNREACHABLE | ABSENT | REPLY. Every reader, existing
--                     or added later, reduces to exactly one of these three.
--   reply          : verbatim bytes of what came back. NULL for
--                     UNREACHABLE/ABSENT (there is nothing to store).
--                     Canonicalized ONLY for the same/different comparison
--                     (CRLF/CR->LF, <=1 trailing newline) -- the stored
--                     value here is always raw.
--   state          : the derived outcome of THIS attempt, stored once at
--                     write, NEVER updated afterward -- baseline | same |
--                     different | not_on_this_machine | gone. (needs the
--                     agent is a delivery-time fact about a check that was
--                     NOT run -- it has no row here, by construction: an
--                     un-run check produces no result.) This is a record of
--                     what one measurement produced, not a cache of current
--                     status -- "the current state of a check in a lane" is
--                     always `SELECT ... WHERE check_lane_id=? ORDER BY seq
--                     DESC LIMIT 1`, a query over this table, never a column
--                     mutated elsewhere.
--   grade          : measured | witnessed | attested (THE-LOOP §3). Who
--                     observed this reply -- crag itself, the harness
--                     catching a command's output, or the agent judging and
--                     signing with the answering model. Never self-declared
--                     by the thing being graded.
--   receipt_json   : the machine-produced trail -- when, where, who, the
--                     tool call that witnessed it. Stamped by crag/the
--                     harness ONLY; report() never accepts a caller-supplied
--                     receipt (THE-LOOP §8: "content may be testimony,
--                     provenance never is").
--   world_commit,
--   world_dirty    : the snapshot recorded with this answer -- repo state
--                     at the moment of measurement.
--   session_id,
--   harness,
--   answering_model : provenance for witnessed/attested replies. NULL for
--                     measured (crag needs none of these to open a file).
-- ---------------------------------------------------------------------------
CREATE TABLE IF NOT EXISTS check_results (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    check_lane_id   INTEGER NOT NULL,
    seq             INTEGER NOT NULL,
    outcome         TEXT    NOT NULL,
    reply           TEXT,
    state           TEXT    NOT NULL,
    grade           TEXT    NOT NULL,
    receipt_json    TEXT,
    world_commit    TEXT,
    world_dirty     INTEGER,
    session_id      TEXT,
    harness         TEXT,
    answering_model TEXT,
    ran_at          TEXT    NOT NULL,
    duration_ms     INTEGER,
    UNIQUE(check_lane_id, seq)
);

-- The read path this whole schema exists for: latest result per lane.
CREATE INDEX IF NOT EXISTS idx_check_results_lane
    ON check_results(check_lane_id, seq DESC);

-- Delivery's "what changed" scan: undelivered-by-recency is handled at the
-- application layer (no notified_at column here -- see aggregates.py
-- rewrite), but ran_at ordering backs the mailbox's oldest-first drain.
CREATE INDEX IF NOT EXISTS idx_check_results_ran_at
    ON check_results(ran_at);

INSERT OR IGNORE INTO schema_version (version) VALUES (45);
