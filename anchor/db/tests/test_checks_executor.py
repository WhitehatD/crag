#!/usr/bin/env python3
# coding: utf-8
"""db/checks.py — executor test suite (THE LOOP v2, step 1).

Standalone (no pytest — mirrors db/tests/test_write_gate.py).

What is being defended, per section:

  T_FILE_*      file_contains: pass / born-refute / absent target. The absent
                target and the contradicted claim MUST NOT collapse into one
                signal — one means "re-author the check", the other means
                "reality disagrees with the memory".
  T_CONFIG_*    config_key over json/toml/env; a present-but-unparseable file
                is unverifiable_here (the check did not execute), never a fail.
  T_PORT_*      port: open=pass, refused=definitive fail, DNS=unverifiable.
  T_HTTP_*      http: GET-only at authoring; status/body criteria; refused is
                definitive (the host answered), silence is not.
  T_GIT_*       git_history: executor-built argv, match/no-match, absent repo
                is unverifiable_here ("a repo you do not have can never make a
                claim false here").
  T_CMD_*       command_output capability model: shell strings, unlisted
                binaries, mutating subcommands, write-flags, interpreter
                execution and bare exit-0 specs are all rejected AT AUTHORING;
                a legitimate read-only command runs and is judged by its
                OUTPUT criterion.
  T_SCOPE_*     host_scope mismatch and imported command checks yield
                unverifiable_here, never a fail and never an execution.
  T_SCRUB_*     evidence that matches a live-credential pattern is replaced
                before it can land in the corpus.
  T_STATE_*     outcome->state mapping: only pass/fail move state.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_checks_executor.py
"""
from __future__ import annotations

