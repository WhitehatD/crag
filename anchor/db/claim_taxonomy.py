# coding: utf-8
"""Claim FAMILY/CLASS taxonomy -- current understanding per THE-LOOP section 2 (2026-07-28).

This module is the executable form of the four-family / twelve-class taxonomy
described in `docs/THE-LOOP.md` section 2, which replaced the P1-P5 numbering. It is a
MEASUREMENT INSTRUMENT, not a migration: nothing here writes to the database,
nothing here is called by the daemon's save path, and `claim_layer.py` (the
live P1-P5 classifier) is untouched. The point is to classify the real corpus
under the new taxonomy so the taxonomy can be revised from data.

Three properties make that honest:

1. `classify_v2` is DETERMINISTIC and LLM-free, like `claim_layer.classify_claim`.
2. It can return `unclassified`. v1 was total by construction (every claim got a
   class), which meant the taxonomy could never be shown to be wrong. Here, a
   claim no rule fires on confidently is reported as `unclassified` and its text
   is surfaced as the taxonomy-revision feed.
3. The ADMISSION RULE from THE-LOOP section 2 ("no class ships without a falsifier
   template except under `attested.*`") is enforced structurally at import: the
   registry raises if a non-attested, non-derived class lacks a spec_template or
   a null_world. A class that cannot say how it would be falsified cannot exist.

Classification is PER-CLAIM-TEXT (lesson from insight #3589): the parent
insight's `source_file` is a weak last-resort hint for `auto.anchor` only, and
it can never override a temporal or attested reading of the claim's own words.
"""
from __future__ import annotations

import re
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional

_THIS_DIR = Path(__file__).resolve().parent
if str(_THIS_DIR) not in sys.path:
    sys.path.insert(0, str(_THIS_DIR))

import claim_layer  # noqa: E402 -- marker sets + ClaimDraft helpers are reused, never copied
import entity_extract  # noqa: E402

# ---------------------------------------------------------------------------
# Families and the sentinel for "no rule fired confidently".
# ---------------------------------------------------------------------------
FAMILY_AUTO = "auto"          # daemon checks alone -- deterministic, free forever
FAMILY_JUDGED = "judged"      # a model judges gathered evidence -- async BYOK
FAMILY_ATTESTED = "attested"  # true by authority/record -- never auto-checked
FAMILY_DERIVED = "derived"    # a claim about the corpus itself -- computed on read

FAMILIES = (FAMILY_AUTO, FAMILY_JUDGED, FAMILY_ATTESTED, FAMILY_DERIVED)

# NOT a class. The honesty change vs the P1-P5 layer: a claim no rule fires on
# is reported as such instead of being swept into a terminal bucket.
UNCLASSIFIED = "unclassified"

BIRTH_TESTS = ("two_sided", "exempt_attested", "corpus_derived")


class TaxonomyAdmissionError(ValueError):
    """Raised when a class violates the THE-LOOP section 2 admission rule."""


@dataclass(frozen=True)
class ClaimClass:
    """One class in the taxonomy.

    `spec_template` is the SHAPE of the falsifier spec this class authors -- a
    parameterized template, never free-form code (THE-LOOP section 3: dry-running an
    agent-authored falsifier is RCE-on-save unless the grammar is constrained).

    `null_world` is the state of the world in which the falsifier MUST fail.
    It exists because the two-sided birth test needs a second gate: a falsifier
    that passes on current reality AND on the null world is a tautology and is
    rejected at save. Recording the null world per class is what makes that gate
    mechanical rather than a matter of opinion.

    `free` means verification consumes no model tokens (a deterministic check, a
    read-time computation, or no check at all). It is a cost property, not a
    family alias -- rollups bucket by FAMILY, not by this flag.
    """
    name: str
    family: str
    meaning: str
    spec_template: Optional[dict]
    null_world: Optional[str]
    birth_test: str
    free: bool

    def __post_init__(self) -> None:
        if self.family not in FAMILIES:
            raise TaxonomyAdmissionError(
                f"{self.name!r}: unknown family {self.family!r} (want one of {FAMILIES})")
        # The name IS the family path -- a class whose prefix disagrees with its
        # declared family would make every prefix-based rollup silently wrong.
        if not self.name.startswith(self.family + "."):
            raise TaxonomyAdmissionError(
                f"{self.name!r}: name must start with its family prefix {self.family + '.'!r}")
        if self.birth_test not in BIRTH_TESTS:
            raise TaxonomyAdmissionError(
                f"{self.name!r}: unknown birth_test {self.birth_test!r} (want one of {BIRTH_TESTS})")
        # THE ADMISSION RULE (THE-LOOP section 2), as code: no class ships without a
        # falsifier template except under attested.*. derived.* is exempt from
        # the *authored* template requirement in the doc (its falsifier is a
        # membership fingerprint computed on read) but we still demand both
        # fields, because a corpus-claim with no null world cannot be checked
        # either -- being stricter than the doc here costs nothing.
        if self.family != FAMILY_ATTESTED:
            if not self.spec_template:
                raise TaxonomyAdmissionError(
                    f"{self.name!r}: non-attested class must declare a spec_template")
            if not self.null_world:
                raise TaxonomyAdmissionError(
                    f"{self.name!r}: non-attested class must declare a null_world")
        # Lifecycle coherence: the family decides the birth-test semantics.
        expected = {
            FAMILY_AUTO: "two_sided",
            FAMILY_JUDGED: "two_sided",
            FAMILY_ATTESTED: "exempt_attested",
            FAMILY_DERIVED: "corpus_derived",
        }[self.family]
        if self.birth_test != expected:
            raise TaxonomyAdmissionError(
                f"{self.name!r}: family {self.family!r} requires birth_test "
                f"{expected!r}, got {self.birth_test!r}")


