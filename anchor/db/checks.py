# coding: utf-8
"""The executor -- runs the checks that ARE the memory (THE LOOP v2, step 1/2).

crag keeps the check and treats it as the memory. This module is the only
thing allowed to decide what is true: it takes an assertion's `kind` + `spec`
and executes it against local reality, deterministically and for free.

WHAT THIS IS NOT
----------------
It is not a place where an agent runs commands. The asymmetry that sets the
security bar: a Bash tool call is approved once and runs once with a human
watching; an assertion is approved once -- implicitly, by being saved -- and
then runs FOREVER, UNATTENDED, and under Sharing eventually arrives from
another machine. A denylist is the wrong shape for that surface.

So of the six deterministic kinds, five never let the author supply a command
at all -- they are PARAMETERIZED TEMPLATES, a spec never code:

    file_contains   pure Python: open + substring/regex
    config_key      json / tomllib / configparser / dotenv / yaml-lite
    port            socket.create_connection
    http            httpx or urllib, GET only, no request body, size-capped
    git_history     THE EXECUTOR builds the argv from typed fields

and `command_output` is the single escape hatch, capability-scoped:

    argv[] only, NEVER a shell string -- so pipes, redirects, $( ), backticks,
    `;` and `&&` are not "blocked", they simply have no interpreter to mean
    anything to. argv[0] must be a BARE command name (no slash, backslash, or
    drive letter) checked against an allowlist with per-binary read-only screens,
    then resolved through the OS's own PATH search at execution time -- a
    path in argv[0] would let it name any file on disk sharing an allowed
    tool's name, which the allowlist does not mean to trust. An output
    assertion is REQUIRED (a bare exit-0 proves nothing). Env is scrubbed,
    cwd pinned, output capped, timeout enforced.

OUTCOMES vs STATES
------------------
A run produces an OUTCOME; the caller maps it to the assertion's STATE.

    pass                 target present, proposition holds        -> passing
    fail                 target present, proposition contradicted -> failing
    unverifiable_here    could not be decided HERE                -> unchecked
    error                executor fault / timeout on a local target -> unchecked

"A check that cannot execute must never report failing. False failures corrode
trust exactly like false alarms." A repo that is not cloned here, a host this
machine cannot route to, a tool that is not installed, a host_scope mismatch --
all neutral, all logged with a reason, none of them a fail.

`target_present` rides alongside the outcome and carries the split that the
whole product turns on:

    target_present=0             -> the spec names something that is not there:
                                    re-author the check
    target_present=1 + fail      -> BORN REFUTED: the evidence contradicts the
                                    claim. "You just saved something reality
                                    disagrees with."

House style: pure functions. Nothing here opens a database, holds a lock, or
mutates anything -- the executor reads the world and reports. Persistence is
db/assertions.py's job.
"""
from __future__ import annotations

import configparser
import hashlib
import io
import json
import logging
import os
import re
import shutil
import socket
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Optional

try:
    import tomllib  # py3.11+
except Exception:  # pragma: no cover
    tomllib = None  # type: ignore

logger = logging.getLogger("crag-anchor")

_THIS_DIR = Path(__file__).resolve().parent
if str(_THIS_DIR) not in sys.path:
    sys.path.insert(0, str(_THIS_DIR))

try:
    from write_gate import scan_content_secrets  # noqa: E402
except Exception:  # pragma: no cover — executor must run even if write_gate moves
    def scan_content_secrets(_content: str):  # type: ignore
        return None


# ---------------------------------------------------------------------------
# Public vocabulary
# ---------------------------------------------------------------------------

KINDS: tuple = (
    "file_contains",
    "config_key",
    "port",
    "http",
    "git_history",
    "command_output",
    "judged",
)

#: Kinds the executor can decide on its own, for free, forever.
MECHANICAL_KINDS: tuple = tuple(k for k in KINDS if k != "judged")

OUTCOMES: tuple = ("pass", "fail", "unverifiable_here", "error")

# Caps. Evidence is a receipt, not a payload -- it exists so a human can go
# look, and anything longer is stored in neither the row nor the ledger.
_READ_CAP = 64 * 1024        # bytes pulled from an HTTP body / command output — an
                              # EVIDENCE cap (how much of a response to remember),
                              # not a correctness bound. Kept small on purpose.

# Separate, much larger cap for file_contains/config_key: reading a file to
# search it is not "evidence", it's the WHOLE INPUT to the check. Found live,
# 2026-08-01: engine_daemon.py is 528KB; the pattern being searched for sat at
# char offset 153,256 -- 2.4x past the old shared 64KB cap. The check silently
# read only the first 64KB, found nothing, and reported a confident FAIL
# ("born refuted") on a file that in fact contained the pattern. A check that
# executes against truncated data and still reports a definitive answer is
# worse than unverifiable_here: it's a wrong answer delivered with full
# confidence. 8MB comfortably covers any real source file; _read_text also
# now reports whether it truncated, so the caller can downgrade a
# no-match-under-truncation to unverifiable_here instead of a false fail.
_FILE_READ_CAP = 8 * 1024 * 1024
_EVIDENCE_CAP = 400          # chars persisted per run
_DEFAULT_TIMEOUT = 10.0
_MAX_TIMEOUT = 30.0


@dataclass
class CheckResult:
    """What one execution of one assertion produced."""
    outcome: str                                  # see OUTCOMES
    target_present: Optional[bool] = None
    receipt: str = ""                             # the exact check that ran
    evidence: str = ""                            # head of what came back
    reason: Optional[str] = None                  # machine-readable why (non-pass)
    duration_ms: int = 0
    error: Optional[str] = None

    def as_row(self) -> dict:
        return {
            "outcome": self.outcome,
            "target_present": (None if self.target_present is None
                               else int(self.target_present)),
            "receipt": self.receipt,
            "evidence": self.evidence,
            "reason": self.reason,
            "duration_ms": self.duration_ms,
            "error": self.error,
        }


@dataclass
class SpecVerdict:
    """Authoring-time judgment on a spec. `ok=False` rejects the assertion
    (the insight still saves -- capture is sacred) with a machine-readable
    reason the caller turns into a re-author proposal."""
    ok: bool
    reason: Optional[str] = None
    normalized: dict = field(default_factory=dict)
    substrate_fp: Optional[str] = None
    device_specific: bool = False
    advisories: list = field(default_factory=list)


# ---------------------------------------------------------------------------
# command_output -- the capability model
#
# argv[0] must resolve to one of these. Each entry may declare a screen that
# inspects the remaining argv for anything that writes, sends, or mutates.
# Adding a binary here is a code change plus a test, deliberately: the list is
# the security boundary, so it does not get an env-var escape hatch.
#
# Interpreters are absent on purpose. bash/sh/cmd/powershell/pwsh/wscript/
# cscript/perl/ruby/awk/sed -e would each re-open the shell surface this whole
# design closes -- and "run this script and see what it says" is not a check,
# it is code.
# ---------------------------------------------------------------------------

_GIT_READONLY_SUBCOMMANDS = frozenset({
    "log", "show", "rev-parse", "rev-list", "ls-files", "ls-tree", "ls-remote",
    "diff", "status", "cat-file", "describe", "shortlog", "blame", "grep",
    "for-each-ref", "symbolic-ref", "count-objects", "check-ignore", "version",
})

_DOCKER_READONLY_SUBCOMMANDS = frozenset({
    "ps", "inspect", "images", "image", "version", "info", "port", "top", "stats",
})

