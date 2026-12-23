//! What crag asks a person once, and what was answered, in one file:
//! `~/.crag/answers.toml`.
//!
//! A question is open until somebody answers it. Nobody at a terminal, an empty
//! line or a closed window is no answer. An answer given anywhere closes the
//! question everywhere, and a no stays a no until the person asks again.
//!
//! crag cannot see a person. It knows whether a yes was typed at a terminal
//! where no agent runs, or came from an agent that says it asked. So the file
//! keeps who gave each answer ([`Answer::by`]).

use crate::store::stamp::utcnow_iso;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

/// One thing crag asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    /// Bring in the sessions from before crag.
    History,
    /// Let each tool read its own recent sessions once and write the first
    /// notes.
    FirstNotes,
}

impl Question {
    pub const ALL: [Question; 2] = [Question::History, Question::FirstNotes];

    /// As a command and the file spell it.
    pub fn name(self) -> &'static str {
        match self {
            Question::History => "history",
            Question::FirstNotes => "first-notes",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Open,
    Yes,
    No,
}

/// Who gave an answer, when crag was told by a flag of its own command.
pub const BY_FLAG: &str = "flag";
/// Who gave an answer typed at a terminal where no agent runs.
pub const BY_PERSON: &str = "person at a terminal";
/// Who gave an answer where nothing says which tool, or whether one, ran the
/// command: some tools do not name themselves in the shell they run.
pub const BY_UNKNOWN: &str = "not known";

/// An answer, when it was given and by whom.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub yes: bool,
    #[serde(default)]
    pub at: String,
    /// [`BY_PERSON`], [`BY_FLAG`], [`BY_UNKNOWN`], or `Codex for the person`.
    #[serde(default)]
    pub by: String,
}

impl Answer {
    pub fn now(yes: bool, by: &str) -> Self {
        Answer {
            yes,
            at: utcnow_iso(),
            by: by.into(),
        }
    }
}

/// The answer about the first notes. A yes is about the tools the question
/// named, a no about every tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirstNotes {
    #[serde(flatten)]
    pub answer: Answer,
    #[serde(default)]
    pub tools: Vec<String>,
    /// By tool, the tokens the person was told it can take at most. When it has
    /// come to much more since, they are asked again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub told: BTreeMap<String, u64>,
}

/// A question that was put and not answered yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Put {
    pub at: String,
    /// The tools it named: what a yes is a yes to.
    pub tools: Vec<String>,
    /// And what each was said to take, for the first notes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub told: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Answers {
    /// By tool. One that is found later is asked about once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    history: Option<BTreeMap<String, Answer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_notes: Option<FirstNotes>,
    /// By the tool that reads, the other tools whose sessions a person at a
    /// terminal let it read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub may_read: BTreeMap<String, BTreeMap<String, Answer>>,
    /// The tools whose name was typed at a terminal: a shell that names no tool may
    /// call itself this one and is given its sessions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unnamed: BTreeMap<String, Answer>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    put: BTreeMap<String, Put>,
}

fn file(home: &Path) -> PathBuf {
    home.join("answers.toml")
}

/// What was answered on this computer. `home` is crag's own folder. A file
/// that cannot be read holds no answer.
pub fn load(home: &Path) -> Answers {
    let read =
        || -> Option<Answers> { toml::from_str(&std::fs::read_to_string(file(home)).ok()?).ok() };
    let mut all = read().unwrap_or_default();
    if all.history.is_none() {
        all.history = Some(before(home));
    }
    all
}

/// The answers in the file an older crag kept, about old sessions alone. Read
/// until the new file has answers of its own.
fn before(home: &Path) -> BTreeMap<String, Answer> {
    let kept = || -> Option<BTreeMap<String, Answer>> {
        let text = std::fs::read_to_string(home.join("import.toml")).ok()?;
        let v: toml::Value = text.parse().ok()?;
        let of = v.get("import")?.as_table()?.iter();
        let answer = |v: &toml::Value| {
            Some(Answer {
                yes: v.as_bool()?,
                at: String::new(),
                by: "an older crag".into(),
            })
        };
        Some(
            of.filter_map(|(k, v)| Some((k.clone(), answer(v)?)))
                .collect(),
        )
    };
    kept().unwrap_or_default()
}

/// Changes the answers, one process at a time.
pub fn change<T>(home: &Path, f: impl FnOnce(&mut Answers) -> T) -> Result<T> {
    let path = file(home);
    let done = || -> Result<T> {
        std::fs::create_dir_all(home)?;
        let lock = File::create(home.join("answers.lock"))?;
        lock.lock()?;
        let mut all = load(home);
        // A file that is there and says nothing readable is kept beside it.
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        if !text.trim().is_empty() && toml::from_str::<Answers>(&text).is_err() {
            std::fs::rename(&path, home.join("answers.toml.unreadable"))?;
        }
        let out = f(&mut all);
        let new = home.join("answers.toml.new");
        std::fs::write(&new, toml::to_string(&all)?)?;
        std::fs::rename(&new, &path)?;
        Ok(out)
    };
    done().with_context(|| format!("writing {}", path.display()))
}

