#!/usr/bin/env python3
# coding: utf-8
"""save_insight auto-tag test suite — the suggest_tags fold-in (2026-07-27).

Standalone (no pytest — mirrors db/tests/test_write_gate.py).

Origin: `suggest_tags` was an MCP tool that existed ONLY as a mandatory
preparatory call before `save_insight` ("call suggest_tags first to avoid tag
fragmentation"). It was never used standalone, so it cost every agent session
a permanent JSON-schema slot in its context window, cost every save an extra
round-trip, and made `_embed_one()` run TWICE over the same content (once in
_do_suggest_tags, once in _do_save_insight_fast). It is now automatic
server-side behavior inside save_insight, reusing the embedding the save path
already computed, and is no longer an MCP tool (POST /suggest_tags remains).

This suite is the falsifier for that fold-in.

Tests:
  T_EXPLICIT_TAGS_PRESERVED   — caller supplies tags: they are stored verbatim
                                and the response carries NO `auto_tags` key
                                (the pre-fold-in contract is untouched).
  T_EXPLICIT_TAGS_NO_AUTOTAG  — the auto-tag helper is NEVER consulted when
                                the caller supplied tags (proved by a spy that
                                records invocation).
  T_EMPTY_TAGS_AUTOFILLED     — empty tags + an available embedding: tags are
                                populated from semantically similar existing
                                insights, and the applied tags are echoed back
                                as `auto_tags` (never silently invented).
  T_AUTOTAG_MATCHES_NEIGHBOURS— the auto-applied tags come from the SAME-topic
                                neighbours, not from the unrelated cluster.
  T_WHITESPACE_TAGS_AUTOFILLED— "   " counts as empty (not as a caller intent
                                to store a blank tag string).
  T_FAILSOFT_HELPER_RAISES    — the suggestion helper raising does NOT prevent
                                the insight from being saved; the row lands
                                with the caller's (empty) tags and no
                                `auto_tags` key. This is the hot write path of
                                the whole memory system — it must never fail
                                closed on a tag-suggestion bug.
  T_NO_EMBEDDING_NO_AUTOTAG   — model not loaded (new_vec is None): save still
                                succeeds, no auto-tagging attempted.
  T_SUGGEST_TAGS_SHAPE        — the refactor left the standalone
                                _do_suggest_tags response shape unchanged:
                                {"ok": True, "suggested_tags": [...],
                                 "based_on": [...]}.
  T_SUGGEST_TAGS_EMPTY_CORPUS — no tagged/embedded insights: still ok=True with
                                empty lists + the explanatory message.

Exit codes: 0 = all pass, 1 = any failure.

Run:
  python db/tests/test_save_insight_autotag.py
"""
from __future__ import annotations

import hashlib
import importlib.util
import os
import sqlite3
import sys
import tempfile
from pathlib import Path

import numpy as np

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

DB_DIR = Path(__file__).resolve().parents[1]           # db/
REPO_ROOT = DB_DIR.parent
DAEMON_DIR = REPO_ROOT / "apps" / "daemon"
DAEMON_PY = DAEMON_DIR / "engine_daemon.py"
LIVE_DB = DB_DIR / "engine.db"
MIGRATIONS = [
    "031_grounding_v3_claim_layer.sql",
    "032_grounding_v3_rev3.sql",
    "033_disposition_engine.sql",
]

for p in (str(DB_DIR), str(DAEMON_DIR)):
    if p not in sys.path:
        sys.path.insert(0, p)

FAILURES: list = []
PASSES: list = []


def check(name: str, cond: bool, detail: str = "") -> None:
    if cond:
        PASSES.append(name)
        print(f"  [v] {name}")
    else:
        FAILURES.append(f"{name}: {detail}")
        print(f"  [x] {name}: {detail}")


# ---------------------------------------------------------------------------
# Temp DB — schema-only clone of the live DB (never written to), + migrations.
# Mirrors apps/daemon/tests/test_aggregates.py::_build_temp_db.
# ---------------------------------------------------------------------------

