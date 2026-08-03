#!/usr/bin/env python3
# coding: utf-8
"""040 - remap the remaining old-principle-id references 039 missed.

NOT part of the `engine-cli.py migrate` auto-chain (same reason as 039: needs
the pre-037 backup, an incident-specific external input no fresh install has).
Run by hand, once: `python 040_remap_remaining_principle_refs.py <db_path> <pre_037_backup_path>`.
ALWAYS test against a COPY first.

INCIDENT continuation (2026-08-04): 039 fixed grounding_queue/falsifiers/
grounding_history/resolution_proposals -- the four tables the first
verification pass flagged. A SECOND, adversarial verification pass (asked to
sweep broadly, not just re-check the same four) found the identical bug class
in three more places:

  A. `entity_links.principle_id` -- 758 rows, 103 of which COLLIDE with a live
     `is_rule=1` insight of the same number (not just "orphaned FK, honest
     degradation" as 037's own comment assumed -- `recall_by_entity`'s query
     joins `... AND p.is_rule = 1`, so a colliding row resolves to a WRONG but
     REAL row, silently). Confirmed live: `rancher.io` returned an unrelated
     metrichost soft-delete note instead of the intended K8s storage-config
     principle. This is the entity-correlation path AGENTS.md instructs every
     session to call before touching a port/IP/service/file.
  B. `grounding_jobs` -- same claim_kind/claim_id shape as the four tables 039
     already fixed, simply omitted from that script's table list. 224
     principle-kind rows, 3 still `pending`. Currently dormant (grounding-v2
     workers are gated off via CRAG_ANCHOR_GROUNDING_V2_WORKERS), but would
     drain a WRONG row's content back into grounding_history the moment that
     flag is set, re-corrupting a table 039 just cleaned.
  C. `llm_cost_ledger` -- 25 principle-kind rows in old id space. Never joined
     back by claim_id (only aggregated by model/provider/stage/ts), so this is
     wrong PROVENANCE metadata, not a live wrong-answer path -- fixed anyway
     because the doctrine is "every number must trace to a real source," and
     the fix is free once the map already exists.

Also fixes (separately, in engine_daemon.py, same incident): the
`/admin/scan_contradictions` loop still iterated `[("insight","insights"),
("principle","principles")]` unconditionally -- confirmed it would 500 on its
second iteration (`no such table: principles`). Reduced to insights-only,
mirroring the identical fix already applied to db/contradiction.py's
detect_and_flag() during the 039 remediation.

This script REUSES 039's exact classification + final_map construction
(case-1/case-2 replay against the SAME pre-037 backup) rather than trusting
039's own restored rows' provenance markers, so it is independently correct
even if 039 is re-run or its internals change.
"""
import sqlite3
import sys
from collections import defaultdict

if len(sys.argv) != 3:
    print(f"usage: {sys.argv[0]} <target_db_path> <pre_037_backup_db_path>")
    sys.exit(2)

TARGET = sys.argv[1]
BACKUP = sys.argv[2]

pre = sqlite3.connect(f"file:{BACKUP}?mode=ro", uri=True)
pre.row_factory = sqlite3.Row
live = sqlite3.connect(TARGET)
live.row_factory = sqlite3.Row

# ---------------------------------------------------------------------------
# Idempotency guard.
# ---------------------------------------------------------------------------
_marker_content = pre.execute("SELECT content FROM principles WHERE id=9").fetchone()["content"]
_restored9 = live.execute(
    "SELECT id FROM insights WHERE is_rule=1 AND content=?", (_marker_content,)
).fetchone()
if not _restored9:
    print("ABORT: principle #9's restored content not found -- run 039 first.")
    sys.exit(1)
_already = live.execute(
    "SELECT 1 FROM entity_links WHERE principle_id=?", (_restored9["id"],)
).fetchone()
if _already:
    print("Already applied (an entity_links row already points at the restored "
          "insight for principle #9). Refusing to run twice. Exiting cleanly.")
    sys.exit(0)

# ---------------------------------------------------------------------------
# Rebuild final_map exactly as 039 did (same classification, same backup).
# ---------------------------------------------------------------------------
all_principles = pre.execute("SELECT * FROM principles").fetchall()
by_id = {p["id"]: p for p in all_principles}
case1 = {}
case2 = []
for p in all_principles:
    si = (p["source_insights"] or "").strip()
    if si and "," not in si and si.isdigit():
        exists = pre.execute("SELECT 1 FROM insights WHERE id=?", (int(si),)).fetchone()
        if exists:
            case1[p["id"]] = int(si)
            continue
    case2.append(p)

targets = defaultdict(list)
for pid, iid in case1.items():
    targets[iid].append(pid)
collision_groups = {iid: pids for iid, pids in targets.items() if len(pids) > 1}
assert collision_groups == {134: [26, 70]} or collision_groups == {134: [70, 26]}

# Post-039 live state: use it directly instead of re-simulating "lost" status,
# since 039 already committed the restored rows and the 134 fix.
final_map = {}
for pid, iid in case1.items():
    if iid in collision_groups:
        final_map[pid] = 134
        continue
    live_content = live.execute("SELECT content FROM insights WHERE id=?", (iid,)).fetchone()
    if live_content and live_content["content"] == by_id[pid]["content"]:
        final_map[pid] = iid
    else:
        # was lost, 039 restored it as a new row -- find by content
        restored = live.execute(
            "SELECT id FROM insights WHERE is_rule=1 AND content=?", (by_id[pid]["content"],)
        ).fetchone()
        assert restored, f"principle #{pid} not found live and not restored -- run 039 first"
        final_map[pid] = restored["id"]

