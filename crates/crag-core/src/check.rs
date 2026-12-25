//! What a change waits for: every rule of `crag check`, here once.
//!
//! A note about a file that changed is shown, and never holds anything up. Only one a
//! person marked with *ask me first* does, and it waits for that person. The check says
//! that they asked and what about. It never says whether the change fits a note:
//! nothing here reads the words of one.
//!
//! Only whoever asked answers, by approving the change or by asking no more, and
//! whoever the settings name to stand in. Nobody else is guessed, and nobody answers
//! for somebody else with a change they worked on. What is said on the subject since
//! answers nothing: agents save notes while they work.
//!
//! What comes in are the notes and the marks ([`crate::record::decisions`]), the files
//! that changed and who has approved, and the settings of the repository. Nothing here
//! opens a file, runs git, uses the network or looks at a clock.

use crate::record::{Asked, Called, Decision, Decisions, NamedFile};
use crate::words::{clip, many, printable, quote};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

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
    /// What the change leaves in it, as git names that. `None` for a file here that
    /// is not committed.
    pub id: Option<String>,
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
    /// When, in microseconds since the epoch. `None` when nobody says.
    pub at: Option<u64>,
    /// Why it counts for nothing, whatever it says.
    pub void: Option<Void>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Void {
    /// They have no access to the repository any more. Anybody can review where
    /// everybody can look, also whoever takes over a name that was given up.
    NoAccess,
    /// The change went into another branch when they looked, so that they were shown
    /// other files.
    OtherBranch,
}

#[derive(Debug, Clone, Default)]
pub struct Change {
    pub files: Vec<Changed>,
    /// Who opened it, by their name on GitHub.
    pub author: Option<String>,
    /// Who its commits are by, as their names on GitHub. An agent often opens a pull
    /// request with a name of its own.
    pub helped: Vec<String>,
    /// When the pull request was opened, in microseconds since the epoch. `None`
    /// while there is none.
    pub opened: Option<u64>,
    /// In the order they were given.
    pub reviews: Vec<Review>,
}

// --- The settings of a repository

/// Where a repository says who is who, from its top.
pub const SETTINGS: &str = ".crag/check.toml";

/// What [`SETTINGS`] says. Without the file nobody is known and nobody stands in. A
/// mark waits all the same.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    people: Vec<Person>,
    /// Those `crag check setup` guessed and nobody has confirmed. A guess could be
    /// anybody on GitHub, so nobody in here is known by it.
    guesses: Vec<Person>,
    /// Who may answer for anybody.
    stand_in: Vec<String>,
    /// Paths that never bring a note up, as git's path patterns.
    pub ignore: Vec<String>,
    /// What the core calls the person of a writer. It is only shown: a name there answers
    /// for nobody.
    called: BTreeMap<String, String>,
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

/// Whether GitHub could call somebody this. One that has another form, such as a
/// whole name or an `@` before it, would be waited for without end.
pub fn is_github_name(name: &str) -> bool {
    let person = name.strip_suffix("[bot]").unwrap_or(name);
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    (1..=39).contains(&person.len()) && person.chars().all(is_part) && !person.starts_with('-')
}

fn has(names: &[String], github: &str) -> bool {
    names.iter().any(|name| name.eq_ignore_ascii_case(github))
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
        Ok(settings)
    }

    fn person(&self, github: &str) -> Option<&Person> {
        self.people.iter().find(|person| person.is(github))
    }

    fn person_of(&self, writer: &str) -> Option<&Person> {
        self.people.iter().find(|person| person.wrote_as(writer))
    }

    fn guess_of(&self, writer: &str) -> Option<&Person> {
        self.guesses.iter().find(|person| person.wrote_as(writer))
    }

    /// Names the people of a core whom nothing in here does. The computer stands beside
    /// each: that is what goes under `writers`.
    pub fn call(&mut self, people: HashMap<String, Called>) {
        let shown = people.into_iter().map(|(label, called)| {
            let shown = match called.name == label {
                true => label.clone(),
                false => called.with(&label),
            };
            (label, shown)
        });
        self.called = shown.collect();
    }

    /// Who a writer is, by the name the settings give them or else by the one the
    /// owner of the core gave.
    pub fn who(&self, writer: &str) -> Who {
        if let Some(person) = self.person_of(writer) {
            return person.into();
        }
        let guess = self.guess_of(writer).map(|person| Guess {
            github: person.github.clone(),
            name: clip(&printable(&person.name), NAME_CHARS),
        });
        Who {
            guess,
            ..Who::new(self.called.get(writer).map_or(writer, |name| name), None)
        }
    }

    /// Whether the settings say who a writer is, if only as a guess.
    pub fn names(&self, writer: &str) -> bool {
        let who = self.who(writer);
        who.github.is_some() || who.guess.is_some()
    }

    /// Whether what somebody says about a change can count at all: a person in here, or
    /// somebody who stands in.
    pub fn can_answer(&self, github: &str) -> bool {
        self.person(github).is_some()
            || has(&self.stand_in, github)
            || self.people.iter().any(|p| has(&p.stand_in, github))
    }

    fn is_same_person(&self, one: &str, other: &str) -> bool {
        let both = self.person_of(one).zip(self.person_of(other));
        one == other || both.is_some_and(|(one, other)| one == other)
    }

    /// Whether nothing is left in the core of whoever a writer is. `members` are the
    /// writers that have not been removed.
    pub fn has_left(&self, writer: &str, members: &BTreeSet<String>) -> bool {
        match self.person_of(writer) {
            Some(person) => !person.writers.iter().any(|label| members.contains(label)),
            None => !members.contains(writer),
        }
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
    /// Who they are as far as it is only guessed. It counts for nothing.
    pub guess: Option<Guess>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Guess {
    pub github: String,
    pub name: String,
}

/// The longest name that is shown: the line beside a check names up to two people.
const NAME_CHARS: usize = 40;

/// How long GitHub lets the line beside a check be.
const SAYS_CHARS: usize = 140;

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

/// Where a change stands with somebody who asked to be asked first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nobody has answered yet.
    Waiting,
    /// Somebody approved the change: whoever asked, or somebody who stands in.
    Approved,
    /// Whoever asked opened the change.
    Own,
    /// Whoever asked has left the core, and nobody is named to answer in their place.
    Left,
    /// Whoever asked took that back while the change was open.
    TakenBack,
}

