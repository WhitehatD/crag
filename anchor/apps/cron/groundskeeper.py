#!/usr/bin/env python3
"""Phase 26 (Grounding v2) — crag Anchor Groundskeeper.

The COLD-CLAIM BACKSTOP of Grounded Memory.  In Grounding v2 the recall path
owns HOT claims — every recall of an aging/stale/unverified hit enqueues a
reground/author job in grounding_jobs, which the daemon's async worker pool drains
continuously.  The groundskeeper is now the BACKSTOP for COLD claims: claims that
have drifted or aged without being recalled recently.

Division of labour:
  1. GET /ground/candidates?cold_only=1 — flagged (grounding_due) + stale-topology
     sweep, EXCLUDING claims already queued in grounding_jobs (recall-owned hot claims).
     Each candidate carries a 'tier' field ('A'|'B'):
       Tier A (mechanical): existence/endpoint claims — the groundskeeper probes them
         locally with curl/grep/test -e (read-only). Same as before.
       Tier B (agentic): predicate-bearing claims — the groundskeeper dispatches them
         to POST /ground/jobs/enqueue (daemon worker pool + LLM adjudicator owns it).
         The groundskeeper is a scheduler/dispatcher here, NOT an eyeball.
  2. Run Tier-A falsifiers READ-ONLY, rate-limited, with a hard read-only guard.
     Conservative verdicts (only DEFINITIVE failures count as 'fail').
  3. POST /ground/record (Tier-A) or POST /ground/jobs/enqueue (Tier-B).
     NEVER mutates confidence: detection != resolution, same as before.
  4. ntfy summary; high-priority if anything was flagged. Includes queue-depth line
     from /ground/stats so the operator can see the v2 worker pipeline health.

Repos with no VCS or no CI are covered here too — the periodic sweep is the only
grounding mechanism that always works.

Usage:
  python apps/cron/groundskeeper.py                 # auto: skip if last run < interval
  python apps/cron/groundskeeper.py --force         # run now
  python apps/cron/groundskeeper.py --dry-run       # check + report, do NOT record/flag
  python apps/cron/groundskeeper.py --no-ntfy       # no phone summary
  python apps/cron/groundskeeper.py --project infra # scope to one project
  python apps/cron/groundskeeper.py --limit 40      # max probes this run
"""
from __future__ import annotations
import argparse
import json
import logging
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

# -------- Config --------
# ENGINE_HOME + the notify token file resolve through the shared accessor
# db/engine_paths.py (env → stack.toml → repo-relative default). CRAG_ANCHOR_HOME
# still wins when set; otherwise the accessor's `home` applies, so a stranger's
# checkout resolves correctly with zero config. This file lives in apps/cron/,
# so the repo root is two parents up.
_CRON_REPO_ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(_CRON_REPO_ROOT / "db"))
try:
    from engine_paths import get_paths as _get_engine_paths  # noqa: E402
    _BP = _get_engine_paths()
except Exception:
    _BP = None

if os.environ.get("CRAG_ANCHOR_HOME"):
    ENGINE_HOME = Path(os.environ["CRAG_ANCHOR_HOME"])
elif _BP is not None:
    ENGINE_HOME = _BP.home
else:
    ENGINE_HOME = _CRON_REPO_ROOT

# WS2 T3a — the ONE resolvability predicate, shared with the daemon's recall
# Tier-2 (which only flags grounding_due when this returns True) and the
# /admin/reconcile_grounding endpoint. Using the same predicate here guarantees
# "flagged ⟺ checkable": the groundskeeper never receives work it must skip
# forever, and recall never flags work nobody can do.
sys.path.insert(0, str(ENGINE_HOME / "db"))
from lifecycle import falsifier_resolvable  # noqa: E402
DAEMON_URL     = os.environ.get("CRAG_ANCHOR_DAEMON_URL", "http://127.0.0.1:8786")
_LOG_DIR       = _BP.log_dir if _BP is not None else (ENGINE_HOME / "logs")
LAST_RUN_FILE  = _LOG_DIR / ".groundskeeper-last-run"
FLAGGED_FILE   = _LOG_DIR / ".groundskeeper-flagged.json"
LOG_FILE       = _LOG_DIR / "groundskeeper.log"