def _registry() -> dict:
    """Build the class registry. Raises at import if any class is inadmissible."""
    classes = [
        # --- auto.* -- deterministic, free forever, two-sided birth test -------
        ClaimClass(
            name="auto.shell",
            family=FAMILY_AUTO,
            meaning="allowlisted read-only command plus a REQUIRED output assertion "
                    "(never a bare exit code)",
            spec_template={"cmd": "<allowlisted read-only command>",
                           "expect": "<substring the output MUST contain>",
                           "safety_class": "read_only"},
            null_world="command produces empty output / matches nothing",
            birth_test="two_sided",
            free=True,
        ),
        ClaimClass(
            name="auto.anchor",
            family=FAMILY_AUTO,
            meaning="a file contains expected substrings (non-empty REQUIRED)",
            spec_template={"file": "<repo-relative path>",
                           "load_bearing_substrings": ["<non-empty>"]},
            null_world="empty file (a bare file-exists check passes here, which "
                       "is exactly the vacuous-falsifier hole this gate closes)",
            birth_test="two_sided",
            free=True,
        ),
        ClaimClass(
            name="auto.temporal",
            family=FAMILY_AUTO,
            meaning="an event assertion checked against local git ground truth",
            spec_template={"assertion": "<dated event>", "check": "git_log_or_events"},
            null_world="empty git history",
            birth_test="two_sided",
            free=True,
        ),
        ClaimClass(
            name="auto.config",
            family=FAMILY_AUTO,
            meaning="a parsed key=value in json/yaml/toml/ini/env (parsing, not grepping)",
            spec_template={"file": "<config path>", "format": "json|yaml|toml|ini|env",
                           "key_path": "<dotted key>", "expect_value": "<value>"},
            null_world="empty or absent config file",
            birth_test="two_sided",
            free=True,
        ),
        ClaimClass(
            name="auto.probe",
            family=FAMILY_AUTO,
            meaning="port/service/HTTP status -- a probe SPEC, not a shell command",
            spec_template={"kind": "port|http", "target": "<host:port or url>",
                           "expect": "<open|status code|body substring>", "timeout_s": 5},
            null_world="closed port / connection refused",
            birth_test="two_sided",
            free=True,
        ),
        ClaimClass(
            name="auto.web",
            family=FAMILY_AUTO,
            meaning="GET a URL and check an assertion recorded at save time",
            spec_template={"url": "https://<host>/<path>", "method": "GET",
                           "expect_status": 200, "expect_substring": "<recorded at save>",
                           "timeout_s": 10},
            null_world="404 or empty body",
            birth_test="two_sided",
            free=True,
        ),
        ClaimClass(
            name="auto.precondition",
            family=FAMILY_AUTO,
            meaning="a procedure's preconditions only -- the procedure itself is "
                    "side-effectful and un-replayable",
            spec_template={"preconditions": [{"check": "<template ref>", "expect": "<assertion>"}],
                           "procedure_ref": "<never replayed>"},
            null_world="precondition target absent",
            birth_test="two_sided",
            free=True,
        ),
        # --- judged.* -- a model judges gathered evidence ----------------------
        ClaimClass(
            name="judged.semantic",
            family=FAMILY_JUDGED,
            meaning="evidence bundle plus a judged, empirically falsifiable question "
                    "(the LLM lane; was P4)",
            spec_template={"sources": ["<read-only local evidence command or file>"],
                           "question": "<falsifiable yes/no question>"},
            # The judged lane still gets a null world: the question must be one an
            # empty evidence bundle answers NO. That is the same gate
            # claim_layer._P4_NONFALSIFIABLE_Q_RE already applies to leading
            # questions, expressed as a birth-test rather than a regex.
            null_world="empty evidence bundle -- a sound question answers NO here",
            birth_test="two_sided",
            free=False,
        ),
        # --- attested.* -- true by authority/record, never auto-checked --------
        ClaimClass(
            name="attested.decision",
            family=FAMILY_ATTESTED,
            meaning="operator/team decisions and preferences -- terminal (was P5)",
            spec_template=None,
            null_world=None,
            birth_test="exempt_attested",
            free=True,
        ),
        ClaimClass(
            name="attested.observation",
            family=FAMILY_ATTESTED,
            meaning="a measurement at time T; a TTL governs how long it stays "
                    "representative, not a falsifier",
            spec_template=None,
            null_world=None,
            birth_test="exempt_attested",
            free=True,
        ),
        ClaimClass(
            name="attested.unfalsifiable",
            family=FAMILY_ATTESTED,
            meaning="absence/universal claims ('nobody ships X') -- saved but FLAGGED, "
                    "never injected as settled fact",
            spec_template=None,
            null_world=None,
            birth_test="exempt_attested",
            free=True,
        ),
        # --- derived.* -- a claim about the corpus itself ----------------------
        ClaimClass(
            name="derived.card",
            family=FAMILY_DERIVED,
            meaning="a cluster card; membership fingerprint plus centroid is its "
                    "falsifier. NEVER emitted by classify_v2 -- a card is created by "
                    "the index layer, never read out of insight text",
            spec_template={"membership_fingerprint": "<sha over member claim ids>",
                           "centroid": "<embedding ref>", "drift_threshold": 0.15},
            null_world="cluster with zero members",
            birth_test="corpus_derived",
            free=True,
        ),
    ]
    reg = {}
    for c in classes:
        if c.name in reg:
            raise TaxonomyAdmissionError(f"duplicate class name {c.name!r}")
        reg[c.name] = c
    return reg


