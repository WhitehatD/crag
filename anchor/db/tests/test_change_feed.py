#!/usr/bin/env python3
# coding: utf-8
"""db/change_feed.py + checks_store.for_changed_paths — the git trigger
(docs/THE-LOOP.md §5, build order item 4). Standalone (no pytest — mirrors
db/tests/test_lane_identity.py and db/tests/test_checks_executor.py).

What is being defended, per section:

  T_HEAD_*        head_commit(): a real repo's current sha, matching
                  `git rev-parse HEAD` byte for byte; None (never raise) for
                  a non-repo directory and for a repo with no commits yet.
  T_FIRSTLOOK_*   changed_since() with no prior watermark reports ZERO
                  changed files and the current HEAD -- THE-LOOP's baseline
                  rule ("an epoch is the stretch between absences") applied
                  to commits: a first answer has nothing to compare to.
  T_COMMIT_*      A commit landed between two asks -> changed_since reports
                  EXACTLY the files that commit touched, nothing from
                  before the watermark and nothing untouched.
  T_UNCOMMITTED_* Staged, unstaged AND untracked work are all included, even
                  with no new commit at all.
  T_UNKNOWN_WM_*  A watermark pointing at a sha this clone can no longer
                  resolve (rebase/GC) degrades to first-look — never a
                  diff against a commit that cannot be proven to exist.
  T_NOTREPO_*     A path that is not a git repository produces no feed
                  (None / ([], None)) and never raises.
  T_WATERMARK_*   get_watermark/set_watermark round-trip through a real
                  migrated DB, including the upsert path (a second
                  set_watermark for the same lane updates in place, one
                  row, never two).
  T_SELECT_*      checks_store.for_changed_paths actually selects a check
                  whose declared read surface names a moved file — this is
                  the test that would catch a path-format mismatch between
                  db/change_feed.py's repo-relative output and
                  checks.py's substrate_fp normalization. Covers absolute-
                  path authoring, relative-path authoring (project-scoped,
                  including the cross-project collision guard), a
                  git_history check narrowed by `path`, and the documented
                  scope decision that a git_history check with NO `path`
                  narrowing is never selected by this path alone.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_change_feed.py
"""
from __future__ import annotations

import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[2]
DB_DIR = REPO_ROOT / "db"
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import change_feed as CF     # noqa: E402
import checks_store as S     # noqa: E402

FAILURES: list[str] = []
PASSES: list[str] = []
SKIPS: list[str] = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


def skip(name: str, why: str) -> None:
    SKIPS.append(name)
    print(f"  [-] {name} (skipped: {why})")


GIT_AVAILABLE = shutil.which("git") is not None
SCRATCH = Path(tempfile.mkdtemp(prefix="crag_change_feed_"))


# ---------------------------------------------------------------------------
# git plumbing shared by every test that needs a real repo (mirrors
# test_checks_executor.py's run_T_GIT helper exactly).
# ---------------------------------------------------------------------------

def _git_env() -> dict:
    return {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
            "GIT_COMMITTER_EMAIL": "t@t", "PATH": os.environ.get("PATH", ""),
            "SystemRoot": os.environ.get("SystemRoot", "")}


def g(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True,
                   capture_output=True, env=_git_env())


def new_repo(name: str) -> Path:
    repo = SCRATCH / name
    repo.mkdir(parents=True, exist_ok=True)
    g(repo, "init", "-q")
    return repo


def commit_file(repo: Path, rel_path: str, content: str, message: str) -> str:
    """Write `rel_path` (creating parent dirs), stage it, commit, return the
    new HEAD sha (via `git rev-parse HEAD`, independent of change_feed
    itself — a test must not validate a module against its own output)."""
    p = repo / rel_path
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(content, encoding="utf-8")
    g(repo, "add", rel_path)
    g(repo, "commit", "-q", "-m", message)
    out = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD"],
                         check=True, capture_output=True, text=True, env=_git_env())
    return out.stdout.strip()


# ---------------------------------------------------------------------------
# T_HEAD — head_commit()
# ---------------------------------------------------------------------------