/// Something about files that changed, that somebody asked to be asked first about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Judged {
    pub asked: Asked,
    pub files: Vec<Touched>,
    /// Who asked.
    pub by: Who,
    /// None of the seats of whoever asked is left in the core.
    pub has_left: bool,
    pub state: State,
    /// Who approved, once somebody did.
    pub approved_by: Option<Who>,
    /// Whoever asked wants other changes first, and nobody answers in their place then.
    pub is_refused: bool,
    /// Who else may answer.
    pub stand_in: Vec<Who>,
    /// Who else the commits are by when whoever asked opened the change, as far as GitHub
    /// knows them. Nobody is asked about those.
    pub others: Vec<Who>,
    /// Who deleted the note, and when.
    pub deleted_by: Option<(Who, u64)>,
    /// Approvals that do not count for it.
    unseen: Vec<(Who, Unseen)>,
}

/// A note about files that changed. It holds nothing up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Noted {
    pub decision: Decision,
    pub files: Vec<Touched>,
    /// Who wrote it. `None` for a note that is not signed.
    pub by: Option<Who>,
}

/// Why an approval does not count.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Unseen {
    /// The version is not to be found.
    Gone,
    /// The version did not touch this file yet.
    Before(String),
    /// This file was changed again after it.
    Changed(String),
    /// They were asked for after it.
    Older,
    /// Whoever asked wants other changes first.
    Refused,
    /// It is of somebody who stands in, and the change is their own work.
    Own,
    Void(Void),
}

/// A file a note names and a change touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Touched {
    pub path: String,
    /// What the note calls it, when that is another name.
    pub named: Option<String>,
    pub how: How,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Those that wait come first, and of each kind the last to be asked for.
    pub asked: Vec<Judged>,
    /// The other notes about these files, the newest first.
    pub notes: Vec<Noted>,
    /// Whoever is waited for and cannot answer on GitHub, a sentence or two each.
    pub unknown: Vec<String>,
    /// What else is worth knowing, a sentence or two each.
    pub remarks: Vec<String>,
}

/// What is said when the record could not be read.
pub const UNREADABLE: &str = "crag could not read your team's notes";

impl Judged {
    /// Who is waited for: whoever asked, or once they left whoever is named to answer
    /// instead.
    pub fn whom(&self) -> Vec<&Who> {
        match self.has_left {
            true => self.stand_in.iter().collect(),
            false => vec![&self.by],
        }
    }

    /// Who can answer for it on GitHub.
    pub fn who_can(&self) -> Vec<&Who> {
        let is_there = |who: &&Who| who.github.is_some() && !self.has_left;
        let asker = Some(&self.by).filter(is_there);
        match self.is_refused {
            true => asker.into_iter().collect(),
            false => asker.into_iter().chain(&self.stand_in).collect(),
        }
    }

    /// Those of [`Judged::who_can`] to ask: whoever asked for it, or when they cannot
    /// answer everybody who may do it for them. Nobody once they asked for changes: the
    /// next step is somebody else's. Each comes with whether an approval of theirs is
    /// there that does not count.
    pub fn to_ask(&self) -> Vec<(&Who, bool)> {
        let who = match self.who_can()[..] {
            [first, ..] if *first == self.by => vec![first],
            ref all => all.to_vec(),
        };
        if self.state != State::Waiting || self.is_refused {
            return Vec::new();
        }
        let has_approved = |who: &Who| self.unseen.iter().any(|(unseen, _)| unseen == who);
        who.into_iter().map(|w| (w, has_approved(w))).collect()
    }
}

impl Report {
    pub fn waiting(&self) -> impl Iterator<Item = &Judged> {
        self.of(State::Waiting)
    }

    fn of(&self, state: State) -> impl Iterator<Item = &Judged> {
        self.asked
            .iter()
            .filter(move |judged| judged.state == state)
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting().next().is_some()
    }

    /// Whether nothing here is about the files that changed.
    pub fn is_empty(&self) -> bool {
        self.asked.is_empty() && self.notes.is_empty()
    }

    /// Whoever is waited for, each once.
    pub fn waiting_for(&self) -> Vec<&Who> {
        each_once(self.waiting().flat_map(Judged::whom))
    }

    /// Whether nobody who is waited for can answer on GitHub.
    pub fn nobody_can(&self) -> bool {
        self.is_waiting() && self.waiting().all(|judged| judged.who_can().is_empty())
    }

    /// The line beside the check. At most [`SAYS_CHARS`].
    pub fn says(&self) -> String {
        let by = |state| each_once(self.of(state).map(|judged| &judged.by));
        if self.is_waiting() {
            let whom = names(&self.waiting_for());
            return match self.waiting().all(|judged| judged.is_refused) {
                true => format!("{whom} asked for changes"),
                false => format!("Ask {whom} first"),
            };
        }
        let approved = || self.of(State::Approved);
        let who = each_once(approved().filter_map(|judged| judged.approved_by.as_ref()));
        if !who.is_empty() {
            return match (&who[..], &by(State::Approved)[..]) {
                ([who], [by]) if who != by => format!("{} approved for {}", who.name, by.name),
                _ => format!("{} approved", names(&who)),
            };
        }
        let left = by(State::Left);
        if !left.is_empty() {
            let have = match left.len() {
                1 => "The seat of",
                _ => "The seats of",
            };
            let has = if left.len() == 1 { "has" } else { "have" };
            return format!(
                "{have} {} {has} ended, and nobody is asked now",
                names(&left)
            );
        }
        let no_more = by(State::TakenBack);
        if !no_more.is_empty() {
            let ask = if no_more.len() == 1 { "asks" } else { "ask" };
            return format!("{} no longer {ask}", names(&no_more));
        }
        let own = by(State::Own);
        if !own.is_empty() {
            let others = each_once(self.of(State::Own).flat_map(|judged| &judged.others));
            let with = match others.is_empty() {
                true => String::new(),
                false => format!(", with commits by {}", names(&others)),
            };
            return clip(&format!("{} opened this{with}", names(&own)), SAYS_CHARS);
        }
        match self.notes.len() {
            0 => "No notes about these files".into(),
            count => format!("{} about these files", many(count, "note")),
        }
    }

    /// [`Report::says`] where people answer by their names on GitHub. When nobody can,
    /// it says why.
    pub fn says_on_github(&self) -> String {
        let says = self.says();
        if !self.nobody_can() {
            return says;
        }
        let who = match self.waiting_for().len() {
            1 => "that is",
            _ => "they are",
        };
        format!("{says}. crag does not know who {who} on GitHub")
    }
}

pub fn each_once<'a>(all: impl Iterator<Item = &'a Who>) -> Vec<&'a Who> {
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

