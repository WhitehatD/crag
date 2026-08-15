-- ---------------------------------------------------------------------------
-- 044 -- close the remaining SQL-side timestamp DEFAULTs (belt) and backfill
-- every corrupted row (suspenders). Same root cause as 043, a wider sweep:
-- any table whose schema still carries datetime('now') as a TEXT column
-- DEFAULT is a live hazard the moment any future INSERT omits that column,
-- exactly as it did for recall_events/entity_links (043) and, found in this
-- same sweep, sessions/broadcast_events/operator_audit_log/token_ledger.
--
-- schema_version.applied_at is the one deliberate exception: every one of the
-- 40+ migration files INSERTs OR IGNOREs (version) only, by design, relying on
-- the table DEFAULT to stamp apply time -- fixing the DEFAULT here fixes every
-- one of those writers at once without touching 40 files. Nothing programmatic
-- reads applied_at (grep-verified); it is a human-audit column, backfilled here
-- anyway for the same reason every other column is: consistency, not necessity.
--
-- insights/project_context/plans/pending_events/recall_feedback/insights_staged
-- have ZERO corrupted rows today (every current writer already supplies the
-- column) -- included anyway so the schema itself can never regress into this
-- bug class again, matching R3 in scripts/test-timestamp-convention.py.
-- ---------------------------------------------------------------------------
PRAGMA foreign_keys = OFF;

BEGIN;

UPDATE broadcast_events SET emitted_at = replace(emitted_at, ' ', 'T') || '+00:00'
 WHERE emitted_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE broadcast_events SET emitted_at = emitted_at || '+00:00'
 WHERE emitted_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND emitted_at NOT GLOB '*+*' AND emitted_at NOT GLOB '*Z';

CREATE TABLE broadcast_events_new (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    emitted_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    kind             TEXT NOT NULL,           -- 'insight_saved' | 'principle_distilled' | 'promote_global' | 'contradiction'
    payload          TEXT NOT NULL,           -- JSON of {insight_id, project, type, tags, ...}
    subscriber_count INTEGER DEFAULT 0        -- how many SSE clients received it
, role       TEXT, epic_tag   TEXT, session_id TEXT);

INSERT INTO broadcast_events_new (id, emitted_at, kind, payload, subscriber_count, role, epic_tag, session_id)
SELECT id, emitted_at, kind, payload, subscriber_count, role, epic_tag, session_id FROM broadcast_events;

DROP TABLE broadcast_events;
ALTER TABLE broadcast_events_new RENAME TO broadcast_events;

CREATE INDEX IF NOT EXISTS idx_broadcast_emitted ON broadcast_events(emitted_at DESC);
CREATE INDEX IF NOT EXISTS idx_broadcast_session_id     ON broadcast_events(session_id)  WHERE session_id IS NOT NULL;

UPDATE operator_audit_log SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE operator_audit_log SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';

CREATE TABLE operator_audit_log_new (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    actor        TEXT NOT NULL DEFAULT 'operator',
    action       TEXT NOT NULL,
    target_class TEXT,
    target_id    TEXT,
    payload      TEXT,    -- JSON
    result       TEXT,    -- JSON
    note         TEXT,
    session_id   TEXT
);

INSERT INTO operator_audit_log_new (id, created_at, actor, action, target_class, target_id, payload, result, note, session_id)
SELECT id, created_at, actor, action, target_class, target_id, payload, result, note, session_id FROM operator_audit_log;

DROP TABLE operator_audit_log;
ALTER TABLE operator_audit_log_new RENAME TO operator_audit_log;