REGISTRY: dict = _registry()
CLASS_NAMES: tuple = tuple(REGISTRY)

# Classes classify_v2 can actually emit. derived.card is registry-only: a card is
# a statement about the corpus produced by the index layer, so reading one out of
# an insight's prose would be a category error.
EMITTABLE_CLASSES: tuple = tuple(n for n in CLASS_NAMES if n != "derived.card")

# Total over the closed P1-P5 taxonomy (claim_layer.PREDICATE_CLASSES).
LEGACY_MAP: dict = {
    claim_layer.P1_MECHANICAL: "auto.shell",
    claim_layer.P2_DOCUMENTARY: "auto.anchor",
    claim_layer.P3_TEMPORAL: "auto.temporal",
    claim_layer.P4_SEMANTIC: "judged.semantic",
    claim_layer.P5_AXIOMATIC: "attested.decision",
}


def family_of(class_name: str) -> str:
    """Family for a class name; `unclassified` maps to itself."""
    if class_name == UNCLASSIFIED:
        return UNCLASSIFIED
    return class_name.split(".", 1)[0]


# ===========================================================================
# Rule assets for classify_v2.
#
# Everything claim_layer already owns is IMPORTED, not copied: _P5_MARKERS,
# _FEEDBACK_MARKERS, _EPHEMERAL_MARKERS, _NORMATIVE_PRACTICE_MARKERS,
# _GENERAL_PRACTICE_MARKERS, _has_file_subject, _p2_load_bearing_substrings.
# Only markers with NO v1 equivalent are defined here -- the classes v1 had no
# lane for (unfalsifiable, observation, web, config, probe, precondition).
# ===========================================================================

# Absence/universal claims quantified over THE WORLD, not over a local repo.
# Deliberately narrow: "no code changes occurred on 2026-07-18" is a LOCAL
# absence and git can decide it (auto.temporal), so world-scope subject words
# are required. A claim that quantifies over everyone who ships software has no
# falsifier at any price -- it must be saved and flagged, never injected.
_UNFALSIFIABLE_MARKERS = re.compile(
    r"\b(?:nobody\b|no\s+one\b|no-one\b|"
    r"no\s+(?:public|known|existing|other|competing|competitor|vendor|tool|"
    r"product|company|framework|library|startup|incumbent)\b|"
    r"none\s+(?:exists?\b|of\s+the\s+existing\b|on\s+the\s+market\b)|"
    r"there\s+is\s+no\s+(?:known|public|existing|other)\b|"
    r"never\s+been\s+(?:shipped|built|done|solved|published|attempted)\b|"
    r"does\s+not\s+exist\s+(?:anywhere|publicly|in\s+the\s+market)\b|"
    r"first\s+(?:ever|of\s+its\s+kind)\b)",
    re.I,
)