def _apply_sql_file(conn: sqlite3.Connection, path: Path) -> None:
    # Mirrors apps/daemon/tests/test_aggregates.py::_apply_sql_file.
    # executescript (not a manual `;`-split loop) so a migration wrapped in
    # its own explicit BEGIN/COMMIT runs correctly instead of raising "cannot
    # start a transaction within a transaction". Tolerance also covers
    # "no such table": a migration in MIGRATIONS that ALTERs a table the
    # live-schema clone no longer has is a no-op, not an error -- the clone
    # already carries the final shape.
    raw = path.read_text(encoding="utf-8")
    no_comments = "\n".join(
        ln for ln in raw.splitlines() if not ln.strip().startswith("--")
    )
    try:
        conn.executescript(no_comments)
    except sqlite3.OperationalError as exc:
        msg = str(exc).lower()
        if ("duplicate column name" in msg or "already exists" in msg
                or "no such table" in msg):
            conn.rollback()
            return
        raise


def _build_temp_db() -> str:
    """Clone the live schema (structure only, NO rows) into a temp DB, then
    apply the v3 migrations idempotently. The live DB is opened read-only."""
    if not LIVE_DB.exists():
        print(f"FATAL: {LIVE_DB} missing — CI bootstraps it (see ci.yml); locally run the daemon once.")
        sys.exit(1)
    fd, path = tempfile.mkstemp(suffix=".db", prefix="autotag-test-")
    os.close(fd)
    conn = sqlite3.connect(path)
    src = sqlite3.connect(f"file:{LIVE_DB}?mode=ro", uri=True)
    stmts = [r[0] for r in src.execute(
        "SELECT sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'"
    ).fetchall()]
    src.close()
    for s in stmts:
        try:
            conn.execute(s)
        except sqlite3.OperationalError:
            pass
    conn.commit()
    for mig in MIGRATIONS:
        _apply_sql_file(conn, DB_DIR / "migrations" / mig)
    conn.commit()
    conn.close()
    return path


# ---------------------------------------------------------------------------
# Deterministic fake embeddings.
#
# 384-dim unit vectors (matching db/embed.py EMBEDDING_DIMS). Dims 0/1 are
# reserved as orthogonal "topic axes"; the remaining 382 dims carry per-text
# noise seeded by a hash of the text. Same-topic cosine lands ~0.5, cross-topic
# ~0.0 — similar enough to rank as neighbours, comfortably BELOW
# scoring.DEDUP_COSINE_THRESHOLD (0.85) so the dedup guard never fires and the
# tests exercise the realistic force=False path.
# ---------------------------------------------------------------------------
EMBED_DIMS = 384
TOPIC_AXIS = {"tunnel": 0, "pastry": 1}
_TEXT_TOPIC: dict = {}


def _fake_vec(text: str) -> np.ndarray:
    topic = _TEXT_TOPIC.get(text)
    vec = np.zeros(EMBED_DIMS, dtype="float64")
    if topic is not None:
        vec[TOPIC_AXIS[topic]] = 0.8
    seed = int(hashlib.sha256(text.encode("utf-8")).hexdigest()[:8], 16)
    rng = np.random.default_rng(seed)
    noise = rng.standard_normal(EMBED_DIMS - len(TOPIC_AXIS))
    noise /= np.linalg.norm(noise)
    vec[len(TOPIC_AXIS):] = noise * 0.8
    vec /= np.linalg.norm(vec)
    return vec.astype("float32")


def _fake_embed_one(text: str) -> bytes:
    return _fake_vec(text).tobytes()


# ---------------------------------------------------------------------------
# Daemon module under test
# ---------------------------------------------------------------------------

def _load_daemon_module():
    spec = importlib.util.spec_from_file_location("engine_daemon_autotag_test", str(DAEMON_PY))
    mod = importlib.util.module_from_spec(spec)
    sys.modules["engine_daemon_autotag_test"] = mod
    spec.loader.exec_module(mod)
    return mod


TEMP_DB = _build_temp_db()
daemon = _load_daemon_module()
daemon.DB_PATH = Path(TEMP_DB)
# Pretend the embedding model is loaded and swap in the deterministic stub, so
# the suite is hermetic (no ONNX download, no model warmup) and the similarity
# ranking is exactly predictable.
daemon._model_loaded = True
daemon._embed_one = _fake_embed_one

