# coding: utf-8
"""Background-role LLM configuration — single source of truth.

MANDATE: nothing about the background LLM (provider, model, tokens,
temperature, timeouts) is hardcoded in Python. Every parameter lives in
`db/stack.toml` under `[llm]`, and every parameter can be overridden by an
environment variable at process start (env always wins). Deleting stack.toml
entirely must not break the daemon — every key falls back to the default baked
into `_DEFAULTS` below. `llm_client.py`'s role-client routing (used by
`db/capture/`, the only live consumer) reads this module for provider/model
selection.

House style: pure module, no I/O beyond reading stack.toml once. The config
is loaded lazily and cached (`get_config()`); call `reload_config()` to force
a re-read (tests only — the daemon does not hot-reload mid-process, a
restart is required to pick up a stack.toml edit, same as every other daemon
constant).
"""
from __future__ import annotations

import os
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

_THIS_DIR = Path(__file__).resolve().parent
_STACK_TOML = Path(os.environ.get("CRAG_ANCHOR_STACK_TOML", str(_THIS_DIR / "stack.toml")))

# Fallback path if stack.toml is missing/unreadable/malformed.
_DEFAULTS: dict = {
    "llm": {
        "provider": "anthropic-oauth",
        "model": "claude-haiku-4-5-20251001",
        "base_url": "https://api.anthropic.com",
        "author_max_tokens": 4096,
        "temperature": 0.0,
        "timeout_sec": 30,
    },
}

# Env var name -> (toml_section, toml_key, caster). Env always wins over
# stack.toml.
_ENV_OVERRIDES: list[tuple[str, str, str, type]] = [
    ("CRAG_ANCHOR_LLM_PROVIDER", "llm", "provider", str),
    ("CRAG_ANCHOR_LLM_MODEL", "llm", "model", str),
    ("CRAG_ANCHOR_LLM_BASE_URL", "llm", "base_url", str),
    ("CRAG_ANCHOR_LLM_AUTHOR_MAX_TOKENS", "llm", "author_max_tokens", int),
    ("CRAG_ANCHOR_LLM_TEMPERATURE", "llm", "temperature", float),
    ("CRAG_ANCHOR_LLM_TIMEOUT_SEC", "llm", "timeout_sec", float),
]

# Alternate spelling for CRAG_ANCHOR_LLM_BASE_URL. Honored only if the
# canonical name is unset.
_LEGACY_BASE_URL_ENV = "CRAG_ANCHOR_CONTRA_BASE_URL"


@dataclass(frozen=True)
class LLMConfig:
    provider: str
    model: str
    base_url: str
    author_max_tokens: int
    temperature: float
    timeout_sec: float


def _load_toml() -> dict:
    if not _STACK_TOML.exists():
        return {}
    try:
        with _STACK_TOML.open("rb") as f:
            return tomllib.load(f)
    except Exception:
        # Malformed stack.toml must not crash the daemon — fall back to
        # defaults + env overrides, same as a missing file.
        return {}


def _section(doc: dict, dotted: str) -> dict:
    node = doc
    for part in dotted.split("."):
        if not isinstance(node, dict):
            return {}
        node = node.get(part, {})
    return node if isinstance(node, dict) else {}


def _build_config() -> LLMConfig:
    doc = _load_toml()

    merged: dict = {}
    for section, defaults in _DEFAULTS.items():
        toml_section = _section(doc, section)
        merged[section] = {**defaults, **toml_section}

    for env_name, section, key, caster in _ENV_OVERRIDES:
        raw = os.environ.get(env_name)
        if raw is not None and raw != "":
            try:
                merged[section][key] = caster(raw)
            except Exception:
                pass  # keep toml/default value on a malformed env var

    # Legacy base_url env fallback (only if the canonical name is unset).
    if os.environ.get("CRAG_ANCHOR_LLM_BASE_URL") is None:
        legacy = os.environ.get(_LEGACY_BASE_URL_ENV)
        if legacy:
            merged["llm"]["base_url"] = legacy

    llm = merged["llm"]

    return LLMConfig(
        provider=str(llm["provider"]),
        model=str(llm["model"]),
        base_url=str(llm["base_url"]),
        author_max_tokens=int(llm["author_max_tokens"]),
        temperature=float(llm["temperature"]),
        timeout_sec=float(llm["timeout_sec"]),
    )


_cached: Optional[LLMConfig] = None


def get_config() -> LLMConfig:
    """Return the cached LLM config, building it on first call."""
    global _cached
    if _cached is None:
        _cached = _build_config()
    return _cached


def reload_config() -> LLMConfig:
    """Force a re-read of stack.toml + env. Tests only — the daemon does not
    hot-reload config mid-process (restart to pick up a stack.toml edit)."""
    global _cached
    _cached = _build_config()
    return _cached
