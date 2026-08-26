# coding: utf-8
"""Opaque per-checkout lane identity (THE-LOOP §8, build item 2).

docs/THE-LOOP.md, frozen at 1de6dc0:

    "One machine is not one lane. Two worktrees, two clones or two declared
    connections on the same laptop are different vantages that can honestly
    return different answers. So lane identity is OPAQUE, minted when the
    binding is made... never inferred from names. Equivalence is identity,
    not inference: crag never decides that two places are the same place."

This module mints that identity. It is deliberately dumb: a random token,
persisted beside the checkout it names, read back on every later call. It
does NOT hash the repo path, directory name, git remote, or branch --
inferring identity from any of those would be exactly the "equivalence by
inference" the spec forbids (renaming a directory must not change its
vantage; two unrelated checkouts must never collide because they happen to
share a name).

Design
------
Token: ``uuid4().hex`` -- opaque, unguessable, carries no information about
the machine or the path. Persisted at ``<project_root>/.crag/lane``.

The token must never travel with a clone -- a clone is a *different* vantage
("a lane never travels", §8) -- and must never appear in a diff or a synced
insight. crag's OWN repo gitignores ``.crag/`` wholesale, but a lane can be
minted in ANY project this device checks (a project-scoped check reads that
project's root), and those repos make no such promise: verified 2026-08-26
that a real sibling project on this machine ignores only ``.crag/mcp.json``
and has three other ``.crag/*`` files committed. Relying on the host repo's
.gitignore would therefore have been an assumption, not a guarantee. So
this module writes ``.crag/.gitignore`` containing ``*`` alongside the token
whenever it creates the directory -- a self-ignoring directory, true
everywhere regardless of what the host repo does, and never modifying a
.gitignore the project owns.

House rules (mirrors db/device_identity.py's fail-soft contract):
  - Read if present, mint-and-persist on first use.
  - A present-but-empty/corrupt file is treated as absent: mint fresh
    rather than propagate garbage as an identity.
  - Fail-soft: a project_root that is None, an unwritable .crag/, or a
    read-only filesystem never raises. A check that cannot mint a durable
    lane degrades to a stable in-process token for the life of this
    process -- it must never crash a check run, and it must never silently
    collapse into some OTHER checkout's lane just because both failed to
    persist.
  - Pure-ish: `lane_binding(project_root)` is the one entry point call
    sites need. `standing_binding_for_project` additionally resolves a
    project slug to its root first, for callers that only have a slug
    (mirrors db/project_roots.py's own resolution, one layer up).
"""
from __future__ import annotations

import logging
import sqlite3
import uuid
from pathlib import Path
from typing import Optional, Union

logger = logging.getLogger("crag-anchor")

_LANE_DIRNAME = ".crag"
_LANE_FILENAME = "lane"

# Keyed by the resolved root's string form, so repeated calls for the SAME
# checkout in one process never re-touch the filesystem (mirrors
# device_identity._cache). Also holds the fallback path's ephemeral value
# under the sentinel key below, so a root that fails to persist still gets a
# STABLE token for the rest of this process, not a fresh mint every call.
_cache: dict[str, str] = {}
_FALLBACK_KEY = "\x00fallback\x00"


def _fresh_token() -> str:
    """A random, path-agnostic vantage token. Never derived from the
    checkout's path, name, remote, or branch -- see module docstring."""
    return uuid.uuid4().hex


def _fallback() -> str:
    """Stable in-process token for a checkout that has no persistable root
    (None, or a .crag/ that cannot be created/written/read). Stable only for
    this process's lifetime -- the honest degrade THE-LOOP's spec asks for
    ("a check that cannot mint a lane must degrade, never explode"), never a
    silent collapse into another checkout's identity."""
    if _FALLBACK_KEY not in _cache:
        _cache[_FALLBACK_KEY] = _fresh_token()
        logger.warning(
            "lane_identity: no persistable project root — using an ephemeral "
            "in-process lane token for this run"
        )
    return _cache[_FALLBACK_KEY]


