# coding: utf-8
"""The git trigger (docs/THE-LOOP.md §5, build order item 4).

    "Nothing runs between sessions: no watcher, no timer, no background
    process. Two mechanical triggers decide relevance -- git names what
    moved since crag last looked, and the agent touches something. crag
    then considers only the checks that involve it, never the whole
    ledger."

    "git says what MIGHT have changed; asking again says what DID."

This module is the FIRST half of that sentence, and only that half: it asks
git what moved and remembers where it last looked. It never re-asks a check
and never decides same/different -- that is still entirely
db/checks.py (the asker) and db/checks_store.py (the store), reused as-is
from apps/daemon/session_lifecycle.py's reconciliation, which is the SECOND
half. Splitting it this way is deliberate, not incidental: a module that
only speaks git and a watermark table is trivially unit-testable with a real
temp repo and no daemon, database wiring, or ExecContext in sight.

RULE 2 -- NOTHING IS IN CHARGE
-------------------------------
There is no scheduler, no timer, no background thread, no file watcher
anywhere in this module, and there must never be one added to it. The
watermark advances ONLY as a side effect of `set_watermark` being called,
and its one caller is session-start delivery (apps/daemon/session_lifecycle.
py) -- itself only ever invoked because a session actually started. If a
future change needs "check more often than session start", the answer is
another delivery moment calling this module again, never a loop inside it.

REPO-RELATIVE, ALWAYS
----------------------
`changed_since` reports paths in git's OWN native form: relative to the
repository root, forward-slash-separated, exactly as `git diff --name-only`
and `git status --porcelain` already emit them (git normalizes path
separators to `/` in its own output on every platform, Windows included --
nothing here has to). This is a DELIBERATE format choice, not an accident:
db/checks_store.py's `for_changed_paths` (the intersection this feed feeds)
resolves each candidate check's declared read path against the SAME repo
root before comparing -- absolute paths used as-is, relative paths resolved
against the root -- which is exactly how db/checks.py's own `_resolve_path`
resolves a check's path AT READ TIME. Emitting repo-relative paths here and
resolving on both sides the same way means a check authored with a relative
path and one authored with the absolute equivalent select identically; the
alternative (emitting absolute paths here) would have worked too, but would
have meant every one-file-changed answer additionally reconstructing a full
absolute path this module has no independent reason to compute -- git
already knows the relative one for free.

FIRST-LOOK SEMANTICS -- A BASELINE, NEVER A FABRICATED CHANGESET
------------------------------------------------------------------
THE-LOOP's own baseline rule (§5: "an epoch is the stretch between
absences") says a first answer has nothing to compare to, so it says
nothing. This module applies the identical rule to commits: with no prior
watermark, or a watermark whose commit no longer exists HERE (a rebase, a
squash, a `git gc` on an unreachable commit -- all ordinary, all no fault of
this checkout), `changed_since` returns an EMPTY changed-files list and the
CURRENT head, never a diff against a commit it cannot prove ever existed.
Reporting "reconstructed history since the beginning of time" (diffing
against git's empty tree, or against the first commit) would manufacture a
changeset nobody actually observed moving -- the same category error THE-
LOOP's baseline rule already forbids for a check's own reply history.

REACHABILITY BEFORE EXISTENCE
-------------------------------
`head_commit` and `changed_since` never raise. A path that is not a git
repository, or a machine with no `git` on PATH, degrades to `None` / `([],
None)` -- silently, the same "a repo you do not have can never make a claim
false here" principle db/checks.py's own git_history reader already states
for exactly the same reason (§4).
"""
from __future__ import annotations

import shutil
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Optional, Union

_THIS_DIR = Path(__file__).resolve().parent
if str(_THIS_DIR) not in sys.path:
    sys.path.insert(0, str(_THIS_DIR))

# Reuses checks.py's credential-stripped child environment (`_child_env`) and
# its Windows no-console-flash flag -- the same hardening db/checks.py's
# `_x_git_history` runs git under (an allowlisted environment, never a shell,
# a capped timeout). This module never touches `_x_git_history` itself.
import checks  # noqa: E402

_GIT_TIMEOUT_S = 15.0


def _utcnow_iso() -> str:
    """Canonical TEXT timestamp -- offset-aware UTC ISO-8601 ('T' separator).
    NEVER SQLite datetime('now')/CURRENT_TIMESTAMP: see checks_store.py's
    identical helper and the project's own memory on the migrations 027/037/
    038/043/044 corruption class this convention exists to prevent."""
    return datetime.now(timezone.utc).isoformat()


def _is_git_repo(repo: Path) -> bool:
    try:
        return repo.exists() and (repo / ".git").exists()
    except OSError:
        return False


