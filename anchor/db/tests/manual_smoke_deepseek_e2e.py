#!/usr/bin/env python3
# coding: utf-8
"""LIVE DeepSeek agentic-loop smoke (MANUAL, not a CI gate).

Runs the REAL grounding loop through OpenRouter/DeepSeek once, end to end, in a
temp repo with a resolved cwd:

  seed insight -> decompose (DeepSeek) -> classify -> author spec (DeepSeek)
              -> verify in repo cwd (DeepSeek judges P4 / local runs P1/P2)

Proves the agent actually authors + judges (stochastic, tolerant asserts). Costs
a few cents of DeepSeek. Requires the OpenRouter token + provider=openai in
stack.toml (Stage B wiring). NOT named test_* so the deterministic CI suites
never trigger a paid call.

Run:  python db/tests/manual_smoke_deepseek_e2e.py
"""
from __future__ import annotations

import shutil
import sqlite3
import sys
import tempfile
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[2]
DB_DIR = REPO_ROOT / "db"
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import claim_layer as cl  # noqa: E402
import claim_verify  # noqa: E402
import grounding_config  # noqa: E402
import llm_client  # noqa: E402

_SNAPSHOT = Path(__file__).resolve().parent / "_schema_snapshot.sql"


def build_db():
    con = sqlite3.connect(":memory:")
    con.row_factory = sqlite3.Row
    con.executescript(_SNAPSHOT.read_text(encoding="utf-8"))
    return con


def gins(con, table, values):
    cols = con.execute(f"PRAGMA table_info({table})").fetchall()
    row = dict(values)
    for c in cols:
        name, typ, notnull, dflt, pk = c[1], c[2], c[3], c[4], c[5]
        if name in row or pk:
            continue
        if notnull and dflt is None:
            row[name] = 0 if (typ or "").upper() in ("INTEGER", "REAL") else ""
    keys = list(row)
    con.execute(f"INSERT INTO {table} ({','.join(keys)}) VALUES ({','.join('?' for _ in keys)})",
                [row[k] for k in keys])


def main() -> int:
    cfg = grounding_config.get_config()
    print(f"provider={cfg.provider} model={cfg.model} base_url={cfg.base_url}")
    llm = llm_client._get_openai_client(cfg)
    if llm is None:
        print("FATAL: no LLM client (check provider=openai + .openrouter-token). Skipping.")
        return 2

    # temp repo carrying a real config file the falsifier can inspect
    tmp = tempfile.mkdtemp(prefix="crag_smoke_")
    shutil.copy(str(DB_DIR / "stack.toml"), str(Path(tmp) / "stack.toml"))

    con = build_db()
    gins(con, "session_meta", {"session_uuid": "smoke", "project": "smokeproj",
                               "cwd": tmp, "started_at": "2026-07-20T00:00:00Z",
                               "last_seen_at": "2026-07-20T00:00:00Z"})
    con.commit()

    cases = [
        ("TRUE ", "The stack.toml grounding config sets the LLM provider to openai."),
        ("FALSE", "The stack.toml grounding config sets the LLM provider to anthropic-oauth."),
    ]
    for iid, (label, content) in enumerate(cases, start=1):
        gins(con, "insights", {"id": iid, "content": content, "project": "smokeproj",
                               "created_at": "2026-07-20T00:00:00Z"})
        con.commit()
        res = cl.process_insight_claims(con, iid, content, llm=llm)
        print(f"\n[{label}] insight#{iid}: {content}")
        print(f"   claims: {res.get('claim_ids')}")
        for cid in res.get("claim_ids", []):
            row = con.execute("SELECT predicate_class, predicate_spec, text FROM claims WHERE id=?", (cid,)).fetchone()
            print(f"   claim {cid}: class={row['predicate_class']}")
            print(f"      text: {row['text']}")
            print(f"      spec: {row['predicate_spec']}")
            v = claim_verify.verify_claim(con, cid, llm=llm)
            print(f"      VERDICT: {v.get('verdict') if v else None}  ({(v or {}).get('reasoning','')[:120]})")

    print("\nSmoke complete — inspect verdicts above (TRUE should pass, FALSE should fail).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
