-- ---------------------------------------------------------------------------
-- 043 — recall_events.recalled_at / entity_links.extracted_at: fix the
-- space-format DEFAULT regression from migrations 037/038, backfill the
-- rows it corrupted.
--
-- Migration 027 fixed entity_links.extracted_at's DEFAULT to the canonical
-- 'T'-separated format. Migration 037 rebuilt entity_links (to drop its FK to
-- the collapsed `principles` table) and copied migration 007's ORIGINAL
-- `datetime('now')` DEFAULT instead of 027's fix — reintroducing the exact
-- space-format writer the timestamp-convention gate (scripts/
-- test-timestamp-convention.py) exists to prevent. Migration 038's
-- recall_events rebuild carried the same DEFAULT forward (recall_events never
-- had a prior fix — 025 normalized its historical rows but never touched the
-- live schema's DEFAULT). Both bugs were undetected for six weeks (found via
-- `ruff check`/the timestamp gate after CI stopped running during the
-- crag repo's push-hold): live INSERT statements in engine_daemon.py's
-- /recall endpoint, entity extraction, and engine-cli.py's recall command
-- all omit these columns explicitly, so every write silently fell through to
-- the buggy SQLite-side default. 3,694 of 12,754 recall_events rows and 6,324
-- of 22,637 entity_links rows carried the corrupted format at the time this
-- migration was written. Those call sites are fixed in the same change as
-- this migration (explicit _utcnow_iso() on every INSERT); this migration
-- repairs the schema DEFAULT (belt) and the data (suspenders).
--
-- Everything — backfill AND rebuild — sits inside ONE explicit transaction,
-- nothing outside it but the foreign_keys pragma (037/038's rule: pragma
-- toggle must sit outside, since SQLite silently no-ops it mid-transaction).
-- A backfill UPDATE run standalone before an explicit BEGIN opens an
-- implicit transaction under Python sqlite3's default isolation handling,
-- which then collides with the explicit BEGIN below ("cannot start a
-- transaction within a transaction") under any replay path that executes
-- statement-by-statement instead of via conn.executescript().
-- ---------------------------------------------------------------------------
PRAGMA foreign_keys = OFF;

BEGIN;

-- ── Backfill: same idempotent two-pass GLOB+replace as migration 025 ────────
UPDATE recall_events SET recalled_at = replace(recalled_at, ' ', 'T') || '+00:00'
 WHERE recalled_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE recall_events SET recalled_at = recalled_at || '+00:00'
 WHERE recalled_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND recalled_at NOT GLOB '*+*' AND recalled_at NOT GLOB '*Z';

UPDATE entity_links SET extracted_at = replace(extracted_at, ' ', 'T') || '+00:00'
 WHERE extracted_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE entity_links SET extracted_at = extracted_at || '+00:00'
 WHERE extracted_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND extracted_at NOT GLOB '*+*' AND extracted_at NOT GLOB '*Z';

-- ── Schema fix: rebuild both tables with the canonical DEFAULT ──────────────
CREATE TABLE recall_events_new (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    insight_id   INTEGER REFERENCES insights(id),
    principle_id INTEGER,
    session_id   TEXT,
    query        TEXT,
    hit_rank     INTEGER,
    recalled_at  TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    fingerprint  TEXT,
    role         TEXT,
    epic_tag     TEXT
);

INSERT INTO recall_events_new
    (id, insight_id, principle_id, session_id, query, hit_rank, recalled_at,
     fingerprint, role, epic_tag)
SELECT
     id, insight_id, principle_id, session_id, query, hit_rank, recalled_at,
     fingerprint, role, epic_tag
FROM recall_events;

DROP TABLE recall_events;
ALTER TABLE recall_events_new RENAME TO recall_events;

CREATE INDEX IF NOT EXISTS idx_recall_insight            ON recall_events(insight_id);
CREATE INDEX IF NOT EXISTS idx_recall_session             ON recall_events(session_id);
CREATE INDEX IF NOT EXISTS idx_recall_ts                  ON recall_events(recalled_at);
CREATE INDEX IF NOT EXISTS idx_recall_events_fingerprint  ON recall_events(fingerprint);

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

INSERT INTO entity_links_new
    (id, insight_id, principle_id, entity, entity_type, raw_match, extracted_at,
     canonical_entity_id)
SELECT
     id, insight_id, principle_id, entity, entity_type, raw_match, extracted_at,
     canonical_entity_id
FROM entity_links;

DROP TABLE entity_links;
ALTER TABLE entity_links_new RENAME TO entity_links;

CREATE INDEX IF NOT EXISTS idx_entity_links_entity ON entity_links(entity, entity_type);
CREATE INDEX IF NOT EXISTS idx_entity_links_insight ON entity_links(insight_id);
CREATE INDEX IF NOT EXISTS idx_entity_links_principle ON entity_links(principle_id);
CREATE INDEX IF NOT EXISTS idx_entity_links_canonical
    ON entity_links(canonical_entity_id)
    WHERE canonical_entity_id IS NOT NULL;

INSERT OR IGNORE INTO schema_version (version) VALUES (43);

COMMIT;

PRAGMA foreign_keys = ON;