# `docker image` (and any future namespace command) is itself in the
# top-level allowlist so `docker image ls`/`docker image inspect` work, but
# that namespace ALSO has mutating second-level verbs (`docker image rm`,
# `docker image prune`, `docker image build`) that a first-token-only screen
# would wave through. Every namespace-style subcommand needs its own
# second-level denylist.
_DOCKER_NAMESPACE_FORBIDDEN = {
    "image": frozenset({"rm", "remove", "prune", "build", "tag", "push", "pull",
                        "load", "import", "save"}),
}

_SYSTEMCTL_READONLY_SUBCOMMANDS = frozenset({
    "is-active", "is-enabled", "is-failed", "status", "show", "list-units",
    "list-unit-files", "list-timers", "cat",
})

_NPM_READONLY_SUBCOMMANDS = frozenset({"ls", "list", "view", "outdated", "root", "prefix"})

# curl flags that write a file, change the method, or send a body.
_CURL_FORBIDDEN_FLAGS = (
    "-o", "-O", "--output", "--remote-name", "--remote-name-all", "--create-dirs",
    "--output-dir", "-X", "--request", "-d", "--data", "--data-raw", "--data-binary",
    "--data-urlencode", "-T", "--upload-file", "-F", "--form",
    "-K", "--config", "--trace", "--trace-ascii", "--dump-header", "-D",
    # File-write side channels that have nothing to do with fetching a URL:
    # --libcurl emits a C source file reproducing the request; -c/--cookie-jar
    # and --etag-save persist server-supplied state to an author-chosen path.
    "--libcurl", "-c", "--cookie-jar", "--etag-save",
)

# find primaries that execute or delete.
_FIND_FORBIDDEN_FLAGS = ("-delete", "-exec", "-execdir", "-ok", "-okdir",
                         "-fls", "-fprint", "-fprint0", "-fprintf")

# rg preprocessor hooks spawn an ARBITRARY EXTERNAL COMMAND per matched file --
# this is code execution, not a read, regardless of what the command claims
# to filter.
_RG_FORBIDDEN_FLAGS = ("--pre", "--pre-glob")

# Version probes: the only reason these binaries are reachable at all.
_VERSION_ONLY_FLAGS = frozenset({"--version", "-v", "-V", "version"})


def _is_version_probe(args: list) -> bool:
    """`<tool> --version` is the one flag-only form every screened binary
    allows: "which version is installed here" is a legitimate, common check and
    reads nothing else."""
    return len(args) == 1 and args[0] in _VERSION_ONLY_FLAGS


def _screen_git(args: list) -> Optional[str]:
    if _is_version_probe(args):
        return None

    # `git diff --output=<file>` writes a patch to disk. Applies to any
    # subcommand, so it is screened across the whole argv, not just the head.
    for a in args:
        if a == "-o" or a == "--output" or a.startswith("--output="):
            return "git: '-o'/'--output' writes a file"

    # Leading options are an ALLOWLIST, never a blind skip.
    #
    # git's pre-verb options are a code-execution surface, not decoration:
    # `-c core.sshCommand=<cmd>`, `-c core.gitProxy=<cmd>`, `-c
    # diff.external=<cmd>` and `-c protocol.ext.allow=always` all make git
    # invoke an arbitrary command, and `--exec-path=<dir>` redirects where git
    # finds the helper binaries it execs. Skipping unrecognised dash-tokens to
    # get to the verb therefore hands the whole allowlist away: the verb ends
    # up read-only while the option next to it runs anything.
    #
    # There is no read-only check that needs to set git config, so `-c` is not
    # permitted at all. `-C <dir>` only chooses which repository to read.
    sub = None
    i = 0
    while i < len(args):
        a = args[i]
        if a == "-C":
            i += 2
            continue
        if a.startswith("-"):
            return (f"git: leading option '{a}' is not permitted — only '-C <dir>' may precede "
                    f"the subcommand (options like -c/--exec-path can make git execute "
                    f"arbitrary commands)")
        sub = a
        break
    if sub is None:
        return "git: no subcommand"
    if sub not in _GIT_READONLY_SUBCOMMANDS:
        return f"git: subcommand '{sub}' is not read-only"
    return None


def _screen_docker(args: list) -> Optional[str]:
    if _is_version_probe(args):
        return None
    positionals = [a for a in args if not a.startswith("-")]
    sub = positionals[0] if positionals else None
    if sub is None:
        return "docker: no subcommand"
    if sub not in _DOCKER_READONLY_SUBCOMMANDS:
        return f"docker: subcommand '{sub}' is not read-only"
    forbidden = _DOCKER_NAMESPACE_FORBIDDEN.get(sub)
    if forbidden:
        verb = positionals[1] if len(positionals) > 1 else None
        if verb in forbidden:
            return f"docker: '{sub} {verb}' is not read-only"
    if sub == "stats" and "--no-stream" not in args:
        # Without --no-stream, `docker stats` streams forever. The executor's
        # timeout would still bound it, but a check that structurally cannot
        # finish should be rejected at authoring, not discovered by waiting
        # out its whole budget for nothing.
        return "docker: 'stats' without --no-stream streams indefinitely"
    return None


def _screen_netstat(args: list) -> Optional[str]:
    for a in args:
        if a in ("-c", "--continuous"):
            return "netstat: '-c'/'--continuous' repeats indefinitely"
    return None


def _screen_jq(args: list) -> Optional[str]:
    """--rawfile/--slurpfile bind an EXTRA file into the filter's variables --
    a hidden read that never appears as the check's declared target. (A
    pathologically recursive filter like `def f: f; f` is a different problem
    -- it is bounded by the executor's own timeout the same as any other hang,
    the same reason `docker stats`/`tail -f` are rejected up front rather than
    left to time out for nothing.)"""
    for a in args:
        if a in ("--rawfile", "--slurpfile") or a.startswith(("--rawfile=", "--slurpfile=")):
            return f"jq: '{a.split('=')[0]}' reads a file outside the declared spec"
    return None


def _screen_systemctl(args: list) -> Optional[str]:
    if _is_version_probe(args):
        return None
    sub = next((a for a in args if not a.startswith("-")), None)
    if sub is None:
        return "systemctl: no subcommand"
    if sub not in _SYSTEMCTL_READONLY_SUBCOMMANDS:
        return f"systemctl: subcommand '{sub}' is not read-only"
    return None


def _screen_npm(args: list) -> Optional[str]:
    if args and args[0] in _VERSION_ONLY_FLAGS:
        return None
    sub = next((a for a in args if not a.startswith("-")), None)
    if sub is None:
        return "npm: no subcommand"
    if sub not in _NPM_READONLY_SUBCOMMANDS:
        return f"npm: subcommand '{sub}' is not read-only"
    return None


_URL_SCHEME_RE = re.compile(r"^([a-zA-Z][a-zA-Z0-9+.\-]*)://")


def _screen_curl(args: list) -> Optional[str]:
    for a in args:
        for bad in _CURL_FORBIDDEN_FLAGS:
            if a == bad or a.startswith(bad + "="):
                return f"curl: flag '{bad}' writes or sends"
    for a in args:
        if a.startswith("-"):
            continue
        m = _URL_SCHEME_RE.match(a)
        if m and m.group(1).lower() not in ("http", "https"):
            # curl's non-http(s) schemes are not "fetching a URL": file://
            # reads the local filesystem, and curl also implements
            # ftp/scp/sftp/smb/telnet/gopher/dict/ldap — each a different
            # capability than "make an HTTP request", none of it what a
            # read-only check is supposed to mean.
            return f"curl: scheme '{m.group(1)}://' is not http/https"
    return None


def _screen_rg(args: list) -> Optional[str]:
    for a in args:
        for bad in _RG_FORBIDDEN_FLAGS:
            if a == bad or a.startswith(bad + "="):
                return f"rg: flag '{bad}' runs an external command per file"
    return None


