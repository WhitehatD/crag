//! What a change waits for: every rule of `crag check`, here once.
//!
//! A decision is treated like a code owner. When a change touches a file somebody
//! made a decision about, whoever decided is asked before it is merged. The
//! check says that a decision applies and who made it. It never says whether the
//! change fits it: nothing here reads the words of a note.
//!
//! What comes in are the decisions ([`crate::record::decisions`]), the files that
//! changed and who has approved, and the settings of the repository. Nothing here
//! opens a file, runs git, uses the network or looks at a clock.

use crate::record::{Decision, Decisions, Newer};
use crate::words::{clip, many, printable, quote};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

// --- What changed, and who has looked at it

/// A file a change touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub path: String,
    /// What it was called before, when the change renames it.
    pub was: Option<String>,
    pub how: How,
    /// What it is called by now where the change goes, when it was renamed there
    /// since the change began.
    pub now: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl How {
    pub fn as_str(self) -> &'static str {
        match self {
            How::Added => "added",
            How::Modified => "modified",
            How::Deleted => "deleted",
            How::Renamed => "renamed",
        }
    }
}

/// What one person said about a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// Their name on GitHub.
    pub by: String,
    pub said: Said,
    pub saw: Saw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    Approved,
    /// They asked for changes.
    Refused,
    /// What they said before was taken back.
    Dismissed,
}

/// The version of the change somebody looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saw {
    /// Whoever asks says it is the one that is checked.
    This,
    /// One that touched these files.
    Files(Vec<Changed>),
    /// One that is not to be found any more.
    Unknown,
}

#[derive(Debug, Clone, Default)]
pub struct Change {
    pub files: Vec<Changed>,
    /// Who opened it, by their name on GitHub.
    pub author: Option<String>,
    /// When the pull request was opened, in microseconds since the epoch. `None`
    /// while there is none: then nobody can have answered with a newer note.
    pub opened: Option<u64>,
    /// In the order they were given.
    pub reviews: Vec<Review>,
}

// --- The settings of a repository

/// Where a repository says who is who, from its top.
pub const SETTINGS: &str = ".crag/check.toml";

/// What [`SETTINGS`] says. Without the file nobody is known, nobody stands in, and
/// every decision waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    people: Vec<Person>,
    /// Those `crag check setup` guessed and nobody has confirmed. A guess could be
    /// anybody on GitHub, so nobody in here is known by it.
    guesses: Vec<Person>,
    /// Who may answer for anybody.
    stand_in: Vec<String>,
    /// Paths that never bring a decision up, as git's path patterns.
    pub ignore: Vec<String>,
    wait_for: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Person {
    github: String,
    name: String,
    writers: Vec<String>,
    stand_in: Vec<String>,
}

impl Person {
    /// By a name on GitHub, where upper and lower case are one.
    fn is(&self, github: &str) -> bool {
        self.github.eq_ignore_ascii_case(github)
    }

    fn wrote_as(&self, writer: &str) -> bool {
        self.writers.iter().any(|label| label == writer)
    }
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            people: Vec::new(),
            guesses: Vec::new(),
            stand_in: Vec::new(),
            ignore: Vec::new(),
            wait_for: vec!["*".into()],
        }
    }
}