# A measurement taken at time T. Its truth is not re-checkable -- re-running the
# benchmark produces a NEW measurement, it does not verify the old one. So a TTL
# governs how long it stays representative (attested.observation), and handing it
# a falsifier would fabricate a verdict. Pairs with entity_extract._OBS_STRONG,
# which already catches the doomed-by-design literal class (line refs, long
# hashes, build tags, big counts) for exactly the same reason.
_MEASUREMENT_MARKERS = re.compile(
    r"\b(?:measured|benchmarked|profiled|timed\s+at|clocked|"
    r"took\s+[\d.]+\s*(?:ms|s|sec|secs|seconds|min|minutes|hours)|"
    r"latency|throughput|p9[59]\b|"
    r"[\d.]+\s*(?:ms|MB|GB|KB|TB)\b|"
    r"\d+(?:\.\d+)?\s*%\s*(?:faster|slower|reduction|savings|coverage|"
    r"improvement|hit\s+rate|of\s+the)|"
    r"\d[\d,]*\s+(?:insertions|deletions|additions|LOC|lines|files\s+changed)|"
    r"net\s+change\s+(?:of|across|is))",
    re.I,
)

# A URL is only auto.web if the claim asserts something CHECKABLE about it. A
# claim that merely mentions a link ("see https://...") has no recorded assertion,
# and GETting it would verify the link's uptime, not the claim.
_URL_RE = re.compile(r"https?://\S{3,}", re.I)
_WEB_ASSERT_RE = re.compile(
    r"\b(?:returns?|responds?|serves?|redirects?|resolves?|renders?|"
    r"reachable|unreachable|is\s+live|available\s+at|"
    r"status\s*(?:code)?\s*\d{3}|\b(?:200|301|302|401|403|404|500|502|503)\b|"
    r"contains?)\b",
    re.I,
)

# A config file plus key/value phrasing means the claim is about a PARSED value,
# not about a substring somewhere in a file (that is auto.anchor). Splitting the
# two matters because grepping `port: 8788` out of a yaml comment is a false
# pass, while parsing the key is not.
_CONFIG_FILE_RE = re.compile(
    r"(?:\b[\w.\-/\\]+|\B)\.(?:json|ya?ml|toml|ini|env|conf|cfg|properties)\b", re.I)
_CONFIG_KV_RE = re.compile(
    r"\b(?:key|keys|field|fields|option|options|setting|settings|configured|"
    r"configuration|value|values|default|defaults|entry|entries|section|"
    r"property|parameter|flag|declares?|specif(?:y|ies|ied)|set\s+to|is\s+set)\b",
    re.I,
)

# LIVE status only. "runs on port 8788" is deliberately NOT probe phrasing: the
# host-profile doctrine in claim_layer says to grep the launcher/config for the
# port rather than probe a socket, so that claim belongs in the shell lane.
_PROBE_ASSERT_RE = re.compile(
    r"\b(?:listen(?:s|ing)?\s+on|bound\s+to|binds?\s+to|"
    r"is\s+(?:up|down|open|closed|reachable|unreachable|serving)|"
    r"connection\s+refused|health\s*(?:check|endpoint)|/healthz?\b|"
    r"port\s+\d{2,5}\s+is\s+(?:open|closed)|responds?\s+(?:on|with)|"
    r"returns?\s+(?:HTTP\s*)?\d{3})\b",
    re.I,
)
_PROBE_ENTITY_TYPES = ("port", "service", "domain", "ip")

# A procedure is side-effectful and un-replayable, so only its PRECONDITIONS are
# checkable. Narrow by design: most normative "you must run X" prose is caught
# earlier by claim_layer._NORMATIVE_PRACTICE_MARKERS and lands attested.decision,
# which is the safer reading.
_PROCEDURE_RE = re.compile(
    r"(?:\bto\s+\w+[^,.]{0,60},\s*(?:first|start\s+by|begin\s+by)\b|"
    r"\bstep\s+\d\b|\bsteps?\s+\d\s*(?:-|to|through)\s*\d\b|"
    r"\bfirst\s+\w+[^,.]{0,40},\s*then\b|"
    r"\bthe\s+(?:procedure|runbook|sequence)\s+(?:is|requires|starts)\b|"
    r"\bprerequisites?\b|\bpreconditions?\b)",
    re.I,
)

