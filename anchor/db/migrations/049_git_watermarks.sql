-- 049 - git_watermarks: per-lane watermark for the git change feed
-- (docs/THE-LOOP.md §5's git trigger, §13 build order item 4).
--
-- WHY: "Nothing runs between sessions: no watcher, no timer, no background
-- process. Two mechanical triggers decide relevance -- git names what moved
-- since crag last looked, and the agent touches something." The FIRST
-- trigger needs somewhere to remember "since when" -- a watermark. Rule 2
-- (nothing is in charge) means the watermark may only ever advance as a
-- SIDE EFFECT of an actual delivery call (session start), never on a timer:
-- there is no writer of this table anywhere except db/change_feed.py's
-- set_watermark(), called from the ONE reconciliation path
-- (apps/daemon/session_lifecycle.py's build_session_start), itself invoked
-- ONLY when a session actually starts.
--
-- KEYED BY LANE, NOT BY PROJECT: db/lane_identity.py already establishes
-- "one machine is not one lane" -- two worktrees or two clones of the same
-- project are different vantages that can honestly disagree, including
-- about which commit each one last looked at (they can be checked out at
-- different revisions entirely). A git watermark is inherently a fact about
-- ONE checkout, so it is keyed by `lane_id` -- the SAME opaque,
-- never-inferred token lane_identity.lane_binding() mints for that
-- checkout's `.crag/lane` file -- never by project slug or by path (a
-- renamed/moved checkout must keep its own watermark, exactly as it keeps
-- its own lane identity).
--
--   lane_id      : lane_identity.lane_binding(repo_root)'s opaque token.
--                   Primary key -- one watermark row per checkout, ever.
--   repo_path    : the resolved root this watermark was last recorded
--                   against, purely for operator/debugging legibility
--                   (`crag`-side tooling reading this table by hand). NEVER
--                   used for lookup -- lane_id is the identity; a renamed
--                   directory changes this column's value on its next write
--                   without changing which row it is.
--   commit_sha   : HEAD at the moment this checkout's changed-files feed was
--                   last computed. The next reconciliation diffs FROM here.
--   updated_at   : when that reconciliation happened. TEXT, canonical Python
--                   _utcnow_iso() output ONLY -- see the SQLite-DEFAULT
--                   corruption class documented on migrations 043/044 and
--                   the project's own memory (#4667): NO SQL-side DEFAULT
--                   on this column, ever, and no datetime('now') either.
--
-- Idempotency: CREATE TABLE IF NOT EXISTS; cmd_migrate skips this file once
-- schema_version already has 49.

CREATE TABLE IF NOT EXISTS git_watermarks (
    lane_id      TEXT    PRIMARY KEY,
    repo_path    TEXT,
    commit_sha   TEXT    NOT NULL,
    updated_at   TEXT    NOT NULL
);

INSERT OR IGNORE INTO schema_version (version) VALUES (49);
