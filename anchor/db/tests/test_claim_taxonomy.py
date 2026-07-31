#!/usr/bin/env python3
# coding: utf-8
"""claim_taxonomy regression suite — v2 family/class taxonomy.

Standalone (mirrors test_claim_classification_quality.py / the CI loop in
.github/workflows/ci.yml, which runs `python db/tests/test_*.py`). The test
bodies are plain `test_*` functions with bare asserts, so the file also works
unchanged under pytest if it is ever added to the toolchain.

Covers, per the current understanding in docs/THE-LOOP.md §2 (2026-07-28):

  REGISTRY   12 classes, families consistent with name prefixes, LEGACY_MAP
             total over P1..P5, and the ADMISSION RULE enforced structurally —
             constructing a non-attested class with no spec_template or no
             null_world must RAISE. That rule is the whole point: a class that
             cannot say how it would be falsified must not be able to exist.

  CLASSIFY   at least one focused case per emittable class (11 — derived.card is
             registry-only), an ambiguous-prose case that must come back
             `unclassified` (v1 could not do this; being able to decline is what
             lets the taxonomy be revised from data), and the #3589 regression:
             a dated event that also mentions a file is auto.temporal, NOT
             auto.anchor — you cannot verify a past event by grepping a current
             file.

  SCANNER    smoke test against a THROWAWAY sqlite db in tmp. Never touches the
             live engine.db.

Exit codes: 0 = all pass, 1 = any failure.

Run:  python db/tests/test_claim_taxonomy.py
"""
from __future__ import annotations

import sqlite3
import sys
import tempfile
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

REPO_ROOT = Path(__file__).resolve().parents[2]
DB_DIR = REPO_ROOT / "db"
if str(DB_DIR) not in sys.path:
    sys.path.insert(0, str(DB_DIR))

import claim_layer as cl  # noqa: E402
import claim_taxonomy as ct  # noqa: E402


# ---------------------------------------------------------------------------
# 1. REGISTRY INTEGRITY
# ---------------------------------------------------------------------------

def test_registry_has_twelve_classes():
    assert len(ct.REGISTRY) == 12, f"expected 12 classes, got {len(ct.REGISTRY)}"
    assert set(ct.CLASS_NAMES) == set(ct.REGISTRY)
    # Every class named in THE-LOOP §2 is present.
    expected = {
        "auto.shell", "auto.anchor", "auto.temporal", "auto.config",
        "auto.probe", "auto.web", "auto.precondition",
        "judged.semantic",
        "attested.decision", "attested.observation", "attested.unfalsifiable",
        "derived.card",
    }
    assert set(ct.CLASS_NAMES) == expected, f"missing/extra: {set(ct.CLASS_NAMES) ^ expected}"


def test_families_consistent_with_name_prefixes():
    for name, klass in ct.REGISTRY.items():
        assert name.startswith(klass.family + "."), f"{name}: prefix != family {klass.family}"
        assert ct.family_of(name) == klass.family
        assert klass.family in ct.FAMILIES
    # Seven auto, one judged, three attested, one derived.
    counts: dict = {}
    for k in ct.REGISTRY.values():
        counts[k.family] = counts.get(k.family, 0) + 1
    assert counts == {"auto": 7, "judged": 1, "attested": 3, "derived": 1}, counts


def test_admission_rule_enforced_non_attested_needs_template_and_null_world():
    """A non-attested class with no spec_template or no null_world must RAISE."""
    for bad_kwargs, why in (
        (dict(spec_template=None, null_world="empty output"), "missing spec_template"),
        (dict(spec_template={"cmd": "x", "expect": "y"}, null_world=None), "missing null_world"),
        (dict(spec_template=None, null_world=None), "missing both"),
    ):
        raised = False
        try:
            ct.ClaimClass(name="auto.bogus", family="auto", meaning="bogus",
                          birth_test="two_sided", free=True, **bad_kwargs)
        except ct.TaxonomyAdmissionError:
            raised = True
        assert raised, f"admission rule did not fire for: {why}"


