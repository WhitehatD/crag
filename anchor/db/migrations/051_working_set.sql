-- 051 - working_set: what the agent touched, as the harness reports it
-- (docs/THE-LOOP.md §3 "the working set", §13 build item 5).
--
-- The second of the two mechanical triggers. git names what moved since crag
-- last looked; this names what the agent has its hands on RIGHT NOW. Both are
-- exact — a path the harness reported, never a path crag inferred — and both
-- decide only relevance: which questions are worth asking again, never what
-- the answer is.
--
-- Written ONLY by the post-tool hook, one row per reported touch, and read at
-- delivery to derive the `uncovered` and `unwritten` occasions (§6). Nothing
-- here is a state; it is a log of observations, and the occasions are views
-- over it. Rows are scoped by session and never expire — a session that ended
-- leaves its touches behind exactly as it leaves its results behind.
--
--   session_id  : the harness's own session identifier, verbatim
--   project     : the slug the touched path resolved to on this device
--   path        : repo-relative, forward-slash, git's own form — the same
--                 spelling substrate fingerprints and the change feed use, so
--                 intersection is an exact match and never a guess
--   tool        : which tool reported it (Edit, Write, Read, NotebookEdit,
--                 or the harness's own name for the same act)
--   touched_at  : TEXT, canonical ISO-8601 UTC with a T separator — NEVER a
--                 SQL-side DEFAULT and never datetime('now'), whose
--                 space-separated form sorts before ISO-T and corrupts same-day
--                 ordering

CREATE TABLE IF NOT EXISTS working_set (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id  TEXT    NOT NULL,
    project     TEXT,
    path        TEXT    NOT NULL,
    tool        TEXT    NOT NULL,
    touched_at  TEXT    NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_working_set_session ON working_set (session_id, touched_at);
CREATE INDEX IF NOT EXISTS idx_working_set_path    ON working_set (project, path);