def _screen_find(args: list) -> Optional[str]:
    for a in args:
        if a in _FIND_FORBIDDEN_FLAGS:
            return f"find: primary '{a}' executes or deletes"
    return None


_UNIQ_VALUE_FLAGS = ("-f", "--skip-fields", "-s", "--skip-chars", "-w", "--check-chars")


def _screen_uniq(args: list) -> Optional[str]:
    """uniq's SECOND file operand is an output path, taken purely by
    position -- `uniq in out` writes `out`, no flag involved. Cap the
    non-option operands at one (the input)."""
    positionals = 0
    i = 0
    while i < len(args):
        a = args[i]
        if a in _UNIQ_VALUE_FLAGS:
            i += 2
            continue
        if any(a.startswith(f + "=") for f in _UNIQ_VALUE_FLAGS if f.startswith("--")):
            i += 1
            continue
        if a.startswith("-"):
            i += 1
            continue
        positionals += 1
        i += 1
    if positionals > 1:
        return "uniq: a second file argument is an OUTPUT path — only the input file is permitted"
    return None


def _screen_sort(args: list) -> Optional[str]:
    """`sort -o file` / `--output=file` writes its result to disk. Every other
    sort flag only affects the read/compare/emit behaviour of stdout."""
    for a in args:
        if a == "-o" or a == "--output" or a.startswith("--output="):
            return "sort: '-o'/'--output' writes a file"
    return None


_DRIVE_LETTER_RE = re.compile(r"^[A-Za-z]:")


def _has_path_component(name: str) -> bool:
    """True if `name` is anything other than a bare command word.

    The allowlist is checked against argv[0]'s BASENAME. If argv[0] were
    allowed to be a path, that basename check trusts any file on disk that
    happens to share an allowed tool's name -- 'C:/an/untrusted/checkout/git'
    passes the same gate as the real git and then EXECUTES THAT FILE, not the
    system binary the allowlist means to vouch for. Requiring a bare name
    forces resolution through the OS's own PATH search at execution time,
    onto whatever the system actually calls 'git'."""
    return "/" in name or "\\" in name or bool(_DRIVE_LETTER_RE.match(name))


def _screen_version_only(args: list) -> Optional[str]:
    """Binaries reachable ONLY to answer 'what version is installed here'.

    Running an interpreter with anything else is code execution wearing a
    check's clothes."""
    if len(args) == 1 and args[0] in _VERSION_ONLY_FLAGS:
        return None
    return "only a --version probe is permitted for this binary"


def _screen_sc(args: list) -> Optional[str]:
    if _is_version_probe(args):
        return None
    sub = next((a for a in args if not a.startswith("/")), None)
    if sub is None or sub.lower() not in {"query", "queryex", "qc"}:
        return "sc: only query/queryex/qc are read-only"
    return None


def _screen_tail(args: list) -> Optional[str]:
    """`tail -f` never returns. The timeout would catch it, but burning the
    full budget on every run to learn nothing is not a check."""
    for a in args:
        if a in ("-f", "-F", "--follow") or a.startswith("--follow="):
            return "tail: follow mode never terminates"
    return None


#: binary basename -> optional screen over the remaining argv.
ALLOWED_BINARIES: dict = {
    "git": _screen_git,
    "grep": None,
    "rg": _screen_rg,
    "ls": None,
    "cat": None,
    "head": None,
    "tail": _screen_tail,
    "wc": None,
    "sort": _screen_sort,
    "uniq": _screen_uniq,
    "jq": _screen_jq,
    "find": _screen_find,
    "curl": _screen_curl,
    "docker": _screen_docker,
    "systemctl": _screen_systemctl,
    "ss": None,
    "netstat": _screen_netstat,
    "tasklist": None,
    "sc": _screen_sc,
    "sc.exe": _screen_sc,
    "npm": _screen_npm,
    "node": _screen_version_only,
    "python": _screen_version_only,
    "python3": _screen_version_only,
    "py": _screen_version_only,
    "uname": None,
    "hostname": None,
    "whoami": None,
    "date": None,
}

# Environment variables a check may see. Everything else -- every API key,
# token and credential in the daemon's environment -- is dropped, because
# "checks never receive credentials" is a promise the executor keeps, not a
# convention the author is trusted to honour.
_ENV_ALLOWLIST = (
    "PATH", "PATHEXT", "SystemRoot", "windir", "COMSPEC", "SystemDrive",
    "TEMP", "TMP", "TMPDIR", "HOME", "USERPROFILE", "HOMEDRIVE", "HOMEPATH",
    "LANG", "LC_ALL", "TZ", "NUMBER_OF_PROCESSORS", "OS", "PROCESSOR_ARCHITECTURE",
)

# Suppress a console-window flash per probe on Windows (insight #2404 class):
# a continuous suite fires many child processes and each console app may
# otherwise allocate a visible conhost.
_CREATE_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0


def _child_env() -> dict:
    env = {k: os.environ[k] for k in _ENV_ALLOWLIST if k in os.environ}
    # Never let a child inherit a proxy that could exfiltrate, and keep git
    # from opening an editor or prompting for credentials on a headless run.
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["GIT_OPTIONAL_LOCKS"] = "0"
    env["GIT_PAGER"] = "cat"
    env["NO_COLOR"] = "1"
    return env


def _run_argv(argv: list, cwd: Optional[Path], timeout: float) -> tuple:
    """Execute argv with NO shell. Returns (exit_code, combined_output, error).

    error is non-None only for executor-level faults (timeout, missing binary,
    OS refusal) -- never for a non-zero exit, which is a legitimate result."""
    try:
        p = subprocess.run(
            argv,
            cwd=str(cwd) if cwd else None,
            capture_output=True,
            text=True,
            timeout=timeout,
            env=_child_env(),
            shell=False,
            creationflags=_CREATE_NO_WINDOW,
        )
        out = ((p.stdout or "") + (p.stderr or ""))[:_READ_CAP]
        return p.returncode, out.strip(), None
    except subprocess.TimeoutExpired:
        return 124, "", f"timeout after {timeout:g}s"
    except FileNotFoundError as exc:
        return 127, "", f"binary not found: {exc}"
    except OSError as exc:
        return 126, "", f"exec refused: {exc}"


# ---------------------------------------------------------------------------
# Evidence handling
# ---------------------------------------------------------------------------

def scrub(text: str) -> str:
    """Cap and secret-scan text before it is persisted.

    A check that reads a config file can trivially pull a live credential into
    its evidence, and evidence lands in the corpus. If the secret scanner
    recognises one, the WHOLE fragment is replaced -- redacting in place would
    leave the surrounding shape, and the shape is often enough."""
    if not text:
        return ""
    hit = scan_content_secrets(text)
    if hit:
        return f"[redacted: evidence matched {hit}]"
    t = text.strip()
    if len(t) > _EVIDENCE_CAP:
        return t[:_EVIDENCE_CAP] + f"… (+{len(t) - _EVIDENCE_CAP} chars)"
    return t


def _clamp_timeout(spec: dict) -> float:
    try:
        t = float(spec.get("timeout_s") or _DEFAULT_TIMEOUT)
    except (TypeError, ValueError):
        return _DEFAULT_TIMEOUT
    return max(0.5, min(t, _MAX_TIMEOUT))


def _match(text: str, pattern: str, mode: str, ignore_case: bool) -> tuple:
    """Return (matched, sample). `sample` is the matching line, for the receipt."""
    if mode == "regex":
        flags = re.IGNORECASE if ignore_case else 0
        try:
            rx = re.compile(pattern, flags)
        except re.error as exc:
            raise ValueError(f"bad regex: {exc}") from exc
        for line in text.splitlines():
            if rx.search(line):
                return True, line.strip()
        return bool(rx.search(text)), ""
    hay = text.lower() if ignore_case else text
    needle = pattern.lower() if ignore_case else pattern
    if needle not in hay:
        return False, ""
    for line in text.splitlines():
        probe = line.lower() if ignore_case else line
        if needle in probe:
            return True, line.strip()
    return True, ""