def _run_git(argv: list, cwd: Optional[Path], timeout: float) -> tuple:
    """Execute a git argv with NO shell. Returns (exit_code, stdout, error) --
    `error` is set ONLY for an executor-level fault (timeout, missing binary,
    OS refusal), never for a non-zero exit, matching checks._run_argv's own
    contract. Deliberately NOT checks._run_argv itself, despite reusing that
    function's child-environment/no-console-flash hardening (`_child_env`,
    `_CREATE_NO_WINDOW`) below: `_run_argv` `.strip()`s the COMBINED
    stdout+stderr as one block before returning, which silently eats the
    leading space `git status --porcelain`'s fixed-width "XY " status column
    depends on for its very FIRST line (found live, exercising this module
    end to end: a modified-but-unstaged "stack.toml" arrived here as
    "tack.toml" — the leading blank X column and the leading character of
    the path had merged and the leading space had been eaten by .strip()).
    stdout is returned exactly as git wrote it; the caller decides how much
    of it, if any, needs stripping for ITS OWN format."""
    try:
        p = subprocess.run(
            list(argv), cwd=str(cwd) if cwd else None, capture_output=True,
            text=True, timeout=timeout, env=checks._child_env(), shell=False,
            creationflags=checks._CREATE_NO_WINDOW,
        )
        return p.returncode, p.stdout or "", None
    except subprocess.TimeoutExpired:
        return 124, "", f"timeout after {timeout:g}s"
    except FileNotFoundError as exc:
        return 127, "", f"binary not found: {exc}"
    except OSError as exc:
        return 126, "", f"exec refused: {exc}"


def _git(repo: Path, *args: str, timeout: float = _GIT_TIMEOUT_S) -> tuple:
    """Run one git subcommand in `repo`. Returns (exit_code, stdout, error)."""
    return _run_git(["git", "-C", str(repo), *args], repo, timeout)


def head_commit(repo_path: Optional[Union[str, Path]]) -> Optional[str]:
    """Current HEAD sha for `repo_path`, or None -- never raises.

    None covers every reason this machine cannot answer: `repo_path` is
    falsy, the directory does not exist, it is not a git repository (no
    `.git`), git itself is not installed here, or the invocation failed for
    any reason (a brand-new repo with no commits yet resolves `HEAD` to
    nothing too -- that is also, correctly, "no answer" rather than an
    error)."""
    if not repo_path:
        return None
    repo = Path(repo_path)
    if not _is_git_repo(repo) or shutil.which("git") is None:
        return None
    code, out, err = _git(repo, "rev-parse", "HEAD")
    if err or code != 0 or not out:
        return None
    sha = out.strip().splitlines()[0].strip()
    return sha or None


def _commit_reachable(repo: Path, sha: str) -> bool:
    """True only if `sha` names a real commit THIS clone can still see.
    `git cat-file -e <sha>^{commit}` is the standard "does this object exist
    and dereference to a commit" probe -- exits 0 for a real commit, nonzero
    for anything else (unknown object, a tag pointing nowhere, garbage-
    collected history). Never raises; any invocation fault reads as
    unreachable, the safe default."""
    if not sha:
        return False
    code, _out, err = _git(repo, "cat-file", "-e", f"{sha}^{{commit}}", timeout=10.0)
    return not err and code == 0


def _dedup_lines(text: str) -> list:
    return [ln.strip() for ln in text.splitlines() if ln.strip()]


def _parse_porcelain_paths(text: str) -> list:
    """Extract paths from `git status --porcelain=v1 --untracked-files=all`
    output. Each line is `XY PATH` (or `XY PATH1 -> PATH2` for a rename/
    copy, where PATH2 is what exists NOW and is the one that matters here).
    A path git had to quote (embedded special characters) arrives wrapped in
    double quotes with C-style escapes inside -- this strips the wrapping
    quotes but does NOT unescape the interior, a deliberate simplification:
    worst case an exotic path fails to intersect anything and this feed
    silently reports one fewer changed file, which is this build item's
    own "report less, never fabricate" default (see module docstring),
    never a crash or a wrong match."""
    paths: list = []
    for ln in text.splitlines():
        if len(ln) < 4:
            continue
        rest = ln[3:]  # "XY " is always exactly 3 characters wide
        if " -> " in rest:
            rest = rest.split(" -> ", 1)[1]
        rest = rest.strip()
        if len(rest) >= 2 and rest[0] == '"' and rest[-1] == '"':
            rest = rest[1:-1]
        if rest:
            paths.append(rest)
    return paths


