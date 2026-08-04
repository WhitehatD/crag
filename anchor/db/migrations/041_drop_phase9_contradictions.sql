-- 041 - Drop the Phase 9 insight-level contradiction detector's storage
--
-- WHY: measured, not assumed. The Phase 9 detector (migration 009,
-- db/contradiction.py) flagged pairs by cosine-similarity + a Haiku
-- entailment call and wrote the verdict onto `insights.suspect_of` +
-- `contradiction_events`. Its own documented false-positive rate is ~75%:
-- of 9 unresolved contradictions in a 2026-05-20 audit of the infra
-- project, ZERO were true contradictions when read by hand (brain insight
-- #2194). The noise was large enough that a dedicated janitor cron
-- (BrainFpSweep / apps/cron/auto-clear-fp-patterns.py, Phase 16-D) existed
-- for the sole purpose of auto-draining provenance + temporal-cohort false
-- positives, and the REMAINDER still demanded a multi-step manual triage
-- ritual every session.
--
-- A queue that is three-quarters noise, needs its own janitor to stay
-- usable, and still costs hand-triage per session is not a feature -- it
-- is a maintenance tax. Same shape as the `principles` table collapsed in
-- 037 (a bookmark flag wearing a table's clothes) and the liveness
-- vocabulary deleted in 676d75f (a retired vocabulary still shouting on
-- every recall).
--
-- Operator directive 2026-08-04: "FP TRIAGE LOOP IS AN OLD PIECE OF SHIT
-- THAT HAS NEVER WORKED PROPERLY IT NEEDS TO BE GONE." Anything not in the
-- end-state design is deleted ENTIRELY -- never gated, never flagged,
-- never kept behind an env var. Git history is the historical record.
-- This VOIDS the planning doc's earlier "keep contradiction.py, change
-- only how it surfaces" clause.
--
-- WHAT SURVIVES: `arena` + `arena_events` + `supersede` are untouched.
-- Arena adjudicates EXPLICIT caller-supplied pairs and never read
-- suspect_*; supersede remains the resolution path. Detection was the
-- broken half, not adjudication.
--
-- DUMP-THEN-DROP: the retiring rows were dumped to an operator-local
-- archive OUTSIDE this repo entirely (not merely gitignored -- this is a
-- public monorepo, and a first attempt to park the dump in a gitignored
-- repo subdirectory was correctly rejected by this repo's own private-
-- vocabulary boundary test: a gitignored directory is invisible to git but
-- not to a filesystem-walking gate, and the dumped insight TEXT itself can
-- carry the operator's private infrastructure vocabulary regardless of
-- where the file sits). 205 insights carrying suspect_of (169 of them not
-- superseded) and 513 contradiction_events rows as of the refreshed dump
-- immediately before this migration ran -- the live counts had drifted up
-- from an earlier 204/512 snapshot because the RUNNING daemon still held
-- Phase 9 in memory and kept flagging on every save until it was restarted
-- onto the
-- post-deletion code.
--
-- `principles` no longer exists (collapsed into is_rule=1 insights by 037),
-- so its own suspect_* columns died with it -- nothing to drop here.
--
-- SQLite: ALTER TABLE ... DROP COLUMN requires >= 3.35. Verified 3.50.2 on
-- the live engine before authoring. `suspect_of` carries a self-referential
-- REFERENCES insights(id); dropping the column drops the constraint with
-- it, so foreign_keys is toggled off for the transaction exactly as 038
-- did when it rebuilt recall_events.
--
-- Idempotency: cmd_migrate skips this file once schema_version has 41.

PRAGMA foreign_keys = OFF;

BEGIN;

-- The audit table: 512 rows of "NEW may contradict OLD" verdicts, read by
-- nothing that survives. Its two indexes go with it.
DROP INDEX IF EXISTS idx_contradiction_old;
DROP INDEX IF EXISTS idx_contradiction_new;
DROP TABLE IF EXISTS contradiction_events;

-- The flag columns on insights. suspect_of was the only self-FK on the
-- table; suspect_detected_at was also the column whose write bumped
-- updated_at and inverted arena's recency strategy (brain insight #3184) --
-- that whole failure mode leaves with it.
ALTER TABLE insights DROP COLUMN suspect_of;
ALTER TABLE insights DROP COLUMN suspect_reason;
ALTER TABLE insights DROP COLUMN suspect_score;
ALTER TABLE insights DROP COLUMN suspect_detected_at;

INSERT OR IGNORE INTO schema_version (version) VALUES (41);

COMMIT;

PRAGMA foreign_keys = ON;