# Notifications are OPT-IN: with no NTFY_URL configured the summary push is
# skipped entirely (the log and the grounding queue remain the source of truth).
NTFY_URL   = os.environ.get("NTFY_URL", "")
NTFY_TOPIC = os.environ.get("NTFY_TOPIC", "crag-anchor")
# Token file via engine_paths (env CRAG_ANCHOR_SOURCE_NOTIFY_TOKEN_FILE / the
# [sources] block in stack.toml). Fail-soft: unset or missing → no auth header.
# The TOKEN itself is never in git — only the path reference.
NTFY_TOKEN_FILE = _BP.source("notify_token_file") if _BP is not None else None

DEFAULT_INTERVAL_HOURS = 6      # run at most every 6h unless --force
DEFAULT_LIMIT          = 40     # max probes per run (rate-limit the fleet)
PROBE_TIMEOUT_SEC      = 12
SLEEP_BETWEEN_SEC      = 0.4    # gentle on services (VPS, etc.)

# project slug -> repo root, for grep/path falsifiers. DEPLOYMENT-SPECIFIC, so it
# ships empty and is configured out-of-band via [repo_roots] in db/stack.toml or
# CRAG_ANCHOR_REPO_ROOT_<SLUG> env vars. An unmapped slug greps without a cwd,
# which is correct for the absolute-path specs the resolvability gate guarantees.
REPO_ROOTS: dict[str, Path] = dict(_BP.repo_roots) if _BP is not None else {}

# Read-only guard: refuse to run a falsifier spec containing any write-ish token.
# Defense-in-depth — auto-derived specs are only GET curl / grep / test / find, but
# manually-authored specs (future) must not be able to mutate anything. Note: we do
# NOT block bare "-o " because grep uses it for --only-matching (read-only); curl's
# file-writing forms are caught via the explicit "curl -o"/"curl -O"/"--output" tokens.
_FORBIDDEN = (" rm ", " mv ", " cp ", " dd ", ">", ">>", "tee ", "rmdir", "del ",
              "DELETE", "DROP", "INSERT", "UPDATE", "-X POST", "-X PUT", "-X DELETE",
              "-X PATCH", "--request ", "--data", "--upload-file",
              "curl -o", "curl -O", "--output", "git push", "git commit",
              "chmod", "chown", "kill ")


def _setup_logging(verbose: bool) -> logging.Logger:
    LOG_FILE.parent.mkdir(parents=True, exist_ok=True)
    lg = logging.getLogger("groundskeeper")
    lg.setLevel(logging.DEBUG if verbose else logging.INFO)
    fmt = logging.Formatter("%(asctime)s [%(levelname)s] %(message)s", datefmt="%Y-%m-%d %H:%M:%S")
    fh = logging.FileHandler(LOG_FILE, encoding="utf-8")
    fh.setFormatter(fmt)
    lg.addHandler(fh)
    sh = logging.StreamHandler(sys.stdout)
    sh.setFormatter(fmt)
    lg.addHandler(sh)
    return lg


def _too_recent(min_age_hours: int) -> tuple[bool, float]:
    if not LAST_RUN_FILE.exists():
        return False, 1e9
    try:
        last = datetime.fromtimestamp(LAST_RUN_FILE.stat().st_mtime, tz=timezone.utc)
        age_h = (datetime.now(timezone.utc) - last).total_seconds() / 3600.0
        return age_h < min_age_hours, age_h
    except Exception:
        return False, 1e9


def _touch_last_run():
    LAST_RUN_FILE.parent.mkdir(parents=True, exist_ok=True)
    LAST_RUN_FILE.write_text(datetime.now(timezone.utc).isoformat(), encoding="utf-8")