def test_admission_rule_allows_attested_without_template():
    """attested.* is the ONE exemption — it is never auto-checked."""
    ok = ct.ClaimClass(name="attested.example", family="attested", meaning="x",
                       spec_template=None, null_world=None,
                       birth_test="exempt_attested", free=True)
    assert ok.spec_template is None


def test_admission_rule_rejects_incoherent_family_and_birth_test():
    for kwargs, why in (
        (dict(name="judged.x", family="auto", meaning="m",
              spec_template={"a": 1}, null_world="n", birth_test="two_sided", free=True),
         "name prefix disagrees with family"),
        (dict(name="auto.x", family="auto", meaning="m",
              spec_template={"a": 1}, null_world="n", birth_test="exempt_attested", free=True),
         "auto family with attested birth test"),
        (dict(name="attested.x", family="attested", meaning="m",
              spec_template=None, null_world=None, birth_test="two_sided", free=True),
         "attested family with two-sided birth test"),
        (dict(name="weird.x", family="weird", meaning="m",
              spec_template={"a": 1}, null_world="n", birth_test="two_sided", free=True),
         "unknown family"),
        (dict(name="auto.x", family="auto", meaning="m",
              spec_template={"a": 1}, null_world="n", birth_test="nonsense", free=True),
         "unknown birth_test"),
    ):
        raised = False
        try:
            ct.ClaimClass(**kwargs)
        except ct.TaxonomyAdmissionError:
            raised = True
        assert raised, f"admission rule did not fire for: {why}"


def test_registry_spec_and_null_world_populated_where_required():
    for name, k in ct.REGISTRY.items():
        if k.family == "attested":
            assert k.spec_template is None, f"{name}: attested must not carry a template"
            assert k.birth_test == "exempt_attested"
        else:
            assert k.spec_template, f"{name}: needs a spec_template"
            assert k.null_world, f"{name}: needs a null_world"
    assert ct.REGISTRY["derived.card"].birth_test == "corpus_derived"
    # auto.shell must demand an output assertion, never a bare exit code.
    assert "expect" in ct.REGISTRY["auto.shell"].spec_template
    # auto.anchor's template must carry substrings (non-empty is the birth gate).
    assert ct.REGISTRY["auto.anchor"].spec_template["load_bearing_substrings"]


def test_legacy_map_is_total_over_p1_p5():
    assert set(ct.LEGACY_MAP) == set(cl.PREDICATE_CLASSES), \
        f"LEGACY_MAP not total: {set(ct.LEGACY_MAP) ^ set(cl.PREDICATE_CLASSES)}"
    assert ct.LEGACY_MAP == {
        "P1": "auto.shell", "P2": "auto.anchor", "P3": "auto.temporal",
        "P4": "judged.semantic", "P5": "attested.decision",
    }
    for target in ct.LEGACY_MAP.values():
        assert target in ct.REGISTRY, f"{target} not a registered class"


def test_derived_card_is_registry_only():
    assert "derived.card" in ct.REGISTRY
    assert "derived.card" not in ct.EMITTABLE_CLASSES
    assert len(ct.EMITTABLE_CLASSES) == 11


# ---------------------------------------------------------------------------
# 2. classify_v2 — one focused case per emittable class
# ---------------------------------------------------------------------------

