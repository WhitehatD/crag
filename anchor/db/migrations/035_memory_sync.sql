-- 035 - Memory Sync v1 (docs/memory-sync-v1.md)
--
-- WHY: "Insights and principles sync; truth does not." A principle learned on
-- device A relays through the user's crag-cloud org and lands on device B as a
-- CANDIDATE — status 'candidate', full provenance, liveness 'unverified-here' —
-- and must pass device B's OWN grounding (its claims re-verified against B's
-- local reality) before becoming compile-eligible on B. Verified-local content
-- is NEVER overwritten by sync: incoming conflicting text arrives as a
-- candidate linked to the local row, never as fact.
--
-- This migration adds the provenance + candidacy columns to `principles`.
-- The claim pool needs NO schema change: imported claims re-enter the existing
-- canonical dedup (claim_layer.find_canonical_match — exact-hash + embedding
-- >= 0.92) and either LINK to an already-known local claim or insert as an
-- unverified local claim that B's grounding workers falsify normally.
--
-- ADDITIVE ONLY. No existing table/row is dropped or rewritten. Existing
-- principles get status 'active' (the pre-sync world is all locally-born).
--
-- Timestamp convention: ALL TEXT timestamp columns use the canonical Python
-- _utcnow_iso() output. NEVER datetime('now').
--
-- Idempotency: cmd_migrate skips this file if schema_version already has 35.
-- ADD COLUMN has no IF NOT EXISTS; caller tolerates "duplicate column name",
-- mirroring the migration-026/031/032/033 pattern.

-- ---------------------------------------------------------------------------
-- principles: candidacy + sync provenance.
--   status              : 'active' (locally born or locally re-verified) |
--                         'candidate' (arrived via sync, NOT yet verified
--                         here). Candidates are excluded from /rules and from
--                         compile-eligible export until their claims pass
--                         LOCAL grounding.
--   origin_device_id    : stable device id of the exporting device (NULL for
--                         locally-born rows).
--   origin_hostname     : human-readable origin (provenance display only).
--   synced_at           : when this row arrived via /sync/import.
--   sync_remote_id      : the principle's id ON THE ORIGIN DEVICE — together
--                         with origin_device_id + sync_content_hash this is
--                         the import idempotency key (re-importing the same
--                         payload is a no-op).
--   sync_content_hash   : sha256 of the normalized content at import time.
--   sync_conflict_with  : local principle id this candidate overlaps/conflicts
--                         with (shared canonical claim). The local row is
--                         never mutated; the candidate carries the link.
--   verified_locally_at : stamped when the candidate's claims passed local
--                         grounding and status flipped to 'active'.
-- ---------------------------------------------------------------------------
ALTER TABLE principles ADD COLUMN status TEXT NOT NULL DEFAULT 'active';
ALTER TABLE principles ADD COLUMN origin_device_id TEXT;
ALTER TABLE principles ADD COLUMN origin_hostname TEXT;
ALTER TABLE principles ADD COLUMN synced_at TEXT;
ALTER TABLE principles ADD COLUMN sync_remote_id INTEGER;
ALTER TABLE principles ADD COLUMN sync_content_hash TEXT;
ALTER TABLE principles ADD COLUMN sync_conflict_with INTEGER;
ALTER TABLE principles ADD COLUMN verified_locally_at TEXT;

-- Import idempotency lookup: one row per (origin device, remote id, hash).
CREATE INDEX IF NOT EXISTS idx_principles_sync_origin
    ON principles(origin_device_id, sync_remote_id)
    WHERE origin_device_id IS NOT NULL;

-- Candidate triage (inbox 'synced_candidate' items + resolve sweep).
CREATE INDEX IF NOT EXISTS idx_principles_status
    ON principles(status)
    WHERE status != 'active';

-- Record the schema version (mirrors prior migrations' convention).
INSERT OR IGNORE INTO schema_version (version) VALUES (35);