def _load_prev_flagged() -> set[str]:
    """The set of claim keys ('kind#id') flagged as drift on the previous run.

    Standing drift that was already surfaced last run must NOT re-alert every
    6h — that is the alert-fatigue failure mode (principle #1089: alert only
    when human action is required). We push ntfy only for claims NEWLY flagged
    since last run; everything else lives in the log + dashboard grounding queue.
    """
    if not FLAGGED_FILE.exists():
        return set()
    try:
        return set(json.loads(FLAGGED_FILE.read_text(encoding="utf-8")))
    except Exception:
        return set()


def _save_flagged(keys: set[str]) -> None:
    FLAGGED_FILE.parent.mkdir(parents=True, exist_ok=True)
    FLAGGED_FILE.write_text(json.dumps(sorted(keys)), encoding="utf-8")


# -------- Daemon HTTP --------
def _daemon_get(path: str, params: dict | None = None) -> dict:
    url = f"{DAEMON_URL}{path}"
    if params:
        from urllib.parse import urlencode
        url += "?" + urlencode({k: v for k, v in params.items() if v is not None})
    req = urllib.request.Request(url, method="GET")
    with urllib.request.urlopen(req, timeout=20) as resp:
        return json.loads(resp.read().decode("utf-8"))


def _daemon_post(path: str, body: dict) -> dict:
    data = json.dumps(body).encode("utf-8")
    req = urllib.request.Request(f"{DAEMON_URL}{path}", data=data, method="POST",
                                 headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=20) as resp:
        return json.loads(resp.read().decode("utf-8"))


# -------- Falsifier execution (READ-ONLY) --------
def _is_read_only(spec: str) -> bool:
    s = f" {spec} "
    return not any(tok in s for tok in _FORBIDDEN)


# Suppress console-window flash per probe on Windows (insight #2404 class):
# this cron fires up to DEFAULT_LIMIT bash probes per run; without
# CREATE_NO_WINDOW each child console app may allocate a visible conhost.
_CREATE_NO_WINDOW = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0


def _run(cmd: str, cwd: Path | None = None) -> tuple[int, str]:
    """Run a read-only shell command via bash; return (exit_code, head_of_output)."""
    try:
        p = subprocess.run(["bash", "-lc", cmd], cwd=str(cwd) if cwd else None,
                           capture_output=True, text=True, timeout=PROBE_TIMEOUT_SEC,
                           creationflags=_CREATE_NO_WINDOW)
        out = (p.stdout or "") + (p.stderr or "")
        return p.returncode, out.strip()[:400]
    except subprocess.TimeoutExpired:
        return 124, "timeout"
    except Exception as e:
        return 1, f"exec-error: {e}"