# (text, source_file, expected_class)
CASES = [
    # attested.decision — an operator preference is terminal regardless of entities.
    ("The operator decided we always use the push-both script; never push to origin first.",
     None, "attested.decision"),
    # attested.observation — a measurement at time T; re-running it makes a NEW
    # measurement, it does not verify the old one.
    ("The recall path was benchmarked at 180 ms p95 over the full corpus.",
     None, "attested.observation"),
    # attested.unfalsifiable — quantified over the world, no falsifier at any price.
    ("Nobody ships a memory engine that re-grounds claims against reality.",
     None, "attested.unfalsifiable"),
    # auto.temporal — dated ship record, checkable against local git.
    ("PR #312 was merged on 2026-07-28 and shipped the grounding queue rewrite.",
     None, "auto.temporal"),
    # auto.web — URL subject plus an assertion recorded at save time.
    ("The endpoint https://crag.sh/llms.txt returns 200 with the manifest body.",
     None, "auto.web"),
    # auto.config — parsed key in a config file (parsing, not grepping).
    ("In stack.toml the models section sets the author key to a haiku-class value.",
     None, "auto.config"),
    # auto.probe — LIVE status of a port; a probe spec, not a shell command.
    ("The engine is listening on :8786 and its health endpoint answers.",
     None, "auto.probe"),
    # auto.precondition — a procedure; only its preconditions are replayable.
    ("Prerequisites: a linked BYOK provider and a populated project-roots registry.",
     None, "auto.precondition"),
    # auto.anchor — file subject WITH non-empty load-bearing substrings.
    ("engine_daemon.py wires the ClaimRollupHandler into the recall response.",
     None, "auto.anchor"),
    # auto.shell — an entity with a mechanical template that echoes an assertion.
    ("The GROUNDING_QUEUE_TTL variable governs how long a queued job survives.",
     None, "auto.shell"),
    # judged.semantic — a concrete referent that yields NO mechanical template
    # (a bare service name is not laptop-checkable without host+port, so
    # entity_extract.falsifier_for returns kind 'none'). Evidence must be
    # gathered and judged.
    ("The target segment is developers on claude-code who hit trust failures.",
     None, "judged.semantic"),
]


def test_classify_v2_covers_every_emittable_class():
    seen = set()
    for text, src, expected in CASES:
        got, reason = ct.classify_v2(text, source_file=src)
        assert got == expected, f"{text[:60]!r}\n   expected {expected}, got {got} ({reason})"
        assert reason, "every verdict must carry a reason"
        seen.add(got)
    missing = set(ct.EMITTABLE_CLASSES) - seen
    assert not missing, f"no focused case exercised: {sorted(missing)}"


def test_judged_semantic_reached_via_named_referent_without_entities():
    """The second judged branch: a CamelCase/quoted name that the entity lexer
    does not recognise is still something an evidence bundle can be gathered
    about, so it is judged rather than unclassified."""
    got, reason = ct.classify_v2("The TwoLayers section was folded into the hero stage.")
    assert got == "judged.semantic", f"got {got} ({reason})"


def test_classname_with_a_grep_assertion_prefers_the_free_shell_lane():
    """A classname yields a grep template whose `expect` echoes the symbol back —
    a real output assertion, so the free deterministic lane wins over the model."""
    got, reason = ct.classify_v2(
        "ProspectSeedService.upsertCompany does not populate the activity code column.")
    assert got == "auto.shell", f"got {got} ({reason})"


def test_classify_v2_returns_only_known_labels():
    for text, src, _ in CASES:
        got, _reason = ct.classify_v2(text, source_file=src)
        assert got in ct.EMITTABLE_CLASSES or got == ct.UNCLASSIFIED


def test_ambiguous_prose_is_unclassified_not_judged():
    """The honesty change vs v1: no rule firing is a REPORTABLE outcome.

    v1 was total by construction, so the taxonomy could never be shown wrong.
    Vague prose with no referent must not be swept into judged.semantic either —
    that would burn a model call to be told the model cannot decide.
    """
    for text in (
        "It generally works better that way in most situations.",
        "The approach turned out to be worth the effort overall.",
        "This tends to happen more often than expected.",
    ):
        got, reason = ct.classify_v2(text)
        assert got == ct.UNCLASSIFIED, f"{text!r} -> {got} ({reason}), expected unclassified"


def test_3589_dated_event_with_file_mention_is_temporal_not_anchor():
    """Insight #3589 defect 1, carried forward into v2.

    Classification is PER-CLAIM-TEXT. A past event cannot be verified by
    grepping a file that postdates it, so the temporal reading must win over
    both the claim's own file entity and the parent insight's source_file.
    """
    text = ("On 2026-07-12 a migration in engine_daemon.py corrupted the "
            "grounding queue and was reverted the same day.")
    got, reason = ct.classify_v2(text, source_file="db/engine_daemon.py")
    assert got == "auto.temporal", f"got {got} ({reason}) — #3589 defect 1 regressed"

    # Same claim, no source_file: still temporal (the marker is in the text).
    got2, _ = ct.classify_v2(text)
    assert got2 == "auto.temporal"

    # And the source_file must not be able to promote a decision into an anchor.
    got3, _ = ct.classify_v2(
        "We decided to always use the launcher rather than starting it by hand.",
        source_file="scripts/start-anchor.ps1")
    assert got3 == "attested.decision", f"source_file spray regressed: {got3}"