PROJECT = "autotag-test"

# Seeded corpus: two disjoint topics with disjoint tag vocabularies. The
# suggestion algorithm takes the top-20 neighbours by cosine sim (see
# _tag_suggestions_for_vec) — with fewer than 20 rows in the WHOLE corpus,
# every row is trivially a "neighbour" regardless of topic, so a small corpus
# cannot prove topic-scoping actually works. Measured separation for
# _fake_vec: same-topic cosine ~0.47, cross-topic ~-0.02 (comfortably below
# scoring.DEDUP_COSINE_THRESHOLD=0.85, so the dedup guard never fires either).
# 24 rows per topic guarantees the top-20 window for a same-topic query is
# saturated entirely by that topic, regardless of how many other-topic rows
# exist in the same project.
_TUNNEL_SENTENCES = [
    "The reverse SSH tunnel dropped when the VPS rebooted mid-session.",
    "Autossh keepalive settings decide how fast a dead tunnel is noticed.",
    "A stale tunnel socket keeps the port bound and blocks the reconnect.",
    "The forward tunnel silently stopped forwarding after a laptop sleep cycle.",
    "Watchdog restarts the tunnel process but not the stale local socket.",
    "ServerAliveInterval on the ssh client controls dead-peer detection.",
    "A reused local port after a crash refuses to rebind until the OS frees it.",
    "The VPS-side sshd config caps concurrent forwarded ports per session.",
    "Two tunnels racing on the same port causes an EADDRINUSE at boot.",
    "Reverse tunnel health checks should hit the forwarded port, not the VPS uptime.",
    "A tunnel that looks up means only that TCP accepted, not that the app answered.",
    "Autossh's monitor port distinguishes a hung tunnel from a dead one.",
    "The tunnel survived a network blip but not a full VPS reboot.",
    "SSH multiplexing lets a dead control socket wedge every dependent tunnel.",
    "Firewall rule changes on the VPS can silently drop an established tunnel.",
    "A tunnel restart script must kill the old process before rebinding the port.",
    "Clock skew between laptop and VPS breaks SSH key timestamp validation for the tunnel.",
    "The tunnel's keepalive interval trades detection speed against idle bandwidth.",
    "A half-open tunnel socket can sit in CLOSE_WAIT for hours undetected.",
    "Restarting the tunnel mid-deploy dropped the operator's live session.",
    "The tunnel's reconnect backoff should jitter to avoid a thundering herd on VPS reboot.",
    "A wrong host key after a VPS rebuild silently blocks every tunnel reconnect attempt.",
    "The tunnel's systemd unit needs Restart=always or a crash loop stays dead.",
    "Port 22 rate limiting on the VPS can starve the tunnel's reconnect attempts.",
]
_PASTRY_SENTENCES = [
    "Laminated dough needs the butter block at the same plasticity as the detrempe.",
    "Over-proofed croissants leak butter and lose their honeycomb crumb.",
    "A too-warm kitchen melts the butter layer before the final fold.",
    "Resting the dough between folds relaxes the gluten for a cleaner laminate.",
    "Egg wash applied too early seals the layers and flattens the rise.",
    "An underbaked croissant collapses on cooling from residual steam.",
    "The detrempe should be slightly firmer than the butter block, not softer.",
    "Scoring the dough evenly keeps the oven spring symmetric.",
    "A cold oven start lets the butter melt before steam can set the layers.",
    "Too much flour on the bench toughens the outer dough layer.",
    "The final proof should double the dough without collapsing the layers.",
    "Butter that's too cold cracks instead of folding into sheets.",
    "A rushed lamination compresses the layers into a dense, greasy crumb.",
    "Steam in the first bake minutes keeps the crust from setting too soon.",
    "Uneven rolling thickness bakes some layers faster than others.",
    "The dough should chill between every fold to keep the butter solid.",
    "Over-kneading the detrempe develops gluten meant for bread, not pastry.",
    "A too-humid proofing box condenses water onto the dough surface.",
    "Trimming the dough edges before the final roll keeps the layers straight.",
    "The croissant's honeycomb structure depends on distinct, unmerged layers.",
    "Butter squeezing out during lamination means the dough got too warm.",
    "A short bench rest before shaping keeps the dough from snapping back.",
    "Glaze applied while still hot melts unevenly across the croissant.",
    "The final shape's tightness determines how evenly it proofs and bakes.",
]
TUNNEL_VOCAB = ["ssh", "tunnel", "vps", "keepalive"]
PASTRY_VOCAB = ["baking", "croissant", "dough", "proofing"]


