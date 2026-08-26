-- 048 - Drop the v3 claim-decomposition storage (claims / insight_claims /
-- claim_entities / claim_embeddings)
--
-- WHY: THE-LOOP (docs/THE-LOOP.md) replaced the whole verdict-model lineage
-- -- v2 insight-level grounding, v3 claim-level decomposition, and the
-- liveness rollup on top of both -- with checks/check_lanes/check_results
-- (migration 045, build order item 1: "results replace verdicts"). Reads
-- what a check asks, records what came back, diffs it against the same
-- lane's previous reply. Nothing decomposes a note into P1-P5 atomic claims
-- and verifies them anymore.
--
-- claim_layer.py's claim_rollup()/_claim_verdict() was the LAST live reader
-- of these four tables -- read-only, feeding /query/insights/{id}'s
-- claims_summary and build_lineage's claims leg, both console-only. Deleted
-- in this same change (anchor/db/claim_layer.py + its 4 call sites in
-- engine_daemon.py: the try/import, the overlay bind() kwarg, the
-- claims_summary block, and the _CLAIM_LAYER guard itself).
--
-- CONFIRMED DEAD, not just unread: grepped anchor/ for INSERT INTO on each
-- of the four table names. The only hit outside this migration's own
-- archive script was apps/console/e2e/fixtures/seed.py, a test fixture
-- (updated in the same commit to stop seeding a table that no longer
-- exists). No production code path has written a claim since the v3
-- decomposition worker was retired.
--
-- WHAT STAYS: claim_relations (graph v2, migration 027) is a different
-- table for a different purpose -- entity/insight/principle relations
-- (SUPPORTS/CONTRADICTS/REFINES/...), still live via engine-cli.py and
-- graph v2 tests. disposition_log's optional claim_id column is untouched;
-- SQLite never declared it as a foreign key (see FK SAFETY below), so it
-- keeps working, just always NULL going forward. llm_cost_ledger.claim_id
-- is the same story -- a loose tag column, not an FK.
--
-- Sibling legacy tables from the SAME retired verdict model -- grounding_jobs,
-- grounding_queue, falsifiers, grounding_history, resolution_proposals,
-- claim_contradictions -- were already dropped in migration 042. This
-- closes out the four migration 042 explicitly left alone as "LIVE ...
-- and are NOT touched here" (042's own words, now false in the other
-- direction -- they are retired too).
--
-- FK SAFETY: the 038 lesson (migration 037 dropped `principles` and left
-- recall_events with a dangling REFERENCES, causing a 2h outage) applied
-- before the fact, same as 042. sqlite_master was scanned for inbound
-- REFERENCES to claims/insight_claims/claim_entities/claim_embeddings:
-- none exist. Every inbound mention of "claim" elsewhere in the schema is
-- either these tables' own indexes (dropped with them here) or an
-- unrelated loose tag column (llm_cost_ledger.claim_id,
-- disposition_log.claim_id, grounding-era claim_kind columns on tables
-- already gone).
--
-- DUMP-THEN-DROP: all 14,103 rows (claims 4,075 / insight_claims 2,729 /
-- claim_entities 3,224 / claim_embeddings 4,075) plus each table's full DDL
-- and index DDL were dumped to an operator-local archive OUTSIDE this repo
-- entirely -- not merely gitignored, same discipline as 041/042/045: a
-- gitignored subdirectory is invisible to git but not to a filesystem-
-- walking gate, and dumped row TEXT can carry the operator's private
-- infrastructure vocabulary wherever it sits. Integrity-checked (row
-- counts + column sets against the live tables) before this migration was
-- authored.
--
-- Idempotency: cmd_migrate skips this file once schema_version has 48.

BEGIN;

DROP INDEX IF EXISTS idx_claims_canonical_active;
DROP INDEX IF EXISTS idx_claims_class;
DROP INDEX IF EXISTS idx_claims_due;
DROP INDEX IF EXISTS idx_claims_review;
DROP INDEX IF EXISTS idx_claims_prim_ent;
DROP TABLE IF EXISTS claims;

DROP INDEX IF EXISTS idx_insight_claims_claim;
DROP TABLE IF EXISTS insight_claims;

DROP INDEX IF EXISTS idx_claim_entities_entity;
DROP INDEX IF EXISTS idx_claim_entities_canon;
DROP TABLE IF EXISTS claim_entities;

DROP TABLE IF EXISTS claim_embeddings;

INSERT OR IGNORE INTO schema_version (version) VALUES (48);

COMMIT;