# Existence/location phrasing. Gates the ONE falsifier template that can be
# vacuous: `path_exists`. "deploy.yml must include every build-affecting path"
# is a claim about CONTENT -- answering it with `test -e deploy.yml` passes
# forever regardless of truth, which is the same false-fresh hole the two-sided
# birth test exists to close. Without existence phrasing such a claim falls
# through to the judged lane instead of getting a tautological check.
_EXISTENCE_RE = re.compile(
    r"\b(?:exists?|existed|lives?\s+(?:at|in|under)|located\s+(?:at|in|under)|"
    r"is\s+(?:at|in|under)\s+[/\\~]|present\s+(?:at|in)|installed\s+(?:at|in)|"
    r"found\s+(?:at|in)|stored\s+(?:at|in)|canonical\s+path|"
    r"is\s+missing|is\s+absent|was\s+deleted|no\s+longer\s+exists)\b",
    re.I,
)

# Concrete referents for the judged lane. A judged claim needs something an
# evidence bundle can be gathered ABOUT. Vague prose with no referent is
# unclassified, not judged -- sending it to a model would burn a token to have
# the model tell us it cannot decide.
_CAMEL_RE = re.compile(r"\b[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]+)+\b")     # CamelCase, case-sensitive
_QUOTED_RE = re.compile(r"[`\"'][^`\"']{3,}[`\"']")
_REF_RE = re.compile(r"\b(?:PR|issue|ticket)\s*#?\d+|#\d{2,}\b", re.I)

# auto.shell demands an output assertion that is load-bearing about the claim.
# grep-shaped templates echo the asserted symbol/value back, so their `expect` IS
# the assertion. `path_exists` only asserts existence, hence the _EXISTENCE_RE gate.
_ASSERTIVE_FALSIFIER_KINDS = ("grep_config", "grep_symbol")


@dataclass
class _Ctx:
    """Per-call derived state, computed once and shared across rules."""
    text: str
    source_file: Optional[str]
    entities: list = field(default_factory=list)
    draft: object = None
    types: frozenset = frozenset()


def _build_ctx(text: str, source_file: Optional[str], entities) -> _Ctx:
    ents = entities
    if ents is None:
        # PER-CLAIM-TEXT extraction (insight #3589): entities come from THIS
        # claim's words, never inherited from the parent insight.
        ents = [{"entity": e["entity"], "entity_type": e["entity_type"]}
                for e in entity_extract.extract_entities(text)]
    ents = list(ents or [])
    draft = claim_layer.ClaimDraft(text=text, entities=ents)
    return _Ctx(text=text, source_file=source_file, entities=ents, draft=draft,
                types=frozenset(e["entity_type"] for e in ents))


def _shell_candidate(ctx: _Ctx) -> Optional[str]:
    """Return the entity backing an auto.shell falsifier, or None.

    Requires (a) a mechanical template from entity_extract.falsifier_for, (b) a
    NON-EMPTY `expect` (the class forbids bare exit-0), and (c) for the
    existence-only `path_exists` kind, existence phrasing in the claim.
    """
    for e in ctx.entities:
        etype, val = e["entity_type"], e["entity"]
        # Reuse the same entity quality gate the mechanical falsifier path uses:
        # k8s-vocab domains, reverse-package names, reserved IPs and negated
        # endpoints produce falsifiers that say nothing about the claim.
        if not entity_extract._falsifier_entity_ok(etype, val, ctx.text):
            continue
        fal = entity_extract.falsifier_for(etype, val)
        kind, expect = fal.get("kind"), (fal.get("expect") or "").strip()
        if kind in (None, "none") or not expect:
            continue
        if kind in _ASSERTIVE_FALSIFIER_KINDS:
            return val
        if kind == "path_exists" and _EXISTENCE_RE.search(ctx.text):
            return val
    return None


