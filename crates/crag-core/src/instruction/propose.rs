//! Reconciling what one extraction pass proposes against what already exists.
//!
//! THE-LOOP §2's identity and §6's Admit, as pure functions over already-known
//! facts. Nothing here reads a file, runs a check, or decides a schema for
//! where a check lives — that is a storage decision nobody has made yet, and
//! this module does not need it: reconciliation is a diff between two lists,
//! keyed by content, regardless of what holds either list.

use crate::identity::author::{hex, sha256};
use crate::spec::{Expect, Kind, Spec};
use std::collections::{BTreeMap, HashSet};

/// THE-LOOP §2: identity is content — the hash of claim, kind, spec and
/// expectation, never the line number. Two checks are the same check when these four agree, however
/// differently their lines are numbered later — which is the whole reason
/// identity is not the line number: an extraction can misjudge a line's
/// number by hundreds of lines in a file it read correctly in every other
/// respect, because the count, not the content, is what an agent estimates
/// rather than reads.
///
/// `spec`'s JSON serializes with sorted keys — crag-core takes no
/// `preserve_order` feature, so `serde_json::Value::Object` is a `BTreeMap`
/// underneath — so two specs built with the same fields in a different order
/// still hash identically. Construction order was never part of what a check
/// means.
///
/// Deliberately separate from [`crate::identity::author::proposition_fp`], which hashes
/// only the claim text for the note product's existing `checks.proposition_fp`
/// column. Folding `expect`/`kind`/`spec` into THAT fingerprint would be a
/// second, independent decision — its hash is pinned by tests against a
/// live schema, and this function exists so the new identity is correct from
/// its first line rather than approximated by reusing the old one.
pub fn check_id(claim: &str, kind: Kind, spec: &Spec, expect: Expect) -> String {
    let canon = format!(
        "{}\u{1}{}\u{1}{}\u{1}{}",
        claim.trim(),
        kind.as_str(),
        serde_json::to_string(&spec.0).unwrap_or_default(),
        expect.as_str(),
    );
    hex(&sha256(canon.as_bytes()))
}

/// One check as a proposal describes it.
pub struct Proposed {
    pub claim: String,
    pub kind: Kind,
    pub spec: Spec,
    pub expect: Expect,
    /// The line this proposal came from, for `site` — never for identity.
    pub line: usize,
    /// What a check crag cannot read itself depends on; carried to `attach`
    /// unchanged and never part of identity.
    pub reads: Vec<String>,
    pub label: Option<String>,
}

/// One check as it already exists, from whichever store holds it. `content_id`
/// is [`check_id`] computed at the time it was admitted; `handle` is whatever
/// the caller's storage uses to refer to it and is returned unexamined.
pub struct Existing<H> {
    pub content_id: String,
    pub handle: H,
}

/// The outcomes of THE-LOOP §6's Admit. Every proposed check is a question
/// already being asked (kept), a new one (admitted), or one a person has
/// said to stop asking (ignored); every existing check either survived this
/// pass or did not (retired).
pub struct Reconciled<H> {
    /// Existing checks a proposal matched by content. History and lane state
    /// are untouched by this; only `site` (the line) moves to the proposal's.
    pub kept: Vec<(H, Proposed)>,
    /// Proposals matching no existing check. Callers run these once (THE-LOOP
    /// §5: every new check is read once, at birth) before treating
    /// them as live — reconciliation only decides identity, it does not ask.
    pub admitted: Vec<Proposed>,
    /// Existing checks no proposal in this pass matched. "No longer answered
    /// or shown, history kept" — never deleted here or anywhere else.
    pub retired: Vec<H>,
    /// Proposals whose identity is a check already retired on this source.
    /// `retire` means "stop asking": the line is still in the file, and a
    /// later extraction reading it again does not re-admit the question.
    pub ignored: Vec<(H, Proposed)>,
}

