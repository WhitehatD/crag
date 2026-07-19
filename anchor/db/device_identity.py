# coding: utf-8
"""Stable per-device identity for Memory Sync v1.

"Insights and principles sync; truth does not." Sync provenance needs a stable
identifier for *this* device so an imported principle can record where it came
from (origin_device_id) and so the cloud relay can serve "the OTHER devices'
payloads" (a device never re-imports its own export).

House rules:
  - The id is generated ONCE and persisted in a file next to the DB
    (``<db_dir>/device_id``). Persisting it — rather than deriving it live from
    hardware — keeps it stable across OS reinstalls-that-keep-the-DB and, more
    importantly, keeps it PRIVACY-SAFE: it is a random uuid4 hashed to 32 hex
    chars, NOT a hardware serial / MAC / disk id. Nothing about the physical
    machine is recoverable from it.
  - Fail-soft: if the id file cannot be written (read-only FS), we fall back to
    an in-memory ephemeral id for the process lifetime and log once. Sync still
    works within the session; the id just isn't stable across restarts on that
    (unusual) host.
  - Pure-ish: `get_device_id(db_path)` is the single entry point. `hostname()`
    is a thin wrapper over socket.gethostname() for the provenance display.
"""
from __future__ import annotations

import hashlib
import logging
import socket
import uuid
from pathlib import Path

logger = logging.getLogger("crag-anchor")

_ID_FILENAME = "device_id"
_cache: dict[str, str] = {}


def _id_path(db_path) -> Path:
    """The device-id file lives beside the DB so a DB copy in a scratch dir
    (test daemon) gets its OWN device id — two throwaway daemons on different
    DB copies are therefore genuinely distinct devices, which is exactly what
    the two-device sync simulation needs."""
    return Path(db_path).resolve().parent / _ID_FILENAME


def _fresh_id() -> str:
    """A random, hardware-agnostic device id: sha256 of a uuid4. 64 hex chars
    truncated to 32 for compactness. NEVER derived from serials/MAC."""
    return hashlib.sha256(uuid.uuid4().bytes).hexdigest()[:32]


def get_device_id(db_path) -> str:
    """Return this device's stable id, generating+persisting it on first call.

    Keyed by the resolved DB path so a process serving two DBs (never happens
    in prod, common in tests) keeps them distinct. Fail-soft to an ephemeral
    in-memory id if the file can't be persisted."""
    key = str(Path(db_path).resolve())
    if key in _cache:
        return _cache[key]

    path = _id_path(db_path)
    try:
        if path.exists():
            val = path.read_text(encoding="utf-8").strip()
            if val:
                _cache[key] = val
                return val
    except Exception as exc:
        logger.debug("device_identity: read failed (%s); regenerating", exc)

    val = _fresh_id()
    try:
        path.write_text(val, encoding="utf-8")
    except Exception as exc:
        # Read-only FS or similar — keep an ephemeral id for this process.
        logger.warning(
            "device_identity: could not persist device id to %s (%s); "
            "using an ephemeral id for this process", path, exc,
        )
    _cache[key] = val
    return val


def hostname() -> str:
    """Best-effort human-readable host label for provenance display. Never
    raises; returns 'unknown-host' on failure."""
    try:
        return socket.gethostname() or "unknown-host"
    except Exception:
        return "unknown-host"


def reset_cache() -> None:
    """Tests only — drop the in-memory cache so a fresh DB path is re-read."""
    _cache.clear()
