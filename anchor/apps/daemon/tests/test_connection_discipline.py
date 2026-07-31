#!/usr/bin/env python3
# coding: utf-8
"""Connection-discipline conformance gate (AST, no imports, no DB).

Standalone (no pytest — mirrors test_engine_paths.py style).

WHY THIS EXISTS
---------------
2026-07-31, live incident: the daemon's ENTIRE write path wedged for 20+
minutes (`sqlite3.OperationalError: database is locked` on every writing
endpoint) while /health stayed green. Mechanism:

    conn = get_db()          # busy_timeout=15000, legacy isolation_level
    ...                      # first INSERT/UPDATE opens a transaction
    <statement raises>       # -> conn.close() below is NEVER reached
    conn.close()

The connection leaks while holding an OPEN WRITE TRANSACTION, i.e. the WAL
write lock. Exception tracebacks form reference cycles, so the leaked object
is not refcount-collected — it waits for the *cyclic* GC. Until then every
writer, in every session, gets SQLITE_BUSY, and `busy_timeout` cannot help
because the holder never releases. Only a daemon restart cleared it.

THE RULE (executable, hence this file)
--------------------------------------
Every `get_db()` acquisition must be released on ALL paths:

    conn = get_db()
    try:
        ...
    finally:
        conn.close()

or via a context manager (`with closing(get_db()) as conn:`). The guard must
start IMMEDIATELY after the acquisition — only a `conn.row_factory = ...`
assignment may sit between them, because anything else can raise before the
`try:` is entered and reintroduce the leak.

`close()` on an uncommitted transaction rolls it back, which is exactly the
desired behaviour for a failed write.

SCOPE
-----
`TARGETS` below lists the files under the rule. Add a path to extend the gate
to another module; nothing else needs to change.

Exit codes: 0 = zero violations, 1 = any violation.

Run:
  python apps/daemon/tests/test_connection_discipline.py
"""
from __future__ import annotations

import ast
import sys
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[attr-defined]

REPO_ROOT = Path(__file__).resolve().parents[3]

# Files under the connection-discipline rule. Cheap to extend.
TARGETS = [
    REPO_ROOT / "apps" / "daemon" / "engine_daemon.py",
]

# The acquisition function whose result must always be released.
ACQUIRE_FUNC = "get_db"

# Context-manager helpers that release the connection themselves.
CLOSING_HELPERS = {"closing", "contextlib.closing"}

FAILURES: list[str] = []
PASSES: list[str] = []


# ---------------------------------------------------------------------------
# AST helpers
# ---------------------------------------------------------------------------

def _dotted(node: ast.AST) -> str:
    """Render Name / Attribute chains as a dotted string ('' for anything else)."""
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        base = _dotted(node.value)
        return f"{base}.{node.attr}" if base else node.attr
    return ""


def _parent_map(tree: ast.AST) -> dict[int, ast.AST]:
    parents: dict[int, ast.AST] = {}
    for node in ast.walk(tree):
        for child in ast.iter_child_nodes(node):
            parents[id(child)] = node
    return parents


def _index_blocks(node: ast.AST, func: ast.AST | None,
                  out: dict[int, tuple[list, int, ast.AST | None]]) -> None:
    """Map every statement to (its containing block, index, enclosing function)."""
    for _field, value in ast.iter_fields(node):
        items = value if isinstance(value, list) else [value]
        if isinstance(value, list) and value and all(isinstance(v, ast.stmt) for v in value):
            for i, stmt in enumerate(value):
                out[id(stmt)] = (value, i, func)
        for item in items:
            if isinstance(item, ast.AST):
                nested = (item if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef))
                          else func)
                _index_blocks(item, nested, out)


def _enclosing_stmt(node: ast.AST, parents: dict[int, ast.AST]) -> ast.stmt | None:
    cur: ast.AST | None = node
    while cur is not None and not isinstance(cur, ast.stmt):
        cur = parents.get(id(cur))
    return cur if isinstance(cur, ast.stmt) else None


def _wrapped_in_closing(call: ast.AST, parents: dict[int, ast.AST]) -> bool:
    """True when the acquisition sits inside closing(...) / a with-item."""
    cur: ast.AST | None = parents.get(id(call))
    while cur is not None and not isinstance(cur, ast.stmt):
        if isinstance(cur, ast.Call) and _dotted(cur.func) in CLOSING_HELPERS:
            return True
        cur = parents.get(id(cur))
    return False