/// The file as it is written. A word it does not know stops it: one that was
/// meant to let somebody stand in would otherwise be left out without a sound.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    #[serde(default)]
    stand_in: Vec<String>,
    #[serde(default)]
    people: BTreeMap<String, WrittenPerson>,
    #[serde(default)]
    files: WrittenFiles,
    #[serde(default)]
    decisions: WrittenDecisions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenPerson {
    name: Option<String>,
    #[serde(default)]
    writers: Vec<String>,
    #[serde(default)]
    stand_in: Vec<String>,
    /// Whether nobody has confirmed the name yet.
    #[serde(default)]
    guess: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WrittenFiles {
    #[serde(default)]
    ignore: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WrittenDecisions {
    wait_for: Option<Vec<String>>,
}

/// Whether GitHub could call somebody this. One that has another form, such as a
/// whole name or an `@` before it, would be waited for without end.
pub fn is_github_name(name: &str) -> bool {
    let person = name.strip_suffix("[bot]").unwrap_or(name);
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    (1..=39).contains(&person.len()) && person.chars().all(is_part) && !person.starts_with('-')
}

impl Settings {
    /// Reads the text of [`SETTINGS`], or says in a sentence why it cannot.
    pub fn read(text: &str) -> Result<Settings, String> {
        let written: Written = toml::from_str(text).map_err(|why| {
            let line = why.span().map(|span| {
                let before = &text.as_bytes()[..span.start.min(text.len())];
                before.iter().filter(|b| **b == b'\n').count() + 1
            });
            let line = line.map_or(String::new(), |line| format!(" Line {line}."));
            format!(
                "crag cannot read {SETTINGS}.{line} It says {}",
                why.message().trim()
            )
        })?;
        let mut settings = Settings {
            stand_in: written.stand_in,
            ignore: written.files.ignore,
            ..Settings::default()
        };
        let for_all = settings.stand_in.iter();
        let for_one = written.people.values().flat_map(|person| &person.stand_in);
        let mut named = written.people.keys().chain(for_all).chain(for_one);
        if let Some(odd) = named.find(|name| !is_github_name(name)) {
            return Err(format!(
                "{SETTINGS} has {} where a name on GitHub belongs. Such a name has only letters, \
                 digits and hyphens.",
                quote(odd)
            ));
        }
        for (github, person) in written.people {
            let listed = || settings.people.iter().chain(&settings.guesses);
            if listed().any(|other| other.is(&github)) {
                return Err(format!("{SETTINGS} has {github} twice. Keep one."));
            }
            for writer in &person.writers {
                let taken = listed().find(|other| other.writers.contains(writer));
                if let Some(taken) = taken {
                    return Err(format!(
                        "{SETTINGS} says that {writer} is {} and also {github}. Keep one.",
                        taken.github
                    ));
                }
            }
            let kept = match person.guess {
                true => &mut settings.guesses,
                false => &mut settings.people,
            };
            kept.push(Person {
                name: person.name.unwrap_or_else(|| github.clone()),
                github,
                writers: person.writers,
                stand_in: person.stand_in,
            });
        }
        if settings.ignore.iter().any(|pattern| pattern.is_empty()) {
            return Err(format!(
                "{SETTINGS} ignores a path without a name. That would be every file."
            ));
        }
        if let Some(wait_for) = written.decisions.wait_for {
            settings.wait_for = wait_for.iter().map(|s| s.trim().to_lowercase()).collect();
        }
        let is_odd = |subject: &&String| subject.trim_end_matches('*').contains('*');
        if let Some(odd) = settings.wait_for.iter().find(is_odd) {
            return Err(format!(
                "{SETTINGS} waits for {odd}. A star can only be at the end."
            ));
        }
        Ok(settings)
    }

    fn person(&self, github: &str) -> Option<&Person> {
        self.people.iter().find(|person| person.is(github))
    }

    fn person_of(&self, writer: &str) -> Option<&Person> {
        self.people.iter().find(|person| person.wrote_as(writer))
    }

    /// Who a writer is, by the name the settings give them or else by the one the
    /// owner of the core gave.
    pub fn who(&self, writer: &str) -> Who {
        if let Some(person) = self.person_of(writer) {
            return person.into();
        }
        let guess = self.guesses.iter().find(|person| person.wrote_as(writer));
        Who {
            guess: guess.map(|person| person.github.clone()),
            ..Who::new(writer, None)
        }
    }

    /// Whether the settings say who a writer is, if only as a guess.
    pub fn names(&self, writer: &str) -> bool {
        let who = self.who(writer);
        who.github.is_some() || who.guess.is_some()
    }

    /// Whether nothing is left in the core of whoever a writer is. `members` are the
    /// writers that have not been removed.
    pub fn has_left(&self, writer: &str, members: &BTreeSet<String>) -> bool {
        match self.person_of(writer) {
            Some(person) => !person.writers.iter().any(|label| members.contains(label)),
            None => !members.contains(writer),
        }
    }

    /// Whether decisions on this subject wait. Those without one do when every
    /// subject does.
    fn waits_for(&self, subject: Option<&str>) -> bool {
        self.wait_for
            .iter()
            .any(|wanted| match wanted.strip_suffix('*') {
                Some("") => true,
                Some(start) => subject.is_some_and(|subject| subject.starts_with(start)),
                None => subject == Some(wanted),
            })
    }
}

// --- What comes of it

/// Somebody a report names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Who {
    /// As it is shown: one short plain line.
    pub name: String,
    /// `None` for a writer [`SETTINGS`] has nobody for.
    pub github: Option<String>,
    /// Their name on GitHub as far as it is only guessed. It counts for nothing.
    pub guess: Option<String>,
}

/// The longest name that is shown. GitHub cuts the line beside a check at 140
/// characters, and that names up to two people.
const NAME_CHARS: usize = 40;

impl Who {
    fn new(name: &str, github: Option<&str>) -> Who {
        Who {
            name: clip(&printable(name), NAME_CHARS),
            github: github.map(String::from),
            guess: None,
        }
    }
}

impl From<&Person> for Who {
    fn from(person: &Person) -> Who {
        Who::new(&person.name, Some(&person.github))
    }
}

/// Where a decision stands with a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// Nobody has answered yet.
    Waiting,
    /// This person approved the change: the decider, or somebody who stands in.
    Reviewed(Who),
    /// This person replaced it after the change was opened.
    Replaced(Who),
    /// Whoever decided opened the change.
    Own,
    /// It is shown, and nobody is asked.
    Shown(Why),
}

/// Why nobody is asked about a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// It is not signed, so nobody can be sure who wrote it.
    NotSigned,
    /// The settings do not wait for its subject.
    Subject,
    /// Nothing is held back at all.
    WarnOnly,
}

/// A decision about a file that changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judged {
    pub decision: Decision,
    pub files: Vec<Touched>,
    /// Who decided. `None` for a note that is not signed.
    pub by: Option<Who>,
    /// None of the seats of whoever decided is left in the core.
    pub has_left: bool,
    pub standing: Standing,
    /// Who else may answer.
    pub stand_in: Vec<Who>,
    /// The note that stands over it, and who says that it does. While the decision
    /// still waits, that is whoever opened the change, or somebody nobody knows.
    pub newer: Option<(Option<Who>, Decision)>,
    /// Approvals that do not count for it.
    unseen: Vec<(Who, bool)>,
}

/// A file a decision names and a change touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    pub path: String,
    /// What the note calls it, when that is another name.
    pub named: Option<String>,
    pub how: How,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Those that wait come first, and of each kind the newest.
    pub decisions: Vec<Judged>,
    /// What else is worth knowing, a sentence or two each.
    pub remarks: Vec<String>,
}

/// What is said when the record could not be read.
pub const UNREADABLE: &str = "crag could not read your team's decisions";

impl Report {
    fn waiting(&self) -> impl Iterator<Item = &Judged> {
        self.decisions
            .iter()
            .filter(|judged| judged.standing == Standing::Waiting)
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting().next().is_some()
    }

    /// Whoever is waited for, each once.
    pub fn waiting_for(&self) -> Vec<&Who> {
        each_once(self.waiting().filter_map(|judged| judged.by.as_ref()))
    }

    /// Shows the same and holds nothing back.
    pub fn warn_only(&mut self) {
        for judged in &mut self.decisions {
            if judged.standing == Standing::Waiting {
                judged.standing = Standing::Shown(Why::WarnOnly);
            }
        }
    }

