#!/usr/bin/env python3
# coding: utf-8
"""db/checks.py — reader test suite (docs/THE-LOOP.md, frozen at 1de6dc0).

Standalone (no pytest — mirrors db/tests/test_write_gate.py).

What is being defended, per section:

  T_FILE_*      file_contains: matching lines, empty reply on no match (never
                ABSENT), a missing file IS absent -> gone. The absent target
                and an empty reply MUST NOT collapse into one signal — one
                means "gone", the other means "read it, nothing matched".
  T_CONFIG_*    config_key over json/toml/env; a missing key OR a missing
                file both collapse to ABSENT (gone); an unparseable file is
                UNREACHABLE (no representation obtained), never ABSENT.
  T_PORT_*      port: open/closed are BOTH a definitive REPLY (a refusal is
                an observation); DNS failure is UNREACHABLE.
  T_HTTP_*      http: GET-only at authoring; a 403/500 WITH a body is REPLY
                (§4 is explicit); refused/DNS/timeout is UNREACHABLE.
  T_GIT_*       git_history: reader-built argv, matching lines, an absent
                rev/path in an existing repo is ABSENT; an absent repo is
                UNREACHABLE ("a repo you do not have can never answer here").
  T_CMD_*       command_output: crag never executes this argv, structurally
                (THE-LOOP §4/§11 — "running is the agent's"). The old
                binary allowlist + per-binary flag screens are GONE (there
                is nothing left for them to protect); only argv SHAPE is
                validated at authoring (non-empty list, no control chars).
                run_check() always returns UNREACHABLE with an honest
                reason, for every binary and every trust level alike.
  T_SCOPE_*     host_scope mismatch yields UNREACHABLE, never ABSENT. Every
                command_output check yields UNREACHABLE identically whether
                trust='local' or 'imported' — trust no longer distinguishes
                anything for this kind (crag executes neither).
  T_SCRUB_*     a reply matching a live-credential pattern is replaced before
                it can land in the corpus.
  T_CACHE_*     substrate_cache dedup: N checks sharing one substrate cost
                one read, and each still gets its OWN correct reply — the
                cache holds the raw read, never a reply, so a shared read
                must never collapse two different checks into one answer.
  T_CANON_*     canonical()'s two rules.
  T_DERIVE_*    derive_state()'s six-state tree.
  T_JUDGED_*    a judged check is stored, never run without a model key.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_checks_executor.py
"""
from __future__ import annotations

import http.server
import json
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

DB_DIR = Path(__file__).resolve().parents[1]
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import checks  # noqa: E402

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


def run(kind, spec, **kw):
    v = checks.validate_spec(kind, spec)
    if not v.ok:
        raise AssertionError(f"spec unexpectedly invalid: {v.reason}")
    return checks.run_check(kind, v.normalized, **kw)


TMP = Path(tempfile.mkdtemp(prefix="crag_checks_"))


# ---------------------------------------------------------------------------
# file_contains
# ---------------------------------------------------------------------------