def _rotating_tags(vocab: list, i: int) -> str:
    """3-of-N rotating subset so tag frequency isn't perfectly uniform
    (mirrors real tag distributions) while every tag still appears often
    enough across the topic's rows to be a plausible top-5 suggestion."""
    subset = [vocab[(i + j) % len(vocab)] for j in range(len(vocab) - 1)]
    return ",".join(subset)


SEED_ROWS = (
    [("tunnel", s, _rotating_tags(TUNNEL_VOCAB, i)) for i, s in enumerate(_TUNNEL_SENTENCES)]
    + [("pastry", s, _rotating_tags(PASTRY_VOCAB, i)) for i, s in enumerate(_PASTRY_SENTENCES)]
)


def _seed_corpus() -> None:
    conn = sqlite3.connect(TEMP_DB)
    for topic, content, tags in SEED_ROWS:
        _TEXT_TOPIC[content] = topic
        conn.execute(
            """INSERT INTO insights (project, type, content, tags, status, embedding,
                                     created_at, updated_at)
               VALUES (?, 'gotcha', ?, ?, 'active', ?, '2026-07-01T00:00:00+00:00',
                       '2026-07-01T00:00:00+00:00')""",
            (PROJECT, content, tags, _fake_vec(content).tobytes()),
        )
    conn.commit()
    conn.close()


def _stored_tags(insight_id: int):
    conn = sqlite3.connect(TEMP_DB)
    row = conn.execute("SELECT tags FROM insights WHERE id=?", (insight_id,)).fetchone()
    conn.close()
    return row[0] if row else None


def _save(content: str, tags, topic: str = "tunnel", force: bool = False, project: str = PROJECT):
    """Call the fast save path exactly as the /save_insight endpoint does."""
    _TEXT_TOPIC[content] = topic
    resp, _emb = daemon._do_save_insight_fast(
        content, "gotcha", tags, "", project, force, None, None, None,
    )
    return resp


# ---------------------------------------------------------------------------
# T_EXPLICIT_* — caller-supplied tags: behavior must be byte-identical to
# the pre-fold-in daemon. Uses its OWN project ("-explicit" suffix) so these
# writes never become neighbours that pollute the seeded PROJECT corpus the
# other suites assert exact tag sets against.
# ---------------------------------------------------------------------------

EXPLICIT_PROJECT = PROJECT + "-explicit"


def run_T_EXPLICIT():
    print("\n[T_EXPLICIT]")

    resp = _save(
        "Explicit-tag probe: the watchdog restarted the tunnel after two failed probes.",
        "manual-tag-a, manual-tag-b",
        project=EXPLICIT_PROJECT,
    )
    ok = resp.get("ok") is True and resp.get("id")
    check("T_EXPLICIT_TAGS_SAVED", bool(ok), str(resp))
    if not ok:
        return
    check(
        "T_EXPLICIT_TAGS_PRESERVED",
        _stored_tags(resp["id"]) == "manual-tag-a, manual-tag-b",
        f"stored={_stored_tags(resp['id'])!r}",
    )
    check(
        "T_EXPLICIT_TAGS_NO_AUTO_TAGS_KEY",
        "auto_tags" not in resp,
        f"response leaked auto_tags={resp.get('auto_tags')!r}",
    )

    # A spy proves the helper is not merely returning nothing — it is never
    # called at all when the caller supplied tags.
    calls: list = []
    real_helper = daemon._tag_suggestions_for_vec

    def spy(conn, vec, project, limit):
        calls.append(project)
        return real_helper(conn, vec, project, limit)

    daemon._tag_suggestions_for_vec = spy
    try:
        _save(
            "Explicit-tag spy probe: keepalive of 15s catches a dead tunnel inside a minute.",
            "spy-tag",
            project=EXPLICIT_PROJECT,
        )
    finally:
        daemon._tag_suggestions_for_vec = real_helper
    check("T_EXPLICIT_TAGS_NO_AUTOTAG_CALL", calls == [], f"helper called {len(calls)}x")