def run_T_HEAD():
    print("\nT_HEAD — head_commit()")
    if not GIT_AVAILABLE:
        skip("T_HEAD_ALL", "git not installed")
        return

    not_repo = SCRATCH / "not-a-repo"
    not_repo.mkdir(parents=True, exist_ok=True)
    check("T_HEAD_NON_REPO_IS_NONE", CF.head_commit(not_repo) is None)
    check("T_HEAD_MISSING_PATH_IS_NONE", CF.head_commit(SCRATCH / "does-not-exist-at-all") is None)
    check("T_HEAD_NONE_INPUT_IS_NONE", CF.head_commit(None) is None)

    repo = new_repo("head-repo")
    check("T_HEAD_NO_COMMITS_YET_IS_NONE", CF.head_commit(repo) is None,
          "a freshly-init'd repo with no commits has no HEAD to report")

    sha = commit_file(repo, "a.txt", "one\n", "feat: first commit")
    got = CF.head_commit(repo)
    check("T_HEAD_MATCHES_REV_PARSE", got == sha, f"{got} vs {sha}")


# ---------------------------------------------------------------------------
# T_FIRSTLOOK — no prior watermark reports zero changed files
# ---------------------------------------------------------------------------

def run_T_FIRSTLOOK():
    print("\nT_FIRSTLOOK — first look reports zero and records HEAD")
    if not GIT_AVAILABLE:
        skip("T_FIRSTLOOK_ALL", "git not installed")
        return

    repo = new_repo("firstlook-repo")
    sha = commit_file(repo, "a.txt", "one\n", "feat: seed")
    commit_file(repo, "b.txt", "two\n", "feat: second commit — should NOT appear")

    changed, head = CF.changed_since(repo, None)
    check("T_FIRSTLOOK_NO_CHANGED_FILES", changed == [], str(changed))
    check("T_FIRSTLOOK_HEAD_IS_CURRENT", head is not None and head != sha, head)


# ---------------------------------------------------------------------------
# T_COMMIT — a commit between two asks reports exactly the files it touched
# ---------------------------------------------------------------------------

def run_T_COMMIT():
    print("\nT_COMMIT — a commit reports exactly the files it touched")
    if not GIT_AVAILABLE:
        skip("T_COMMIT_ALL", "git not installed")
        return

    repo = new_repo("commit-repo")
    sha1 = commit_file(repo, "unrelated.txt", "noise\n", "feat: baseline noise")
    sha2 = commit_file(repo, "src/touched.py", "print(1)\n", "feat: add touched.py")

    changed, head = CF.changed_since(repo, sha1)
    check("T_COMMIT_HEAD_IS_SHA2", head == sha2, f"{head} vs {sha2}")
    check("T_COMMIT_ONLY_TOUCHED_FILE", changed == ["src/touched.py"], str(changed))

    # Asking again with the NEW watermark (sha2) and nothing having moved
    # since reports nothing — not the file that was already accounted for.
    changed2, head2 = CF.changed_since(repo, sha2)
    check("T_COMMIT_QUIET_AFTER_ADVANCING", changed2 == [] and head2 == sha2,
          f"{changed2} / {head2}")


# ---------------------------------------------------------------------------
# T_UNCOMMITTED — staged, unstaged and untracked are all included
# ---------------------------------------------------------------------------

def run_T_UNCOMMITTED():
    print("\nT_UNCOMMITTED — staged + unstaged + untracked, with no new commit")
    if not GIT_AVAILABLE:
        skip("T_UNCOMMITTED_ALL", "git not installed")
        return

    repo = new_repo("uncommitted-repo")
    sha = commit_file(repo, "tracked.txt", "v1\n", "feat: seed")

    # Unstaged modification.
    (repo / "tracked.txt").write_text("v2 — modified, not committed\n", encoding="utf-8")
    # Untracked new file.
    (repo / "brand_new.txt").write_text("nobody has seen this yet\n", encoding="utf-8")
    # Staged new file.
    (repo / "staged.txt").write_text("staged but not committed\n", encoding="utf-8")
    g(repo, "add", "staged.txt")

    changed, head = CF.changed_since(repo, sha)
    check("T_UNCOMMITTED_HEAD_UNCHANGED", head == sha,
          "no new commit landed, so HEAD must not have moved")
    check("T_UNCOMMITTED_TRACKED_MODIFICATION_SEEN", "tracked.txt" in changed, str(changed))
    check("T_UNCOMMITTED_UNTRACKED_SEEN", "brand_new.txt" in changed, str(changed))
    check("T_UNCOMMITTED_STAGED_SEEN", "staged.txt" in changed, str(changed))

    # REGRESSION PIN (found live, exercising this module end to end against
    # a real daemon build): `git status --porcelain`'s fixed-width "XY "
    # column means an UNSTAGED MODIFICATION's line starts with a literal
    # leading space (" M path"). A naive `.strip()` of the whole combined
    # command output (the shape checks._run_argv's own contract uses,
    # correctly, for every OTHER caller in this codebase) eats exactly that
    # leading space when such a line is first/only in the output, silently
    # truncating "stack.toml" into "tack.toml". A repo with EXACTLY ONE
    # unstaged modification and nothing else pins this: there is no other
    # line whose ordering could accidentally hide the bug the way three
    # mixed changes (alphabetically "brand_new.txt" sorting first, whose
    # "??" prefix carries no leading space to strip) did the first time this
    # was exercised end to end and this exact bug slipped past the mixed
    # case above.
    solo_repo = new_repo("uncommitted-solo-repo")
    solo_sha = commit_file(solo_repo, "stack.toml", "[daemon]\nport = 8786\n", "feat: seed")
    (solo_repo / "stack.toml").write_text("[daemon]\nport = 9000\n", encoding="utf-8")
    solo_changed, solo_head = CF.changed_since(solo_repo, solo_sha)
    check("T_UNCOMMITTED_SOLO_MODIFICATION_NOT_TRUNCATED",
          solo_changed == ["stack.toml"], str(solo_changed))
    check("T_UNCOMMITTED_SOLO_HEAD_UNCHANGED", solo_head == solo_sha)