    /// The line beside the check. At most 140 characters.
    pub fn says(&self) -> String {
        let waiting = self.waiting().count();
        if waiting > 0 {
            return format!(
                "Waiting for {} to review {}",
                names(&self.waiting_for()),
                many(waiting, "decision")
            );
        }
        let (mut reviewed, mut replaced) = (Vec::new(), Vec::new());
        for judged in &self.decisions {
            match &judged.standing {
                Standing::Reviewed(who) => reviewed.push((who, judged.by.as_ref())),
                Standing::Replaced(who) => replaced.push((who, judged.by.as_ref())),
                _ => {}
            }
        }
        let did = match (reviewed.is_empty(), replaced.is_empty()) {
            (false, true) => "reviewed",
            (true, false) => "replaced",
            (false, false) => "answered",
            (true, true) => {
                let all = self.decisions.len();
                if all == 0 {
                    return "No decision applies".into();
                }
                let applies = if all == 1 { "applies" } else { "apply" };
                let by = each_once(self.decisions.iter().filter_map(|j| j.by.as_ref()));
                let made = match by[..] {
                    [] => String::new(),
                    _ => format!(", made by {}", names(&by)),
                };
                return format!("{} {applies}{made}", many(all, "decision"));
            }
        };
        let answered = [&reviewed[..], &replaced[..]].concat();
        let who = each_once(answered.iter().map(|(who, _)| *who));
        let whose = each_once(answered.iter().filter_map(|(_, by)| *by));
        let mut said = format!(
            "{} {did} by {}",
            many(answered.len(), "decision"),
            names(&who)
        );
        if let ("reviewed", [who], [by]) = (did, &who[..], &whose[..]) {
            if who != by {
                said.push_str(&format!(" for {}", by.name));
            }
        }
        said
    }
}

fn each_once<'a>(all: impl Iterator<Item = &'a Who>) -> Vec<&'a Who> {
    let mut found: Vec<&Who> = Vec::new();
    for who in all {
        if !found.contains(&who) {
            found.push(who);
        }
    }
    found
}

/// `Emily Carter`, `Emily Carter and Josh Miller`, `Emily Carter and 2 others`.
pub fn names(who: &[&Who]) -> String {
    match who {
        [] => "somebody".into(),
        [one] => one.name.clone(),
        [one, two] => format!("{} and {}", one.name, two.name),
        [one, rest @ ..] => format!("{} and {} others", one.name, rest.len()),
    }
}

// --- The rules

/// Says where every decision about a file of `change` stands with it.
pub fn judge(found: &Decisions, change: &Change, settings: &Settings) -> Report {
    let rules = Rules {
        found,
        change,
        settings,
        files: by_name(&change.files),
    };
    let mut decisions = Vec::new();
    let mut answers = HashSet::new();
    for gone in &found.replaced {
        if let Some((judged, by)) = rules.replaced(&gone.decision, &gone.newer) {
            answers.extend(by);
            decisions.push(judged);
        }
    }
    for decision in &found.current {
        if !answers.contains(&decision.note) {
            decisions.extend(rules.current(decision));
        }
    }
    decisions.sort_by_key(|judged| {
        let is_waiting = judged.standing == Standing::Waiting;
        (!is_waiting, judged.decision.newest_first())
    });
    let remarks = remarks(&decisions);
    Report { decisions, remarks }
}

impl Changed {
    /// Every name it has or had, as far as a note can mean it by that.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        let names = [Some(&self.path), self.was.as_ref(), self.now.as_ref()];
        names.into_iter().flatten().map(String::as_str)
    }
}

/// The files of a change by every name they have.
fn by_name(files: &[Changed]) -> HashMap<&str, Vec<&Changed>> {
    let mut names: HashMap<&str, Vec<&Changed>> = HashMap::new();
    for file in files {
        for name in file.names() {
            names.entry(name).or_default().push(file);
        }
    }
    names
}

/// The files both a decision and a change are about. One that is renamed counts
/// under every name it had, whoever renamed it.
fn touched(decision: &Decision, files: &HashMap<&str, Vec<&Changed>>) -> Vec<Touched> {
    let mut found: Vec<Touched> = Vec::new();
    for file in &decision.files {
        for name in [Some(&file.path), file.now.as_ref()].into_iter().flatten() {
            for changed in files.get(name.as_str()).into_iter().flatten() {
                if found.iter().any(|touched| touched.path == changed.path) {
                    continue;
                }
                found.push(Touched {
                    path: changed.path.clone(),
                    named: (file.path != changed.path).then(|| file.path.clone()),
                    how: changed.how,
                });
            }
        }
    }
    found
}

struct Rules<'a> {
    found: &'a Decisions,
    change: &'a Change,
    settings: &'a Settings,
    files: HashMap<&'a str, Vec<&'a Changed>>,
}

