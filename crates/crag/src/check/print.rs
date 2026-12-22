//! What `crag check` says: for a person at a terminal, for a program, and as a
//! comment on a pull request.
//!
//! The words of a note are somebody else's. In a terminal they stay on one line
//! and cannot move the cursor. In a comment they stay words: [`plain`] keeps them
//! from being markup, from calling anybody and from linking anything.

use crate::core_cmd::wrapped;
use crag_core::check::SETTINGS;
use crag_core::check::{each_once, names, How, Judged, Report, Standing, Touched, Who, Why};
use crag_core::clock::long_date;
use crag_core::record::{Decision, Id};
use crag_core::store::stamp::iso_of_micros;
use crag_core::words::{many, one_line, printable, visible};
use serde_json::{json, Value};

/// What came of a check, with what it looked at.
pub struct Shown {
    pub report: Report,
    /// What is worth knowing about the notes themselves and not about this change. A
    /// pull request does not say it: it would be under every one.
    pub asides: Vec<String>,
    /// Whether no note at all is about a file of the repository.
    pub is_unnamed: bool,
    pub core: String,
    pub core_id: Option<Id>,
    /// The commit the change began at.
    pub base: String,
    /// `None` when the files here were looked at.
    pub head: Option<String>,
    pub is_warning: bool,
    /// Whether the numbers of notes are those of a ledger people use.
    pub is_numbered: bool,
}

/// The first line of the comment, which finds it again. Nobody sees it.
pub const MARK: &str = "<!-- crag check -->";

/// How much of the words of a note a comment has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Words {
    Whole,
    Headline,
    /// None, where everybody on the internet reads it.
    Left,
}

/// How many decisions a comment writes out, and with how much of each note, from
/// the fullest that is tried to the shortest.
const ROOM: [(usize, Words); 4] = [
    (20, Words::Whole),
    (20, Words::Headline),
    (5, Words::Headline),
    (0, Words::Headline),
];

/// GitHub takes 65,536 characters.
const COMMENT_MAX: usize = 60_000;

/// How many files are named one by one.
const FILES: usize = 5;

/// How many remarks a comment has.
const REMARKS: usize = 5;

/// The comment on a pull request. Between the two there is room for what only its
/// writer knows.
pub struct Comment {
    pub body: String,
    /// What nobody has to read, folded away. Empty when there is nothing.
    pub fold: String,
}

impl Comment {
    pub fn whole(self) -> String {
        match self.fold.is_empty() {
            true => self.body,
            false => format!("{}\n{}", self.body, self.fold),
        }
    }
}

// --- Said the same everywhere

/// What was decided, on one line.
fn words_of(decision: &Decision) -> String {
    printable(match decision.headline.as_deref() {
        Some(headline) if !headline.trim().is_empty() => headline,
        _ => &decision.story,
    })
}

pub fn date_of(decision: &Decision) -> Option<u64> {
    decision.saved_at.or(decision.at)
}

fn day_of(decision: &Decision) -> String {
    date_of(decision).map_or("No date".into(), long_date)
}

/// What stands beside the date of a decision.
fn state_of(judged: &Judged) -> &'static str {
    match judged.deleted_by {
        Some(_) => "Deleted",
        None => signed(&judged.decision),
    }
}

pub fn signed(decision: &Decision) -> &'static str {
    match (decision.entry, decision.entered) {
        (None, _) => "Not signed",
        (_, Some(_)) => "Signed later",
        _ => "Signed",
    }
}

fn name(who: Option<&Who>) -> &str {
    who.map_or("somebody", |who| &who.name)
}

/// `a`, `a or b`, `a, b or c`.
fn list(names: &[&str], and: &str) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [most @ .., last] => format!("{} {and} {last}", most.join(", ")),
    }
}

/// `is` for one, `are` for more.
fn verb<'a>(count: usize, one: &'a str, more: &'a str) -> &'a str {
    match count {
        1 => one,
        _ => more,
    }
}

