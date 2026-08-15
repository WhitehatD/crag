-- ---------------------------------------------------------------------------
-- 038 — recall_events: drop the dangling `REFERENCES principles(id)`.
--
-- Migration 037 collapsed `principles` into rule-marked insights and rebuilt
-- BOTH tables it knew carried a schema-level FK to the dropped table
-- (entity_links, task_clusters — see 037's own comment block, which documents
-- this exact failure mode in detail). It MISSED a third: `recall_events`
-- (schema.sql) also declares
--
--     principle_id INTEGER REFERENCES principles(id)
--
-- With `PRAGMA foreign_keys = ON`, SQLite resolves EVERY FK target on a table
-- at INSERT time, including ones the insert never touches — so every write to
-- recall_events raised
--
--     sqlite3.OperationalError: no such table: main.principles
--
-- LIVE IMPACT (2026-08-03, found the hard way): `_do_recall` logs a recall
-- event only when a `session_id` is supplied. Every MCP client always sends
-- one; a bare curl does not. So `/recall` 500'd for EVERY agent session across
-- EVERY project (infra, leyoda-crm, ...) while a hand-run curl looked healthy
-- — the divergence that made this look like an MCP-bridge fault rather than a
-- schema one. Restarting the daemon did not help and could not: the defect is
-- in the DB's own schema, not in loaded code.
--
-- Fix is 037's own remedy applied to the table it missed: rebuild without that
-- one constraint. `principle_id` stays a plain nullable INTEGER — it is set on
-- 0 of the 11,695 historical rows and has no writer left post-collapse, but the
-- column is kept rather than dropped so historical rows keep their shape (law:
-- retention is rebuild-and-copy, never eviction).
--
-- foreign_keys OFF must sit OUTSIDE the transaction — SQLite silently no-ops a
-- pragma toggle attempted mid-transaction (037 learned this; same reason here).
-- ---------------------------------------------------------------------------
PRAGMA foreign_keys = OFF;

BEGIN;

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

-- Column-explicit copy (not SELECT *): the live table grew fingerprint/role/
-- epic_tag via later ALTERs, so its physical column ORDER is not the declared
-- order above. `SELECT *` would silently shift values between columns.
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
CREATE INDEX IF NOT EXISTS idx_recall_session            ON recall_events(session_id);
CREATE INDEX IF NOT EXISTS idx_recall_ts                 ON recall_events(recalled_at);
CREATE INDEX IF NOT EXISTS idx_recall_events_fingerprint ON recall_events(fingerprint);

INSERT OR IGNORE INTO schema_version (version) VALUES (38);

COMMIT;

PRAGMA foreign_keys = ON;
