#!/usr/bin/env python3
"""Phase 21 - crag Anchor SLO weekly report.

Computes 4 Service Level Indicators (SLIs) for the engine from
daemon.log (JSONL access log) + the corpus DB (SQLite). Emits a
notification summary on a weekly schedule (skipped if last run < 7 days ago,
unless --force is passed). An SLO breach triggers a high-priority alert.

SLIs:
  1. Recall p99 latency  - daemon.log /recall endpoint duration_ms p99   (target < 500ms)
  2. Daemon activity     - daemon.log /health heartbeat presence (liveness signal; renamed
                           from "Daemon uptime" in WS2 T5 — this log cannot distinguish
                           "daemon down" from "nothing polled it", so it is NOT an uptime %)
  3. Insight accuracy    - corpus ratio of verified insights still active (target >= 70%)
  4. Recall hit rate     - token_ledger recall_hits/(hits+misses) [Phase 17 fields] (target >= 70%)

WS2 T5 honesty rules: every SLI carries status in {ok, breach, no_data}. Absent or
insufficient data is ALWAYS no_data and NEVER counts as green. The overall verdict
distinguishes "N green" from "M no_data".

Usage:
  python apps/cron/slo-report.py                  # auto: skip if last run <7d
  python apps/cron/slo-report.py --force          # force compute + emit ntfy
  python apps/cron/slo-report.py --no-ntfy        # compute + log only
  python apps/cron/slo-report.py --days 30        # 30d window instead of 7d
"""

from __future__ import annotations
import argparse
import json
import logging
import os
import sqlite3
import sys
import time
import urllib.error
import urllib.request
from datetime import datetime, timedelta, timezone
from pathlib import Path

# -------- Config --------
# ENGINE_HOME + notify token file resolve through the shared
# accessor db/engine_paths.py (env → stack.toml → repo-relative default). This file
# lives in apps/cron/; the repo root is two parents up.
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
_LOG_DIR        = _BP.log_dir if _BP is not None else (ENGINE_HOME / "logs")
DAEMON_LOG      = _LOG_DIR / "daemon.log"
ENGINE_DB       = _BP.db_path if _BP is not None else (ENGINE_HOME / "db" / "engine.db")
LAST_RUN_FILE   = _LOG_DIR / ".slo-last-run"
SLO_LOG_FILE    = _LOG_DIR / "slo-report.log"

# Notifications are OPT-IN: with no NTFY_URL configured the push is skipped and
# the report remains in the log only.
NTFY_URL   = os.environ.get("NTFY_URL", "")
NTFY_TOPIC = os.environ.get("NTFY_TOPIC", "crag-anchor")
NTFY_TOKEN_FILE = _BP.source("notify_token_file") if _BP is not None else None

# SLO targets
SLO_RECALL_P99_MS     = 500     # <
# SLO_UPTIME_PCT removed in WS2 T5 — "uptime" was unmeasurable from daemon.log
# (errors never reach _log_request); SLI-2 is now a heartbeat/activity signal.
SLO_INSIGHT_ACC_PCT   = 70.0    # >=
SLO_RECALL_HIT_PCT    = 70.0    # >=


# -------- Logging --------
def _setup_logging(verbose: bool) -> logging.Logger:
    SLO_LOG_FILE.parent.mkdir(parents=True, exist_ok=True)
    logger = logging.getLogger("crag-anchor-slo-report")
    logger.setLevel(logging.DEBUG if verbose else logging.INFO)
    fmt = logging.Formatter("%(asctime)s [%(levelname)s] %(message)s",
                             datefmt="%Y-%m-%d %H:%M:%S")
    fh = logging.FileHandler(SLO_LOG_FILE, encoding="utf-8")
    fh.setFormatter(fmt)
    logger.addHandler(fh)
    sh = logging.StreamHandler(sys.stdout)
    sh.setFormatter(fmt)
    logger.addHandler(sh)
    return logger


# -------- Schedule gate --------
def _too_recent(min_age_days: int) -> tuple[bool, float]:
    """Return (skip, age_days). True if last run was less than min_age_days ago."""
    if not LAST_RUN_FILE.exists():
        return False, 999.0
    try:
        ts = float(LAST_RUN_FILE.read_text().strip())
    except Exception:
        return False, 999.0
    age_sec = time.time() - ts
    age_days = age_sec / 86400.0
    return age_days < min_age_days, age_days


def _stamp_last_run() -> None:
    LAST_RUN_FILE.parent.mkdir(parents=True, exist_ok=True)
    LAST_RUN_FILE.write_text(str(time.time()))