# ---------------------------------------------------------------------------
# Path / host classification -- what makes a check device-specific
# ---------------------------------------------------------------------------

_DRIVE_ABS = re.compile(r"^[A-Za-z]:[\\/]")
_USER_HOME_ABS = re.compile(r"^/(?:home|Users|root)(?:/|$)")
_PRIVATE_HOST = re.compile(
    r"^(localhost|127\.\d+\.\d+\.\d+|10\.\d+\.\d+\.\d+|192\.168\.\d+\.\d+"
    r"|172\.(?:1[6-9]|2\d|3[01])\.\d+\.\d+|\[?::1\]?)$", re.IGNORECASE
)


def is_device_path(p: str) -> bool:
    """True when a path only means something on THIS machine."""
    if not p:
        return False
    return bool(_DRIVE_ABS.match(p) or _USER_HOME_ABS.match(p) or p.startswith("\\\\"))


def is_device_host(h: str) -> bool:
    if not h:
        return False
    return bool(_PRIVATE_HOST.match(h.strip()))


def _norm_path(p: str) -> str:
    try:
        return str(Path(p)).replace("\\", "/")
    except Exception:
        return p


# ---------------------------------------------------------------------------
# Authoring-time validation
#
# "Non-portable commands are rejected at authoring time -- specless beats
# spurious." Rejection here does NOT reject the save: the insight always
# lands, and the caller turns `reason` into a typed re-author proposal.
# ---------------------------------------------------------------------------

def validate_spec(kind: str, spec: Any) -> SpecVerdict:
    if kind not in KINDS:
        return SpecVerdict(False, f"unknown kind '{kind}' (expected one of: {', '.join(KINDS)})")
    if not isinstance(spec, dict):
        return SpecVerdict(False, "spec must be an object")

    fn = _VALIDATORS.get(kind)
    try:
        return fn(dict(spec))
    except Exception as exc:  # pragma: no cover — validators are total
        logger.warning("checks.validate_spec(%s) raised: %s", kind, exc)
        return SpecVerdict(False, f"spec validation error: {exc}")


def _v_file_contains(s: dict) -> SpecVerdict:
    path = (s.get("path") or "").strip()
    pattern = s.get("pattern")
    if not path:
        return SpecVerdict(False, "file_contains requires 'path'")
    if not pattern:
        return SpecVerdict(False, "file_contains requires 'pattern' (a check with no criterion proves nothing)")
    mode = (s.get("mode") or "substring").lower()
    if mode not in ("substring", "regex"):
        return SpecVerdict(False, "file_contains 'mode' must be 'substring' or 'regex'")
    if mode == "regex":
        try:
            re.compile(pattern)
        except re.error as exc:
            return SpecVerdict(False, f"file_contains 'pattern' is not a valid regex: {exc}")
    expect = (s.get("expect") or "present").lower()
    if expect not in ("present", "absent"):
        return SpecVerdict(False, "file_contains 'expect' must be 'present' or 'absent'")
    norm = {"path": path, "pattern": pattern, "mode": mode, "expect": expect,
            "ignore_case": bool(s.get("ignore_case", False))}
    if s.get("project"):
        norm["project"] = s["project"]
    adv = []
    if mode == "substring" and re.fullmatch(r"_[A-Za-z0-9_]+", pattern.strip()):
        adv.append("pattern targets a private symbol (leading underscore) — it is free to be "
                   "renamed; anchoring to a public contract or behaviour survives refactors")
    return SpecVerdict(True, None, norm, f"file:{_norm_path(path)}", is_device_path(path), adv)


def _v_config_key(s: dict) -> SpecVerdict:
    path = (s.get("path") or "").strip()
    key = (s.get("key") or "").strip()
    if not path:
        return SpecVerdict(False, "config_key requires 'path'")
    if not key:
        return SpecVerdict(False, "config_key requires 'key' (dotted path into the document)")
    expect = (s.get("expect") or "exists").lower()
    if expect not in ("exists", "absent", "equals", "matches"):
        return SpecVerdict(False, "config_key 'expect' must be exists|absent|equals|matches")
    if expect in ("equals", "matches") and s.get("value") in (None, ""):
        return SpecVerdict(False, f"config_key expect='{expect}' requires 'value'")
    if expect == "matches":
        try:
            re.compile(str(s.get("value")))
        except re.error as exc:
            return SpecVerdict(False, f"config_key 'value' is not a valid regex: {exc}")
    norm = {"path": path, "key": key, "expect": expect}
    if s.get("value") is not None:
        norm["value"] = s["value"]
    if s.get("project"):
        norm["project"] = s["project"]
    return SpecVerdict(True, None, norm, f"file:{_norm_path(path)}", is_device_path(path))


def _v_port(s: dict) -> SpecVerdict:
    host = (s.get("host") or "").strip()
    if not host:
        return SpecVerdict(False, "port requires 'host'")
    try:
        port = int(s.get("port"))
    except (TypeError, ValueError):
        return SpecVerdict(False, "port requires an integer 'port'")
    if not (1 <= port <= 65535):
        return SpecVerdict(False, f"port {port} out of range")
    expect = (s.get("expect") or "open").lower()
    if expect not in ("open", "closed"):
        return SpecVerdict(False, "port 'expect' must be 'open' or 'closed'")
    norm = {"host": host, "port": port, "expect": expect, "timeout_s": _clamp_timeout(s)}
    return SpecVerdict(True, None, norm, f"port:{host.lower()}:{port}", is_device_host(host))


def _v_http(s: dict) -> SpecVerdict:
    url = (s.get("url") or "").strip()
    if not url:
        return SpecVerdict(False, "http requires 'url'")
    if not re.match(r"^https?://", url, re.IGNORECASE):
        return SpecVerdict(False, "http 'url' must be http:// or https://")
    method = (s.get("method") or "GET").upper()
    if method != "GET":
        return SpecVerdict(False, "http is GET-only (a check never sends a request body)")
    status = s.get("expect_status")
    if status is not None:
        codes = status if isinstance(status, list) else [status]
        try:
            codes = [int(c) for c in codes]
        except (TypeError, ValueError):
            return SpecVerdict(False, "http 'expect_status' must be an int or list of ints")
        if any(not (100 <= c <= 599) for c in codes):
            return SpecVerdict(False, "http 'expect_status' out of range")
    for f in ("body_matches", "body_not_matches"):
        if s.get(f):
            try:
                re.compile(str(s[f]))
            except re.error as exc:
                return SpecVerdict(False, f"http '{f}' is not a valid regex: {exc}")
    norm = {"url": url, "method": "GET", "timeout_s": _clamp_timeout(s)}
    for f in ("expect_status", "body_matches", "body_not_matches"):
        if s.get(f) is not None:
            norm[f] = s[f]
    host = ""
    m = re.match(r"^https?://([^/:\s]+)", url, re.IGNORECASE)
    if m:
        host = m.group(1)
    return SpecVerdict(True, None, norm, f"http:GET {url}", is_device_host(host))


_REV_RANGE_RE = re.compile(r"^[A-Za-z0-9_./^~@{}\-]+(\.\.\.?[A-Za-z0-9_./^~@{}\-]+)?$")


