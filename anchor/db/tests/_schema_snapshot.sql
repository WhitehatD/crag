CREATE TABLE claims (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    canonical_key       TEXT    NOT NULL,
    text                TEXT    NOT NULL,
    predicate_class     TEXT,
    predicate_spec      TEXT,
    predicate_version   INTEGER DEFAULT 1,
    status              TEXT    NOT NULL DEFAULT 'active',
    primary_entity      TEXT,
    primary_entity_type TEXT,
    review_after        TEXT,
    grounded_at         TEXT,
    grounding_due       INTEGER NOT NULL DEFAULT 0,
    last_verdict        TEXT,
    superseded_by       INTEGER,
    created_at          TEXT    NOT NULL,
    updated_at          TEXT
, applicability TEXT);

CREATE TABLE insights (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project     TEXT,                            -- NULL = global insight
    type        TEXT    NOT NULL DEFAULT 'decision', -- decision, pattern, bug-fix, architecture, tool
    content     TEXT    NOT NULL,
    context     TEXT,                            -- what prompted this insight
    tags        TEXT,                            -- comma-separated
    created_at  TEXT    DEFAULT (datetime('now'))
, status TEXT DEFAULT 'active', verified_at TEXT, source_file TEXT, supersedes INTEGER, updated_at TEXT, confidence     REAL    DEFAULT 0.5, verify_count   INTEGER DEFAULT 0, verify_streak  INTEGER DEFAULT 0, promoted_to    INTEGER, embedding BLOB, last_recalled_at TEXT, suspect_of INTEGER REFERENCES insights(id), suspect_reason TEXT, suspect_score REAL, suspect_detected_at TEXT, superseded_by INTEGER, superseded_at TEXT, supersede_reason TEXT, role       TEXT, epic_tag   TEXT, session_id TEXT, volatility_class TEXT, grounded_at      TEXT, grounded_against TEXT, grounding_due    INTEGER DEFAULT 0, falsifier_id     INTEGER, grounding_mode TEXT, embedding_model_version TEXT);

CREATE TABLE insight_claims (
    insight_id INTEGER NOT NULL,
    claim_id   INTEGER NOT NULL,
    role       TEXT    NOT NULL DEFAULT 'supporting',
    weight     REAL    NOT NULL DEFAULT 1.0,
    created_at TEXT    NOT NULL,
    PRIMARY KEY (insight_id, claim_id)
);

CREATE TABLE principles (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    project         TEXT,
    content         TEXT    NOT NULL,                 -- the distilled principle
    source_insights TEXT,                             -- comma-separated insight IDs that fed this
    confidence      REAL    DEFAULT 0.9,
    tags            TEXT,
    created_at      TEXT    DEFAULT (datetime('now')),
    updated_at      TEXT    DEFAULT (datetime('now'))
, embedding BLOB, suspect_of INTEGER REFERENCES principles(id), suspect_reason TEXT, suspect_score REAL, suspect_detected_at TEXT, superseded_by INTEGER, superseded_at TEXT, supersede_reason TEXT, role       TEXT, epic_tag   TEXT, session_id TEXT, volatility_class TEXT, grounded_at      TEXT, grounded_against TEXT, grounding_due    INTEGER DEFAULT 0, falsifier_id     INTEGER, grounding_mode TEXT, embedding_model_version TEXT, status TEXT NOT NULL DEFAULT 'active', origin_device_id TEXT, origin_hostname TEXT, synced_at TEXT, sync_remote_id INTEGER, sync_content_hash TEXT, sync_conflict_with INTEGER, verified_locally_at TEXT);

CREATE TABLE principle_claims (
    principle_id INTEGER NOT NULL,
    claim_id     INTEGER NOT NULL,
    role         TEXT    NOT NULL DEFAULT 'supporting',
    weight       REAL    NOT NULL DEFAULT 1.0,
    created_at   TEXT    NOT NULL,
    PRIMARY KEY (principle_id, claim_id)
);