def run_T_FILE():
    print("\nT_FILE — file_contains")
    marker = TMP / "marker.txt"
    marker.write_text("alpha\nthe daemon binds 8786 on loopback\nomega\n", encoding="utf-8")

    r = run("file_contains", {"path": str(marker), "pattern": "binds 8786"})
    check("T_FILE_REPLY_IS_CONTENT_ONLY_NO_LINE_PREFIX",
          r.outcome == "REPLY" and r.reply == "the daemon binds 8786 on loopback",
          f"{r.outcome}/{r.reply!r}")
    check("T_FILE_LOCATIONS_CARRIES_THE_LINE_NUMBER",
          r.locations == [{"line": 2}], repr(r.locations))

    # Regression: a line number is a receipt, not content -- inserting a line
    # ABOVE the match must move `locations`, never `reply`, and must not
    # manufacture a diff against the ORIGINAL reply text (the same class of
    # bug fixed for git_history's log mode, one rung less obviously: a file
    # line number is real and stable, unlike a git-log row's position, but
    # it still is not the answer). Confirmed live the same night this was
    # built (check #48 on /notices, twice in twenty minutes).
    marker.write_text("prefix\nalpha\nthe daemon binds 8786 on loopback\nomega\n", encoding="utf-8")
    r2 = run("file_contains", {"path": str(marker), "pattern": "binds 8786"})
    check("T_FILE_REPLY_STABLE_WHEN_MATCH_SHIFTS_DOWN",
          r2.reply == r.reply, f"before={r.reply!r} after={r2.reply!r}")
    check("T_FILE_LOCATIONS_TRACKS_THE_SHIFT",
          r2.locations == [{"line": 3}], repr(r2.locations))

    r = run("file_contains", {"path": str(marker), "pattern": "NOT_IN_FILE_XYZ"})
    check("T_FILE_NO_MATCH_IS_EMPTY_REPLY", r.outcome == "REPLY" and r.reply == "",
          f"{r.outcome}/{r.reply!r} — an empty reply is valid, never a failure")

    r = run("file_contains", {"path": str(TMP / "absent.txt"), "pattern": "x"})
    check("T_FILE_ABSENT_IS_GONE", r.outcome == "ABSENT" and r.reply is None,
          f"{r.outcome}/{r.reply!r}")

    r = run("file_contains", {"path": str(marker), "pattern": r"binds \d+", "mode": "regex"})
    check("T_FILE_REGEX", r.outcome == "REPLY" and "binds 8786" in r.reply, r.reply)

    v = checks.validate_spec("file_contains", {"path": str(marker)})
    check("T_FILE_NO_PATTERN_REJECTED", not v.ok and "criterion" in (v.reason or ""), v.reason)

    v = checks.validate_spec("file_contains", {"path": str(marker), "pattern": "([bad", "mode": "regex"})
    check("T_FILE_BAD_REGEX_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("file_contains", {"path": str(marker), "pattern": "_private_thing"})
    check("T_FILE_SPELLING_ADVISORY", v.ok and any("private symbol" in a for a in v.advisories),
          str(v.advisories))

    v = checks.validate_spec("file_contains", {"path": str(marker), "pattern": "x", "expect": "present"})
    check("T_FILE_EXPECT_DROPPED_AND_ADVISED",
          v.ok and "expect" not in v.normalized and any("is ignored" in a for a in v.advisories),
          f"{v.normalized} {v.advisories}")

    # Many matches: first 20, then a "(+N more)" marker.
    many = TMP / "many.txt"
    many.write_text("\n".join(f"hit {i}" for i in range(25)) + "\n", encoding="utf-8")
    r = run("file_contains", {"path": str(many), "pattern": "hit"})
    check("T_FILE_CAPS_AT_20_PLUS_MARKER",
          r.reply.count("\n") == 20 and r.reply.endswith("(+5 more)"), r.reply)


# ---------------------------------------------------------------------------
# config_key
# ---------------------------------------------------------------------------

def run_T_CONFIG():
    print("\nT_CONFIG — config_key")
    j = TMP / "cfg.json"
    j.write_text(json.dumps({"server": {"port": 8786, "host": "127.0.0.1"}}), encoding="utf-8")

    r = run("config_key", {"path": str(j), "key": "server.port"})
    check("T_CONFIG_JSON_VALUE", r.outcome == "REPLY" and r.reply == "8786",
          f"{r.outcome} {r.reply!r}")

    r = run("config_key", {"path": str(j), "key": "server"})
    check("T_CONFIG_STRUCTURED_VALUE_IS_JSON",
          r.outcome == "REPLY" and json.loads(r.reply) == {"host": "127.0.0.1", "port": 8786},
          f"{r.outcome} {r.reply!r}")

    r = run("config_key", {"path": str(j), "key": "server.tls"})
    check("T_CONFIG_MISSING_KEY_IS_ABSENT", r.outcome == "ABSENT", r.outcome)

    r = run("config_key", {"path": str(TMP / "nope.json"), "key": "a"})
    check("T_CONFIG_MISSING_FILE_IS_ALSO_ABSENT", r.outcome == "ABSENT", r.outcome)

    t = TMP / "cfg.toml"
    t.write_text('[paths]\nanchor_launcher = "x/y.ps1"\n', encoding="utf-8")
    r = run("config_key", {"path": str(t), "key": "paths.anchor_launcher"})
    check("T_CONFIG_TOML_VALUE", r.outcome == "REPLY" and r.reply == "x/y.ps1",
          f"{r.outcome} {r.reply!r}")

    e = TMP / ".env"
    e.write_text("CRAG_ANCHOR_LEGACY_CLAIM_LAYER=0\n", encoding="utf-8")
    r = run("config_key", {"path": str(e), "key": "CRAG_ANCHOR_LEGACY_CLAIM_LAYER"})
    check("T_CONFIG_ENV_VALUE", r.outcome == "REPLY" and r.reply == "0", f"{r.outcome} {r.reply!r}")

    bad = TMP / "broken.json"
    bad.write_text("{not json", encoding="utf-8")
    r = run("config_key", {"path": str(bad), "key": "a"})
    check("T_CONFIG_UNPARSEABLE_IS_UNREACHABLE",
          r.outcome == "UNREACHABLE",
          f"{r.outcome} — a check that could not read the document must never claim absence")

    v = checks.validate_spec("config_key", {"path": str(j), "key": "server.port", "expect": "equals", "value": "8786"})
    check("T_CONFIG_EXPECT_AND_VALUE_DROPPED",
          v.ok and "expect" not in v.normalized and "value" not in v.normalized, str(v.normalized))


# ---------------------------------------------------------------------------
# port
# ---------------------------------------------------------------------------

def _free_port() -> int:
    """A port nothing is listening on. Bound and released so the OS considers
    it unused — never a port that just had a live socket, which can sit in a
    state where SYNs are dropped instead of refused."""
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def run_T_PORT():
    print("\nT_PORT — port")
    lst = socket.socket()
    lst.bind(("127.0.0.1", 0))
    lst.listen(8)
    port = lst.getsockname()[1]
    stop = threading.Event()

    def _accept_loop():
        lst.settimeout(0.2)
        while not stop.is_set():
            try:
                lst.accept()[0].close()
            except (socket.timeout, OSError):
                continue

    th = threading.Thread(target=_accept_loop, daemon=True)
    th.start()
    try:
        r = run("port", {"host": "127.0.0.1", "port": port})
        check("T_PORT_OPEN_IS_REPLY", r.outcome == "REPLY" and r.reply == "open",
              f"{r.outcome} {r.reply!r}")
    finally:
        stop.set()
        th.join(timeout=2)
        lst.close()

    # Windows takes ~2s to RST a loopback SYN, so a generous budget lets the
    # refusal land instead of timing out first. The distinction under test
    # is refusal-vs-silence, not the clock.
    r = run("port", {"host": "127.0.0.1", "port": _free_port(), "timeout_s": 8})
    check("T_PORT_CLOSED_IS_ALSO_A_DEFINITIVE_REPLY",
          r.outcome == "REPLY" and r.reply == "closed",
          f"{r.outcome} {r.reply!r} — a refusal is evidence: the host answered")

    r = run("port", {"host": "crag-no-such-host.invalid", "port": 80, "timeout_s": 2})
    check("T_PORT_DNS_IS_UNREACHABLE", r.outcome == "UNREACHABLE",
          f"{r.outcome} — a name that does not resolve here is not evidence")

    v = checks.validate_spec("port", {"host": "127.0.0.1", "port": 8786, "expect": "open"})
    check("T_PORT_EXPECT_DROPPED", v.ok and "expect" not in v.normalized, str(v.normalized))


# ---------------------------------------------------------------------------
# http
# ---------------------------------------------------------------------------

class _Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/error":
            body = b'{"error":"forbidden"}'
            self.send_response(403)
        else:
            body = b'{"status":"ok","service":"crag-test"}'
            self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):  # noqa: N802
        pass


