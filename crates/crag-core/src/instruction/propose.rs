//! Reconciling what one extraction pass proposes against what already exists.
//!
//! Identity and admission, as pure functions over already-known
//! facts. Nothing here reads a file, runs a check, or decides a schema for
//! where a check lives — that is a storage decision nobody has made yet, and
//! this module does not need it: reconciliation is a diff between two lists,
//! keyed by content, regardless of what holds either list.

use crate::identity::author::{hex, sha256};
use crate::spec::{Expect, Kind, Spec};
use std::collections::{BTreeMap, HashSet};

/// identity is content — the hash of claim, kind, spec and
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
    /// The index of the statement this proposal came from, within its
    /// section, for `site`; never for identity.
    pub statement: usize,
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

/// The outcomes of Admit. Every proposed check is a question
/// already being asked (kept), a new one (admitted), or one a person has
/// said to stop asking (ignored); every existing check either survived this
/// pass or did not (retired).
pub struct Reconciled<H> {
    /// Existing checks a proposal matched by content. History and lane state
    /// are untouched by this; only `site` (the line) moves to the proposal's.
    pub kept: Vec<(H, Proposed)>,
    /// Proposals matching no existing check. Callers run these once (every new check is
    /// read once, at birth) before treating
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

/// Why a statement yields no check. Extract: a verdict with
/// neither checks nor a rewrite names one of these, so a claim the agent
/// could not check is recorded as such instead of reading like nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineReason {
    /// The statement states nothing ("Rules:", "See below.").
    Structural,
    /// An illustration ("e.g. src/foo.ts"), not a rule about the repository.
    Example,
    /// A rule that applies only when something holds ("if a .env exists").
    Conditional,
    /// A real claim no reader crag has can answer; carries the agent's why.
    Uncheckable,
    /// Something that happened ("on 10-18 the docs moved"): true once it is
    /// dated, and never read again.
    Event,
    /// A choice that stands until a later note supersedes it ("we use
    /// SQLite, not Postgres").
    Decision,
    /// How someone wants things done ("no pushing without asking"): stands
    /// until superseded, like a decision.
    Preference,
    /// A judgment of taste with no reading behind it ("this module is ugly").
    Opinion,
}

impl LineReason {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "structural" => Some(Self::Structural),
            "example" => Some(Self::Example),
            "conditional" => Some(Self::Conditional),
            "uncheckable" => Some(Self::Uncheckable),
            "event" => Some(Self::Event),
            "decision" => Some(Self::Decision),
            "preference" => Some(Self::Preference),
            "opinion" => Some(Self::Opinion),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Structural => "structural",
            Self::Example => "example",
            Self::Conditional => "conditional",
            Self::Uncheckable => "uncheckable",
            Self::Event => "event",
            Self::Decision => "decision",
            Self::Preference => "preference",
            Self::Opinion => "opinion",
        }
    }
}

/// One statement's answer, per Extract: checks (any number), a
/// reason it yields none, or ambiguous, a proposal to rewrite it.
/// `Unexplained` is a verdict that is none of these: no checks, no rewrite,
/// and no reason crag accepts (absent, unknown, or `uncheckable` with no why).
pub enum Answer {
    Checks(usize),
    Reason(LineReason),
    Ambiguous,
    Unexplained,
}

impl Answer {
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

/// The statements whose verdict yields no check and says no accepted reason
/// why. A section with any is refused whole, like one with a statement
/// missing.
pub fn unexplained(answered: &BTreeMap<usize, Answer>) -> Vec<usize> {
    answered
        .iter()
        .filter(|(_, v)| matches!(v, Answer::Unexplained))
        .map(|(i, _)| *i)
        .collect()
}

/// crag counts. A section of forty statements needs forty
/// verdicts, or nothing is admitted and the reply names the missing
/// statements by index.
pub fn missing_statements(owed: usize, answered: &BTreeMap<usize, Answer>) -> Vec<usize> {
    (0..owed).filter(|i| !answered.contains_key(i)).collect()
}

/// How much of its statement a verdict's checks read, as the agent states
/// it at birth. A check reads an observation; it never proves a sentence,
/// and the gap between the two is said here, once, by whoever wrote the
/// checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Covers {
    /// While every check holds, the statement is true: it cannot become
    /// false while they all still hold.
    Full,
    /// The statement could become false while every check still holds; the
    /// verdict names what the checks do not read.
    Partial,
    /// The statement asserts nothing beyond the thing existing (or, for a
    /// prohibition, not existing).
    Existence,
}

