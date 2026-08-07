-- 042 - Drop the storage of the retired verdict-model subsystems
--
-- WHY: the code was deleted across four commits (bc6227e console surface,
-- c3083b0 engine + MCP, 5202fc9 modules/cron/falsifiers, 72a18d2 the last
-- readers). Six tables outlived it. That is the "left safe, not done"
-- shape: every read site was _table_exists-guarded, so the tables were
-- invisible to every test and every health check while still occupying
-- 24,483 rows of a corpus whose whole job is to hold only what is
-- currently true. Two of them were already being described in the past
-- tense by live comments -- engine_daemon.py:4630 said claim_contradictions
-- was "dropped in" a prior migration when it had 243 rows sitting in it.
-- A comment that lies about the schema is worse than no comment.
--
-- WHAT GOES, and what proved it dead:
--
--   grounding_jobs      10,765   last write 2026-08-04
--   grounding_history    8,722   last write 2026-07-26
--   falsifiers           2,566   last write 2026-07-26
--   grounding_queue        916   last write 2026-08-03
--     The grounding-v2 / Phase 25 job queue, verdict log, and falsifier
--     registry. Their workers, cron, /ground/* endpoints, MCP tool, and
--     console tab are all already gone.
--
--   resolution_proposals 1,271   last write 2026-07-26 (1,255 pending)
--     The grounding-v2 worker's proposed verify/update/supersede actions.
--     aggregates.py:408 already refuses to surface these in the inbox, on
--     the grounds that 1,200+ stale rows about a retired verdict model
--     would drown the one signal that matters. A queue nothing may read
--     and nothing may write is not a queue.
--
--   claim_contradictions   243   status all 'open'
--     The claim-vs-claim contradiction model, retired with
--     claim_contradiction.py and /claims/contradictions in the 2026-08-04
--     wave. Same family as the Phase 9 insight-level detector dropped in
--     041 for a measured ~75% false-positive rate: 243 permanently-'open'
--     rows that no surface renders and no operator will ever adjudicate.
--
-- Detection was the broken half in both models, not adjudication. `arena`,
-- `arena_events`, and `supersede` remain untouched, exactly as 041 left
-- them. `claims`, `claim_embeddings`, `claim_entities`, `claim_relations`,
-- and `insight_claims` are LIVE (predicate-class coverage, /claims/{id},
-- recall) and are NOT touched here.
--
-- FK SAFETY: this is the 038 lesson applied before the fact rather than
-- after. Migration 037 dropped `principles` and left recall_events with a
-- dangling REFERENCES; SQLite resolves every FK target on INSERT even for
-- untouched columns, so /recall returned HTTP 500 for every MCP client on
-- every project for ~2h while a bare curl looked healthy. Before authoring
-- this file, sqlite_master was scanned for inbound REFERENCES to all six
-- tables: there are NONE. Every inbound mention is either the table's own
-- index (dropped with it here) or a prose comment. Nothing needs rebuilding
-- and no FK toggle is required.
--
-- Note for the reader running foreign_key_check after this: the corpus
-- carries 9 PRE-EXISTING violations (recall_events -> insights x7,
-- entity_links -> insights x2), residue of the 037/039/040 id-space remap.
-- They are unrelated to these tables, were present before this migration,
-- and are tracked separately.
--
-- DUMP-THEN-DROP: all 24,483 rows plus each table's full DDL were dumped to
-- an operator-local archive OUTSIDE this repo entirely -- not merely
-- gitignored. This is a public monorepo, and 041 already established why a
-- gitignored subdirectory is the wrong answer: it is invisible to git but
-- not to a filesystem-walking gate, and the dumped row TEXT can carry the
-- operator's private infrastructure vocabulary wherever the file sits. The
-- dump was integrity-checked against the live tables (row counts and column
-- sets matched on all six) before this migration was allowed to run.
-- Operator directive: retired state is "part of the past" -- dump-then-drop,
-- not archive-and-keep. Git history is the record for code; that file is
-- the record for rows.
--
-- Idempotency: cmd_migrate skips this file once schema_version has 42.

BEGIN;

-- grounding-v2 / Phase 25 storage.
DROP INDEX IF EXISTS idx_gj_status_priority;
DROP INDEX IF EXISTS idx_gj_pending_dedup;
DROP TABLE IF EXISTS grounding_jobs;

DROP INDEX IF EXISTS idx_gq_open_claim;
DROP INDEX IF EXISTS idx_gq_status;
DROP INDEX IF EXISTS idx_gq_enqueued;
DROP TABLE IF EXISTS grounding_queue;

DROP INDEX IF EXISTS idx_falsifiers_claim;
DROP INDEX IF EXISTS idx_falsifiers_result;
DROP TABLE IF EXISTS falsifiers;

DROP INDEX IF EXISTS idx_gh_claim;
DROP TABLE IF EXISTS grounding_history;

-- The retired worker's proposed actions.
DROP INDEX IF EXISTS idx_resolution_proposals_status;
DROP INDEX IF EXISTS idx_resolution_proposals_claim;
DROP INDEX IF EXISTS idx_resolution_proposals_pending;
DROP TABLE IF EXISTS resolution_proposals;

-- The retired claim-vs-claim contradiction model.
DROP INDEX IF EXISTS idx_claim_contra_status;
DROP TABLE IF EXISTS claim_contradictions;

INSERT OR IGNORE INTO schema_version (version) VALUES (42);

COMMIT;
