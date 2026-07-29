#!/usr/bin/env python3
# coding: utf-8
"""Classification SOUNDNESS regression suite (grounding-soundness repair).

Standalone (no pytest — mirrors test_claim_classification_quality.py). Locks the
two misclassification classes found in the live corpus survey (2026-07-20),
where non-groundable claims were handed executable/LLM falsifiers that could
only produce spurious verdicts:

  B1  HOST-RUNTIME / EPHEMERAL FACT -> P1  (was: shell falsifier)
      "The running :8786 process is a stale duplicate from an earlier manual
      start" is true at one instant on one machine. A PID/uptime probe next
      reboot fabricates a verdict. FIX: _EPHEMERAL_MARKERS -> terminal P5.
      Config facts ("runs on port 8788") are deliberately NOT ephemeral.

  B2  NORMATIVE PROCESS RULE -> P4  (was: an LLM "question" that can only confirm)
      "Cross-project work requires consulting the target project's memory" is a
      recommendation, not a falsifiable fact. FIX: _NORMATIVE_PRACTICE_MARKERS
      ("requires/must <practice-verb>") -> terminal P5. A factual
      "requires <noun>" ("endpoint requires BasicAuth") is NOT captured.

Design invariant: when classification is unsure, prefer P5 (terminal, no
falsifier) over a fabricated probe. P5 costs "not grounded" (safe); a wrong
P1/P4 corrupts the trust graph.

Exit codes: 0 = all pass, 1 = any failure.

Run:  python db/tests/test_classification_soundness.py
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

import claim_layer as cl  # noqa: E402
from claim_layer import ClaimDraft  # noqa: E402

FAILURES: list[str] = []
PASSES: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(name)
        print(f"  [X] {name}  {detail}")


def draft(text, entities=None, role="core"):
    return ClaimDraft(text=text, role=role, entities=entities or [])


def ent(entity, etype):
    return {"entity": entity, "entity_type": etype}


# --- B1: ephemeral host-runtime facts must be P5 (terminal) --------------------
print("\n[B1] ephemeral/host-runtime -> P5")
EPHEMERAL = [
    "The running :8786 process is a stale duplicate from an earlier manual start, not the launcher's own process",
    "PID 33484 has an uptime of roughly 9.8 hours",
    "The daemon was manually started outside the launcher and is currently running",
]
for txt in EPHEMERAL:
    cls = cl.classify_claim(draft(txt, entities=[ent("8786", "port")]))
    check(f"B1 ephemeral->P5 :: {txt[:48]}", cls == cl.P5_AXIOMATIC,
          f"got {cls} (should be P5 — not durably groundable)")

# --- B2: normative process rules must be P5 (terminal) ------------------------
print("\n[B2] normative process rule -> P5")
NORMATIVE = [
    "Cross-project work requires consulting the target project's memory, not only the session project's memory",
    "The agent must verify the pwd output before running the generator",
    "Grounding a claim needs to check the falsifier against local ground truth",
]
for txt in NORMATIVE:
    cls = cl.classify_claim(draft(txt))
    check(f"B2 normative->P5 :: {txt[:48]}", cls == cl.P5_AXIOMATIC,
          f"got {cls} (should be P5 — a recommendation is not falsifiable)")

# --- NEGATIVE: groundable facts must NOT be swept into P5 ----------------------
print("\n[NEG] config/factual claims stay groundable (not P5)")

# config fact: port binding is durable + checkable against a config file
cls_cfg = cl.classify_claim(
    draft("The model-router service runs on port 8788", entities=[ent("8788", "port")]))
check("NEG config-port stays groundable", cls_cfg != cl.P5_AXIOMATIC,
      f"got {cls_cfg} (config fact should stay groundable, not P5)")

# factual 'requires <noun>' must NOT trip the normative (requires + verb) marker
cls_auth = cl.classify_claim(
    draft("The /verify endpoint requires User:API-Tokens:Read scope",
          entities=[ent("/verify", "path")]))
check("NEG factual-requires-noun not P5", cls_auth != cl.P5_AXIOMATIC,
      f"got {cls_auth} (factual 'requires <noun>' should not be P5)")


print()
print(f"PASS {len(PASSES)}  FAIL {len(FAILURES)}")
if FAILURES:
    print("FAILURES:", FAILURES)
    sys.exit(1)
sys.exit(0)