def test_source_file_alone_cannot_manufacture_an_anchor():
    """A source_file with no load-bearing substrings is a hollow file-exists
    check — it passes on the null world (empty file), so it is not an anchor."""
    got, _ = ct.classify_v2("It was tricky to get right.", source_file="db/claim_layer.py")
    assert got != "auto.anchor", "empty-substring anchor regressed (defect 2)"


def test_empty_text_is_unclassified():
    assert ct.classify_v2("")[0] == ct.UNCLASSIFIED
    assert ct.classify_v2("   ")[0] == ct.UNCLASSIFIED
    assert ct.classify_v2(None)[0] == ct.UNCLASSIFIED


def test_explicit_entities_are_used_verbatim():
    """Callers may pass pre-extracted entities; they must be honoured."""
    got, _ = ct.classify_v2("The router binds and is listening on :8788.",
                            entities=[{"entity": "8788", "entity_type": "port"}])
    assert got == "auto.probe"


# ---------------------------------------------------------------------------
# 3. SCANNER SMOKE — throwaway tmp DB only. NEVER the live engine.db.
# ---------------------------------------------------------------------------

_TMP_SCHEMA = """
CREATE TABLE claims (
    id INTEGER PRIMARY KEY,
    text TEXT,
    predicate_class TEXT,
    status TEXT DEFAULT 'active',
    superseded_by INTEGER
);
CREATE TABLE insights (
    id INTEGER PRIMARY KEY,
    project TEXT,
    content TEXT,
    source_file TEXT,
    status TEXT DEFAULT 'active',
    superseded_by INTEGER
);
CREATE TABLE insight_claims (
    insight_id INTEGER,
    claim_id INTEGER,
    role TEXT,
    weight REAL
);
"""


def _build_throwaway_db(path: Path) -> None:
    conn = sqlite3.connect(str(path))
    conn.executescript(_TMP_SCHEMA)
    conn.executemany(
        "INSERT INTO claims (id, text, predicate_class, superseded_by) VALUES (?,?,?,?)",
        [
            (1, "PR #312 was merged on 2026-07-28 and shipped the queue rewrite.", "P3", None),
            (2, "The operator decided we always use the push-both script.", "P5", None),
            (3, "engine_daemon.py wires the ClaimRollupHandler into the recall response.", "P2", None),
            (4, "It generally works better that way.", "P4", None),
            # Superseded rows must be excluded from the scan.
            (5, "A superseded claim that must not be counted.", "P4", 4),
        ],
    )
    conn.executemany(
        "INSERT INTO insights (id, project, content, source_file, status, superseded_by) "
        "VALUES (?,?,?,?,?,?)",
        [
            (10, "infra", "The recall path was benchmarked at 180 ms p95.", None, "active", None),
            (11, "infra", "Nobody ships a memory engine that re-grounds claims.", None, "active", None),
            # Has a claim -> excluded from the prose unit.
            (12, "infra", "Already decomposed insight.", None, "active", None),
            # Inactive -> excluded.
            (13, "infra", "An archived insight.", None, "archived", None),
        ],
    )
    conn.execute("INSERT INTO insight_claims (insight_id, claim_id, role, weight) VALUES (12,1,'core',1.0)")
    conn.commit()
    conn.close()