def changed_since(repo_path: Optional[Union[str, Path]],
                  since_commit: Optional[str]) -> tuple:
    """Files that moved in `repo_path` since `since_commit`, plus the
    current HEAD. Returns (changed_paths, head) -- changed_paths is a
    de-duplicated, sorted list of REPO-RELATIVE, forward-slash paths (see
    module docstring for why this format); head is the current HEAD sha, or
    None when this machine cannot answer at all (see head_commit).

    `since_commit` may be None (no watermark yet -- first look) or a sha
    this clone no longer has (rebase/GC since it was recorded) -- BOTH
    degrade to "no changed files, just record where we are now" rather than
    diffing against something that cannot be proven to have existed (THE-
    LOOP's baseline rule, see module docstring). This is the ONLY branch
    that treats an unusable watermark as equivalent to no watermark; every
    other caller in this codebase that wants "since_commit was bad" to be
    visible should compare the return of `get_watermark` before calling
    this, not infer it from an empty result here.

    Three sources are unioned, because "what moved" means everything this
    checkout can currently see differently than it did last time, not only
    what got committed:
      - `git diff --name-only <since>..HEAD` -- committed movement.
      - `git status --porcelain=v1 --untracked-files=all` -- staged,
        unstaged AND untracked work. Untracked files are included on
        purpose: a file_contains check reading a not-yet-tracked file
        currently answers ABSENT, and the moment that file exists is
        exactly the moment THE-LOOP's git trigger should notice it, same as
        any other move.
    Uncommitted work has no "since" of its own -- `git status` always
    reports the FULL current working-tree delta, so it is unioned in
    unconditionally on every call, first-look or not (there is no baseline
    concept for working-tree state; it is simply asked and reported)."""
    if not repo_path:
        return [], None
    repo = Path(repo_path)
    if not _is_git_repo(repo) or shutil.which("git") is None:
        return [], None

    head = head_commit(repo)
    if head is None:
        return [], None

    changed: set = set()

    if since_commit and _commit_reachable(repo, since_commit):
        code, out, err = _git(repo, "diff", "--name-only", f"{since_commit}..HEAD")
        if not err and code == 0:
            changed.update(_dedup_lines(out))
    # else: no usable watermark -- first look, or a watermark git can no
    # longer resolve. Committed-history movement is silently skipped (the
    # baseline rule); uncommitted/untracked movement below is still asked,
    # since it has no history to be missing in the first place.

    code2, out2, err2 = _git(repo, "status", "--porcelain=v1", "--untracked-files=all")
    if not err2 and code2 == 0:
        changed.update(_parse_porcelain_paths(out2))

    return sorted(changed), head


def get_watermark(conn, lane_id: str) -> Optional[dict]:
    """The last-recorded {"commit", "at", "repo_path"} for `lane_id`, or
    None if this checkout has never been reconciled before -- the ordinary,
    expected shape of a first-ever session-start for a lane. Expects
    `conn.row_factory = sqlite3.Row` (every connection this daemon opens
    sets it -- see get_db() in apps/daemon/engine_daemon.py)."""
    if not lane_id:
        return None
    row = conn.execute(
        "SELECT commit_sha, updated_at, repo_path FROM git_watermarks WHERE lane_id = ?",
        (lane_id,),
    ).fetchone()
    if not row:
        return None
    return {"commit": row["commit_sha"], "at": row["updated_at"], "repo_path": row["repo_path"]}


def set_watermark(conn, lane_id: str, commit: Optional[str],
                  at_iso: Optional[str] = None, repo_path: Optional[str] = None) -> None:
    """Persist `commit` as `lane_id`'s new watermark. A no-op (not an error)
    when `commit` is falsy -- a caller that could not resolve a HEAD this
    time (repo unreachable, git missing) has nothing worth recording, and
    writing a NULL/empty watermark would make the NEXT call's "no usable
    watermark" branch harder to tell apart from "we have looked before and
    there was nothing to compare" -- they must stay distinguishable, so an
    unresolved HEAD simply leaves the previous watermark exactly as it was.

    Commits the transaction itself (mirrors checks_store.py's own
    convention -- see record_result/retire_check/attach -- each of THE-
    LOOP's mutating calls is a short, complete write, never left open across
    a caller-owned boundary)."""
    if not lane_id or not commit:
        return
    at = at_iso or _utcnow_iso()
    conn.execute(
        "INSERT INTO git_watermarks (lane_id, repo_path, commit_sha, updated_at) "
        "VALUES (?, ?, ?, ?) "
        "ON CONFLICT(lane_id) DO UPDATE SET repo_path = excluded.repo_path, "
        "commit_sha = excluded.commit_sha, updated_at = excluded.updated_at",
        (lane_id, repo_path, commit, at),
    )
    conn.commit()