def classify_v2(text: str, source_file: Optional[str] = None,
                entities: Optional[list] = None) -> tuple:
    """Classify one claim (or one prose unit) under the family/class taxonomy.

    Returns `(class_name_or_"unclassified", reason)`. Deterministic, zero LLM.

    Rule order encodes what is SAFE, not what is convenient. Attested readings
    run before automatic ones because a claim that is terminal by nature must
    never be handed a falsifier (a fabricated probe corrupts; "not grounded" only
    costs coverage). Within the auto lanes, the more specific template wins, and
    `auto.temporal` runs before `auto.anchor` because a past event cannot be
    verified by grepping a file that postdates it (insight #3589, defect 1).

    `source_file` is the PARENT insight's file. It is a weak last-resort hint for
    `auto.anchor` only, and it can never override an earlier rule -- that spray is
    exactly what #3589 caught.
    """
    text = (text or "").strip()
    if not text:
        return (UNCLASSIFIED, "empty text")

    ctx = _build_ctx(text, source_file, entities)

    # -- attested.decision: an operator preference/decision/policy is axiomatic
    # regardless of any entity it happens to mention.
    if claim_layer._P5_MARKERS.search(text):
        return ("attested.decision", "decision/preference/policy marker")
    if claim_layer._FEEDBACK_MARKERS.search(text):
        return ("attested.decision", "user-correction/feedback marker")
    # A normative process rule ("must verify X before Y") is a recommendation.
    # No empirical result invalidates a recommendation, so it is terminal.
    if claim_layer._NORMATIVE_PRACTICE_MARKERS.search(text):
        return ("attested.decision", "normative practice rule (requires/must + practice verb)")
    # General craft advice with no file subject of its own. The file-subject gate
    # is #3589 defect 3: without it, imperative advice gets anchored to whatever
    # file the parent insight happened to carry.
    if claim_layer._GENERAL_PRACTICE_MARKERS.search(text) and \
            not claim_layer._has_file_subject(ctx.draft):
        return ("attested.decision", "general craft practice, no file subject")

    # -- attested.unfalsifiable: quantified over the world. Saved and FLAGGED;
    # Gate must never inject it as settled fact.
    if _UNFALSIFIABLE_MARKERS.search(text):
        return ("attested.unfalsifiable", "absence/universal claim over the world")

    # -- attested.observation: a fact true at ONE instant on ONE machine. v1 sent
    # these to terminal P5 for the same reason; the new taxonomy can say WHY (a
    # TTL governs representativeness) instead of calling a measurement a decision.
    if claim_layer._EPHEMERAL_MARKERS.search(text):
        return ("attested.observation", "ephemeral host-runtime state (measurement at time T)")
    if _MEASUREMENT_MARKERS.search(text):
        return ("attested.observation", "measurement/metric literal")
    if any(p.search(text) for p in entity_extract._OBS_STRONG):
        return ("attested.observation", "doomed-by-design literal (line ref/hash/build tag/count)")

    # -- auto.temporal: a dated/ship-shaped event, checkable against local git.
    # BEFORE every file-anchored lane (#3589 defect 1).
    if claim_layer._P3_MARKERS.search(text):
        return ("auto.temporal", "temporal event marker (date/PR/commit/ship verb)")

    # -- auto.web: a URL plus an assertion that was recorded at save time.
    if _URL_RE.search(text) and _WEB_ASSERT_RE.search(text):
        return ("auto.web", "URL subject with a checkable assertion")

    # -- auto.config: a config FILE plus key/value phrasing (parse, not grep).
    if _CONFIG_FILE_RE.search(text) and _CONFIG_KV_RE.search(text):
        return ("auto.config", "config-file subject with key/value phrasing")

    # -- auto.probe: live port/service/HTTP status. Needs BOTH a probe-able
    # entity and explicit liveness phrasing; a bare mention of a domain is not a
    # claim about that domain being up.
    if (ctx.types & set(_PROBE_ENTITY_TYPES)) and _PROBE_ASSERT_RE.search(text):
        return ("auto.probe", "live port/service/endpoint status assertion")

    # -- auto.precondition: only the preconditions of a side-effectful procedure
    # are replayable.
    if _PROCEDURE_RE.search(text):
        return ("auto.precondition", "procedure/runbook shape -- preconditions only")

    # -- auto.anchor: the claim is about a file's CURRENT content AND yields
    # non-empty load-bearing substrings. An empty substring list degrades to a
    # file-exists check that passes on the null world (empty file), which the
    # two-sided birth test rejects -- so it is not an anchor claim at all.
    anchor_eligible = (claim_layer._has_file_subject(ctx.draft)
                       or bool(source_file and str(source_file).strip()))
    if anchor_eligible and claim_layer._p2_load_bearing_substrings(ctx.draft):
        return ("auto.anchor", "file subject with non-empty load-bearing substrings")

    # -- auto.shell: an entity yields a mechanical template WITH an output
    # assertion (see _shell_candidate for why path_exists is gated).
    cand = _shell_candidate(ctx)
    if cand:
        return ("auto.shell", f"mechanical falsifier template with output assertion ({cand})")

    # -- judged.semantic: concrete referents, no mechanical lane. Evidence can be
    # gathered about it; a model decides.
    if ctx.entities:
        return ("judged.semantic", "concrete entity referent, no mechanical lane")
    if _CAMEL_RE.search(text) or _QUOTED_RE.search(text) or _REF_RE.search(text):
        return ("judged.semantic", "concrete named referent (identifier/quote/ref)")

    # -- Nothing fired. This is the taxonomy-revision feed, not a bucket.
    return (UNCLASSIFIED, "no rule fired confidently -- no referent, no marker")


# ===========================================================================
# CORPUS SCAN -- read-only measurement. Callers open the connection; this
# function NEVER writes and never opens/closes a connection itself
# (db/lifecycle.py house style).
# ===========================================================================

SAMPLES_PER_CLASS = 5
SNIPPET_CHARS = 90

