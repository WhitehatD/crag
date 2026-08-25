# coding: utf-8
"""Device-local project -> filesystem-root registry (grounding device-independence).

A grounding falsifier for a claim decomposed from a project's insight must run
in THAT project's repository, on THIS machine. The claim + falsifier are
device-independent (they travel via memory-sync); the ROOT is resolved locally.

Resolution order for a project slug:
  1. Explicit device-local override — db/.project-roots.toml  [roots] slug="path"
     (gitignored; the escape hatch when auto-discovery is wrong or absent).
  2. Auto-discovery — the most-recent session_meta.cwd captured for that project
     (crag records cwd per session, so the registry SELF-POPULATES from real use).
  3. None — the repo is not locatable on this device. The caller then yields the
     neutral `unverifiable_here` verdict: a claim about a repo you don't have can
     never be "false" here.

Product-general: no hardcoded slugs or paths. The same engine ships to every
user; each user's own session_meta / override file fills their registry.

MSYS note: session_meta.cwd may be captured in git-bash form ('/d/src/x')
on Windows; `_normalize_root` maps that back to an OS path ('D:/src/x')
and every candidate is confirmed to exist on THIS filesystem before use.
"""
from __future__ import annotations

import os
import re
import sqlite3
from pathlib import Path
from typing import Optional

try:
    import tomllib  # py3.11+
except Exception:  # pragma: no cover
    tomllib = None  # type: ignore

_THIS_DIR = Path(__file__).resolve().parent
_OVERRIDE_FILE = Path(os.environ.get(
    "CRAG_ANCHOR_PROJECT_ROOTS_FILE",
    str(_THIS_DIR / ".project-roots.toml"),
))

_MSYS_RE = re.compile(r"^/([A-Za-z])/(.*)$")


def _normalize_root(raw: str) -> Optional[Path]:
    """Map a stored cwd string to a real directory on THIS filesystem, or None.

    Handles the git-bash '/d/foo' -> 'D:/foo' rewrite on Windows. Returns the
    Path only if it currently resolves to a directory here (device check)."""
    if not raw or not raw.strip():
        return None
    s = raw.strip()
    if os.name == "nt":
        m = _MSYS_RE.match(s)
        if m:
            s = f"{m.group(1).upper()}:/{m.group(2)}"
    try:
        p = Path(s)
        return p if p.is_dir() else None
    except OSError:
        return None


def _load_overrides() -> dict:
    if tomllib is None or not _OVERRIDE_FILE.exists():
        return {}
    try:
        with _OVERRIDE_FILE.open("rb") as f:
            doc = tomllib.load(f)
        roots = doc.get("roots", {})
        return {str(k): str(v) for k, v in roots.items()} if isinstance(roots, dict) else {}
    except Exception:
        return {}


def resolve_root(conn: sqlite3.Connection, project: Optional[str]) -> Optional[Path]:
    """Resolve a project slug to a directory on this device, or None."""
    if not project or not str(project).strip():
        return None
    project = str(project).strip()

    override = _load_overrides().get(project)
    if override:
        p = _normalize_root(override)
        if p is not None:
            return p

    try:
        row = conn.execute(
            "SELECT cwd FROM session_meta WHERE project = ? AND cwd IS NOT NULL "
            "AND cwd != '' ORDER BY last_seen_at DESC LIMIT 8",
            (project,),
        ).fetchall()
    except sqlite3.Error:
        row = []
    for r in row:
        p = _normalize_root(r[0])
        if p is not None:
            return p
    return None


def project_for_path(conn: sqlite3.Connection, path: str) -> Optional[str]:
    """The reverse of `resolve_root`: given a directory on THIS device, which
    project slug's root contains it? Same two-tier resolution, same doctrine
    ("no hardcoded slugs or paths" — see module docstring) — this function is
    what makes that doctrine actually hold for callers that only have a path
    (a hook firing from a cwd), not a slug. Longest-matching-root wins, so a
    project nested inside another project's directory resolves to the more
    specific one.

    Added 2026-08-25: this direction previously did not exist, so a
    UserPromptSubmit hook could not ask crag "which project am I in" and fell
    back to a hand-maintained path->slug table baked into a personal dotfile
    — exactly the anti-pattern this module's own docstring already forbade."""
    target = _normalize_root(path) or (Path(path) if path else None)
    if target is None:
        return None
    try:
        target = target.resolve()
    except OSError:
        pass

    best_slug: Optional[str] = None
    best_len = -1

    for slug, raw in _load_overrides().items():
        root = _normalize_root(raw)
        if root is None:
            continue
        try:
            root = root.resolve()
        except OSError:
            pass
        if target == root or root in target.parents:
            depth = len(root.parts)
            if depth > best_len:
                best_len, best_slug = depth, slug

    try:
        rows = conn.execute(
            "SELECT DISTINCT project, cwd FROM session_meta "
            "WHERE project IS NOT NULL AND project != '' "
            "AND cwd IS NOT NULL AND cwd != '' "
            "ORDER BY last_seen_at DESC LIMIT 500"
        ).fetchall()
    except sqlite3.Error:
        rows = []
    for project, cwd in rows:
        root = _normalize_root(cwd)
        if root is None:
            continue
        if target == root or root in target.parents:
            depth = len(root.parts)
            if depth > best_len:
                best_len, best_slug = depth, str(project)

    return best_slug


def project_for_claim(conn: sqlite3.Connection, claim_id: int) -> Optional[str]:
    """The project slug a claim inherits from its parent insight (or a
    rule-marked insight — migration 037 collapsed `principles` into
    `insights.is_rule=1`, so a rule's claim links live in `insight_claims`
    same as any insight; the separate `principle_claims` lookup this used to
    try second is gone with that table)."""
    for sql in (
        "SELECT i.project FROM insight_claims ic JOIN insights i ON i.id = ic.insight_id "
        "WHERE ic.claim_id = ? AND i.project IS NOT NULL AND i.project != '' LIMIT 1",
    ):
        try:
            row = conn.execute(sql, (claim_id,)).fetchone()
        except sqlite3.Error:
            row = None
        if row and row[0]:
            return str(row[0])
    return None