def _is_row_factory_assign(stmt: ast.stmt, name: str) -> bool:
    """`conn.row_factory = ...` — the one statement allowed before the guard."""
    if not isinstance(stmt, ast.Assign) or len(stmt.targets) != 1:
        return False
    target = stmt.targets[0]
    return (isinstance(target, ast.Attribute)
            and target.attr == "row_factory"
            and isinstance(target.value, ast.Name)
            and target.value.id == name)


def _finally_closes(try_stmt: ast.Try, name: str) -> bool:
    """True when the `finally:` block calls <name>.close()."""
    for stmt in try_stmt.finalbody:
        for node in ast.walk(stmt):
            if (isinstance(node, ast.Call)
                    and isinstance(node.func, ast.Attribute)
                    and node.func.attr == "close"
                    and isinstance(node.func.value, ast.Name)
                    and node.func.value.id == name):
                return True
    return False


def _owner_name(stmt: ast.stmt, blocks: dict[int, tuple[list, int, ast.AST | None]]) -> str:
    entry = blocks.get(id(stmt))
    func = entry[2] if entry else None
    if isinstance(func, (ast.FunctionDef, ast.AsyncFunctionDef)):
        return func.name
    return "<module>"


# ---------------------------------------------------------------------------
# The check
# ---------------------------------------------------------------------------

def audit_file(path: Path) -> list[str]:
    """Return a list of human-readable violations for one file."""
    source = path.read_text(encoding="utf-8")
    tree = ast.parse(source, filename=str(path))
    parents = _parent_map(tree)
    blocks: dict[int, tuple[list, int, ast.AST | None]] = {}
    _index_blocks(tree, None, blocks)

    violations: list[str] = []
    for node in ast.walk(tree):
        if not (isinstance(node, ast.Call)
                and isinstance(node.func, ast.Name)
                and node.func.id == ACQUIRE_FUNC):
            continue
        if _wrapped_in_closing(node, parents):
            continue  # context manager owns the release

        stmt = _enclosing_stmt(node, parents)
        if stmt is None:  # pragma: no cover — every expression has a statement
            violations.append(f"{path.name}:{node.lineno} get_db() outside any statement")
            continue

        owner = _owner_name(stmt, blocks)
        where = f"{path.name}:{stmt.lineno} {owner}()"

        # 1. Must be bound to a plain name: `conn = get_db()`.
        if not (isinstance(stmt, ast.Assign)
                and stmt.value is node
                and len(stmt.targets) == 1
                and isinstance(stmt.targets[0], ast.Name)):
            violations.append(
                f"{where}: get_db() result is not bound to a name — "
                f"cannot be released; use `conn = get_db()` + try/finally"
            )
            continue
        name = stmt.targets[0].id

        entry = blocks.get(id(stmt))
        if entry is None:  # pragma: no cover — indexing covers every statement
            violations.append(f"{where}: acquisition statement not indexable")
            continue
        block, idx, _func = entry

        # 2. Only trivial (non-raising) statements may precede the guard.
        j = idx + 1
        while j < len(block) and _is_row_factory_assign(block[j], name):
            j += 1

        if j >= len(block):
            violations.append(
                f"{where}: `{name} = get_db()` is never followed by a "
                f"try/finally that closes it"
            )
            continue

        guard = block[j]
        if not isinstance(guard, ast.Try):
            violations.append(
                f"{where}: `{name} = get_db()` is not immediately followed by "
                f"`try:` (found {type(guard).__name__} at line {guard.lineno}) — "
                f"a raise before the guard leaks the connection"
            )
            continue
        if not _finally_closes(guard, name):
            violations.append(
                f"{where}: try at line {guard.lineno} has no "
                f"`finally: {name}.close()`"
            )
    return violations


# ---------------------------------------------------------------------------
# Tests
# ---------------------------------------------------------------------------

def test_targets_exist() -> None:
    for path in TARGETS:
        assert path.is_file(), f"target file missing: {path}"


