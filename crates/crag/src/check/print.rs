//! What `crag check` says: for a person at a terminal, for a program, and as a
//! comment on a pull request.
//!
//! The words of a note are somebody else's. In a terminal they stay on one line
//! and cannot move the cursor. In a comment they stay words: [`plain`] keeps them
//! from being markup, from calling anybody and from linking anything.

use crate::core_cmd::wrapped;
use crag_core::check::SETTINGS;
use crag_core::check::{How, Judged, Noted, Report, Settings, State, Touched, Who};
use crag_core::clock::long_date;
use crag_core::record::{Decision, Id};
use crag_core::store::stamp::iso_of_micros;
use crag_core::words::{clip, many, one_line, printable, visible};
use serde_json::{json, Value};

/// What came of a check, with what it looked at.
pub struct Shown {
    pub report: Report,
    /// What is worth knowing about the notes themselves and not about this change. A
    /// pull request does not say it: it would be under every one.
    pub asides: Vec<String>,
    /// Which files the change edits that say what the check looks for and who answers.
    pub edits: Vec<String>,
    /// Whether no note at all is about a file of the repository.
    pub is_unnamed: bool,
    pub core: String,
    pub core_id: Option<Id>,
    /// The commit the change began at.
    pub base: String,
    /// `None` when the files here were looked at.
    pub head: Option<String>,
    /// Who is who.
    pub settings: Settings,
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

/// How much a comment writes out of what somebody asked about, and with how much of each
/// note, from the fullest that is tried to the shortest.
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

/// How many of the notes nobody asked about are shown.
const NOTES: usize = 10;

/// How much of the words of one of those is shown.
const NOTE_WORDS: usize = 200;

/// The comment on a pull request. Between the two there is room for what only its
/// writer knows.
pub struct Comment {
    pub body: String,
    /// The notes nobody asked about, folded away. Empty when there are none.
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

fn day_of(decision: &Decision) -> String {
    decision.saved_at.map_or("No date".into(), long_date)
}

pub fn signed(decision: &Decision) -> &'static str {
    match (decision.entry, decision.entered) {
        (None, _) => "Not signed",
        (_, Some(_)) => "Signed later",
        _ => "Signed",
    }
}

/// `a`, `a or b`, `a, b or c`.
fn list(names: &[&str], and: &str) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [most @ .., last] => format!("{} {and} {last}", most.join(", ")),
    }
}

/// A file a note is about, with the names written by `show`.
fn about(file: &Touched, show: &dyn Fn(&str) -> String) -> String {
    let path = show(&file.path);
    match (&file.named, file.how) {
        (Some(named), _) => format!("{path}, which the note calls {}", show(named)),
        (None, How::Deleted) => format!("{path}, which this change deletes"),
        (None, _) => path,
    }
}

/// Who wrote the words of a note that somebody else put in this core.
pub fn put_here(decision: &Decision, by: Option<&Who>) -> Option<String> {
    let all = &decision.written_by;
    let (kind, writer) = all.first()?;
    let writer = match all.iter().find(|(kind, _)| kind == "person") {
        Some((_, person)) => printable(person),
        None => format!("{} {}", printable(kind), printable(writer)),
    };
    let by = by.map_or("somebody", |by| &by.name);
    Some(format!(
        "{by} put this note here and says {writer} wrote it."
    ))
}