/// A file a decision is about, with the names written by `show`.
fn about(file: &Touched, show: &dyn Fn(&str) -> String) -> String {
    let path = show(&file.path);
    match (&file.named, file.how) {
        (Some(named), _) => format!("{path}, which the note calls {}", show(named)),
        (None, How::Deleted) => format!("{path}, which this change deletes"),
        (None, _) => path,
    }
}

/// Who wrote the words of a note that `by` put in this core.
pub fn put_here(decision: &Decision, by: Option<&Who>) -> Option<String> {
    let all = &decision.written_by;
    let (kind, writer) = all.first()?;
    let writer = match all.iter().find(|(kind, _)| kind == "person") {
        Some((_, person)) => printable(person),
        None => format!("{} {}", printable(kind), printable(writer)),
    };
    let by = name(by);
    Some(format!(
        "{by} put this note here and says {writer} wrote it."
    ))
}

/// What is said about a note itself. Without `with_words` nothing that only stands
/// in it.
fn about_note(judged: &Judged, with_words: bool) -> Vec<String> {
    let mut said = Vec::new();
    let decision = &judged.decision;
    if with_words {
        said.extend(put_here(decision, judged.by.as_ref()));
    }
    let answers = decision.open_with.len() + 1;
    if answers > 1 {
        let count = match answers {
            2 => "Two".into(),
            n => n.to_string(),
        };
        said.push(format!(
            "{count} answers stand, and nobody has said which holds."
        ));
    }
    if decision.are_files_earlier {
        said.push("It names no file. The note before it on the same subject does.".into());
    }
    if let Some((who, at)) = &judged.deleted_by {
        said.push(format!(
            "{} deleted it on {}, after this change began. crag cannot tell any more what it was \
             about.",
            who.name,
            long_date(*at)
        ));
    }
    said
}

/// What is said about who answers for a decision, or has. `is_only` when it is the
/// only one, and what holds the whole check is said once under it.
fn about_answer(judged: &Judged, is_only: bool) -> Vec<String> {
    let by = name(judged.by.as_ref());
    let mut said = Vec::new();
    match &judged.standing {
        Standing::Waiting if is_only || judged.is_refused => {}
        Standing::Waiting => said.push(format!("Waiting for {by}.")),
        Standing::Reviewed(_) if is_only => {}
        Standing::Reviewed(who) => said.push(approved(who, by) + "."),
        Standing::Replaced(who) => {
            let at = judged.newer.as_ref().map(|(_, newer)| day_of(newer));
            let at = at.map(|day| format!(" on {day}")).unwrap_or_default();
            said.push(format!("{} replaced it{at}.", who.name));
        }
        Standing::Own => {
            said.push(format!("{by} opened this change, so nobody else is asked."));
            if let Some((who, at)) = &judged.over {
                said.push(format!(
                    "It took the place of what {} decided on {}.",
                    who.name,
                    long_date(*at)
                ));
            }
        }
        Standing::Shown(Why::NotSigned) => said
            .push("It is not signed, so crag cannot be sure who wrote it. Nobody is asked.".into()),
        Standing::Shown(Why::Subject) => {
            said.push("This repository only shows decisions like this one. Nobody is asked.".into())
        }
        Standing::Shown(Why::WarnOnly) if is_only || judged.is_refused => {}
        Standing::Shown(Why::WarnOnly) => said.push(format!("{by} has not answered.")),
    }
    let is_open = [Standing::Waiting, Standing::Shown(Why::WarnOnly)].contains(&judged.standing);
    if judged.is_refused && is_open {
        said.push(format!("{by} asked for changes."));
    }
    if judged.standing != Standing::Waiting {
        return said;
    }
    if let Some((who, _)) = &judged.newer {
        let did = match judged.is_newer_own {
            true => "worked on this change and saved",
            false => "saved",
        };
        said.push(match who {
            Some(who) => format!(
                "{} {did} that something newer holds. {by} is still asked.",
                who.name
            ),
            None => format!("A newer note is here, but it is not signed. {by} is still asked."),
        });
    }
    if judged.has_left {
        said.push(format!("{by} has left the team."));
    }
    let others: Vec<&str> = judged.stand_in.iter().map(|who| &*who.name).collect();
    if judged.has_left && others.is_empty() {
        said.push(format!(
            "Nobody is named to answer instead. Name somebody under stand_in in {SETTINGS}."
        ));
    } else if !others.is_empty() && !judged.is_refused {
        said.push(format!(
            "{} may answer in the place of {by}.",
            list(&others, "or")
        ));
    }
    said
}