def check_falsifier(cand: dict, log: logging.Logger) -> tuple[str, str]:
    """Return (result, detail). result ∈ pass | fail | error | skip.

    CONSERVATIVE: only DEFINITIVE failures are 'fail'. Ambiguous → 'skip' (leave
    for the agent), so the queue stays clean. Never destructive."""
    fal = cand.get("falsifier") or {}
    kind = fal.get("kind")
    spec = fal.get("spec") or ""
    etype = fal.get("entity_type")
    project = cand.get("project")

    # WS2 T3a — SHARED resolvability gate (db/lifecycle.falsifier_resolvable).
    # The exact predicate the daemon's recall Tier-2 uses before setting
    # grounding_due. Replaces the old inline skip logic (kind none/query,
    # unix-absolute paths, missing repo roots) so recall and groundskeeper can
    # never disagree about what is checkable from this laptop.
    if not falsifier_resolvable(kind, spec, etype):
        return "skip", "not laptop-resolvable (shared predicate — agent/ground_check handles)"
    if not spec or not _is_read_only(spec):
        return "skip", "spec missing or not provably read-only"

    # path existence — the predicate guarantees a Windows-absolute path here,
    # which the laptop can decide definitively.
    if kind == "path_exists":
        _, out = _run(spec)
        return ("pass", "path present") if "PRESENT" in out else ("fail", "absolute path missing")

    # grep config / symbol — predicate guarantees the spec pins a windows-absolute
    # path, so CWD is irrelevant; prefer the project repo root when known.
    if kind in ("grep_config", "grep_symbol"):
        root = _BP.repo_root(project) if _BP is not None else REPO_ROOTS.get(project or "")
        code, out = _run(spec, cwd=root if (root and root.exists()) else None)
        if out.strip():
            return "pass", f"found ({project or 'abs-path grep'})"
        return "fail", f"symbol/port absent ({project or 'abs-path grep'})"

    # endpoint — alive (any HTTP response) = pass; refused/NXDOMAIN = fail; bare-ip = skip
    if kind == "endpoint":
        if etype == "ip" and ":" not in spec.split("//", 1)[-1].split("/", 1)[0]:
            return "skip", "bare IP (no port) — agent fills port from claim"
        code, out = _run(spec)
        if code == 0:
            return "pass", "endpoint responded"
        # curl: 6=DNS fail, 7=connect refused → definitive dead host
        if code in (6, 7) or "could not resolve" in out.lower() or "refused" in out.lower():
            return "fail", f"endpoint dead ({out[:120]})"
        return "skip", f"non-2xx but reachable ({out[:120]})"

    return "skip", f"unknown kind {kind}"