def _ensure_self_ignoring(crag_dir: Path) -> None:
    """Write `<crag_dir>/.gitignore` containing `*` if it doesn't already
    exist. Makes `.crag/` self-ignoring regardless of whether the HOST
    project's own .gitignore covers it -- verified 2026-08-26 that at least
    one real sibling project on this machine ignores only `.crag/mcp.json`
    and has other `.crag/*` files committed, so relying on the host repo's
    own .gitignore was an unverified assumption, not a guarantee. Never
    overwrites an existing file (a project may already manage this
    directory's ignore rules its own way) and never touches the project's
    own top-level .gitignore. Best-effort: any failure here is caught by
    the caller's surrounding try/except, same as the token write itself."""
    ignore_path = crag_dir / ".gitignore"
    if not ignore_path.exists():
        ignore_path.write_text("*\n", encoding="utf-8")


def lane_binding(project_root: Optional[Union[str, Path]]) -> str:
    """Return this checkout's opaque vantage token, minting + persisting it
    on first use at ``<project_root>/.crag/lane``.

    - `project_root` missing/unresolvable -> the process-local fallback.
    - File present and non-empty -> reused as-is (this is the identity).
    - File present but empty/unreadable -> treated as absent, minted fresh.
    - `.crag/` cannot be created or the file cannot be written (read-only
      checkout, permissions) -> the freshly minted token is still returned
      and cached for this process, but a warning is logged; the NEXT process
      to touch this checkout will mint a different token, which is the
      honest consequence of not having been able to persist -- never a
      crash.

    Never raises."""
    if not project_root:
        return _fallback()
    try:
        root = Path(project_root).resolve()
    except (OSError, ValueError):
        return _fallback()

    key = str(root)
    if key in _cache:
        return _cache[key]

    path = root / _LANE_DIRNAME / _LANE_FILENAME
    try:
        if path.exists():
            val = path.read_text(encoding="utf-8").strip()
            if val:
                _cache[key] = val
                return val
    except Exception as exc:
        logger.debug("lane_identity: read failed for %s (%s); minting fresh", path, exc)

    val = _fresh_token()
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        _ensure_self_ignoring(path.parent)
        path.write_text(val, encoding="utf-8")
    except Exception as exc:
        logger.warning(
            "lane_identity: could not persist lane token to %s (%s); "
            "using an ephemeral token for this checkout for the rest of "
            "this process", path, exc,
        )
    _cache[key] = val
    return val


def standing_binding_for_project(conn: sqlite3.Connection, project: Optional[str],
                                 fallback: str = "local") -> str:
    """Resolve a project slug to its root on this device (db/project_roots.py)
    and mint/read that root's lane token. Returns `fallback` -- the
    pre-THE-LOOP-item-2 literal every existing lane row already used -- when
    the project is absent or its root cannot be resolved here, so unattributed
    checks keep landing in the SAME lane they always have rather than
    scattering across ephemeral fallback tokens on every call.

    Never raises."""
    if not project or not str(project).strip():
        return fallback
    try:
        import project_roots  # local import: avoids a hard dependency at
                              # module load for callers that never need it
        root = project_roots.resolve_root(conn, str(project).strip())
    except Exception as exc:
        logger.debug("lane_identity: resolve_root(%s) failed: %s", project, exc)
        return fallback
    if root is None:
        return fallback
    try:
        return lane_binding(root)
    except Exception as exc:  # pragma: no cover — lane_binding itself never
        # raises today, but a caller passing something odd through
        # project_roots should still degrade rather than blow up a check run.
        logger.debug("lane_identity: lane_binding(%s) failed: %s", root, exc)
        return fallback


def reset_cache() -> None:
    """Tests only — drop the in-memory cache so a fresh root/fallback is
    re-read/re-minted."""
    _cache.clear()