impl Covers {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "full" => Some(Self::Full),
            "partial" => Some(Self::Partial),
            "existence" => Some(Self::Existence),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::Existence => "existence",
        }
    }
}

/// Whether a check of `kind` reads only that its target exists: a path, a
/// port, or a git history with no pattern to search.
pub fn is_existence_probe(kind: Kind, spec: &Spec) -> bool {
    match kind {
        Kind::Path | Kind::Port => true,
        Kind::GitHistory => spec.non_empty("matches").is_none(),
        _ => false,
    }
}

/// Why a verdict's statement of adequacy is refused, or `None` when it
/// stands. `checks` are the verdict's checks; a verdict with none states no
/// adequacy and is never refused here.
///
/// `covers` is required with any check, and `partial` requires the gap. A
/// verdict claiming `full` with only existence probes is refused: a file
/// existing proves nothing about its contents. A verdict claiming
/// `existence` with a check that reads more is refused too: it misdescribes
/// its own checks.
pub fn inadequate(
    covers: Option<&str>,
    gap: Option<&str>,
    checks: &[(Kind, Spec)],
) -> Option<String> {
    if checks.is_empty() {
        return None;
    }
    let Some(raw) = covers else {
        return Some(
            "covers is required with checks: \"full\", \"partial\" with the gap, or \
             \"existence\""
                .into(),
        );
    };
    let Some(covers) = Covers::parse(raw) else {
        return Some(format!(
            "covers {raw:?} is not one of \"full\", \"partial\", \"existence\""
        ));
    };
    let kinds = |pick: &dyn Fn(&(Kind, Spec)) -> bool| {
        let mut names: Vec<&str> = Vec::new();
        for c in checks.iter().filter(|c| pick(c)) {
            if !names.contains(&c.0.as_str()) {
                names.push(c.0.as_str());
            }
        }
        names.join(", ")
    };
    match covers {
        Covers::Partial if gap.is_none_or(|g| g.trim().is_empty()) => Some(
            "covers \"partial\" needs the gap: one sentence naming what the checks do not read"
                .into(),
        ),
        Covers::Full if checks.iter().all(|(k, s)| is_existence_probe(*k, s)) => Some(format!(
            "{} only proves the thing exists. If the statement says nothing more, answer \
             covers: \"existence\". Otherwise add a check that reads what it says \
             (file_contains, config_key, http, judged with a command), or covers: \
             \"partial\" with the gap.",
            kinds(&|_| true)
        )),
        Covers::Existence if !checks.iter().all(|(k, s)| is_existence_probe(*k, s)) => {
            Some(format!(
                "covers \"existence\" says the checks read only that a thing exists, but {} \
                 reads more: answer \"full\" or \"partial\"",
                kinds(&|(k, s)| !is_existence_probe(*k, s))
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::Spec;

    fn spec(json: &str) -> Spec {
        Spec::parse(json).unwrap()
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
    fn a_matched_proposal_is_kept_and_carries_its_new_statement() {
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
            statement: 90,
            reads: Vec::new(),
            label: None,
        }];
        let out = reconcile(existing, vec![], proposed);
        assert_eq!(out.kept.len(), 1);
        assert_eq!(out.kept[0].0, 42);
        assert_eq!(out.kept[0].1.statement, 90);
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
                statement: 5,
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
        // The exact case content identity exists to prevent: inserting a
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
                statement: 200, // far from wherever it used to be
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
                statement: 2,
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
                    statement: 1,
                    reads: Vec::new(),
                    label: None,
                },
                Proposed {
                    claim: "x exists".into(),
                    kind: Kind::FileContains,
                    spec: s,
                    expect: Expect::Present,
                    statement: 40,
                    reads: Vec::new(),
                    label: None,
                },
            ],
        );
        assert_eq!(out.admitted.len(), 1);
    }

    #[test]
    fn a_full_section_has_no_missing_statements() {
        let mut answered = BTreeMap::new();
        answered.insert(0, Answer::Reason(LineReason::Structural));
        answered.insert(1, Answer::Checks(1));
        answered.insert(2, Answer::Ambiguous);
        assert!(missing_statements(3, &answered).is_empty());
    }

    #[test]
    fn a_partial_section_names_exactly_what_it_is_missing() {
        let mut answered = BTreeMap::new();
        answered.insert(0, Answer::Reason(LineReason::Structural));
        answered.insert(2, Answer::Reason(LineReason::Structural));
        assert_eq!(missing_statements(3, &answered), vec![1]);
    }

    #[test]
    fn a_checkless_verdict_needs_a_reason_and_uncheckable_needs_a_why() {
        let mut answered = BTreeMap::new();
        answered.insert(1, Answer::of(0, false, Some("structural"), None));
        answered.insert(2, Answer::of(0, false, None, None));
        answered.insert(3, Answer::of(0, false, Some("uncheckable"), None));
        answered.insert(4, Answer::of(0, false, Some("uncheckable"), Some(" ")));
        answered.insert(5, Answer::of(0, false, Some("uncheckable"), Some("taste")));
        answered.insert(6, Answer::of(0, false, Some("obvious"), None));
        answered.insert(7, Answer::of(0, true, None, None));
        answered.insert(8, Answer::of(2, false, None, None));
        answered.insert(9, Answer::of(0, false, Some("example"), None));
        answered.insert(10, Answer::of(0, false, Some("conditional"), None));
        assert_eq!(unexplained(&answered), vec![2, 3, 4, 6]);
    }

    fn probe(kind: Kind, json: &str) -> (Kind, Spec) {
        (kind, spec(json))
    }

    #[test]
    fn checks_with_no_covers_are_refused() {
        let checks = [probe(Kind::FileContains, r#"{"path":"a","pattern":"x"}"#)];
        let why = inadequate(None, None, &checks).unwrap();
        assert!(why.contains("covers"), "{why}");
        assert!(inadequate(Some("most"), None, &checks).is_some());
        assert_eq!(
            inadequate(None, None, &[]),
            None,
            "no checks, nothing to cover"
        );
    }

    #[test]
    fn partial_needs_the_gap_named() {
        let checks = [probe(Kind::FileContains, r#"{"path":"a","pattern":"x"}"#)];
        assert!(inadequate(Some("partial"), None, &checks)
            .unwrap()
            .contains("gap"));
        assert!(inadequate(Some("partial"), Some("  "), &checks).is_some());
        assert_eq!(
            inadequate(Some("partial"), Some("that the app loads it"), &checks),
            None
        );
    }

    #[test]
    fn existence_probes_alone_never_cover_a_statement_fully() {
        let path = [probe(Kind::Path, r#"{"path":"settings.toml"}"#)];
        assert_eq!(
            inadequate(Some("full"), None, &path).unwrap(),
            "path only proves the thing exists. If the statement says nothing more, \
             answer covers: \"existence\". Otherwise add a check that reads what it says \
             (file_contains, config_key, http, judged with a command), or covers: \
             \"partial\" with the gap."
        );
        let probes = [
            probe(Kind::Port, r#"{"host":"127.0.0.1","port":1}"#),
            probe(Kind::GitHistory, r#"{"rev":"HEAD"}"#),
        ];
        assert!(inadequate(Some("full"), None, &probes)
            .unwrap()
            .starts_with("port, git_history only proves"));
        assert_eq!(inadequate(Some("existence"), None, &path), None);
        assert_eq!(
            inadequate(Some("partial"), Some("what it holds"), &path),
            None
        );
        // One check that reads contents is enough to claim full coverage.
        let mixed = [
            path[0].clone(),
            probe(Kind::ConfigKey, r#"{"path":"settings.toml","key":"a.b"}"#),
        ];
        assert_eq!(inadequate(Some("full"), None, &mixed), None);
        // A history search with a pattern reads more than existence.
        let searched = [probe(
            Kind::GitHistory,
            r#"{"rev":"HEAD","matches":"feat"}"#,
        )];
        assert_eq!(inadequate(Some("full"), None, &searched), None);
    }

    #[test]
    fn existence_with_a_check_that_reads_more_is_refused() {
        let checks = [
            probe(Kind::Path, r#"{"path":"a"}"#),
            probe(Kind::FileContains, r#"{"path":"a","pattern":"x"}"#),
        ];
        let why = inadequate(Some("existence"), None, &checks).unwrap();
        assert!(why.contains("file_contains"), "{why}");
    }
}