/// Diff `proposed` against `existing`, matched on [`check_id`]; `retired`
/// are the source's retired checks, whose identities are not admitted again.
///
/// A proposal naming an id more than once collapses to the first — the same
/// claim about the same thing proposed twice in one pass is one check, not
/// two competing for the same history.
pub fn reconcile<H>(
    existing: Vec<Existing<H>>,
    retired: Vec<Existing<H>>,
    proposed: Vec<Proposed>,
) -> Reconciled<H> {
    let mut by_id: BTreeMap<String, H> = BTreeMap::new();
    for e in existing {
        by_id.insert(e.content_id, e.handle);
    }
    let mut retired_by_id: BTreeMap<String, H> = BTreeMap::new();
    for e in retired {
        retired_by_id.insert(e.content_id, e.handle);
    }

    let mut kept = Vec::new();
    let mut admitted = Vec::new();
    let mut ignored = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for p in proposed {
        let id = check_id(&p.claim, p.kind, &p.spec, p.expect);
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        match by_id.remove(&id) {
            Some(handle) => kept.push((handle, p)),
            None => match retired_by_id.remove(&id) {
                Some(handle) => ignored.push((handle, p)),
                None => admitted.push(p),
            },
        }
    }

    // Every match above REMOVED its entry from by_id, so whatever remains
    // was never proposed again this pass — that is the retired set, with no
    // second filter needed to find it.
    let retired = by_id.into_values().collect();

    Reconciled {
        kept,
        admitted,
        retired,
        ignored,
    }
}

/// Why a line yields no check. THE-LOOP §6's Extract: a verdict with neither
/// checks nor a rewrite names one of these, so a claim the agent could not
/// check is recorded as such instead of reading like a heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineReason {
    /// A heading, a blank, a fence — the line states nothing.
    Structural,
    /// An illustration ("e.g. src/foo.ts"), not a rule about the repository.
    Example,
    /// A rule that applies only when something holds ("if a .env exists").
    Conditional,
    /// A real claim no reader crag has can answer; carries the agent's why.
    Uncheckable,
}

impl LineReason {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "structural" => Some(Self::Structural),
            "example" => Some(Self::Example),
            "conditional" => Some(Self::Conditional),
            "uncheckable" => Some(Self::Uncheckable),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Structural => "structural",
            Self::Example => "example",
            Self::Conditional => "conditional",
            Self::Uncheckable => "uncheckable",
        }
    }
}

/// One line's answer, per THE-LOOP §6's Extract: checks (one or more), a
/// reason it yields none, or ambiguous — a proposal to rewrite the line.
/// `Unexplained` is a verdict that is none of these: no checks, no rewrite,
/// and no reason crag accepts (absent, unknown, or `uncheckable` with no why).
pub enum LineVerdict {
    Checks(usize),
    Reason(LineReason),
    Ambiguous,
    Unexplained,
}

impl LineVerdict {
    /// Classify one verdict from its parts. Checks win over a rewrite, and a
    /// rewrite over a reason; a reason is read only when neither is given.
    pub fn of(checks: usize, ambiguous: bool, reason: Option<&str>, why: Option<&str>) -> Self {
        if checks > 0 {
            return Self::Checks(checks);
        }
        if ambiguous {
            return Self::Ambiguous;
        }
        match reason.and_then(LineReason::parse) {
            Some(LineReason::Uncheckable) if why.is_none_or(|w| w.trim().is_empty()) => {
                Self::Unexplained
            }
            Some(r) => Self::Reason(r),
            None => Self::Unexplained,
        }
    }
}

/// Whether a line states nothing by its shape alone: blank, a markdown
/// heading, a code-fence marker, or a bullet with no letters in it (`-`,
/// `* * *`, `---`). crag gives such a line of a note the `structural` reason
/// itself, so the agent answers only the lines that say something.
pub fn is_structural(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || crate::instruction::section::is_heading(t) {
        return true;
    }
    if t.starts_with("```") || t.starts_with("~~~") {
        return true;
    }
    let bullet = t.starts_with(['-', '*', '+']);
    bullet && !t.chars().any(char::is_alphabetic)
}

/// The lines of `section` — absolute line numbers into `text` — that
/// [`is_structural`] answers, ascending.
pub fn structural_lines(section: &crate::instruction::section::Section, text: &str) -> Vec<usize> {
    let all: Vec<&str> = text.lines().collect();
    section
        .lines
        .iter()
        .copied()
        .filter(|&l| all.get(l - 1).is_some_and(|t| is_structural(t)))
        .collect()
}

/// The structural lines of `section` that `given` has no verdict for — the
/// ones crag answers `structural` itself. A line the agent answered keeps
/// its answer, whatever it is.
pub fn unanswered_structural(
    section: &crate::instruction::section::Section,
    text: &str,
    given: &HashSet<usize>,
) -> Vec<usize> {
    structural_lines(section, text)
        .into_iter()
        .filter(|l| !given.contains(l))
        .collect()
}