_ROLLUP_BUCKETS = (FAMILY_AUTO, FAMILY_JUDGED, FAMILY_ATTESTED, FAMILY_DERIVED, UNCLASSIFIED)


def _snippet(text: str, width: int = SNIPPET_CHARS) -> str:
    t = " ".join((text or "").split())
    return t[:width]


def _blank_histogram() -> dict:
    h = {name: 0 for name in CLASS_NAMES}
    h[UNCLASSIFIED] = 0
    return h


def _rollup(histogram: dict) -> dict:
    total = sum(histogram.values())
    buckets = {b: 0 for b in _ROLLUP_BUCKETS}
    for name, n in histogram.items():
        buckets[family_of(name)] += n
    out = {"total": total}
    for b in _ROLLUP_BUCKETS:
        out[b] = buckets[b]
        out[b + "_pct"] = round(buckets[b] / total * 100, 2) if total else 0.0
    return out


def _merge_histograms(a: dict, b: dict) -> dict:
    return {k: a.get(k, 0) + b.get(k, 0) for k in set(a) | set(b)}


def scan_corpus(conn, samples_per_class: int = SAMPLES_PER_CLASS) -> dict:
    """Classify the live corpus under the v2 taxonomy. READ-ONLY.

    Two units are scanned because they measure different things:
      * `claims`  -- every non-superseded claim, classified from its OWN text.
        This is the population the v1 layer already typed, so it yields the
        legacy x v2 cross-tab (how much of P4/P5 moves into free auto lanes).
      * `prose`   -- ACTIVE insights that have NO claims yet, classified as one
        prose unit. This is the un-decomposed backlog; it says what the
        taxonomy would do with the ~90% of the corpus the claim layer has not
        reached.

    Returns a plain dict (JSON-serializable) -- rendering is separate.
    """
    t0 = time.time()

    claim_hist = _blank_histogram()
    prose_hist = _blank_histogram()
    cross: dict = {}
    samples: dict = {name: [] for name in list(CLASS_NAMES) + [UNCLASSIFIED]}
    prose_samples: dict = {name: [] for name in list(CLASS_NAMES) + [UNCLASSIFIED]}

    claim_rows = conn.execute(
        "SELECT id, text, predicate_class FROM claims "
        "WHERE superseded_by IS NULL ORDER BY id"
    ).fetchall()

    for row in claim_rows:
        cid, text, legacy = row[0], row[1], row[2]
        cls, reason = classify_v2(text)
        claim_hist[cls] = claim_hist.get(cls, 0) + 1
        legacy_key = legacy or "(null)"
        cross.setdefault(legacy_key, _blank_histogram())
        cross[legacy_key][cls] = cross[legacy_key].get(cls, 0) + 1
        if len(samples[cls]) < samples_per_class:
            samples[cls].append({"id": cid, "legacy": legacy,
                                 "snippet": _snippet(text), "reason": reason})

    # ACTIVE insights with no claims -- the un-decomposed backlog.
    prose_rows = conn.execute(
        "SELECT i.id, i.content, i.source_file FROM insights i "
        "WHERE i.status = 'active' AND i.superseded_by IS NULL "
        "  AND NOT EXISTS (SELECT 1 FROM insight_claims ic WHERE ic.insight_id = i.id) "
        "ORDER BY i.id"
    ).fetchall()

    for row in prose_rows:
        iid, content, src = row[0], row[1], row[2]
        cls, reason = classify_v2(content, source_file=src)
        prose_hist[cls] = prose_hist.get(cls, 0) + 1
        if len(prose_samples[cls]) < samples_per_class:
            prose_samples[cls].append({"id": iid, "unit": "prose",
                                       "snippet": _snippet(content), "reason": reason})

    combined = _merge_histograms(claim_hist, prose_hist)

    return {
        "unit_counts": {"claims": len(claim_rows), "prose": len(prose_rows)},
        "claim_histogram": claim_hist,
        "prose_histogram": prose_hist,
        "combined_histogram": combined,
        "cross_tab": cross,
        "rollup": {
            "claims": _rollup(claim_hist),
            "prose": _rollup(prose_hist),
            "combined": _rollup(combined),
        },
        "samples": {"claims": samples, "prose": prose_samples},
        "legacy_map": dict(LEGACY_MAP),
        "runtime_sec": round(time.time() - t0, 2),
        "taxonomy_source": "docs/THE-LOOP.md section 2 (2026-07-28) -- current understanding",
    }


# ---------------------------------------------------------------------------
# Human rendering (pure string formatting; no I/O).
# ---------------------------------------------------------------------------

def _bar(n: int, total: int, width: int = 24) -> str:
    if not total:
        return ""
    return "#" * max(0, int(round(n / total * width)))