# -------- SLI 1: Recall p99 latency from daemon.log --------
def sli_recall_p99_latency(days: int, logger: logging.Logger) -> dict:
    if not DAEMON_LOG.exists():
        return {"name": "Recall p99 latency", "ok": False, "no_data": True, "value": None,
                "target_str": f"< {SLO_RECALL_P99_MS}ms", "detail": "daemon.log not found"}

    cutoff = datetime.now(timezone.utc) - timedelta(days=days)
    durations: list[float] = []
    parsed = 0
    skipped = 0
    with DAEMON_LOG.open("r", encoding="utf-8", errors="ignore") as f:
        for line in f:
            line = line.strip()
            if not line or not line.startswith("{"):
                continue
            try:
                rec = json.loads(line)
            except Exception:
                skipped += 1
                continue
            parsed += 1
            if rec.get("endpoint") != "/recall":
                continue
            ts_str = rec.get("ts") or rec.get("timestamp")
            if ts_str:
                try:
                    ts = datetime.fromisoformat(ts_str.replace("Z", "+00:00"))
                    if ts.tzinfo is None:
                        ts = ts.replace(tzinfo=timezone.utc)
                    if ts < cutoff:
                        continue
                except Exception:
                    pass
            dur = rec.get("duration_ms")
            if dur is not None:
                durations.append(float(dur))

    logger.debug(f"sli_recall_p99: parsed={parsed} skipped={skipped} recall_samples={len(durations)}")
    if not durations:
        return {"name": "Recall p99 latency", "ok": False, "no_data": True, "value": None,
                "target_str": f"< {SLO_RECALL_P99_MS}ms", "detail": "no /recall samples in window"}

    durations.sort()
    p99_idx = max(0, int(len(durations) * 0.99) - 1)
    p99_ms = durations[p99_idx]
    return {
        "name": "Recall p99 latency",
        "value": p99_ms,
        "value_str": f"{p99_ms:.0f}ms",
        "target_str": f"< {SLO_RECALL_P99_MS}ms",
        "ok": p99_ms < SLO_RECALL_P99_MS,
        "detail": f"{len(durations)} samples, p50={durations[len(durations)//2]:.0f}ms",
    }


# -------- SLI 2: Daemon activity from /health log presence --------
# WS2 T5 — HONEST RELABEL. This SLI was called "Daemon uptime" and claimed a
# success ratio, but it only counts /health requests that were LOGGED — errors
# never reach _log_request, so downtime is structurally invisible: it always
# reported ~100% "uptime" whether the daemon was healthy or had been dead for a
# week (no log lines => "no samples" => not down, just unmeasured). It is now
# "daemon_activity": a liveness/heartbeat signal (were /health checks observed?),
# NOT an uptime SLO. Absent samples => no_data (never counted green).
def sli_daemon_activity(days: int, logger: logging.Logger) -> dict:
    if not DAEMON_LOG.exists():
        return {"name": "Daemon activity", "ok": False, "no_data": True, "value": None,
                "target_str": "heartbeat observed",
                "detail": "daemon.log not found - cannot measure activity"}

    cutoff = datetime.now(timezone.utc) - timedelta(days=days)
    total = 0
    success = 0
    with DAEMON_LOG.open("r", encoding="utf-8", errors="ignore") as f:
        for line in f:
            line = line.strip()
            if not line or not line.startswith("{"):
                continue
            try:
                rec = json.loads(line)
            except Exception:
                continue
            if rec.get("endpoint") != "/health":
                continue
            ts_str = rec.get("ts") or rec.get("timestamp")
            if ts_str:
                try:
                    ts = datetime.fromisoformat(ts_str.replace("Z", "+00:00"))
                    if ts.tzinfo is None:
                        ts = ts.replace(tzinfo=timezone.utc)
                    if ts < cutoff:
                        continue
                except Exception:
                    pass
            total += 1
            # health endpoint is success if a record was logged (errors don't reach _log_request)
            success += 1

    if total == 0:
        # WS2 T5 — no heartbeat samples is NOT "down" and NOT "up": it's unmeasured.
        return {"name": "Daemon activity", "ok": False, "no_data": True, "value": None,
                "target_str": "heartbeat observed",
                "detail": "no /health samples in window - activity unmeasured (NOT proof of downtime)"}

    # Heartbeat present. This proves ACTIVITY, not an uptime percentage — every
    # logged /health line is a success by construction, so we report the count,
    # not a misleading "99.9% uptime".
    return {
        "name": "Daemon activity",
        "value": float(total),
        "value_str": f"{total} heartbeats",
        "target_str": "heartbeat observed",
        "ok": True,
        "detail": f"{total} /health requests observed in last {days}d "
                  f"(liveness signal only; downtime is NOT measurable from this log)",
    }


