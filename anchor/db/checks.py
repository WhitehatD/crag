# coding: utf-8
"""The reader -- obtains the replies that ARE the memory (docs/THE-LOOP.md §4).

crag keeps the question and treats the reply as the memory. This module asks:
it takes a check's `kind` + `spec`, opens whatever the question addresses, and
reports WHAT CAME BACK. It decides nothing. There is no expectation in a spec,
no comparison against one, and no pass or fail anywhere in this file -- an
earlier design had all three and broke three ways (§3, "Results, not
verdicts"): a pass could be vacuous (76% of the legacy corpus would have
passed against an empty file), a failure could be noise (a busy port reported
as "this memory is false"), and anything pass/fail could not settle had
nowhere to live.

WHAT THIS IS NOT
----------------
It is not a place where an agent runs commands, and as of this rewrite that
is structural, not policy (§4: "running is the agent's. A command a note
supplied is never executed by crag; that capability does not exist in the
component." / §11: "crag runs no command a note supplied"). The asymmetry
that used to set a security bar here still explains WHY that line is drawn
where it is: a Bash tool call is approved once and runs once with a human
watching; a check saved once would otherwise run FOREVER, UNATTENDED, and
under Sharing eventually arrive from another machine. crag does not try to
sandbox that risk with a denylist or an allowlist any more -- it removes the
capability instead.

So of the six mechanical kinds, five never let the author supply a command at
all -- they are PARAMETERIZED TEMPLATES, a spec never code:

    file_contains   pure Python: open + substring/regex
    config_key      json / tomllib / configparser / dotenv / yaml-lite
    port            socket.create_connection
    http            httpx or urllib, GET only, no request body, size-capped
    git_history     THE READER builds the argv from typed fields -- crag
                    owns the invocation (fixed to `git log`/`git show`), the
                    author only supplies VALUES (a rev, a path, a match
                    regex), never a binary or a flag. §4 lists "query git"
                    under "reading is crag's", not under "running is the
                    agent's" -- this is a read, not an exception to the rule
                    below.

`command_output` is the sixth: the author supplies the WHOLE argv -- which
binary, which subcommand, which flags. That is "a command a note supplied",
and crag never runs it, full stop -- not behind an allowlist, not with a
screen, not for a locally-authored check either. It is still an authorable
kind (`_v_command_output` validates its SHAPE: a non-empty argv list, no
control characters -- well-formed enough to be captured and compared later,
not "safe to execute here", because it never runs here). Every attempt to
read one returns UNREACHABLE with an honest reason. It stays NEEDS THE AGENT
until a real invocation's argv is captured byte-for-byte (THE-LOOP §13 item
5, not built yet) or its reply is reported directly (item 8, not built yet).

THE READER CONTRACT (§4)
------------------------
Every reader here, and every reader added later, reduces one attempted read to
exactly one of three outcomes. This is what makes the states in §5 exhaustive
by interface rather than by diagram:

    UNREACHABLE   no representation was obtained AT ALL -- no route, refused,
                  timed out, TLS failed, the repo is not cloned here, this
                  machine declines to look.
    ABSENT        the binding was opened and the addressed thing was
                  POSITIVELY not in it. Never a timeout, never an error that
                  merely resembles one.
    REPLY(text)   a representation came back, whatever it says. Wider than it
                  looks, on purpose: an HTTP 403 with a body, a database error
                  response, a malformed payload are all REPLY. The server
                  answered; what it answered is the reply, recorded verbatim.
                  An EMPTY reply is a valid reply -- the file exists and says
                  nothing matching.

`derive_state` below maps (outcome, reply, the previous reply IN THIS LANE)
onto the stored state. Nothing in this module ever looks at a lane; it hands
back one observation and the store sequences it.

House style: pure functions. Nothing here opens a database, holds a lock, or
mutates anything -- the reader reads the world and reports. Persistence is
db/checks_store.py's job.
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

import repo_identity  # noqa: E402 — the repo-anchored path primitive (§5);
                      # a hard dependency, not a local/try-import, since
                      # every file-shaped substrate_fp goes through it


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

#: The reader contract's three outcomes (§4). Exhaustive by interface: a new
#: reader implements these three and can never add a fourth.
OUTCOMES: tuple = ("REPLY", "ABSENT", "UNREACHABLE")

# Caps. A reply is stored verbatim in full; these bound what is CARRIED as a
# receipt/reply payload through this module, not a correctness bound.
_READ_CAP = 64 * 1024        # bytes pulled from an HTTP body / command output
                              # before scrubbing -- a transport cap, not the
                              # reply cap below.

# Separate, much larger cap for file_contains/config_key: reading a file to
# search it is not "evidence", it's the WHOLE INPUT to the check. A check
# that silently reads only a truncated prefix, finds no match, and reports a
# confident REPLY("") on a file that in fact contains the pattern is worse
# than UNREACHABLE — a wrong answer delivered with full confidence. 8MB
# comfortably covers any real source file; _read_text also reports whether it
# truncated, so the caller can downgrade a no-match-under-truncation to
# UNREACHABLE instead of a false empty reply.
_FILE_READ_CAP = 8 * 1024 * 1024
_REPLY_CAP = 2000            # chars persisted per reply after scrub()
_DEFAULT_TIMEOUT = 10.0
_MAX_TIMEOUT = 30.0


@dataclass
class CheckResult:
    """What one attempted read of one check produced -- the reader contract's
    three outcomes (§4), never a verdict. `reply` is None for ABSENT/
    UNREACHABLE (there is nothing to store); for REPLY it is the verbatim
    (scrubbed, capped) text that came back, and an empty string is a valid
    reply -- the thing was opened and said nothing matching."""
    outcome: str                                  # see OUTCOMES
    reply: Optional[str] = None
    receipt: str = ""                             # the exact read that was attempted
    reason: str = ""                               # machine-readable why, esp. for ABSENT/UNREACHABLE
    duration_ms: int = 0
    error: Optional[str] = None                    # reader-fault detail (timeout, OS refusal, ...)
    locations: Optional[list] = None               # WHERE the reply's content was found, e.g.
                                                    # [{"line": 42}] -- proof of place, decomposed
                                                    # from proof of content (`reply`) rather than
                                                    # folded into it (see _line_match_reply). Never
                                                    # part of same/different: derive_state reads
                                                    # only `reply`. None for readers with no
                                                    # location concept (config_key, port, http) and
                                                    # for git_history's log mode, whose matches have
                                                    # no stable position at all to report.

    def as_row(self) -> dict:
        return {
            "outcome": self.outcome,
            "reply": self.reply,
            "receipt": self.receipt,
            "reason": self.reason,
            "duration_ms": self.duration_ms,
            "error": self.error,
            "locations": self.locations,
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
# _run_argv/_child_env below are a general-purpose no-shell subprocess
# helper. It has exactly ONE caller: `_x_git_history`, which invokes `git
# log`/`git show` to satisfy a git_history check.
#
# THE-LOOP §4 draws the line at WHO CHOOSES THE ARGV, not at "does crag ever
# fork a process": "reading is crag's... query git" is named alongside
# reading a file, hitting a port, GETting a URL, as one of crag's own
# capabilities (§3, §4's own reader table: "when did migrate.py last
# change? | read git's history | crag"). git_history's executor BUILDS the
# argv itself, entirely, from typed fields (rev, path, a match regex) that
# are inserted as VALUES -- the author never supplies a binary name, a
# subcommand, or a flag. That is structurally the same shape as `http`
# building a GET request from a URL, or `port` building a socket.connect()
# from host+port: a fixed reader crag owns, parameterized by data.
#
# `command_output` used to be the other case: the author supplies the WHOLE
# argv -- which binary, which subcommand, which flags -- and until this
# rewrite crag ran exactly that, behind a hand-maintained allowlist of
# read-only binaries and per-binary flag screens (the block this comment
# replaces, deleted along with `_x_command_output`'s subprocess call). That
# is "a command a note supplied," which §4 states crag structurally may
# never execute: "that capability does not exist in the component." A
# command_output check is still authorable (see `_v_command_output` below)
# and still declares an `asks`/`reads`/`spec` — but crag itself never runs
# it. It is `NEEDS THE AGENT` on every delivery, cleared only by a future
# capture match (the harness observing a real tool call whose argv matches
# byte-for-byte, THE-LOOP §13 item 5 -- not built yet) or a future `report`
# call (item 8). No allowlist is needed for that: nothing here resolves or
# spawns the argv, so there is nothing left for an allowlist to protect.
# ---------------------------------------------------------------------------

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

def scrub(text: str, cap: int = _REPLY_CAP) -> str:
    """Cap and secret-scan text before it is persisted as a reply.

    A check that reads a config file can trivially pull a live credential into
    its reply, and a reply lands in the corpus verbatim. If the secret
    scanner recognises one, the WHOLE fragment is replaced -- redacting in
    place would leave the surrounding shape, and the shape is often enough."""
    if not text:
        return ""
    hit = scan_content_secrets(text)
    if hit:
        return f"[redacted: reply matched {hit}]"
    t = text.strip()
    if len(t) > cap:
        return t[:cap] + f"… (+{len(t) - cap} chars)"
    return t


def _clamp_timeout(spec: dict) -> float:
    try:
        t = float(spec.get("timeout_s") or _DEFAULT_TIMEOUT)
    except (TypeError, ValueError):
        return _DEFAULT_TIMEOUT
    return max(0.5, min(t, _MAX_TIMEOUT))


#: The reader contract's reply shaper for every line-oriented reader
#: (file_contains, git_history): the matching lines, "{lineno}:{line}",
#: first 20 then a "(+N more)" marker -- zero matches is a valid, empty
#: REPLY (the thing was opened and said nothing matching), never ABSENT.
_MAX_MATCH_LINES = 20


def _matches_with_lineno(text: str, pattern: str, mode: str, ignore_case: bool) -> list:
    """Every line matching `pattern`, as (lineno, line) pairs, 1-indexed."""
    if mode == "regex":
        flags = re.IGNORECASE if ignore_case else 0
        try:
            rx = re.compile(pattern, flags)
        except re.error as exc:
            raise ValueError(f"bad regex: {exc}") from exc
        test = rx.search
    else:
        needle = pattern.lower() if ignore_case else pattern

        def test(line: str) -> bool:
            hay = line.lower() if ignore_case else line
            return needle in hay

    return [(i, line) for i, line in enumerate(text.splitlines(), start=1) if test(line)]


def _line_match_reply(matches: list) -> tuple:
    """Split (lineno, line) pairs into (reply, locations) -- DECOMPOSED, never
    folded back into one string. `reply` is content only: the matched text,
    verbatim, with no position baked in -- that is the thing derive_state
    canonicalizes and diffs, and a line number is not content, it is where
    the content was found. `locations` is a parallel list of `{"line": n}`
    receipts, same order, same slice -- proof of where, carried beside the
    proof of what, never merged into it.

    This is the general form of the fix in `_x_git_history`'s log mode
    (which has no stable position at all, so it carries no locations): a
    FILE line number is real and worth keeping, unlike a git-log row's
    position, but it is still not part of the ANSWER. It is the receipt for
    the answer. Confirmed live the same night this was built (check #48 on
    `anchor/apps/daemon/engine_daemon.py`'s own `/notices` route): the file
    never changed at that line, only grew ABOVE it, and the check reported
    `different` twice in twenty minutes purely because `"3006:@app.get(...)"`
    became `"3042:@app.get(...)"` then `"3081:@app.get(...)"` -- the same
    class of manufactured diff §5's baseline rule and the git-log fix both
    exist to prevent, just one rung less obviously than a reshuffling list
    position. The overflow marker ("(+N more)") describes the batch, not one
    line, so it carries no location entry -- `len(locations) <=
    len(reply.splitlines())`, never equal when the marker is present."""
    capped = matches[:_MAX_MATCH_LINES]
    lines = [line for _ln, line in capped]
    locations = [{"line": ln} for ln, _line in capped]
    if len(matches) > _MAX_MATCH_LINES:
        lines.append(f"(+{len(matches) - _MAX_MATCH_LINES} more)")
    reply = scrub("\n".join(lines)) if lines else ""
    return reply, (locations or None)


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


# A project-slug resolver, shaped exactly like ExecContext.root_for at read
# time: `project -> absolute root on this device, or None`. validate_spec
# runs before any ExecContext exists (authoring, not execution), so a
# caller that can supply this (checks_store.author, which already holds an
# open connection) opts a relative path's substrate_fp into the decomposed
# form; a caller that cannot (every existing two-argument call site) gets
# exactly today's fused-path behavior, unchanged.
ResolveRootFn = Optional[Any]  # Callable[[str], Optional[Path]], kept loose to avoid a hard typing import


def _abs_for_substrate(raw: str, spec: dict, resolve_root: ResolveRootFn) -> Optional[Path]:
    """The best absolute path validate_spec can compute for `raw`, or None.

    Mirrors `_resolve_path`'s own absolute-vs-relative rule (absolute stays
    as given; relative resolves against the spec's declared project root)
    so authoring-time and read-time never disagree about what a path
    field means. Only the relative branch needs `resolve_root` at all --
    an already-absolute path decomposes without it, which is why most
    file-shaped checks in this codebase (authored with an absolute path)
    get the decomposed form even from the two-argument call sites."""
    if not raw:
        return None
    if Path(raw).is_absolute() or _DRIVE_ABS.match(raw):
        return Path(raw)
    if resolve_root is None:
        return None
    project = (spec.get("project") or "").strip()
    if not project:
        return None
    try:
        root = resolve_root(project)
    except Exception:
        return None
    if root is None:
        return None
    return Path(root) / raw


def _decomposed_file_fp(path: str, spec: dict, resolve_root: ResolveRootFn) -> Optional[str]:
    """The decomposed `file:{anchor}:{relative}` substrate_fp for a
    file-shaped read, or None when there is nothing to decompose (not
    inside a git repository, or a relative path with no resolvable
    project root) -- the caller keeps the fused form in that case."""
    abs_path = _abs_for_substrate(path, spec, resolve_root)
    if abs_path is None:
        return None
    project = (spec.get("project") or "").strip()
    repo_root: Optional[Path] = None
    if project and resolve_root is not None:
        try:
            repo_root = resolve_root(project)
        except Exception:
            repo_root = None
    if repo_root is None:
        repo_root = abs_path.parent
    decomposed = repo_identity.decompose(abs_path, repo_root)
    if decomposed is None:
        return None
    anchor, rel = decomposed
    return f"file:{anchor}:{rel}"


def _decomposed_git_fp(repo_raw: str, project: str, spec: dict,
                       resolve_root: ResolveRootFn) -> Optional[str]:
    """The decomposed `git:{anchor}` (or `git:{anchor}:{relative}` when the
    declared repo root sits inside a larger repository) substrate_fp for a
    git_history check's repo-scoped read, or None. The repo path itself
    stands in as both the file-path-to-decompose and the repo-root hint --
    there is no sub-path here, only the anchor."""
    if repo_raw:
        repo_dir = _abs_for_substrate(repo_raw, spec, resolve_root)
    elif project and resolve_root is not None:
        try:
            repo_dir = resolve_root(project)
        except Exception:
            repo_dir = None
    else:
        repo_dir = None
    if repo_dir is None:
        return None
    decomposed = repo_identity.decompose(repo_dir, repo_dir)
    if decomposed is None:
        return None
    anchor, rel = decomposed
    return f"git:{anchor}:{rel}" if rel else f"git:{anchor}"


# ---------------------------------------------------------------------------
# Authoring-time validation
#
# "Non-portable commands are rejected at authoring time -- specless beats
# spurious." Rejection here does NOT reject the save: the insight always
# lands, and the caller turns `reason` into a typed re-author proposal.
# ---------------------------------------------------------------------------

def validate_spec(kind: str, spec: Any, resolve_root: ResolveRootFn = None) -> SpecVerdict:
    if kind not in KINDS:
        return SpecVerdict(False, f"unknown kind '{kind}' (expected one of: {', '.join(KINDS)})")
    if not isinstance(spec, dict):
        return SpecVerdict(False, "spec must be an object")

    fn = _VALIDATORS.get(kind)
    try:
        if kind in ("file_contains", "config_key", "git_history"):
            return fn(dict(spec), resolve_root)
        return fn(dict(spec))
    except Exception as exc:  # pragma: no cover — validators are total
        logger.warning("checks.validate_spec(%s) raised: %s", kind, exc)
        return SpecVerdict(False, f"spec validation error: {exc}")


#: The old v2 spec shape's expectation fields, one message: a check records
#: what came back, it never compares against a declared expectation (§3). A
#: caller still sending the old shape is not rejected -- the key is dropped
#: and the drop is surfaced as an advisory, once per key, on the way in.
def _expect_advisory(key: str) -> str:
    return (f"`{key}` is ignored — a check records what came back; nothing is "
            "compared against an expectation.")


def _v_file_contains(s: dict, resolve_root: ResolveRootFn = None) -> SpecVerdict:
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
    norm = {"path": path, "pattern": pattern, "mode": mode,
            "ignore_case": bool(s.get("ignore_case", False))}
    if s.get("project"):
        norm["project"] = s["project"]
    adv = []
    if "expect" in s:
        adv.append(_expect_advisory("expect"))
    if mode == "substring" and re.fullmatch(r"_[A-Za-z0-9_]+", pattern.strip()):
        adv.append("pattern targets a private symbol (leading underscore) — it is free to be "
                   "renamed; anchoring to a public contract or behaviour survives refactors")
    fp = _decomposed_file_fp(path, norm, resolve_root) or f"file:{_norm_path(path)}"
    return SpecVerdict(True, None, norm, fp, is_device_path(path), adv)


def _v_config_key(s: dict, resolve_root: ResolveRootFn = None) -> SpecVerdict:
    path = (s.get("path") or "").strip()
    key = (s.get("key") or "").strip()
    if not path:
        return SpecVerdict(False, "config_key requires 'path'")
    if not key:
        return SpecVerdict(False, "config_key requires 'key' (dotted path into the document)")
    norm = {"path": path, "key": key}
    if s.get("project"):
        norm["project"] = s["project"]
    adv = [_expect_advisory(k) for k in ("expect", "value") if k in s]
    fp = _decomposed_file_fp(path, norm, resolve_root) or f"file:{_norm_path(path)}"
    return SpecVerdict(True, None, norm, fp, is_device_path(path), adv)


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
    norm = {"host": host, "port": port, "timeout_s": _clamp_timeout(s)}
    adv = [_expect_advisory("expect")] if "expect" in s else []
    return SpecVerdict(True, None, norm, f"port:{host.lower()}:{port}", is_device_host(host), adv)


def _v_http(s: dict) -> SpecVerdict:
    url = (s.get("url") or "").strip()
    if not url:
        return SpecVerdict(False, "http requires 'url'")
    if not re.match(r"^https?://", url, re.IGNORECASE):
        return SpecVerdict(False, "http 'url' must be http:// or https://")
    method = (s.get("method") or "GET").upper()
    if method != "GET":
        return SpecVerdict(False, "http is GET-only (a check never sends a request body)")
    norm = {"url": url, "method": "GET", "timeout_s": _clamp_timeout(s)}
    adv = [_expect_advisory(k) for k in ("expect_status", "body_matches", "body_not_matches") if k in s]
    host = ""
    m = re.match(r"^https?://([^/:\s]+)", url, re.IGNORECASE)
    if m:
        host = m.group(1)
    return SpecVerdict(True, None, norm, f"http:GET {url}", is_device_host(host), adv)


_REV_RANGE_RE = re.compile(r"^[A-Za-z0-9_./^~@{}\-]+(\.\.\.?[A-Za-z0-9_./^~@{}\-]+)?$")


def _v_git_history(s: dict, resolve_root: ResolveRootFn = None) -> SpecVerdict:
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
    norm = {"mode": mode, "matches": str(matches)}
    if repo:
        norm["repo"] = repo
    if project:
        norm["project"] = project
    if rev:
        norm["rev"] = rev
    if path:
        norm["path"] = path
    fp_fallback = f"git:{_norm_path(repo)}" if repo else f"git:project:{project}"
    fp = _decomposed_git_fp(repo, project, norm, resolve_root) or fp_fallback
    adv = [_expect_advisory("expect")] if "expect" in s else []
    return SpecVerdict(True, None, norm, fp, is_device_path(repo), adv)


def _v_command_output(s: dict) -> SpecVerdict:
    """Validates SHAPE only. There is no allowlist and no per-binary screen
    here any more: crag itself never runs this argv (see the module-level
    comment above `_child_env`), so there is nothing left for an allowlist
    to protect. What is validated is the same thing THE-LOOP §3 asks of any
    command check's identity — "the argv that actually ran, captured
    verbatim" — well-formed enough to be captured and compared byte-for-byte
    later, not safe-to-execute-here, because crag will not execute it here."""
    argv = s.get("argv")
    if isinstance(argv, str):
        return SpecVerdict(
            False,
            "command_output takes 'argv' as a LIST of arguments, never a shell string "
            "(this is the argv a real invocation used, captured verbatim — not a shell "
            "command for crag to interpret; crag never runs this)",
        )
    if not isinstance(argv, list) or not argv:
        return SpecVerdict(False, "command_output requires a non-empty 'argv' list")
    argv = [str(a) for a in argv]
    for a in argv:
        if "\x00" in a or "\n" in a or "\r" in a:
            return SpecVerdict(False, "command_output argv entries may not contain control characters")

    # §3: the stdout IS the reply now, so no output assertion is required or
    # accepted -- a stored `expect` from the old shape is dropped, advised.
    norm = {"argv": argv}
    cwd = (s.get("cwd") or "").strip()
    if cwd:
        norm["cwd"] = cwd
    if s.get("project"):
        norm["project"] = s["project"]

    device = is_device_path(cwd) or any(is_device_path(a) for a in argv)
    fp = "cmd:" + argv[0].lower() + ":" + hashlib.sha1("\x1f".join(argv).encode("utf-8")).hexdigest()[:16]
    adv = [_expect_advisory("expect")] if "expect" in s else []
    adv.append("crag does not execute command_output checks itself (THE-LOOP §4) — this "
              "check is 'needs the agent' until a real invocation's argv is captured "
              "verbatim, or its reply is reported directly")
    return SpecVerdict(True, None, norm, fp, device, adv)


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
    """Everything the reader needs that is NOT in the spec.

    `resolve_root` maps a project slug to a directory ON THIS DEVICE (or None
    when the repo simply is not here -- which is UNREACHABLE, never ABSENT).
    `device_id` decides whether a device-scoped check may run at all."""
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
    here -- the caller yields UNREACHABLE."""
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
        return CheckResult("UNREACHABLE", None, f"file_contains {raw}",
                           "relative path and no project root on this device")
    receipt = f"file_contains {path} /{spec['pattern']}/ ({spec['mode']})"
    text, truncated, err = _cached_file_read(path, substrate_cache)
    if err == "missing":
        # Positive evidence of absence: the binding (this device, this repo)
        # was reachable, the file simply is not there (§4's ABSENT).
        return CheckResult("ABSENT", None, receipt, "target file does not exist")
    if err == "dir":
        return CheckResult("UNREACHABLE", None, receipt, "target is a directory")
    if err:
        return CheckResult("UNREACHABLE", None, receipt, "unreadable", error=err)
    try:
        matches = _matches_with_lineno(text, spec["pattern"], spec["mode"], spec.get("ignore_case", False))
    except ValueError as exc:
        return CheckResult("UNREACHABLE", None, receipt, "bad pattern", error=str(exc))
    if truncated and not matches:
        # No representation of the WHOLE file was obtained -- a no-match
        # under truncation could still be sitting in the unread remainder,
        # so this is not a trustworthy empty REPLY.
        return CheckResult("UNREACHABLE", None, receipt,
                           f"file exceeds the {_FILE_READ_CAP // (1024*1024)}MB read cap; "
                           "no match in the portion read, but the rest is unsearched")
    reply, locations = _line_match_reply(matches)
    return CheckResult("REPLY", reply, receipt, "", locations=locations)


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
        return CheckResult("UNREACHABLE", None, f"config_key {raw}:{spec['key']}",
                           "relative path and no project root on this device")
    receipt = f"config_key {path}:{spec['key']}"
    loaded = _cached_config_load(path, substrate_cache)
    if loaded is None:
        # File missing collapses into the same ABSENT as a missing key: both
        # mean "this address has nothing at it right now" (§4).
        return CheckResult("ABSENT", None, receipt, "target file does not exist")
    doc, err, truncated = loaded
    if err:
        # The file is there but could not be parsed as a document: no
        # representation was obtained, so this is UNREACHABLE, not ABSENT.
        return CheckResult("UNREACHABLE", None, receipt, err)
    found, value = _dig(doc, spec["key"])
    if truncated and not found:
        # A partial document can only prove a key IS there, never that it
        # isn't -- the rest is unread, so a negative here is not trustworthy.
        return CheckResult("UNREACHABLE", None, receipt,
                           f"file exceeds the {_FILE_READ_CAP // (1024*1024)}MB read cap; "
                           "key not found in the portion read, but the rest is unsearched")
    if not found:
        return CheckResult("ABSENT", None, receipt, "key not present")
    reply = json.dumps(value, sort_keys=True) if isinstance(value, (dict, list)) else str(value)
    return CheckResult("REPLY", scrub(reply), receipt, "")


def _x_port(spec: dict, ctx: ExecContext,
            substrate_cache: Optional[dict] = None) -> CheckResult:
    host, port = spec["host"], int(spec["port"])
    receipt = f"port {host}:{port}"
    if not ctx.allow_network:
        return CheckResult("UNREACHABLE", None, receipt, "network checks disabled")
    timeout = float(spec.get("timeout_s") or _DEFAULT_TIMEOUT)
    try:
        socket.getaddrinfo(host, port, proto=socket.IPPROTO_TCP)
    except socket.gaierror as exc:
        # The name does not resolve HERE. That is a statement about this
        # machine's view, not about whether the service exists.
        return CheckResult("UNREACHABLE", None, receipt, f"dns: {exc}")
    open_ = None
    detail = ""
    for attempt in (1, 2):
        try:
            with socket.create_connection((host, port), timeout=timeout):
                open_, detail = True, "connection accepted"
            break
        except ConnectionRefusedError:
            # The host answered with a refusal: it is reachable and nothing is
            # listening. That IS an observation (§4), not a failure to
            # observe -- "closed" is a valid, definitive REPLY.
            open_, detail = False, "connection refused"
            break
        except (socket.timeout, TimeoutError):
            detail = "timed out"
        except OSError as exc:
            detail = f"unreachable: {exc}"
        if attempt == 1:
            time.sleep(0.25)
    if open_ is None:
        return CheckResult("UNREACHABLE", None, receipt, detail)
    return CheckResult("REPLY", "open" if open_ else "closed", receipt, "")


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
        # §4: "an application error is an observation, not a failure to
        # observe" -- a 403/500 IS a response, so its body is read too, the
        # same as the httpx branch above (HTTPError is itself a readable
        # file-like object carrying the response).
        body = exc.read(_READ_CAP).decode("utf-8", errors="replace") if hasattr(exc, "read") else ""
        return exc.code, body, None, None
    except Exception as exc:
        return None, "", f"{type(exc).__name__}: {exc}", _conn_error_class(exc)


def _cached_http_fetch(url: str, timeout: float, substrate_cache: Optional[dict]) -> tuple:
    """Return (status, body, err, ecls), fetched at most once per cache.

    The "never a fail on the first miss" one-retry policy is applied HERE,
    once, before the result is cached — so a cache hit from a second check
    on the same URL never re-triggers the retry (it would only delay a
    result the first caller already resolved) and never loses it (the
    retried outcome is exactly what gets cached and shared).

    `timeout` is part of the cache key, not just an argument: unlike a file
    read or a config parse, the fetch RESULT can depend on how long the
    caller was willing to wait (a slow endpoint reads as REPLY under a 10s
    budget and UNREACHABLE under a 0.3s one). Two checks on the same URL
    with different timeouts must never share a cache entry — if they did,
    whichever one ran first would silently hand its timeout budget's
    outcome to the other, order-dependently. Two checks that DO carry the
    same timeout (the common case: most callers use the default) still
    dedup exactly as before."""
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
        return CheckResult("UNREACHABLE", None, receipt, "network checks disabled")
    timeout = float(spec.get("timeout_s") or _DEFAULT_TIMEOUT)
    status, body, err, _ecls = _cached_http_fetch(url, timeout, substrate_cache)
    if status is None:
        # No HTTP response at all: DNS, connect (including a refusal --
        # unlike `port`, there is no HTTP representation to record when the
        # transport itself never completed), timeout or TLS. UNREACHABLE
        # covers exactly this set (§4).
        return CheckResult("UNREACHABLE", None, receipt, f"no response ({err})")
    # §4 is explicit: "an application error is an observation, not a failure
    # to observe" -- a 403/500 WITH a body is REPLY, recorded verbatim.
    body_head = scrub((body or "")[:2000])
    return CheckResult("REPLY", f"{status}\n{body_head}", receipt, "")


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
        return CheckResult("UNREACHABLE", None, f"git_history {label}",
                           "repository is not on this device")
    if not repo.exists() or not (repo / ".git").exists():
        # "A repo you do not have can never make a claim false here."
        return CheckResult("UNREACHABLE", None, f"git_history {label}",
                           "repository is not on this device")
    if shutil.which("git") is None:
        return CheckResult("UNREACHABLE", None, f"git_history {label}",
                           "git is not installed here")

    if spec["mode"] == "file_at_rev":
        rev = spec.get("rev") or "HEAD"
        # `rev` and `path` are FUSED into one argv token here ("rev:path"),
        # so there is no argv boundary for either half to land on as its
        # own option -- git parses the whole string as one object name and
        # a flag-shaped rev just fails to resolve (ABSENT), never executes
        # as an option. Structurally safe regardless of validation.
        argv = ["git", "-C", str(repo), "show", f"{rev}:{spec['path']}"]
    else:
        argv = ["git", "-C", str(repo), "log", "--pretty=%h%x09%ad%x09%s",
                "--date=short", "-n", "200"]
        if spec.get("rev"):
            # `--end-of-options` (git >=2.24) forces every argv element
            # between it and the next `--` to be read as a POSITIONAL rev,
            # never as an option -- so `rev="--output=<path>"` fails as "bad
            # revision" instead of being parsed as a flag. `_v_git_history`
            # already rejects a leading '-' in `rev` at authoring time; this
            # is the SAME protection `path` already has structurally (the
            # `--` separator below), applied to `rev` too, so a spec that
            # reaches this executor unvalidated (e.g. a future entry point
            # that forgets to call validate_spec) still cannot smuggle a
            # git option through this field.
            argv.append("--end-of-options")
            argv.append(spec["rev"])
        if spec.get("path"):
            argv += ["--", spec["path"]]

    receipt = "git_history " + " ".join(argv[3:]) + f" @ {repo}"
    code, out, err = _run_argv(argv, repo, _DEFAULT_TIMEOUT)
    if err:
        return CheckResult("UNREACHABLE", None, receipt, "git invocation failed", error=err)
    if code != 0:
        # Reachability already settled above (repo is here, git is here) --
        # a nonzero exit means the ADDRESS itself (the rev, the path at that
        # rev) is not there: positive absence, §4's ABSENT.
        return CheckResult("ABSENT", None, receipt, "rev/path not found in this repository")
    if spec["mode"] == "file_at_rev":
        # `git show rev:path` returns real file content -- line numbers here
        # are the same stable, meaningful thing `file_contains` reports.
        matches = [(i, line) for i, line in enumerate(out.splitlines(), start=1)
                   if re.search(spec["matches"], line)]
        reply, locations = _line_match_reply(matches)
        return CheckResult("REPLY", reply, receipt, "", locations=locations)

    # `git log` orders newest-first, so a matched commit's POSITION in this
    # output shifts by exactly one for every new commit landed since the
    # last ask -- even when the matched line is byte-identical. That is not
    # a line number, it is a coordinate in a list that reshuffles on its
    # own, and storing it as if it were part of the reply manufactures a
    # `different` on content that never changed (confirmed live: check #507
    # flipped when a two-line shift moved "77: if (clean...)" to replace
    # "75: if (clean...)" -- same code). git log rows carry no stable
    # position at all, so the reply is the matched lines, verbatim, with no
    # index.
    matched = [line for line in out.splitlines() if re.search(spec["matches"], line)]
    lines = matched[:_MAX_MATCH_LINES]
    if len(matched) > _MAX_MATCH_LINES:
        lines.append(f"(+{len(matched) - _MAX_MATCH_LINES} more)")
    return CheckResult("REPLY", scrub("\n".join(lines)) if lines else "", receipt, "")


def _x_judged(spec: dict, ctx: ExecContext,
              substrate_cache: Optional[dict] = None) -> CheckResult:
    return CheckResult("UNREACHABLE", None,
                       f"judged: {spec.get('question', '')[:120]}",
                       "judged checks require a model key; stored, not executed")


# command_output has NO entry here, structurally -- there is no executor for
# it to dispatch to. §11: "crag runs no command a note supplied — structural:
# the component that asks questions has no parameter that accepts a
# command." run_check() below refuses it before this dict is even consulted,
# with an honest reason rather than the generic "unknown kind" a missing
# entry would otherwise produce.
_EXECUTORS = {
    "file_contains": _x_file_contains,
    "config_key": _x_config_key,
    "port": _x_port,
    "http": _x_http,
    "git_history": _x_git_history,
    "judged": _x_judged,
}


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------

def run_check(kind: str, spec: dict, ctx: Optional[ExecContext] = None,
              host_scope: str = "portable", trust: str = "local",
              substrate_cache: Optional[dict] = None) -> CheckResult:
    """Read one check once. Never raises; every failure path is an outcome —
    the reader contract (§4) has no fourth bucket for "the reader itself
    broke", so a reader fault is reported as UNREACHABLE with `error` set.

    `host_scope` mismatch and EVERY `command_output` check (imported or
    locally authored — `trust` no longer distinguishes them here, since
    crag never runs either) both yield UNREACHABLE: this machine declining
    to look is exactly what UNREACHABLE means, whether the reason is a
    network route or a missing capability.

    `substrate_cache`: an optional dict the CALLER owns across a batch of
    calls (one delivery, one access-triggered batch). file_contains,
    config_key and http read through it so N checks sharing one substrate
    cost one read/fetch, not N. Omit it (the default) for a single ad-hoc
    run — birth-run and the on-demand `/checks/run` endpoint both do,
    correctly: there is nothing to share across a batch of one."""
    ctx = ctx or ExecContext()
    t0 = time.perf_counter()

    def _stamp(res: CheckResult) -> CheckResult:
        res.duration_ms = int((time.perf_counter() - t0) * 1000)
        return res

    if kind == "command_output":
        # §4/§11: crag structurally never executes a command a note supplied
        # -- not a policy, a missing capability. This is NEEDS THE AGENT
        # (checks_store.py's selection SQL already excludes command_output
        # from crag's own runnable batch entirely, same as `judged`; this
        # branch is the honest answer for anyone who calls run_check()
        # directly anyway, imported or locally authored, no distinction).
        return _stamp(CheckResult("UNREACHABLE", None, f"{kind}",
                                  "crag does not execute command_output checks (THE-LOOP §4) "
                                  "— needs a captured invocation or a reported reply"))

    if kind not in _EXECUTORS:
        return _stamp(CheckResult("UNREACHABLE", None, "", f"unknown kind '{kind}'"))

    if host_scope and host_scope.startswith("device:"):
        want = host_scope.split(":", 1)[1]
        if ctx.device_id and want and want != ctx.device_id:
            return _stamp(CheckResult("UNREACHABLE", None, f"{kind} (host-specific)",
                                      "authored for a different host"))

    try:
        return _stamp(_EXECUTORS[kind](spec, ctx, substrate_cache))
    except Exception as exc:  # pragma: no cover — executors are defensive
        logger.warning("checks.run_check(%s) raised: %s", kind, exc)
        return _stamp(CheckResult("UNREACHABLE", None, f"{kind}", "reader fault", error=str(exc)))


def canonical(text: Optional[str]) -> str:
    """§5 'What counts as the same reply' -- the canonical form, fixed,
    published and NOT extensible. Exactly two rules and nothing else, ever,
    and never per check:

      1. line endings: CRLF and CR become LF
      2. at most one trailing newline at the very end

    Raw bytes are what get stored and what get shown in a diff; this exists
    only for the same/different comparison in `derive_state`."""
    if not text:
        return ""
    t = text.replace("\r\n", "\n").replace("\r", "\n")
    stripped = t.rstrip("\n")
    return stripped + "\n" if len(stripped) < len(t) else stripped


def derive_state(outcome: str, reply: Optional[str], previous: Optional[Any]) -> str:
    """§5 'The six states' -- the tree for one refresh ATTEMPT. `needs the
    agent` is a delivery-time fact about a check that was NOT run (no row is
    ever written for it), so it never reaches this function.

    `previous` is the previous check_results row in the SAME lane (a
    dict/sqlite3.Row with at least `outcome` and `reply`), or None if this
    lane has never answered."""
    if outcome == "UNREACHABLE":
        return "not_on_this_machine"
    if outcome == "ABSENT":
        return "gone"
    # outcome == "REPLY"
    if previous is None or previous["outcome"] != "REPLY":
        # The epoch rule: the first REPLY after no history, or after a gone/
        # not-on-this-machine attempt, is a baseline -- never a `same`.
        # Comparing across the gap would assert a continuity nobody observed
        # (§5: "an epoch is the stretch between absences").
        return "baseline"
    if canonical(reply) == canonical(previous["reply"]):
        return "same"
    return "different"