CREATE INDEX IF NOT EXISTS idx_oal_created_at  ON operator_audit_log(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_oal_action      ON operator_audit_log(action);
CREATE INDEX IF NOT EXISTS idx_oal_target      ON operator_audit_log(target_class, target_id);

UPDATE token_ledger SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE token_ledger SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';

CREATE TABLE token_ledger_new (
    id                    INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id            TEXT    UNIQUE,            -- one row per real session; multiple NULLs allowed
    project               TEXT,
    task_summary          TEXT,
    tokens_in             INTEGER DEFAULT 0,
    tokens_out            INTEGER DEFAULT 0,
    cache_hits            INTEGER DEFAULT 0,
    cache_misses          INTEGER DEFAULT 0,
    rtk_savings_pct       REAL    DEFAULT 0,
    headroom_savings_pct  REAL    DEFAULT 0,
    wall_time_sec         REAL    DEFAULT 0,
    model                 TEXT,
    created_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    cache_read_tokens     INTEGER DEFAULT 0,
    cache_write_tokens    INTEGER DEFAULT 0,
    fresh_input_tokens    INTEGER DEFAULT 0,
    recall_hits           INTEGER DEFAULT 0,
    recall_misses         INTEGER DEFAULT 0,
    repeated_errors       INTEGER DEFAULT 0,
    novel_saves           INTEGER DEFAULT 0,
    role                  TEXT                      -- NEW: 'coordinator'|'subagent'|'operator'|NULL
);

INSERT INTO token_ledger_new (id, session_id, project, task_summary, tokens_in, tokens_out, cache_hits, cache_misses, rtk_savings_pct, headroom_savings_pct, wall_time_sec, model, created_at, cache_read_tokens, cache_write_tokens, fresh_input_tokens, recall_hits, recall_misses, repeated_errors, novel_saves, role)
SELECT id, session_id, project, task_summary, tokens_in, tokens_out, cache_hits, cache_misses, rtk_savings_pct, headroom_savings_pct, wall_time_sec, model, created_at, cache_read_tokens, cache_write_tokens, fresh_input_tokens, recall_hits, recall_misses, repeated_errors, novel_saves, role FROM token_ledger;

DROP TABLE token_ledger;
ALTER TABLE token_ledger_new RENAME TO token_ledger;

CREATE INDEX IF NOT EXISTS idx_ledger_date    ON token_ledger(created_at);
CREATE INDEX IF NOT EXISTS idx_ledger_project ON token_ledger(project);
CREATE INDEX IF NOT EXISTS idx_ledger_role    ON token_ledger(role);

UPDATE sessions SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE sessions SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';

CREATE TABLE sessions_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project     TEXT    NOT NULL,
    date        TEXT    NOT NULL,               -- YYYY-MM-DD
    accomplished TEXT,                           -- bullet list
    files_changed TEXT,                          -- bullet list
    commits     TEXT,                            -- bullet list
    decisions   TEXT,                            -- bullet list
    problems    TEXT,                            -- bullet list
    next_steps  TEXT,                            -- bullet list
    duration    TEXT,                            -- e.g. "~2 hours"
    raw_markdown TEXT,                           -- full original markdown for export
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
, session_uuid         TEXT, git_branch           TEXT, commits_count         INTEGER, files_changed_count   INTEGER, wall_time_sec          INTEGER, auto_captured_at      TEXT, narrative_updated_at  TEXT);

INSERT INTO sessions_new (id, project, date, accomplished, files_changed, commits, decisions, problems, next_steps, duration, raw_markdown, created_at, session_uuid, git_branch, commits_count, files_changed_count, wall_time_sec, auto_captured_at, narrative_updated_at)
SELECT id, project, date, accomplished, files_changed, commits, decisions, problems, next_steps, duration, raw_markdown, created_at, session_uuid, git_branch, commits_count, files_changed_count, wall_time_sec, auto_captured_at, narrative_updated_at FROM sessions;

DROP TABLE sessions;
ALTER TABLE sessions_new RENAME TO sessions;

CREATE INDEX IF NOT EXISTS idx_sessions_project     ON sessions(project);
CREATE INDEX IF NOT EXISTS idx_sessions_date        ON sessions(date);
CREATE UNIQUE INDEX IF NOT EXISTS idx_sessions_uuid
    ON sessions(session_uuid) WHERE session_uuid IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_sessions_auto_captured
    ON sessions(auto_captured_at);

UPDATE schema_version SET applied_at = replace(applied_at, ' ', 'T') || '+00:00'
 WHERE applied_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE schema_version SET applied_at = applied_at || '+00:00'
 WHERE applied_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND applied_at NOT GLOB '*+*' AND applied_at NOT GLOB '*Z';

