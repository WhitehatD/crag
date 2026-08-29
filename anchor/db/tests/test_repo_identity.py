#!/usr/bin/env python3
# coding: utf-8
"""db/repo_identity.py -- the repo-anchored path primitive (docs/THE-LOOP.md
§5, "A path is two facts, not one string"). Standalone (no pytest --
mirrors db/tests/test_lane_identity.py's structure).

What is being defended, per section:

  T_ANCHOR_*      anchor_for(): a single-root repo's anchor is stable
                  across repeated calls and computable from any directory
                  inside the working tree, not only its literal top level;
                  a non-git directory and a missing path both return None,
                  never raise.
  T_MULTIROOT_*   A repo with more than one root commit (a monorepo formed
                  by merging separate histories, built here with an
                  orphan branch + `--allow-unrelated-histories` merge)
                  still produces exactly ONE deterministic value: the
                  sorted, joined root-commit list, independent of the
                  order git happens to list them in.
  T_CLONE_*       Two independent clones of the SAME repository compute
                  the IDENTICAL anchor -- the whole point of grounding the
                  value in git's object graph rather than a path.
  T_DECOMPOSE_*   decompose() round-trips a real file's absolute path back
                  to (anchor, relative_path); a path outside `repo_root`,
                  or a `repo_root` that is not itself inside a git
                  repository, returns None rather than a wrong answer; the
                  repository's own top level decomposes to an EMPTY
                  relative_path, not ".".
  T_JOIN_*        End to end through checks_store: the two spellings of one
                  file (absolute, and project-relative) stamp the SAME
                  substrate_fp and both select on the repo-relative path
                  git reports. Two repositories holding a same-named
                  relative file never collide -- and that holds with NO
                  project passed to the selection at all, which is what
                  makes the project-equality guard redundant rather than
                  load-bearing: different repositories have different
                  anchors by construction.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_repo_identity.py
"""
from __future__ import annotations

import shutil
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

DB_DIR = Path(__file__).resolve().parents[1]
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import repo_identity as R  # noqa: E402
import checks_store as S   # noqa: E402
import change_feed as CF   # noqa: E402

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
SCRATCH = Path(tempfile.mkdtemp(prefix="crag_repo_identity_"))


# ---------------------------------------------------------------------------
# git plumbing shared by every test that needs a real repo (mirrors
# db/tests/test_change_feed.py's own helpers).
# ---------------------------------------------------------------------------

def _git_env() -> dict:
    import os
    return {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
            "GIT_COMMITTER_EMAIL": "t@t", "PATH": os.environ.get("PATH", ""),
            "SystemRoot": os.environ.get("SystemRoot", "")}


def g(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True,
                   capture_output=True, env=_git_env())


def g_out(repo: Path, *args: str) -> str:
    p = subprocess.run(["git", "-C", str(repo), *args], check=True,
                       capture_output=True, text=True, env=_git_env())
    return p.stdout


def new_repo(name: str) -> Path:
    repo = SCRATCH / name
    repo.mkdir(parents=True, exist_ok=True)
    g(repo, "init", "-q", "-b", "main")
    return repo


def new_repo_at(path: Path) -> Path:
    """Like new_repo, but at an arbitrary already-existing path -- for
    constructing a repository NESTED inside another one."""
    g(path, "init", "-q", "-b", "main")
    return path


def commit_file(repo: Path, rel_path: str, content: str, message: str) -> str:
    p = repo / rel_path
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(content, encoding="utf-8")
    g(repo, "add", rel_path)
    g(repo, "commit", "-q", "-m", message)
    return g_out(repo, "rev-parse", "HEAD").strip()


# ---------------------------------------------------------------------------
# T_ANCHOR -- anchor_for()
# ---------------------------------------------------------------------------

