"""crag-anchor scoring constants — SINGLE SOURCE OF TRUTH (WS2 T6).

Every tunable that governs how the engine ranks, verifies, promotes, and
dedups knowledge lived scattered across engine_daemon.py (3× duplicated
hybrid weights + inline formula strings) and engine-cli.py. This module
collects them so a change lands in exactly one place and the daemon and the
operator CLI agree.

Honesty tags on every constant:
  measured              — value backed by logged/measured evidence in the engine.
  unvalidated-heuristic — value is a reasonable guess; NOT empirically tuned.

Do NOT add behaviour here. This is data only. Importers:
  - apps/daemon/engine_daemon.py  (path-inserts db/ — see its sys.path.insert)
  - db/engine-cli.py              (same dir)

Time-based confidence DECAY (DECAY_FACTOR/DECAY_WINDOW_DAYS/DECAY_FLOOR/
DECAY_PRINCIPLE_FLAG_DAYS, and their sole consumer db/lifecycle.py) was
REMOVED 2026-08-26 — a weekly scheduled loop silently shrinking confidence
by age directly contradicted THE-LOOP.md:158 ("Nothing expires. Age is not
evidence.") and Rule 2 ("nothing is in charge... no scheduler or
truth-policy layer"). ~44% of the corpus (1,900+/4,349 insights) already
carried a decayed value; archived to
_archive/crag-dumps/049_pre_decay_removal_confidence_snapshot.json before
removal. VERIFY_*_UP/DOWN below is a DIFFERENT, non-decaying mechanism —
an explicit evidence-triggered confidence update (agent calls
`verify(id, status)` after acting on a claim), not a scheduled age-based
mutation, and is unaffected by this removal.
"""
from __future__ import annotations

# ---------------------------------------------------------------------------
# Hybrid recall ranking weights (with embeddings available)
#   hybrid = W_COSINE*cosine + W_FTS*fts
# Duplicated pre-WS2 at daemon ~385, ~2621, ~2735 plus 3 formula strings.
#
# CONFIDENCE REMOVED FROM RANKING (THE-LOOP item 11, 2026-08-28). THE-LOOP.md
# section 14 lists "confidence as trust" as explicitly excluded from the
# final model — a note's rank should come from how well it matches, not from
# a number an agent assigned it. The prior 0.15/0.35 weights were carried
# over from a since-superseded 2026-07-20 design revision that accepted
# confidence as a "weak retrieval prior, never gates trust"; the current
# THE-LOOP.md tightened that position and this constant never caught up
# until now. Renormalized the remaining two weights to sum to 1.0 rather
# than reusing the old 0.50/0.35 ratio verbatim — both were "unvalidated-
# heuristic" to begin with, so there was no measured ratio to preserve.
# ---------------------------------------------------------------------------
HYBRID_W_COSINE: float = 0.60  # unvalidated-heuristic — semantic weight
HYBRID_W_FTS: float = 0.40     # unvalidated-heuristic — lexical (BM25) weight
HYBRID_FORMULA: str = "0.60*cosine + 0.40*fts"

# No-embedding fallback (model not loaded / row unembedded) — FTS is now the
# only signal available, so it carries the full weight.
NOEMB_W_FTS: float = 1.0
NOEMB_FORMULA: str = "1.0*fts (no embeddings)"

# ---------------------------------------------------------------------------
# Verification confidence deltas
# ---------------------------------------------------------------------------
VERIFY_INSIGHT_UP: float = 0.10    # unvalidated-heuristic — +conf on 'verified'
VERIFY_INSIGHT_DOWN: float = 0.20  # unvalidated-heuristic — -conf on 'stale'
VERIFY_PRINCIPLE_UP: float = 0.05  # unvalidated-heuristic — gentler (curated)
VERIFY_PRINCIPLE_DOWN: float = 0.10  # unvalidated-heuristic
# Below this confidence a 'stale' verdict flips insight.status to 'stale'.
STALE_STATUS_FLOOR: float = 0.30   # unvalidated-heuristic

# ---------------------------------------------------------------------------
# Promotion / distillation
# ---------------------------------------------------------------------------
PROMOTE_SEED_CONFIDENCE: float = 0.90  # unvalidated-heuristic — manual/auto promote + distill seed


# ---------------------------------------------------------------------------
# Dedup guard (save_insight cosine gate)
# ---------------------------------------------------------------------------
DEDUP_COSINE_THRESHOLD: float = 0.85   # unvalidated-heuristic — cosine dup cutoff
DEDUP_JACCARD_THRESHOLD: float = 0.72  # unvalidated-heuristic — shingle fallback