# ---------------------------------------------------------------------------
# T_UNKNOWN_WM — a watermark git can no longer resolve degrades to first look
# ---------------------------------------------------------------------------

def run_T_UNKNOWN_WM():
    print("\nT_UNKNOWN_WM — an unresolvable watermark degrades, never explodes")
    if not GIT_AVAILABLE:
        skip("T_UNKNOWN_WM_ALL", "git not installed")
        return

    repo = new_repo("unknown-wm-repo")
    commit_file(repo, "a.txt", "one\n", "feat: seed")
    commit_file(repo, "b.txt", "two\n", "feat: second — must NOT leak into the diff")

    garbage_sha = "0123456789abcdef0123456789abcdef01234567"
    changed, head = CF.changed_since(repo, garbage_sha)
    check("T_UNKNOWN_WM_NO_CRASH_AND_NO_FILES", changed == [], str(changed))
    check("T_UNKNOWN_WM_HEAD_STILL_REPORTED", head is not None, head)


# ---------------------------------------------------------------------------
# T_NOTREPO — a non-git path produces no feed, silently
# ---------------------------------------------------------------------------

def run_T_NOTREPO():
    print("\nT_NOTREPO — a non-git path produces no feed, never an exception")
    plain_dir = SCRATCH / "just-a-directory"
    plain_dir.mkdir(parents=True, exist_ok=True)
    (plain_dir / "file.txt").write_text("hello\n", encoding="utf-8")

    raised = False
    try:
        changed, head = CF.changed_since(plain_dir, None)
    except Exception as exc:  # pragma: no cover — must never happen
        raised = True
        changed, head = None, None
        print(f"    (unexpected exception: {exc})")
    check("T_NOTREPO_NO_RAISE", not raised)
    check("T_NOTREPO_EMPTY_FEED", changed == [] and head is None, f"{changed} / {head}")

    check("T_NOTREPO_HEAD_COMMIT_ALSO_NONE", CF.head_commit(plain_dir) is None)

    missing = SCRATCH / "does-not-exist-either"
    changed2, head2 = CF.changed_since(missing, "deadbeef")
    check("T_NOTREPO_MISSING_PATH_EMPTY_FEED", changed2 == [] and head2 is None,
          f"{changed2} / {head2}")


# ---------------------------------------------------------------------------
# DB harness — schema + every migration, exactly as CI bootstraps its
# fixture (mirrors test_lane_identity.py's build_db()).
# ---------------------------------------------------------------------------

def build_db() -> sqlite3.Connection:
    con = sqlite3.connect(":memory:")
    con.row_factory = sqlite3.Row
    con.executescript((DB_DIR / "schema.sql").read_text(encoding="utf-8"))
    for m in sorted((DB_DIR / "migrations").glob("*.sql")):
        try:
            con.executescript(m.read_text(encoding="utf-8"))
        except sqlite3.OperationalError as exc:
            if "duplicate column" not in str(exc):
                raise
    return con