# -------- SLI 3: Insight accuracy from the corpus DB --------
def sli_insight_accuracy(days: int, logger: logging.Logger) -> dict:
    if not ENGINE_DB.exists():
        return {"name": "Insight accuracy", "ok": False, "no_data": True, "value": None,
                "target_str": f">= {SLO_INSIGHT_ACC_PCT}%", "detail": "corpus DB not found"}

    with sqlite3.connect(str(ENGINE_DB)) as conn:
        # Of insights that have been verified (verify_count > 0) in the window,
        # what fraction are still active (not stale, not superseded)?
        cutoff = (datetime.now(timezone.utc) - timedelta(days=days)).strftime("%Y-%m-%d %H:%M:%S")
        verified = conn.execute(
            """SELECT COUNT(*) FROM insights
               WHERE verify_count > 0
                 AND (updated_at >= ? OR verified_at >= ?)
                 AND superseded_by IS NULL""",
            (cutoff, cutoff),
        ).fetchone()[0]
        active = conn.execute(
            """SELECT COUNT(*) FROM insights
               WHERE verify_count > 0
                 AND (updated_at >= ? OR verified_at >= ?)
                 AND superseded_by IS NULL
                 AND (status IS NULL OR status != 'stale')""",
            (cutoff, cutoff),
        ).fetchone()[0]

    if verified == 0:
        return {"name": "Insight accuracy", "ok": False, "no_data": True, "value": None,
                "target_str": f">= {SLO_INSIGHT_ACC_PCT}%",
                "detail": f"no verified insights in last {days}d"}

    pct = (active / verified) * 100.0
    return {
        "name": "Insight accuracy",
        "value": pct,
        "value_str": f"{pct:.1f}%",
        "target_str": f">= {SLO_INSIGHT_ACC_PCT}%",
        "ok": pct >= SLO_INSIGHT_ACC_PCT,
        "detail": f"{active}/{verified} verified insights still active",
    }


# -------- SLI 4: Recall hit rate from token_ledger (Phase 17 fields) --------
def sli_recall_hit_rate(days: int, logger: logging.Logger) -> dict:
    if not ENGINE_DB.exists():
        return {"name": "Recall hit rate", "ok": False, "no_data": True, "value": None,
                "target_str": f">= {SLO_RECALL_HIT_PCT}%", "detail": "corpus DB not found"}

    with sqlite3.connect(str(ENGINE_DB)) as conn:
        # Check Phase 17 columns exist
        cols = [r[1] for r in conn.execute("PRAGMA table_info(token_ledger)").fetchall()]
        if "recall_hits" not in cols:
            return {"name": "Recall hit rate", "ok": False, "no_data": True, "value": None,
                    "target_str": f">= {SLO_RECALL_HIT_PCT}%",
                    "detail": "Phase 17 columns absent - run engine-cli.py migrate"}

        cutoff = (datetime.now(timezone.utc) - timedelta(days=days)).strftime("%Y-%m-%d %H:%M:%S")
        row = conn.execute(
            """SELECT COALESCE(SUM(recall_hits),0)   AS hits,
                      COALESCE(SUM(recall_misses),0) AS misses,
                      COUNT(*) AS sessions
               FROM token_ledger WHERE created_at >= ?""",
            (cutoff,),
        ).fetchone()

    hits, misses, sessions = row[0], row[1], row[2]
    total = hits + misses
    if total == 0:
        # WS2 T5 — HONESTY: absent instrumentation is NOT a pass. Report no_data
        # so it can never be counted green. (Was ok=True — silently inflated the
        # SLO scorecard when the agent hadn't logged a single recall_hit/miss.)
        return {"name": "Recall hit rate", "ok": False, "no_data": True, "value": None,
                "target_str": f">= {SLO_RECALL_HIT_PCT}%",
                "detail": f"no recall_hits/misses data ({sessions} sessions in window) - agent not yet instrumented"}

    pct = (hits / total) * 100.0
    return {
        "name": "Recall hit rate",
        "value": pct,
        "value_str": f"{pct:.1f}%",
        "target_str": f">= {SLO_RECALL_HIT_PCT}%",
        "ok": pct >= SLO_RECALL_HIT_PCT,
        "detail": f"{hits}/{total} recalls useful across {sessions} sessions",
    }