# ---------------------------------------------------------------------------
# T_AUTOTAG_* — empty tags + an embedding: the fold-in fires.
# ---------------------------------------------------------------------------

def run_T_AUTOTAG():
    print("\n[T_AUTOTAG]")

    resp = _save(
        "Auto-tag probe: the tunnel died silently and no keepalive noticed for an hour.",
        "",
    )
    ok = resp.get("ok") is True and resp.get("id")
    check("T_EMPTY_TAGS_SAVED", bool(ok), str(resp))
    if not ok:
        return

    stored = _stored_tags(resp["id"])
    check("T_EMPTY_TAGS_AUTOFILLED", bool(stored and stored.strip()), f"stored={stored!r}")
    check(
        "T_EMPTY_TAGS_AUTO_TAGS_REPORTED",
        isinstance(resp.get("auto_tags"), list) and bool(resp.get("auto_tags")),
        f"auto_tags={resp.get('auto_tags')!r}",
    )
    check(
        "T_AUTOTAG_RESPONSE_MATCHES_STORED",
        stored == ", ".join(resp.get("auto_tags") or []),
        f"stored={stored!r} auto_tags={resp.get('auto_tags')!r}",
    )
    applied = set(resp.get("auto_tags") or [])
    tunnel_vocab = {"ssh", "tunnel", "vps", "keepalive"}
    pastry_vocab = {"baking", "croissant", "dough", "proofing"}
    check(
        "T_AUTOTAG_MATCHES_NEIGHBOURS",
        applied and applied <= tunnel_vocab and not (applied & pastry_vocab),
        f"applied={sorted(applied)}",
    )

    # Whitespace-only tags are "empty", not a caller intent to store blanks.
    resp_ws = _save(
        "Whitespace-tag probe: a stale tunnel socket survives the parent ssh process.",
        "   ",
    )
    check(
        "T_WHITESPACE_TAGS_AUTOFILLED",
        resp_ws.get("ok") is True and bool(resp_ws.get("auto_tags")),
        str(resp_ws),
    )

    # Cross-topic sanity: a pastry insight must not inherit tunnel tags.
    resp_p = _save(
        "Auto-tag probe: the croissant dough tore because the butter was too cold.",
        "",
        topic="pastry",
    )
    applied_p = set(resp_p.get("auto_tags") or [])
    check(
        "T_AUTOTAG_TOPIC_SCOPED",
        applied_p and applied_p <= pastry_vocab and not (applied_p & tunnel_vocab),
        f"applied={sorted(applied_p)}",
    )


# ---------------------------------------------------------------------------
# T_FAILSOFT — a tag-suggestion bug must NEVER block a legitimate save.
# ---------------------------------------------------------------------------

def run_T_FAILSOFT():
    print("\n[T_FAILSOFT]")

    real_helper = daemon._tag_suggestions_for_vec

    def exploding_helper(conn, vec, project, limit):
        raise RuntimeError("simulated tag-suggestion failure")

    daemon._tag_suggestions_for_vec = exploding_helper
    try:
        resp = _save(
            "Fail-soft probe: the tunnel reconnected but the forwarded port stayed dead.",
            "",
        )
    finally:
        daemon._tag_suggestions_for_vec = real_helper

    check(
        "T_FAILSOFT_INSIGHT_STILL_SAVED",
        resp.get("ok") is True and bool(resp.get("id")),
        str(resp),
    )
    check(
        "T_FAILSOFT_NO_AUTO_TAGS_KEY",
        "auto_tags" not in resp,
        f"auto_tags={resp.get('auto_tags')!r}",
    )
    if resp.get("id"):
        check(
            "T_FAILSOFT_TAGS_LEFT_EMPTY",
            not (_stored_tags(resp["id"]) or "").strip(),
            f"stored={_stored_tags(resp['id'])!r}",
        )

    # The connection must survive the failure too — the very next save works.
    resp_next = _save(
        "Fail-soft recovery probe: autossh respawned the tunnel after the socket cleared.",
        "",
    )
    check(
        "T_FAILSOFT_NEXT_SAVE_UNAFFECTED",
        resp_next.get("ok") is True and bool(resp_next.get("auto_tags")),
        str(resp_next),
    )


