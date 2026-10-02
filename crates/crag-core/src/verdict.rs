//! Whether a claim holds — THE-LOOP §3's table.
//!
//! [`crate::reply`] says what a read produced and whether the world looks the
//! same as last time; this module says whether the claim is true of that
//! reading. A pure function of the latest reading, the check's kind and its
//! declared polarity, the same for every check.

use crate::reply::{canonical, Outcome, PreviousResult, State};

/// Whether the claim holds — THE-LOOP §3's first question, as opposed to
/// [`State`], which answers only whether the world looks the same as the last
/// time it was read. The two are independent: a file whose matching line was
/// reworded is `changed` as a state and still `holds` as a verdict.
///
/// These six are the only words a person is shown about a check, and
/// [`word`] is the one place that picks which of them a check is shown as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Holds,
    /// The claim no longer describes the world: its target is missing, or
    /// is there without what the claim says — the file without the pattern,
    /// the key with another value, the port closed. Which of the two is
    /// [`stale_detail`] of the reading's outcome.
    Stale,
    /// A prohibition whose forbidden thing is there, a session rule broken,
    /// or an answer that says the claim does not hold.
    Violated,
    /// A check crag reads with no reading on this device yet — and, as the
    /// word shown ([`word`]), one crag has never seen hold.
    Unproven,
    /// A `judged` check the agent has not answered on this device.
    Unanswered,
    /// The latest reading was `unreachable`: this device cannot look.
    NotHere,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Holds => "holds",
            Verdict::Stale => "stale",
            Verdict::Violated => "violated",
            Verdict::Unproven => "unproven",
            Verdict::Unanswered => "unanswered",
            Verdict::NotHere => "not_here",
        }
    }

    /// The verdict [`Verdict::as_str`] spells `s`; `None` for any other word.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "holds" => Verdict::Holds,
            "stale" => Verdict::Stale,
            "violated" => Verdict::Violated,
            "unproven" => Verdict::Unproven,
            "unanswered" => Verdict::Unanswered,
            "not_here" => Verdict::NotHere,
            _ => return None,
        })
    }
}

/// The one word crag shows for a check, wherever it shows it — the prompt
/// hook, the session start, `recall`, `recall(check_id)`, the status block,
/// `crag check` — and the word [`dated`] weighs. `verdict` is the latest
/// reading's ([`verdict`]); `judged` whether the agent answers the check
/// rather than crag reading it; `trusted` the check's stored trust.
///
/// * A `judged` check is shown by the agent's answer: `holds`, `violated`
///   when the answer says it does not hold, `stale` when an answer that
///   stated nothing changed, `unanswered` with no answer. Trust says nothing
///   about it: crag never reads one.
/// * Any other check crag has never seen hold is `unproven`, whatever its
///   latest reading says: a stale or violated verdict from a reading crag
///   has not established is not one crag is entitled to assert.
/// * A trusted check is shown by its verdict.
pub fn word(judged: bool, trusted: bool, verdict: Verdict) -> Verdict {
    if judged {
        return match verdict {
            Verdict::Unproven | Verdict::Unanswered => Verdict::Unanswered,
            v => v,
        };
    }
    match verdict {
        _ if !trusted => Verdict::Unproven,
        Verdict::Unanswered => Verdict::Unproven,
        v => v,
    }
}

/// How many of a dated note's counted checks no longer hold, of how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dated {
    pub failing: usize,
    pub counted: usize,
}

/// Whether a note is dated, from the [`word`] of each of its live checks:
/// at least half of the counted ones are not `holds`. Every word counts but
/// `unanswered` (nobody has said anything yet) and `not_here` (this device
/// cannot look); `stale`, `violated` and `unproven` are failing. `None` when
/// the note is not dated. Recall ranks a dated note lower and the prompt
/// hook says so above it; both decide it here, from the same words.
pub fn dated(words: impl IntoIterator<Item = Verdict>) -> Option<Dated> {
    let (mut failing, mut counted) = (0, 0);
    for w in words {
        match w {
            Verdict::Unanswered | Verdict::NotHere => {}
            Verdict::Holds => counted += 1,
            Verdict::Stale | Verdict::Violated | Verdict::Unproven => {
                counted += 1;
                failing += 1;
            }
        }
    }
    (failing > 0 && 2 * failing >= counted).then_some(Dated { failing, counted })
}

/// What a `judged` check's line says beside its claim: the agent's answer
/// as its verdict reads it, and when it was given —
/// `does not hold, answered by the agent 2026-10-01`. The status block and
/// the prompt hook both say it this way.
pub fn agent_answer(verdict: Verdict, date: Option<&str>) -> String {
    let said = match verdict {
        Verdict::Holds => "holds",
        Verdict::Violated => "does not hold",
        _ => "its answer changed",
    };
    match date {
        Some(date) => format!(
            "{said}, answered by the agent {}",
            &date[..date.len().min(10)]
        ),
        None => format!("{said}, answered by the agent"),
    }
}

/// What a `stale` verdict's reading found, for a renderer that names it:
/// `gone` when the target was `missing`, `changed` when it was found without
/// what the claim says.
pub fn stale_detail(outcome: Outcome) -> &'static str {
    if outcome == Outcome::Missing {
        "gone"
    } else {
        "changed"
    }
}