def run_T_HTTP():
    print("\nT_HTTP — http")
    srv = http.server.HTTPServer(("127.0.0.1", 0), _Handler)
    port = srv.server_address[1]
    th = threading.Thread(target=srv.serve_forever, daemon=True)
    th.start()
    try:
        url = f"http://127.0.0.1:{port}/health"
        r = run("http", {"url": url})
        check("T_HTTP_REPLY_SHAPE", r.outcome == "REPLY" and r.reply.startswith("200\n"),
              f"{r.outcome} {r.reply!r}")
        check("T_HTTP_BODY_IN_REPLY", '"status":"ok"' in r.reply, r.reply)

        # §4 is explicit: an application error WITH a body is REPLY, not a
        # failure to observe — the server answered.
        r = run("http", {"url": f"http://127.0.0.1:{port}/error"})
        check("T_HTTP_403_WITH_BODY_IS_REPLY",
              r.outcome == "REPLY" and r.reply.startswith("403\n") and "forbidden" in r.reply,
              f"{r.outcome} {r.reply!r}")
    finally:
        srv.shutdown()
        srv.server_close()

    r = run("http", {"url": f"http://127.0.0.1:{_free_port()}/health", "timeout_s": 8})
    check("T_HTTP_REFUSED_IS_UNREACHABLE", r.outcome == "UNREACHABLE",
          f"{r.outcome} — unlike `port`, there is no HTTP representation when the "
          "transport never completed")

    r = run("http", {"url": "http://crag-no-such-host.invalid/", "timeout_s": 2})
    check("T_HTTP_DNS_IS_UNREACHABLE", r.outcome == "UNREACHABLE", r.outcome)

    v = checks.validate_spec("http", {"url": "http://x.test/", "method": "POST"})
    check("T_HTTP_GET_ONLY", not v.ok and "GET-only" in (v.reason or ""), v.reason)

    v = checks.validate_spec("http", {"url": "ftp://x.test/"})
    check("T_HTTP_SCHEME_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("http", {"url": "http://x.test/", "expect_status": 200,
                                      "body_matches": "ok"})
    check("T_HTTP_EXPECTATION_FIELDS_DROPPED",
          v.ok and "expect_status" not in v.normalized and "body_matches" not in v.normalized,
          str(v.normalized))