def seed_insight(con: sqlite3.Connection, project=None, content: str = "an insight") -> int:
    con.execute(
        "INSERT INTO insights (project, type, content, tags, created_at, updated_at) "
        "VALUES (?, 'gotcha', ?, '', '2026-08-29T00:00:00+00:00', '2026-08-29T00:00:00+00:00')",
        (project, content),
    )
    con.commit()
    return con.execute("SELECT last_insert_rowid() AS i").fetchone()["i"]


# ---------------------------------------------------------------------------
# T_WATERMARK — get/set round-trip through a real migrated DB
# ---------------------------------------------------------------------------

def run_T_WATERMARK():
    print("\nT_WATERMARK — get_watermark/set_watermark round-trip + upsert")
    con = build_db()

    check("T_WATERMARK_ABSENT_IS_NONE", CF.get_watermark(con, "lane-never-seen") is None)

    CF.set_watermark(con, "lane-a", "sha-one", at_iso="2026-08-29T00:00:00+00:00",
                     repo_path="D:/some/repo")
    wm = CF.get_watermark(con, "lane-a")
    check("T_WATERMARK_ROUNDTRIP",
          wm is not None and wm["commit"] == "sha-one" and wm["repo_path"] == "D:/some/repo",
          str(wm))

    # A second lane's watermark is independent.
    CF.set_watermark(con, "lane-b", "sha-other", at_iso="2026-08-29T00:00:01+00:00")
    wm_b = CF.get_watermark(con, "lane-b")
    check("T_WATERMARK_LANES_INDEPENDENT",
          wm_b is not None and wm_b["commit"] == "sha-other", str(wm_b))
    check("T_WATERMARK_LANE_A_UNCHANGED", CF.get_watermark(con, "lane-a")["commit"] == "sha-one")

    # Upsert: a second set_watermark for the SAME lane updates in place —
    # one row, never two, and the NEW commit wins.
    CF.set_watermark(con, "lane-a", "sha-two", at_iso="2026-08-29T01:00:00+00:00")
    n = con.execute("SELECT COUNT(*) AS n FROM git_watermarks WHERE lane_id = 'lane-a'").fetchone()["n"]
    check("T_WATERMARK_UPSERT_ONE_ROW", n == 1, str(n))
    wm2 = CF.get_watermark(con, "lane-a")
    check("T_WATERMARK_UPSERT_NEW_COMMIT_WINS", wm2["commit"] == "sha-two", str(wm2))

    # A falsy commit is a no-op — never overwrites a real watermark with
    # nothing, and never raises.
    CF.set_watermark(con, "lane-a", None)
    check("T_WATERMARK_NOOP_ON_FALSY_COMMIT", CF.get_watermark(con, "lane-a")["commit"] == "sha-two")

    con.close()


# ---------------------------------------------------------------------------
# T_SELECT — checks_store.for_changed_paths actually selects the right
# checks. This is THE regression guard on a path-format mismatch: if
# db/change_feed.py's repo-relative output and checks.py's substrate_fp
# normalization ever disagree, every assertion below fails at once instead
# of the feed just silently never intersecting anything.
# ---------------------------------------------------------------------------

