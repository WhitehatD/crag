#!/usr/bin/env python3
# coding: utf-8
r"""Entity-extraction QUALITY regression suite (grounding-soundness repair).

Standalone (no pytest — mirrors test_claim_classification_quality.py). Locks the
path-entity defects found by surveying the live corpus (2026-07-20): 395/733
(54%) of `path` entities were prose-slash garbage or truncated Windows paths,
each of which yields `test -e '<garbage>'` -> false FAIL and pollutes
recall_by_entity.

  A1  PROSE SLASHES -> FAKE PATHS — any "word/word" matched the greedy path
      regex: "Fable/Opus-class" -> path:/Opus-class, "90/30/1" -> path:/30/1,
      "markers/classes" -> path:/classes, "60rpm/100Ktpm" -> path:/100Ktpm.
      FIX: a non-drive path's leading separator must be boundary-clean (not
      glued to a preceding word/number) AND have >=2 segments.
  A2  WINDOWS PATH TRUNCATION — "brain/db/brain.db" (relative-in-prose) matched
      from the first slash as "/db/brain.db", inventing an absolute path that
      does not exist. FIX: word-glued slashes are rejected outright; real
      drive-absolute paths (D:\... , C:/...) are kept verbatim, never truncated.

Product-general: no machine/OS assumptions — drive letters cover Windows, and
boundary-clean absolutes cover POSIX. Same behavior ships to every user.

Exit codes: 0 = all pass, 1 = any failure.

Run:  python db/tests/test_entity_extract_quality.py
"""
from __future__ import annotations

import sys
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[2]
DB_DIR = REPO_ROOT / "db"
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import entity_extract as ee  # noqa: E402

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(name)
        print(f"  [X] {name}  {detail}")


def path_entities(text: str) -> list:
    return [e["entity"] for e in ee.extract_entities(text)
            if e["entity_type"] == "path"]


# --- A1: prose slashes must NOT become path entities ---------------------------
GARBAGE = [
    ("Fable/Opus-class", "The COORDINATOR (Fable/Opus-class model) must NOT read images"),
    ("90/30/1", "the useSpring animator is configured with parameters 90/30/1 driving progress"),
    ("markers/classes", "verify presence of markers/classes via rendered-HTML greps"),
    ("60rpm/100Ktpm", "the bucket throttles at 60rpm/100Ktpm on the proxy"),
    ("and/or", "the feature is required and/or recommended in this workflow"),
]
for label, text in GARBAGE:
    ents = path_entities(text)
    check(f"A1 no-fake-path :: {label}", ents == [], f"got path entities: {ents}")

# --- A2: relative-in-prose must NOT become a truncated absolute path -----------
truncated = path_entities("CRAG_ANCHOR_DB_PATH is set to brain/db/brain.db in the launcher")
check("A2 no-truncated-path :: brain/db/brain.db",
      all(not p.endswith("/db/brain.db") or p.startswith(("D:", "C:")) for p in truncated)
      and "/db/brain.db" not in truncated,
      f"got: {truncated}")

# --- Positive: REAL drive-absolute paths are kept verbatim ---------------------
win_bs = path_entities(r"the live corpus DB is at D:\playground\brain\db\brain.db today")
check("POS win-backslash kept whole",
      any(p.replace('\\', '/').endswith("playground/brain/db/brain.db") for p in win_bs),
      f"got: {win_bs}")

win_fs = path_entities("the daemon runs from D:/playground/crag/anchor on this box")
check("POS win-forwardslash kept whole",
      any(p.endswith("playground/crag/anchor") for p in win_fs),
      f"got: {win_fs}")

posix = path_entities("config lives in /usr/local/etc/crag.toml on the server")
check("POS posix-absolute >=2 segments kept",
      "/usr/local/etc/crag.toml" in posix,
      f"got: {posix}")

# --- Positive: real entities of OTHER types still extracted (no regression) -----
mixed = ee.extract_entities("the model-router service listens on port 8788")
types = {e["entity_type"] for e in mixed}
check("POS non-path extraction intact (service/port)",
      "port" in types or "service" in types,
      f"types: {types}")


print()
print(f"PASS {len(PASSES)}  FAIL {len(FAILURES)}")
if FAILURES:
    print("FAILURES:", FAILURES)
    sys.exit(1)
sys.exit(0)