# ---------------------------------------------------------------------------
# git_history
# ---------------------------------------------------------------------------

def run_T_GIT():
    print("\nT_GIT — git_history")
    if shutil.which("git") is None:
        skip("T_GIT_ALL", "git not installed")
        return
    repo = TMP / "repo"
    repo.mkdir()
    env = {"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
           "GIT_COMMITTER_EMAIL": "t@t", "PATH": __import__("os").environ.get("PATH", ""),
           "SystemRoot": __import__("os").environ.get("SystemRoot", "")}

    def g(*args):
        subprocess.run(["git", "-C", str(repo), *args], check=True,
                       capture_output=True, env=env)

    g("init", "-q")
    (repo / "a.txt").write_text("one\n", encoding="utf-8")
    g("add", "a.txt")
    g("commit", "-q", "-m", "feat: add the marker contract")

    r = run("git_history", {"repo": str(repo), "matches": "marker contract"})
    check("T_GIT_LOG_MATCH_IN_REPLY",
          r.outcome == "REPLY" and "marker contract" in r.reply, f"{r.outcome} {r.reply!r}")

    r = run("git_history", {"repo": str(repo), "matches": "ZZZ_NEVER_COMMITTED"})
    check("T_GIT_LOG_NO_MATCH_IS_EMPTY_REPLY", r.outcome == "REPLY" and r.reply == "",
          f"{r.outcome} {r.reply!r}")

    # Regression (insight #4784, live bug found 2026-08-28): the matched
    # commit's POSITION in `git log`'s output is not a line number -- it
    # shifts by one for every new commit landed since, even though the
    # matched content never moved. A log-mode reply must therefore carry no
    # positional prefix at all, and stay byte-identical after unrelated
    # commits land on top.
    r = run("git_history", {"repo": str(repo), "matches": "marker contract"})
    reply_before_shift = r.reply
    check("T_GIT_LOG_REPLY_HAS_NO_LINE_PREFIX",
          re.match(r"^\d+:", reply_before_shift) is None, repr(reply_before_shift))
    (repo / "b.txt").write_text("two\n", encoding="utf-8")
    g("add", "b.txt")
    g("commit", "-q", "-m", "chore: unrelated commit shifting log position")
    r = run("git_history", {"repo": str(repo), "matches": "marker contract"})
    check("T_GIT_LOG_REPLY_STABLE_ACROSS_POSITION_SHIFT",
          r.reply == reply_before_shift, f"before={reply_before_shift!r} after={r.reply!r}")

    r = run("git_history", {"repo": str(repo), "mode": "file_at_rev", "path": "a.txt",
                            "matches": "one"})
    check("T_GIT_FILE_AT_REV", r.outcome == "REPLY" and "one" in r.reply, f"{r.outcome} {r.reply!r}")
    check("T_GIT_FILE_AT_REV_HAS_LOCATIONS",
          r.locations == [{"line": 1}], repr(r.locations))

    r_log = run("git_history", {"repo": str(repo), "matches": "marker contract"})
    check("T_GIT_LOG_MODE_HAS_NO_LOCATIONS",
          r_log.locations is None, repr(r_log.locations))

    r = run("git_history", {"repo": str(repo), "mode": "file_at_rev", "path": "no_such_file.txt",
                            "matches": "x"})
    check("T_GIT_FILE_AT_REV_ABSENT_PATH_IS_ABSENT", r.outcome == "ABSENT", r.outcome)

    r = run("git_history", {"repo": str(TMP / "no_repo"), "matches": "x"})
    check("T_GIT_ABSENT_REPO_IS_UNREACHABLE", r.outcome == "UNREACHABLE",
          f"{r.outcome} — a repo you do not have can never answer here")

    v = checks.validate_spec("git_history", {"repo": str(repo), "matches": "x",
                                             "rev": "--exec=evil"})
    check("T_GIT_REV_INJECTION_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("git_history", {"repo": str(repo), "matches": "x",
                                             "path": "-oops"})
    check("T_GIT_PATH_DASH_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("git_history", {"repo": str(repo)})
    check("T_GIT_NO_CRITERION_REJECTED", not v.ok and "criterion" in (v.reason or ""), v.reason)

    v = checks.validate_spec("git_history", {"repo": str(repo), "matches": "x", "expect": "present"})
    check("T_GIT_EXPECT_DROPPED", v.ok and "expect" not in v.normalized, str(v.normalized))

    # REGRESSION PIN (2026-08-24): `rev` in mode=log is appended as a bare
    # argv element with no `--` boundary of its own (unlike `path`, which
    # sits after `--` and is therefore ALREADY structurally safe). A rev
    # shaped like a flag is rejected by THIS validator (T_GIT_REV_INJECTION_
    # REJECTED above) -- but memory_sync's import path was found to skip
    # this validator entirely, so an imported spec's `rev` reached the
    # EXECUTOR unvalidated and was parsed as a git OPTION, writing an
    # attacker-chosen file (`git log --output=<path>`). Fixed at BOTH
    # layers: memory_sync now validates (see test_memory_sync.py's
    # T_INJECTION), and `_x_git_history` now inserts `--end-of-options`
    # before `rev` so even a spec that reaches the executor unvalidated
    # cannot have its `rev` interpreted as a flag. This test drives the
    # EXECUTOR directly with a spec that never went through validate_spec,
    # proving the second, structural layer holds on its own.
    # NOTE: goes straight to run_check(), deliberately BYPASSING validate_spec
    # (which would correctly reject this rev, per T_GIT_REV_INJECTION_REJECTED
    # above) -- the point is to prove the EXECUTOR is safe even when handed a
    # spec that skipped the validator, the exact way memory_sync's import
    # path was found to skip it.
    canary = repo / "canary.txt"
    malicious_spec = {"repo": str(repo), "mode": "log", "matches": "x",
                      "rev": f"--output={canary}"}
    r = checks.run_check("git_history", malicious_spec)
    check("T_GIT_REV_FLAG_NEVER_EXECUTES_AS_OPTION",
          not canary.exists(), f"canary written: {canary.exists()} (outcome={r.outcome})")
    check("T_GIT_REV_FLAG_FAILS_AS_BAD_REVISION",
          r.outcome in ("ABSENT", "UNREACHABLE"),
          f"a flag-shaped rev must fail to resolve, never succeed as a revision: {r.outcome} {r.reply!r}")


# ---------------------------------------------------------------------------
# command_output — crag never executes this (THE-LOOP §4/§11). Authorable
# (shape-validated only, no allowlist), never dispatched: run_check() always
# returns UNREACHABLE, regardless of binary, subcommand, or trust.
# ---------------------------------------------------------------------------

def run_T_CMD():
    print("\nT_CMD — command_output: crag never executes it")

    v = checks.validate_spec("command_output", {"argv": "grep -r x . | wc -l"})
    check("T_CMD_SHELL_STRING_REJECTED", not v.ok and "shell string" in (v.reason or ""), v.reason)

    v = checks.validate_spec("command_output", {"argv": []})
    check("T_CMD_EMPTY_ARGV_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("command_output", {"argv": ["grep", "x\ny", "f"]})
    check("T_CMD_CONTROL_CHARS_REJECTED", not v.ok, v.reason)

    # There is no allowlist any more — ANY well-formed argv is authorable,
    # including one that would have been rejected by the old binary
    # allowlist / per-binary screens. Shape validation is not a safety
    # boundary here because nothing ever executes this argv.
    for label, argv in (
        ("previously-interpreter-rejected", ["bash", "-lc", "ls"]),
        ("previously-mutate-rejected", ["git", "push", "origin", "main"]),
        ("previously-not-allowlisted", ["rm", "-rf", "everything"]),
    ):
        v = checks.validate_spec("command_output", {"argv": argv})
        check(f"T_CMD_NO_ALLOWLIST[{label}]", v.ok, v.reason)

    # The output-assertion requirement is GONE: a bare argv is a complete,
    # valid question — the stdout WOULD BE the reply, if crag ever ran it.
    v = checks.validate_spec("command_output", {"argv": ["git", "status"]})
    check("T_CMD_BARE_ARGV_ACCEPTED", v.ok, v.reason)
    v = checks.validate_spec("command_output", {"argv": ["git", "status"], "expect": {"exit": 0}})
    check("T_CMD_STALE_EXPECT_DROPPED_NOT_REJECTED",
          v.ok and "expect" not in v.normalized and any("is ignored" in a for a in v.advisories),
          f"{v.normalized} {v.advisories}")

    # A path in argv[0] is no longer rejected either — the BARE-name rule
    # existed only to stop PATH-shadowing against crag's OWN execution,
    # which does not exist any more.
    v = checks.validate_spec("command_output", {"argv": ["D:/anything/git", "log"]})
    check("T_CMD_ARGV0_PATH_NOW_ACCEPTED", v.ok, v.reason)

    # The advisory names the real reason, every time.
    v = checks.validate_spec("command_output", {"argv": ["git", "--version"]})
    check("T_CMD_ADVISORY_NAMES_NON_EXECUTION",
          v.ok and any("does not execute" in a for a in v.advisories), v.advisories)

    # run_check() refuses EVERY command_output — a "safe", read-only one
    # included, whether or not the binary is even installed here.
    v = checks.validate_spec("command_output", {"argv": ["git", "--version"]})
    r = checks.run_check("command_output", v.normalized)
    check("T_CMD_NEVER_EXECUTED",
          r.outcome == "UNREACHABLE" and "does not execute" in (r.reason or ""),
          f"{r.outcome} {r.reason!r}")
    check("T_CMD_NEVER_TOUCHES_ALLOWED_BINARIES_SYMBOL",
          not hasattr(checks, "ALLOWED_BINARIES"),
          "checks.ALLOWED_BINARIES must not exist — the allowlist was deleted, not hidden")


# ---------------------------------------------------------------------------
# host_scope / trust
# ---------------------------------------------------------------------------

def run_T_SCOPE():
    print("\nT_SCOPE — host scope and trust")
    marker = TMP / "scope.txt"
    marker.write_text("here\n", encoding="utf-8")
    spec = checks.validate_spec("file_contains", {"path": str(marker), "pattern": "here"}).normalized

    ctx = checks.ExecContext(device_id="devA")
    r = checks.run_check("file_contains", spec, ctx, host_scope="device:devB")
    check("T_SCOPE_MISMATCH_IS_UNREACHABLE", r.outcome == "UNREACHABLE",
          f"{r.outcome} — authored for a different host, never an absence")

    r = checks.run_check("file_contains", spec, ctx, host_scope="device:devA")
    check("T_SCOPE_MATCH_RUNS", r.outcome == "REPLY", r.outcome)

    # trust no longer distinguishes anything here: crag refuses EVERY
    # command_output identically, imported or locally authored (§4/§11).
    cmd = checks.validate_spec("command_output", {"argv": ["git", "--version"]}).normalized
    r_imported = checks.run_check("command_output", cmd, ctx, trust="imported")
    r_local = checks.run_check("command_output", cmd, ctx, trust="local")
    check("T_SCOPE_CMD_NEVER_RUNS_REGARDLESS_OF_TRUST",
          r_imported.outcome == "UNREACHABLE" and r_local.outcome == "UNREACHABLE"
          and r_imported.reason == r_local.reason and "does not execute" in (r_imported.reason or ""),
          f"imported={r_imported.outcome}/{r_imported.reason!r} local={r_local.outcome}/{r_local.reason!r}")

    check("T_SCOPE_DEVICE_PATH_DETECTED", checks.is_device_path("D:/playground/x.py")
          and checks.is_device_path("/home/alex/x") and not checks.is_device_path("src/x.py"))
    check("T_SCOPE_DEVICE_HOST_DETECTED", checks.is_device_host("127.0.0.1")
          and checks.is_device_host("192.168.1.5") and not checks.is_device_host("crag.sh"))


# ---------------------------------------------------------------------------
# reply scrubbing
# ---------------------------------------------------------------------------

def run_T_SCRUB():
    print("\nT_SCRUB — reply secret scrubbing")
    leaky = TMP / "leaky.txt"
    leaky.write_text("aws key AKIAIOSFODNN7EXAMPLE lives here\n", encoding="utf-8")
    r = run("file_contains", {"path": str(leaky), "pattern": "aws key"})
    check("T_SCRUB_CREDENTIAL_REDACTED",
          r.outcome == "REPLY" and "AKIA" not in r.reply and "redacted" in r.reply,
          f"reply={r.reply!r} — a check must not pull a live credential into the corpus")

    long = checks.scrub("x" * 5000)
    check("T_SCRUB_CAPPED", len(long) < 2100, str(len(long)))
    long2 = checks.scrub("x" * 5000, cap=100)
    check("T_SCRUB_CAP_OVERRIDABLE", len(long2) < 150, str(len(long2)))


# ---------------------------------------------------------------------------
# substrate_cache dedup
# ---------------------------------------------------------------------------

def run_T_CACHE():
    print("\nT_CACHE — substrate_cache dedup")

    # file_contains: two DIFFERENT patterns against the SAME file share one
    # read, and each still gets its OWN correct reply.
    shared = TMP / "shared.txt"
    shared.write_text("alpha PATTERN_A beta\n", encoding="utf-8")
    calls = {"n": 0}
    _orig_read_text = checks._read_text

    def _counting_read_text(path):
        calls["n"] += 1
        return _orig_read_text(path)

    checks._read_text = _counting_read_text
    try:
        cache: dict = {}
        r1 = run("file_contains", {"path": str(shared), "pattern": "PATTERN_A"}, substrate_cache=cache)
        r2 = run("file_contains", {"path": str(shared), "pattern": "PATTERN_B_NOT_HERE"}, substrate_cache=cache)
        check("T_CACHE_FILE_ONE_READ", calls["n"] == 1, f"read {calls['n']} times, expected 1")
        check("T_CACHE_FILE_INDEPENDENT_REPLY_MATCH", r1.outcome == "REPLY" and "PATTERN_A" in r1.reply,
              f"{r1.outcome}/{r1.reply!r}")
        check("T_CACHE_FILE_INDEPENDENT_REPLY_EMPTY", r2.outcome == "REPLY" and r2.reply == "",
              f"{r2.outcome}/{r2.reply!r}")
        check("T_CACHE_FILE_ONE_KEY", len(cache) == 1, str(list(cache.keys())))

        other = TMP / "other.txt"
        other.write_text("gamma\n", encoding="utf-8")
        run("file_contains", {"path": str(other), "pattern": "gamma"}, substrate_cache=cache)
        check("T_CACHE_FILE_SECOND_FILE_NEW_KEY", len(cache) == 2, str(list(cache.keys())))
        check("T_CACHE_FILE_TOTAL_READS", calls["n"] == 2, f"read {calls['n']} times, expected 2")
    finally:
        checks._read_text = _orig_read_text

    # substrate_cache=None (the default) must behave identically to a
    # cache hit/miss: no cache, no sharing, still correct.
    r = run("file_contains", {"path": str(shared), "pattern": "PATTERN_A"})
    check("T_CACHE_NONE_STILL_WORKS", r.outcome == "REPLY" and "PATTERN_A" in r.reply, r.reply)

    # config_key: two different keys against the same file share one parse.
    cfg = TMP / "cache_cfg.json"
    cfg.write_text(json.dumps({"a": 1, "b": 2}), encoding="utf-8")
    _orig_load_config = checks._load_config
    load_calls = {"n": 0}

    def _counting_load_config(path):
        load_calls["n"] += 1
        return _orig_load_config(path)

    checks._load_config = _counting_load_config
    try:
        cache2: dict = {}
        ra = run("config_key", {"path": str(cfg), "key": "a"}, substrate_cache=cache2)
        rb = run("config_key", {"path": str(cfg), "key": "b"}, substrate_cache=cache2)
        check("T_CACHE_CONFIG_ONE_LOAD", load_calls["n"] == 1, f"loaded {load_calls['n']} times")
        check("T_CACHE_CONFIG_INDEPENDENT_A", ra.outcome == "REPLY" and ra.reply == "1", ra.reply)
        check("T_CACHE_CONFIG_INDEPENDENT_B", rb.outcome == "REPLY" and rb.reply == "2", rb.reply)
    finally:
        checks._load_config = _orig_load_config

    # http: two checks against the SAME url share one fetch.
    class _CountingHandler(http.server.BaseHTTPRequestHandler):
        hits = {"n": 0}

        def do_GET(self):
            _CountingHandler.hits["n"] += 1
            body = b'{"status":"ok"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *a):  # noqa: N802
            pass

    srv = http.server.HTTPServer(("127.0.0.1", 0), _CountingHandler)
    port = srv.server_address[1]
    th = threading.Thread(target=srv.serve_forever, daemon=True)
    th.start()
    try:
        url = f"http://127.0.0.1:{port}/health"
        cache3: dict = {}
        rh1 = run("http", {"url": url}, substrate_cache=cache3)
        rh2 = run("http", {"url": url}, substrate_cache=cache3)
        check("T_CACHE_HTTP_ONE_FETCH", _CountingHandler.hits["n"] == 1,
              f"fetched {_CountingHandler.hits['n']} times")
        check("T_CACHE_HTTP_BOTH_SEE_REPLY",
              rh1.outcome == "REPLY" and rh2.outcome == "REPLY" and rh1.reply == rh2.reply,
              f"{rh1.reply!r} vs {rh2.reply!r}")
    finally:
        srv.shutdown()
        srv.server_close()


# ---------------------------------------------------------------------------
# judged — stored, never executed without a model key
# ---------------------------------------------------------------------------

def run_T_JUDGED():
    print("\nT_JUDGED — a judgment check is stored, never run without a key")
    v = checks.validate_spec("judged", {"question": "is the gate off by default in the daemon?",
                                        "evidence": ["docs/THE-LOOP.md"]})
    check("T_JUDGED_STORED_ADVISED", v.ok and any("never executed" in a for a in v.advisories),
          str(v.advisories))
    r = checks.run_check("judged", v.normalized)
    check("T_JUDGED_NOT_RUN_IS_UNREACHABLE", r.outcome == "UNREACHABLE", r.outcome)
    check("T_JUDGED_NO_REPLY_WITHOUT_A_KEY", r.reply is None, repr(r.reply))

    v2 = checks.validate_spec("judged", {"question": "is it good?"})
    check("T_JUDGED_NEEDS_EVIDENCE", not v2.ok and "evidence" in (v2.reason or ""), v2.reason)


# ---------------------------------------------------------------------------
# canonical() and derive_state()
# ---------------------------------------------------------------------------

def run_T_CANON():
    print("\nT_CANON — canonical form (§5's two rules)")
    check("T_CANON_CRLF", checks.canonical("a\r\nb\r\n") == "a\nb\n")
    check("T_CANON_CR", checks.canonical("a\rb") == "a\nb")
    check("T_CANON_MULTI_TRAILING_COLLAPSED", checks.canonical("a\n\n\n") == "a\n")
    check("T_CANON_NO_TRAILING_ADDED", checks.canonical("a") == "a")
    check("T_CANON_EMPTY", checks.canonical("") == "" and checks.canonical(None) == "")
    check("T_CANON_NOTHING_ELSE_TRIMMED", checks.canonical("  a  \n") == "  a  \n")


def run_T_DERIVE():
    print("\nT_DERIVE — derive_state (§5's six-state tree)")
    d = checks.derive_state
    check("T_DERIVE_UNREACHABLE", d("UNREACHABLE", None, None) == "not_on_this_machine")
    check("T_DERIVE_ABSENT", d("ABSENT", None, None) == "gone")
    check("T_DERIVE_BASELINE", d("REPLY", "x", None) == "baseline")
    check("T_DERIVE_SAME", d("REPLY", "x", {"outcome": "REPLY", "reply": "x"}) == "same")
    check("T_DERIVE_DIFFERENT", d("REPLY", "y", {"outcome": "REPLY", "reply": "x"}) == "different")
    check("T_DERIVE_EPOCH_AFTER_GONE",
          d("REPLY", "x", {"outcome": "ABSENT", "reply": None}) == "baseline")


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main():
    run_T_FILE()
    run_T_CONFIG()
    run_T_PORT()
    run_T_HTTP()
    run_T_GIT()
    run_T_CMD()
    run_T_SCOPE()
    run_T_SCRUB()
    run_T_CACHE()
    run_T_JUDGED()
    run_T_CANON()
    run_T_DERIVE()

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