# -------- ntfy --------
def _ntfy(title: str, body: str, priority: str, log: logging.Logger):
    if not NTFY_URL:
        log.debug("notifications not configured (NTFY_URL unset) — skipping push")
        return
    token = None
    if NTFY_TOKEN_FILE is not None and NTFY_TOKEN_FILE.exists():
        token = NTFY_TOKEN_FILE.read_text(encoding="utf-8").strip()
    headers = {"Title": title, "Priority": priority, "Tags": "seedling"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    try:
        req = urllib.request.Request(f"{NTFY_URL}/{NTFY_TOPIC}",
                                     data=body.encode("utf-8"), headers=headers, method="POST")
        urllib.request.urlopen(req, timeout=10)
    except Exception as e:
        log.warning("ntfy failed: %s", e)


# -------- Main --------
def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--force", action="store_true")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--no-ntfy", action="store_true")
    ap.add_argument("--project", default=None)
    ap.add_argument("--limit", type=int, default=DEFAULT_LIMIT)
    ap.add_argument("--interval-hours", type=int, default=DEFAULT_INTERVAL_HOURS)
    ap.add_argument("--verbose", action="store_true")
    args = ap.parse_args()
    log = _setup_logging(args.verbose)

    too_recent, age_h = _too_recent(args.interval_hours)
    if too_recent and not args.force:
        log.info("Skip: last run %.1fh ago (< %dh). Use --force.", age_h, args.interval_hours)
        return 0

    try:
        # cold_only=1: exclude claims already queued in grounding_jobs (recall-owned
        # hot claims). The groundskeeper is the COLD-CLAIM BACKSTOP only.
        resp = _daemon_get("/ground/candidates", {
            "limit": args.limit,
            "project": args.project,
            "cold_only": 1,
        })
    except Exception as e:
        log.error("Cannot reach daemon /ground/candidates: %s", e)
        return 2
    if not resp.get("ok"):
        log.error("candidates error: %s", resp.get("error"))
        return 2
    cands = resp.get("candidates", [])
    log.info("Fetched %d cold grounding candidate(s)%s", len(cands),
             f" [project={args.project}]" if args.project else "")

    # Fetch v2 queue stats for ntfy summary (optional — don't crash if missing)
    queue_stats_line = ""
    try:
        qs = _daemon_get("/ground/stats")
        if qs.get("ok"):
            qdepth = qs.get("queue_by_status", {})
            pending = qdepth.get("pending", 0)
            running = qdepth.get("running", 0)
            queue_stats_line = f" | v2_queue: pending={pending} running={running}"
    except Exception:
        pass  # stats endpoint unavailable — skip the line

    counts = {"pass": 0, "fail": 0, "skip": 0, "error": 0, "dispatched": 0}
    flagged = []
    flagged_keys: set[str] = set()
    for c in cands:
        ck, ci = c["claim_kind"], c["claim_id"]
        tier = c.get("tier", "A")

        # --- Tier-B: dispatch to daemon worker pool (LLM adjudicator owns it) ---
        if tier == "B":
            log.info("DISPATCH %s #%s tier=B -> /ground/jobs/enqueue", ck, ci)
            counts["dispatched"] = counts.get("dispatched", 0) + 1
            if not args.dry_run:
                try:
                    _daemon_post("/ground/jobs/enqueue", {
                        "claim_kind": ck, "claim_id": ci,
                        "job_type": "reground", "priority": 3,
                    })
                except Exception as e:
                    log.warning("enqueue failed for %s #%s: %s", ck, ci, e)
            time.sleep(SLEEP_BETWEEN_SEC)
            continue

        # --- Tier-A: mechanical probe locally (curl/grep/test, read-only) ---
        result, detail = check_falsifier(c, log)
        counts[result] = counts.get(result, 0) + 1
        log.info("%-7s %s #%s tier=A — %s", result.upper(), ck, ci, detail)
        if result == "fail":
            flagged.append(f"{ck} #{ci}: {detail}")
            flagged_keys.add(f"{ck}#{ci}")
        if not args.dry_run and result in ("pass", "fail"):
            try:
                _daemon_post("/ground/record", {
                    "claim_kind": ck, "claim_id": ci,
                    "kind": (c.get("falsifier") or {}).get("kind", "none"),
                    "spec": (c.get("falsifier") or {}).get("spec"),
                    "entity": (c.get("falsifier") or {}).get("entity"),
                    "entity_type": (c.get("falsifier") or {}).get("entity_type"),
                    "result": result, "detail": detail, "trigger_src": "cron",
                })
            except Exception as e:
                log.warning("record failed for %s #%s: %s", ck, ci, e)
        time.sleep(SLEEP_BETWEEN_SEC)

    summary = (
        f"cold={len(cands)} pass={counts['pass']} fail={counts['fail']} "
        f"skip={counts['skip']} err={counts['error']} tier_b_dispatched={counts['dispatched']}"
        + queue_stats_line
        + (" [DRY-RUN]" if args.dry_run else "")
    )
    log.info("Groundskeeper done: %s", summary)

    # Diff against the previous run's flagged set: only NEW drift is phone-worthy.
    prev_flagged = _load_prev_flagged()
    new_keys = flagged_keys - prev_flagged
    new_flagged = [f for f in flagged if f.split(":", 1)[0].replace(" ", "") in new_keys]

    if not args.dry_run:
        _touch_last_run()
        _save_flagged(flagged_keys)

    # Notify only when human action is required (principle #1089: routine
    # maintenance runs are silent). Standing drift already surfaced on a prior
    # run does NOT re-alert; only claims NEWLY flagged since last run push to the
    # phone, at default priority. The full flagged set is always in the log +
    # dashboard grounding queue regardless.
    if not args.no_ntfy and new_flagged:
        body = (f"{len(new_flagged)} newly-flagged claim(s) "
                f"({counts['fail']} total drift)\n"
                + "FLAGGED (agent: audit_grounding to resolve):\n"
                + "\n".join(new_flagged[:10]))
        _ntfy("crag Anchor Groundskeeper — new drift", body, "default", log)
    elif counts["fail"]:
        log.info("Drift present (%d) but no NEW flags since last run — ntfy suppressed",
                 counts["fail"])

    return 0


if __name__ == "__main__":
    sys.exit(main())