/// Whether a reply that came back is the thing the claim names — the
/// "matches" column of THE-LOOP §3.
///
/// A spec's `equals` is an explicit answer and wins for every kind. Without
/// one, each kind's reply already says it:
///
/// * `path`, `config_key` — the reply exists only when the address does, so
///   found IS matched.
/// * `file_contains`, `git_history` — the reply is the matching lines; empty
///   means the file or history was read and nothing in it matched.
/// * `port` — `open`.
/// * `http` — every declared expectation in the reply is met.
/// * `session` — the reply's first line is `holds`.
/// * `judged` — the reply is an answer, not a reading, so
///   it matches unless it differs from the one before (`drift`). This is the
///   fallback for an answer that carries no `holds`; [`verdict`] reads
///   `holds` first when the agent stated one.
pub fn matches(
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
    reply: &str,
    drift: Option<State>,
) -> bool {
    use crate::spec::Kind;
    if let Some(want) = spec.str("equals") {
        return canonical(Some(reply)).trim() == want.trim();
    }
    match kind {
        Kind::Path | Kind::ConfigKey => true,
        Kind::FileContains | Kind::GitHistory => !reply.trim().is_empty(),
        Kind::Port => reply.trim() == "open",
        Kind::Http => {
            let status_ok = match spec.0.get("expect_status").and_then(|v| v.as_u64()) {
                Some(want) => reply.lines().any(|l| l.trim() == format!("status {want}")),
                None => true,
            };
            let body_ok = spec.str("body_matches").is_none()
                || reply
                    .lines()
                    .any(|l| l.starts_with("body_matches") && l.trim_end().ends_with(": yes"));
            status_ok && body_ok
        }
        Kind::Session => crate::read::tool_log::holds(reply),
        Kind::Judged => drift != Some(State::Changed),
    }
}

/// THE-LOOP §3's table, a pure function of the latest reading and the
/// claim's polarity:
///
/// | reading           | `present`  | `absent`   |
/// |---|---|---|
/// | found, matches    | `holds`    | `violated` |
/// | found, no match   | `stale`    | `holds`    |
/// | missing           | `stale`    | `holds`    |
/// | unreachable       | `not_here` | `not_here` |
///
/// `None` — nothing read on this device yet — is `unproven` for a check crag
/// reads and `unanswered` for a `judged` one: no reading, no verdict.
///
/// A `session` rule that did not hold is `violated`, never `stale`: its reply
/// is about what an agent did, not about a target that may have been
/// reworded, so a miss is a broken rule and never a stale line.
///
/// A `judged` answer that carries `holds` is decided by
/// it, never by drift: under `present` true is `holds` and false `violated`;
/// under `absent` the two swap. Without `holds` the drift rule in
/// [`matches`] decides, as it did before `holds` existed.
pub fn verdict(
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
    latest: Option<&PreviousResult>,
    drift: Option<State>,
) -> Verdict {
    use crate::spec::Expect;
    let Some(latest) = latest else {
        return if kind == crate::spec::Kind::Judged {
            Verdict::Unanswered
        } else {
            Verdict::Unproven
        };
    };
    let present = spec.expect() == Expect::Present;
    match latest.outcome {
        Outcome::Unreachable => Verdict::NotHere,
        Outcome::Missing if present => Verdict::Stale,
        Outcome::Missing => Verdict::Holds,
        Outcome::Found => {
            use crate::spec::Kind;
            if let (Kind::Judged, Some(h)) = (kind, latest.holds) {
                return if h == present {
                    Verdict::Holds
                } else {
                    Verdict::Violated
                };
            }
            let hit = matches(kind, spec, latest.reply.as_deref().unwrap_or(""), drift);
            match (hit, present) {
                (true, true) => Verdict::Holds,
                (true, false) => Verdict::Violated,
                (false, true) if kind == crate::spec::Kind::Session => Verdict::Violated,
                (false, true) => Verdict::Stale,
                (false, false) => Verdict::Holds,
            }
        }
    }
}

/// The text of the statement a check verifies. On this branch a check IS its
/// statement, so this is the claim it asks (`checks.asks`); every renderer
/// reads a statement's words through here, so when statements are sited of
/// their own this is the one place that changes.
pub fn statement_text(check: &crate::store::Check) -> &str {
    &check.asks
}

/// How much of its statement a check covers, when its verdict said
/// (`checks.covers`, read by [`crate::store::ask::covers_of`]); a holding
/// check is shown as partly verified only when this says so.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Covers {
    /// The check answers the whole statement.
    pub whole: bool,
    /// What the statement says that the check does not read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<String>,
}

/// What a statement is called to an agent: the [`word`] of the check that
/// verifies it, in the words a person reads. Eleven words became six here
/// because an agent needs to know only whether to rely on it, correct it, or
/// ask for more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    Verified,
    /// Holds, and the check covers only part of the statement.
    PartlyVerified,
    /// Stale or violated: the statement no longer describes the world.
    OutOfDate,
    Unproven,
    Unanswered,
    NotHere,
}

impl Label {
    pub fn as_str(self) -> &'static str {
        match self {
            Label::Verified => "verified",
            Label::PartlyVerified => "partly verified",
            Label::OutOfDate => "out of date",
            Label::Unproven => "unproven",
            Label::Unanswered => "unanswered",
            Label::NotHere => "not here",
        }
    }

    /// Whether an unattended delivery may state it as true now.
    pub fn holds(self) -> bool {
        matches!(self, Label::Verified | Label::PartlyVerified)
    }
}

/// The label of a check shown as `word`, with what its check covers.
/// `PartlyVerified` only when `covers` says the check reads less than the
/// statement says (`covers: "partial"`); a holding check whose coverage was
/// never stated is `Verified`.
pub fn label(word: Verdict, covers: Option<&Covers>) -> Label {
    match word {
        Verdict::Holds if covers.is_some_and(|c| !c.whole) => Label::PartlyVerified,
        Verdict::Holds => Label::Verified,
        Verdict::Stale | Verdict::Violated => Label::OutOfDate,
        Verdict::Unproven => Label::Unproven,
        Verdict::Unanswered => Label::Unanswered,
        Verdict::NotHere => Label::NotHere,
    }
}