def _v_git_history(s: dict) -> SpecVerdict:
    repo = (s.get("repo") or "").strip()
    project = (s.get("project") or "").strip()
    if not repo and not project:
        return SpecVerdict(False, "git_history requires 'repo' (a path) or 'project' (a slug resolved on this device)")
    mode = (s.get("mode") or "log").lower()
    if mode not in ("log", "file_at_rev"):
        return SpecVerdict(False, "git_history 'mode' must be 'log' or 'file_at_rev'")
    matches = s.get("matches")
    if not matches:
        return SpecVerdict(False, "git_history requires 'matches' (an output criterion — a bare exit code proves nothing)")
    try:
        re.compile(str(matches))
    except re.error as exc:
        return SpecVerdict(False, f"git_history 'matches' is not a valid regex: {exc}")
    rev = (s.get("rev") or s.get("rev_range") or "").strip()
    if rev:
        if rev.startswith("-") or not _REV_RANGE_RE.match(rev):
            return SpecVerdict(False, f"git_history 'rev' is not a plain revision/range: {rev!r}")
    if mode == "file_at_rev" and not (s.get("path") or "").strip():
        return SpecVerdict(False, "git_history mode='file_at_rev' requires 'path'")
    path = (s.get("path") or "").strip()
    if path.startswith("-"):
        return SpecVerdict(False, "git_history 'path' may not start with '-'")
    expect = (s.get("expect") or "present").lower()
    if expect not in ("present", "absent"):
        return SpecVerdict(False, "git_history 'expect' must be 'present' or 'absent'")
    norm = {"mode": mode, "matches": str(matches), "expect": expect}
    if repo:
        norm["repo"] = repo
    if project:
        norm["project"] = project
    if rev:
        norm["rev"] = rev
    if path:
        norm["path"] = path
    fp = f"git:{_norm_path(repo)}" if repo else f"git:project:{project}"
    return SpecVerdict(True, None, norm, fp, is_device_path(repo))


def _v_command_output(s: dict) -> SpecVerdict:
    argv = s.get("argv")
    if isinstance(argv, str):
        return SpecVerdict(
            False,
            "command_output takes 'argv' as a LIST of arguments, never a shell string "
            "(there is no shell: pipes, redirects and substitutions cannot be interpreted)",
        )
    if not isinstance(argv, list) or not argv:
        return SpecVerdict(False, "command_output requires a non-empty 'argv' list")
    argv = [str(a) for a in argv]
    for a in argv:
        if "\x00" in a or "\n" in a or "\r" in a:
            return SpecVerdict(False, "command_output argv entries may not contain control characters")
    if _has_path_component(argv[0]):
        return SpecVerdict(
            False,
            f"command_output argv[0] ({argv[0]!r}) must be a BARE command name, never a path — "
            "a path lets argv[0] name any file on disk that happens to share an allowed "
            "binary's name, which is not the same binary the allowlist means to trust. "
            "The executor resolves the real tool from PATH at execution time",
        )
    binary = argv[0].lower()
    if binary not in ALLOWED_BINARIES:
        return SpecVerdict(
            False,
            f"command_output binary '{binary}' is not on the read-only allowlist "
            f"({', '.join(sorted(ALLOWED_BINARIES))})",
        )
    screen = ALLOWED_BINARIES[binary]
    if screen is not None:
        bad = screen(argv[1:])
        if bad:
            return SpecVerdict(False, f"command_output rejected: {bad}")

    expect = s.get("expect") if isinstance(s.get("expect"), dict) else {}
    out_keys = [k for k in ("stdout_matches", "stdout_not_matches", "equals") if expect.get(k)]
    if not out_keys:
        return SpecVerdict(
            False,
            "command_output requires an output assertion (stdout_matches / stdout_not_matches / "
            "equals). A bare exit-0 proves the command ran, not that anything is true",
        )
    for k in ("stdout_matches", "stdout_not_matches"):
        if expect.get(k):
            try:
                re.compile(str(expect[k]))
            except re.error as exc:
                return SpecVerdict(False, f"command_output '{k}' is not a valid regex: {exc}")
    norm_expect = {k: expect[k] for k in out_keys}
    if expect.get("exit") is not None:
        try:
            norm_expect["exit"] = int(expect["exit"])
        except (TypeError, ValueError):
            return SpecVerdict(False, "command_output 'expect.exit' must be an integer")

    norm = {"argv": argv, "expect": norm_expect, "timeout_s": _clamp_timeout(s)}
    cwd = (s.get("cwd") or "").strip()
    if cwd:
        norm["cwd"] = cwd
    if s.get("project"):
        norm["project"] = s["project"]

    device = is_device_path(cwd) or any(is_device_path(a) for a in argv)
    fp = "cmd:" + binary + ":" + hashlib.sha1("\x1f".join(argv).encode("utf-8")).hexdigest()[:16]
    return SpecVerdict(True, None, norm, fp, device)


def _v_judged(s: dict) -> SpecVerdict:
    question = (s.get("question") or "").strip()
    if not question:
        return SpecVerdict(False, "judged requires a 'question' stating a concrete proposition")
    if "?" not in question and len(question.split()) < 4:
        return SpecVerdict(False, "judged 'question' must state a concrete, self-contained proposition")
    evidence = s.get("evidence")
    if not isinstance(evidence, list) or not evidence:
        return SpecVerdict(
            False,
            "judged requires 'evidence': a list of named sources the model reads. Self-containment "
            "is the admission bar — a question that names no evidence is story, not a check",
        )
    norm = {"question": question, "evidence": [str(e) for e in evidence]}
    return SpecVerdict(True, None, norm, None, False,
                       ["judged checks are stored but never executed without a key"])


_VALIDATORS = {
    "file_contains": _v_file_contains,
    "config_key": _v_config_key,
    "port": _v_port,
    "http": _v_http,
    "git_history": _v_git_history,
    "command_output": _v_command_output,
    "judged": _v_judged,
}


# ---------------------------------------------------------------------------
# Execution context
# ---------------------------------------------------------------------------

@dataclass
class ExecContext:
    """Everything the executor needs that is NOT in the spec.

    `resolve_root` maps a project slug to a directory ON THIS DEVICE (or None
    when the repo simply is not here -- which is `unverifiable_here`, never a
    fail). `device_id` decides whether a device-scoped assertion may run at
    all."""
    resolve_root: Any = None                 # Callable[[str], Optional[Path]]
    device_id: Optional[str] = None
    allow_network: bool = True

    def root_for(self, project: Optional[str]) -> Optional[Path]:
        if not project or self.resolve_root is None:
            return None
        try:
            return self.resolve_root(project)
        except Exception as exc:
            logger.debug("checks: resolve_root(%s) failed: %s", project, exc)
            return None


def _resolve_path(raw: str, spec: dict, ctx: ExecContext) -> Optional[Path]:
    """Absolute paths are used as-is; relative ones resolve against the spec's
    project root on this device. Returns None when a relative path has no root
    here -- the caller yields unverifiable_here."""
    p = Path(raw)
    if p.is_absolute() or _DRIVE_ABS.match(raw):
        return p
    root = ctx.root_for(spec.get("project"))
    if root is None:
        return None
    return root / raw


# ---------------------------------------------------------------------------
# The six mechanical kinds
# ---------------------------------------------------------------------------

def _read_text(path: Path) -> tuple:
    """Return (text, truncated). `truncated=True` means there was more file
    beyond what we read -- the caller must not treat a no-match as a
    definitive fail in that case, only a match (found early, truncation
    irrelevant) or a parse failure (also definitive) are trustworthy."""
    with io.open(path, "r", encoding="utf-8", errors="replace") as fh:
        text = fh.read(_FILE_READ_CAP + 1)
    truncated = len(text) > _FILE_READ_CAP
    if truncated:
        text = text[:_FILE_READ_CAP]
    return text, truncated