/// `Josh Miller approved the change for Emily Carter`.
fn approved(who: &Who, by: &str) -> String {
    match who.name == by {
        true => format!("{by} approved the change"),
        false => format!("{} approved the change for {by}", who.name),
    }
}

// --- For a person

pub fn text(shown: &Shown) -> String {
    let report = &shown.report;
    let count = report.decisions.len();
    let mut out = String::new();
    if count > 0 {
        let applies = verb(count, "applies", "apply");
        out.push_str(&format!(
            "{} {applies} to this change.\n\n",
            many(count, "decision")
        ));
    }
    for judged in &report.decisions {
        let decision = &judged.decision;
        let mut who = match &judged.by {
            Some(by) => format!("{}, {}. {}", by.name, day_of(decision), state_of(judged)),
            None => format!("{}. {}", day_of(decision), state_of(judged)),
        };
        if shown.is_numbered && judged.deleted_by.is_none() {
            who.push_str(&format!(". Note #{}", decision.note));
        }
        let words = match judged.deleted_by {
            Some(_) => "A note that was deleted".into(),
            None => words_of(decision),
        };
        let mut lines = vec![words, who];
        for file in judged.files.iter().take(FILES) {
            lines.push(format!("About {}", about(file, &printable)));
        }
        if judged.files.len() > FILES {
            let more = judged.files.len() - FILES;
            lines.push(format!("And about {}", many(more, "more file")));
        }
        let said = about_note(judged, true).into_iter();
        for sentence in said.chain(about_answer(judged, false)) {
            // One sentence alone on its line is as good as a label.
            let alone = sentence.strip_suffix('.').filter(|s| !s.contains(". "));
            lines.push(alone.unwrap_or(&sentence).into());
        }
        if let (Standing::Replaced(_), Some((_, newer))) = (&judged.standing, &judged.newer) {
            lines.push(format!("It now says {}", words_of(newer)));
        }
        for line in lines {
            out.push_str(&wrapped(2, &line));
        }
        out.push('\n');
    }
    out.push_str(&report.says());
    out.push('\n');
    for remark in remarks_of(shown) {
        out.push('\n');
        out.push_str(&wrapped(0, remark));
    }
    out
}

/// Everything that is said beside the decisions.
pub fn remarks_of(shown: &Shown) -> Vec<&String> {
    let report = &shown.report;
    let all = report.unknown.iter().chain(&report.remarks);
    all.chain(&shown.asides).collect()
}

/// Why it could not look: what is wrong, and then each reason for that.
pub fn failed_text(says: &str, why: &anyhow::Error) -> String {
    format!("{says}.\n{}\n", reasons(why))
}

/// Each reason as a sentence, the one a person can act on first.
pub fn reasons(why: &anyhow::Error) -> String {
    let all: Vec<String> = why.chain().map(|reason| sentence(reason)).collect();
    all.join(" ")
}

/// A reason as a sentence.
pub fn sentence(reason: &dyn std::fmt::Display) -> String {
    let reason = visible(&reason.to_string());
    let reason = reason.trim().trim_end_matches('.');
    let is_name = ["crag ", "git "].iter().any(|n| reason.starts_with(n));
    let mut letters = reason.chars();
    match letters.next() {
        Some(first) if !is_name => format!("{}{}.", first.to_uppercase(), letters.as_str()),
        _ => format!("{reason}."),
    }
}

// --- For a program