def run_T_ANCHOR():
    print("\nT_ANCHOR -- anchor_for()")
    check("T_ANCHOR_NONE_INPUT_IS_NONE", R.anchor_for(None) is None)
    check("T_ANCHOR_MISSING_PATH_IS_NONE", R.anchor_for(SCRATCH / "does-not-exist-at-all") is None)

    not_repo = SCRATCH / "not-a-repo"
    not_repo.mkdir(parents=True, exist_ok=True)
    check("T_ANCHOR_NON_REPO_IS_NONE", R.anchor_for(not_repo) is None)

    if not GIT_AVAILABLE:
        skip("T_ANCHOR_REAL_REPO", "git not installed")
        return

    repo = new_repo("anchor-repo")
    check("T_ANCHOR_NO_COMMITS_YET_IS_NONE", R.anchor_for(repo) is None,
          "a freshly-init'd repo with no commits has no root commit to report")

    root_sha = commit_file(repo, "a.txt", "one\n", "feat: seed")
    commit_file(repo, "b.txt", "two\n", "feat: second commit")

    a1 = R.anchor_for(repo)
    check("T_ANCHOR_COMPUTABLE", a1 is not None and a1 == root_sha, f"{a1} vs {root_sha}")

    a2 = R.anchor_for(repo)
    check("T_ANCHOR_STABLE_ACROSS_CALLS", a1 == a2, f"{a1} vs {a2}")

    sub = repo / "nested" / "dir"
    sub.mkdir(parents=True, exist_ok=True)
    a3 = R.anchor_for(sub)
    check("T_ANCHOR_COMPUTABLE_FROM_SUBDIRECTORY", a3 == a1,
          "git resolves the repo upward from any directory inside it")


# ---------------------------------------------------------------------------
# T_MULTIROOT -- a monorepo formed by merging separate histories
# ---------------------------------------------------------------------------

def run_T_MULTIROOT():
    print("\nT_MULTIROOT -- multiple root commits sort-join to one value")
    if not GIT_AVAILABLE:
        skip("T_MULTIROOT_ALL", "git not installed")
        return

    repo = new_repo("multiroot-repo")
    root_a = commit_file(repo, "a.txt", "one\n", "feat: first history's root")

    g(repo, "checkout", "--orphan", "second-history", "-q")
    # An orphan checkout keeps the working tree's files staged from the
    # PREVIOUS branch; clear the index so this commit is a real second root
    # with no content inherited from the first.
    g(repo, "rm", "-rf", "--cached", ".")
    (repo / "a.txt").unlink(missing_ok=True)
    root_b = commit_file(repo, "b.txt", "two\n", "feat: second history's own root")

    g(repo, "checkout", "main", "-q")
    g(repo, "merge", "second-history", "--allow-unrelated-histories", "-q",
      "-m", "merge: combine two independent histories")

    raw = g_out(repo, "rev-list", "--max-parents=0", "HEAD")
    raw_roots = [ln.strip() for ln in raw.splitlines() if ln.strip()]
    check("T_MULTIROOT_TWO_ROOTS_PRESENT", set(raw_roots) == {root_a, root_b},
          f"{raw_roots} vs {{root_a, root_b}}")

    expected = "+".join(sorted(set(raw_roots)))
    got = R.anchor_for(repo)
    check("T_MULTIROOT_ANCHOR_IS_SORTED_JOIN", got == expected, f"{got!r} vs {expected!r}")

    # Determinism regardless of listing order: ask again -- git's own
    # listing order for `rev-list --max-parents=0` is not itself specified
    # to be stable, so a second ask exercises the same sort-then-join path
    # and must land on the identical value.
    got2 = R.anchor_for(repo)
    check("T_MULTIROOT_ANCHOR_STABLE_ACROSS_CALLS", got == got2, f"{got} vs {got2}")


# ---------------------------------------------------------------------------
# T_CLONE -- two clones of the same repo compute the identical anchor
# ---------------------------------------------------------------------------