def _cached_file_read(path: Path, substrate_cache: Optional[dict]) -> tuple:
    """Return (text, truncated, error) for one file, reading at most once per
    cache. `error` is None | 'missing' | 'dir' | an OSError string.

    THE-LOOP step 2 dedup: "fifty assertions about one unchanged file must
    cost one grep." The cache holds the RAW READ ONLY, never a verdict — two
    assertions sharing a substrate can carry different patterns/keys, so only
    the I/O is shared; each caller still evaluates its own criterion against
    the shared text. `substrate_cache` is a plain dict the caller owns for the
    lifetime of one drain tick (a sweep batch or one access-triggered batch);
    passing None (the default, and what birth-run / on-demand runs use)
    disables caching entirely and this degrades to a fresh read every time."""
    key = ("file", str(path))
    if substrate_cache is not None and key in substrate_cache:
        return substrate_cache[key]
    if not path.exists():
        result = (None, False, "missing")
    elif path.is_dir():
        result = (None, False, "dir")
    else:
        try:
            text, truncated = _read_text(path)
            result = (text, truncated, None)
        except OSError as exc:
            result = (None, False, str(exc))
    if substrate_cache is not None:
        substrate_cache[key] = result
    return result


def _x_file_contains(spec: dict, ctx: ExecContext,
                      substrate_cache: Optional[dict] = None) -> CheckResult:
    raw = spec["path"]
    path = _resolve_path(raw, spec, ctx)
    if path is None:
        return CheckResult("unverifiable_here", None,
                           f"file_contains {raw}", "",
                           "relative path and no project root on this device")
    receipt = f"file_contains {path} /{spec['pattern']}/ ({spec['mode']}, expect {spec['expect']})"
    text, truncated, err = _cached_file_read(path, substrate_cache)
    if err == "missing":
        return CheckResult("unverifiable_here", False, receipt, "",
                           "target file does not exist")
    if err == "dir":
        return CheckResult("error", True, receipt, "", "target is a directory")
    if err:
        return CheckResult("error", True, receipt, "", "unreadable", error=err)
    try:
        found, sample = _match(text, spec["pattern"], spec["mode"], spec.get("ignore_case", False))
    except ValueError as exc:
        return CheckResult("error", True, receipt, "", "bad pattern", error=str(exc))
    if truncated and not found:
        # A match found in the read portion is still definitive (present, or
        # -- for expect=absent -- proof the pattern is NOT absent). Only the
        # negative is uncertain under truncation: the pattern could still be
        # in the part we didn't read. Reporting fail here would be exactly
        # the false-negative this cap exists to prevent.
        return CheckResult("unverifiable_here", True, receipt, "",
                           f"file exceeds the {_FILE_READ_CAP // (1024*1024)}MB read cap; "
                           "no match in the portion read, but the rest is unsearched")
    want = spec["expect"] == "present"
    ok = (found == want)
    evidence = scrub(sample) if sample else ("match found" if found else "no match in file")
    return CheckResult("pass" if ok else "fail", True, receipt, evidence,
                       None if ok else ("pattern absent" if want else "pattern present"))


def _load_config(path: Path) -> tuple:
    """Return (document, error_reason, truncated). Format from the extension;
    a parser is only ever asked to READ.

    `.toml` deliberately reads the WHOLE file with no cap (tomllib needs a
    complete document to parse at all -- an unbounded correct read beats a
    capped one that guarantees a parse failure). Every line-based format goes
    through `_read_text`'s cap + truncation flag instead, same as
    file_contains, since those formats can produce a plausible-looking partial
    document under truncation rather than a clean parse error."""
    suffix = path.suffix.lower()
    name = path.name.lower()
    try:
        if suffix == ".json":
            text, truncated = _read_text(path)
            return json.loads(text), None, truncated
        if suffix == ".toml":
            if tomllib is None:
                return None, "toml parser unavailable", False
            with io.open(path, "rb") as fh:
                return tomllib.load(fh), None, False
        if suffix in (".ini", ".cfg", ".conf", ".properties"):
            text, truncated = _read_text(path)
            cp = configparser.ConfigParser(strict=False, interpolation=None)
            cp.read_string(text)
            return {s: dict(cp.items(s)) for s in cp.sections()}, None, truncated
        if suffix == ".env" or name.startswith(".env"):
            text, truncated = _read_text(path)
            doc = {}
            for line in text.splitlines():
                line = line.strip()
                if not line or line.startswith("#") or "=" not in line:
                    continue
                k, v = line.split("=", 1)
                doc[k.strip()] = v.strip().strip("'\"")
            return doc, None, truncated
        if suffix in (".yaml", ".yml"):
            # No YAML parser ships with the engine, and adding one to read a
            # key is not worth the dependency. A flat line-scoped scan answers
            # the overwhelmingly common "does key X say Y" without pretending
            # to understand anchors, merges or nesting.
            text, truncated = _read_text(path)
            doc = {}
            for line in text.splitlines():
                m = re.match(r"^\s*([A-Za-z0-9_.\-]+)\s*:\s*(.*?)\s*$", line)
                if m and m.group(2) != "":
                    doc.setdefault(m.group(1), m.group(2).strip("'\""))
            return doc, None, truncated
    except Exception as exc:
        return None, f"parse failed: {exc}", False
    return None, f"unsupported config format '{suffix or path.name}'", False


def _dig(doc: Any, key: str) -> tuple:
    """Walk a dotted key path. Returns (found, value)."""
    cur = doc
    for part in key.split("."):
        if isinstance(cur, dict) and part in cur:
            cur = cur[part]
            continue
        if isinstance(cur, list):
            try:
                cur = cur[int(part)]
                continue
            except (ValueError, IndexError):
                return False, None
        return False, None
    return True, cur


def _cached_config_load(path: Path, substrate_cache: Optional[dict]) -> Optional[tuple]:
    """Return (document, error_reason, truncated), or None if the file does
    not exist — parsed at most once per cache. Same read-once-apply-many
    shape as `_cached_file_read`; the parsed document is safe to share
    because every `config_key` assertion still runs its own `_dig` against
    it, so a shared parse never substitutes for a shared verdict."""
    key = ("config", str(path))
    if substrate_cache is not None and key in substrate_cache:
        return substrate_cache[key]
    result = _load_config(path) if path.exists() else None
    if substrate_cache is not None:
        substrate_cache[key] = result
    return result


def _x_config_key(spec: dict, ctx: ExecContext,
                   substrate_cache: Optional[dict] = None) -> CheckResult:
    raw = spec["path"]
    path = _resolve_path(raw, spec, ctx)
    if path is None:
        return CheckResult("unverifiable_here", None, f"config_key {raw}:{spec['key']}", "",
                           "relative path and no project root on this device")
    receipt = f"config_key {path}:{spec['key']} expect {spec['expect']}"
    loaded = _cached_config_load(path, substrate_cache)
    if loaded is None:
        return CheckResult("unverifiable_here", False, receipt, "", "target file does not exist")
    doc, err, truncated = loaded
    if err:
        # The file is there but could not be read as a document: the check did
        # not execute, so it cannot report failing.
        return CheckResult("unverifiable_here", True, receipt, "", err)
    found, value = _dig(doc, spec["key"])
    if truncated and not found:
        # Same rule as file_contains: a partial document can only prove a key
        # IS there, never that it isn't -- the rest is unread.
        return CheckResult("unverifiable_here", True, receipt, "",
                           f"file exceeds the {_FILE_READ_CAP // (1024*1024)}MB read cap; "
                           "key not found in the portion read, but the rest is unsearched")
    expect = spec["expect"]
    if expect == "exists":
        ok = found
    elif expect == "absent":
        ok = not found
    elif expect == "equals":
        ok = found and str(value) == str(spec.get("value"))
    else:  # matches
        ok = bool(found and re.search(str(spec.get("value")), str(value)))
    evidence = scrub(f"{spec['key']} = {value!r}" if found else f"{spec['key']} not present")
    return CheckResult("pass" if ok else "fail", True, receipt, evidence,
                       None if ok else f"expect {expect} not satisfied")


