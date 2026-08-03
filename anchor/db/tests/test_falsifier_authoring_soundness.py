#!/usr/bin/env python3
# coding: utf-8
"""Falsifier-authoring SOUNDNESS suite — G4 regression.

Standalone (no pytest). Locks the falsifier-derivation defects from the corpus
survey (2026-07-20), using the operator's two real bad specs as fixtures:

  C2  OS-BLIND P1 — the LLM authored a Linux falsifier for a claim grounded on a
      Windows host:  `ps aux | grep :8786 | xargs ... /proc/{}/cmdline`, expect
      "launcher". FIX: _host_profile() constrains the author prompt to portable
      repo-relative checks; _validate_p1_spec rejects process/OS-inspection cmds
      (ps, netstat, systemctl, /proc, /etc, ...).
  C4  NON-FALSIFIABLE P4 — "is consulting the target project's memory a required
      or recommended practice?" — a question no answer can falsify. FIX:
      _validate_p4_spec rejects normative/leading questions.
  C6  UNJUDGEABLE TEMPLATE P1 — the llm=None fallback emitted expect:"" and
      bypassed validation. FIX: templates carry a real `expect` sentinel and are
      routed through _validate_p1_spec (rejected if unsound).

Product-general: _host_profile() detects the running OS at author time, so the
same engine ships the right constraint to every user's machine.

Exit codes: 0 = all pass, 1 = any failure.
Run:  python db/tests/test_falsifier_authoring_soundness.py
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


def check(name, cond, detail=""):
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(name)
        print(f"  [X] {name}  {detail}")


# --- C2: OS-portability of P1 specs -------------------------------------------
print("\n[C2] P1 non-portable / host-state specs rejected")
NONPORTABLE = [
    # the operator's real bad spec (Linux on a Windows host):
    "ps aux | grep -E ':8786' | grep -v grep | awk '{print $2}' | xargs -I {} sh -c 'cat /proc/{}/cmdline'",
    "netstat -tlnp 2>/dev/null | grep -E ':(8788|8787)'",
    "systemctl is-active model-router",
    "cat /etc/os-release | grep VERSION",
    "lsof -i :8786",
]
for cmd in NONPORTABLE:
    spec = cl._validate_p1_spec({"cmd": cmd, "expect": "x"})
    check(f"C2 reject :: {cmd[:42]}", spec is None, f"expected reject, got {spec}")

print("\n[C2] portable repo-relative P1 specs accepted")
PORTABLE = [
    ("grep -n 'model-router' start-brain-daemon.ps1", "model-router"),
    ("git log --oneline -5 | grep -F 'abc123'", "abc123"),
    ("test -e 'db/stack.toml' && echo PRESENT || echo MISSING", "PRESENT"),
]
for cmd, exp in PORTABLE:
    spec = cl._validate_p1_spec({"cmd": cmd, "expect": exp})
    check(f"C2 accept :: {cmd[:42]}", spec is not None and spec.get("cmd") == cmd,
          f"expected accept, got {spec}")

# --- C4: P4 question falsifiability -------------------------------------------
print("\n[C4] non-falsifiable P4 question rejected")
bad_q = {
    "sources": ["cat AGENTS.md"],
    "question": "When performing cross-project work, is consulting the target project's memory a required or recommended practice?",
}
check("C4 reject normative question", cl._validate_p4_spec(bad_q) is None,
      f"expected reject, got {cl._validate_p4_spec(bad_q)}")

good_q = {
    "sources": ["cat db/stack.toml"],
    "question": "Does db/stack.toml set the grounding provider to openai?",
}
check("C4 accept falsifiable factual question", cl._validate_p4_spec(good_q) is not None,
      f"expected accept, got {cl._validate_p4_spec(good_q)}")

# --- C6: template-fallback P1 is validated + carries a real expect -------------
print("\n[C6] template-fallback P1 (llm=None) validated, no empty expect")


def draft(text, entities):
    return ClaimDraft(text=text, role="core", entities=entities)


# a good file entity -> template produces a validated spec with non-empty expect
d_good = draft("the file stack.toml defines the config",
               [{"entity": "stack.toml", "entity_type": "file"}])
spec_good = cl.author_predicate(d_good, cl.P1_MECHANICAL, llm=None)
check("C6 template yields validated spec", spec_good is not None, f"got {spec_good}")
check("C6 template expect is non-empty",
      bool(spec_good and str(spec_good.get("expect", "")).strip()),
      f"expect was empty: {spec_good}")

# a path entity that would need a system-path check is NOT emitted as garbage
d_sys = draft("something references /etc/hosts on the box",
              [{"entity": "/etc/hosts", "entity_type": "path"}])
spec_sys = cl.author_predicate(d_sys, cl.P1_MECHANICAL, llm=None)
check("C6 template rejects system-path falsifier", spec_sys is None,
      f"expected None (non-portable), got {spec_sys}")

# --- host profile is runtime-general ------------------------------------------
print("\n[HOST] profile is detected + constrains portability")
hp = cl._host_profile()
check("HOST mentions bash -lc portability", "bash -lc" in hp and "portable" in hp.lower(), hp[:80])
check("HOST forbids /proc & ps", "/proc" in hp and "ps" in hp, hp[:80])


print()
print(f"PASS {len(PASSES)}  FAIL {len(FAILURES)}")
if FAILURES:
    print("FAILURES:", FAILURES)
    sys.exit(1)
sys.exit(0)