CREATE TABLE schema_version_new (
    version     INTEGER PRIMARY KEY,
    applied_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

INSERT INTO schema_version_new (version, applied_at)
SELECT version, applied_at FROM schema_version;

DROP TABLE schema_version;
ALTER TABLE schema_version_new RENAME TO schema_version;


UPDATE project_context SET updated_at = replace(updated_at, ' ', 'T') || '+00:00'
 WHERE updated_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE project_context SET updated_at = updated_at || '+00:00'
 WHERE updated_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND updated_at NOT GLOB '*+*' AND updated_at NOT GLOB '*Z';

CREATE TABLE project_context_new (
    id                      INTEGER PRIMARY KEY AUTOINCREMENT,
    project                 TEXT    NOT NULL UNIQUE,
    status                  TEXT    DEFAULT 'active',  -- active, paused, completed
    current_branch          TEXT,
    last_session_date       TEXT,
    architecture_decisions  TEXT,
    known_issues            TEXT,
    backlog                 TEXT,
    updated_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

INSERT INTO project_context_new (id, project, status, current_branch, last_session_date, architecture_decisions, known_issues, backlog, updated_at)
SELECT id, project, status, current_branch, last_session_date, architecture_decisions, known_issues, backlog, updated_at FROM project_context;

DROP TABLE project_context;
ALTER TABLE project_context_new RENAME TO project_context;


UPDATE plans SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE plans SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';
UPDATE plans SET updated_at = replace(updated_at, ' ', 'T') || '+00:00'
 WHERE updated_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE plans SET updated_at = updated_at || '+00:00'
 WHERE updated_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND updated_at NOT GLOB '*+*' AND updated_at NOT GLOB '*Z';

CREATE TABLE plans_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project     TEXT    NOT NULL,
    task_number INTEGER NOT NULL,
    description TEXT    NOT NULL,
    status      TEXT    DEFAULT 'pending',       -- pending, in_progress, completed, blocked
    blocked_reason TEXT,
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(project, task_number)
);

INSERT INTO plans_new (id, project, task_number, description, status, blocked_reason, created_at, updated_at)
SELECT id, project, task_number, description, status, blocked_reason, created_at, updated_at FROM plans;

DROP TABLE plans;
ALTER TABLE plans_new RENAME TO plans;

CREATE INDEX IF NOT EXISTS idx_plans_project        ON plans(project);
CREATE INDEX IF NOT EXISTS idx_plans_status         ON plans(status);

UPDATE pending_events SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE pending_events SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';

CREATE TABLE pending_events_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project     TEXT,                                -- NULL = system-level event
    source      TEXT    NOT NULL,                     -- webhook, cron, ci, manual
    event_type  TEXT    NOT NULL,                     -- ci_failure, health_check, cve_alert, deploy_failure, custom
    summary     TEXT    NOT NULL,                     -- human-readable one-liner
    payload     TEXT,                                 -- full JSON payload from source
    priority    TEXT    NOT NULL DEFAULT 'normal',    -- critical, high, normal, low
    status      TEXT    NOT NULL DEFAULT 'pending',   -- pending, claimed, completed, failed, expired
    claimed_by  TEXT,                                 -- session ID that picked this up
    result      TEXT,                                 -- outcome summary after completion
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    claimed_at  TEXT,
    completed_at TEXT,
    expires_at  TEXT                                  -- auto-expire stale events
);

INSERT INTO pending_events_new (id, project, source, event_type, summary, payload, priority, status, claimed_by, result, created_at, claimed_at, completed_at, expires_at)
SELECT id, project, source, event_type, summary, payload, priority, status, claimed_by, result, created_at, claimed_at, completed_at, expires_at FROM pending_events;

DROP TABLE pending_events;
ALTER TABLE pending_events_new RENAME TO pending_events;

CREATE INDEX IF NOT EXISTS idx_events_status   ON pending_events(status);
CREATE INDEX IF NOT EXISTS idx_events_project  ON pending_events(project);
CREATE INDEX IF NOT EXISTS idx_events_priority ON pending_events(priority);

UPDATE recall_feedback SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE recall_feedback SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';

CREATE TABLE recall_feedback_new (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    query         TEXT NOT NULL,
    project       TEXT,
    insight_id    INTEGER,            -- NULL = missing-result flag
    feedback      TEXT NOT NULL,      -- wrong_rank | irrelevant | missing | stale_content
    actual_rank   INTEGER,
    expected_rank INTEGER,
    note          TEXT,
    session_id    TEXT,
    role          TEXT,
    FOREIGN KEY (insight_id) REFERENCES insights(id) ON DELETE SET NULL
);