def _x_port(spec: dict, ctx: ExecContext,
            substrate_cache: Optional[dict] = None) -> CheckResult:
    host, port = spec["host"], int(spec["port"])
    receipt = f"port {host}:{port} expect {spec['expect']}"
    if not ctx.allow_network:
        return CheckResult("unverifiable_here", None, receipt, "", "network checks disabled")
    timeout = float(spec.get("timeout_s") or _DEFAULT_TIMEOUT)
    try:
        socket.getaddrinfo(host, port, proto=socket.IPPROTO_TCP)
    except socket.gaierror as exc:
        # The name does not resolve HERE. That is a statement about this
        # machine's view, not about whether the service exists.
        return CheckResult("unverifiable_here", None, receipt, "", f"dns: {exc}")
    open_ = None
    detail = ""
    for attempt in (1, 2):
        try:
            with socket.create_connection((host, port), timeout=timeout):
                open_, detail = True, "connection accepted"
            break
        except ConnectionRefusedError:
            # The host answered with a refusal: it is reachable and nothing is
            # listening. That is evidence, so it is allowed to be definitive.
            open_, detail = False, "connection refused"
            break
        except (socket.timeout, TimeoutError):
            detail = "timed out"
        except OSError as exc:
            detail = f"unreachable: {exc}"
        if attempt == 1:
            time.sleep(0.25)
    if open_ is None:
        return CheckResult("unverifiable_here", None, receipt, "", detail)
    want_open = spec["expect"] == "open"
    ok = (open_ == want_open)
    return CheckResult("pass" if ok else "fail", True, receipt, scrub(detail),
                       None if ok else f"port is {'open' if open_ else 'closed'}")


_REFUSED_ERRNOS = {61, 111, 10061}     # ECONNREFUSED on macOS / Linux / Windows


def _conn_error_class(exc: BaseException) -> str:
    """'refused' | 'dns' | 'transient'.

    The distinction decides whether a network check is allowed to be
    definitive. A REFUSAL means the host answered -- it is reachable and
    nothing is listening, which is evidence. Silence (timeout, unroutable
    network) and a name that does not resolve here are statements about this
    machine's vantage point, not about the world."""
    seen, cur = 0, exc
    while cur is not None and seen < 6:
        errno_ = getattr(cur, "errno", None)
        if errno_ in _REFUSED_ERRNOS:
            return "refused"
        if isinstance(cur, socket.gaierror):
            return "dns"
        text = str(cur).lower()
        if "refused" in text:
            return "refused"
        if "getaddrinfo" in text or "name or service not known" in text or "nodename nor servname" in text:
            return "dns"
        cur = cur.__cause__ or cur.__context__
        seen += 1
    return "transient"


def _http_get(url: str, timeout: float) -> tuple:
    """Return (status, body, error, error_class). GET only, no request body,
    size-capped. error_class is None on success, else see _conn_error_class."""
    try:
        import httpx
    except ImportError:
        httpx = None  # type: ignore
    if httpx is not None:
        try:
            with httpx.Client(timeout=timeout, follow_redirects=True) as client:
                r = client.get(url)
                return r.status_code, r.text[:_READ_CAP], None, None
        except Exception as exc:
            return None, "", f"{type(exc).__name__}: {exc}", _conn_error_class(exc)
    try:
        import urllib.error
        import urllib.request
        req = urllib.request.Request(url, method="GET")
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read(_READ_CAP).decode("utf-8", errors="replace")
            return resp.status, body, None, None
    except urllib.error.HTTPError as exc:
        return exc.code, "", None, None
    except Exception as exc:
        return None, "", f"{type(exc).__name__}: {exc}", _conn_error_class(exc)


def _cached_http_fetch(url: str, timeout: float, substrate_cache: Optional[dict]) -> tuple:
    """Return (status, body, err, ecls), fetched at most once per cache.

    The "never a fail on the first miss" one-retry policy is applied HERE,
    once, before the result is cached — so a cache hit from a second
    assertion on the same URL never re-triggers the retry (it would only
    delay a result the first caller already resolved) and never loses it
    (the retried outcome is exactly what gets cached and shared).

    `timeout` is part of the cache key, not just an argument: unlike a file
    read or a config parse, the fetch RESULT can depend on how long the
    caller was willing to wait (a slow endpoint reads as `pass` under a 10s
    budget and `unverifiable_here` under a 0.3s one). Two assertions on the
    same URL with different timeouts must never share a cache entry — if
    they did, whichever one ran first would silently hand its timeout
    budget's outcome to the other, order-dependently. Two assertions that
    DO carry the same timeout (the common case: most callers use the
    default) still dedup exactly as before."""
    key = ("http", url, timeout)
    if substrate_cache is not None and key in substrate_cache:
        return substrate_cache[key]
    status, body, err, ecls = _http_get(url, timeout)
    if status is None and ecls != "refused":
        time.sleep(0.25)
        status, body, err, ecls = _http_get(url, timeout)
    result = (status, body, err, ecls)
    if substrate_cache is not None:
        substrate_cache[key] = result
    return result


def _x_http(spec: dict, ctx: ExecContext,
            substrate_cache: Optional[dict] = None) -> CheckResult:
    url = spec["url"]
    receipt = f"http GET {url}"
    if not ctx.allow_network:
        return CheckResult("unverifiable_here", None, receipt, "", "network checks disabled")
    timeout = float(spec.get("timeout_s") or _DEFAULT_TIMEOUT)
    status, body, err, ecls = _cached_http_fetch(url, timeout, substrate_cache)
    if status is None and ecls == "refused":
        # The host answered with a refusal: reachable, nothing listening. That
        # is evidence, so it is allowed to be definitive -- and there is
        # nothing to gain by retrying it.
        return CheckResult("fail", True, receipt, scrub(err or "connection refused"),
                           "connection refused — nothing is listening there")
    if status is None:
        # No HTTP response at all: DNS, routing, TLS or silence. This machine
        # could not see the evidence -- never a fail on that basis.
        return CheckResult("unverifiable_here", None, receipt, "", f"no response ({err})")

    want = spec.get("expect_status")
    if want is None:
        ok = 200 <= status < 300
        why = f"status {status} not 2xx"
    else:
        codes = want if isinstance(want, list) else [want]
        ok = status in [int(c) for c in codes]
        why = f"status {status} not in {codes}"
    detail = f"HTTP {status}"
    if ok and spec.get("body_matches"):
        if not re.search(str(spec["body_matches"]), body):
            ok, why = False, "body did not match"
        else:
            detail += "; body matched"
    if ok and spec.get("body_not_matches"):
        if re.search(str(spec["body_not_matches"]), body):
            ok, why = False, "body matched a forbidden pattern"
    return CheckResult("pass" if ok else "fail", True, receipt, scrub(detail),
                       None if ok else why)


def _git_repo_dir(spec: dict, ctx: ExecContext) -> Optional[Path]:
    raw = (spec.get("repo") or "").strip()
    if raw:
        p = _resolve_path(raw, spec, ctx)
        return p
    return ctx.root_for(spec.get("project"))


