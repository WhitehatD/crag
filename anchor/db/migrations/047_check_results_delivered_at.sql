-- 047 - check_results.delivered_at: the mailbox's delivery-tracking column.
--
-- WHY: THE-LOOP §5's states table says exactly one of the six states is
-- SURFACED to the agent -- `different` ("yes, with both"). Every other state
-- (baseline, same, gone, not_on_this_machine, needs the agent's own row-less
-- case) is silent by design: "this is the promise being kept." The mailbox
-- (db/checks_store.py:drain_notices) needs to know which `different` results
-- have already been shown so a second drain returns nothing new -- the same
-- exactly-once delivery contract v2's `assertions.notified_at` gave the old
-- mailbox, now living on the row it actually describes instead of a cached
-- column on a different table.
--
-- Migration 045 shipped `check_results` without this column on purpose --
-- delivery tracking is a DERIVED READ CONCERN (db/checks_store.py's job, per
-- 045's own comment: "undelivered-by-recency is handled at the application
-- layer... see aggregates.py rewrite"), not part of the append-only ledger's
-- core shape. It arrives now, in its own migration, because checks_store.py's
-- drain_notices() is the first caller that actually needs it -- the same
-- discipline as 041/042/045 splitting schema changes from the code that
-- consumes them.
--
-- APPEND-ONLY IS PRESERVED: this is the one field on `check_results` a
-- caller is allowed to touch after the INSERT, and it is metadata about
-- DELIVERY, not about the observation itself. `outcome`/`reply`/`state`/
-- `grade`/every other column is still written exactly once, at measurement,
-- and never touched again -- delivered_at is not a second verdict, it is a
-- checkbox on an unread-mail icon.
--
-- Timestamp convention: TEXT, canonical Python _utcnow_iso() output when
-- set. NEVER datetime('now'). NULL means "not yet delivered."
--
-- Idempotency: cmd_migrate (engine-cli.py) applies each migration file AT
-- MOST ONCE, gated on schema_version -- it never re-runs a file whose
-- version is already recorded, so the bare ALTER TABLE ADD COLUMN below
-- (which has no IF NOT EXISTS in SQLite) never gets a second attempt on an
-- already-migrated DB. CREATE INDEX IF NOT EXISTS still guards a partial
-- application (process killed between the ALTER and the INSERT below) the
-- same way every other migration in this directory does.

ALTER TABLE check_results ADD COLUMN delivered_at TEXT;

-- The mailbox's own read: "every undelivered `different` row, oldest first."
-- Partial index keeps that scan proportional to what is UNDELIVERED, not to
-- ledger size -- the same shape as 045's idx_checks_live for retired checks.
CREATE INDEX IF NOT EXISTS idx_check_results_undelivered
    ON check_results(ran_at)
    WHERE delivered_at IS NULL;

INSERT OR IGNORE INTO schema_version (version) VALUES (47);