/// What a whole note stands as, from its statements' labels and whether it
/// is historical (names a tool that no longer exists, or a newer handoff
/// replaced it, or most of its claims no longer hold):
///
/// * `historical`: whatever its checks say
/// * `out of date`: at least one statement is
/// * `verified`: at least one holds, every statement does
/// * `partly verified`: some hold, others are unproven, unanswered or not
///   readable here, or a holding check covers part of its statement
/// * `unverified`: none holds (including a note with no checks at all)
pub fn note_standing(labels: &[Label], historical: bool) -> &'static str {
    if historical {
        return "historical";
    }
    if labels.contains(&Label::OutOfDate) {
        return "out of date";
    }
    let holding = labels.iter().filter(|l| l.holds()).count();
    if holding == 0 {
        "unverified"
    } else if holding == labels.len() && !labels.contains(&Label::PartlyVerified) {
        "verified"
    } else {
        "partly verified"
    }
}

/// `n` and a noun, the noun plural unless `n` is one: `1 file`, `4 files`,
/// `2 repositories`. The one way crag counts anything in a sentence.
pub fn plural(n: usize, singular: &str) -> String {
    if n == 1 {
        return format!("1 {singular}");
    }
    let consonant_y = singular.ends_with('y')
        && !singular.ends_with("ay")
        && !singular.ends_with("ey")
        && !singular.ends_with("oy");
    let word = if consonant_y {
        format!("{}ies", &singular[..singular.len() - 1])
    } else if ["s", "x", "ch", "sh"].iter().any(|e| singular.ends_with(e)) {
        format!("{singular}es")
    } else {
        format!("{singular}s")
    };
    format!("{n} {word}")
}

/// One reading, as [`observed`] describes it. Every field is what the
/// ledger kept beside the reading; `outcome` is `None` when nothing has
/// been read or answered.
#[derive(Debug, Clone, Default)]
pub struct Reading<'a> {
    pub outcome: Option<Outcome>,
    pub reply: Option<&'a str>,
    /// The reader's reason, for a reading that found nothing or could not
    /// look.
    pub reason: Option<&'a str>,
    /// The line of the first match, for a `file_contains` reading.
    pub line: Option<usize>,
    /// When the reading was taken or the answer given, as stored.
    pub at: Option<&'a str>,
    pub whereabouts: Option<&'a crate::read::whereabouts::Whereabouts>,
    /// The commit the claim stopped holding across, when attributed:
    /// `(commit, subject)`.
    pub cause: Option<(&'a str, &'a str)>,
}

/// `"text"`, with any quote inside it escaped, on one line.
pub fn quote(text: &str) -> String {
    format!("\"{}\"", one_line(text).replace('"', "\\\""))
}