def run_T_CLONE():
    print("\nT_CLONE -- two independent clones compute the identical anchor")
    if not GIT_AVAILABLE:
        skip("T_CLONE_ALL", "git not installed")
        return

    origin = new_repo("clone-origin")
    commit_file(origin, "a.txt", "one\n", "feat: seed")
    commit_file(origin, "b.txt", "two\n", "feat: second commit")

    clone1 = SCRATCH / "clone-one"
    clone2 = SCRATCH / "clone-two"
    subprocess.run(["git", "clone", "-q", str(origin), str(clone1)],
                   check=True, capture_output=True, env=_git_env())
    subprocess.run(["git", "clone", "-q", str(origin), str(clone2)],
                   check=True, capture_output=True, env=_git_env())

    a_origin = R.anchor_for(origin)
    a1 = R.anchor_for(clone1)
    a2 = R.anchor_for(clone2)
    check("T_CLONE_ANCHORS_MATCH_ORIGIN", a1 == a_origin and a2 == a_origin,
          f"origin={a_origin} clone1={a1} clone2={a2}")
    check("T_CLONE_ANCHORS_MATCH_EACH_OTHER", a1 == a2, f"{a1} vs {a2}")
    check("T_CLONE_ANCHOR_NOT_NONE", a_origin is not None)


# ---------------------------------------------------------------------------
# T_DECOMPOSE -- decompose()
# ---------------------------------------------------------------------------

def run_T_DECOMPOSE():
    print("\nT_DECOMPOSE -- decompose()")
    check("T_DECOMPOSE_EMPTY_ABS_PATH_IS_NONE", R.decompose("", SCRATCH) is None)
    check("T_DECOMPOSE_EMPTY_REPO_ROOT_IS_NONE", R.decompose(SCRATCH / "x", "") is None)

    not_repo = SCRATCH / "decompose-not-a-repo"
    not_repo.mkdir(parents=True, exist_ok=True)
    a_file = not_repo / "a.txt"
    a_file.write_text("x\n", encoding="utf-8")
    check("T_DECOMPOSE_REPO_ROOT_NOT_A_GIT_REPO_IS_NONE",
          R.decompose(a_file, not_repo) is None)

    if not GIT_AVAILABLE:
        skip("T_DECOMPOSE_REAL_REPO", "git not installed")
        return

    repo = new_repo("decompose-repo")
    commit_file(repo, "keep.txt", "unrelated\n", "feat: seed")
    marker = repo / "config" / "settings.toml"
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text("[server]\nport = 8786\n", encoding="utf-8")
    g(repo, "add", "config/settings.toml")
    g(repo, "commit", "-q", "-m", "feat: add settings.toml")

    anchor = R.anchor_for(repo)

    # Round trip: a real file's absolute path, given the repo root as the
    # hint, decomposes to (this repo's anchor, its git-relative path).
    got = R.decompose(marker, repo)
    check("T_DECOMPOSE_ROUND_TRIPS_RELATIVE_PATH",
          got == (anchor, "config/settings.toml"), f"{got} vs ({anchor}, 'config/settings.toml')")

    # `repo_root` need not be the literal top level -- a subdirectory of
    # the same repo resolves upward to the same top level and the same
    # anchor (mirrors the project-root-as-subdirectory case).
    got_from_sub = R.decompose(marker, repo / "config")
    check("T_DECOMPOSE_REPO_ROOT_AS_SUBDIRECTORY_STILL_WORKS",
          got_from_sub == (anchor, "config/settings.toml"), str(got_from_sub))

    # The repository's own top level decomposes to an EMPTY relative_path,
    # not ".": the point is the anchor, not a sub-path.
    got_top = R.decompose(repo, repo)
    check("T_DECOMPOSE_TOP_LEVEL_HAS_EMPTY_RELATIVE_PATH",
          got_top == (anchor, ""), str(got_top))

    # A path in its OWN, DIFFERENT, real repository resolves to THAT
    # repository's anchor, not repo_root's -- decompose trusts abs_path's
    # own location first (see the nested-repository case below); repo_root
    # is a fallback for when abs_path's own parent cannot answer, never an
    # override of what abs_path can prove about itself.
    other_repo = new_repo("decompose-other-repo")
    commit_file(other_repo, "elsewhere.txt", "x\n", "feat: seed")
    other_anchor = R.anchor_for(other_repo)
    got_other = R.decompose(other_repo / "elsewhere.txt", repo)
    check("T_DECOMPOSE_OWN_REPO_WINS_OVER_UNRELATED_REPO_ROOT",
          got_other == (other_anchor, "elsewhere.txt"), str(got_other))

    # A path with no repository ANYWHERE -- not via its own location, not
    # via repo_root's fallback -- is the genuine None case.
    import tempfile as _tf
    bare_dir = Path(_tf.mkdtemp(prefix="crag_repoid_nogit_"))
    (bare_dir / "loose.txt").write_text("x\n", encoding="utf-8")
    got_nowhere = R.decompose(bare_dir / "loose.txt", bare_dir)
    check("T_DECOMPOSE_NO_REPO_ANYWHERE_IS_NONE", got_nowhere is None, str(got_nowhere))

    # A path that simply does not exist on disk still decomposes -- the
    # primitive names WHERE a path sits, not whether it currently exists
    # (a file_contains check on a not-yet-created file must still identify
    # its repo and relative location correctly).
    not_yet = repo / "not_yet_created.txt"
    got_nonexistent = R.decompose(not_yet, repo)
    check("T_DECOMPOSE_NONEXISTENT_FILE_STILL_DECOMPOSES",
          got_nonexistent == (anchor, "not_yet_created.txt"), str(got_nonexistent))

    # A file inside a repository NESTED under a larger one belongs to its
    # OWN repository, never the outer one's -- a submodule, or any checkout
    # living inside another, is a different repository, not a subdirectory.
    outer = new_repo("nesting-outer")
    commit_file(outer, "outer_file.txt", "outer\n", "feat: outer seed")
    nested_dir = outer / "vendor" / "inner"
    nested_dir.mkdir(parents=True)
    inner = new_repo_at(nested_dir)
    commit_file(inner, "inner_file.txt", "inner\n", "feat: inner seed")
    outer_anchor = R.anchor_for(outer)
    inner_anchor = R.anchor_for(inner)
    check("T_NESTED_REPOS_HAVE_DIFFERENT_ANCHORS",
          outer_anchor != inner_anchor and None not in (outer_anchor, inner_anchor),
          f"outer={outer_anchor!r} inner={inner_anchor!r}")
    got_inner_file = R.decompose(inner / "inner_file.txt", outer)
    check("T_DECOMPOSE_NESTED_FILE_GETS_INNER_ANCHOR_NOT_OUTER",
          got_inner_file == (inner_anchor, "inner_file.txt"), str(got_inner_file))
    got_outer_file = R.decompose(outer / "outer_file.txt", outer)
    check("T_DECOMPOSE_OUTER_FILE_UNAFFECTED_BY_NESTING",
          got_outer_file == (outer_anchor, "outer_file.txt"), str(got_outer_file))