INSERT INTO recall_feedback_new (id, created_at, query, project, insight_id, feedback, actual_rank, expected_rank, note, session_id, role)
SELECT id, created_at, query, project, insight_id, feedback, actual_rank, expected_rank, note, session_id, role FROM recall_feedback;

DROP TABLE recall_feedback;
ALTER TABLE recall_feedback_new RENAME TO recall_feedback;

CREATE INDEX IF NOT EXISTS idx_recall_feedback_query      ON recall_feedback(query);
CREATE INDEX IF NOT EXISTS idx_recall_feedback_insight_id ON recall_feedback(insight_id);
CREATE INDEX IF NOT EXISTS idx_recall_feedback_feedback   ON recall_feedback(feedback);
CREATE INDEX IF NOT EXISTS idx_recall_feedback_created_at ON recall_feedback(created_at);

UPDATE insights_staged SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE insights_staged SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';

CREATE TABLE insights_staged_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  content TEXT NOT NULL,
  type TEXT,
  tags TEXT,
  project TEXT,
  source_file TEXT,
  role TEXT,                       -- 'subagent' | 'coordinator' | 'operator'
  session_id TEXT,
  epic_tag TEXT,
  spawned_by_agent_id TEXT,        -- which subagent saved it
  spawned_by_task TEXT,            -- the task description
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
  reviewed_at TEXT,
  reviewed_by TEXT,                -- operator name (from OIDC session)
  decision TEXT NOT NULL DEFAULT 'pending',  -- 'pending'|'approved'|'rejected'|'auto-approved'|'auto-rejected'
  decision_reason TEXT,
  promoted_to_insight_id INTEGER   -- FK to insights.id when approved
);

INSERT INTO insights_staged_new (id, content, type, tags, project, source_file, role, session_id, epic_tag, spawned_by_agent_id, spawned_by_task, created_at, reviewed_at, reviewed_by, decision, decision_reason, promoted_to_insight_id)
SELECT id, content, type, tags, project, source_file, role, session_id, epic_tag, spawned_by_agent_id, spawned_by_task, created_at, reviewed_at, reviewed_by, decision, decision_reason, promoted_to_insight_id FROM insights_staged;

DROP TABLE insights_staged;
ALTER TABLE insights_staged_new RENAME TO insights_staged;

CREATE INDEX IF NOT EXISTS idx_staged_decision ON insights_staged(decision);
CREATE INDEX IF NOT EXISTS idx_staged_role ON insights_staged(role);
CREATE INDEX IF NOT EXISTS idx_staged_created_at ON insights_staged(created_at);
CREATE INDEX IF NOT EXISTS idx_staged_promoted ON insights_staged(promoted_to_insight_id);

UPDATE insights SET created_at = replace(created_at, ' ', 'T') || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9] [0-9][0-9]:[0-9][0-9]:[0-9][0-9]*';
UPDATE insights SET created_at = created_at || '+00:00'
 WHERE created_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*'
   AND created_at NOT GLOB '*+*' AND created_at NOT GLOB '*Z';

CREATE TABLE insights_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project     TEXT,                            -- NULL = global insight
    type        TEXT    NOT NULL DEFAULT 'decision', -- decision, pattern, bug-fix, architecture, tool
    content     TEXT    NOT NULL,
    context     TEXT,                            -- what prompted this insight
    tags        TEXT,                            -- comma-separated
    created_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
, status TEXT DEFAULT 'active', verified_at TEXT, source_file TEXT, supersedes INTEGER, updated_at TEXT, confidence     REAL    DEFAULT 0.5, verify_count   INTEGER DEFAULT 0, verify_streak  INTEGER DEFAULT 0, promoted_to    INTEGER, embedding BLOB, last_recalled_at TEXT, superseded_by INTEGER, superseded_at TEXT, supersede_reason TEXT, role       TEXT, epic_tag   TEXT, session_id TEXT, volatility_class TEXT, grounded_at      TEXT, grounded_against TEXT, grounding_due    INTEGER DEFAULT 0, falsifier_id     INTEGER, grounding_mode TEXT, embedding_model_version TEXT, is_rule INTEGER NOT NULL DEFAULT 0, rule_source_insights TEXT, sync_status TEXT, origin_device_id TEXT, origin_hostname TEXT, synced_at TEXT, sync_remote_id INTEGER, sync_content_hash TEXT, sync_conflict_with INTEGER, verified_locally_at TEXT);