content_to_rows = {}
for r in live.execute("SELECT id, content, created_at FROM insights WHERE is_rule=1"):
    content_to_rows.setdefault(r["content"], []).append(r)
for p in case2:
    matches = content_to_rows.get(p["content"], [])
    if len(matches) == 1:
        final_map[p["id"]] = matches[0]["id"]
    else:
        by_created = [m for m in matches if m["created_at"] == p["created_at"]]
        assert len(by_created) == 1, f"case-2 principle #{p['id']} ambiguous: {len(matches)} matches"
        final_map[p["id"]] = by_created[0]["id"]

assert len(final_map) == 167, f"final_map must cover all 167 old ids, got {len(final_map)}"
print(f"final_map rebuilt: covers all {len(final_map)} old principle ids")

# ---------------------------------------------------------------------------
# Fix A: entity_links.principle_id. UNIQUE(insight_id, principle_id, entity,
# entity_type) means two old ids that both map to the same new target, under
# the same (entity, entity_type), would collide post-remap. Detect and
# dedupe FIRST (keep the earliest by extracted_at, drop the rest) so the
# UPDATE below never violates the constraint.
# ---------------------------------------------------------------------------
rows = live.execute(
    "SELECT id, principle_id, entity, entity_type, extracted_at FROM entity_links "
    "WHERE principle_id IS NOT NULL"
).fetchall()
by_new_key = defaultdict(list)  # (new_target, entity, entity_type) -> [row, ...]
unmappable_a = []
for r in rows:
    new_id = final_map.get(r["principle_id"])
    if new_id is None:
        unmappable_a.append(r["id"])
        continue
    by_new_key[(new_id, r["entity"], r["entity_type"])].append(r)

to_delete = []
for key, group in by_new_key.items():
    if len(group) > 1:
        group_sorted = sorted(group, key=lambda r: (r["extracted_at"] or "", r["id"]))
        to_delete.extend(r["id"] for r in group_sorted[1:])  # keep the first, drop the rest

print(f"\nentity_links: {len(rows)} rows to remap, {len(unmappable_a)} unmappable, "
      f"{len(to_delete)} duplicate rows to delete post-remap-collision")
if unmappable_a:
    print(f"  UNMAPPABLE ids (left untouched): {unmappable_a}")

for did in to_delete:
    live.execute("DELETE FROM entity_links WHERE id=?", (did,))

# two-phase remap for the survivors (same overlap risk as 039's falsifiers fix)
plan_a = []
for r in rows:
    if r["id"] in to_delete:
        continue
    new_id = final_map.get(r["principle_id"])
    if new_id is None:
        continue
    plan_a.append((r["id"], new_id))
for pk, _ in plan_a:
    live.execute("UPDATE entity_links SET principle_id=? WHERE id=?", (-pk - 1, pk))
for pk, new_id in plan_a:
    live.execute("UPDATE entity_links SET principle_id=? WHERE id=?", (new_id, pk))
print(f"entity_links: {len(plan_a)} rows remapped")

# ---------------------------------------------------------------------------
# Fix B: grounding_jobs. Partial UNIQUE(claim_kind, claim_id, job_type) WHERE
# status='pending' -- only the 3 pending rows are at any collision risk.
# ---------------------------------------------------------------------------
rows_b = live.execute(
    "SELECT id, claim_id, job_type, status FROM grounding_jobs WHERE claim_kind='principle'"
).fetchall()
plan_b = []
unmappable_b = []
for r in rows_b:
    new_id = final_map.get(r["claim_id"])
    if new_id is None:
        unmappable_b.append(r["id"])
        continue
    plan_b.append((r["id"], new_id))

# collision check among the pending subset specifically (the only constrained rows)
pending_targets = [new_id for pk, new_id in plan_b
                   if live.execute("SELECT status FROM grounding_jobs WHERE id=?", (pk,)).fetchone()["status"] == "pending"]
assert len(pending_targets) == len(set(pending_targets)), \
    f"pending grounding_jobs would collide post-remap: {pending_targets}"

for pk, _ in plan_b:
    live.execute("UPDATE grounding_jobs SET claim_id=? WHERE id=?", (-pk - 1, pk))
for pk, new_id in plan_b:
    live.execute("UPDATE grounding_jobs SET claim_id=? WHERE id=?", (new_id, pk))
print(f"\ngrounding_jobs: {len(plan_b)}/{len(rows_b)} rows remapped "
      f"({len(unmappable_b)} unmappable)")

# ---------------------------------------------------------------------------
# Fix C: llm_cost_ledger. No unique constraint -- single-phase remap is safe.
# ---------------------------------------------------------------------------
rows_c = live.execute(
    "SELECT id, claim_id FROM llm_cost_ledger WHERE claim_kind='principle' AND claim_id IS NOT NULL"
).fetchall()
n_c = 0
unmappable_c = []
for r in rows_c:
    new_id = final_map.get(r["claim_id"])
    if new_id is None:
        unmappable_c.append(r["id"])
        continue
    live.execute("UPDATE llm_cost_ledger SET claim_id=? WHERE id=?", (new_id, r["id"]))
    n_c += 1
print(f"llm_cost_ledger: {n_c}/{len(rows_c)} rows remapped ({len(unmappable_c)} unmappable)")

live.commit()
print("\nCOMMITTED.")