import http.server
import json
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
    check("T_FILE_PASS", r.outcome == "pass" and r.target_present is True, f"{r.outcome}/{r.target_present}")
    check("T_FILE_PASS_EVIDENCE_LINE", "binds 8786" in r.evidence, r.evidence)

    r = run("file_contains", {"path": str(marker), "pattern": "NOT_IN_FILE_XYZ"})
    check("T_FILE_BORN_REFUTED", r.outcome == "fail" and r.target_present is True,
          f"{r.outcome}/{r.target_present}")

    r = run("file_contains", {"path": str(TMP / "absent.txt"), "pattern": "x"})
    check("T_FILE_ABSENT_TARGET", r.outcome == "unverifiable_here" and r.target_present is False,
          f"{r.outcome}/{r.target_present}")
    check("T_FILE_ABSENT_IS_NOT_FAIL", r.outcome != "fail")

    r = run("file_contains", {"path": str(marker), "pattern": r"binds \d+", "mode": "regex"})
    check("T_FILE_REGEX", r.outcome == "pass", r.outcome)

    r = run("file_contains", {"path": str(marker), "pattern": "NOT_IN_FILE_XYZ", "expect": "absent"})
    check("T_FILE_EXPECT_ABSENT", r.outcome == "pass", r.outcome)

    v = checks.validate_spec("file_contains", {"path": str(marker)})
    check("T_FILE_NO_PATTERN_REJECTED", not v.ok and "criterion" in (v.reason or ""), v.reason)

    v = checks.validate_spec("file_contains", {"path": str(marker), "pattern": "([bad", "mode": "regex"})
    check("T_FILE_BAD_REGEX_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("file_contains", {"path": str(marker), "pattern": "_private_thing"})
    check("T_FILE_SPELLING_ADVISORY", v.ok and any("private symbol" in a for a in v.advisories),
          str(v.advisories))


# ---------------------------------------------------------------------------
# config_key
# ---------------------------------------------------------------------------

def run_T_CONFIG():
    print("\nT_CONFIG — config_key")
    j = TMP / "cfg.json"
    j.write_text(json.dumps({"server": {"port": 8786, "host": "127.0.0.1"}}), encoding="utf-8")

    r = run("config_key", {"path": str(j), "key": "server.port", "expect": "equals", "value": "8786"})
    check("T_CONFIG_JSON_EQUALS", r.outcome == "pass", f"{r.outcome} {r.reason}")

    r = run("config_key", {"path": str(j), "key": "server.port", "expect": "equals", "value": "9999"})
    check("T_CONFIG_JSON_REFUTED", r.outcome == "fail" and r.target_present is True, r.outcome)

    r = run("config_key", {"path": str(j), "key": "server.tls", "expect": "absent"})
    check("T_CONFIG_ABSENT_KEY_PASS", r.outcome == "pass", r.outcome)

    t = TMP / "cfg.toml"
    t.write_text('[paths]\nanchor_launcher = "x/y.ps1"\n', encoding="utf-8")
    r = run("config_key", {"path": str(t), "key": "paths.anchor_launcher", "expect": "matches", "value": r"\.ps1$"})
    check("T_CONFIG_TOML_MATCHES", r.outcome == "pass", f"{r.outcome} {r.reason}")

    e = TMP / ".env"
    e.write_text("CRAG_ANCHOR_LEGACY_CLAIM_LAYER=0\n", encoding="utf-8")
    r = run("config_key", {"path": str(e), "key": "CRAG_ANCHOR_LEGACY_CLAIM_LAYER", "expect": "equals", "value": "0"})
    check("T_CONFIG_ENV_EQUALS", r.outcome == "pass", f"{r.outcome} {r.reason}")

    bad = TMP / "broken.json"
    bad.write_text("{not json", encoding="utf-8")
    r = run("config_key", {"path": str(bad), "key": "a", "expect": "exists"})
    check("T_CONFIG_UNPARSEABLE_IS_UNVERIFIABLE",
          r.outcome == "unverifiable_here" and r.target_present is True,
          f"{r.outcome}/{r.target_present} — a check that could not execute must never fail")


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
        check("T_PORT_OPEN_PASS", r.outcome == "pass", f"{r.outcome} {r.reason}")

        r = run("port", {"host": "127.0.0.1", "port": port, "expect": "closed"})
        check("T_PORT_OPEN_VS_CLOSED_REFUTED", r.outcome == "fail", r.outcome)
    finally:
        stop.set()
        th.join(timeout=2)
        lst.close()

    # Windows takes ~2s to RST a loopback SYN, so a 2s budget times out just
    # before the refusal lands and the check correctly reports unverifiable.
    # The distinction under test is refusal-vs-silence, not the clock.
    r = run("port", {"host": "127.0.0.1", "port": _free_port(), "timeout_s": 8})
    check("T_PORT_REFUSED_IS_DEFINITIVE", r.outcome == "fail" and r.target_present is True,
          f"{r.outcome} — a refusal is evidence: the host answered")

    r = run("port", {"host": "crag-no-such-host.invalid", "port": 80, "timeout_s": 2})
    check("T_PORT_DNS_IS_UNVERIFIABLE", r.outcome == "unverifiable_here",
          f"{r.outcome} — a name that does not resolve here is not evidence")


# ---------------------------------------------------------------------------
# http
# ---------------------------------------------------------------------------

class _Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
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
        check("T_HTTP_200_PASS", r.outcome == "pass", f"{r.outcome} {r.reason}")

        r = run("http", {"url": url, "body_matches": '"status":"ok"'})
        check("T_HTTP_BODY_MATCH", r.outcome == "pass", f"{r.outcome} {r.reason}")

        r = run("http", {"url": url, "body_matches": "NOT_IN_BODY_XYZ"})
        check("T_HTTP_BODY_REFUTED", r.outcome == "fail" and r.target_present is True, r.outcome)

        r = run("http", {"url": url, "expect_status": 404})
        check("T_HTTP_STATUS_REFUTED", r.outcome == "fail", r.outcome)
    finally:
        srv.shutdown()
        srv.server_close()

    r = run("http", {"url": f"http://127.0.0.1:{_free_port()}/health", "timeout_s": 8})
    check("T_HTTP_REFUSED_IS_DEFINITIVE", r.outcome == "fail" and r.target_present is True,
          f"{r.outcome} — refused means reachable and not listening")

    r = run("http", {"url": "http://crag-no-such-host.invalid/", "timeout_s": 2})
    check("T_HTTP_DNS_IS_UNVERIFIABLE", r.outcome == "unverifiable_here", r.outcome)

    v = checks.validate_spec("http", {"url": "http://x.test/", "method": "POST"})
    check("T_HTTP_GET_ONLY", not v.ok and "GET-only" in (v.reason or ""), v.reason)

    v = checks.validate_spec("http", {"url": "ftp://x.test/"})
    check("T_HTTP_SCHEME_REJECTED", not v.ok, v.reason)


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
    check("T_GIT_LOG_MATCH", r.outcome == "pass", f"{r.outcome} {r.reason}")

    r = run("git_history", {"repo": str(repo), "matches": "ZZZ_NEVER_COMMITTED"})
    check("T_GIT_LOG_REFUTED", r.outcome == "fail" and r.target_present is True, r.outcome)

    r = run("git_history", {"repo": str(repo), "mode": "file_at_rev", "path": "a.txt",
                            "matches": "one"})
    check("T_GIT_FILE_AT_REV", r.outcome == "pass", f"{r.outcome} {r.reason}")

    r = run("git_history", {"repo": str(TMP / "no_repo"), "matches": "x"})
    check("T_GIT_ABSENT_REPO_UNVERIFIABLE", r.outcome == "unverifiable_here",
          f"{r.outcome} — a repo you do not have can never make a claim false here")

    v = checks.validate_spec("git_history", {"repo": str(repo), "matches": "x",
                                             "rev": "--exec=evil"})
    check("T_GIT_REV_INJECTION_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("git_history", {"repo": str(repo), "matches": "x",
                                             "path": "-oops"})
    check("T_GIT_PATH_DASH_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("git_history", {"repo": str(repo)})
    check("T_GIT_NO_CRITERION_REJECTED", not v.ok and "criterion" in (v.reason or ""), v.reason)


# ---------------------------------------------------------------------------
# command_output — the capability model
# ---------------------------------------------------------------------------

def run_T_CMD():
    print("\nT_CMD — command_output capability model")

    v = checks.validate_spec("command_output",
                             {"argv": "grep -r x . | wc -l", "expect": {"stdout_matches": "1"}})
    check("T_CMD_SHELL_STRING_REJECTED", not v.ok and "shell string" in (v.reason or ""), v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["bash", "-lc", "ls"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_INTERPRETER_REJECTED", not v.ok and "allowlist" in (v.reason or ""), v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["git", "push", "origin", "main"],
                              "expect": {"stdout_matches": "x"}})
    check("T_CMD_GIT_MUTATE_REJECTED", not v.ok and "not read-only" in (v.reason or ""), v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["curl", "-o", "loot.bin", "http://x.test/"],
                              "expect": {"stdout_matches": "x"}})
    check("T_CMD_CURL_WRITE_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["find", ".", "-name", "*.tmp", "-delete"],
                              "expect": {"stdout_matches": "x"}})
    check("T_CMD_FIND_DELETE_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["python", "-c", "import os; os.remove('x')"],
                              "expect": {"stdout_matches": "x"}})
    check("T_CMD_PYTHON_CODE_REJECTED", not v.ok and "--version" in (v.reason or ""), v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["git", "status"], "expect": {"exit": 0}})
    check("T_CMD_BARE_EXIT_REJECTED", not v.ok and "output assertion" in (v.reason or ""),
          f"{v.reason} — a bare exit-0 proves the command ran, not that anything is true")

    v = checks.validate_spec("command_output",
                             {"argv": ["grep", "x\ny", "f"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_CONTROL_CHARS_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["docker", "rm", "-f", "everything"],
                              "expect": {"stdout_matches": "x"}})
    check("T_CMD_DOCKER_MUTATE_REJECTED", not v.ok, v.reason)

    v = checks.validate_spec("command_output",
                             {"argv": ["sc", "stop", "Spooler"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_SC_STOP_REJECTED", not v.ok, v.reason)

    # argv[0] must be a BARE command name. Accepting a path lets it name ANY
    # file on disk sharing an allowed tool's basename, executed verbatim at
    # that literal path — not the system binary the allowlist means to trust.
    for label, path in (
        ("forward-slash path", "D:/anything/git"),
        ("dot-dot traversal", "/usr/bin/../bin/git"),
        ("backslash path", "C:\\evil\\git"),
    ):
        v = checks.validate_spec("command_output",
                                 {"argv": [path, "log"], "expect": {"stdout_matches": "x"}})
        check(f"T_CMD_ARGV0_PATH_REJECTED[{label}]",
              not v.ok and "BARE command name" in (v.reason or ""), v.reason)

    # `docker image` is itself an allowed top-level subcommand (so `image ls`
    # / `image inspect` work) — its mutating second-level verbs must still be
    # screened, not waved through because the namespace token matched.
    v = checks.validate_spec("command_output",
                             {"argv": ["docker", "image", "rm", "x"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_DOCKER_IMAGE_RM_REJECTED", not v.ok and "not read-only" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["docker", "image", "ls"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_DOCKER_IMAGE_LS_ACCEPTED", v.ok, v.reason)

    # `sort` had no screen at all — `-o`/`--output` writes a file.
    v = checks.validate_spec("command_output",
                             {"argv": ["sort", "-o", "out.txt", "in.txt"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_SORT_OUTPUT_REJECTED", not v.ok and "writes a file" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["sort", "in.txt"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_SORT_PLAIN_ACCEPTED", v.ok, v.reason)

    # `tail -f` never returns — it would just burn the whole timeout budget.
    v = checks.validate_spec("command_output",
                             {"argv": ["tail", "-f", "x.log"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_TAIL_FOLLOW_REJECTED", not v.ok and "never terminates" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["tail", "-n", "5", "x.log"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_TAIL_N_ACCEPTED", v.ok, v.reason)

    # `rg --pre <hook>` spawns an ARBITRARY EXTERNAL COMMAND per matched file
    # — confirmed live code execution during adversarial review.
    v = checks.validate_spec("command_output",
                             {"argv": ["rg", "--pre", "hook.bat", "x", "y.txt"],
                              "expect": {"stdout_matches": "x"}})
    check("T_CMD_RG_PRE_REJECTED", not v.ok and "external command" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["rg", "pattern", "file.txt"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_RG_PLAIN_ACCEPTED", v.ok, v.reason)

    # git's LEADING options are an allowlist, not a blind skip: `-c
    # core.sshCommand=`, `-c core.gitProxy=`, `--exec-path=` all make git run
    # an arbitrary command. Confirmed live via `git -c core.sshCommand=touch
    # ... ls-remote` during adversarial review — only '-C <dir>' is permitted.
    for label, argv in (
        ("git -c core.sshCommand", ["git", "-c", "core.sshCommand=touch pwned", "ls-remote", "x"]),
        ("git --exec-path", ["git", "--exec-path=D:/evil", "log"]),
        ("git -c anything", ["git", "-c", "color.ui=false", "log"]),
    ):
        v = checks.validate_spec("command_output", {"argv": argv, "expect": {"stdout_matches": "x"}})
        check(f"T_CMD_GIT_LEADING_OPTION_REJECTED[{label}]",
              not v.ok and "leading option" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["git", "-C", "D:/x", "log"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_GIT_DASH_C_ACCEPTED", v.ok, v.reason)

    # `git diff --output=<file>` writes a patch to disk — confirmed live.
    v = checks.validate_spec("command_output",
                             {"argv": ["git", "diff", "--output=out.patch"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_GIT_DIFF_OUTPUT_REJECTED", not v.ok and "writes a file" in (v.reason or ""), v.reason)

    # find's -fprint0 is the null-delimited sibling of the already-blocked
    # -fprint — same file-write primitive, missed the first pass.
    v = checks.validate_spec("command_output",
                             {"argv": ["find", ".", "-fprint0", "out"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_FIND_FPRINT0_REJECTED", not v.ok, v.reason)

    # curl side channels beyond the original write-flag set — all confirmed
    # live during adversarial review.
    for label, argv in (
        ("--libcurl", ["curl", "--libcurl", "out.c", "http://x"]),
        ("-c cookie-jar", ["curl", "-c", "out.txt", "http://x"]),
        ("--etag-save", ["curl", "--etag-save", "out.txt", "http://x"]),
    ):
        v = checks.validate_spec("command_output", {"argv": argv, "expect": {"stdout_matches": "x"}})
        check(f"T_CMD_CURL_SIDECHANNEL_REJECTED[{label}]", not v.ok, v.reason)

    # curl is not scheme-restricted to http(s) by construction — file:// reads
    # the local filesystem outright, bypassing every path guard the other
    # kinds have. Confirmed live: curl file:///<path> returned file contents.
    v = checks.validate_spec("command_output",
                             {"argv": ["curl", "file:///D:/secrets.txt"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_CURL_FILE_SCHEME_REJECTED", not v.ok and "http/https" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["curl", "https://example.com/"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_CURL_HTTPS_ACCEPTED", v.ok, v.reason)

    # uniq's second operand is an OUTPUT path taken purely by position, no
    # flag involved — `uniq in out` writes `out`. Confirmed live.
    v = checks.validate_spec("command_output",
                             {"argv": ["uniq", "in.txt", "out.txt"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_UNIQ_TWO_FILES_REJECTED", not v.ok and "OUTPUT path" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["uniq", "in.txt"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_UNIQ_ONE_FILE_ACCEPTED", v.ok, v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["uniq", "-f", "2", "in.txt"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_UNIQ_SKIP_FIELDS_ACCEPTED", v.ok, v.reason)

    # jq --rawfile/--slurpfile bind an extra file into the filter's
    # variables — a hidden read outside the check's declared target.
    v = checks.validate_spec("command_output",
                             {"argv": ["jq", "-n", "--rawfile", "x", "secret.txt", "$x"],
                              "expect": {"stdout_matches": ".*"}})
    check("T_CMD_JQ_RAWFILE_REJECTED", not v.ok and "outside the declared spec" in (v.reason or ""), v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["jq", ".", "file.json"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_JQ_PLAIN_ACCEPTED", v.ok, v.reason)

    # `docker stats` with no --no-stream streams indefinitely.
    v = checks.validate_spec("command_output",
                             {"argv": ["docker", "stats"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_DOCKER_STATS_NO_STREAM_FLAG_REJECTED", not v.ok, v.reason)
    v = checks.validate_spec("command_output",
                             {"argv": ["docker", "stats", "--no-stream"], "expect": {"stdout_matches": ".*"}})
    check("T_CMD_DOCKER_STATS_NO_STREAM_ACCEPTED", v.ok, v.reason)

    # `netstat -c` repeats indefinitely.
    v = checks.validate_spec("command_output",
                             {"argv": ["netstat", "-c"], "expect": {"stdout_matches": "x"}})
    check("T_CMD_NETSTAT_CONTINUOUS_REJECTED", not v.ok, v.reason)

    if shutil.which("git") is not None:
        r = run("command_output",
                {"argv": ["git", "--version"], "expect": {"stdout_matches": r"git version \d"}})
        check("T_CMD_READONLY_RUNS", r.outcome == "pass", f"{r.outcome} {r.reason} {r.error}")

        r = run("command_output",
                {"argv": ["git", "--version"], "expect": {"stdout_matches": "ZZZ_NOPE"}})
        check("T_CMD_OUTPUT_CRITERION_JUDGES", r.outcome == "fail", r.outcome)
    else:
        skip("T_CMD_READONLY_RUNS", "git not installed")

    # a listed binary that is not installed here is unverifiable, not false
    v = checks.validate_spec("command_output",
                             {"argv": ["systemctl", "is-active", "nginx"],
                              "expect": {"stdout_matches": "active"}})
    if v.ok and shutil.which("systemctl") is None:
        r = checks.run_check("command_output", v.normalized)
        check("T_CMD_MISSING_BINARY_UNVERIFIABLE",
              r.outcome == "unverifiable_here" and r.target_present is False,
              f"{r.outcome}/{r.target_present}")
    else:
        skip("T_CMD_MISSING_BINARY_UNVERIFIABLE", "systemctl present on this host")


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
    check("T_SCOPE_MISMATCH_UNVERIFIABLE", r.outcome == "unverifiable_here",
          f"{r.outcome} — authored for a different host, never a fail")

    r = checks.run_check("file_contains", spec, ctx, host_scope="device:devA")
    check("T_SCOPE_MATCH_RUNS", r.outcome == "pass", r.outcome)

    cmd = checks.validate_spec("command_output",
                               {"argv": ["git", "--version"],
                                "expect": {"stdout_matches": "git"}}).normalized
    r = checks.run_check("command_output", cmd, ctx, trust="imported")
    check("T_SCOPE_IMPORTED_CMD_NEVER_RUNS", r.outcome == "unverifiable_here"
          and "adoption" in (r.reason or ""),
          f"{r.outcome} — a command from another machine needs explicit adoption")

    check("T_SCOPE_DEVICE_PATH_DETECTED", checks.is_device_path("D:/playground/x.py")
          and checks.is_device_path("/home/alex/x") and not checks.is_device_path("src/x.py"))
    check("T_SCOPE_DEVICE_HOST_DETECTED", checks.is_device_host("127.0.0.1")
          and checks.is_device_host("192.168.1.5") and not checks.is_device_host("crag.sh"))


# ---------------------------------------------------------------------------
# evidence scrubbing
# ---------------------------------------------------------------------------

def run_T_SCRUB():
    print("\nT_SCRUB — evidence secret scrubbing")
    leaky = TMP / "leaky.txt"
    leaky.write_text("aws key AKIAIOSFODNN7EXAMPLE lives here\n", encoding="utf-8")
    r = run("file_contains", {"path": str(leaky), "pattern": "aws key"})
    check("T_SCRUB_CREDENTIAL_REDACTED",
          r.outcome == "pass" and "AKIA" not in r.evidence and "redacted" in r.evidence,
          f"evidence={r.evidence!r} — a check must not pull a live credential into the corpus")

    long = checks.scrub("x" * 5000)
    check("T_SCRUB_CAPPED", len(long) < 500, str(len(long)))


# ---------------------------------------------------------------------------
# outcome -> state
# ---------------------------------------------------------------------------

# ---------------------------------------------------------------------------
# substrate_cache dedup (THE-LOOP step 2)
# ---------------------------------------------------------------------------

def run_T_CACHE():
    print("\nT_CACHE — substrate_cache dedup (THE-LOOP step 2)")

    # file_contains: two DIFFERENT patterns against the SAME file share one
    # read, and each still gets its OWN correct verdict — the cache holds
    # the raw read, never a verdict, so a shared read must never collapse
    # two different assertions into one answer.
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
        check("T_CACHE_FILE_INDEPENDENT_VERDICT_PASS", r1.outcome == "pass", r1.outcome)
        check("T_CACHE_FILE_INDEPENDENT_VERDICT_FAIL",
              r2.outcome == "fail" and r2.target_present is True, f"{r2.outcome}/{r2.target_present}")
        check("T_CACHE_FILE_ONE_KEY", len(cache) == 1, str(list(cache.keys())))

        other = TMP / "other.txt"
        other.write_text("gamma\n", encoding="utf-8")
        run("file_contains", {"path": str(other), "pattern": "gamma"}, substrate_cache=cache)
        check("T_CACHE_FILE_SECOND_FILE_NEW_KEY", len(cache) == 2, str(list(cache.keys())))
        check("T_CACHE_FILE_TOTAL_READS", calls["n"] == 2, f"read {calls['n']} times, expected 2")
    finally:
        checks._read_text = _orig_read_text

    # substrate_cache=None (the default — birth-run and the on-demand
    # /assertions/run both call run_check this way) must behave identically
    # to a cache hit/miss: no cache, no sharing, still correct.
    r = run("file_contains", {"path": str(shared), "pattern": "PATTERN_A"})
    check("T_CACHE_NONE_STILL_WORKS", r.outcome == "pass", r.outcome)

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
        ra = run("config_key", {"path": str(cfg), "key": "a", "expect": "equals", "value": "1"},
                substrate_cache=cache2)
        rb = run("config_key", {"path": str(cfg), "key": "b", "expect": "equals", "value": "999"},
                substrate_cache=cache2)
        check("T_CACHE_CONFIG_ONE_LOAD", load_calls["n"] == 1, f"loaded {load_calls['n']} times")
        check("T_CACHE_CONFIG_INDEPENDENT_PASS", ra.outcome == "pass", ra.outcome)
        check("T_CACHE_CONFIG_INDEPENDENT_FAIL", rb.outcome == "fail", rb.outcome)
    finally:
        checks._load_config = _orig_load_config

    # http: two assertions with DIFFERENT criteria against the SAME url
    # share one fetch. A dedicated counting handler (not the shared
    # _Handler from T_HTTP) so this section's request count is exact.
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
        rh1 = run("http", {"url": url, "expect_status": 200}, substrate_cache=cache3)
        rh2 = run("http", {"url": url, "expect_status": 404}, substrate_cache=cache3)
        check("T_CACHE_HTTP_ONE_FETCH", _CountingHandler.hits["n"] == 1,
              f"fetched {_CountingHandler.hits['n']} times")
        check("T_CACHE_HTTP_INDEPENDENT_PASS", rh1.outcome == "pass", rh1.outcome)
        check("T_CACHE_HTTP_INDEPENDENT_FAIL", rh2.outcome == "fail", rh2.outcome)
    finally:
        srv.shutdown()
        srv.server_close()


def run_T_STATE():
    print("\nT_STATE — outcome/state mapping")
    check("T_STATE_PASS", checks.state_for("pass", "unchecked") == "passing")
    check("T_STATE_FAIL", checks.state_for("fail", "passing") == "failing")
    check("T_STATE_UNVERIFIABLE_KEEPS", checks.state_for("unverifiable_here", "passing") == "passing")
    check("T_STATE_ERROR_KEEPS", checks.state_for("error", "unchecked") == "unchecked")

    v = checks.validate_spec("judged", {"question": "is the gate off by default in the daemon?",
                                        "evidence": ["docs/THE-LOOP.md"]})
    r = checks.run_check("judged", v.normalized)
    check("T_STATE_JUDGED_STORED_NOT_RUN", r.outcome == "unverifiable_here", r.outcome)

    v = checks.validate_spec("judged", {"question": "is it good?"})
    check("T_STATE_JUDGED_NEEDS_EVIDENCE", not v.ok and "evidence" in (v.reason or ""), v.reason)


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
    run_T_STATE()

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