# ---------------------------------------------------------------------------
# DB harness -- schema + every migration (mirrors
# db/tests/test_change_feed.py's own build_db()/seed_insight()).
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
# T_JOIN -- end to end through checks_store: the decomposed identity is
# what actually closes the intersection this primitive exists for.
# ---------------------------------------------------------------------------

def run_T_JOIN():
    print("\nT_JOIN -- decomposed substrate_fp closes the git-trigger intersection")
    if not GIT_AVAILABLE:
        skip("T_JOIN_ALL", "git not installed")
        return

    repo = new_repo("join-repo")
    commit_file(repo, "keep.txt", "unrelated\n", "feat: seed")
    marker = repo / "config" / "settings.toml"
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text("[server]\nport = 8786\n", encoding="utf-8")
    g(repo, "add", "config/settings.toml")
    g(repo, "commit", "-q", "-m", "feat: add settings.toml")

    con = build_db()
    project = "join-demo"
    con.execute(
        "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at, source) "
        "VALUES ('sess-join', ?, ?, '2026-08-29T00:00:00+00:00', '2026-08-29T00:00:00+00:00', 'hook')",
        (project, str(repo)),
    )
    con.commit()
    iid = seed_insight(con, project=project)

    # Same file, two spellings: absolute (no project needed to decompose
    # it) and project-relative -- both must stamp the identical
    # substrate_fp, because they name the same place.
    r_abs = S.author(con, iid, [{
        "claim": "does settings.toml (absolute) declare the server port?",
        "kind": "file_contains",
        "spec": {"path": str(marker), "pattern": "port"},
    }])
    r_rel = S.author(con, iid, [{
        "claim": "does settings.toml (project-relative) declare the server port?",
        "kind": "file_contains",
        "spec": {"path": "config/settings.toml", "pattern": "port", "project": project},
    }])
    abs_id = r_abs["accepted"][0]["id"]
    rel_id = r_rel["accepted"][0]["id"]
    fp_abs = con.execute("SELECT substrate_fp FROM checks WHERE id=?", (abs_id,)).fetchone()[0]
    fp_rel = con.execute("SELECT substrate_fp FROM checks WHERE id=?", (rel_id,)).fetchone()[0]
    check("T_JOIN_ABS_AND_REL_STAMP_IDENTICAL_FP", fp_abs == fp_rel, f"{fp_abs!r} vs {fp_rel!r}")
    check("T_JOIN_FP_IS_DECOMPOSED_FORM",
          fp_abs.startswith("file:") and fp_abs.count(":") >= 2 and fp_abs.endswith("config/settings.toml"),
          fp_abs)

    # A DIFFERENT repository, with a file of the SAME relative name, gets a
    # DIFFERENT substrate_fp -- the anchor alone tells them apart, with no
    # project declared on either check at all.
    other_repo = new_repo("join-repo-other")
    other_marker = other_repo / "config" / "settings.toml"
    other_marker.parent.mkdir(parents=True, exist_ok=True)
    other_marker.write_text("[server]\nport = 9999\n", encoding="utf-8")
    g(other_repo, "add", "config/settings.toml")
    g(other_repo, "commit", "-q", "-m", "feat: add settings.toml (other repo)")
    r_other = S.author(con, iid, [{
        "claim": "does the OTHER repo's settings.toml declare a port?",
        "kind": "file_contains",
        "spec": {"path": str(other_marker), "pattern": "port"},
    }])
    other_id = r_other["accepted"][0]["id"]
    fp_other = con.execute("SELECT substrate_fp FROM checks WHERE id=?", (other_id,)).fetchone()[0]
    check("T_JOIN_DIFFERENT_REPO_SAME_RELATIVE_PATH_DIFFERENT_FP",
          fp_other != fp_abs, f"{fp_other!r} vs {fp_abs!r}")

    # The real close: git names what moved SINCE a watermark, the store
    # selects by the decomposed identity, with NO project passed to the
    # selection call.
    watermark = CF.head_commit(repo)
    marker.write_text("[server]\nport = 9000\n", encoding="utf-8")
    g(repo, "add", "config/settings.toml")
    g(repo, "commit", "-q", "-m", "chore: bump port")
    changed, _head = CF.changed_since(repo, watermark)
    check("T_JOIN_GIT_REPORTS_THE_FILE", "config/settings.toml" in changed, str(changed))

    selected = S.for_changed_paths(con, repo, None, changed)
    selected_ids = {r["id"] for r in selected}
    check("T_JOIN_ABS_CHECK_SELECTED_NO_PROJECT_NEEDED", abs_id in selected_ids, str(selected_ids))
    check("T_JOIN_REL_CHECK_SELECTED_NO_PROJECT_NEEDED", rel_id in selected_ids, str(selected_ids))
    check("T_JOIN_OTHER_REPO_CHECK_NOT_SELECTED", other_id not in selected_ids, str(selected_ids))

    con.close()


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main():
    try:
        run_T_ANCHOR()
        run_T_MULTIROOT()
        run_T_CLONE()
        run_T_DECOMPOSE()
        run_T_JOIN()
    finally:
        shutil.rmtree(SCRATCH, ignore_errors=True)

    total = len(PASSES) + len(FAILURES)
    print(f"\n{'=' * 60}")
    print(f"Results: {len(PASSES)}/{total} passed, {len(FAILURES)} failed, {len(SKIPS)} skipped")
    if FAILURES:
        print("\nFailed:")
        for f in FAILURES:
            print(f"  - {f}")
    return 0 if not FAILURES else 1


if __name__ == "__main__":
    sys.exit(main())