impl Rules<'_> {
    fn who(&self, writer: Option<&str>) -> Option<Who> {
        writer.map(|writer| self.settings.who(writer))
    }

    fn is_author(&self, github: &str) -> bool {
        let author = self.change.author.as_deref();
        author.is_some_and(|author| author.eq_ignore_ascii_case(github))
    }

    fn is_by_author(&self, writer: Option<&str>) -> bool {
        let person = writer.and_then(|writer| self.settings.person_of(writer));
        person.is_some_and(|person| self.is_author(&person.github))
    }

    /// A decision that stands. `None` when it is about no file that changed.
    fn current(&self, decision: &Decision) -> Option<Judged> {
        let files = touched(decision, &self.files);
        if files.is_empty() {
            return None;
        }
        let writer = decision.writer.as_deref();
        let person = writer.and_then(|writer| self.settings.person_of(writer));
        let members = &self.found.members;
        let has_left = writer.is_some_and(|writer| self.settings.has_left(writer, members));
        let mut judged = Judged {
            decision: decision.clone(),
            files,
            by: self.who(writer),
            has_left,
            standing: Standing::Waiting,
            stand_in: self.stand_in(person),
            newer: None,
            unseen: Vec::new(),
        };
        // The first of these that holds.
        judged.standing = if writer.is_none() {
            Standing::Shown(Why::NotSigned)
        } else if self.is_by_author(writer) {
            // Nobody can approve what they opened, so it would wait for ever.
            Standing::Own
        } else if let Some(who) = self.reviewed(person, &mut judged) {
            Standing::Reviewed(who)
        } else if !self.settings.waits_for(decision.subject.as_deref()) {
            Standing::Shown(Why::Subject)
        } else {
            Standing::Waiting
        };
        Some(judged)
    }

    /// A decision that was replaced since the change began, and the notes that are
    /// the answer to it. `None` when nobody has to be told: it was gone before the
    /// change was opened, or nobody was ever asked about it.
    ///
    /// Whoever opened the change settles nothing that somebody else decided. Agents
    /// save notes by themselves while they work, and the change would answer for
    /// itself. Nor does a note nobody signed, nor one of a writer the settings do
    /// not know: that can be another computer of whoever opened it.
    fn replaced(&self, decision: &Decision, newer: &[Newer]) -> Option<(Judged, Vec<i64>)> {
        let mut judged = self.current(decision)?;
        let nobody_asked = [Standing::Own, Standing::Shown(Why::NotSigned)];
        if nobody_asked.contains(&judged.standing) {
            return None;
        }
        let settles = |newer: &&Newer| {
            newer.said_by.as_deref().is_some_and(|said_by| {
                let is_known = self.settings.person_of(said_by).is_some();
                let is_own = decision.writer.as_deref() == Some(said_by);
                let could_be_author = self.change.author.is_some() && !is_known && !is_own;
                !could_be_author && !self.is_by_author(Some(said_by))
            })
        };
        let settling: Vec<&Newer> = newer.iter().filter(settles).collect();
        let Some(last) = settling.first() else {
            let last = newer.first()?;
            judged.newer = Some((self.who(last.said_by.as_deref()), last.note.clone()));
            return Some((judged, Vec::new()));
        };
        let opened = self.change.opened?;
        let stood = decision.at.is_some_and(|at| at <= opened)
            && settling
                .iter()
                .all(|newer| newer.at.is_some_and(|at| at > opened));
        if !stood {
            return None;
        }
        judged.standing = Standing::Replaced(self.who(last.said_by.as_deref())?);
        judged.newer = Some((self.who(last.said_by.as_deref()), last.note.clone()));
        // Whoever wrote a newer note has said what holds. Somebody who only
        // declares that an older one does has not said it for its writer.
        let by_its_writer = |newer: &&&Newer| newer.said_by == newer.note.writer;
        let answers = settling.iter().filter(by_its_writer);
        Some((judged, answers.map(|newer| newer.note.note).collect()))
    }

    /// Who may answer in the place of `person`: those named for them, and those
    /// named for anybody. Nobody else is ever guessed.
    fn stand_in(&self, person: Option<&Person>) -> Vec<Who> {
        let own = person.map_or(&[][..], |person| &person.stand_in);
        let mut found: Vec<Who> = Vec::new();
        for github in own.iter().chain(&self.settings.stand_in) {
            let who = match self.settings.person(github) {
                Some(person) => person.into(),
                None => Who::new(github, Some(github)),
            };
            let is_same = |other: &str| other.eq_ignore_ascii_case(github);
            let is_decider = person.is_some_and(|person| is_same(&person.github));
            let is_named = |known: &Who| known.github.as_deref().is_some_and(is_same);
            if !is_decider && !self.is_author(github) && !found.iter().any(is_named) {
                found.push(who);
            }
        }
        found
    }

    /// Who approved the change for a decision of `person`. Whoever decided comes
    /// first, and when they asked for changes nobody answers in their place.
    fn reviewed(&self, person: Option<&Person>, judged: &mut Judged) -> Option<Who> {
        let decider = person.map(Who::from);
        let said_no = decider
            .as_ref()
            .and_then(|who| self.last_review(who))
            .is_some_and(|review| review.said == Said::Refused);
        if said_no {
            return None;
        }
        for who in decider.iter().chain(&judged.stand_in) {
            let Some(review) = self.last_review(who) else {
                continue;
            };
            if review.said != Said::Approved {
                continue;
            }
            // Nobody agrees to a change they were not shown.
            let saw = match &review.saw {
                Saw::This => true,
                Saw::Files(files) => !touched(&judged.decision, &by_name(files)).is_empty(),
                Saw::Unknown => false,
            };
            if saw {
                return Some(who.clone());
            }
            let is_lost = review.saw == Saw::Unknown;
            judged.unseen.push((who.clone(), is_lost));
        }
        None
    }

    fn last_review(&self, who: &Who) -> Option<&Review> {
        let github = who.github.as_deref()?;
        let is_theirs = |review: &&Review| review.by.eq_ignore_ascii_case(github);
        self.change.reviews.iter().rev().find(is_theirs)
    }
}

