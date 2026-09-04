# coding: utf-8
"""stack.toml [capture] accessor — mirrors db/llm_config.py's pattern exactly
(env var wins > stack.toml > repo-relative default). Every key is OPTIONAL;
delete the [capture] section and the emitter keeps working against these
defaults.

Two facts live here: where the receiver is, and the shared secret that
authenticates a POST to it. Emitter and receiver both read this seam, so
they can never disagree about the token.

House style: pure module, reads stack.toml once (cached), no I/O beyond
that. `reload_config()` forces a re-read (tests only).
"""
from __future__ import annotations

import os
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import Optional

_THIS_DIR = Path(__file__).resolve().parent          # db/capture/
_DB_DIR = _THIS_DIR.parent                             # db/
if str(_DB_DIR) not in sys.path:
    sys.path.insert(0, str(_DB_DIR))

import engine_paths  # noqa: E402

_STACK_TOML = Path(os.environ.get("CRAG_ANCHOR_STACK_TOML", str(_DB_DIR / "stack.toml")))


@dataclass(frozen=True)
class CaptureConfig:
    daemon_url: str               # base URL for POST /capture/event
    event_token: str              # shared secret for POST /capture/event ("" = fail-open)
    auth_token_file: str          # path to a gitignored token file ("" = disabled)


def _load_toml() -> dict:
    if not _STACK_TOML.exists():
        return {}
    try:
        with _STACK_TOML.open("rb") as f:
            return tomllib.load(f)
    except Exception:
        return {}


def _section(doc: dict, dotted: str) -> dict:
    node = doc
    for part in dotted.split("."):
        if not isinstance(node, dict):
            return {}
        node = node.get(part, {})
    return node if isinstance(node, dict) else {}


def _resolve(env_name: str, toml_val, default) -> str:
    raw = os.environ.get(env_name)
    if raw is not None and raw != "":
        return raw
    if toml_val is not None and toml_val != "":
        return str(toml_val)
    return str(default)


def _build_config() -> CaptureConfig:
    doc = _load_toml()
    cap = _section(doc, "capture")
    paths = engine_paths.get_paths()

    daemon_url = _resolve("CRAG_ANCHOR_CAPTURE_DAEMON_URL", cap.get("daemon_url"), paths.daemon_url)
    # "" = fail-open (loopback-only, one-time unauthenticated warning), which
    # preserves the single-user local deployment.
    event_token = _resolve("CRAG_ANCHOR_CAPTURE_TOKEN", cap.get("event_token"), "")
    # The token can instead live in a gitignored FILE (path given here). Its
    # contents take precedence over an inline event_token when the file exists
    # and is non-empty — never committed, rotatable on disk without editing
    # stack.toml.
    auth_token_file = _resolve("CRAG_ANCHOR_CAPTURE_AUTH_TOKEN_FILE", cap.get("auth_token_file"), "")

    return CaptureConfig(
        daemon_url=daemon_url,
        event_token=str(event_token or ""),
        auth_token_file=str(auth_token_file or ""),
    )


def effective_event_token(cfg: Optional[CaptureConfig] = None) -> str:
    """The token to enforce on /capture/event, resolving the file-vs-inline
    precedence: a non-empty auth_token_file wins over an inline event_token.
    Read fresh from disk each call so on-disk rotation takes effect without a
    daemon restart. "" means auth is disabled (fail-open)."""
    if cfg is None:
        cfg = get_config()
    token_file = getattr(cfg, "auth_token_file", "") or ""
    if token_file:
        try:
            val = Path(token_file).read_text(encoding="utf-8").strip()
            if val:
                return val
        except Exception:
            pass  # unreadable/missing file -> fall through to inline token
    return str(getattr(cfg, "event_token", "") or "")


_cached: Optional[CaptureConfig] = None


def get_config() -> CaptureConfig:
    global _cached
    if _cached is None:
        _cached = _build_config()
    return _cached


def reload_config() -> CaptureConfig:
    """Force a re-read of stack.toml + env. Tests only."""
    global _cached
    _cached = _build_config()
    return _cached
