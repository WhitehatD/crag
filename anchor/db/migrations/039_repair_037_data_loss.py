#!/usr/bin/env python3
# coding: utf-8
"""039 — repair migration 037's data loss + remap the principle-id space.

NOT part of the `engine-cli.py migrate` auto-chain (cmd_migrate globs
`*.sql` only, deliberately -- this needs the pre-037 backup file, an
incident-specific external input no fresh install has or needs, since a
fresh install never carries 037's bug in the first place). Run by hand,
once, against the live DB: `python 039_repair_037_data_loss.py <db_path>`.
ALWAYS test against a COPY first (see the project's own migration
discipline: "never migration-then-fix-consumers again" applies equally to
"never repair-live-before-testing-on-a-copy").

INCIDENT (2026-08-03/04): migration 037 collapsed `principles` into
rule-marked insights. Its case-1 UPDATE (single-source principles) set
is_rule/confidence/sync-columns but never set `content` -- so wherever a
principle's curated text had DIVERGED from its source insight's own text
(20 of 153 case-1 rows), that divergent text was silently dropped the
moment `principles` was dropped, violating 037's own stated invariant
("so no principle's content is silently lost"). Separately, two principles
(#26 stale, #70 corrected) shared source_insights='134'; the UPDATE's
correlated subquery picked one arbitrarily and the stale one won. Found by
an independent verification pass (not by the session that wrote 037) via
exhaustive content comparison against a pre-037 backup
(`engine-2026-08-03T18-07-02Z.db.gz`, schema_v=36, all 167 principles
intact) -- preserved outside normal backup rotation at
`crag/ops/backups/_preserved-pre037/` before this script ran.

Operator-approved remediation (2026-08-04):
  1. Restore the 19 generically-lost principles as NEW rule-insights.
  2. Overwrite insight #134's content with principle #70's corrected text
     (the higher-confidence winner) -- #26 (stale, cites the decommissioned
     89.167.11.147 ntfy endpoint, already superseded in spirit by insight
     #2360) is deliberately NOT restored anywhere.
  3. Remap grounding_queue/falsifiers/grounding_history/resolution_proposals
     (claim_kind='principle') from the dropped old principle-id space into
     the unified insight-id space -- these tables still carried pre-037
     `principle.id` values, now colliding with an UNRELATED live insight of
     the same number every time anything read them post-collapse (the same
     bug class as migration 038's recall_events fix, one level deeper).

Companion code fix (same incident, committed separately in the same
change): `engine_daemon.py`'s `_ground_tbl()` still mapped
`"principle" -> "principles"` after 037 dropped that table --
`/ground/check`, `/ground/clear`, `/ground/record`, `/arena_batch`, and 5
more endpoints 500'd on any principle-kind claim. Fixed to mirror
`grounding_resolve.py`'s already-corrected `_tbl()`: both kinds resolve to
`insights`, unconditionally. That fix and this data remap are interlocking
-- fixing the table name WITHOUT this remap first would have converted a
crash into SILENT CORRUPTION (a pending resolution_proposal targeting old
principle-id 37 would have overwritten unrelated live insight #37's
content on approval).
"""
# Fixes, in order:
#  1. Restore the 20 case-1 principles whose content was silently dropped
#     (037's case-1 UPDATE never set `content`) as NEW rule-insights, each
#     linked via rule_source_insights back to the insight 037 wrongly left
#     holding the insight's own (different) text.
#  2. Fix the id=134 collision: two principles (26 stale, 70 corrected)
#     both had source_insights='134'; 037's correlated subquery picked one
#     arbitrarily (the stale one won). Overwrite insight 134's content with
#     principle #70's corrected text (approved by operator).
#  3. Build the authoritative old_principle_id -> live_insight_id map for
#     ALL 167 old principles (case-1 unrestored: source insight id; case-1
#     restored: the new insight id from step 1; the 134 collision: both 26
#     and 70 map to 134; case-2: matched by exact content to the insight
#     037's own INSERT created).
#  4. Remap every row in grounding_queue, falsifiers, grounding_history,
#     resolution_proposals that has claim_kind='principle' from old
#     principle-id space to the unified insight-id space, addressed by each
#     table's OWN primary key (never by claim_id value-matching, so there is
#     no risk of double-firing across numeric overlap between the two id
#     spaces).
#
# Read-only against the pre-037 backup; read-write against argv[1] (a COPY
# when testing, the live DB only after this script is verified clean).
import sqlite3
import sys

if len(sys.argv) != 3:
    print(f"usage: {sys.argv[0]} <target_db_path> <pre_037_backup_db_path>")
    print("  pre_037_backup_db_path: a decompressed copy of the schema_v=36 "
          "backup taken before migration 037 (e.g. "
          "crag/ops/backups/_preserved-pre037/engine-pre037-schema36.db.gz, "
          "gunzip'd -- kept out of the public repo, private-ops-only, per "
          "the same no-user-specific-paths-in-shipped-code discipline as "
          "principle #77). ALWAYS run against a COPY of the target first.")
    sys.exit(2)

