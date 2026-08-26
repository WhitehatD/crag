-- 046 - Drop THE-LOOP v2's assertions substrate, now superseded by
-- checks / check_lanes / check_results (migration 045).
--
-- WHY: `assertions`, `assertion_runs` and `assertion_anchors` (migration
-- 036) implemented a pass/fail-verdict model with one global state per
-- check and an in-place evidence-repair path (`reanchor`). THE-LOOP's
-- frozen design (docs/THE-LOOP.md, 1de6dc0) has neither -- checks store raw
-- replies diffed per lane, and repair is `replaces` (new check, own
-- history, linked lineage), not a versioned in-place edit. The code paths
-- (db/assertions.py's reanchor()/anchor_history()/due_for_reverify(),
-- checks.py's expect-based validators/executors, engine_daemon.py's
-- _assertion_sweep_loop) are deleted in this same change; these three
-- tables are the storage they leave behind.
--
-- WHAT GOES, and what proved it dead:
--
--   assertions           492   233 passing / 47 failing / 212 never run
--   assertion_runs     94,488   append-only receipt ledger, almost entirely
--                                produced by the continuous background sweep
--                                (_assertion_sweep_loop) THE-LOOP §5 retires
--                                by name ("delete the background sweep") --
--                                not real deliveries, a cadence-less timer
--                                re-running everything on a fixed interval.
--   assertion_anchors     493   the reanchor audit trail. Superseded by
--                                checks.replaces_check_id -- THE-LOOP §8 has
--                                no `reanchor` call at all.
--
-- The 492 CHECKS -- the durable, questions-worth-keeping part -- are not
-- lost: anchor/scripts/backfill-checks-v3-from-assertions-v2.py already
-- copied them into `checks` (+ one `check_lanes` row per check, + one
-- `check_results` baseline/gone/not_on_this_machine row for every check
-- that had actually run) BEFORE this migration was authored. Confirm that
-- backfill ran (checks/check_lanes/check_results are non-empty) before
-- applying this file on any install that had live v2 data.
--
-- DUMP-THEN-DROP, same discipline as migration 042: full schema + every row
-- of all three tables dumped to an operator-local archive OUTSIDE this
-- repo entirely (045_assertions_v2_substrate.json -- the same dump 045
-- made before creating checks/check_lanes/check_results),
-- integrity-checked (row counts + column sets matched the live tables)
-- before this migration was allowed to run. That file, not this repo, is
-- the record for these rows -- git history is the record for the code that
-- produced them.
--
-- FK SAFETY: mirrors 042's own check. sqlite_master was scanned for inbound
-- REFERENCES to all three tables -- none found (every mention elsewhere is
-- a prose comment or the table's own index). Nothing needs rebuilding and
-- no FK toggle is required.
--
-- Idempotency: cmd_migrate skips this file once schema_version has 46.

BEGIN;

DROP INDEX IF EXISTS idx_assertions_insight;
DROP INDEX IF EXISTS idx_assertions_state;
DROP INDEX IF EXISTS idx_assertions_undelivered;
DROP INDEX IF EXISTS idx_assertions_substrate;
DROP INDEX IF EXISTS idx_assertions_proposition;
DROP TABLE IF EXISTS assertions;

DROP INDEX IF EXISTS idx_assertion_runs_assertion;
DROP TABLE IF EXISTS assertion_runs;

DROP INDEX IF EXISTS idx_assertion_anchors_assertion;
DROP TABLE IF EXISTS assertion_anchors;

INSERT OR IGNORE INTO schema_version (version) VALUES (46);

COMMIT;