# ---------------------------------------------------------------------------
# T_NO_EMBEDDING — degraded mode (model not loaded): save works, no autotag.
# ---------------------------------------------------------------------------

def run_T_NO_EMBEDDING():
    print("\n[T_NO_EMBEDDING]")

    daemon._model_loaded = False
    try:
        resp = _save(
            "No-embedding probe: the daemon started in degraded mode with no ONNX runtime.",
            "",
            force=True,  # no vector => no cosine dedup; force keeps the path deterministic
        )
    finally:
        daemon._model_loaded = True

    check(
        "T_NO_EMBEDDING_STILL_SAVED",
        resp.get("ok") is True and bool(resp.get("id")),
        str(resp),
    )
    check(
        "T_NO_EMBEDDING_NO_AUTOTAG",
        "auto_tags" not in resp,
        f"auto_tags={resp.get('auto_tags')!r}",
    )


# ---------------------------------------------------------------------------
# T_SUGGEST_TAGS — the standalone HTTP-only path is unchanged by the refactor.
# ---------------------------------------------------------------------------

def run_T_SUGGEST_TAGS():
    print("\n[T_SUGGEST_TAGS]")

    probe = "Suggest-tags probe: the tunnel needs a keepalive to fail fast."
    _TEXT_TOPIC[probe] = "tunnel"
    res = daemon._do_suggest_tags(probe, PROJECT, 5)
    check(
        "T_SUGGEST_TAGS_SHAPE",
        res.get("ok") is True
        and isinstance(res.get("suggested_tags"), list)
        and isinstance(res.get("based_on"), list),
        str(res),
    )
    check(
        "T_SUGGEST_TAGS_RANKS_NEIGHBOURS",
        set(res.get("suggested_tags") or []) <= {"ssh", "tunnel", "vps", "keepalive"},
        str(res.get("suggested_tags")),
    )
    check(
        "T_SUGGEST_TAGS_BASED_ON_SHAPE",
        all(isinstance(b, dict) and "id" in b and "similarity" in b
            for b in (res.get("based_on") or [])),
        str(res.get("based_on"))[:200],
    )

    # An unscoped project with no tagged/embedded rows keeps the empty contract.
    res_empty = daemon._do_suggest_tags(probe, "project-with-no-insights", 5)
    check(
        "T_SUGGEST_TAGS_EMPTY_CORPUS",
        res_empty.get("ok") is True
        and res_empty.get("suggested_tags") == []
        and res_empty.get("based_on") == []
        and "message" in res_empty,
        str(res_empty),
    )

    # Model unavailable keeps the loud, explicit error (not a silent empty).
    daemon._model_loaded = False
    try:
        res_nomodel = daemon._do_suggest_tags(probe, PROJECT, 5)
    finally:
        daemon._model_loaded = True
    check(
        "T_SUGGEST_TAGS_NO_MODEL_ERRORS",
        res_nomodel.get("ok") is False and "error" in res_nomodel,
        str(res_nomodel),
    )


def main():
    print(f"temp DB: {TEMP_DB}")
    _seed_corpus()
    try:
        run_T_EXPLICIT()
        run_T_AUTOTAG()
        run_T_FAILSOFT()
        run_T_NO_EMBEDDING()
        run_T_SUGGEST_TAGS()
    finally:
        for ext in ("", "-wal", "-shm"):
            try:
                os.unlink(TEMP_DB + ext)
            except OSError:
                pass

    total = len(PASSES) + len(FAILURES)
    print(f"\n{'=' * 60}")
    print(f"Results: {len(PASSES)}/{total} passed, {len(FAILURES)} failed")
    if FAILURES:
        print("\nFailed:")
        for f in FAILURES:
            print(f"  - {f}")
        sys.exit(1)
    else:
        print("All tests passed.")
        sys.exit(0)


if __name__ == "__main__":
    main()