TARGET = sys.argv[1]
BACKUP = sys.argv[2]

pre = sqlite3.connect(f"file:{BACKUP}?mode=ro", uri=True)
pre.row_factory = sqlite3.Row
live = sqlite3.connect(TARGET)
live.row_factory = sqlite3.Row

# ---------------------------------------------------------------------------
# Idempotency guard: refuse to run twice. Any of the 19 restored contents
# already present as an is_rule=1 row means this script already applied.
# ---------------------------------------------------------------------------
_sentinel_content = pre.execute(
    "SELECT content FROM principles WHERE id=9"
).fetchone()["content"]
_already = live.execute(
    "SELECT 1 FROM insights WHERE is_rule=1 AND content=?", (_sentinel_content,)
).fetchone()
if _already:
    print("Already applied (principle #9's restored content already present "
          "as a rule-insight). Refusing to run twice. Exiting cleanly.")
    sys.exit(0)

# ---------------------------------------------------------------------------
# Step 0: classify every old principle exactly as 037 did.
# ---------------------------------------------------------------------------
all_principles = pre.execute("SELECT * FROM principles").fetchall()
print(f"pre-037 principles: {len(all_principles)}")

case1 = {}   # old_principle_id -> insight_id (case-1 target)
case2 = []   # principle Row objects (case-2: multi-source / dead source / no source)
for p in all_principles:
    si = (p["source_insights"] or "").strip()
    if si and "," not in si and si.isdigit():
        exists = pre.execute("SELECT 1 FROM insights WHERE id=?", (int(si),)).fetchone()
        if exists:
            case1[p["id"]] = int(si)
            continue
    case2.append(p)

print(f"case1: {len(case1)}  case2: {len(case2)}")
assert len(case1) + len(case2) == 167, "classification must reconcile to 167"

# ---------------------------------------------------------------------------
# Step 1: find which case-1 principles lost their content (037's UPDATE never
# set `content`, so the target insight still carries ITS OWN original text).
# ---------------------------------------------------------------------------
by_id = {p["id"]: p for p in all_principles}
lost = []          # (principle_id, target_insight_id) pairs needing restoration
collision_groups = {}  # insight_id -> [principle_id, ...] when >1 principle shares a target
from collections import defaultdict
targets = defaultdict(list)
for pid, iid in case1.items():
    targets[iid].append(pid)

for iid, pids in targets.items():
    if len(pids) > 1:
        collision_groups[iid] = pids

print(f"\ncollision groups: {collision_groups}")
assert collision_groups == {134: [26, 70]} or collision_groups == {134: [70, 26]}, \
    f"expected exactly the known 134<-{{26,70}} collision, got {collision_groups}"

live_insight_content = {r["id"]: r["content"] for r in live.execute("SELECT id, content FROM insights")}

for pid, iid in case1.items():
    if iid in collision_groups:
        continue  # handled separately below
    principle_content = by_id[pid]["content"]
    current_content = live_insight_content.get(iid)
    if current_content != principle_content:
        lost.append((pid, iid))

print(f"\nlost-content case-1 principles (excluding the collision pair): {len(lost)}")
print(sorted(pid for pid, _ in lost))
# The verifier's "20 lost" count used a content-exists-anywhere check across
# the WHOLE live corpus, which also counts principle #70 (its text lost the
# collision, same as #9/#11/etc) -- but #70 is handled separately below (its
# content is restored ONTO insight 134, not as a new standalone row), so this
# generic list is correctly 19, not 20: 19 (this list) + 1 (#70, via the
# collision fix) = 20, matching the verifier's total exactly. #26 (the other
# collision party) is NOT in either count -- its content independently
# matches insight 134's own original pre-migration text (the verbatim-copy
# case), so it was never actually lost.
assert len(lost) == 19, f"expected 19 lost principles (excl. the #70/#134 collision case), got {len(lost)}"
assert 70 not in dict(lost) and 26 not in dict(lost), "collision pair must not appear in the generic lost list"

# ---------------------------------------------------------------------------
# Step 2: restore the 20 as NEW rule-insights.
# ---------------------------------------------------------------------------
now_marker = "2026-08-04T00:00:00+00:00"  # remediation timestamp, distinct from any original
restored_map = {}  # old principle_id -> new insight id
for pid, wrong_target_iid in lost:
    p = by_id[pid]
    cur = live.execute(
        """INSERT INTO insights
               (project, type, content, tags, status, confidence, is_rule,
                rule_source_insights, created_at, updated_at)
           VALUES (?, 'decision', ?, ?, 'active', ?, 1, ?, ?, ?)""",
        (p["project"], p["content"], p["tags"], p["confidence"],
         str(wrong_target_iid), p["created_at"] or now_marker, now_marker),
    )
    restored_map[pid] = cur.lastrowid
    print(f"  restored principle #{pid} (lost, target was insight {wrong_target_iid}) "
          f"-> new insight #{cur.lastrowid}")

assert len(restored_map) == 19