/// What is said about a note itself. Without `with_words` nothing that only stands
/// in it.
fn about_note(decision: &Decision, by: Option<&Who>, with_words: bool) -> Vec<String> {
    let mut said = Vec::new();
    if with_words {
        said.extend(put_here(decision, by));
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
    said
}

/// Who asked, and what became of the note. Every form says it with this sentence.
fn who_asked(judged: &Judged) -> String {
    let by = &judged.by.name;
    match &judged.deleted_by {
        None => format!("{by} asked to be asked before this changes."),
        Some((who, at)) => format!(
            "{by} asked to be asked before this changes. {} deleted the note about it on {}, so \
             what it said is gone.",
            who.name,
            long_date(*at)
        ),
    }
}

/// What is said about who answers, or has. `is_only` when nothing else is asked, and the
/// line over everything says it already.
fn about_answer(judged: &Judged, is_only: bool) -> Vec<String> {
    let by = &judged.by.name;
    let mut said = Vec::new();
    if judged.has_left {
        said.push(format!("The seat {by} asked from has ended."));
    }
    match judged.state {
        State::Waiting if judged.is_refused && !is_only => {
            said.push(format!("{by} asked for changes."));
        }
        State::Waiting | State::Approved | State::TakenBack if is_only => {}
        State::Waiting => {}
        State::Approved => said.push(approved(judged) + "."),
        State::Own => {
            said.push(format!(
                "{by} opened this pull request, so nobody else is asked."
            ));
            let others: Vec<&str> = judged.others.iter().map(|who| &*who.name).collect();
            if !others.is_empty() {
                said.push(format!("It also has commits by {}.", list(&others, "and")));
            }
        }
        State::Left => said.push(format!(
            "Nobody is named to answer instead, so nobody is asked. If {by} writes from another \
             computer now, add its name to their writers in {SETTINGS}. Otherwise name somebody \
             under stand_in there."
        )),
        State::TakenBack => said.push(format!("{by} no longer asks.")),
    }
    let others: Vec<&str> = judged.stand_in.iter().map(|who| &*who.name).collect();
    let may = judged.state == State::Waiting && !judged.has_left && !judged.is_refused;
    if may && !others.is_empty() {
        said.push(format!(
            "{} may answer in the place of {by}.",
            list(&others, "or")
        ));
    }
    said
}

/// `Josh Miller approved for Emily Carter`.
fn approved(judged: &Judged) -> String {
    let by = &judged.by.name;
    match &judged.approved_by {
        Some(who) if who.name != *by => format!("{} approved for {by}", who.name),
        _ => format!("{by} approved"),
    }
}

/// The notes to show for one mark, the newest last: the one that was marked, and what
/// was said over it since. So whoever is asked sees both.
fn shown_of(judged: &Judged) -> Vec<&Decision> {
    if judged.deleted_by.is_some() {
        return Vec::new();
    }
    let asked = &judged.asked;
    let is_marked = |note: &&Decision| note.note == asked.marked.note;
    // While it still holds, more is known of it.
    let marked = asked.current.iter().find(is_marked);
    let mut found = vec![marked.unwrap_or(&asked.marked)];
    found.extend(asked.current.iter().rev().filter(|note| !is_marked(note)));
    found
}

/// Until when it waits. `None` when it does not.
fn until(report: &Report) -> Option<String> {
    let waiting: Vec<&Judged> = report.waiting().collect();
    let [first, ..] = waiting[..] else {
        return None;
    };
    let names = |who: &[&Who], and: &str| {
        let names: Vec<&str> = who.iter().map(|who| &*who.name).collect();
        list(&names, and)
    };
    let is_there = |judged: &&Judged| !judged.has_left;
    if waiting.iter().all(is_there) {
        let who = report.waiting_for();
        let (approve, ask) = match who.len() {
            1 => ("approves", "asks"),
            _ => ("approve", "ask"),
        };
        let who = names(&who, "and");
        return Some(format!(
            "It waits until {who} {approve} this pull request or no longer {ask}."
        ));
    }
    Some(match waiting.len() {
        1 => format!(
            "It waits until {} approves this pull request.",
            names(&first.whom(), "or")
        ),
        _ => "It waits until somebody has answered each of these.".into(),
    })
}

/// `3 more notes about these files. They hold nothing up.`
fn heading(report: &Report) -> String {
    let count = report.notes.len();
    let note = match report.asked.is_empty() {
        true => "note",
        false => "more note",
    };
    format!(
        "{} about these files. {} nothing up.",
        many(count, note),
        if count == 1 { "It holds" } else { "They hold" }
    )
}

// --- For a person

pub fn text(shown: &Shown) -> String {
    let report = &shown.report;
    let mut out = String::new();
    let number = |note: &Decision| match shown.is_numbered && note.note != 0 {
        true => format!(". Note #{}", note.note),
        false => String::new(),
    };
    let written = |note: &Decision, by: Option<&Who>| {
        let by = by.map(|by| format!("{}, ", by.name)).unwrap_or_default();
        format!("{by}{}. {}{}", day_of(note), signed(note), number(note))
    };
    let mut block = |lines: Vec<String>| {
        for line in lines {
            // One sentence alone on its line is as good as a label.
            let alone = line.strip_suffix('.').filter(|line| !line.contains(". "));
            out.push_str(&wrapped(2, alone.unwrap_or(&line)));
        }
        out.push('\n');
    };
    let files = |touched: &[Touched]| {
        let about = |file: &Touched| format!("About {}", about(file, &printable));
        let mut lines: Vec<String> = touched.iter().take(FILES).map(about).collect();
        if touched.len() > FILES {
            let more = touched.len() - FILES;
            lines.push(format!("And about {}", many(more, "more file")));
        }
        lines
    };
    for judged in &report.asked {
        let mut lines = vec![who_asked(judged)];
        for note in shown_of(judged) {
            lines.push(words_of(note));
            lines.push(written(note, shown.writer(note).as_ref()));
            lines.extend(about_note(note, shown.writer(note).as_ref(), true));
        }
        lines.extend(files(&judged.files));
        lines.extend(about_answer(judged, false));
        block(lines);
    }
    if !report.notes.is_empty() {
        block(vec![heading(report)]);
    }
    for noted in &report.notes {
        let note = &noted.decision;
        let mut lines = vec![words_of(note), written(note, noted.by.as_ref())];
        lines.extend(files(&noted.files));
        lines.extend(about_note(note, noted.by.as_ref(), true));
        block(lines);
    }
    out.push_str(&report.says());
    out.push('\n');
    if let Some(until) = until(report) {
        out.push_str(&wrapped(0, &until));
    }
    for remark in remarks_of(shown) {
        out.push('\n');
        out.push_str(&wrapped(0, remark));
    }
    out
}

/// Everything that is said beside the notes.
pub fn remarks_of(shown: &Shown) -> Vec<&String> {
    let report = &shown.report;
    let all = report.unknown.iter().chain(&report.remarks);
    all.chain(&shown.edits).chain(&shown.asides).collect()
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
    let asks = report.asked.iter().map(|judged| json_ask(shown, judged));
    printed(json!({
        "crag_check": 1,
        "state": if report.is_waiting() { "waiting" } else { "passed" },
        "says": report.says(),
        "core": shown.core,
        "core_id": shown.core_id.map(|id| id.to_string()),
        "base": shown.base,
        "head": shown.head,
        "asks": asks.collect::<Vec<_>>(),
        "notes": report.notes.iter().map(json_noted).collect::<Vec<_>>(),
        "waiting_for": waiting_for,
        "remarks": remarks_of(shown),
    }))
}

pub fn failed_json(says: &str, why: &anyhow::Error) -> String {
    printed(json!({
        "crag_check": 1,
        "state": "unreadable",
        "says": says,
        "asks": [],
        "notes": [],
        "waiting_for": [],
        "remarks": [reasons(why)],
    }))
}

fn printed(value: Value) -> String {
    format!("{value:#}\n")
}

/// Something somebody asked to be asked first about. Its notes are the one they marked
/// and what holds there now.
fn json_ask(shown: &Shown, judged: &Judged) -> Value {
    let notes = shown_of(judged).into_iter().map(|note| {
        let mut value = json_note(note, shown.writer(note).as_ref());
        value["is_current"] = json!(judged.asked.current.iter().any(|now| now.note == note.note));
        value
    });
    json!({
        "by": {
            "name": judged.by.name,
            "github": judged.by.github,
            "writer": judged.asked.by,
            "has_left": judged.has_left,
        },
        "date": json_day(judged.asked.at),
        "entry": judged.asked.marked.entry.map(|id| id.to_string()),
        "notes": notes.collect::<Vec<_>>(),
        "files": judged.files.iter().map(json_file).collect::<Vec<_>>(),
        "state": match judged.state {
            State::Waiting => "waiting",
            State::Approved => "approved",
            State::Own => "own",
            State::Left => "left",
            State::TakenBack => "taken_back",
        },
        "asked_for_changes": judged.is_refused,
        "approved_by": judged.approved_by.as_ref().map(json_name),
        "stand_in": judged.stand_in.iter().map(json_name).collect::<Vec<_>>(),
        "commits_by_others": judged.others.iter().map(json_name).collect::<Vec<_>>(),
        "deleted": judged.deleted_by.as_ref().map(|(who, at)| {
            json!({ "name": who.name, "github": who.github, "date": json_day(*at) })
        }),
    })
}

fn json_noted(noted: &Noted) -> Value {
    let mut value = json_note(&noted.decision, noted.by.as_ref());
    value["files"] = noted.files.iter().map(json_file).collect();
    value
}

fn json_note(note: &Decision, by: Option<&Who>) -> Value {
    let open_with = note.open_with.iter().map(|(note, entry)| match entry {
        Some(entry) => entry.to_string(),
        None => format!("#{note}"),
    });
    let mut value = json!({ "entry": note.entry.map(|id| id.to_string()) });
    // The number of a signed note is another one in every ledger.
    if note.entry.is_none() {
        value["note"] = json!(note.note);
    }
    let rest = json!({
        "subject": note.subject,
        "words": words_of(note),
        "by": by.map(|who| json!({
            "name": who.name, "github": who.github, "writer": note.writer,
        })),
        "date": note.saved_at.map(json_day),
        "signed": match signed(note) {
            "Signed" => "yes",
            "Signed later" => "later",
            _ => "no",
        },
        "files_from_earlier_note": note.are_files_earlier,
        "open_with": open_with.collect::<Vec<_>>(),
    });
    if let (Value::Object(value), Value::Object(rest)) = (&mut value, rest) {
        value.extend(rest);
    }
    value
}

fn json_file(file: &Touched) -> Value {
    json!({ "path": file.path, "named": file.named, "change": file.how.as_str() })
}

fn json_day(at: u64) -> String {
    crag_core::clock::date(&iso_of_micros(at)).to_string()
}

fn json_name(who: &Who) -> Value {
    json!({ "name": who.name, "github": who.github })
}

// --- For a pull request

impl Shown {
    /// Who wrote a note.
    fn writer(&self, note: &Decision) -> Option<Who> {
        note.writer.as_deref().map(|by| self.settings.who(by))
    }
}

/// The comment. Without `with_words` it names who asked, who wrote what, when and about
/// which file, and not what it says: anybody can open a pull request that changes every
/// file, and would be handed every note of the team.
pub fn markdown(shown: &Shown, with_words: bool) -> Comment {
    let report = &shown.report;
    let fold = notes(report, with_words);
    if report.asked.is_empty() {
        // The fold says it all, but for what else there is to know.
        let mut body = match fold.is_empty() {
            true => format!("{MARK}\n{}.\n", report.says()),
            false => format!("{MARK}\n"),
        };
        for remark in report.remarks.iter().chain(&shown.edits) {
            body.push_str(&format!("\n{}\n", plain(remark)));
        }
        return Comment { body, fold };
    }
    let mut body = String::new();
    for (most, words) in ROOM {
        let words = if with_words { words } else { Words::Left };
        body = comment(shown, most, words);
        if body.len() + fold.len() <= COMMENT_MAX {
            break;
        }
    }
    if body.len() > COMMENT_MAX {
        body = format!("{MARK}\n**{}**\n", plain(&report.says_on_github()));
    }
    Comment { body, fold }
}

/// The notes nobody asked to be asked about. They hold nothing up, so they are folded
/// away.
fn notes(report: &Report, with_words: bool) -> String {
    if report.notes.is_empty() {
        return String::new();
    }
    let line = |noted: &Noted| {
        let note = &noted.decision;
        let by = noted.by.as_ref();
        let by = by.map(|by| format!("**{}**, ", plain(&by.name)));
        let files: Vec<String> = noted.files.iter().take(2).map(|f| code(&f.path)).collect();
        let more = many(noted.files.len().saturating_sub(2), "more file");
        let mut files: Vec<&str> = files.iter().map(String::as_str).collect();
        if noted.files.len() > 2 {
            files.push(&more);
        }
        let words = match with_words {
            true => format!(". {}", plain(&clip(&words_of(note), NOTE_WORDS))),
            false => String::new(),
        };
        format!(
            "- {}{}, about {}{words}\n",
            by.unwrap_or_default(),
            day_of(note),
            list(&files, "and")
        )
    };
    let lines: String = report.notes.iter().take(NOTES).map(line).collect();
    let more = match report.notes.len().saturating_sub(NOTES) {
        0 => String::new(),
        more => format!("\nAnd {}.\n", many(more, "more note")),
    };
    format!(
        "<details><summary>{}</summary>\n\n{lines}{more}\n</details>\n",
        heading(report)
    )
}

fn comment(shown: &Shown, most: usize, words: Words) -> String {
    let report = &shown.report;
    let mut parts = vec![format!("**{}**", plain(&report.says_on_github()))];
    let is_only = report.asked.len() == 1;
    for judged in report.asked.iter().take(most) {
        let mut said = vec![plain(&who_asked(judged))];
        if !judged.files.is_empty() {
            let mut files: Vec<String> = judged
                .files
                .iter()
                .take(FILES)
                .map(|file| about(file, &code))
                .collect();
            if judged.files.len() > FILES {
                files.push(many(judged.files.len() - FILES, "more file"));
            }
            let files: Vec<&str> = files.iter().map(String::as_str).collect();
            said.push(format!(
                "This pull request changes {}.",
                list(&files, "and")
            ));
        }
        parts.push(said.join(" "));
        for (at, note) in shown_of(judged).into_iter().enumerate() {
            let by = shown.writer(note);
            // Whoever asked reads their own words first, and then what somebody said over
            // them.
            if at > 0 {
                let who = by.as_ref().map_or("Somebody", |by| &by.name);
                let says = format!("{who} said this about it on {}.", day_of(note));
                parts.push(plain(&says));
            }
            if words != Words::Left {
                parts.push(quoted(note, words));
            }
            let about = about_note(note, by.as_ref(), words != Words::Left);
            if !about.is_empty() {
                parts.push(plain(&about.join(" ")));
            }
        }
        let answer = about_answer(judged, is_only);
        if !answer.is_empty() {
            parts.push(plain(&answer.join(" ")));
        }
    }
    if report.asked.len() > most {
        let more = report.asked.len() - most;
        let it = if more == 1 { "it" } else { "them" };
        parts.push(format!("And {more} more. The log of this check has {it}."));
    }
    if words == Words::Left {
        parts.push(
            "This repository is public, so what the note says is not shown here. People on the \
             team can ask their agent, or read it with `crag check --page`."
                .into(),
        );
    }
    parts.extend(until(report).map(|until| plain(&until)));
    parts.extend(report.unknown.iter().map(|says| plain(says)));
    let remarks = report.remarks.iter().map(|remark| plain(remark));
    parts.extend(remarks.take(REMARKS));
    if report.remarks.len() > REMARKS {
        let more = many(report.remarks.len() - REMARKS, "more remark");
        parts.push(format!("The log has {more}."));
    }
    parts.extend(shown.edits.iter().map(|edit| plain(edit)));
    format!("{MARK}\n{}\n", parts.join("\n\n"))
}

/// Of a change that passes where it goes now, what is said about where it does not yet:
/// `there` is what came of comparing it with branch `default`, and it goes into `now`.
pub fn not_there_yet(there: &Report, now: &str, default: &str) -> String {
    let who: Vec<&str> = there.waiting_for().iter().map(|who| &*who.name).collect();
    let who = plain(&list(&who, "and"));
    let mut files: Vec<String> = Vec::new();
    for file in there.waiting().flat_map(|judged| &judged.files) {
        let file = code(&file.path);
        if !files.contains(&file) {
            files.push(file);
        }
    }
    if files.len() > FILES {
        let more = many(files.len() - FILES, "more file");
        files.truncate(FILES);
        files.push(more);
    }
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let files = list(&files, "and");
    let (now, default) = (code(now), code(default));
    format!(
        "This passes where it goes now. Together with what is in {now} already, it also changes \
         {files} in {default}, and {who} asked to be asked before that changes. A commit has one \
         answer on GitHub, wherever it goes. So this one stays open, and is asked about in a pull \
         request into {default}."
    )
}

/// The words of a note in a frame.
fn quoted(note: &Decision, shown: Words) -> String {
    let words = words_of(note);
    let mut lines = vec![plain(&words)];
    if shown == Words::Whole && one_line(&visible(&note.story)) != words {
        lines.push(String::new());
        lines.push("<details><summary>Read the whole note</summary>".into());
        lines.push(String::new());
        lines.extend(visible(&note.story).trim().lines().map(plain));
        lines.push(String::new());
        lines.push("</details>".into());
    }
    let line = |line: String| format!("> {line}").trim_end().to_string();
    lines.into_iter().map(line).collect::<Vec<_>>().join("\n")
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