/// The lines whose verdict yields no check and says no accepted reason why.
/// A section with any is refused whole, like one with a line missing.
pub fn unexplained_lines(answered: &BTreeMap<usize, LineVerdict>) -> Vec<usize> {
    answered
        .iter()
        .filter(|(_, v)| matches!(v, LineVerdict::Unexplained))
        .map(|(l, _)| *l)
        .collect()
}

/// THE-LOOP §6: "crag counts. A section of forty lines needs forty verdicts,
/// or nothing is admitted and the reply names the `missing_lines`." The lines named come from
/// [`crate::instruction::section::Section::lines`] — the lines an agent was actually
/// shown after the status block was excised — never from `start_line..
/// end_line`, which would demand a verdict on a line nobody was asked about.
pub fn missing_lines(
    section_lines: &[usize],
    answered: &BTreeMap<usize, LineVerdict>,
) -> Vec<usize> {
    section_lines
        .iter()
        .copied()
        .filter(|l| !answered.contains_key(l))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::Spec;

    fn spec(json: &str) -> Spec {
        Spec::parse(json).unwrap()
    }

    #[test]
    fn only_lines_that_state_nothing_by_their_shape_are_structural() {
        for line in [
            "", "   ", "# A", "### Deep", "```", "```rust", "~~~", "-", "---", "* * *", "+ 1.",
        ] {
            assert!(is_structural(line), "{line:?}");
        }
        for line in [
            "#hashtag",
            "- a bullet",
            "* the cap is 3",
            "plain prose",
            "| a | b |",
            "`x`",
        ] {
            assert!(!is_structural(line), "{line:?}");
        }
    }

    #[test]
    fn identity_ignores_key_order_in_the_spec() {
        let a = check_id(
            "the entry is bin/x.js",
            Kind::FileContains,
            &spec(r#"{"path":"bin/x.js","pattern":"x"}"#),
            Expect::Present,
        );
        let b = check_id(
            "the entry is bin/x.js",
            Kind::FileContains,
            &spec(r#"{"pattern":"x","path":"bin/x.js"}"#),
            Expect::Present,
        );
        assert_eq!(a, b, "construction order is not part of what a check means");
    }

    #[test]
    fn identity_changes_with_polarity() {
        let s = spec(r#"{"path":"pages/api/"}"#);
        let present = check_id("pages/api/ exists", Kind::FileContains, &s, Expect::Present);
        let absent = check_id("pages/api/ exists", Kind::FileContains, &s, Expect::Absent);
        assert_ne!(
            present, absent,
            "asserting a thing and forbidding it are different questions"
        );
    }

    #[test]
    fn a_matched_proposal_is_kept_and_carries_its_new_line() {
        let s = spec(r#"{"path":"bin/x.js"}"#);
        let id = check_id(
            "the entry is bin/x.js",
            Kind::FileContains,
            &s,
            Expect::Present,
        );
        let existing = vec![Existing {
            content_id: id,
            handle: 42i64,
        }];
        let proposed = vec![Proposed {
            claim: "the entry is bin/x.js".into(),
            kind: Kind::FileContains,
            spec: s,
            expect: Expect::Present,
            line: 90,
            reads: Vec::new(),
            label: None,
        }];
        let out = reconcile(existing, vec![], proposed);
        assert_eq!(out.kept.len(), 1);
        assert_eq!(out.kept[0].0, 42);
        assert_eq!(out.kept[0].1.line, 90);
        assert!(out.admitted.is_empty());
        assert!(out.retired.is_empty());
    }

    #[test]
    fn an_unmatched_proposal_is_admitted() {
        let out: Reconciled<i64> = reconcile(
            vec![],
            vec![],
            vec![Proposed {
                claim: "new claim".into(),
                kind: Kind::FileContains,
                spec: spec(r#"{"path":"x"}"#),
                expect: Expect::Present,
                line: 5,
                reads: Vec::new(),
                label: None,
            }],
        );
        assert_eq!(out.admitted.len(), 1);
        assert!(out.kept.is_empty());
    }

    #[test]
    fn an_existing_check_nobody_proposed_again_is_retired() {
        let out: Reconciled<i64> = reconcile(
            vec![Existing {
                content_id: "stale-id".into(),
                handle: 7,
            }],
            vec![],
            vec![],
        );
        assert_eq!(out.retired, vec![7]);
        assert!(out.kept.is_empty());
        assert!(out.admitted.is_empty());
    }

    #[test]
    fn a_line_moving_within_its_own_section_is_a_site_update_not_a_retirement() {
        // The exact case THE-LOOP §2 exists to prevent: inserting a
        // paragraph above a claim must not look like the claim disappeared.
        let s = spec(r#"{"path":"bin/x.js"}"#);
        let id = check_id(
            "the entry is bin/x.js",
            Kind::FileContains,
            &s,
            Expect::Present,
        );
        let out = reconcile(
            vec![Existing {
                content_id: id,
                handle: 1i64,
            }],
            vec![],
            vec![Proposed {
                claim: "the entry is bin/x.js".into(),
                kind: Kind::FileContains,
                spec: s,
                expect: Expect::Present,
                line: 200, // far from wherever it used to be
                reads: Vec::new(),
                label: None,
            }],
        );
        assert_eq!(out.kept.len(), 1);
        assert!(out.retired.is_empty(), "moving is not disappearing");
    }

    #[test]
    fn a_proposal_matching_a_retired_check_is_ignored_not_readmitted() {
        let s = spec(r#"{"path":"bin/x.js"}"#);
        let id = check_id(
            "the entry is bin/x.js",
            Kind::FileContains,
            &s,
            Expect::Present,
        );
        let out = reconcile(
            vec![],
            vec![Existing {
                content_id: id,
                handle: 9i64,
            }],
            vec![Proposed {
                claim: "the entry is bin/x.js".into(),
                kind: Kind::FileContains,
                spec: s,
                expect: Expect::Present,
                line: 2,
                reads: Vec::new(),
                label: None,
            }],
        );
        assert!(out.admitted.is_empty(), "retired means stop asking");
        assert!(out.kept.is_empty());
        assert_eq!(out.ignored.len(), 1);
        assert_eq!(out.ignored[0].0, 9);
    }

    #[test]
    fn duplicate_proposals_for_the_same_claim_collapse_to_one() {
        let s = spec(r#"{"path":"x"}"#);
        let out: Reconciled<i64> = reconcile(
            vec![],
            vec![],
            vec![
                Proposed {
                    claim: "x exists".into(),
                    kind: Kind::FileContains,
                    spec: s.clone(),
                    expect: Expect::Present,
                    line: 1,
                    reads: Vec::new(),
                    label: None,
                },
                Proposed {
                    claim: "x exists".into(),
                    kind: Kind::FileContains,
                    spec: s,
                    expect: Expect::Present,
                    line: 40,
                    reads: Vec::new(),
                    label: None,
                },
            ],
        );
        assert_eq!(out.admitted.len(), 1);
    }

    #[test]
    fn a_full_section_has_no_missing_lines() {
        let mut answered = BTreeMap::new();
        answered.insert(1, LineVerdict::Reason(LineReason::Structural));
        answered.insert(2, LineVerdict::Checks(1));
        answered.insert(3, LineVerdict::Ambiguous);
        assert!(missing_lines(&[1, 2, 3], &answered).is_empty());
    }

    #[test]
    fn a_partial_section_names_exactly_what_it_is_missing() {
        let mut answered = BTreeMap::new();
        answered.insert(1, LineVerdict::Reason(LineReason::Structural));
        // line 2 never answered
        answered.insert(3, LineVerdict::Reason(LineReason::Structural));
        assert_eq!(missing_lines(&[1, 2, 3], &answered), vec![2]);
    }

    #[test]
    fn a_checkless_verdict_needs_a_reason_and_uncheckable_needs_a_why() {
        let mut answered = BTreeMap::new();
        answered.insert(1, LineVerdict::of(0, false, Some("structural"), None));
        answered.insert(2, LineVerdict::of(0, false, None, None));
        answered.insert(3, LineVerdict::of(0, false, Some("uncheckable"), None));
        answered.insert(4, LineVerdict::of(0, false, Some("uncheckable"), Some(" ")));
        answered.insert(
            5,
            LineVerdict::of(0, false, Some("uncheckable"), Some("taste")),
        );
        answered.insert(6, LineVerdict::of(0, false, Some("obvious"), None));
        answered.insert(7, LineVerdict::of(0, true, None, None));
        answered.insert(8, LineVerdict::of(2, false, None, None));
        answered.insert(9, LineVerdict::of(0, false, Some("example"), None));
        answered.insert(10, LineVerdict::of(0, false, Some("conditional"), None));
        assert_eq!(unexplained_lines(&answered), vec![2, 3, 4, 6]);
    }

    #[test]
    fn a_line_the_section_excised_is_never_demanded() {
        // The status block's own lines are not in `section.lines` at all —
        // asking for a verdict on them would be asking about a line the
        // agent was never shown.
        let answered = BTreeMap::new();
        assert!(missing_lines(&[], &answered).is_empty());
    }
}