/// `text` on one line: every run of whitespace one space.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// At most `n` characters of `text`, on one line, with `...` when cut.
pub fn clip(text: &str, n: usize) -> String {
    let flat = one_line(text);
    if flat.chars().count() <= n {
        return flat;
    }
    let cut: String = flat.chars().take(n.saturating_sub(3)).collect();
    format!("{}...", cut.trim_end())
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// `Commit a41f2c9 (2026-06-18, "subject")`.
fn commit_phrase(c: &crate::read::whereabouts::CommitRef) -> String {
    if c.date.is_empty() {
        format!("Commit {} ({})", c.commit, quote(&c.subject))
    } else {
        format!("Commit {} ({}, {})", c.commit, c.date, quote(&c.subject))
    }
}

/// ` The pattern is now in a.rs:4 and b.rs:9.`, or nothing.
fn pattern_now(w: Option<&crate::read::whereabouts::Whereabouts>) -> String {
    match w {
        Some(w) if !w.now_in.is_empty() => {
            let places: Vec<String> = w
                .now_in
                .iter()
                .map(|p| match p.line {
                    Some(l) => format!("{}:{l}", p.path),
                    None => p.path.clone(),
                })
                .collect();
            format!(" The pattern is now in {}.", and_list(&places))
        }
        _ => String::new(),
    }
}

/// What was seen, in one plain English sentence (two at most), for a person
/// and an agent alike: `src/index.ts does not exist. Commit a41f2c9
/// (2026-06-18, "move the entry point to main.ts") renamed it to
/// src/main.ts.` The same words wherever a check's reading is shown: the
/// prompt hook, the session start, the post-tool line and `recall`.
pub fn observed(kind: crate::spec::Kind, spec: &crate::spec::Spec, r: &Reading) -> String {
    use crate::spec::{Expect, Kind};
    let present = spec.expect() == Expect::Present;
    let field = |k: &str| spec.non_empty(k).unwrap_or_default().to_string();
    let forbids = if present {
        ""
    } else {
        ", which the rule forbids"
    };
    let Some(outcome) = r.outcome else {
        return match kind {
            Kind::Judged => "Never answered.".to_string(),
            Kind::Session => "No session has been read against it yet.".to_string(),
            _ => "Not read yet.".to_string(),
        };
    };
    if kind == Kind::Judged {
        let date = r.at.map(crate::clock::date).unwrap_or("an unknown date");
        return format!(
            "The agent answered on {date}: {}.",
            quote(&clip(r.reply.unwrap_or_default(), 120))
        );
    }
    if outcome == Outcome::Unreachable {
        let reason = one_line(r.reason.unwrap_or("no reason given"));
        return match kind {
            Kind::Http => format!("GET {} did not answer ({reason}).", field("url")),
            Kind::Session => "No previous session to read.".to_string(),
            _ => format!(
                "Could not read {} from this machine ({reason}).",
                crate::spec::reads_phrase(kind, spec)
            ),
        };
    }
    let reply = r.reply.unwrap_or_default().trim();
    let w = r.whereabouts;
    let cause_said = |verb: &str| {
        r.cause
            .map(|(c, s)| format!(" Commit {c} ({}) {verb} it.", quote(s)))
            .unwrap_or_default()
    };
    match kind {
        Kind::Path => {
            let path = field("path");
            if outcome == Outcome::Found {
                return format!("{path} exists{forbids}.");
            }
            if r.reason
                .is_some_and(|why| why.contains("names a directory"))
            {
                return format!("{path} is a file, not a directory.");
            }
            let mut out = format!("{path} does not exist.");
            if let Some(to) = w.and_then(|w| w.renamed_to.as_ref()) {
                out.push_str(&format!(
                    " {} renamed it to {}.",
                    commit_phrase(&to.commit),
                    to.path
                ));
            } else if let Some(c) = w.and_then(|w| w.deleted_in.as_ref()) {
                out.push_str(&format!(" {} deleted it.", commit_phrase(c)));
            } else if present {
                out.push_str(&cause_said("removed"));
            }
            out
        }
        Kind::FileContains => {
            let path = field("path");
            let pattern = quote(&field("pattern"));
            let glob = spec.glob();
            let files =
                glob.map(|g| format!("file in {} matching {g}", path.trim_end_matches('/')));
            if outcome == Outcome::Missing {
                return format!("{path} does not exist.{}", pattern_now(w));
            }
            if !reply.is_empty() {
                let subject = match &files {
                    Some(f) => format!("A {f}"),
                    None => path.clone(),
                };
                let at = r.line.map(|l| format!(" at line {l}")).unwrap_or_default();
                return if present {
                    format!("{subject} contains {pattern}.")
                } else {
                    format!("{subject} contains {pattern}{at}, which the rule forbids.")
                };
            }
            let lead = match (&files, present) {
                (Some(f), _) => format!("No {f} contains {pattern}"),
                (None, true) => format!("{path} no longer contains {pattern}"),
                (None, false) => format!("{path} does not contain {pattern}"),
            };
            if !present {
                return format!("{lead}.");
            }
            match w {
                Some(w) if w.nowhere => format!("{lead}, and nothing in the repository does."),
                Some(w) if !w.now_in.is_empty() => format!("{lead}.{}", pattern_now(Some(w))),
                _ => format!("{lead}.{}", cause_said("changed")),
            }
        }
        Kind::ConfigKey => {
            let (path, key) = (field("path"), field("key"));
            if outcome == Outcome::Found {
                let value = clip(reply, 80);
                return match spec.non_empty("equals") {
                    Some(want) if want.trim() != reply && present => {
                        format!("{path} sets {key} = {value}, not {want}.")
                    }
                    _ => format!("{path} sets {key} = {value}{forbids}."),
                };
            }
            if !r.reason.is_some_and(|why| why.contains("key not present")) {
                return format!("{path} does not exist.");
            }
            let mut out = format!("{path} has no {key}.");
            if let Some(w) = w.filter(|w| !w.now_in.is_empty()) {
                let files: Vec<String> = w.now_in.iter().map(|p| p.path.clone()).collect();
                let verb = if files.len() == 1 { "sets" } else { "set" };
                out.push_str(&format!(" {} {verb} it.", and_list(&files)));
            }
            out
        }
        Kind::GitHistory => {
            let found = outcome == Outcome::Found && !reply.is_empty();
            match (spec.non_empty("rev"), spec.non_empty("path")) {
                (Some(rev), _) if found => format!("Commit {rev} is in this repository's history."),
                (Some(rev), _) => format!("Commit {rev} is not in this checkout's history."),
                (None, Some(path)) if found => format!("{path} has history in this repository."),
                (None, Some(path)) => format!("{path} has no history in this checkout."),
                (None, None) => "The history has nothing to say.".to_string(),
            }
        }
        Kind::Port => {
            let port = spec
                .0
                .get("port")
                .map(|p| p.to_string())
                .unwrap_or_default();
            let place = match spec.host(Kind::Port) {
                Some(h) if !crate::spec::is_loopback_host(&h) => format!("{h}:{port}"),
                _ => port,
            };
            if reply == "open" {
                format!("Something listens on {place}{forbids}.")
            } else {
                format!("Nothing listens on {place}.")
            }
        }
        Kind::Http => {
            let url = field("url");
            let status = reply
                .lines()
                .find_map(|l| l.trim().strip_prefix("status "))
                .map(str::to_string);
            let body = spec.non_empty("body_matches").map(|b| {
                let met = reply
                    .lines()
                    .any(|l| l.starts_with("body_matches") && l.trim_end().ends_with(": yes"));
                let with = if met { "with" } else { "without" };
                format!(", {with} {} in the body", quote(b))
            });
            match status {
                Some(code) => format!("GET {url} answered {code}{}.", body.unwrap_or_default()),
                None => format!("GET {url} answered."),
            }
        }
        Kind::Session => {
            let why = crate::read::tool_log::reason(reply);
            let why = why.trim().trim_end_matches('.');
            if why.is_empty() {
                "The previous session was read.".to_string()
            } else {
                format!("The previous session {why}.")
            }
        }
        Kind::Judged => String::new(),
    }
}

/// What crag has seen of a check it never saw hold, in words:
/// [`Never::which`] for a housekeeping line, [`Never::short`] for a
/// post-tool one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Never {
    /// Nothing read yet.
    Read,
    Existed,
    Contained,
    HadKey,
    Answered,
    InHistory,
    Held,
    /// The latest reading could not look, for this reason.
    Readable(String),
}

impl Never {
    /// What an unproven check's latest reading says, from its kind and
    /// reading.
    pub fn of(kind: crate::spec::Kind, r: &Reading) -> Never {
        use crate::spec::Kind;
        let Some(outcome) = r.outcome else {
            return Never::Read;
        };
        if outcome == Outcome::Unreachable {
            return Never::Readable(one_line(r.reason.unwrap_or("no reason given")));
        }
        let missing = outcome == Outcome::Missing;
        match kind {
            Kind::Path => Never::Existed,
            Kind::FileContains if missing => Never::Existed,
            Kind::FileContains => Never::Contained,
            Kind::ConfigKey if r.reason.is_some_and(|w| w.contains("key not present")) => {
                Never::HadKey
            }
            Kind::ConfigKey if missing => Never::Existed,
            Kind::Port | Kind::Http => Never::Answered,
            Kind::GitHistory => Never::InHistory,
            _ => Never::Held,
        }
    }

