# coding: utf-8
"""The crag connection — the ONE provider link for the whole product.

crag ships with NO default provider. The trust layer (grounding / verification)
is inert until the user links a provider with `crag connect`. Memory
(capture/recall) works without it; grounding does not. This module is the single
source of that link, consumed by BOTH:

  * Anchor grounding — originates verdict/author LLM calls (this engine), and
  * crag Gate — routes/injects the agent's own traffic.

Storage: a device-local, user-level JSON at ~/.crag/connection.json (override
with $CRAG_ANCHOR_CONNECTION). User-level (not per-repo) so one link covers every
project on the machine. Never committed — it is a credential pointer.

Schema (all keys optional except provider):
  {
    "provider":        "anthropic-oauth" | "anthropic-api" | "openai" | "ollama-local",
    "base_url":        "https://openrouter.ai/api/v1",     # provider endpoint
    "auth_source":     "oauth-credentials" | "env:OPENROUTER_API_KEY" | ...,
    "escalation_model":"deepseek/deepseek-v4-pro",
    "send_temperature": true,
    "models":          { "decompose": "...", "classify": "...", "author": "...",
                         "verdict": "...", "adjudicate": "...", "extract": "..." },
    "agent_model":     "deepseek/deepseek-v3.2"            # what Gate routes the harness to
  }

The connection provides the PROVIDER identity + model selection. Non-provider
grounding tuning (pacing, budgets, token caps, feature flags) stays in stack.toml.
A raw credential is NOT stored here — `auth_source` points at where it lives
(OS env, oauth-credentials file, or a gitignored token file `crag connect` wrote).
"""
from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Optional

_CONNECTION_FILE = Path(os.environ.get(
    "CRAG_ANCHOR_CONNECTION",
    str(Path.home() / ".crag" / "connection.json"),
))

# The provider/model keys a connection contributes to the grounding.llm section.
_LLM_KEYS = ("provider", "base_url", "auth_source", "escalation_model",
             "escalation_enabled", "send_temperature")


def connection_path() -> Path:
    return _CONNECTION_FILE


def load_connection() -> Optional[dict]:
    """Return the parsed connection dict, or None if unlinked/unreadable."""
    if not _CONNECTION_FILE.exists():
        return None
    try:
        with _CONNECTION_FILE.open("r", encoding="utf-8") as f:
            doc = json.load(f)
        if isinstance(doc, dict) and str(doc.get("provider", "")).strip():
            return doc
    except Exception:
        pass
    return None


def is_linked() -> bool:
    return load_connection() is not None


def llm_overlay() -> dict:
    """Connection contribution as a NESTED stack doc ({"grounding":{"llm":{...}},
    "models":{...}}) so it deep-merges over stack.toml's nested tables. Returns {}
    when unlinked — the BYOK signal that grounding stays inert until `crag connect`."""
    conn = load_connection()
    if not conn:
        return {}
    llm = {k: conn[k] for k in _LLM_KEYS if k in conn and conn[k] not in (None, "")}
    # The primary grounding model: a connection may set it directly, else fall
    # back to its 'author' role model, else leave unset.
    if conn.get("model"):
        llm["model"] = conn["model"]
    elif isinstance(conn.get("models"), dict) and conn["models"].get("author"):
        llm["model"] = conn["models"]["author"]
    out: dict = {}
    if llm:
        out["grounding"] = {"llm": llm}
    if isinstance(conn.get("models"), dict) and conn["models"]:
        out["models"] = dict(conn["models"])
    return out