pub fn json(shown: &Shown) -> String {
    let report = &shown.report;
    let waiting_for = report.waiting_for();
    let waiting_for: Vec<&String> = waiting_for
        .iter()
        .filter_map(|w| w.github.as_ref())
        .collect();
    printed(json!({
        "crag_check": 1,
        "state": if report.is_waiting() { "waiting" } else { "passed" },
        "says": report.says(),
        "core": shown.core,
        "core_id": shown.core_id.map(|id| id.to_string()),
        "base": shown.base,
        "head": shown.head,
        "warn": shown.is_warning,
        "decisions": report.decisions.iter().map(json_of).collect::<Vec<_>>(),
        "waiting_for": waiting_for,
        "remarks": remarks_of(shown),
    }))
}

pub fn failed_json(says: &str, why: &anyhow::Error, warn: bool) -> String {
    printed(json!({
        "crag_check": 1,
        "state": "unreadable",
        "says": says,
        "warn": warn,
        "decisions": [],
        "waiting_for": [],
        "remarks": [reasons(why)],
    }))
}

fn printed(value: Value) -> String {
    format!("{value:#}\n")
}

fn json_of(judged: &Judged) -> Value {
    let decision = &judged.decision;
    let (state, answered_by) = match &judged.standing {
        Standing::Waiting => ("waiting", None),
        Standing::Reviewed(who) => ("reviewed", Some(who)),
        Standing::Replaced(who) => ("replaced", Some(who)),
        Standing::Own => ("own", None),
        Standing::Shown(_) => ("shown", None),
    };
    let mut value = json!({ "entry": decision.entry.map(|id| id.to_string()) });
    // The number of a signed note is another one in every ledger.
    if decision.entry.is_none() {
        value["note"] = json!(decision.note);
    }
    let files = judged
        .files
        .iter()
        .map(|file| json!({ "path": file.path, "named": file.named, "change": file.how.as_str() }));
    let open_with = decision.open_with.iter().map(|(note, entry)| match entry {
        Some(entry) => entry.to_string(),
        None => format!("#{note}"),
    });
    let rest = json!({
        "subject": decision.subject,
        "words": words_of(decision),
        "by": json_who(judged.by.as_ref(), decision, judged.has_left),
        "date": json_date(decision),
        "signed": match signed(decision) {
            "Signed" => "yes",
            "Signed later" => "later",
            _ => "no",
        },
        "files": files.collect::<Vec<_>>(),
        "files_from_earlier_note": decision.are_files_earlier,
        "state": state,
        "asked_for_changes": judged.is_refused,
        "answered_by": answered_by.map(json_name),
        "stand_in": judged.stand_in.iter().map(json_name).collect::<Vec<_>>(),
        "open_with": open_with.collect::<Vec<_>>(),
        "newer": judged.newer.as_ref().map(|(who, newer)| json!({
            "entry": newer.entry.map(|id| id.to_string()),
            "words": words_of(newer),
            "by": who.as_ref().map(json_name),
            "date": json_date(newer),
        })),
        "over": judged.over.as_ref().map(json_then),
        "deleted": judged.deleted_by.as_ref().map(json_then),
    });
    if let (Value::Object(value), Value::Object(rest)) = (&mut value, rest) {
        value.extend(rest);
    }
    value
}

fn json_who(who: Option<&Who>, decision: &Decision, has_left: bool) -> Value {
    who.map_or(Value::Null, |who| {
        json!({
            "name": who.name,
            "github": who.github,
            "writer": decision.writer,
            "has_left": has_left,
        })
    })
}

fn json_name(who: &Who) -> Value {
    json!({ "name": who.name, "github": who.github })
}

fn json_then((who, at): &(Who, u64)) -> Value {
    json!({ "name": who.name, "github": who.github, "date": json_day(*at) })
}

fn json_day(at: u64) -> String {
    crag_core::clock::date(&iso_of_micros(at)).to_string()
}

fn json_date(decision: &Decision) -> Value {
    json!(date_of(decision).map(json_day))
}

// --- For a pull request