def render_report(rep: dict) -> str:
    out: list = []
    ap = out.append
    uc = rep["unit_counts"]

    ap("=" * 78)
    ap("CLAIM TAXONOMY SCAN -- v2 families/classes vs the live corpus")
    ap(rep["taxonomy_source"])
    ap(f"scanned: {uc['claims']} claims (non-superseded) + {uc['prose']} claim-less active insights"
       f"   runtime {rep['runtime_sec']}s")
    ap("=" * 78)

    def hist_block(title: str, hist: dict, unit_total: int) -> None:
        ap("")
        ap(f"-- {title} " + "-" * max(0, 74 - len(title)))
        for name in list(CLASS_NAMES) + [UNCLASSIFIED]:
            n = hist.get(name, 0)
            pct = (n / unit_total * 100) if unit_total else 0.0
            ap(f"  {name:<24} {n:>6}  {pct:>6.2f}%  {_bar(n, unit_total)}")
        ap(f"  {'TOTAL':<24} {unit_total:>6}")

    hist_block("(a) v2 histogram -- CLAIMS (unit=claim text)", rep["claim_histogram"], uc["claims"])

    # (b) cross-tab
    ap("")
    ap("-- (b) LEGACY x V2 CROSS-TAB (rows = P1..P5, cols = v2 class) " + "-" * 15)
    cols = [n for n in list(CLASS_NAMES) + [UNCLASSIFIED]
            if any(rep["cross_tab"].get(r, {}).get(n, 0) for r in rep["cross_tab"])]
    short = {n: (n.split(".", 1)[1][:9] if "." in n else n[:9]) for n in cols}
    header = "  legacy | " + " ".join(f"{short[c]:>9}" for c in cols) + " |    total"
    ap(header)
    ap("  " + "-" * (len(header) - 2))
    legacy_order = [c for c in claim_layer.PREDICATE_CLASSES if c in rep["cross_tab"]]
    legacy_order += [k for k in sorted(rep["cross_tab"]) if k not in legacy_order]
    for legacy in legacy_order:
        row = rep["cross_tab"][legacy]
        tot = sum(row.values())
        ap(f"  {legacy:<6} | " + " ".join(f"{row.get(c, 0):>9}" for c in cols) + f" | {tot:>8}")
    ap("  " + "-" * (len(header) - 2))
    totals = {c: sum(r.get(c, 0) for r in rep["cross_tab"].values()) for c in cols}
    ap("  TOTAL  | " + " ".join(f"{totals[c]:>9}" for c in cols)
       + f" | {sum(totals.values()):>8}")
    ap("  legacy expectation: " + ", ".join(f"{k}->{v}" for k, v in rep["legacy_map"].items()))

    hist_block("(c) v2 histogram -- PROSE (unit=prose, active insights with no claims)",
               rep["prose_histogram"], uc["prose"])

    # (d) rollup
    ap("")
    ap("-- (d) ROLLUP by family " + "-" * 54)
    ap(f"  {'scope':<10} {'total':>7} {'free auto':>12} {'judged':>12} {'attested':>12} "
       f"{'derived':>10} {'unclassified':>14}")
    for scope in ("claims", "prose", "combined"):
        r = rep["rollup"][scope]
        ap(f"  {scope:<10} {r['total']:>7} "
           f"{r[FAMILY_AUTO]:>5} {r[FAMILY_AUTO + '_pct']:>5.1f}% "
           f"{r[FAMILY_JUDGED]:>5} {r[FAMILY_JUDGED + '_pct']:>5.1f}% "
           f"{r[FAMILY_ATTESTED]:>5} {r[FAMILY_ATTESTED + '_pct']:>5.1f}% "
           f"{r[FAMILY_DERIVED]:>3} {r[FAMILY_DERIVED + '_pct']:>4.1f}% "
           f"{r[UNCLASSIFIED]:>6} {r[UNCLASSIFIED + '_pct']:>6.1f}%")

    # (e) samples
    for scope, label in (("claims", "CLAIMS"), ("prose", "PROSE")):
        ap("")
        ap(f"-- (e) SAMPLES -- {label} " + "-" * max(0, 56 - len(label)))
        for name in list(CLASS_NAMES) + [UNCLASSIFIED]:
            rows = rep["samples"][scope].get(name, [])
            hist = rep["claim_histogram"] if scope == "claims" else rep["prose_histogram"]
            ap(f"  [{name}]  n={hist.get(name, 0)}")
            if not rows:
                ap("      (none)")
                continue
            for s in rows:
                ap(f"      #{s['id']:<6} {s['snippet']}")
                ap(f"              why: {s['reason']}")
    ap("")
    return "\n".join(out)
