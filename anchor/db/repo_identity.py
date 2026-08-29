# coding: utf-8
"""The repo-anchored path primitive (docs/THE-LOOP.md §5, "A path is two
facts, not one string" / §8, "This governs two different questions").

A path is WHICH REPOSITORY plus WHERE INSIDE IT, decomposed instead of
fused into one string that forces every comparison to guess which form
(absolute or relative, this drive letter or that one) the other side used.

WHICH REPOSITORY is a repo's root commit(s) -- sorted and joined into one
value. A repo normally has exactly one; a monorepo formed by merging
separate histories can have more, and the join is still one deterministic
value regardless of the order git happens to list them in. This is derived
from git's own object graph, never from a path, a project slug, or a
remote name, because all three can be renamed out from under a repository
while its root commits cannot. Two checkouts of the same repository --
any OS, any drive letter, any absolute path -- compute the identical
anchor.

WHERE INSIDE IT is the path relative to that root, forward-slash
separated, exactly as git itself already reports a path (see
db/change_feed.py's `changed_since`).

This module is pure computation with no state of its own: no cache, no
table, nothing that could go stale on its own. Every call re-asks git.
Rule 2 (nothing is in charge) is satisfied trivially -- there is nothing
here that could run without being called.
"""
from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path
from typing import Optional, Tuple, Union

_GIT_TIMEOUT_S = 15.0

#: Joins a repo's sorted root-commit shas into one anchor value. A raw join
#: is kept instead of hashing the list further: an operator can eyeball two
#: anchors and see they share roots (a monorepo split into two clones would
#: still show the shared history at a glance), which a hash throws away for
#: no length win worth having -- a single-root repo's anchor is already
#: just one 40-character sha, and even a handful of merged histories stays
#: short enough to store and compare directly.
_ANCHOR_SEP = "+"

# Same environment allowlist as checks.py's `_child_env` / change_feed.py's
# `_run_git`: a child process run for a check never inherits a credential,
# a proxy, or anything that could make git prompt or phone out.
_ENV_ALLOWLIST = (
    "PATH", "PATHEXT", "SystemRoot", "windir", "COMSPEC", "SystemDrive",
    "TEMP", "TMP", "TMPDIR", "HOME", "USERPROFILE", "HOMEDRIVE", "HOMEPATH",
    "LANG", "LC_ALL", "TZ", "NUMBER_OF_PROCESSORS", "OS", "PROCESSOR_ARCHITECTURE",
)

_CREATE_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0


def _child_env() -> dict:
    env = {k: os.environ[k] for k in _ENV_ALLOWLIST if k in os.environ}
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["GIT_OPTIONAL_LOCKS"] = "0"
    env["GIT_PAGER"] = "cat"
    env["NO_COLOR"] = "1"
    return env


def _git(cwd: Path, *args: str, timeout: float = _GIT_TIMEOUT_S) -> Tuple[int, str, Optional[str]]:
    """Run one git subcommand in `cwd` with no shell. Returns
    (exit_code, stdout, error) -- `error` is set only for an executor-level
    fault (timeout, missing binary, OS refusal), never for a non-zero exit."""
    try:
        p = subprocess.run(
            ["git", "-C", str(cwd), *args], capture_output=True, text=True,
            timeout=timeout, env=_child_env(), shell=False,
            creationflags=_CREATE_NO_WINDOW,
        )
        return p.returncode, p.stdout or "", None
    except subprocess.TimeoutExpired:
        return 124, "", f"timeout after {timeout:g}s"
    except FileNotFoundError as exc:
        return 127, "", f"binary not found: {exc}"
    except OSError as exc:
        return 126, "", f"exec refused: {exc}"


def _dedup_lines(text: str) -> list:
    return [ln.strip() for ln in text.splitlines() if ln.strip()]


def anchor_for(repo_path: Optional[Union[str, Path]]) -> Optional[str]:
    """The repo's anchor -- its sorted, joined root commit(s) -- or None.

    None covers every reason this machine cannot answer: `repo_path` is
    falsy, does not exist, git is not installed here, or the invocation
    failed for any reason. Never raises. `repo_path` need not be the
    literal repository root -- git resolves upward from any directory
    inside the working tree on its own, same as every other git
    invocation in this reader (see `_git_repo_dir` in db/checks.py)."""
    if not repo_path:
        return None
    p = Path(repo_path)
    if not p.exists() or shutil.which("git") is None:
        return None
    code, out, err = _git(p, "rev-list", "--max-parents=0", "HEAD")
    if err or code != 0 or not out.strip():
        return None
    roots = sorted(set(_dedup_lines(out)))
    if not roots:
        return None
    return _ANCHOR_SEP.join(roots)


def _git_toplevel(path: Path) -> Optional[Path]:
    """The working tree's top-level directory containing `path`, or None.
    `path` need not be the top level itself -- `--show-toplevel` resolves
    upward, exactly like `anchor_for`'s own probe."""
    if not path.exists() or shutil.which("git") is None:
        return None
    code, out, err = _git(path, "rev-parse", "--show-toplevel")
    if err or code != 0 or not out.strip():
        return None
    top = out.strip().splitlines()[0].strip()
    if not top:
        return None
    try:
        return Path(top).resolve()
    except OSError:
        return Path(top)


def decompose(abs_path: Union[str, Path], repo_root: Union[str, Path]) -> Optional[Tuple[str, str]]:
    """Split a resolved path into (anchor, relative_path), or None.

    The repository is discovered from `abs_path` ITSELF, not from
    `repo_root` -- a file inside a nested repository (a submodule, or any
    checkout living inside a larger one) belongs to its OWN repository, not
    its container's. `repo_root` is only a fallback: any directory believed
    to sit inside the same repository, used when `abs_path`'s own location
    cannot answer (its parent directory does not exist yet). Neither needs
    to be the repository's literal top level; this discovers the real top
    level itself, the same way `anchor_for` does, so a project root that
    happens to be a subdirectory of a larger repository still decomposes
    correctly.

    None is the honest fallback answer, returned whenever there is nothing
    to decompose rather than a wrong or guessed answer: neither `abs_path`
    nor `repo_root` resolves to somewhere inside a git repository, git is
    unavailable, or `abs_path` does not actually resolve to somewhere under
    the repository that was found.

    `relative_path` is forward-slash separated, matching git's own output
    format (see db/change_feed.py). It is the empty string exactly when
    `abs_path` IS the repository's top level -- there is no sub-path to
    name, only the anchor matters."""
    if not abs_path or not repo_root:
        return None
    top = _git_toplevel(Path(abs_path).parent) or _git_toplevel(Path(repo_root))
    if top is None:
        return None
    anchor = anchor_for(top)
    if anchor is None:
        return None
    ap = Path(abs_path)
    try:
        ap = ap.resolve()
    except OSError:
        pass
    try:
        rel = ap.relative_to(top)
    except ValueError:
        return None
    rel_str = "" if str(rel) == "." else str(rel).replace("\\", "/")
    return anchor, rel_str