/// The comment. Without `with_words` it names who decided, when and about which
/// file, and not what: anybody can open a pull request that changes every file, and
/// would be handed every decision of the team.
pub fn markdown(shown: &Shown, with_words: bool) -> Comment {
    let report = &shown.report;
    let mut body = String::new();
    for (most, words) in ROOM {
        let words = if with_words { words } else { Words::Left };
        body = comment(report, most, words);
        if body.len() <= COMMENT_MAX {
            break;
        }
    }
    if body.len() > COMMENT_MAX {
        body = format!("{MARK}\n{}.\n", plain(&report.says_on_github()));
    }
    let fold = not_a_decision(report, with_words).unwrap_or_default();
    Comment { body, fold }
}

/// How to have a note hold nothing back. Agents save many that nobody meant to be a
/// decision, and nothing about a note says that it is one.
fn not_a_decision(report: &Report, with_words: bool) -> Option<String> {
    let subjects = report.waiting().filter_map(|j| j.decision.subject.as_ref());
    let subjects: std::collections::BTreeSet<&String> = subjects.collect();
    if subjects.is_empty() {
        return None;
    }
    let mut shown: Vec<String> = subjects.iter().take(FILES).map(|s| code(s)).collect();
    if subjects.len() > FILES {
        shown.push(format!("{} more", subjects.len() - FILES));
    }
    let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
    let which = match (with_words, subjects.len()) {
        (false, _) => "Your agent can tell you the subject.".into(),
        (true, 1) => format!("The subject here is {}.", list(&shown, "and")),
        (true, _) => format!("The subjects here are {}.", list(&shown, "and")),
    };
    let title = verb(
        report.waiting().count(),
        "Is this not a decision?",
        "Is one of these not a decision?",
    );
    Some(format!(
        "<details><summary>{title}</summary>\n\nAgents save other notes too. To show one and hold \
         nothing back for it, add its subject to `only_show` in `{SETTINGS}`. {which}\n\n\
         </details>\n"
    ))
}

fn comment(report: &Report, most: usize, words: Words) -> String {
    let decisions = &report.decisions;
    if decisions.is_empty() {
        return format!("{MARK}\n{}.\n", report.says());
    }
    let mut files: Vec<&str> = Vec::new();
    for file in decisions.iter().flat_map(|judged| &judged.files) {
        if !files.contains(&file.path.as_str()) {
            files.push(&file.path);
        }
    }
    let shown_files: Vec<String> = files.iter().take(FILES).map(|path| code(path)).collect();
    let mut named: Vec<&str> = shown_files.iter().map(String::as_str).collect();
    let more = many(files.len().saturating_sub(FILES), "more file");
    if files.len() > FILES {
        named.push(&more);
    }
    let deleted = decisions
        .iter()
        .filter(|judged| judged.deleted_by.is_some());
    let deleted = deleted.count();
    let mut first = Vec::new();
    if deleted < decisions.len() {
        first.push(format!(
            "This pull request changes {}. Your team made {} about {}.",
            list(&named, "and"),
            match decisions.len() - deleted {
                1 => "a decision".into(),
                n => many(n, "decision"),
            },
            verb(files.len(), "that file", "those files")
        ));
    }
    if deleted > 0 {
        first.push(format!(
            "{} of your team {} deleted since this pull request began.",
            match deleted {
                1 => "A note".into(),
                n => many(n, "note"),
            },
            verb(deleted, "was", "were")
        ));
    }
    let mut parts = vec![first.join(" ")];
    let is_only = decisions.len() == 1;
    for judged in decisions.iter().take(most) {
        parts.push(quoted(judged, words));
        let mut said = Vec::new();
        for file in judged.files.iter().take(FILES) {
            if files.len() > 1 || file.named.is_some() || file.how == How::Deleted {
                said.push(format!("About {}.", about(file, &code)));
            }
        }
        let others = about_note(judged, words != Words::Left).into_iter();
        let others = others.chain(about_answer(judged, is_only));
        said.extend(others.map(|sentence| plain(&sentence)));
        if !said.is_empty() {
            parts.push(said.join(" "));
        }
    }
    if decisions.len() > most {
        parts.push(left_out(&decisions[most..]));
    }
    if words == Words::Left {
        let decided = verb(decisions.len(), "the decision says", "the decisions say");
        parts.push(format!(
            "This repository is public, so what {decided} is not shown here. People on the team \
             can ask their agent, or read it with `crag check --page`."
        ));
    }
    let nobody_can = report.is_waiting() && report.waiting().all(|j| j.who_can().is_empty());
    if nobody_can {
        // How to answer would be untrue, so it is not said.
        let mut said = vec!["Nobody can answer yet.".to_string()];
        said.extend(report.unknown.iter().cloned());
        parts.push(plain(&said.join(" ")));
    } else {
        parts.extend(last(report).map(|sentence| plain(&sentence)));
        parts.extend(report.unknown.iter().map(|says| plain(says)));
    }
    let remarks = report.remarks.iter().map(|remark| plain(remark));
    parts.extend(remarks.take(REMARKS));
    if report.remarks.len() > REMARKS {
        let more = many(report.remarks.len() - REMARKS, "more remark");
        parts.push(format!("The log has {more}."));
    }
    format!("{MARK}\n{}\n", parts.join("\n\n"))
}

