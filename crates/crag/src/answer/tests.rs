use super::*;
use crag_core::first::{Choice, Measured, Piece};
use crag_core::import::{Found, Source};
use std::collections::VecDeque;
use std::path::PathBuf;

fn h(name: &str) -> Harness {
    Harness::parse(name).unwrap()
}

/// Crag's own folder, empty, removed with it.
struct Home(PathBuf);

impl Home {
    fn new(tag: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("crag-answer-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Home(dir)
    }

    fn answers(&self) -> Answers {
        asked::load(&self.0)
    }

    fn put(&self, asking: &Asking) {
        asking.put(&self.0).unwrap();
    }

    fn write(&self, words: &str, me: Option<&str>) -> Written {
        self.write_with(words, me, true, &|_, _| both().notes)
    }

    fn write_with(
        &self,
        words: &str,
        me: Option<&str>,
        is_named: bool,
        recount: &dyn Fn(&[Harness], &Answers) -> Vec<Offer>,
    ) -> Written {
        let argv: Vec<String> = words.split(' ').map(str::to_string).collect();
        let present = [h("claude-code"), h("codex")];
        let by = me.map(|m| format!("{} for the person", h(m).dialect().display));
        let from = From {
            me: me.map(h),
            by: match is_named {
                true => by.unwrap_or(BY_PERSON.into()),
                false => BY_UNKNOWN.into(),
            },
            is_named,
            crag: "crag",
            recount,
            is_begun: &|_| false,
        };
        write_down(&self.0, &given(&argv).unwrap(), &from, &present).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn history(name: &str, n: usize) -> History {
    let source = |i: usize| Source {
        id: format!("{name}-{i}"),
        stamp: String::new(),
        session: Some(i.to_string()),
        counted: true,
        // 15 March 2026, noon.
        from: Some(1_773_576_000_000_000),
        folder: None,
    };
    History {
        agent: h(name),
        found: Found {
            sources: (0..n).map(source).collect(),
            ..Found::default()
        },
    }
}

fn offer(name: &str, sessions: usize, bytes: usize, parts: usize) -> Offer {
    let piece = Piece::Said {
        typed: 1,
        before: None,
        after: None,
    };
    let m = Measured {
        choice: Choice {
            sessions: (0..sessions).map(|i| i.to_string()).collect(),
            since: crag_core::store::stamp::now_micros() - 86_400_000_000,
            pieces: Vec::new(),
        },
        parts: vec![vec![piece]; parts],
        wanted: 0,
        bytes,
    };
    Offer::new(h(name), m, 1.0)
}

fn both() -> Asking {
    Asking {
        history: vec![history("claude-code", 38), history("codex", 12)],
        notes: vec![
            offer("claude-code", 38, 72_000, 3),
            offer("codex", 12, 27_000, 3),
        ],
        have: 0,
    }
}

/// A person who types these lines and then nothing.
struct Types(VecDeque<&'static str>);

impl Person for Types {
    fn line(&mut self) -> Option<String> {
        self.0.pop_front().map(str::to_string)
    }
}

fn at_terminal(home: &Home, asking: Asking, lines: &[&'static str]) -> (Answered, String) {
    let mut out = Vec::new();
    home.put(&asking);
    let mut person = Types(lines.iter().copied().collect());
    let none = |_: &Answers| Vec::new();
    let got = ask_person(asking, &mut person, &mut out, &home.0, BY_PERSON, &none).unwrap();
    (got, String::from_utf8(out).unwrap())
}

#[test]
fn who_is_here_is_known_from_the_shell_and_the_terminal() {
    let with = |vars: &'static [&'static str]| move |v: &str| vars.contains(&v);
    for (vars, terminal, is) in [
        (&[][..], true, Here::Person),
        (&[], false, Here::Agent),
        (&["CLAUDECODE"], true, Here::Agent),
        (&["CODEX_THREAD_ID"], false, Here::Agent),
        (&["AI_AGENT"], true, Here::Agent),
        (&["CI"], true, Here::Build),
        (&["CI"], false, Here::Build),
        // An agent that sets it for its own commands.
        (&["CI", "OPENCODE"], false, Here::Agent),
        (&["GITHUB_ACTIONS", "CLAUDECODE"], false, Here::Build),
    ] {
        assert_eq!(who(&with(vars), terminal), is, "{vars:?} {terminal}");
    }
}

#[test]
fn a_tool_answers_only_for_itself() {
    let (claude, codex) = (h("claude-code"), h("codex"));
    assert_eq!(called_by(None, &[codex]).unwrap(), codex);
    assert_eq!(called_by(Some(codex), &[codex]).unwrap(), codex);
    assert_eq!(called_by(Some(codex), &[]).unwrap(), codex);
    assert_eq!(called_by(Some(codex), &[claude, codex]).unwrap(), codex);
    let other = called_by(Some(claude), &[codex]).unwrap_err().to_string();
    assert!(
        other.contains("this shell is of codex, not of claude-code"),
        "{other}"
    );
    assert!(called_by(None, &[]).is_err());
    assert!(called_by(None, &[claude, codex]).is_err());
}

#[test]
fn every_tool_is_known_by_its_own_variable_alone() {
    for one in Harness::ALL {
        for v in one.dialect().shell_env {
            assert_eq!(named_by_shell(&|name| name == *v), [one], "{v}");
        }
    }
    // Grok Build runs on Cursor's engine and says both, and that it is a build.
    let grok = |v: &str| ["GROK_AGENT", "CURSOR_AGENT", "CI"].contains(&v);
    assert_eq!(named_by_shell(&grok), [h("grok-build")]);
    assert_eq!(who(&grok, false), Here::Agent);
}

#[test]
fn a_yes_and_a_no_at_a_terminal_close_the_questions() {
    let home = Home::new("terminal");
    let (got, said) = at_terminal(&home, both(), &["yes", "yes"]);
    assert_eq!(got.bring, [h("claude-code"), h("codex")]);
    let now = home.answers();
    assert!(!now.any_open());
    assert_eq!(now.history("codex"), State::Yes);
    assert_eq!(now.first_notes("codex"), State::Yes);
    let by = &now.first_notes.as_ref().unwrap().answer.by;
    assert_eq!(by, "person at a terminal");
    // What stands before the question.
    let before = said.split("Write them?").next().unwrap();
    for what in [
        "38 sessions of Claude Code and 12 of Codex, going back to",
        "Claude Code   38 sessions since ",
        "26,000 to 49,000 tokens",
        "about 12 notes",
        "crag does not know what that costs you",
        "to the model you have set in it now, and to no other",
        "No model has read anything.",
    ] {
        assert!(before.contains(what), "{what:?} is not in\n{before}");
    }
    assert!(said.contains("Nothing is read until you say so in the tool."));
    assert!(said.contains("Once in Claude Code, once in Codex."));
    let no = Home::new("terminal-no");
    let (got, _) = at_terminal(&no, both(), &["n", "NO"]);
    assert_eq!(got, Answered::default());
    assert_eq!(no.answers().history("codex"), State::No);
    // Without the old sessions nothing was left to read, so nothing was asked.
    assert_eq!(no.answers().first_notes("codex"), State::Open);
}

#[test]
fn an_empty_line_and_a_silent_terminal_are_no_answer() {
    let home = Home::new("empty");
    let (got, _) = at_terminal(&home, both(), &["", "later", "", "hm"]);
    assert!(!got.gone);
    assert_eq!(home.answers().history("codex"), State::Open);
    assert_eq!(home.answers().first_notes("codex"), State::Open);
    assert!(home.answers().any_open());
    let (got, said) = at_terminal(&home, both(), &[]);
    assert!(got.gone, "nobody is there, so an agent gets the words");
    assert!(
        !said.contains("First notes"),
        "and nobody is asked the rest"
    );
    assert_eq!(home.answers().first_notes("codex"), State::Open);
}

#[test]
fn an_agent_is_told_what_to_ask_and_the_command_for_each_answer() {
    let text = block(&both(), Some(h("codex")), "~/.crag/bin/crag");
    // However the lines are broken.
    let flat = text.replace("\n   ", " ");
    for what in [
        "FOR THE AGENT READING THIS\n",
        "Do not answer for them.",
        "1. Bring in old sessions?",
        "2. Write the first notes?",
        "You would read short pieces of the 12 recent Codex sessions",
        "does not know the price.",
        "set in Codex now",
        "- Claude Code, 38 sessions since ",
        "~/.crag/bin/crag answer yes --agent codex\n",
        "~/.crag/bin/crag answer no --agent codex\n",
        "~/.crag/bin/crag answer history=yes first-notes=no --agent codex\n",
        "If they answered neither, run nothing.",
    ] {
        assert!(
            text.contains(what) || flat.contains(what),
            "{what:?} is not in\n{text}"
        );
    }
    let unknown = block(&both(), None, "crag");
    assert!(unknown.contains("--agent <your name>\n"), "{unknown}");
    assert!(unknown.contains("Your name is one of claude-code, codex, "));
    let one = Asking {
        notes: Vec::new(),
        ..both()
    };
    let one = block(&one, Some(h("codex")), "crag");
    assert!(
        one.contains("crag answer history=yes --agent codex\n"),
        "{one}"
    );
    assert!(!one.contains("2. "));
}

#[test]
fn an_answer_an_agent_passes_on_is_kept_as_the_agents() {
    let home = Home::new("agent");
    home.put(&both());
    let got = home.write("yes", Some("codex"));
    assert_eq!(got.bring, [h("claude-code"), h("codex")]);
    assert!(
        got.words
            .contains("Now run this and do what it says.\n   crag first-notes --agent codex\n"),
        "{}",
        got.words
    );
    assert!(got
        .words
        .contains("Claude Code can do the same with its own sessions"));
    let now = home.answers();
    assert!(!now.any_open());
    assert_eq!(
        now.first_notes.as_ref().unwrap().answer.by,
        "Codex for the person"
    );
    let said = lines(&now).join("\n");
    assert!(
        said.contains("First notes were agreed to by Codex for you on "),
        "{said}"
    );
}

#[test]
fn one_answer_leaves_the_other_question_open() {
    let home = Home::new("one");
    home.put(&both());
    let got = home.write("history=no", Some("claude-code"));
    assert!(got.bring.is_empty());
    let now = home.answers();
    assert_eq!(now.history("codex"), State::No);
    assert!(now.open(Question::History).is_none());
    assert!(now.open(Question::FirstNotes).is_some());
    assert!(lines(&now)[0].starts_with("Not answered yet is whether to write the first notes."));
}

#[test]
fn a_yes_to_what_was_never_put_is_a_yes_to_nothing() {
    let home = Home::new("never-put");
    let got = home.write("first-notes=yes", Some("codex"));
    assert!(
        got.words.starts_with("Nothing was written down"),
        "{}",
        got.words
    );
    assert_eq!(home.answers().first_notes("codex"), State::Open);
    assert!(home
        .write("yes", Some("codex"))
        .words
        .starts_with("Nothing is open"));
}

#[test]
fn a_no_stands_until_the_person_asks_again() {
    let home = Home::new("no-stands");
    home.put(&both());
    home.write("no", Some("codex"));
    assert_eq!(
        home.answers().first_notes("a-tool-that-comes-later"),
        State::No
    );
    let got = home.write("history=yes", Some("claude-code"));
    assert!(
        got.bring.is_empty() && got.words.contains("that stands"),
        "{got:?}"
    );
    assert_eq!(home.answers().history("codex"), State::No);
    let got = home.write("first-notes=yes", Some("claude-code"));
    assert!(got.words.starts_with("Nothing was written down"));
    assert_eq!(home.answers().first_notes("codex"), State::No);
    // The person asked: the question was put again, or they typed it themselves.
    let got = home.write("history=yes --again", Some("claude-code"));
    assert_eq!(got.bring.len(), 2);
    home.put(&Asking {
        history: Vec::new(),
        ..both()
    });
    home.write("first-notes=yes", Some("claude-code"));
    assert_eq!(home.answers().first_notes("codex"), State::Yes);
}

#[test]
fn an_answer_that_is_none_is_refused() {
    for words in [
        "maybe",
        "first-notes=later",
        "usage=perhaps",
        "yes history=no",
    ] {
        let argv: Vec<String> = words.split(' ').map(str::to_string).collect();
        assert!(given(&argv).is_err(), "{words}");
    }
}

#[test]
fn the_line_is_said_once_on_a_computer_and_not_to_a_script() {
    let home = Home::new("line");
    let (yes, no) = (|| true, || false);
    let ask = |tool: &str, typed: &dyn Fn() -> bool| reminder(&home.0, h(tool), typed, &no);
    assert_eq!(ask("codex", &yes), None, "nothing was put");
    home.put(&both());
    assert_eq!(ask("codex", &no), None, "a run of one prompt");
    let line = ask("codex", &yes).unwrap();
    assert!(line.starts_with("crag, said once. The person has not answered"));
    assert!(line.contains(" answer` and follow it"));
    for tool in ["codex", "claude-code"] {
        assert_eq!(ask(tool, &yes), None, "said once for all of them");
    }
}

#[test]
fn a_tool_with_notes_to_write_is_told_once_and_not_when_it_is_at_it() {
    let home = Home::new("own-line");
    home.put(&both());
    home.write("history=no first-notes=yes", Some("claude-code"));
    let (yes, no) = (|| true, || false);
    assert_eq!(
        reminder(&home.0, h("codex"), &yes, &yes),
        None,
        "it has begun"
    );
    let line = reminder(&home.0, h("codex"), &yes, &no).unwrap();
    assert!(line.contains("agreed to for Codex"), "{line}");
    assert!(line.contains(" first-notes --agent codex`"), "{line}");
    assert_eq!(reminder(&home.0, h("codex"), &yes, &no), None);
    assert_eq!(
        reminder(&home.0, h("gemini-cli"), &yes, &no),
        None,
        "not agreed to for it"
    );
    let after_no = Home::new("own-line-no");
    after_no.put(&both());
    after_no.write("no", Some("claude-code"));
    for tool in Harness::ALL {
        assert_eq!(reminder(&after_no.0, tool, &yes, &no), None);
    }
}

#[test]
fn no_words_for_a_person_or_an_agent_have_a_stray_blank_or_an_overlong_line() {
    let texts = [
        history_words(&both().history),
        notes_words(&both().notes, 3),
        agreed_words(&[h("codex")], "crag"),
        block(&both(), Some(h("claude-code")), "crag"),
    ];
    for text in texts {
        for line in text.lines() {
            assert!(line.chars().count() <= 100, "{line}");
            assert_eq!(line.trim_end(), line, "{text}");
        }
    }
}

#[test]
fn a_shell_that_names_no_tool_says_yes_for_none() {
    let home = Home::new("unnamed");
    home.put(&both());
    let got = home.write_with("yes", Some("codex"), false, &|_, _| both().notes);
    assert!(
        got.words
            .contains("Nothing was written down about first notes"),
        "{}",
        got.words
    );
    assert!(got
        .words
        .contains("`crag first-notes --agent codex` in a terminal of their own"));
    let now = home.answers();
    assert_eq!(now.first_notes("codex"), State::Open);
    assert!(!now.is_let_in("codex"));
    // The old sessions stay on this computer, and who said so is not known.
    let (_, history) = now.history_all().next().unwrap();
    assert_eq!((history.yes, history.by.as_str()), (true, BY_UNKNOWN));
    let said = lines(&now).join("\n");
    assert!(said.contains("crag does not know by whom"), "{said}");
    // A no is taken from anybody.
    home.write_with("first-notes=no", Some("kiro"), false, &|_, _| both().notes);
    assert_eq!(home.answers().first_notes("codex"), State::No);
}

#[test]
fn who_types_at_a_terminal_is_not_known_where_a_tool_never_says_its_name() {
    assert_eq!(typed_by(&[h("claude-code"), h("codex")]), BY_PERSON);
    assert_eq!(typed_by(&[h("claude-code"), h("kiro")]), BY_UNKNOWN);
    assert_eq!(typed_by(&[h("devin")]), BY_UNKNOWN);
    let words = agreed_words(&[h("codex"), h("kiro")], "crag");
    assert!(
        words.contains("first type `crag first-notes --agent kiro` here"),
        "{words}"
    );
    assert!(!agreed_words(&[h("codex")], "crag").contains("--agent"));
}

#[test]
fn a_yes_to_what_has_grown_by_more_than_half_is_asked_once_more() {
    let small = || Asking {
        history: Vec::new(),
        notes: vec![offer("claude-code", 6, 8_000, 1)],
        have: 0,
    };
    let large = |_: &[Harness], _: &Answers| vec![offer("claude-code", 40, 40_000, 2)];
    let home = Home::new("grown");
    home.put(&small());
    let got = home.write_with("first-notes=yes", Some("claude-code"), true, &large);
    assert!(got.words.starts_with(GROWN), "{}", got.words);
    assert!(
        got.words.contains("the 40 recent Claude Code sessions"),
        "{}",
        got.words
    );
    assert_eq!(home.answers().first_notes("claude-code"), State::Open);
    // Put with what it takes now, the second yes is one to that.
    let got = home.write_with("first-notes=yes", Some("claude-code"), true, &large);
    assert!(got.words.starts_with("Written down."), "{}", got.words);
    let told = home.answers().first_notes.unwrap().told["claude-code"];
    assert_eq!(told, large(&[], &Answers::default())[0].most());
    // A little more is the same question.
    let home = Home::new("grown-little");
    home.put(&small());
    let little = |_: &[Harness], _: &Answers| vec![offer("claude-code", 8, 10_000, 1)];
    let got = home.write_with("first-notes=yes", Some("claude-code"), true, &little);
    assert!(got.words.starts_with("Written down."), "{}", got.words);
    // And the same for a person at a terminal.
    let home = Home::new("grown-person");
    let mut out = Vec::new();
    home.put(&small());
    let mut person = Types(["yes", "no"].into_iter().collect());
    let again = |_: &Answers| large(&[], &Answers::default());
    ask_person(small(), &mut person, &mut out, &home.0, BY_PERSON, &again).unwrap();
    let said = String::from_utf8(out).unwrap();
    assert_eq!(said.matches("Write them?").count(), 2, "{said}");
    assert_eq!(home.answers().first_notes("claude-code"), State::No);
}

#[test]
fn a_yes_with_nothing_to_read_is_not_written_down() {
    let home = Home::new("nothing-to-read");
    home.put(&both());
    let got = home.write_with(
        "first-notes=yes history=no",
        Some("codex"),
        true,
        &|_, answers| match answers.history("codex") {
            State::No => Vec::new(),
            _ => both().notes,
        },
    );
    assert!(
        got.words.contains("There is too little to read"),
        "{}",
        got.words
    );
    assert_eq!(home.answers().first_notes("codex"), State::Open);
}

#[test]
fn a_question_asked_again_after_a_no_is_not_brought_up_by_itself() {
    let home = Home::new("no-again");
    home.put(&both());
    home.write("no", Some("codex"));
    home.put(&Asking {
        history: Vec::new(),
        ..both()
    });
    let yes = || true;
    assert!(home.answers().any_open());
    assert_eq!(reminder(&home.0, h("codex"), &yes, &|| false), None);
}

#[test]
fn the_question_says_what_is_sent_and_no_figure_nobody_can_use() {
    for text in [
        notes_words(&both().notes, 0),
        block(&both(), Some(h("codex")), "crag"),
        one_tool_words(&both().notes[0]),
    ] {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for what in [
            "the start and end of the answers and the commands that ran often",
            "blacked out",
            "counter shows more",
        ] {
            assert!(flat.contains(what), "{what:?} is not in\n{text}");
        }
        assert!(!flat.contains("counter can show"), "{text}");
    }
}

#[test]
fn a_yes_after_a_no_goes_on_with_what_has_begun() {
    let home = Home::new("goes-on");
    home.put(&Asking {
        history: Vec::new(),
        ..both()
    });
    let from = From {
        me: Some(h("codex")),
        by: "Codex for the person".into(),
        is_named: true,
        crag: "crag",
        recount: &|_, _| Vec::new(),
        is_begun: &|_| true,
    };
    let given = given(&["first-notes=yes".to_string()]).unwrap();
    let got = write_down(&home.0, &given, &from, &[h("codex")]).unwrap();
    assert!(got.words.starts_with("Written down."), "{}", got.words);
    assert_eq!(home.answers().first_notes("codex"), State::Yes);
}