def test_scan_corpus_shape_against_throwaway_db():
    with tempfile.TemporaryDirectory() as td:
        db = Path(td) / "throwaway.db"
        _build_throwaway_db(db)
        conn = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True)
        try:
            rep = ct.scan_corpus(conn, samples_per_class=3)
        finally:
            conn.close()

        # -- unit counts: superseded claim excluded; decomposed + archived
        #    insights excluded from the prose unit.
        assert rep["unit_counts"]["claims"] == 4, rep["unit_counts"]
        assert rep["unit_counts"]["prose"] == 2, rep["unit_counts"]

        # -- histograms are total over the registry + unclassified.
        for key in ("claim_histogram", "prose_histogram", "combined_histogram"):
            hist = rep[key]
            assert set(hist) == set(ct.CLASS_NAMES) | {ct.UNCLASSIFIED}, key
        assert sum(rep["claim_histogram"].values()) == 4
        assert sum(rep["prose_histogram"].values()) == 2
        assert sum(rep["combined_histogram"].values()) == 6

        # -- the fixture's known classifications.
        assert rep["claim_histogram"]["auto.temporal"] == 1
        assert rep["claim_histogram"]["attested.decision"] == 1
        assert rep["claim_histogram"]["auto.anchor"] == 1
        assert rep["claim_histogram"][ct.UNCLASSIFIED] == 1
        assert rep["prose_histogram"]["attested.observation"] == 1
        assert rep["prose_histogram"]["attested.unfalsifiable"] == 1

        # -- cross-tab: rows are the legacy classes present, and each row sums
        #    to that legacy class's claim count.
        cross = rep["cross_tab"]
        assert set(cross) == {"P2", "P3", "P4", "P5"}, sorted(cross)
        assert cross["P3"]["auto.temporal"] == 1
        assert cross["P5"]["attested.decision"] == 1
        assert cross["P4"][ct.UNCLASSIFIED] == 1
        assert sum(sum(r.values()) for r in cross.values()) == 4

        # -- rollup buckets by family and totals 100%.
        for scope in ("claims", "prose", "combined"):
            r = rep["rollup"][scope]
            pct = sum(r[b + "_pct"] for b in
                      ("auto", "judged", "attested", "derived", ct.UNCLASSIFIED))
            assert abs(pct - 100.0) < 0.5, f"{scope} rollup pct = {pct}"
            assert r["total"] == sum(
                r[b] for b in ("auto", "judged", "attested", "derived", ct.UNCLASSIFIED))
        assert rep["rollup"]["combined"]["total"] == 6

        # -- samples carry ids, snippets and reasons; unclassified is sampled too.
        assert rep["samples"]["claims"][ct.UNCLASSIFIED], "unclassified must be sampled"
        for s in rep["samples"]["claims"]["auto.temporal"]:
            assert s["id"] and s["snippet"] and s["reason"]
            assert len(s["snippet"]) <= ct.SNIPPET_CHARS

        # -- metadata
        assert rep["legacy_map"] == ct.LEGACY_MAP
        assert isinstance(rep["runtime_sec"], float)

        # -- renders without raising, and mentions every class.
        text = ct.render_report(rep)
        for name in ct.CLASS_NAMES:
            assert name in text, f"{name} missing from rendered report"
        assert ct.UNCLASSIFIED in text


def test_scan_is_read_only_against_a_query_only_connection():
    """The scan must survive PRAGMA query_only — proof it issues no writes."""
    with tempfile.TemporaryDirectory() as td:
        db = Path(td) / "throwaway.db"
        _build_throwaway_db(db)
        conn = sqlite3.connect(str(db))
        conn.execute("PRAGMA query_only = ON")
        try:
            rep = ct.scan_corpus(conn)
        finally:
            conn.close()
        assert rep["unit_counts"]["claims"] == 4


# ---------------------------------------------------------------------------
# Standalone runner (CI executes `python db/tests/test_*.py`).
# ---------------------------------------------------------------------------

def _main() -> int:
    tests = [(n, o) for n, o in sorted(globals().items())
             if n.startswith("test_") and callable(o)]
    failures: list = []
    for name, fn in tests:
        try:
            fn()
            print(f"  [v] {name}")
        except AssertionError as exc:
            failures.append(f"{name}: {exc}")
            print(f"  [x] {name}: {exc}")
        except Exception as exc:  # noqa: BLE001 — a raising test is a failing test
            failures.append(f"{name}: {type(exc).__name__}: {exc}")
            print(f"  [x] {name}: {type(exc).__name__}: {exc}")
    print()
    print(f"PASS {len(tests) - len(failures)}  FAIL {len(failures)}")
    if failures:
        print("FAILURES:")
        for f in failures:
            print("  -", f)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(_main())