# ---------------------------------------------------------------------------
# Step 3: fix the 134 collision — principle #70 (corrected, conf=1.0) wins;
# overwrite insight 134's content with its text.
# ---------------------------------------------------------------------------
p70 = by_id[70]
p26 = by_id[26]
assert case1[70] == 134 and case1[26] == 134
before = live.execute("SELECT content FROM insights WHERE id=134").fetchone()["content"]
# p70 (conf=1.0, corrected post-migration ntfy text) is the operator-approved
# winner over p26 (conf=0.9, cited the decommissioned 89.167.11.147 endpoint)
# -- see 037's own case-1 intent (line 102: confidence carries from the
# principle), which the arbitrary-pick bug defeated for this one row.
live.execute("UPDATE insights SET content=?, confidence=?, updated_at=? WHERE id=134",
             (p70["content"], p70["confidence"], now_marker))
after = live.execute("SELECT content, confidence FROM insights WHERE id=134").fetchone()
print(f"\ninsight 134: before={before[:60]!r}")
print(f"insight 134: after={dict(after)}")
assert after["content"] == p70["content"]

# ---------------------------------------------------------------------------
# Step 4: build the FULL old_principle_id -> live_insight_id map (167 entries).
# ---------------------------------------------------------------------------
final_map = {}
for pid, iid in case1.items():
    if iid in collision_groups:
        final_map[pid] = 134  # both 26 and 70 now correctly point at 134
    elif pid in restored_map:
        final_map[pid] = restored_map[pid]
    else:
        final_map[pid] = iid

# case-2: match by exact content string against 037's own inserted rows
# (rule_source_insights carries p.source_insights verbatim, is_rule=1).
# 037's INSERT...SELECT carried `created_at` over verbatim, so pre-existing
# content-identical principle DUPLICATES (found live: #116/#117, a 2026-05-19
# double-save 5 seconds apart, unrelated to 037) disambiguate cleanly by
# created_at -- content alone is not always a unique key.
case2_candidates = live.execute(
    "SELECT id, content, created_at FROM insights WHERE is_rule=1"
).fetchall()
content_to_rows = {}
for r in case2_candidates:
    content_to_rows.setdefault(r["content"], []).append(r)

unmatched = []
for p in case2:
    matches = content_to_rows.get(p["content"], [])
    if len(matches) == 1:
        final_map[p["id"]] = matches[0]["id"]
    elif len(matches) > 1:
        by_created = [m for m in matches if m["created_at"] == p["created_at"]]
        if len(by_created) == 1:
            final_map[p["id"]] = by_created[0]["id"]
        else:
            unmatched.append((p["id"], len(matches), len(by_created)))
    else:
        unmatched.append((p["id"], 0, 0))

print(f"\ncase-2 unmatched: {unmatched}")
assert not unmatched, f"case-2 matching must be unambiguous, got {unmatched}"
assert len(final_map) == 167, f"final map must cover all 167 old ids, got {len(final_map)}"
print(f"final_map covers all {len(final_map)} old principle ids")

# ---------------------------------------------------------------------------
# Step 5: remap grounding_queue, falsifiers, grounding_history,
# resolution_proposals — addressed by each table's OWN primary key, never by
# claim_id value-matching (no risk of double-firing across id-space overlap).
#
# TWO-PHASE remap, required by `falsifiers`' UNIQUE(claim_kind, claim_id):
# old principle-id space (small ints, e.g. 37, 61) and the live insight-id
# space (also small-ish ints, e.g. insight #61) overlap numerically, so a
# naive sequential per-row UPDATE can transiently collide -- e.g. old
# principle #37's target is insight #61, but old principle #61 ALSO has its
# own still-unprocessed falsifiers row at claim_id=61; updating #37 first
# would momentarily create two (principle, 61) rows and fail the unique
# index, even though the FINAL state (after all rows land) has no duplicates.
# Phase 1 moves every row to a negative sentinel keyed by the table's own PK
# (guaranteed disjoint from any real positive id); phase 2 sets the true
# target. This is safe regardless of processing order or id-space overlap.
# ---------------------------------------------------------------------------
unmappable = []
for tbl in ("grounding_queue", "falsifiers", "grounding_history", "resolution_proposals"):
    rows = live.execute(f"SELECT id, claim_id FROM {tbl} WHERE claim_kind='principle'").fetchall()
    plan = []
    for r in rows:
        old_id = r["claim_id"]
        new_id = final_map.get(old_id)
        if new_id is None:
            unmappable.append((tbl, r["id"], old_id))
            continue
        plan.append((r["id"], new_id))
    for pk, _ in plan:
        live.execute(f"UPDATE {tbl} SET claim_id=? WHERE id=?", (-pk - 1, pk))
    for pk, new_id in plan:
        live.execute(f"UPDATE {tbl} SET claim_id=? WHERE id=?", (new_id, pk))
    print(f"{tbl}: {len(plan)}/{len(rows)} rows remapped")

if unmappable:
    print(f"\nUNMAPPABLE rows (old claim_id not in final_map): {unmappable}")
else:
    print("\nall rows in all 4 tables remapped cleanly")

live.commit()
print("\nCOMMITTED.")