def run_T_SELECT():
    print("\nT_SELECT — the intersection actually selects a moved check")
    if not GIT_AVAILABLE:
        skip("T_SELECT_ALL", "git not installed")
        return

    repo = new_repo("select-repo")
    commit_file(repo, "keep.txt", "unrelated\n", "feat: seed")
    marker_abs = repo / "config" / "settings.toml"
    marker_abs.parent.mkdir(parents=True, exist_ok=True)
    marker_abs.write_text("[server]\nport = 8786\n", encoding="utf-8")
    g(repo, "add", "config/settings.toml")
    g(repo, "commit", "-q", "-m", "feat: add settings.toml")

    con = build_db()
    project = "select-demo"
    iid = seed_insight(con, project=project)

    # 1. Absolute-path check — matches regardless of declared project.
    r_abs = S.author(con, iid, [{
        "claim": "does settings.toml declare the server port?",
        "kind": "file_contains",
        "spec": {"path": str(marker_abs), "pattern": "port"},
    }])
    check("T_SELECT_ABS_CHECK_ACCEPTED", len(r_abs["accepted"]) == 1, str(r_abs))
    abs_check_id = r_abs["accepted"][0]["id"]

    # 2. Relative-path check, scoped to THIS project — matches only within
    #    its own project.
    r_rel = S.author(con, iid, [{
        "claim": "does the relative settings path still mention port?",
        "kind": "file_contains",
        "spec": {"path": "config/settings.toml", "pattern": "port", "project": project},
    }])
    check("T_SELECT_REL_CHECK_ACCEPTED", len(r_rel["accepted"]) == 1, str(r_rel))
    rel_check_id = r_rel["accepted"][0]["id"]

    # 3. Relative-path check under a DIFFERENT project, same relative name —
    #    must never be pulled in by THIS project's reconciliation (the
    #    cross-project collision guard for_changed_paths' docstring names).
    other_iid = seed_insight(con, project="a-different-project")
    r_rel_other = S.author(con, other_iid, [{
        "claim": "unrelated project's own settings.toml check",
        "kind": "file_contains",
        "spec": {"path": "config/settings.toml", "pattern": "port", "project": "a-different-project"},
    }])
    check("T_SELECT_OTHER_PROJECT_CHECK_ACCEPTED", len(r_rel_other["accepted"]) == 1, str(r_rel_other))
    other_check_id = r_rel_other["accepted"][0]["id"]

    # 4. git_history check NARROWED to the same path — must be selected.
    r_git_narrow = S.author(con, iid, [{
        "claim": "has settings.toml's history ever mentioned 'add settings'?",
        "kind": "git_history",
        "spec": {"repo": str(repo), "path": "config/settings.toml", "matches": "settings"},
    }])
    check("T_SELECT_GIT_NARROW_ACCEPTED", len(r_git_narrow["accepted"]) == 1, str(r_git_narrow))
    git_narrow_id = r_git_narrow["accepted"][0]["id"]

    # 5. git_history check with NO path narrowing — deliberately never
    #    selected by this path-based intersection alone (see
    #    for_changed_paths' own docstring for why).
    r_git_wide = S.author(con, iid, [{
        "claim": "has anything ever been committed matching 'feat:'?",
        "kind": "git_history",
        "spec": {"repo": str(repo), "matches": "feat:"},
    }])
    check("T_SELECT_GIT_WIDE_ACCEPTED", len(r_git_wide["accepted"]) == 1, str(r_git_wide))
    git_wide_id = r_git_wide["accepted"][0]["id"]

    # A check on a file that never moved — must never be selected.
    untouched = repo / "keep.txt"
    r_untouched = S.author(con, iid, [{
        "claim": "does keep.txt still say unrelated?",
        "kind": "file_contains",
        "spec": {"path": str(untouched), "pattern": "unrelated"},
    }])
    untouched_id = r_untouched["accepted"][0]["id"]

    changed_paths = ["config/settings.toml"]
    selected = S.for_changed_paths(con, repo, project, changed_paths)
    selected_ids = {r["id"] for r in selected}

    check("T_SELECT_ABS_PATH_CHECK_SELECTED", abs_check_id in selected_ids, str(selected_ids))
    check("T_SELECT_REL_PATH_CHECK_SELECTED", rel_check_id in selected_ids, str(selected_ids))
    check("T_SELECT_OTHER_PROJECT_NOT_SELECTED", other_check_id not in selected_ids, str(selected_ids))
    check("T_SELECT_GIT_NARROW_SELECTED", git_narrow_id in selected_ids, str(selected_ids))
    check("T_SELECT_GIT_WIDE_NOT_SELECTED", git_wide_id not in selected_ids, str(selected_ids))
    check("T_SELECT_UNTOUCHED_FILE_NOT_SELECTED", untouched_id not in selected_ids, str(selected_ids))

    # Empty changed_paths -> empty selection, no exception, no accidental
    # "everything matches" default.
    check("T_SELECT_EMPTY_CHANGED_PATHS_EMPTY", S.for_changed_paths(con, repo, project, []) == [])

    con.close()


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main():
    try:
        run_T_HEAD()
        run_T_FIRSTLOOK()
        run_T_COMMIT()
        run_T_UNCOMMITTED()
        run_T_UNKNOWN_WM()
        run_T_NOTREPO()
        run_T_WATERMARK()
        run_T_SELECT()
    finally:
        shutil.rmtree(SCRATCH, ignore_errors=True)

    total = len(PASSES) + len(FAILURES)
    print(f"\n{'=' * 60}")
    print(f"Results: {len(PASSES)}/{total} passed, {len(FAILURES)} failed, {len(SKIPS)} skipped")
    if FAILURES:
        print("\nFailed:")
        for f in FAILURES:
            print(f"  - {f}")
        sys.exit(1)
    print("All tests passed.")
    sys.exit(0)


if __name__ == "__main__":
    main()