def test_every_get_db_acquisition_is_released() -> None:
    """THE RULE: no `get_db()` may escape a try/finally that closes it."""
    all_violations: list[str] = []
    for path in TARGETS:
        all_violations.extend(audit_file(path))
    if all_violations:
        detail = "\n".join(f"    {v}" for v in all_violations)
        raise AssertionError(
            f"{len(all_violations)} connection-discipline violation(s):\n{detail}\n"
            "    fix: conn = get_db() / try: <body> / finally: conn.close()"
        )


def test_detector_flags_a_known_bad_pattern() -> None:
    """Guard the guard: the detector must not silently pass everything."""
    bad = ast.parse(
        "def f():\n"
        "    conn = get_db()\n"
        "    conn.execute('INSERT INTO t VALUES (1)')\n"
        "    conn.close()\n"
    )
    good = ast.parse(
        "def f():\n"
        "    conn = get_db()\n"
        "    try:\n"
        "        conn.execute('INSERT INTO t VALUES (1)')\n"
        "        conn.commit()\n"
        "    finally:\n"
        "        conn.close()\n"
    )
    with_cm = ast.parse(
        "def f():\n"
        "    with closing(get_db()) as conn:\n"
        "        conn.execute('INSERT INTO t VALUES (1)')\n"
    )
    late_guard = ast.parse(
        "def f():\n"
        "    conn = get_db()\n"
        "    rows = conn.execute('SELECT 1').fetchall()\n"
        "    try:\n"
        "        conn.commit()\n"
        "    finally:\n"
        "        conn.close()\n"
    )
    row_factory_ok = ast.parse(
        "def f():\n"
        "    conn = get_db()\n"
        "    conn.row_factory = sqlite3.Row\n"
        "    try:\n"
        "        conn.commit()\n"
        "    finally:\n"
        "        conn.close()\n"
    )
    assert _audit_tree(bad), "detector missed a bare acquisition"
    assert not _audit_tree(good), "detector rejected the canonical pattern"
    assert not _audit_tree(with_cm), "detector rejected closing() context manager"
    assert _audit_tree(late_guard), "detector missed a guard that starts too late"
    assert not _audit_tree(row_factory_ok), "detector rejected a row_factory preamble"


def _audit_tree(tree: ast.Module) -> list[str]:
    """audit_file() against an in-memory tree (used by the self-test)."""
    parents = _parent_map(tree)
    blocks: dict[int, tuple[list, int, ast.AST | None]] = {}
    _index_blocks(tree, None, blocks)
    out: list[str] = []
    for node in ast.walk(tree):
        if not (isinstance(node, ast.Call)
                and isinstance(node.func, ast.Name)
                and node.func.id == ACQUIRE_FUNC):
            continue
        if _wrapped_in_closing(node, parents):
            continue
        stmt = _enclosing_stmt(node, parents)
        if stmt is None:
            out.append("unbound")
            continue
        if not (isinstance(stmt, ast.Assign) and stmt.value is node
                and len(stmt.targets) == 1 and isinstance(stmt.targets[0], ast.Name)):
            out.append("unbound")
            continue
        name = stmt.targets[0].id
        entry = blocks.get(id(stmt))
        if entry is None:
            out.append("unindexed")
            continue
        block, idx, _f = entry
        j = idx + 1
        while j < len(block) and _is_row_factory_assign(block[j], name):
            j += 1
        if j >= len(block) or not isinstance(block[j], ast.Try) \
                or not _finally_closes(block[j], name):
            out.append("unguarded")
    return out


# ---------------------------------------------------------------------------
# Standalone runner (CI executes `python apps/daemon/tests/test_*.py`).
# ---------------------------------------------------------------------------

def _main() -> int:
    tests = [(n, o) for n, o in sorted(globals().items())
             if n.startswith("test_") and callable(o)]
    failures: list[str] = []
    for name, fn in tests:
        try:
            fn()
            PASSES.append(name)
            print(f"  [v] {name}")
        except AssertionError as exc:
            failures.append(f"{name}: {exc}")
            print(f"  [x] {name}:\n{exc}")
        except Exception as exc:  # noqa: BLE001 — a raising test is a failing test
            failures.append(f"{name}: {type(exc).__name__}: {exc}")
            print(f"  [x] {name}: {type(exc).__name__}: {exc}")
    FAILURES.extend(failures)
    print()
    print(f"PASS {len(tests) - len(failures)}  FAIL {len(failures)}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(_main())