INSERT INTO insights_new (id, project, type, content, context, tags, created_at, status, verified_at, source_file, supersedes, updated_at, confidence, verify_count, verify_streak, promoted_to, embedding, last_recalled_at, superseded_by, superseded_at, supersede_reason, role, epic_tag, session_id, volatility_class, grounded_at, grounded_against, grounding_due, falsifier_id, grounding_mode, embedding_model_version, is_rule, rule_source_insights, sync_status, origin_device_id, origin_hostname, synced_at, sync_remote_id, sync_content_hash, sync_conflict_with, verified_locally_at)
SELECT id, project, type, content, context, tags, created_at, status, verified_at, source_file, supersedes, updated_at, confidence, verify_count, verify_streak, promoted_to, embedding, last_recalled_at, superseded_by, superseded_at, supersede_reason, role, epic_tag, session_id, volatility_class, grounded_at, grounded_against, grounding_due, falsifier_id, grounding_mode, embedding_model_version, is_rule, rule_source_insights, sync_status, origin_device_id, origin_hostname, synced_at, sync_remote_id, sync_content_hash, sync_conflict_with, verified_locally_at FROM insights;

DROP TABLE insights;
ALTER TABLE insights_new RENAME TO insights;

CREATE INDEX IF NOT EXISTS idx_insights_project     ON insights(project);
CREATE INDEX IF NOT EXISTS idx_insights_type        ON insights(type);
CREATE INDEX IF NOT EXISTS idx_insights_embedded
    ON insights(id) WHERE embedding IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_insights_last_recall ON insights(last_recalled_at);
CREATE INDEX IF NOT EXISTS idx_insights_not_superseded
    ON insights(id) WHERE superseded_by IS NULL;
CREATE INDEX IF NOT EXISTS idx_insights_superseded_by
    ON insights(superseded_by) WHERE superseded_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_insights_session_id ON insights (session_id)
    WHERE session_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_insights_grounding_due
    ON insights(grounding_due) WHERE grounding_due = 1;
CREATE INDEX IF NOT EXISTS idx_insights_grounded_at   ON insights(grounded_at);
CREATE INDEX IF NOT EXISTS idx_insights_volatility    ON insights(volatility_class);
CREATE INDEX IF NOT EXISTS idx_insights_grounding_mode
    ON insights(grounding_mode) WHERE grounding_mode = 'judgment';
CREATE INDEX IF NOT EXISTS idx_insights_is_rule
    ON insights(is_rule) WHERE is_rule = 1;
CREATE INDEX IF NOT EXISTS idx_insights_sync_status
    ON insights(sync_status) WHERE sync_status IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_insights_sync_origin
    ON insights(origin_device_id, sync_remote_id) WHERE origin_device_id IS NOT NULL;
CREATE TRIGGER insights_ai AFTER INSERT ON insights BEGIN
  INSERT INTO insights_fts(rowid, content, tags, context, type)
    VALUES (new.id, new.content, COALESCE(new.tags,''), COALESCE(new.context,''), new.type);
END;
CREATE TRIGGER insights_au AFTER UPDATE ON insights BEGIN
  INSERT INTO insights_fts(insights_fts, rowid, content, tags, context, type)
    VALUES ('delete', old.id, old.content, COALESCE(old.tags,''), COALESCE(old.context,''), old.type);
  INSERT INTO insights_fts(rowid, content, tags, context, type)
    VALUES (new.id, new.content, COALESCE(new.tags,''), COALESCE(new.context,''), new.type);
END;
CREATE TRIGGER insights_ad AFTER DELETE ON insights BEGIN
  INSERT INTO insights_fts(insights_fts, rowid, content, tags, context, type)
    VALUES ('delete', old.id, old.content, COALESCE(old.tags,''), COALESCE(old.context,''), old.type);
END;

INSERT OR IGNORE INTO schema_version (version) VALUES (44);

COMMIT;

PRAGMA foreign_keys = ON;
