-- 037 - Collapse principles into rule-marked insights
--
-- WHY: measured 2026-08-03 (brain insight #4198), not assumed: of 167
-- principles, 153 (92%) were promoted from EXACTLY ONE insight (no
-- distillation ever happened), 136 (81%) are verbatim copies of that
-- insight's own text, 165/167 sit at confidence >= 0.9 (a constant wearing
-- a score's clothes -- it discriminates nothing), and 0/164 active
-- principles have ANY assertion behind them. The layer branded "highest
-- trust" was the LEAST verified layer in the whole corpus. `principles`
-- was a bookmark flag wearing a table's clothes, not a distillation layer.
--
-- A rule is now an insight with is_rule=1. Real distillation (2+ sources,
-- 8% of cases) is the EXISTING supersede mechanism applied going forward:
-- N source insights get superseded by one new merged insight carrying
-- rule_source_insights. Memory Sync v1 moves onto insights + assertions
-- (see memory_sync.py's rewrite): what syncs is the STORY plus the
-- ASSERTION SPECS, never a verdict. This migration only carries the sync
-- PROVENANCE columns forward (status/origin/hash/etc.) -- the sync
-- MECHANISM itself is Python, not SQL.
--
-- Shape: additive columns -> data migration -> drop, all in one file, so a
-- partial apply can never leave a half-migrated insights table alongside a
-- principles table still claiming to be the truth.
--
-- Timestamp convention: ALL TEXT timestamp columns already use the
-- canonical Python _utcnow_iso() output on both source tables; migrated
-- verbatim, nothing recomputed here.
--
-- Idempotency: cmd_migrate skips this file once schema_version has 37.
-- Wrapped in an explicit transaction (precedent: migration 005) so a
-- mid-script failure (lock contention, disk full) leaves NEITHER the
-- ALTER TABLEs nor the DROPs applied, rather than a half-migrated DB that
-- reports "duplicate column name" on the next attempt. Live-verified
-- 2026-08-03: the pre-transaction version of this file DID partially apply
-- once (columns added, data migrated, but principles left un-dropped)
-- under lock contention from a daemon that hadn't fully released its
-- connection -- this wrapping is the fix, not a defensive guess.
--
-- foreign_keys OFF, and OUTSIDE the transaction (SQLite silently no-ops a
-- pragma toggle attempted mid-transaction): entity_links.principle_id and
-- task_clusters.principle_id both carry a real `REFERENCES principles(id)`
-- constraint (schema.sql, migrations 007/008), so DROP TABLE principles
-- fails FOREIGN KEY constraint failed with enforcement on. Those historical
-- rows are exactly the "orphaned FK, honest degradation" case documented
-- throughout this migration's consumers (aggregates.py, engine_daemon.py) --
-- turning enforcement off for a schema-only change doesn't touch their data,
-- it just lets the now-intentionally-orphaned column remain instead of
-- blocking the whole collapse.
PRAGMA foreign_keys = OFF;

BEGIN;

-- ---------------------------------------------------------------------------
-- Additive: the rule marker + the sync-provenance columns, migrated from
-- `principles` (see migration 035's column-by-column rationale -- unchanged
-- here, just relocated to the table that now carries them).
-- ---------------------------------------------------------------------------
ALTER TABLE insights ADD COLUMN is_rule INTEGER NOT NULL DEFAULT 0;
ALTER TABLE insights ADD COLUMN rule_source_insights TEXT;
ALTER TABLE insights ADD COLUMN sync_status TEXT;              -- NULL | 'candidate'
ALTER TABLE insights ADD COLUMN origin_device_id TEXT;
ALTER TABLE insights ADD COLUMN origin_hostname TEXT;
ALTER TABLE insights ADD COLUMN synced_at TEXT;
ALTER TABLE insights ADD COLUMN sync_remote_id INTEGER;
ALTER TABLE insights ADD COLUMN sync_content_hash TEXT;
ALTER TABLE insights ADD COLUMN sync_conflict_with INTEGER;
ALTER TABLE insights ADD COLUMN verified_locally_at TEXT;

CREATE INDEX IF NOT EXISTS idx_insights_is_rule
    ON insights(is_rule) WHERE is_rule = 1;
CREATE INDEX IF NOT EXISTS idx_insights_sync_status
    ON insights(sync_status) WHERE sync_status IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_insights_sync_origin
    ON insights(origin_device_id, sync_remote_id) WHERE origin_device_id IS NOT NULL;

-- ---------------------------------------------------------------------------
-- Data migration.
--
-- Case 1 (the measured majority, 92%): a principle with EXACTLY ONE source
-- insight that still exists -- flip that insight in place. No new row, no
-- duplication of what was already duplicated once.
--
-- Case 2 (everything else -- genuine 2+-source distillations, a source
-- insight that no longer exists, or a principle with no source_insights at
-- all): insert as a NEW standalone rule-insight so no principle's content is
-- silently lost. Cross-table supersede references are NOT carried over
-- (superseded_by pointed at another PRINCIPLE's id -- reusing it verbatim
-- on an INSIGHT row would collide with a different row in a different id
-- space); an originally-superseded principle instead lands status='archived'
-- so it stays a queryable historical row without being exposed as a live
-- rule.
-- ---------------------------------------------------------------------------
CREATE TEMP TABLE _p037_single AS
SELECT CAST(p.source_insights AS INTEGER) AS insight_id, p.*
FROM principles p
WHERE p.source_insights IS NOT NULL AND p.source_insights != ''
  AND p.source_insights NOT LIKE '%,%'
  AND EXISTS (SELECT 1 FROM insights i WHERE i.id = CAST(p.source_insights AS INTEGER));

UPDATE insights SET
    is_rule = 1,
    confidence = (SELECT confidence FROM _p037_single s WHERE s.insight_id = insights.id),
    sync_status = (SELECT CASE WHEN s.status = 'candidate' THEN 'candidate' ELSE NULL END
                     FROM _p037_single s WHERE s.insight_id = insights.id),
    origin_device_id = (SELECT origin_device_id FROM _p037_single s WHERE s.insight_id = insights.id),
    origin_hostname = (SELECT origin_hostname FROM _p037_single s WHERE s.insight_id = insights.id),
    synced_at = (SELECT synced_at FROM _p037_single s WHERE s.insight_id = insights.id),
    sync_remote_id = (SELECT sync_remote_id FROM _p037_single s WHERE s.insight_id = insights.id),
    sync_content_hash = (SELECT sync_content_hash FROM _p037_single s WHERE s.insight_id = insights.id),
    sync_conflict_with = (SELECT sync_conflict_with FROM _p037_single s WHERE s.insight_id = insights.id),
    verified_locally_at = (SELECT verified_locally_at FROM _p037_single s WHERE s.insight_id = insights.id)
WHERE id IN (SELECT insight_id FROM _p037_single);

INSERT INTO insights (project, type, content, tags, status, confidence, is_rule,
                       rule_source_insights, sync_status, origin_device_id,
                       origin_hostname, synced_at, sync_remote_id, sync_content_hash,
                       sync_conflict_with, verified_locally_at, embedding,
                       role, epic_tag, session_id, created_at, updated_at)
SELECT p.project, 'decision', p.content, p.tags,
       CASE WHEN p.superseded_by IS NOT NULL THEN 'archived' ELSE 'active' END,
       p.confidence, 1, p.source_insights,
       CASE WHEN p.status = 'candidate' THEN 'candidate' ELSE NULL END,
       p.origin_device_id, p.origin_hostname, p.synced_at, p.sync_remote_id,
       p.sync_content_hash, p.sync_conflict_with, p.verified_locally_at, p.embedding,
       p.role, p.epic_tag, p.session_id, p.created_at, p.updated_at
FROM principles p
WHERE p.id NOT IN (SELECT id FROM _p037_single);

DROP TABLE _p037_single;

-- ---------------------------------------------------------------------------
-- entity_links.principle_id carries `REFERENCES principles(id)` in its
-- CREATE TABLE statement (migration 007). This is a SCHEMA-level dangling
-- reference the moment `principles` drops -- not just orphaned DATA: with
-- `PRAGMA foreign_keys = ON` (any connection that enables it, present or
-- future), inserting a row into entity_links makes SQLite resolve every FK
-- target on that table, including principle_id's, and it raises
-- "no such table: principles" even though the insert never touches that
-- column. Rebuild the table without that one constraint (principle_id
-- stays a plain int column, exactly how every consumer already treats it
-- post-collapse) rather than leave a table whose own DEFINITION refers to
-- something that no longer exists.
-- ---------------------------------------------------------------------------
CREATE TABLE entity_links_new (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    insight_id      INTEGER REFERENCES insights(id),
    principle_id    INTEGER,
    entity          TEXT NOT NULL,
    entity_type     TEXT NOT NULL,
    raw_match       TEXT,
    extracted_at    TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    canonical_entity_id INTEGER REFERENCES entity_canonical(id),
    CHECK ((insight_id IS NOT NULL) OR (principle_id IS NOT NULL)),
    UNIQUE(insight_id, principle_id, entity, entity_type)
);
INSERT INTO entity_links_new SELECT * FROM entity_links;
DROP TABLE entity_links;
ALTER TABLE entity_links_new RENAME TO entity_links;
CREATE INDEX IF NOT EXISTS idx_entity_links_entity ON entity_links(entity, entity_type);
CREATE INDEX IF NOT EXISTS idx_entity_links_insight ON entity_links(insight_id);
CREATE INDEX IF NOT EXISTS idx_entity_links_principle ON entity_links(principle_id);
CREATE INDEX IF NOT EXISTS idx_entity_links_canonical
    ON entity_links(canonical_entity_id)
    WHERE canonical_entity_id IS NOT NULL;

-- ---------------------------------------------------------------------------
-- Destructive: principles is fully collapsed above; principle_claims has no
-- remaining valid FK target and was legacy-grounding-v3-only lineage (claims
-- linked via insight_claims are unaffected -- this only drops the
-- principle-side link table). task_clusters (migration 008) is confirmed
-- dead -- zero callers found in the original rot audit, its 3 daemon
-- endpoints already deleted this same session -- and its own
-- `principle_id REFERENCES principles(id)` column is the identical
-- dangling-schema-FK problem entity_links had; dropping it here rather than
-- rebuilding it for a feature nothing uses.
-- ---------------------------------------------------------------------------
-- IF EXISTS: cmd_migrate runs this file with executescript(), which commits
-- statement-by-statement — a mid-script failure (e.g. another connection
-- holding the DB lock) leaves the earlier statements applied. IF EXISTS lets
-- a resumed run finish instead of dying on the already-dropped table.
DROP TABLE IF EXISTS task_clusters;
DROP TABLE principle_claims;
DROP TABLE principles;

INSERT OR IGNORE INTO schema_version (version) VALUES (37);

COMMIT;

PRAGMA foreign_keys = ON;