impl Answers {
    pub fn history(&self, tool: &str) -> State {
        match self.history.as_ref().and_then(|h| h.get(tool)) {
            None => State::Open,
            Some(a) if a.yes => State::Yes,
            Some(_) => State::No,
        }
    }

    pub fn history_all(&self) -> impl Iterator<Item = (&String, &Answer)> {
        self.history.iter().flatten()
    }

    pub fn answer_history(&mut self, tools: &[String], answer: &Answer) {
        let history = self.history.get_or_insert_default();
        history.extend(tools.iter().map(|t| (t.clone(), answer.clone())));
        self.settle(Question::History, tools);
    }

    /// `tool` is detached: what it does from here on crag does not see, so when
    /// it comes back it is asked about like a new one.
    pub fn forget(&mut self, tool: &str) {
        self.history.get_or_insert_default().remove(tool);
        self.settle(Question::History, &[tool.to_string()]);
    }

    /// Whether the first notes of `tool` were agreed to. A no is about every
    /// tool, a yes about those that were named.
    pub fn first_notes(&self, tool: &str) -> State {
        match &self.first_notes {
            None => State::Open,
            Some(f) if !f.answer.yes => State::No,
            Some(f) if f.tools.iter().any(|t| t == tool) => State::Yes,
            Some(_) => State::Open,
        }
    }

    /// A yes adds its tools to those of an earlier yes.
    pub fn answer_first_notes(&mut self, tools: &[String], answer: &Answer) {
        let mut all = match &self.first_notes {
            Some(f) if f.answer.yes && answer.yes => f.tools.clone(),
            _ => Vec::new(),
        };
        all.extend(
            tools
                .iter()
                .filter(|t| !all.contains(t))
                .cloned()
                .collect::<Vec<_>>(),
        );
        // A no takes back what was typed for a tool that does not name itself.
        if !answer.yes {
            self.unnamed.clear();
        }
        // What was told of them when they were asked about, now or before.
        let mut told = self.first_notes.take().map(|f| f.told).unwrap_or_default();
        let put = self.put.remove(Question::FirstNotes.name());
        told.extend(put.map(|p| p.told).unwrap_or_default());
        told.retain(|t, _| answer.yes && all.contains(t));
        self.first_notes = Some(FirstNotes {
            answer: answer.clone(),
            tools: if answer.yes { all } else { Vec::new() },
            told,
        });
    }

    /// Whether `reader` may be given the sessions of `tool`. Its own always.
    pub fn may_read(&self, reader: &str, tool: &str) -> bool {
        let given = || self.may_read.get(reader)?.get(tool).map(|a| a.yes);
        reader == tool || given() == Some(true)
    }

    /// The question was put, naming `tools`, and is open until it is answered.
    pub fn put(&mut self, question: Question, tools: Vec<String>) {
        self.put_with(question, tools, BTreeMap::new());
    }

    /// The same, with what was told of each tool.
    pub fn put_with(
        &mut self,
        question: Question,
        tools: Vec<String>,
        told: BTreeMap<String, u64>,
    ) {
        let at = utcnow_iso();
        let put = Put { at, tools, told };
        self.put.insert(question.name().into(), put);
    }

    /// The first notes of `tool` are asked about again: it takes more than was
    /// agreed to. The yes for every other tool stands.
    pub fn ask_again(&mut self, tool: &str) {
        if let Some(f) = &mut self.first_notes {
            f.tools.retain(|t| t != tool);
            f.told.remove(tool);
        }
    }

    /// Whether a shell that names no tool may read as `tool`.
    pub fn is_let_in(&self, tool: &str) -> bool {
        self.unnamed.get(tool).is_some_and(|a| a.yes)
    }

    /// What was put and is not answered.
    pub fn open(&self, question: Question) -> Option<&Put> {
        self.put.get(question.name())
    }

    pub fn any_open(&self) -> bool {
        !self.put.is_empty()
    }

    /// Whether a question is open that nobody has said no to: one asked again after
    /// a no is between the person and whoever asked it.
    pub fn is_waiting(&self) -> bool {
        let said_no = self.first_notes.as_ref().is_some_and(|f| !f.answer.yes);
        let first = Question::FirstNotes.name();
        self.put.keys().any(|q| q != first || !said_no)
    }

    fn settle(&mut self, question: Question, tools: &[String]) {
        let Some(put) = self.put.get_mut(question.name()) else {
            return;
        };
        put.tools.retain(|t| !tools.contains(t));
        if put.tools.is_empty() {
            self.put.remove(question.name());
        }
    }
}

/// Whether `what` has been said on this computer.
pub fn is_said(home: &Path, what: &str) -> bool {
    home.join("said").join(what).exists()
}