CREATE TABLE session_meta (
    session_uuid TEXT PRIMARY KEY,   -- canonical claude session UUID (no JSON wrapping)
    project      TEXT NOT NULL,      -- 'infra', 'leyoda', etc. — from CWD or x-claude-project
    cwd          TEXT,               -- absolute path where the session started (informational)
    started_at   TEXT NOT NULL,      -- ISO 8601 UTC of first observation
    last_seen_at TEXT NOT NULL,      -- ISO 8601 UTC of most recent observation
    source       TEXT NOT NULL DEFAULT 'unknown'  -- 'hook' | 'router' | 'manual'
);

CREATE TABLE grounding_history (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    claim_kind     TEXT    NOT NULL,
    claim_id       INTEGER NOT NULL,
    ts             TEXT    NOT NULL,
    job_type       TEXT    NOT NULL,
    verdict        TEXT,
    reasoning      TEXT,
    evidence       TEXT,
    recipe_version INTEGER
, lane TEXT);

CREATE TABLE claim_embeddings (
    claim_id   INTEGER PRIMARY KEY,
    embedding  BLOB,
    created_at TEXT
, embedding_model_version TEXT);

CREATE TABLE claim_entities (
    claim_id            INTEGER NOT NULL,
    entity              TEXT    NOT NULL,
    entity_type         TEXT    NOT NULL,
    canonical_entity_id INTEGER,
    PRIMARY KEY (claim_id, entity, entity_type)
);

CREATE TABLE claim_relations (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    claim_a_kind TEXT NOT NULL CHECK(claim_a_kind IN ('insight','principle')),
    claim_a_id   INTEGER NOT NULL,
    relation_type TEXT NOT NULL
        CHECK(relation_type IN ('SUPPORTS','CONTRADICTS','REFINES','REPLACES','DEPENDS_ON')),
    claim_b_kind TEXT NOT NULL CHECK(claim_b_kind IN ('insight','principle')),
    claim_b_id   INTEGER NOT NULL,
    confidence   REAL DEFAULT 1.0,
    created_at   TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(claim_a_kind, claim_a_id, relation_type, claim_b_kind, claim_b_id)
);

CREATE TABLE claim_contradictions (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    claim_a_id   INTEGER NOT NULL,
    claim_b_id   INTEGER NOT NULL,
    reason       TEXT,
    score        REAL,
    status       TEXT NOT NULL DEFAULT 'open',
    detected_at  TEXT NOT NULL,
    resolved_at  TEXT,
    UNIQUE(claim_a_id, claim_b_id)
);

CREATE TABLE entity_canonical (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_type      TEXT NOT NULL,
    raw_value        TEXT NOT NULL,
    canonical        TEXT NOT NULL,
    aliases          TEXT DEFAULT '[]',      -- JSON array
    volatility_class TEXT DEFAULT 'medium',
    extracted_at     TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(entity_type, raw_value)
);

CREATE TABLE entity_links (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    insight_id      INTEGER REFERENCES insights(id),
    principle_id    INTEGER REFERENCES principles(id),
    entity          TEXT NOT NULL,
    entity_type     TEXT NOT NULL,
    raw_match       TEXT,
    extracted_at    TEXT DEFAULT (datetime('now')), canonical_entity_id INTEGER
    REFERENCES entity_canonical(id),
    CHECK ((insight_id IS NOT NULL) OR (principle_id IS NOT NULL)),
    UNIQUE(insight_id, principle_id, entity, entity_type)
);

CREATE TABLE entity_relations (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_a_id INTEGER NOT NULL REFERENCES entity_canonical(id) ON DELETE CASCADE,
    relation_type TEXT NOT NULL
        CHECK(relation_type IN ('USES_PORT','RESOLVES_TO','HOSTS','DEPENDS_ON','DEPLOYED_TO')),
    entity_b_id INTEGER NOT NULL REFERENCES entity_canonical(id) ON DELETE CASCADE,
    metadata    TEXT DEFAULT '{}',           -- JSON: source insight ids, confidence, etc.
    grounded_at TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    UNIQUE(entity_a_id, relation_type, entity_b_id)
);