/// What people have to do or know beside the decisions, each once.
fn remarks(decisions: &[Judged]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut say = |remark: String| {
        if !found.contains(&remark) {
            found.push(remark);
        }
    };
    for judged in decisions {
        if judged.standing != Standing::Waiting {
            continue;
        }
        let newer = judged.newer.as_ref().and_then(|(who, _)| who.as_ref());
        for who in [judged.by.as_ref(), newer].into_iter().flatten() {
            let name = &who.name;
            match (&who.github, &who.guess) {
                (Some(_), _) => {}
                (None, Some(guess)) => say(format!(
                    "crag only guesses that {name} is {guess} on GitHub. If that is right, take \
                     the line guess = true out of {SETTINGS}."
                )),
                (None, None) => say(format!(
                    "crag does not know who {name} is on GitHub. Add them to {SETTINGS}."
                )),
            }
        }
        for (who, is_lost) in &judged.unseen {
            let name = &who.name;
            say(if *is_lost {
                format!(
                    "{name} approved a version that is gone, and crag cannot see what was in it. \
                     Ask them to approve again."
                )
            } else {
                format!(
                    "{name} approved before this change touched {}. Ask them to approve again.",
                    clip(&printable(&judged.files[0].path), 120)
                )
            });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Id, NamedFile, Replaced};

    /// The pull request was opened at this time in every test that has one.
    const OPENED: u64 = 100;

    const TOML: &str = r#"
        [people.emilycarter]
        name = "Emily Carter"
        writers = ["emily", "emily-desktop"]

        [people.JoshMiller]
        name = "Josh Miller"
        writers = ["josh"]
    "#;

    fn settings(more: &str) -> Settings {
        Settings::read(&format!("{more}\n{TOML}")).unwrap()
    }

    /// A signed note about `total.ts`. Its number says when it was signed too.
    fn decision(at: i64, writer: &str) -> Decision {
        Decision {
            note: at,
            entry: Some(Id([at as u8; 32])),
            subject: Some("checkout.tax".into()),
            headline: Some("Prices include tax".into()),
            files: vec![file("total.ts", None)],
            writer: Some(writer.into()),
            saved_at: Some(at as u64),
            at: Some(at as u64),
            ..Decision::default()
        }
    }

    fn unsigned(at: i64) -> Decision {
        let entry = None;
        let writer = None;
        Decision {
            entry,
            writer,
            ..decision(at, "")
        }
    }

    fn file(path: &str, now: Option<&str>) -> NamedFile {
        NamedFile {
            path: path.into(),
            now: now.map(String::from),
            ..NamedFile::default()
        }
    }

    fn found(current: Vec<Decision>) -> Decisions {
        let members = ["emily", "josh", "sarah-laptop"].map(String::from).into();
        Decisions {
            current,
            members,
            ..Decisions::default()
        }
    }

    /// A decision and the notes over it, the newest first.
    fn replaced(old: Decision, newer: Vec<Decision>) -> Replaced {
        let newer = newer.into_iter().map(|note| Newer {
            said_by: note.writer.clone(),
            at: note.at,
            note,
        });
        Replaced {
            decision: old,
            newer: newer.collect(),
        }
    }

    fn modified(path: &str) -> Changed {
        Changed {
            path: path.into(),
            was: None,
            how: How::Modified,
            now: None,
        }
    }

    fn renamed(was: &str, path: &str) -> Changed {
        Changed {
            path: path.into(),
            was: Some(was.into()),
            how: How::Renamed,
            now: None,
        }
    }

    fn change() -> Change {
        Change {
            files: vec![modified("total.ts")],
            author: Some("sarahjones".into()),
            opened: Some(OPENED),
            reviews: Vec::new(),
        }
    }

    fn review(by: &str, said: Said) -> Review {
        Review {
            by: by.into(),
            said,
            saw: Saw::This,
        }
    }

    fn reviewed(reviews: &[(&str, Said)]) -> Change {
        Change {
            reviews: reviews.iter().map(|(by, said)| review(by, *said)).collect(),
            ..change()
        }
    }

    fn says(found: &Decisions, change: &Change, settings: &Settings) -> String {
        judge(found, change, settings).says()
    }

    #[test]
    fn a_decision_waits_for_whoever_made_it_and_for_nobody_else() {
        use Said::*;
        let one = found(vec![decision(1, "emily")]);
        let says = |reviews: &[_]| says(&one, &reviewed(reviews), &settings(""));
        let waits = "Waiting for Emily Carter to review 1 decision";
        let passes = "1 decision reviewed by Emily Carter";
        assert_eq!(says(&[]), waits);
        assert_eq!(says(&[("emilycarter", Approved)]), passes);
        assert_eq!(says(&[("EmilyCarter", Approved)]), passes);
        assert_eq!(says(&[("JoshMiller", Approved)]), waits);
        // Their last word is the one that counts.
        for last in [Refused, Dismissed] {
            assert_eq!(
                says(&[("emilycarter", Approved), ("emilycarter", last)]),
                waits
            );
            assert_eq!(
                says(&[("emilycarter", last), ("emilycarter", Approved)]),
                passes
            );
        }
        assert_eq!(
            says(&[("emilycarter", Approved), ("joshmiller", Refused)]),
            passes
        );
        let nothing = Change {
            files: vec![modified("other.ts")],
            ..change()
        };
        let report = judge(&one, &nothing, &settings(""));
        assert_eq!(report.says(), "No decision applies");
        assert!(!report.is_waiting());
    }

    #[test]
    fn nobody_stands_in_who_is_not_named() {
        use Said::*;
        let one = found(vec![decision(1, "emily")]);
        let josh = &[("joshmiller", Approved)][..];
        let waits = "Waiting for Emily Carter to review 1 decision";
        let passes = "1 decision reviewed by Josh Miller for Emily Carter";
        let for_her = Settings::read(&TOML.replace(
            "\"emily-desktop\"]",
            "\"emily-desktop\"]\nstand_in = [\"joshmiller\"]",
        ))
        .unwrap();
        for settings in [settings("stand_in = ['JOSHMILLER']"), for_her] {
            assert_eq!(says(&one, &reviewed(josh), &settings), passes);
            assert_eq!(says(&one, &reviewed(&[]), &settings), waits);
            // She is here, and has asked for changes.
            let both = [("emilycarter", Refused), ("joshmiller", Approved)];
            assert_eq!(says(&one, &reviewed(&both), &settings), waits);
            let back = [("emilycarter", Dismissed), ("joshmiller", Approved)];
            assert_eq!(says(&one, &reviewed(&back), &settings), passes);
            // Whoever opened the change does not approve it for somebody.
            let own = Change {
                author: Some("joshmiller".into()),
                ..reviewed(josh)
            };
            assert_eq!(says(&one, &own, &settings), waits);
            assert_eq!(judge(&one, &own, &settings).decisions[0].stand_in, []);
        }
        assert_eq!(says(&one, &reviewed(josh), &settings("")), waits);
        // Somebody who made no decision themselves needs no entry of their own.
        let guest = settings("stand_in = ['ashleybrown']");
        let approved = reviewed(&[("ashleybrown", Approved)]);
        let said = says(&one, &approved, &guest);
        assert_eq!(said, "1 decision reviewed by ashleybrown for Emily Carter");
    }

    #[test]
    fn an_approval_counts_once_the_change_had_touched_the_file() {
        let one = found(vec![decision(1, "emily")]);
        let saw = |saw| {
            let seen = Review {
                saw,
                ..review("emilycarter", Said::Approved)
            };
            let change = Change {
                reviews: vec![seen],
                ..change()
            };
            let report = judge(&one, &change, &settings(""));
            (report.is_waiting(), report.remarks)
        };
        assert_eq!(saw(Saw::This), (false, vec![]));
        let had = vec![modified("a.ts"), modified("total.ts")];
        assert_eq!(saw(Saw::Files(had)), (false, vec![]));
        let moved = vec![renamed("total.ts", "b.ts")];
        assert_eq!(saw(Saw::Files(moved)), (false, vec![]));
        let too_early = "Emily Carter approved before this change touched total.ts. Ask them to \
                         approve again.";
        let without = vec![modified("a.ts")];
        assert_eq!(saw(Saw::Files(without)), (true, vec![too_early.into()]));
        let (waits, remarks) = saw(Saw::Unknown);
        assert!(waits && remarks[0].starts_with("Emily Carter approved a version that is gone"));
    }

    #[test]
    fn nobody_waits_for_their_own_decision() {
        let both = found(vec![decision(1, "emily-desktop"), decision(2, "josh")]);
        let own = Change {
            author: Some("EmilyCarter".into()),
            ..change()
        };
        let report = judge(&both, &own, &settings(""));
        assert_eq!(
            report.says(),
            "Waiting for Josh Miller to review 1 decision"
        );
        let standing = |report: &Report| {
            let all = report
                .decisions
                .iter()
                .map(|judged| judged.standing.clone());
            all.collect::<Vec<_>>()
        };
        assert_eq!(standing(&report), [Standing::Waiting, Standing::Own]);
        let alone = judge(&found(vec![decision(1, "emily")]), &own, &settings(""));
        assert_eq!(alone.says(), "1 decision applies, made by Emily Carter");
        assert!(!alone.is_waiting());
    }

    #[test]
    fn a_newer_note_answers_once_the_change_is_open() {
        let settings = settings("");
        let old = |newer: Vec<Decision>, current: Vec<Decision>| Decisions {
            replaced: vec![replaced(decision(10, "emily"), newer)],
            ..found(current)
        };
        let after = OPENED as i64 + 1;

        // By whoever decided, on the same file or on none that changed.
        let mut elsewhere = decision(after, "emily");
        elsewhere.files.clear();
        for newer in [decision(after, "emily"), elsewhere] {
            let report = judge(&old(vec![newer.clone()], vec![newer]), &change(), &settings);
            assert_eq!(report.says(), "1 decision replaced by Emily Carter");
            let [judged] = &report.decisions[..] else {
                panic!("{:?}", report.decisions)
            };
            assert_eq!(judged.decision.note, 10);
            assert_eq!(judged.newer.as_ref().unwrap().1.note, after);
        }
        // By somebody else on the team.
        let josh = decision(after, "josh");
        let by_josh = old(vec![josh.clone()], vec![josh.clone()]);
        let said = says(&by_josh, &change(), &settings);
        assert_eq!(said, "1 decision replaced by Josh Miller");

        // Before it was opened nobody knew of the change, and the newer note is a
        // decision like any other.
        let early = decision(50, "josh");
        let gone = old(vec![early.clone()], vec![early]);
        let waits = "Waiting for Josh Miller to review 1 decision";
        assert_eq!(says(&gone, &change(), &settings), waits);
        let not_open = Change {
            opened: None,
            ..change()
        };
        assert_eq!(says(&by_josh, &not_open, &settings), waits);

        // Twice in a row it is still one decision, and one answer.
        let twice = [decision(after + 1, "emily"), decision(after, "emily")];
        let mut found = old(twice.to_vec(), vec![twice[0].clone()]);
        let first = replaced(twice[1].clone(), vec![twice[0].clone()]);
        found.replaced.push(first);
        let said = says(&found, &change(), &settings);
        assert_eq!(said, "1 decision replaced by Emily Carter");
    }

    #[test]
    fn whoever_opened_the_change_does_not_answer_for_somebody_else() {
        let settings = settings("");
        let by_josh = Change {
            author: Some("joshmiller".into()),
            ..change()
        };
        let emily = decision(10, "emily");
        let after = OPENED as i64 + 1;
        for at in [50, after] {
            let own = decision(at, "josh");
            let found = Decisions {
                replaced: vec![replaced(emily.clone(), vec![own.clone()])],
                ..found(vec![own])
            };
            let report = judge(&found, &by_josh, &settings);
            let waits = "Waiting for Emily Carter to review 1 decision";
            assert_eq!(report.says(), waits, "{at}");
            assert_eq!(report.decisions[0].newer.as_ref().unwrap().1.note, at);
            assert_eq!(report.decisions[1].standing, Standing::Own);
            let approved = Change {
                reviews: vec![review("emilycarter", Said::Approved)],
                ..by_josh.clone()
            };
            let said = says(&found, &approved, &settings);
            assert_eq!(said, "1 decision reviewed by Emily Carter");
        }
        // She answers over his note, and his own note over hers does nothing.
        let (his, hers) = (decision(50, "josh"), decision(after, "emily"));
        let answered = Decisions {
            replaced: vec![
                replaced(emily.clone(), vec![hers.clone(), his.clone()]),
                replaced(his.clone(), vec![hers.clone()]),
            ],
            ..found(vec![hers.clone()])
        };
        // His note was there before the change was opened, so the first word over
        // her decision was his.
        let report = judge(&answered, &by_josh, &settings);
        assert_eq!(report.says(), "1 decision replaced by Emily Carter");
        let last = decision(after + 1, "josh");
        let again = Decisions {
            replaced: vec![
                replaced(emily, vec![last.clone(), hers.clone()]),
                replaced(hers, vec![last.clone()]),
            ],
            ..found(vec![last])
        };
        let report = judge(&again, &by_josh, &settings);
        assert_eq!(
            report.says(),
            "Waiting for Emily Carter to review 1 decision"
        );
        assert_eq!(report.decisions[0].decision.note, after);
    }

    #[test]
    fn a_note_nobody_signed_is_shown_and_answers_nothing() {
        let settings = settings("");
        let report = judge(&found(vec![unsigned(5)]), &change(), &settings);
        assert_eq!(report.says(), "1 decision applies");
        let shown = Standing::Shown(Why::NotSigned);
        assert_eq!(report.decisions[0].standing, shown);
        let newer = unsigned(OPENED as i64 + 5);
        let over = Decisions {
            replaced: vec![replaced(decision(1, "emily"), vec![newer.clone()])],
            ..found(vec![newer])
        };
        let report = judge(&over, &change(), &settings);
        assert_eq!(
            report.says(),
            "Waiting for Emily Carter to review 1 decision"
        );
        assert_eq!(report.decisions[1].standing, shown);
    }

    /// An old note is said to replace another one after the change was opened. Its
    /// writer has not answered for it by that.
    #[test]
    fn declaring_that_an_older_note_holds_does_not_answer_for_its_writer() {
        let josh = decision(20, "josh");
        let mut old = replaced(decision(10, "emily"), vec![josh.clone()]);
        old.newer[0].said_by = Some("emily".into());
        old.newer[0].at = Some(OPENED + 1);
        let found = Decisions {
            replaced: vec![old],
            ..found(vec![josh])
        };
        let report = judge(&found, &change(), &settings(""));
        assert_eq!(
            report.says(),
            "Waiting for Josh Miller to review 1 decision"
        );
        let replaced = &report.decisions[1].standing;
        assert!(matches!(replaced, Standing::Replaced(who) if who.name == "Emily Carter"));
    }

    #[test]
    fn who_is_not_known_or_has_left_is_still_waited_for() {
        let unknown = judge(
            &found(vec![decision(1, "sarah-laptop")]),
            &change(),
            &settings(""),
        );
        assert_eq!(
            unknown.says(),
            "Waiting for sarah-laptop to review 1 decision"
        );
        assert_eq!(
            unknown.remarks,
            ["crag does not know who sarah-laptop is on GitHub. Add them to .crag/check.toml."]
        );
        assert!(!unknown.decisions[0].has_left);
        assert_eq!(unknown.waiting_for()[0].github, None);

        // One of her computers is out. She is not.
        let desktop = judge(
            &found(vec![decision(1, "emily-desktop")]),
            &change(),
            &settings(""),
        );
        assert!(!desktop.decisions[0].has_left);
        let mut left = found(vec![decision(1, "emily-desktop")]);
        left.members.remove("emily");
        let left = judge(&left, &change(), &settings("stand_in = ['joshmiller']"));
        assert_eq!(left.says(), "Waiting for Emily Carter to review 1 decision");
        assert!(left.decisions[0].has_left);
        assert_eq!(left.decisions[0].stand_in[0].name, "Josh Miller");
        let gone = judge(&found(vec![decision(1, "ben")]), &change(), &settings(""));
        assert!(gone.decisions[0].has_left && gone.is_waiting());
    }

    /// Anybody on GitHub can have the name that was guessed.
    #[test]
    fn a_guess_counts_for_nothing_until_somebody_confirms_it() {
        let guess = "[people.emily]\nname = 'Emily Carter'\nwriters = ['emily']\nguess = true";
        let guessed = Settings::read(guess).unwrap();
        let one = found(vec![decision(1, "emily")]);
        let approved = reviewed(&[("emily", Said::Approved)]);
        let report = judge(&one, &approved, &guessed);
        assert_eq!(report.says(), "Waiting for emily to review 1 decision");
        assert_eq!(
            report.remarks,
            [
                "crag only guesses that emily is emily on GitHub. If that is right, take the line \
              guess = true out of .crag/check.toml."
            ]
        );
        assert_eq!(report.waiting_for()[0].github, None);

        // Nor is it the word of whoever opened the change, or of somebody they are not.
        let own = Change {
            author: Some("emily".into()),
            ..change()
        };
        assert!(judge(&one, &own, &guessed).is_waiting());
        let newer = decision(OPENED as i64 + 1, "emily");
        let over_josh = Decisions {
            replaced: vec![replaced(decision(1, "josh"), vec![newer.clone()])],
            ..found(vec![newer])
        };
        let says_josh = says(&over_josh, &change(), &guessed);
        assert_eq!(
            says_josh,
            "Waiting for emily and josh to review 2 decisions"
        );

        for confirmed in ["", "guess = false"] {
            let settings = Settings::read(&guess.replace("guess = true", confirmed)).unwrap();
            let said = says(&one, &approved, &settings);
            assert_eq!(said, "1 decision reviewed by Emily Carter");
        }
        assert!(guessed.names("emily") && !guessed.names("josh"));
        let twice = Settings::read(&format!("{guess}\n[people.josh]\nwriters = ['emily']"));
        let twice = twice.unwrap_err();
        assert!(
            twice.contains("says that emily is emily and also josh"),
            "{twice}"
        );
        let twice = Settings::read(&format!("{guess}\n[people.EMILY]")).unwrap_err();
        assert!(twice.contains("twice. Keep one."), "{twice}");
    }

    #[test]
    fn only_the_subjects_a_repository_names_wait() {
        let mut other = decision(2, "josh");
        other.subject = Some("checkout.button".into());
        let mut none = decision(3, "josh");
        none.subject = None;
        let all = found(vec![decision(1, "emily"), other, none]);
        let waiting = |wait_for: &str| {
            let settings = settings("").clone();
            let read = Settings::read(&format!("[decisions]\nwait_for = {wait_for}")).unwrap();
            let wait_for = read.wait_for;
            let settings = Settings {
                wait_for,
                ..settings
            };
            let report = judge(&all, &change(), &settings);
            let waiting = report.waiting().map(|judged| judged.decision.note);
            let mut waiting: Vec<i64> = waiting.collect();
            waiting.sort_unstable();
            waiting
        };
        assert_eq!(waiting("['*']"), [1, 2, 3]);
        assert_eq!(waiting("['checkout.*']"), [1, 2]);
        assert_eq!(waiting("['Checkout.Tax']"), [1]);
        assert_eq!(waiting("['checkout']"), [] as [i64; 0]);
        assert_eq!(waiting("[]"), [] as [i64; 0]);
    }

    #[test]
    fn a_file_is_the_same_file_under_every_name_it_had() {
        let one = |named: NamedFile, changed: Changed| {
            let mut decision = decision(1, "emily");
            decision.files = vec![named];
            let files = vec![changed];
            let change = Change { files, ..change() };
            let mut report = judge(&found(vec![decision]), &change, &settings(""));
            let judged = report.decisions.pop()?;
            let touched = &judged.files[0];
            assert_eq!(judged.files.len(), 1);
            Some((touched.path.clone(), touched.named.clone(), touched.how))
        };
        let some = |path: &str, named: Option<&str>, how| {
            Some((path.to_string(), named.map(String::from), how))
        };
        use How::*;
        assert_eq!(
            one(file("a", None), modified("a")),
            some("a", None, Modified)
        );
        assert_eq!(one(file("a", None), modified("A")), None);
        assert_eq!(one(file("a", None), modified("b/a")), None);
        // Renamed by the change, and named by either name.
        let to_b = || renamed("a", "b");
        assert_eq!(one(file("a", None), to_b()), some("b", Some("a"), Renamed));
        assert_eq!(one(file("b", None), to_b()), some("b", None, Renamed));
        // Renamed since the note was saved, and by the change again.
        let was_x = || file("x", Some("a"));
        assert_eq!(one(was_x(), modified("a")), some("a", Some("x"), Modified));
        assert_eq!(one(was_x(), to_b()), some("b", Some("x"), Renamed));
        assert_eq!(one(file("x", Some("y")), modified("a")), None);
        // Renamed to `c` where the change goes, after it began.
        let there = || Changed {
            now: Some("c".into()),
            ..modified("a")
        };
        for named in ["a", "c"] {
            let other = (named != "a").then_some(named);
            assert_eq!(one(file(named, None), there()), some("a", other, Modified));
        }
        assert_eq!(
            one(file("x", Some("c")), there()),
            some("a", Some("x"), Modified)
        );
    }

    /// Josh has a second computer that nobody wrote down.
    #[test]
    fn a_writer_nobody_knows_could_be_whoever_opened_the_change() {
        let settings = settings("");
        let emily = decision(10, "emily");
        let after = OPENED as i64 + 1;
        let over = |old: &Decision, writer: &str| {
            let newer = decision(after, writer);
            Decisions {
                replaced: vec![replaced(old.clone(), vec![newer.clone()])],
                ..found(vec![newer])
            }
        };
        let report = judge(&over(&emily, "josh-work"), &change(), &settings);
        let waits = "Waiting for josh-work and Emily Carter to review 2 decisions";
        assert_eq!(report.says(), waits);
        assert_eq!(report.remarks.len(), 1, "{:?}", report.remarks);
        // Nobody said who opened it, so nobody can say that this is them.
        let author = None;
        let anybody = Change { author, ..change() };
        let said = says(&over(&emily, "josh-work"), &anybody, &settings);
        assert_eq!(said, "1 decision replaced by josh-work");
        // Whoever it is, they may replace what they decided.
        let own = over(&decision(10, "josh-work"), "josh-work");
        let said = says(&own, &change(), &settings);
        assert_eq!(said, "1 decision replaced by josh-work");
    }

    #[test]
    fn the_line_beside_the_check_reads_like_a_sentence() {
        let names = ["emily", "josh", "sarah-laptop"];
        let all = |count: usize| {
            let writers = names.iter().cycle().take(count).enumerate();
            let decisions = writers.map(|(at, writer)| decision(9 - at as i64, writer));
            found(decisions.collect())
        };
        let settings = settings("");
        let waits = |count| says(&all(count), &change(), &settings);
        let two = "Waiting for Emily Carter and Josh Miller to review 2 decisions";
        assert_eq!(waits(2), two);
        assert_eq!(
            waits(5),
            "Waiting for Emily Carter and 2 others to review 5 decisions"
        );
        let mut warned = judge(&all(1), &change(), &settings);
        warned.warn_only();
        assert_eq!(warned.says(), "1 decision applies, made by Emily Carter");
        assert!(!warned.is_waiting() && warned.waiting_for().is_empty());
        let mut warned = judge(&all(2), &change(), &settings);
        warned.warn_only();
        assert_eq!(
            warned.says(),
            "2 decisions apply, made by Emily Carter and Josh Miller"
        );
        let approved = reviewed(&[
            ("emilycarter", Said::Approved),
            ("joshmiller", Said::Approved),
        ]);
        assert_eq!(
            says(&all(2), &approved, &settings),
            "2 decisions reviewed by Emily Carter and Josh Miller"
        );
        let newer = decision(OPENED as i64 + 1, "josh");
        let mixed = Decisions {
            replaced: vec![replaced(decision(2, "josh"), vec![newer.clone()])],
            ..found(vec![decision(1, "emily"), newer])
        };
        assert_eq!(
            says(&mixed, &approved, &settings),
            "2 decisions answered by Emily Carter and Josh Miller"
        );

        // GitHub cuts it at 140 characters.
        let long = |of: &str| format!("{}\n{}", of.repeat(40), "\u{202e}x");
        let writers = [long("Emily "), long("Joshua ")];
        let decisions = (0..2000).map(|at| decision(at, &writers[at as usize % 2]));
        let said = says(&found(decisions.collect()), &change(), &settings);
        assert!(said.ends_with("to review 2,000 decisions"), "{said}");
        assert!(said.chars().count() <= 140 && !said.contains('\u{202e}'));
    }

    #[test]
    fn the_settings_say_what_is_wrong_with_them() {
        let why = |text: &str| Settings::read(text).unwrap_err();
        assert_eq!(Settings::read("").unwrap(), Settings::default());
        let twice = why("[people.emily]\nwriters = ['a']\n[people.josh]\nwriters = ['a']");
        assert_eq!(
            twice,
            ".crag/check.toml says that a is emily and also josh. Keep one."
        );
        let case = why("[people.Emily]\n[people.emily]");
        assert_eq!(case, ".crag/check.toml has emily twice. Keep one.");
        let typo = why("\n[people.emily]\nstandin = ['josh']");
        assert!(
            typo.starts_with("crag cannot read .crag/check.toml. Line 3. It says unknown field"),
            "{typo}"
        );
        assert!(why("stand_in = ").starts_with("crag cannot read"));
        let odd = [
            "[people.'@emily']",
            "[people.'NAME ON GITHUB']\nguess = true",
            "stand_in = ['Emily Carter']",
            "[people.josh]\nstand_in = ['-x']",
        ];
        for text in odd {
            let odd = why(text);
            assert!(odd.contains("\" where a name on GitHub belongs."), "{odd}");
        }
        for name in [
            "emilycarter",
            "Emily-Carter9",
            "emily_acme",
            "renovate[bot]",
        ] {
            assert!(is_github_name(name), "{name}");
        }
        assert!(why("[files]\nignore = ['']").contains("every file"));
        let star = why("[decisions]\nwait_for = ['a*b']");
        assert!(star.ends_with("A star can only be at the end."), "{star}");
        let read = Settings::read("[files]\nignore = ['**/*.lock']").unwrap();
        assert_eq!(read.ignore, ["**/*.lock"]);
        assert!(read.waits_for(None));
    }
}