/// Marks `what` as said, and whether this call is the one that may say it. Of
/// any number of processes that ask at once, one is told yes.
pub fn say_once(home: &Path, what: &str) -> bool {
    let dir = home.join("said");
    let _ = std::fs::create_dir_all(&dir);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(what))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-asked-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn tools(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_question_is_open_until_it_is_answered_and_then_closed_everywhere() {
        let home = home("open");
        assert_eq!(load(&home).first_notes("codex"), State::Open);
        change(&home, |a| {
            a.put(Question::History, tools(&["claude-code", "codex"]));
            a.put(Question::FirstNotes, tools(&["codex"]));
        })
        .unwrap();
        assert!(load(&home).any_open());
        assert_eq!(
            load(&home).history("codex"),
            State::Open,
            "put is no answer"
        );
        let yes = Answer::now(true, "Codex for the person");
        change(&home, |a| {
            a.answer_history(&tools(&["claude-code", "codex"]), &yes);
            a.answer_first_notes(&tools(&["codex"]), &yes);
        })
        .unwrap();
        let now = load(&home);
        assert!(!now.any_open());
        assert_eq!(now.history("claude-code"), State::Yes);
        assert_eq!(now.first_notes("codex"), State::Yes);
        assert_eq!(now.first_notes.unwrap().answer.by, "Codex for the person");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_yes_is_about_the_tools_it_was_asked_for_and_a_no_about_all() {
        let mut a = Answers::default();
        a.answer_first_notes(&tools(&["codex"]), &Answer::now(true, BY_PERSON));
        assert_eq!(a.first_notes("codex"), State::Yes);
        assert_eq!(a.first_notes("gemini-cli"), State::Open);
        a.answer_first_notes(&tools(&["gemini-cli"]), &Answer::now(true, BY_PERSON));
        assert_eq!(a.first_notes("codex"), State::Yes, "the first yes stays");
        a.answer_first_notes(&[], &Answer::now(false, BY_PERSON));
        for tool in ["codex", "gemini-cli", "one-that-comes-later"] {
            assert_eq!(a.first_notes(tool), State::No);
        }
    }

    #[test]
    fn what_was_told_stays_with_the_yes_and_a_no_takes_everything_back() {
        let mut a = Answers::default();
        let told = |n| BTreeMap::from([("kiro".to_string(), n)]);
        a.put_with(Question::FirstNotes, tools(&["kiro"]), told(9_000));
        a.answer_first_notes(&tools(&["kiro"]), &Answer::now(true, BY_UNKNOWN));
        a.unnamed
            .insert("kiro".into(), Answer::now(true, BY_UNKNOWN));
        assert_eq!(a.first_notes.as_ref().unwrap().told, told(9_000));
        assert!(a.is_let_in("kiro") && !a.is_let_in("devin"));
        a.ask_again("kiro");
        assert_eq!(a.first_notes("kiro"), State::Open);
        a.answer_first_notes(&[], &Answer::now(false, BY_UNKNOWN));
        assert!(!a.is_let_in("kiro"));
        // Put again after the no, it is no question that waits for an answer.
        a.put(Question::FirstNotes, tools(&["kiro"]));
        assert!(a.any_open() && !a.is_waiting());
    }

    #[test]
    fn a_tool_reads_its_own_sessions_and_no_other_without_a_yes_of_its_own() {
        let mut a = Answers::default();
        a.answer_first_notes(
            &tools(&["codex", "claude-code"]),
            &Answer::now(true, BY_FLAG),
        );
        assert!(a.may_read("codex", "codex"));
        assert!(!a.may_read("claude-code", "codex"));
        a.may_read
            .entry("claude-code".into())
            .or_default()
            .insert("codex".into(), Answer::now(true, BY_PERSON));
        assert!(a.may_read("claude-code", "codex"));
        assert!(!a.may_read("codex", "claude-code"), "not the other way");
    }

    #[test]
    fn the_answers_of_an_older_crag_are_carried_over_and_not_read_again() {
        let home = home("older");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("import.toml"),
            "[import]\ncodex = false\ncursor = true\n",
        )
        .unwrap();
        assert_eq!(load(&home).history("codex"), State::No);
        assert_eq!(load(&home).history("cursor"), State::Yes);
        assert_eq!(load(&home).history("kiro"), State::Open);
        change(&home, |a| {
            a.forget("codex");
            a.forget("cursor");
        })
        .unwrap();
        assert_eq!(
            load(&home).history("codex"),
            State::Open,
            "asked like a new one"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_broken_file_is_no_answer_and_is_kept() {
        let home = home("broken");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("answers.toml"), "first-notes = [").unwrap();
        assert_eq!(load(&home).first_notes("codex"), State::Open);
        change(&home, |a| {
            a.answer_first_notes(&[], &Answer::now(false, BY_FLAG))
        })
        .unwrap();
        assert_eq!(load(&home).first_notes("codex"), State::No);
        assert!(home.join("answers.toml.unreadable").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn of_many_that_would_say_a_thing_one_does() {
        let home = home("once");
        let said: usize = std::thread::scope(|s| {
            let all: Vec<_> = (0..8)
                .map(|_| s.spawn(|| say_once(&home, "questions") as usize))
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).sum()
        });
        assert_eq!(said, 1);
        assert!(is_said(&home, "questions"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