/// A decision in a frame, and the one that took its place in another.
fn quoted(judged: &Judged, shown: Words) -> String {
    let is_deleted = judged.deleted_by.is_some();
    let frame = |decision: &Decision, by: Option<&Who>, is_gone: bool| {
        let by = by.map(|by| format!("**{}**, ", plain(&by.name)));
        let by = by.unwrap_or_default();
        let day = day_of(decision);
        let words = words_of(decision);
        let state = match is_gone {
            true => "Replaced",
            false if is_deleted => "Deleted",
            false => signed(decision),
        };
        let mut lines = vec![format!("{by}{day}. {state}")];
        if shown != Words::Left && !is_deleted {
            lines.push(String::new());
            lines.push(match is_gone {
                true => format!("<del>{}</del>", plain(&words)),
                false => plain(&words),
            });
        }
        let has_more = !is_gone && !is_deleted && one_line(&visible(&decision.story)) != words;
        if shown == Words::Whole && has_more {
            lines.push(String::new());
            lines.push("<details><summary>Read the whole note</summary>".into());
            lines.push(String::new());
            lines.extend(visible(&decision.story).trim().lines().map(plain));
            lines.push(String::new());
            lines.push("</details>".into());
        }
        let line = |line: String| format!("> {line}").trim_end().to_string();
        lines.into_iter().map(line).collect::<Vec<_>>().join("\n")
    };
    let by = judged.by.as_ref();
    match (&judged.standing, &judged.newer) {
        (Standing::Replaced(_), Some((who, newer))) => format!(
            "{}\n\n{}",
            frame(&judged.decision, by, true),
            frame(newer, who.as_ref(), false)
        ),
        _ => frame(&judged.decision, by, false),
    }
}

/// The decisions there is no room for, counted by who made them.
fn left_out(rest: &[Judged]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for judged in rest {
        let by = name(judged.by.as_ref());
        match counts.iter_mut().find(|(name, _)| *name == by) {
            Some((_, count)) => *count += 1,
            None => counts.push((by, 1)),
        }
    }
    let shown: Vec<String> = counts
        .iter()
        .take(FILES)
        .map(|(name, count)| format!("{count} by {}", plain(name)))
        .collect();
    let mut shown: Vec<&str> = shown.iter().map(String::as_str).collect();
    if counts.len() > FILES {
        shown.push("others by more people");
    }
    format!(
        "{} {}, {}.",
        many(rest.len(), "more decision"),
        verb(rest.len(), "applies", "apply"),
        list(&shown, "and")
    )
}