/// Says where `change` stands with everybody who asked to be asked first about one of
/// its files, and which notes are about them.
pub fn judge(found: &Decisions, change: &Change, settings: &Settings) -> Report {
    let rules = Rules {
        found,
        change,
        settings,
        files: by_name(&change.files),
        any_case: by_any_case(&change.files),
    };
    let asked = found.asks.iter().filter_map(|mark| rules.judged(mark));
    let mut asked: Vec<Judged> = asked.collect();
    let shown = asked.iter().flat_map(|judged| &judged.asked.current);
    let shown: Vec<i64> = shown.map(|decision| decision.note).collect();
    let notes = found.notes.iter().filter_map(|decision| {
        // One that is shown with a mark that was taken back is not shown twice.
        if shown.contains(&decision.note) {
            return None;
        }
        let files = touched(&decision.files, &rules.files);
        (!files.is_empty()).then(|| Noted {
            decision: decision.clone(),
            files,
            by: decision.writer.as_deref().map(|by| settings.who(by)),
        })
    });
    let notes = notes.collect();
    // The order of the record stays where nothing tells two apart.
    asked.sort_by_key(|judged| judged.state != State::Waiting);
    Report {
        unknown: unknown(&asked),
        remarks: not_counted(&asked),
        asked,
        notes,
    }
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

/// The same by their names in lower case.
fn by_any_case(files: &[Changed]) -> HashMap<String, Vec<&Changed>> {
    let mut names: HashMap<String, Vec<&Changed>> = HashMap::new();
    for file in files {
        for name in file.names() {
            names.entry(name.to_lowercase()).or_default().push(file);
        }
    }
    names
}

/// The files of a change that somebody asked to be asked about. None is to be missed, so
/// one counts under every name it can have had since, and a new one that is called the same
/// but for upper and lower case counts too: on Windows and macOS the two are one file.
fn asked_about(asked: &Asked, files: &HashMap<String, Vec<&Changed>>) -> Vec<Touched> {
    let mut found: Vec<Touched> = Vec::new();
    for file in &asked.files {
        let since = file.now.iter().chain(&file.since);
        for name in std::iter::once(&file.path).chain(since) {
            for changed in files.get(&name.to_lowercase()).into_iter().flatten() {
                let is_new = matches!(changed.how, How::Added | How::Renamed);
                if is_new || changed.names().any(|known| known == name) {
                    touch(&mut found, file, changed);
                }
            }
        }
    }
    found
}

fn touch(found: &mut Vec<Touched>, file: &NamedFile, changed: &Changed) {
    if found.iter().all(|touched| touched.path != changed.path) {
        found.push(Touched {
            path: changed.path.clone(),
            named: (file.path != changed.path).then(|| file.path.clone()),
            how: changed.how,
        });
    }
}

/// The files both a note and a change are about. One that is renamed counts under every
/// name it had, whoever renamed it.
fn touched(named: &[NamedFile], files: &HashMap<&str, Vec<&Changed>>) -> Vec<Touched> {
    let mut found: Vec<Touched> = Vec::new();
    for file in named {
        for name in [Some(&file.path), file.now.as_ref()].into_iter().flatten() {
            for changed in files.get(name.as_str()).into_iter().flatten() {
                touch(&mut found, file, changed);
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
    any_case: HashMap<String, Vec<&'a Changed>>,
}

impl Rules<'_> {
    fn is_author(&self, github: &str) -> bool {
        let author = self.change.author.as_deref();
        author.is_some_and(|author| author.eq_ignore_ascii_case(github))
    }

    /// Whether the change is this person's own work, whoever opened it. What a commit
    /// says of who wrote it anybody can make up, so this only ever takes a word away
    /// from somebody.
    fn worked_on_it(&self, github: &str) -> bool {
        self.is_author(github) || has(&self.change.helped, github)
    }

    fn is_work_of(&self, who: &Who) -> bool {
        let github = who.github.as_deref();
        github.is_some_and(|github| self.worked_on_it(github))
    }

    fn is_by_author(&self, writer: &str) -> bool {
        let person = self.settings.person_of(writer);
        person.is_some_and(|person| self.is_author(&person.github))
    }

    /// Who else the commits are by than whoever opened the change. `web-flow` is what
    /// GitHub calls itself when somebody merges on the website.
    fn others(&self) -> Vec<Who> {
        let helped = self
            .change
            .helped
            .iter()
            .filter(|login| !self.is_author(login));
        let helped = helped.filter(|login| *login != "web-flow");
        let who = helped.map(|login| match self.settings.person(login) {
            Some(person) => person.into(),
            None => Who::new(login, Some(login)),
        });
        who.collect()
    }

    /// Where the change stands with one mark. `None` when that is about no file here, or
    /// was taken back before anybody could have waited for it.
    ///
    /// Whoever deletes a note takes nobody's mark off it, whoever they are: only the same
    /// person ends it that way, from whichever of their seats.
    fn judged(&self, asked: &Asked) -> Option<Judged> {
        let deleted_by = asked.deleted_by.as_ref();
        let files = asked_about(asked, &self.any_case);
        let is_ended =
            deleted_by.is_some_and(|(by, _)| self.settings.is_same_person(by, &asked.by));
        let was_open = |at: u64| self.change.opened.is_some_and(|opened| opened < at);
        if files.is_empty() || is_ended || asked.taken_back.is_some_and(|at| !was_open(at)) {
            return None;
        }
        let mut stand_in = self.named_for(&asked.by);
        stand_in.retain(|who| !self.is_work_of(who));
        let mut judged = Judged {
            asked: asked.clone(),
            files,
            by: self.settings.who(&asked.by),
            has_left: self.settings.has_left(&asked.by, &self.found.members),
            state: State::Waiting,
            approved_by: None,
            is_refused: false,
            stand_in,
            others: Vec::new(),
            deleted_by: deleted_by.map(|(by, at)| (self.settings.who(by), *at)),
            unseen: Vec::new(),
        };
        // The first of these that holds.
        judged.state = if self.is_by_author(&asked.by) && !judged.has_left {
            // Nobody can approve what they opened, so it would wait for ever.
            judged.others = self.others();
            State::Own
        } else if asked.taken_back.is_some() {
            State::TakenBack
        } else if judged.has_left && judged.stand_in.is_empty() {
            State::Left
        } else {
            judged.approved_by = self.approved(&mut judged);
            match judged.approved_by {
                Some(_) => State::Approved,
                None => State::Waiting,
            }
        };
        Some(judged)
    }

    /// Who is named to answer in the place of a writer: those named for that person,
    /// and those named for anybody. Nobody else is ever guessed. One whose own work the
    /// change is may not do it here.
    fn named_for(&self, writer: &str) -> Vec<Who> {
        let person = self.settings.person_of(writer);
        let own = person.map_or(&[][..], |person| &person.stand_in);
        let mut found: Vec<Who> = Vec::new();
        for github in own.iter().chain(&self.settings.stand_in) {
            let who = match self.settings.person(github) {
                Some(person) => person.into(),
                None => Who::new(github, Some(github)),
            };
            let is_same = |other: &str| other.eq_ignore_ascii_case(github);
            let is_asker = person.is_some_and(|person| is_same(&person.github));
            let is_named = |known: &Who| known.github.as_deref().is_some_and(is_same);
            if !is_asker && !found.iter().any(is_named) {
                found.push(who);
            }
        }
        found
    }

    /// Who approved the change. Whoever asked comes first, and when they want other changes
    /// nobody answers in their place.
    fn approved(&self, judged: &mut Judged) -> Option<Who> {
        let asker = (!judged.has_left).then(|| judged.by.clone());
        let last = asker.as_ref().and_then(|who| self.last_review(who));
        judged.is_refused = last.is_some_and(|review| {
            review.said == Said::Refused && review.void != Some(Void::NoAccess)
        });
        let asker = asker.iter().map(|who| (who, false));
        let others = judged.stand_in.iter().map(|who| (who, true));
        let mut unseen: Vec<(Who, Unseen)> = Vec::new();
        let mut found = None;
        for (who, stands_in) in asker.chain(others) {
            let review = self.last_review(who);
            let Some(review) = review.filter(|review| review.said == Said::Approved) else {
                continue;
            };
            match self.not_seen(review, judged, stands_in) {
                Some(why) => unseen.push((who.clone(), why)),
                None if judged.is_refused => unseen.push((who.clone(), Unseen::Refused)),
                None => {
                    found = Some(who.clone());
                    break;
                }
            }
        }
        if found.is_none() {
            let has_approved = |who: &Who| {
                let last = self.last_review(who);
                last.is_some_and(|review| review.said == Said::Approved)
            };
            let own = self.named_for(&judged.asked.by);
            let own = own.into_iter().filter(|who| self.is_work_of(who));
            unseen.extend(own.filter(has_approved).map(|who| (who, Unseen::Own)));
            judged.unseen = unseen;
        }
        found
    }

    /// Why an approval does not count. Nobody agrees to a change they were not shown, so
    /// every file the mark is about has to be what it was then, and none may be left out
    /// that was part of what they agreed to.
    fn not_seen(&self, review: &Review, judged: &Judged, stands_in: bool) -> Option<Unseen> {
        if let Some(void) = review.void {
            return Some(Unseen::Void(void));
        }
        // Whoever asked knows what they asked for. Somebody else cannot have answered for
        // what was not asked yet.
        let is_older = review.at.is_some_and(|at| at < judged.asked.at);
        if stands_in && is_older {
            return Some(Unseen::Older);
        }
        let (seen, were) = match &review.saw {
            Saw::This => return None,
            Saw::Unknown => return Some(Unseen::Gone),
            Saw::Files(files) => {
                let were = asked_about(&judged.asked, &by_any_case(files));
                (by_name(files), were)
            }
        };
        let is_about = |file: &&Changed| judged.files.iter().any(|t| t.path == file.path);
        let about: Vec<&Changed> = self.change.files.iter().filter(is_about).collect();
        let had = |file: &Changed| file.names().any(|name| seen.contains_key(name));
        let is_same = |file: &Changed| {
            let then = seen.get(file.path.as_str()).into_iter().flatten();
            let is_same = |then: &&Changed| then.path == file.path && then.id == file.id;
            file.id.is_some() && then.into_iter().any(is_same)
        };
        let is_left_out = |was: &&Touched| {
            let mut names = about.iter().flat_map(|file| file.names());
            names.all(|name| name != was.path)
        };
        let Some(other) = about.iter().find(|file| !is_same(file)) else {
            let left_out = were.iter().find(is_left_out);
            return left_out.map(|was| Unseen::Changed(was.path.clone()));
        };
        Some(match about.iter().any(|file| had(file)) {
            true => Unseen::Changed(other.path.clone()),
            false => Unseen::Before(other.path.clone()),
        })
    }

    fn last_review(&self, who: &Who) -> Option<&Review> {
        let github = who.github.as_deref()?;
        let is_theirs = |review: &&Review| review.by.eq_ignore_ascii_case(github);
        self.change.reviews.iter().rev().find(is_theirs)
    }
}

/// Everybody who is waited for and whom nobody can tell on GitHub, a sentence each.
fn unknown(asked: &[Judged]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let waiting = |judged: &&Judged| judged.state == State::Waiting;
    for judged in asked.iter().filter(waiting) {
        for who in judged.whom() {
            let name = &who.name;
            let says = match (&who.github, &who.guess) {
                (Some(_), _) => continue,
                (None, Some(guess)) => {
                    let whole = guess.name != *name && guess.name != guess.github;
                    let is = match whole {
                        true => format!("{}, who is {}", guess.name, guess.github),
                        false => guess.github.clone(),
                    };
                    format!(
                        "crag only guesses that {name} is {is} on GitHub. If that is right, take \
                         the line guess = true out of {SETTINGS}."
                    )
                }
                (None, None) => {
                    format!("crag does not know who {name} is on GitHub. Add them to {SETTINGS}.")
                }
            };
            if !found.contains(&says) {
                found.push(says);
            }
        }
    }
    found
}

/// Which approvals do not count and why, one for each person and reason. A change can
/// touch hundreds of files, and says so once.
fn not_counted(asked: &[Judged]) -> Vec<String> {
    type Reason = (Who, std::mem::Discriminant<Unseen>);
    let mut found: Vec<(Reason, &Judged, &Unseen, BTreeSet<&str>)> = Vec::new();
    let waiting = |judged: &&Judged| judged.state == State::Waiting;
    for judged in asked.iter().filter(waiting) {
        for (who, why) in &judged.unseen {
            let reason = (who.clone(), std::mem::discriminant(why));
            let at = found.iter().position(|(known, ..)| *known == reason);
            let at = at.unwrap_or_else(|| {
                found.push((reason, judged, why, BTreeSet::new()));
                found.len() - 1
            });
            if let Unseen::Before(path) | Unseen::Changed(path) = why {
                found[at].3.insert(path);
            }
        }
    }
    let said = found.iter().map(|((who, _), judged, why, paths)| {
        let name = &who.name;
        let by = &judged.by.name;
        let first = paths.first().map(|path| clip(&printable(path), 120));
        let first = first.unwrap_or_default();
        let files = match paths.len() {
            0 | 1 => first,
            n => format!("{first} and {}", many(n - 1, "more file")),
        };
        match why {
            Unseen::Gone => format!(
                "{name} approved a version that is gone, and crag cannot see what was in it. Ask \
                 them to approve again."
            ),
            Unseen::Before(_) => format!(
                "{name} approved before this change touched {files}. Ask them to approve again."
            ),
            Unseen::Changed(_) => {
                format!("{name} approved an earlier version of {files}. Ask them to approve again.")
            }
            Unseen::Older => {
                format!("{name} approved before {by} asked for this. Ask them to approve again.")
            }
            Unseen::Refused => {
                format!("{name} approved. That does not count while {by} asks for changes.")
            }
            Unseen::Own => format!(
                "{name} approved, but worked on this change. So that does not answer for anybody \
                 else."
            ),
            Unseen::Void(Void::OtherBranch) => format!(
                "{name} approved when this change went into another branch. Ask them to approve \
                 again."
            ),
            Unseen::Void(Void::NoAccess) => format!(
                "{name} approved, but may not write in this repository. So that does not count."
            ),
        }
    });
    said.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Id;

    /// The pull request was opened at this time in every test that has one.
    const OPENED: u64 = 100;

    const TOML: &str = r#"
        [people.emilycarter]
        name = "Emily Carter"
        writers = ["emily", "emily-desktop"]

        [people.JoshMiller]
        name = "Josh Miller"
        writers = ["josh"]

        [people.sarahjones]
        name = "Sarah Jones"
    "#;

    fn settings(more: &str) -> Settings {
        Settings::read(&format!("{more}\n{TOML}")).unwrap()
    }

    /// A signed note about `total.ts`. Its number says when it was signed too.
    fn note(at: i64, writer: &str) -> Decision {
        Decision {
            note: at,
            entry: Some(Id([at as u8; 32])),
            subject: Some("checkout.tax".into()),
            headline: Some("Prices include tax".into()),
            files: vec![file("total.ts", None)],
            writer: Some(writer.into()),
            saved_at: Some(at as u64),
            ..Decision::default()
        }
    }

    /// A note this person wrote and marked.
    fn asked(at: i64, by: &str) -> Asked {
        let marked = note(at, by);
        Asked {
            by: by.into(),
            at: at as u64,
            files: marked.files.clone(),
            current: vec![marked.clone()],
            marked,
            ..Asked::default()
        }
    }

    /// Emily's mark on a note that somebody deleted since. What it was about it still has.
    fn deleted(by: &str) -> Asked {
        Asked {
            deleted_by: Some((by.into(), OPENED + 1)),
            current: Vec::new(),
            marked: Decision::default(),
            ..asked(10, "emily")
        }
    }

    fn file(path: &str, now: Option<&str>) -> NamedFile {
        NamedFile {
            path: path.into(),
            now: now.map(String::from),
            ..NamedFile::default()
        }
    }

    fn found(asks: Vec<Asked>) -> Decisions {
        Decisions {
            asks,
            members: ["emily", "josh", "sarah-laptop"].map(String::from).into(),
            ..Decisions::default()
        }
    }

    fn modified(path: &str) -> Changed {
        Changed {
            path: path.into(),
            was: None,
            how: How::Modified,
            now: None,
            id: Some(format!("what {path} has")),
        }
    }

    fn renamed(was: &str, path: &str) -> Changed {
        Changed {
            path: path.into(),
            was: Some(was.into()),
            how: How::Renamed,
            now: None,
            id: Some(format!("what {was} has")),
        }
    }

    fn change() -> Change {
        Change {
            files: vec![modified("total.ts")],
            author: Some("sarahjones".into()),
            helped: Vec::new(),
            opened: Some(OPENED),
            reviews: Vec::new(),
        }
    }

    fn opened_by(author: &str) -> Change {
        Change {
            author: Some(author.into()),
            ..change()
        }
    }

    fn review(by: &str, said: Said) -> Review {
        Review {
            by: by.into(),
            said,
            saw: Saw::This,
            at: None,
            void: None,
        }
    }

    fn reviewed(reviews: &[(&str, Said)]) -> Change {
        Change {
            reviews: reviews.iter().map(|(by, said)| review(by, *said)).collect(),
            ..change()
        }
    }

    /// One approval by somebody, with everything that is known about it.
    fn one(by: &str, about: impl FnOnce(&mut Review)) -> Change {
        let mut review = review(by, Said::Approved);
        about(&mut review);
        Change {
            reviews: vec![review],
            ..change()
        }
    }

    fn says(found: &Decisions, change: &Change, settings: &Settings) -> String {
        judge(found, change, settings).says()
    }

    /// Whoever wrote them, whoever changes the file, and whatever anybody says about the
    /// change.
    #[test]
    fn a_note_nobody_marked_never_holds_anything_up() {
        let mut unsigned = note(3, "");
        (unsigned.entry, unsigned.writer) = (None, None);
        let mut all = found(Vec::new());
        all.notes = vec![unsigned, note(2, "ben"), note(1, "emily")];
        let refused = reviewed(&[("emilycarter", Said::Refused)]);
        for change in [change(), refused, opened_by("joshmiller")] {
            for settings in [settings(""), Settings::default()] {
                let report = judge(&all, &change, &settings);
                assert!(!report.is_waiting() && report.asked.is_empty());
                assert_eq!(report.says_on_github(), "3 notes about these files");
                assert_eq!((report.unknown, report.remarks), (vec![], vec![]));
                assert_eq!(report.notes.len(), 3);
            }
        }
        all.notes.truncate(1);
        let elsewhere = Change {
            files: vec![modified("other.ts")],
            ..change()
        };
        let one = says(&all, &change(), &settings(""));
        assert_eq!(one, "1 note about these files");
        let none = says(&all, &elsewhere, &settings(""));
        assert_eq!(none, "No notes about these files");
    }

    #[test]
    fn a_marked_note_waits_for_whoever_marked_it_and_for_nobody_else() {
        use Said::*;
        let one = found(vec![asked(1, "emily")]);
        let says = |reviews: &[_]| says(&one, &reviewed(reviews), &settings(""));
        let (waits, passes) = ("Ask Emily Carter first", "Emily Carter approved");
        assert_eq!(says(&[]), waits);
        assert_eq!(says(&[("emilycarter", Approved)]), passes);
        assert_eq!(says(&[("EmilyCarter", Approved)]), passes);
        assert_eq!(says(&[("JoshMiller", Approved)]), waits);
        // Their last word is the one that counts.
        let refuses = "Emily Carter asked for changes";
        for (last, now) in [(Refused, refuses), (Dismissed, waits)] {
            let then = [("emilycarter", Approved), ("emilycarter", last)];
            assert_eq!(says(&then), now);
            let back = [("emilycarter", last), ("emilycarter", Approved)];
            assert_eq!(says(&back), passes);
        }
        let other = [("emilycarter", Approved), ("joshmiller", Refused)];
        assert_eq!(says(&other), passes);
        let nothing = Change {
            files: vec![modified("other.ts")],
            ..change()
        };
        let report = judge(&one, &nothing, &settings(""));
        assert_eq!(report.says(), "No notes about these files");
        assert!(!report.is_waiting() && report.is_empty());
    }

    /// The mark waits for whoever set it, also on a note of somebody else.
    #[test]
    fn it_is_whoever_marked_it_and_not_whoever_wrote_it() {
        let mut mark = asked(1, "josh");
        mark.by = "emily".into();
        let one = found(vec![mark]);
        assert_eq!(
            says(&one, &change(), &settings("")),
            "Ask Emily Carter first"
        );
        let by_josh = opened_by("joshmiller");
        assert_eq!(
            says(&one, &by_josh, &settings("")),
            "Ask Emily Carter first"
        );
        let both = found(vec![asked(2, "josh"), asked(1, "emily")]);
        let two = "Ask Josh Miller and Emily Carter first";
        assert_eq!(says(&both, &change(), &settings("")), two);
        let half = reviewed(&[("joshmiller", Said::Approved)]);
        assert_eq!(says(&both, &half, &settings("")), "Ask Emily Carter first");
    }

    /// Without the settings nobody is known, and a mark waits all the same.
    #[test]
    fn a_mark_waits_where_nobody_said_who_is_who() {
        let one = found(vec![asked(1, "emily")]);
        let approved = reviewed(&[("emilycarter", Said::Approved)]);
        let report = judge(&one, &approved, &Settings::default());
        assert!(report.is_waiting() && report.nobody_can());
        assert_eq!(
            report.says_on_github(),
            "Ask emily first. crag does not know who that is on GitHub"
        );
        assert_eq!(
            report.unknown,
            ["crag does not know who emily is on GitHub. Add them to .crag/check.toml."]
        );
        let two = found(vec![asked(1, "emily"), asked(1, "josh")]);
        assert_eq!(
            judge(&two, &change(), &Settings::default()).says_on_github(),
            "Ask emily and josh first. crag does not know who they are on GitHub"
        );
    }

    #[test]
    fn nobody_stands_in_who_is_not_named() {
        use Said::*;
        let one = found(vec![asked(1, "emily")]);
        let josh = &[("joshmiller", Approved)][..];
        let waits = "Ask Emily Carter first";
        let passes = "Josh Miller approved for Emily Carter";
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
            let report = judge(&one, &reviewed(&both), &settings);
            assert_eq!(report.says(), "Emily Carter asked for changes");
            let says_why =
                "Josh Miller approved. That does not count while Emily Carter asks for changes.";
            assert_eq!(report.remarks, [says_why]);
            let can = report.asked[0].who_can();
            assert_eq!(
                can.iter().map(|who| &*who.name).collect::<Vec<_>>(),
                ["Emily Carter"]
            );
            assert_eq!(report.asked[0].to_ask(), []);
            let back = [("emilycarter", Dismissed), ("joshmiller", Approved)];
            assert_eq!(says(&one, &reviewed(&back), &settings), passes);
            // Whoever opened the change does not approve it for somebody.
            let own = Change {
                author: Some("joshmiller".into()),
                ..reviewed(josh)
            };
            assert_eq!(says(&one, &own, &settings), waits);
            assert_eq!(judge(&one, &own, &settings).asked[0].stand_in, []);
        }
        assert_eq!(says(&one, &reviewed(josh), &settings("")), waits);
        // Somebody who never saved a note needs no entry of their own.
        let guest = settings("stand_in = ['ashleybrown']");
        let approved = reviewed(&[("ashleybrown", Approved)]);
        let said = says(&one, &approved, &guest);
        assert_eq!(said, "ashleybrown approved for Emily Carter");
    }

    #[test]
    fn an_approval_counts_once_the_change_had_touched_the_file() {
        let saw = |saw| {
            let change = one("emilycarter", |review| review.saw = saw);
            let report = judge(&found(vec![asked(1, "emily")]), &change, &settings(""));
            (report.is_waiting(), report.remarks)
        };
        assert_eq!(saw(Saw::This), (false, vec![]));
        let had = vec![modified("a.ts"), modified("total.ts")];
        assert_eq!(saw(Saw::Files(had)), (false, vec![]));
        // It was called otherwise in the version she saw, or had something else in it.
        let changed = "Emily Carter approved an earlier version of total.ts. Ask them to approve \
                       again.";
        let moved = vec![renamed("total.ts", "b.ts")];
        assert_eq!(saw(Saw::Files(moved)), (true, vec![changed.into()]));
        for id in [Some("something else".into()), None] {
            let other = Changed {
                id,
                ..modified("total.ts")
            };
            assert_eq!(saw(Saw::Files(vec![other])), (true, vec![changed.into()]));
        }
        let too_early = "Emily Carter approved before this change touched total.ts. Ask them to \
                         approve again.";
        let without = vec![modified("a.ts")];
        assert_eq!(saw(Saw::Files(without)), (true, vec![too_early.into()]));
        let (waits, remarks) = saw(Saw::Unknown);
        assert!(waits && remarks[0].starts_with("Emily Carter approved a version that is gone"));
    }

    #[test]
    fn nobody_waits_for_whoever_opened_the_change() {
        let both = found(vec![asked(1, "emily-desktop"), asked(2, "josh")]);
        let own = opened_by("EmilyCarter");
        let report = judge(&both, &own, &settings(""));
        assert_eq!(report.says(), "Ask Josh Miller first");
        let states: Vec<State> = report.asked.iter().map(|judged| judged.state).collect();
        assert_eq!(states, [State::Waiting, State::Own]);
        let one = found(vec![asked(1, "emily")]);
        let alone = judge(&one, &own, &settings(""));
        assert_eq!(alone.says(), "Emily Carter opened this");
        assert!(!alone.is_waiting());
        // Somebody can push to her branch, and she is not asked about that. So it is said.
        let helped = |all: &[&str]| Change {
            helped: all.iter().map(|login| login.to_string()).collect(),
            ..own.clone()
        };
        let mixed = helped(&["emilycarter", "web-flow", "JoshMiller", "ashleybrown"]);
        let says = "Emily Carter opened this, with commits by Josh Miller and ashleybrown";
        assert_eq!(judge(&one, &mixed, &settings("")).says(), says);
        let hers = helped(&["EmilyCarter", "web-flow"]);
        let says = "Emily Carter opened this";
        assert_eq!(judge(&one, &hers, &settings("")).says(), says);
    }

    /// Whatever was said on the subject since is in `current`, and answers nothing: not
    /// her own newer note either, since she may still want to be asked.
    #[test]
    fn a_newer_note_answers_nothing() {
        for writer in ["josh", "emily"] {
            let mut mark = asked(10, "emily");
            mark.current = vec![note(OPENED as i64 + 1, writer)];
            let report = judge(&found(vec![mark]), &change(), &settings(""));
            assert_eq!(report.says(), "Ask Emily Carter first");
        }
    }

    #[test]
    fn whoever_takes_it_back_is_not_waited_for() {
        let mut back = asked(10, "emily");
        back.taken_back = Some(OPENED + 1);
        let one = found(vec![back.clone()]);
        let report = judge(&one, &change(), &settings(""));
        assert_eq!(report.says(), "Emily Carter no longer asks");
        assert!(!report.is_waiting());
        assert_eq!(report.asked[0].to_ask(), []);
        // Nobody ever waited for it here.
        back.taken_back = Some(OPENED - 1);
        let mut before = found(vec![back]);
        before.notes = vec![note(10, "emily")];
        let nothing = "1 note about these files";
        assert_eq!(says(&before, &change(), &settings("")), nothing);
        let not_open = Change {
            opened: None,
            ..change()
        };
        assert_eq!(
            says(&one, &not_open, &settings("")),
            "No notes about these files"
        );
        let own = says(&one, &opened_by("emilycarter"), &settings(""));
        assert_eq!(own, "Emily Carter opened this");
    }

    #[test]
    fn whoever_left_is_answered_for_by_who_is_named_or_by_nobody() {
        // One of her computers is out. She is not.
        let desktop = found(vec![asked(1, "emily-desktop")]);
        assert!(!judge(&desktop, &change(), &settings("")).asked[0].has_left);
        let mut left = desktop;
        left.members.remove("emily");
        let report = judge(&left, &change(), &settings("stand_in = ['joshmiller']"));
        assert_eq!(report.says_on_github(), "Ask Josh Miller first");
        assert!(report.asked[0].has_left);
        assert_eq!(report.asked[0].to_ask()[0].0.name, "Josh Miller");
        // Neither an approval of hers nor a change of her own counts for anything.
        let approved = reviewed(&[("emilycarter", Said::Approved)]);
        let stands_in = settings("stand_in = ['joshmiller']");
        for change in [&approved, &opened_by("emilycarter")] {
            assert_eq!(says(&left, change, &stands_in), "Ask Josh Miller first");
        }
        // What she asked for is not in the way of whoever stands in.
        let both = [
            ("emilycarter", Said::Refused),
            ("joshmiller", Said::Approved),
        ];
        let said = says(&left, &reviewed(&both), &stands_in);
        assert_eq!(said, "Josh Miller approved for Emily Carter");

        let report = judge(&left, &change(), &settings(""));
        assert!(!report.is_waiting());
        assert_eq!(report.asked[0].state, State::Left);
        assert_eq!(
            report.says_on_github(),
            "The seat of Emily Carter has ended, and nobody is asked now"
        );
        let gone = judge(
            &found(vec![asked(1, "ben")]),
            &change(),
            &Settings::default(),
        );
        assert_eq!(
            gone.says(),
            "The seat of ben has ended, and nobody is asked now"
        );
    }

    /// Anybody on GitHub can have the name that was guessed.
    #[test]
    fn a_guess_counts_for_nothing_until_somebody_confirms_it() {
        let guess = "[people.emily]\nname = 'Emily Carter'\nwriters = ['emily']\nguess = true";
        let guessed = Settings::read(guess).unwrap();
        let one = found(vec![asked(1, "emily")]);
        let approved = reviewed(&[("emily", Said::Approved)]);
        let report = judge(&one, &approved, &guessed);
        assert_eq!(report.says(), "Ask emily first");
        assert_eq!(
            report.unknown,
            [
                "crag only guesses that emily is Emily Carter, who is emily on GitHub. If that is \
                 right, take the line guess = true out of .crag/check.toml."
            ]
        );
        assert_eq!(report.waiting_for()[0].github, None);
        // Nor is it the word of whoever opened the change.
        assert!(judge(&one, &opened_by("emily"), &guessed).is_waiting());

        for confirmed in ["", "guess = false"] {
            let settings = Settings::read(&guess.replace("guess = true", confirmed)).unwrap();
            assert_eq!(says(&one, &approved, &settings), "Emily Carter approved");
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
    fn a_file_is_the_same_file_under_every_name_it_had() {
        let one = |named: NamedFile, changed: Changed| {
            let mut mark = asked(1, "emily");
            mark.files = vec![named];
            let files = vec![changed];
            let change = Change { files, ..change() };
            let mut report = judge(&found(vec![mark]), &change, &settings(""));
            let judged = report.asked.pop()?;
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

    #[test]
    fn the_line_beside_the_check_reads_like_a_sentence() {
        let writers = ["emily", "josh", "sarah-laptop"];
        let all = |count: usize| {
            let writers = writers.iter().cycle().take(count).enumerate();
            let asks = writers.map(|(at, writer)| asked(9 - at as i64, writer));
            found(asks.collect())
        };
        let settings = settings("");
        let waits = |count| says(&all(count), &change(), &settings);
        assert_eq!(waits(2), "Ask Emily Carter and Josh Miller first");
        assert_eq!(waits(5), "Ask Emily Carter and 2 others first");
        let approved = reviewed(&[
            ("emilycarter", Said::Approved),
            ("joshmiller", Said::Approved),
        ]);
        let both = says(&all(2), &approved, &settings);
        assert_eq!(both, "Emily Carter and Josh Miller approved");

        // GitHub cuts it at 140 characters.
        let long = |of: &str| format!("{}\n{}", of.repeat(40), "\u{202e}x");
        let writers = [long("Emily "), long("Joshua ")];
        let asks = (0..2000).map(|at| asked(at, &writers[at as usize % 2]));
        let mut many = found(asks.collect());
        many.members.extend(writers.clone());
        let said = judge(&many, &change(), &settings).says_on_github();
        assert!(said.ends_with("who they are on GitHub"), "{said}");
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
        let read = Settings::read("[files]\nignore = ['**/*.lock']").unwrap();
        assert_eq!(read.ignore, ["**/*.lock"]);
    }

    #[test]
    fn an_approval_counts_for_every_file_of_the_note_or_not_at_all() {
        let mut both = asked(1, "emily");
        both.files.push(file("other.ts", None));
        let seen = |files: &[&str]| {
            let files = files.iter().map(|path| modified(path)).collect();
            let change = Change {
                files: vec![modified("total.ts"), modified("other.ts"), modified("c.ts")],
                ..one("emilycarter", |review| review.saw = Saw::Files(files))
            };
            let report = judge(&found(vec![both.clone()]), &change, &settings(""));
            (report.is_waiting(), report.remarks)
        };
        assert_eq!(seen(&["other.ts", "total.ts"]), (false, vec![]));
        let half = "Emily Carter approved an earlier version of total.ts. Ask them to approve \
                    again.";
        assert_eq!(seen(&["other.ts"]), (true, vec![half.into()]));
        // A file the note is not about may be another one by now.
        assert!(!seen(&["other.ts", "total.ts", "d.ts"]).0);
    }

    /// Whoever puts one of them back as it was leaves the other half of what was agreed to.
    #[test]
    fn an_approval_ends_when_part_of_it_is_taken_out_again() {
        let files = vec![file("total.ts", None), file("tax.ts", None)];
        let marked = found(vec![Asked {
            files,
            ..asked(1, "emily")
        }]);
        let both = vec![modified("total.ts"), modified("tax.ts")];
        let more = [modified("total.ts"), modified("other.ts")];
        let change = |files: &[Changed], saw: &[Changed]| Change {
            files: files.to_vec(),
            ..one("emilycarter", |review| {
                review.saw = Saw::Files(saw.to_vec())
            })
        };
        let is_waiting = |change: &Change| judge(&marked, change, &settings("")).is_waiting();
        assert!(!is_waiting(&change(&both, &both)));
        assert!(is_waiting(&change(&both[..1], &both)));
        // What the note is not about may come and go.
        assert!(!is_waiting(&change(&both[..1], &more[..])));
    }

    /// On Windows and macOS the two are one file.
    #[test]
    fn a_second_file_that_differs_only_in_case_is_asked_about() {
        let marked = found(vec![Asked {
            files: vec![file("src/Auth.rs", None)],
            ..asked(1, "emily")
        }]);
        let added = Changed {
            how: How::Added,
            ..modified("src/auth.rs")
        };
        let change = Change {
            files: vec![added],
            ..change()
        };
        let report = judge(&marked, &change, &settings(""));
        assert!(report.is_waiting());
        assert_eq!(report.asked[0].files[0].path, "src/auth.rs");
    }

    #[test]
    fn an_approval_that_does_not_count_says_why() {
        let one_of = |by: &str, void: Void| {
            let change = one(by, |review| review.void = Some(void));
            judge(&found(vec![asked(1, "emily")]), &change, &settings(""))
        };
        let gone = one_of("emilycarter", Void::NoAccess);
        assert_eq!(gone.says(), "Ask Emily Carter first");
        let why = "Emily Carter approved, but may not write in this repository. So that does not \
                   count.";
        assert_eq!(gone.remarks, [why]);
        let elsewhere = one_of("emilycarter", Void::OtherBranch).remarks;
        assert!(elsewhere[0].contains("when this change went into another branch"));
        // Asking for changes from outside holds nothing back either.
        let mut refused = one("emilycarter", |review| review.said = Said::Refused);
        refused.reviews[0].void = Some(Void::NoAccess);
        let report = judge(&found(vec![asked(1, "emily")]), &refused, &settings(""));
        assert!(!report.asked[0].is_refused);
    }

    /// Whoever asked knows what they asked for. Somebody else answers for what was there
    /// when they looked.
    #[test]
    fn somebody_who_stands_in_has_not_answered_for_what_was_asked_later() {
        let settings = settings("stand_in = ['joshmiller']");
        let late = found(vec![asked(50, "emily")]);
        let at = |by: &str, at: u64| judge(&late, &one(by, |r| r.at = Some(at)), &settings);
        let early = at("joshmiller", 40);
        assert!(early.is_waiting());
        let why =
            "Josh Miller approved before Emily Carter asked for this. Ask them to approve again.";
        assert_eq!(early.remarks, [why]);
        assert!(!at("joshmiller", 60).is_waiting());
        assert!(!at("emilycarter", 40).is_waiting());
    }

    /// An agent opens the pull request, and what it does is Josh's work.
    #[test]
    fn a_change_is_the_work_of_whoever_wrote_it_and_not_only_of_whoever_opened_it() {
        let settings = settings("stand_in = ['joshmiller']");
        let approved = |by: &str, helped: &str| Change {
            author: Some("acme-agent[bot]".into()),
            helped: vec![helped.into()],
            ..reviewed(&[(by, Said::Approved)])
        };
        let one = found(vec![asked(1, "emily")]);
        let waits = "Ask Emily Carter first";
        let report = judge(&one, &approved("joshmiller", "JoshMiller"), &settings);
        assert_eq!(report.says(), waits);
        let own = "Josh Miller approved, but worked on this change. So that does not answer for \
                   anybody else.";
        assert_eq!(report.remarks, [own]);
        let passes = "Josh Miller approved for Emily Carter";
        let by_others = approved("joshmiller", "ashleybrown");
        assert_eq!(says(&one, &by_others, &settings), passes);
        // A commit can name anybody. That takes nothing from whoever asked, and gives them
        // nothing.
        let hers = approved("emilycarter", "emilycarter");
        assert_eq!(says(&one, &hers, &settings), "Emily Carter approved");
        let named = approved("ashleybrown", "emilycarter");
        assert_eq!(says(&one, &named, &settings), waits);
    }

    /// Any writer can delete any note. That ends nobody's mark but their own, whoever they
    /// are and whether or not anybody said who that is.
    #[test]
    fn a_marked_note_that_somebody_deleted_waits_as_before() {
        let gone = |by: &str| found(vec![deleted(by)]);
        let waits = "Ask Emily Carter first";
        for by in ["josh", "nobody-named-this-one"] {
            for author in ["joshmiller", "sarahjones", "acme-agent[bot]"] {
                let report = judge(&gone(by), &opened_by(author), &settings(""));
                assert_eq!(report.says(), waits, "{by} {author}");
                assert_eq!(report.asked[0].files[0].path, "total.ts");
            }
        }
        let report = judge(&gone("josh"), &change(), &settings(""));
        let (who, _) = report.asked[0].deleted_by.as_ref().unwrap();
        assert_eq!(who.name, "Josh Miller");
        let approved = reviewed(&[("emilycarter", Said::Approved)]);
        let said = says(&gone("josh"), &approved, &settings(""));
        assert_eq!(said, "Emily Carter approved");
        // It is about its own files, also for whoever deleted it.
        let elsewhere = Change {
            files: vec![modified("docs/new.md")],
            ..opened_by("joshmiller")
        };
        let report = judge(&gone("josh"), &elsewhere, &settings(""));
        assert_eq!(report.says(), "No notes about these files");
        assert_eq!(report.remarks, [] as [&str; 0]);
        // She deleted it herself, on another computer of hers.
        let own = judge(&gone("emily-desktop"), &change(), &settings(""));
        assert_eq!((own.asked, own.remarks), (vec![], vec![]));
    }

    #[test]
    fn hundreds_of_files_are_one_remark() {
        let paths: Vec<String> = (0..300).map(|n| format!("{n}.ts")).collect();
        let asks = paths.iter().enumerate().map(|(n, path)| Asked {
            files: vec![file(path, None)],
            ..asked(n as i64, "emily")
        });
        let change = Change {
            files: paths.iter().map(|path| modified(path)).collect(),
            ..one("emilycarter", |r| {
                r.saw = Saw::Files(vec![modified("a.ts")])
            })
        };
        let report = judge(&found(asks.collect()), &change, &settings(""));
        let says = "Emily Carter approved before this change touched 0.ts and 299 more files. Ask \
                    them to approve again.";
        assert_eq!(report.remarks, [says]);
    }
}