# -------- ntfy --------
def _read_token() -> str | None:
    if NTFY_TOKEN_FILE is not None and NTFY_TOKEN_FILE.exists():
        try:
            t = NTFY_TOKEN_FILE.read_text().strip()
            if t:
                return t
        except Exception:
            pass
    return os.environ.get("NTFY_TOKEN")


def _send_ntfy(title: str, body: str, priority: str, tags: str, logger: logging.Logger) -> None:
    if not NTFY_URL:
        logger.debug("notifications not configured (NTFY_URL unset) - skipping push")
        return
    url = f"{NTFY_URL.rstrip('/')}/{NTFY_TOPIC}"
    token = _read_token()
    headers = {
        "Title":    title,
        "Priority": priority,
        "Tags":     tags,
    }
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=body.encode("utf-8"), headers=headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=10) as r:
            logger.info(f"ntfy: posted {r.status} to {NTFY_TOPIC}")
    except Exception as e:
        logger.warning(f"ntfy send failed: {e}")


# -------- Main --------
def main() -> int:
    parser = argparse.ArgumentParser(description="crag Anchor SLO weekly report")
    parser.add_argument("--days",     type=int, default=7, help="Window in days")
    parser.add_argument("--force",    action="store_true", help="Run even if last run < 7d ago")
    parser.add_argument("--no-ntfy",  action="store_true", help="Skip ntfy emission")
    parser.add_argument("--verbose",  action="store_true", help="DEBUG logging")
    args = parser.parse_args()

    logger = _setup_logging(args.verbose)

    # Schedule gate
    skip, age = _too_recent(min_age_days=7)
    if skip and not args.force:
        logger.info(f"Skipping - last run {age:.1f} days ago (< 7d). Use --force to override.")
        return 0
    if skip:
        logger.info(f"Forced run - last run {age:.1f} days ago.")
    else:
        logger.info(f"Running - last run {age:.1f} days ago.")

    t0 = time.time()
    slis = [
        sli_recall_p99_latency(args.days, logger),
        sli_daemon_activity(args.days, logger),
        sli_insight_accuracy(args.days, logger),
        sli_recall_hit_rate(args.days, logger),
    ]
    elapsed = time.time() - t0

    # WS2 T5 — HONEST verdict taxonomy. Three disjoint buckets:
    #   no_data : SLI has absent/insufficient instrumentation (NEVER green)
    #   green   : ok AND has data
    #   breach  : has data AND not ok
    for s in slis:  # stamp an explicit status field on every SLI
        if s.get("no_data") or (s.get("value") is None and not s.get("ok")):
            s["status"] = "no_data"
        elif s.get("ok"):
            s["status"] = "ok"
        else:
            s["status"] = "breach"
    no_data = [s for s in slis if s["status"] == "no_data"]
    green   = [s for s in slis if s["status"] == "ok"]
    breaches = [s for s in slis if s["status"] == "breach"]
    green_count = len(green)
    no_data_count = len(no_data)
    fail_count = len(breaches)

    lines = [f"crag Anchor SLO report - last {args.days}d ({elapsed*1000:.0f}ms compute):"]
    for s in slis:
        if s.get("no_data") or (s.get("value") is None and not s.get("ok")):
            mark = "-"  # no_data: explicitly NOT green
        elif s.get("ok"):
            mark = "v"  # ASCII-safe (avoid cp1252 issues per cron unicode fix lesson)
        else:
            mark = "X"
        lines.append(f"  [{mark}] {s['name']}: {s.get('value_str', 'no_data')} / target {s['target_str']}  ({s.get('detail', '')})")

    lines.append(f"Verdict: {green_count} green, {fail_count} breach, {no_data_count} no_data "
                 f"(of {len(slis)} SLIs)")
    report = "\n".join(lines)
    logger.info("\n" + report)

    # ntfy — only on a breach (principle #1089: alert when action is required,
    # stay silent on the routine "all green" weekly run). The full report is
    # always in the log + dashboard SLO panel regardless.
    if not args.no_ntfy and fail_count > 0:
        title = f"crag Anchor SLO BREACH: {fail_count}/{len(slis)} SLIs breaching"
        _send_ntfy(title, report, "high", "warning,crag,slo", logger)
    else:
        logger.debug("SLO ntfy suppressed (no breach or --no-ntfy)")

    _stamp_last_run()
    return 0 if fail_count == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