    /// `which has never existed`.
    pub fn which(&self) -> String {
        match self {
            Never::Read => "which crag has not read yet".into(),
            Never::Existed => "which has never existed".into(),
            Never::Contained => "which has never contained it".into(),
            Never::HadKey => "which has never had that key".into(),
            Never::Answered => "which has never answered".into(),
            Never::InHistory => "which this checkout's history has never held".into(),
            Never::Held => "which has never held".into(),
            Never::Readable(why) => format!("which this machine cannot read ({why})"),
        }
    }

    /// `never found`.
    pub fn short(&self) -> String {
        match self {
            Never::Read => "never read".into(),
            Never::Existed | Never::HadKey | Never::InHistory => "never found".into(),
            Never::Contained => "never matched".into(),
            Never::Answered => "never answered".into(),
            Never::Held => "never held".into(),
            Never::Readable(_) => "unreadable here".into(),
        }
    }
}

#[cfg(test)]
mod observed_tests {
    use super::*;
    use crate::read::whereabouts::{CommitRef, Place, Renamed, Whereabouts};
    use crate::spec::{Kind, Spec};

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }
    fn found(reply: &str) -> Reading<'_> {
        Reading {
            outcome: Some(Outcome::Found),
            reply: Some(reply),
            ..Reading::default()
        }
    }
    fn missing(reason: &str) -> Reading<'_> {
        Reading {
            outcome: Some(Outcome::Missing),
            reason: Some(reason),
            ..Reading::default()
        }
    }
    fn commit(c: &str, date: &str, subject: &str) -> CommitRef {
        CommitRef {
            commit: c.into(),
            date: date.into(),
            subject: subject.into(),
        }
    }

    #[test]
    fn a_path_says_it_exists_or_where_it_went() {
        let s = spec(serde_json::json!({"path": "src/index.ts"}));
        let main = spec(serde_json::json!({"path": "src/main.ts"}));
        assert_eq!(
            observed(Kind::Path, &main, &found("file")),
            "src/main.ts exists."
        );
        let renamed = Whereabouts {
            renamed_to: Some(Renamed {
                path: "src/main.ts".into(),
                commit: commit("a41f2c9", "2026-06-18", "move the entry point to main.ts"),
            }),
            ..Whereabouts::default()
        };
        let r = Reading {
            whereabouts: Some(&renamed),
            ..missing("no such file or directory")
        };
        assert_eq!(
            observed(Kind::Path, &s, &r),
            "src/index.ts does not exist. Commit a41f2c9 (2026-06-18, \"move the entry \
             point to main.ts\") renamed it to src/main.ts."
        );
        let deleted = Whereabouts {
            deleted_in: Some(commit("a41f2c9", "2026-06-18", "drop the old entry")),
            ..Whereabouts::default()
        };
        let r = Reading {
            whereabouts: Some(&deleted),
            ..missing("no such file or directory")
        };
        assert_eq!(
            observed(Kind::Path, &s, &r),
            "src/index.ts does not exist. Commit a41f2c9 (2026-06-18, \"drop the old \
             entry\") deleted it."
        );
        assert_eq!(
            observed(Kind::Path, &s, &missing("no such file or directory")),
            "src/index.ts does not exist."
        );
        let forbidden = spec(serde_json::json!({"path": "pages/api/", "expect": "absent"}));
        assert_eq!(
            observed(Kind::Path, &forbidden, &found("directory")),
            "pages/api/ exists, which the rule forbids."
        );
    }

    #[test]
    fn a_pattern_says_where_it_is_or_that_nothing_holds_it() {
        let s =
            spec(serde_json::json!({"path": "crates/crag/src/hook.rs", "pattern": "hook failed"}));
        assert_eq!(
            observed(Kind::FileContains, &s, &found("// hook failed")),
            "crates/crag/src/hook.rs contains \"hook failed\"."
        );
        let moved = Whereabouts {
            now_in: vec![Place {
                path: "crates/crag/src/main.rs".into(),
                line: Some(41),
            }],
            ..Whereabouts::default()
        };
        let r = Reading {
            whereabouts: Some(&moved),
            ..found("")
        };
        assert_eq!(
            observed(Kind::FileContains, &s, &r),
            "crates/crag/src/hook.rs no longer contains \"hook failed\". The pattern is now \
             in crates/crag/src/main.rs:41."
        );
        let nowhere = Whereabouts {
            nowhere: true,
            ..Whereabouts::default()
        };
        let r = Reading {
            whereabouts: Some(&nowhere),
            ..found("")
        };
        assert_eq!(
            observed(Kind::FileContains, &s, &r),
            "crates/crag/src/hook.rs no longer contains \"hook failed\", and nothing in the \
             repository does."
        );
        let quoted = spec(
            serde_json::json!({"path": "crates/crag/Cargo.toml", "pattern": "panic = \"unwind\""}),
        );
        assert_eq!(
            observed(Kind::FileContains, &quoted, &found("panic = \"unwind\"")),
            "crates/crag/Cargo.toml contains \"panic = \\\"unwind\\\"\"."
        );
        let forbidden = spec(
            serde_json::json!({"path": "crates/x.rs", "pattern": "unwrap()", "expect": "absent"}),
        );
        let r = Reading {
            line: Some(12),
            ..found("x.unwrap()")
        };
        assert_eq!(
            observed(Kind::FileContains, &forbidden, &r),
            "crates/x.rs contains \"unwrap()\" at line 12, which the rule forbids."
        );
        let glob =
            spec(serde_json::json!({"path": "crates", "pattern": "panic", "glob": "**/*.rs"}));
        assert_eq!(
            observed(Kind::FileContains, &glob, &found("")),
            "No file in crates matching **/*.rs contains \"panic\"."
        );
    }

    #[test]
    fn a_key_says_its_value_or_who_sets_it_now() {
        let s = spec(serde_json::json!({"path": "settings.toml", "key": "server.port"}));
        assert_eq!(
            observed(Kind::ConfigKey, &s, &found("8786")),
            "settings.toml sets server.port = 8786."
        );
        assert_eq!(
            observed(Kind::ConfigKey, &s, &missing("key not present")),
            "settings.toml has no server.port."
        );
        let elsewhere = Whereabouts {
            now_in: vec![Place {
                path: "config.yaml".into(),
                line: None,
            }],
            ..Whereabouts::default()
        };
        let r = Reading {
            whereabouts: Some(&elsewhere),
            ..missing("key not present")
        };
        assert_eq!(
            observed(Kind::ConfigKey, &s, &r),
            "settings.toml has no server.port. config.yaml sets it."
        );
    }

    #[test]
    fn history_ports_urls_sessions_and_answers_each_say_one_sentence() {
        let rev = spec(serde_json::json!({"rev": "a41f2c9"}));
        assert_eq!(
            observed(Kind::GitHistory, &rev, &found("a41f2c9 move")),
            "Commit a41f2c9 is in this repository's history."
        );
        assert_eq!(
            observed(Kind::GitHistory, &rev, &missing("rev/path not found")),
            "Commit a41f2c9 is not in this checkout's history."
        );
        let port = spec(serde_json::json!({"host": "127.0.0.1", "port": 8786}));
        assert_eq!(
            observed(Kind::Port, &port, &found("open")),
            "Something listens on 8786."
        );
        assert_eq!(
            observed(Kind::Port, &port, &found("closed")),
            "Nothing listens on 8786."
        );
        let http = spec(serde_json::json!({"url": "http://127.0.0.1:8786/health"}));
        assert_eq!(
            observed(Kind::Http, &http, &found("status 200\nbody: ok")),
            "GET http://127.0.0.1:8786/health answered 200."
        );
        let down = Reading {
            outcome: Some(Outcome::Unreachable),
            reason: Some("connection refused"),
            ..Reading::default()
        };
        assert_eq!(
            observed(Kind::Http, &http, &down),
            "GET http://127.0.0.1:8786/health did not answer (connection refused)."
        );
        let never = spec(serde_json::json!({"rule": "never", "call": {"tool": "Bash"}}));
        assert_eq!(
            observed(
                Kind::Session,
                &never,
                &found("violated\nran `rm -rf build` at 22:14")
            ),
            "The previous session ran `rm -rf build` at 22:14."
        );
        let precedes = spec(serde_json::json!({"rule": "precedes"}));
        assert_eq!(
            observed(
                Kind::Session,
                &precedes,
                &found("holds\nran `cargo test` before `git commit`")
            ),
            "The previous session ran `cargo test` before `git commit`."
        );
        let judged = spec(serde_json::json!({}));
        let answered = Reading {
            at: Some("2026-09-30T08:00:00+00:00"),
            ..found("the review is done")
        };
        assert_eq!(
            observed(Kind::Judged, &judged, &answered),
            "The agent answered on 2026-09-30: \"the review is done\"."
        );
        assert_eq!(
            observed(Kind::Judged, &judged, &Reading::default()),
            "Never answered."
        );
        let file = spec(serde_json::json!({"path": "src/x.rs"}));
        let cannot = Reading {
            outcome: Some(Outcome::Unreachable),
            reason: Some("relative path and no project root on this device"),
            ..Reading::default()
        };
        assert_eq!(
            observed(Kind::Path, &file, &cannot),
            "Could not read src/x.rs from this machine (relative path and no project root \
             on this device)."
        );
    }

    #[test]
    fn a_long_answer_is_clipped_to_one_line() {
        let long = "word ".repeat(60);
        let r = Reading {
            at: Some("2026-09-30T08:00:00+00:00"),
            ..found(&long)
        };
        let said = observed(Kind::Judged, &spec(serde_json::json!({})), &r);
        assert!(said.ends_with("...\"."), "{said}");
        assert!(!said.contains('\n'));
    }

    #[test]
    fn a_statement_is_labelled_by_its_word_and_a_note_by_its_statements() {
        use Label::*;
        assert_eq!(label(Verdict::Holds, None), Verified);
        let part = Covers {
            whole: false,
            gap: Some("that the app loads it".into()),
        };
        assert_eq!(label(Verdict::Holds, Some(&part)), PartlyVerified);
        assert_eq!(label(Verdict::Stale, None), OutOfDate);
        assert_eq!(label(Verdict::Violated, None), OutOfDate);
        assert_eq!(label(Verdict::Unproven, None).as_str(), "unproven");
        assert_eq!(note_standing(&[Verified, Verified], false), "verified");
        assert_eq!(
            note_standing(&[Verified, Unproven], false),
            "partly verified"
        );
        assert_eq!(note_standing(&[PartlyVerified], false), "partly verified");
        assert_eq!(note_standing(&[Verified, OutOfDate], false), "out of date");
        assert_eq!(note_standing(&[Unproven, Unanswered], false), "unverified");
        assert_eq!(note_standing(&[], false), "unverified");
        assert_eq!(note_standing(&[Verified], true), "historical");
    }

    #[test]
    fn a_count_is_a_number_and_a_real_plural() {
        assert_eq!(plural(1, "file"), "1 file");
        assert_eq!(plural(4, "file"), "4 files");
        assert_eq!(plural(0, "commit"), "0 commits");
        assert_eq!(plural(2, "repository"), "2 repositories");
        assert_eq!(plural(3, "match"), "3 matches");
        assert_eq!(plural(2, "day"), "2 days");
    }

    #[test]
    fn what_crag_never_saw_is_said_two_ways() {
        let n = Never::of(Kind::Path, &missing("no such file or directory"));
        assert_eq!(n.which(), "which has never existed");
        assert_eq!(n.short(), "never found");
        let n = Never::of(Kind::FileContains, &found(""));
        assert_eq!(n.which(), "which has never contained it");
        assert_eq!(
            Never::of(Kind::Port, &found("closed")).which(),
            "which has never answered"
        );
        assert_eq!(Never::of(Kind::Path, &Reading::default()), Never::Read);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{Kind, Spec};

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }
    fn found(reply: &str) -> PreviousResult {
        PreviousResult {
            outcome: Outcome::Found,
            reply: Some(reply.into()),
            holds: None,
        }
    }
    fn missing() -> PreviousResult {
        PreviousResult {
            outcome: Outcome::Missing,
            reply: None,
            holds: None,
        }
    }
    fn unreachable() -> PreviousResult {
        PreviousResult {
            outcome: Outcome::Unreachable,
            reply: None,
            holds: None,
        }
    }

    #[test]
    fn the_first_reading_is_already_a_verdict() {
        // A claim that holds the first time it is read holds. Waiting for
        // a second identical reading would show every healthy rule as
        // unproven until the next session.
        let s = spec(serde_json::json!({"path": "src/"}));
        assert_eq!(
            verdict(
                Kind::Path,
                &s,
                Some(&found("directory")),
                Some(State::First)
            ),
            Verdict::Holds
        );
    }

    #[test]
    fn the_table_for_a_claim_that_something_is_there() {
        let s = spec(serde_json::json!({"path": "a.md", "pattern": "x"}));
        let k = Kind::FileContains;
        assert_eq!(verdict(k, &s, Some(&found("x here")), None), Verdict::Holds);
        assert_eq!(verdict(k, &s, Some(&found("")), None), Verdict::Stale);
        assert_eq!(verdict(k, &s, Some(&missing()), None), Verdict::Stale);
        assert_eq!(verdict(k, &s, Some(&unreachable()), None), Verdict::NotHere);
        assert_eq!(verdict(k, &s, None, None), Verdict::Unproven);
    }

    #[test]
    fn the_table_for_a_prohibition() {
        let s = spec(serde_json::json!({
            "path": "src/app.js", "pattern": "console.log", "expect": "absent"
        }));
        let k = Kind::FileContains;
        // The forbidden thing is there: violated, however long it has
        // been there.
        assert_eq!(
            verdict(k, &s, Some(&found("console.log(1)")), None),
            Verdict::Violated
        );
        // The file is there and clean: the prohibition is kept.
        assert_eq!(verdict(k, &s, Some(&found("")), None), Verdict::Holds);
        assert_eq!(verdict(k, &s, Some(&missing()), None), Verdict::Holds);
        assert_eq!(verdict(k, &s, Some(&unreachable()), None), Verdict::NotHere);
    }

    #[test]
    fn a_forbidden_directory_existing_is_violated() {
        let s = spec(serde_json::json!({"path": "pages/api/", "expect": "absent"}));
        assert_eq!(
            verdict(Kind::Path, &s, Some(&found("directory")), None),
            Verdict::Violated
        );
        assert_eq!(
            verdict(Kind::Path, &s, Some(&missing()), None),
            Verdict::Holds
        );
    }

    #[test]
    fn equals_is_an_explicit_answer_for_any_kind() {
        let s =
            spec(serde_json::json!({"path": "package.json", "key": "type", "equals": "module"}));
        assert_eq!(
            verdict(Kind::ConfigKey, &s, Some(&found("module")), None),
            Verdict::Holds
        );
        assert_eq!(
            verdict(Kind::ConfigKey, &s, Some(&found("commonjs")), None),
            Verdict::Stale
        );
    }

    #[test]
    fn a_closed_port_does_not_hold_a_listening_claim() {
        let s = spec(serde_json::json!({"host": "127.0.0.1", "port": 8786}));
        assert_eq!(
            verdict(Kind::Port, &s, Some(&found("open")), None),
            Verdict::Holds
        );
        assert_eq!(
            verdict(Kind::Port, &s, Some(&found("closed")), None),
            Verdict::Stale
        );
    }

    #[test]
    fn http_holds_only_when_every_declared_expectation_is_met() {
        let s = spec(serde_json::json!({
            "url": "http://x/health", "expect_status": 200, "body_matches": "ok"
        }));
        let k = Kind::Http;
        assert_eq!(
            verdict(
                k,
                &s,
                Some(&found("status 200\nbody_matches \"ok\": yes")),
                None
            ),
            Verdict::Holds
        );
        assert_eq!(
            verdict(
                k,
                &s,
                Some(&found("status 503\nbody_matches \"ok\": yes")),
                None
            ),
            Verdict::Stale
        );
        assert_eq!(
            verdict(
                k,
                &s,
                Some(&found("status 200\nbody_matches \"ok\": no")),
                None
            ),
            Verdict::Stale
        );
    }

    #[test]
    fn a_session_rule_holds_or_is_violated_never_stale() {
        // A broken behavioural rule is a fault in the session, not rot in
        // the file. Reporting it as `stale` would tell the reader to fix the
        // instruction file for an agent's lapse — laundering a defect into
        // policy.
        let s = spec(serde_json::json!({
            "rule": "never", "call": {"tool": "Bash", "matches": "push --force"}
        }));
        let k = Kind::Session;
        assert_eq!(
            verdict(
                k,
                &s,
                Some(&found("holds\nno calls matching push --force")),
                None
            ),
            Verdict::Holds
        );
        assert_eq!(
            verdict(
                k,
                &s,
                Some(&found("violated\nran `git push --force`")),
                None
            ),
            Verdict::Violated
        );
        assert_eq!(verdict(k, &s, Some(&unreachable()), None), Verdict::NotHere);
    }

    #[test]
    fn an_answered_question_holds_until_its_answer_moves() {
        let s = spec(serde_json::json!({"command": "cargo test"}));
        let k = Kind::Judged;
        let r = found("ok. 57 passed");
        assert_eq!(verdict(k, &s, Some(&r), Some(State::First)), Verdict::Holds);
        assert_eq!(verdict(k, &s, Some(&r), Some(State::Same)), Verdict::Holds);
        assert_eq!(
            verdict(k, &s, Some(&r), Some(State::Changed)),
            Verdict::Stale
        );
    }

    fn answered(reply: &str, holds: bool) -> PreviousResult {
        PreviousResult {
            holds: Some(holds),
            ..found(reply)
        }
    }

    #[test]
    fn an_answer_that_says_the_claim_holds_holds_under_present() {
        for s in [
            spec(serde_json::json!({"target": "src/errors/"})),
            spec(serde_json::json!({"command": "cargo test"})),
        ] {
            let k = Kind::Judged;
            // Whatever the drift: the agent's stated conclusion decides.
            for drift in [
                None,
                Some(State::First),
                Some(State::Same),
                Some(State::Changed),
            ] {
                assert_eq!(
                    verdict(k, &s, Some(&answered("yes", true)), drift),
                    Verdict::Holds
                );
            }
        }
    }

    #[test]
    fn an_answer_that_says_the_claim_does_not_hold_is_violated_under_present() {
        // The defect this replaces: the same "no" twice in a row read as
        // `same`, and `same` read as `holds`.
        for s in [
            spec(serde_json::json!({"target": "src/errors/"})),
            spec(serde_json::json!({"command": "cargo test"})),
        ] {
            let k = Kind::Judged;
            for drift in [
                None,
                Some(State::First),
                Some(State::Same),
                Some(State::Changed),
            ] {
                assert_eq!(
                    verdict(k, &s, Some(&answered("no", false)), drift),
                    Verdict::Violated
                );
            }
        }
    }

    #[test]
    fn under_absent_holds_true_is_violated() {
        let s = spec(serde_json::json!({"target": "src/", "expect": "absent"}));
        let k = Kind::Judged;
        assert_eq!(
            verdict(k, &s, Some(&answered("found it", true)), Some(State::Same)),
            Verdict::Violated
        );
    }

    #[test]
    fn under_absent_holds_false_holds() {
        let s = spec(serde_json::json!({"target": "src/", "expect": "absent"}));
        let k = Kind::Judged;
        assert_eq!(
            verdict(k, &s, Some(&answered("none", false)), Some(State::Changed)),
            Verdict::Holds
        );
    }

    #[test]
    fn an_answer_without_holds_keeps_the_drift_rule() {
        let s = spec(serde_json::json!({"target": "src/errors/"}));
        let r = found("an answer");
        assert_eq!(r.holds, None);
        let k = Kind::Judged;
        assert_eq!(verdict(k, &s, Some(&r), Some(State::Same)), Verdict::Holds);
        assert_eq!(
            verdict(k, &s, Some(&r), Some(State::Changed)),
            Verdict::Stale
        );
    }

    #[test]
    fn a_note_is_dated_when_half_its_counted_words_are_not_holds() {
        use Verdict::*;
        let d = |failing, counted| Some(Dated { failing, counted });
        assert_eq!(dated([Stale, Holds]), d(1, 2));
        assert_eq!(dated([Stale, Holds, Holds]), None, "less than half");
        assert_eq!(dated([Holds]), None, "nothing failing");
        assert_eq!(dated([]), None);
        // Unproven is failing: three checks crag never saw hold date their
        // note, as every view of them calls them unproven.
        assert_eq!(dated([Unproven, Unproven, Unproven]), d(3, 3));
        assert_eq!(dated([Violated, Unproven, Holds]), d(2, 3));
        // Not counted: nobody answered; this device cannot look.
        assert_eq!(dated([Unanswered, NotHere, Holds]), None);
        assert_eq!(dated([Unanswered, NotHere, Stale, Holds]), d(1, 2));
    }

    #[test]
    fn the_word_reads_kind_then_trust_then_verdict() {
        use Verdict::*;
        let (judged, path) = (true, false);
        // A judged check: the agent's answer, whatever the trust column says.
        for trusted in [true, false] {
            assert_eq!(word(judged, trusted, Holds), Holds);
            assert_eq!(word(judged, trusted, Violated), Violated);
            assert_eq!(word(judged, trusted, Stale), Stale);
            assert_eq!(word(judged, trusted, Unanswered), Unanswered);
            assert_eq!(word(judged, trusted, Unproven), Unanswered);
        }
        // A check crag reads and never saw hold: unproven, whatever it read.
        for v in [Holds, Stale, Violated, Unproven, NotHere] {
            assert_eq!(word(path, false, v), Unproven, "{v:?}");
        }
        // A trusted one: its verdict.
        for v in [Holds, Stale, Violated, Unproven, NotHere] {
            assert_eq!(word(path, true, v), v);
        }
    }

    #[test]
    fn a_verdict_parses_from_its_own_spelling() {
        for v in [
            Verdict::Holds,
            Verdict::Stale,
            Verdict::Violated,
            Verdict::Unproven,
            Verdict::Unanswered,
            Verdict::NotHere,
        ] {
            assert_eq!(Verdict::parse(v.as_str()), Some(v));
        }
        assert_eq!(Verdict::parse("changed"), None);
    }

    #[test]
    fn holds_is_never_read_for_a_kind_crag_reads_itself() {
        let s = spec(serde_json::json!({"path": "a.md", "pattern": "x"}));
        assert_eq!(
            verdict(Kind::FileContains, &s, Some(&answered("", true)), None),
            Verdict::Stale
        );
        assert_eq!(
            verdict(Kind::FileContains, &s, Some(&answered("x", false)), None),
            Verdict::Holds
        );
    }
}