def _x_git_history(spec: dict, ctx: ExecContext,
                    substrate_cache: Optional[dict] = None) -> CheckResult:
    repo = _git_repo_dir(spec, ctx)
    label = spec.get("repo") or f"project:{spec.get('project')}"
    if repo is None:
        return CheckResult("unverifiable_here", None, f"git_history {label}", "",
                           "repository is not on this device")
    if not repo.exists() or not (repo / ".git").exists():
        # "A repo you do not have can never make a claim false here."
        return CheckResult("unverifiable_here", None, f"git_history {label}", "",
                           "repository is not on this device")
    if shutil.which("git") is None:
        return CheckResult("unverifiable_here", None, f"git_history {label}", "",
                           "git is not installed here")

    if spec["mode"] == "file_at_rev":
        rev = spec.get("rev") or "HEAD"
        argv = ["git", "-C", str(repo), "show", f"{rev}:{spec['path']}"]
    else:
        argv = ["git", "-C", str(repo), "log", "--pretty=%h%x09%ad%x09%s",
                "--date=short", "-n", "200"]
        if spec.get("rev"):
            argv.append(spec["rev"])
        if spec.get("path"):
            argv += ["--", spec["path"]]

    receipt = "git_history " + " ".join(argv[3:]) + f" @ {repo}"
    code, out, err = _run_argv(argv, repo, _DEFAULT_TIMEOUT)
    if err:
        return CheckResult("error", True, receipt, "", "git invocation failed", error=err)
    if code != 0 and spec["mode"] == "file_at_rev":
        # A path missing at that revision IS the answer for expect='absent'.
        matched = False
    elif code != 0:
        return CheckResult("unverifiable_here", True, receipt, scrub(out),
                           f"git exited {code}")
    else:
        matched = bool(re.search(spec["matches"], out))
        if spec["mode"] == "file_at_rev":
            matched = bool(re.search(spec["matches"], out))
    want = spec["expect"] == "present"
    ok = (matched == want)
    sample = ""
    if matched:
        for line in out.splitlines():
            if re.search(spec["matches"], line):
                sample = line
                break
    evidence = scrub(sample or ("matched" if matched else "no match in git output"))
    return CheckResult("pass" if ok else "fail", True, receipt, evidence,
                       None if ok else ("no match in git history" if want else "unexpected match"))


def _x_command_output(spec: dict, ctx: ExecContext,
                       substrate_cache: Optional[dict] = None) -> CheckResult:
    argv = list(spec["argv"])
    binary = argv[0]
    receipt = "command_output " + " ".join(argv)

    # Re-screen at EXECUTION time, not just at authoring time. A row can be
    # edited, imported, or restored from a backup written by an older build;
    # the allowlist has to hold at the moment of execution or it is decoration.
    # This also re-enforces the bare-command-name rule below: a row saved
    # before that rule existed must not get a pass on age.
    verdict = validate_spec("command_output", spec)
    if not verdict.ok:
        return CheckResult("error", None, receipt, "", "spec rejected at execution",
                           error=verdict.reason)

    # Resolve the BARE name to one concrete path via the OS's own search, and
    # execute exactly that resolved path -- never argv[0] as typed. This is
    # what makes the binary allowlist mean "the real git", not "whatever file
    # on this filesystem happens to be named git": there is no argv[0] a spec
    # can supply that names a file directly, so there is nothing here for a
    # path-based impersonation to attach to.
    resolved = shutil.which(binary)
    if resolved is None:
        return CheckResult("unverifiable_here", False, receipt, "",
                           f"'{binary}' is not installed here")
    argv = [resolved] + argv[1:]

    cwd = None
    if spec.get("cwd"):
        cwd = _resolve_path(spec["cwd"], spec, ctx)
        if cwd is None or not cwd.exists():
            return CheckResult("unverifiable_here", False, receipt, "",
                               "working directory is not on this device")
    elif spec.get("project"):
        cwd = ctx.root_for(spec["project"])
        if cwd is None:
            return CheckResult("unverifiable_here", None, receipt, "",
                               "project root is not on this device")

    code, out, err = _run_argv(argv, cwd, float(spec.get("timeout_s") or _DEFAULT_TIMEOUT))
    if err:
        return CheckResult("error", True, receipt, "", "command did not complete", error=err)

    expect = spec.get("expect") or {}
    ok, why = True, None
    if expect.get("exit") is not None and code != int(expect["exit"]):
        ok, why = False, f"exit {code}, expected {expect['exit']}"
    if ok and expect.get("stdout_matches") and not re.search(str(expect["stdout_matches"]), out):
        ok, why = False, "output did not match"
    if ok and expect.get("stdout_not_matches") and re.search(str(expect["stdout_not_matches"]), out):
        ok, why = False, "output matched a forbidden pattern"
    if ok and expect.get("equals") is not None and out.strip() != str(expect["equals"]).strip():
        ok, why = False, "output did not equal the expected value"
    return CheckResult("pass" if ok else "fail", True, receipt, scrub(out or f"exit {code}"), why)


def _x_judged(spec: dict, ctx: ExecContext,
              substrate_cache: Optional[dict] = None) -> CheckResult:
    return CheckResult("unverifiable_here", None,
                       f"judged: {spec.get('question', '')[:120]}", "",
                       "judged checks require a model key; stored, not executed")


_EXECUTORS = {
    "file_contains": _x_file_contains,
    "config_key": _x_config_key,
    "port": _x_port,
    "http": _x_http,
    "git_history": _x_git_history,
    "command_output": _x_command_output,
    "judged": _x_judged,
}


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------

def run_check(kind: str, spec: dict, ctx: Optional[ExecContext] = None,
              host_scope: str = "portable", trust: str = "local",
              substrate_cache: Optional[dict] = None) -> CheckResult:
    """Execute one check. Never raises; every failure path is an outcome.

    `host_scope` mismatch and imported-but-unadopted `command_output` both
    yield unverifiable_here: they are reasons this machine declines to decide,
    which is exactly what unverifiable_here means.

    `substrate_cache`: an optional dict the CALLER owns across a batch of
    calls (one sweep tick, one access-triggered batch). file_contains,
    config_key and http read through it so N assertions sharing one
    substrate cost one read/fetch, not N (THE-LOOP step 2). Omit it (the
    default) for a single ad-hoc run — birth-run and the on-demand
    `/assertions/run` endpoint both do, correctly: there is nothing to share
    across a batch of one."""
    ctx = ctx or ExecContext()
    t0 = time.perf_counter()

    def _stamp(res: CheckResult) -> CheckResult:
        res.duration_ms = int((time.perf_counter() - t0) * 1000)
        return res

    if kind not in _EXECUTORS:
        return _stamp(CheckResult("error", None, "", "", f"unknown kind '{kind}'"))

    if host_scope and host_scope.startswith("device:"):
        want = host_scope.split(":", 1)[1]
        if ctx.device_id and want and want != ctx.device_id:
            return _stamp(CheckResult("unverifiable_here", None, f"{kind} (host-specific)", "",
                                      "authored for a different host"))

    if trust == "imported" and kind == "command_output":
        # A command that arrived from another machine is a hypothesis about
        # what to RUN, and running it is the one thing that cannot be undone.
        return _stamp(CheckResult("unverifiable_here", None, f"{kind} (imported)", "",
                                  "imported command checks require explicit adoption"))

    try:
        return _stamp(_EXECUTORS[kind](spec, ctx, substrate_cache))
    except Exception as exc:  # pragma: no cover — executors are defensive
        logger.warning("checks.run_check(%s) raised: %s", kind, exc)
        return _stamp(CheckResult("error", None, f"{kind}", "", "executor fault", error=str(exc)))


def state_for(outcome: str, previous_state: str = "unchecked") -> str:
    """Map a run outcome onto the assertion's stored state.

    Only pass/fail move it. unverifiable_here and error leave the state
    untouched -- time and inability are not evidence."""
    if outcome == "pass":
        return "passing"
    if outcome == "fail":
        return "failing"
    return previous_state or "unchecked"