/// The last sentence: what this check waits for, or why it passes.
fn last(report: &Report) -> Option<String> {
    let waiting: Vec<&Judged> = report.waiting().collect();
    let of = |who: &[&Who], and: &str, one_is_enough: bool| {
        let names: Vec<&str> = who.iter().map(|who| &*who.name).collect();
        let (approve, replace) = match one_is_enough || who.len() == 1 {
            true => ("approves", "replaces"),
            false => ("approve", "replace"),
        };
        let decision = verb(waiting.len(), "decision", "decisions");
        let mut says = format!(
            "This check passes when {} {approve} the change",
            list(&names, and)
        );
        // One that was deleted is not there to be replaced.
        if waiting.iter().all(|judged| judged.deleted_by.is_none()) {
            says.push_str(&format!(" or {replace} the {decision}"));
        }
        says + "."
    };
    let can_all = |judged: &&Judged| {
        let first = judged.who_can().first().copied();
        first.is_some() && first == judged.by.as_ref()
    };
    match waiting[..] {
        [] => {}
        _ if waiting.iter().all(can_all) => {
            return Some(of(&report.waiting_for(), "and", false));
        }
        [only] => return Some(of(&only.who_can(), "or", true)),
        _ => {
            return Some("This check passes when each of these decisions is answered.".into());
        }
    }
    let reviewed = report
        .decisions
        .iter()
        .filter_map(|judged| match &judged.standing {
            Standing::Reviewed(who) => Some((who, name(judged.by.as_ref()))),
            _ => None,
        });
    let reviewed: Vec<(&Who, &str)> = reviewed.collect();
    let who = match reviewed[..] {
        [] => return None,
        [(who, by)] => approved(who, by),
        _ => {
            let who = each_once(reviewed.iter().map(|(who, _)| *who));
            format!("{} approved the change", names(&who))
        }
    };
    // Where nothing is held back, an approval is not why it passes.
    let is_open = |judged: &Judged| judged.standing == Standing::Shown(Why::WarnOnly);
    Some(match report.decisions.iter().any(is_open) {
        true => format!("{who}."),
        false => format!("{who}, so this check passes."),
    })
}

/// A path as code, whatever is in it.
fn code(path: &str) -> String {
    let path = printable(path);
    let ticks = path.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(ticks + 1);
    let space = match path.starts_with('`') || path.ends_with('`') {
        true => " ",
        false => "",
    };
    format!("{fence}{space}{path}{space}{fence}")
}

/// Nothing anybody sees, and enough to keep what is around it apart: GitHub makes
/// links of names and numbers after the markup is read, so a backslash does not
/// stop it.
const APART: &str = "&#8203;";

/// One line of `text` for a comment, where it shows as it is and does nothing: no
/// markup, no picture, no link, and nobody is called.
pub fn plain(text: &str) -> String {
    let text = one_line(&visible(text));
    let mut out = String::with_capacity(text.len() + 16);
    // What makes a list or a line only does so where a line starts.
    let digits = text.trim_start_matches(|c: char| c.is_ascii_digit());
    let marker = match digits.starts_with(['.', ')']) {
        true => Some(text.len() - digits.len()),
        false => text.starts_with(['-', '+', '=']).then_some(0),
    };
    for (at, c) in text.char_indices() {
        let next = text[at + c.len_utf8()..].chars().next();
        let is_joined = next.is_some_and(|next| next != ' ');
        let follows = |word: &str| text[..at].to_ascii_lowercase().ends_with(word);
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '$' => out.push_str("<span>$</span>"),
            // People, issues, addresses and pictures of faces.
            '@' | '#' | ':' if is_joined => out.push_str(&format!("{c}{APART}")),
            '.' if is_joined && follows("www") => out.push_str(&format!("{APART}{c}")),
            '-' if is_joined && follows("gh") => out.push_str(&format!("{c}{APART}")),
            '\\' | '`' | '*' | '_' | '[' | ']' | '~' | '|' | '#' => {
                out.push('\\');
                out.push(c);
            }
            _ => {
                if marker == Some(at) {
                    out.push('\\');
                }
                out.push(c);
            }
        }
    }
    out
}
