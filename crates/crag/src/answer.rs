//! What crag asks once, wherever a person first appears: at the end of `crag
//! init`, through the agent that ran it, or later by `crag answer`.
//!
//! Every place that asks goes through this file, and every answer into
//! [`crag_core::asked`]. A person at a terminal is asked here. An agent is given
//! the words to ask with and one command for each answer. Nobody is never taken
//! for a no.
//!
//! A yes to the first notes spends nothing: tokens are used only when an agent
//! runs `crag first-notes` ([`crate::first`]).

use crate::first::{self, Offer};
use crate::harness::{Event, Harness};
use crate::import::{self, History};
use anyhow::{bail, Result};
use crag_core::asked::{self, Answer, Answers, Question, State, BY_FLAG, BY_PERSON, BY_UNKNOWN};
use crag_core::import::Places;
use crag_core::words::plural;
use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::time::Duration;

pub const USAGE: &str = "\
crag answer: what crag asked and nobody has answered yet

USAGE:
    crag answer                 Ask it now. Run by an agent, it prints what to
                                ask the person and the command for each answer
    crag answer yes | no [--agent <name>]
                                The same answer to every open question
    crag answer history=yes first-notes=no [--agent <name>]
                                One by one. history brings in the sessions from
                                before crag. first-notes lets each tool read its
                                own recent sessions once and write the first
                                notes. An agent names itself with --agent
    crag answer history=yes --again
                                Yes to what was a no, because the person asked
";

// ---------------------------------------------------------------------------
// Who is here
// ---------------------------------------------------------------------------

/// Who reads what this command prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Here {
    /// Somebody at a terminal where no agent runs.
    Person,
    /// An agent, or nobody: what is printed is for an agent.
    Agent,
    /// A build machine. Nobody is asked and nothing is counted.
    Build,
}

/// Variables that any agent may set for the commands it runs.
const ANY_AGENT: [&str; 2] = ["AI_AGENT", "AGENT"];
/// Variables of the machines that build and test.
const BUILDS: [&str; 7] = [
    "GITHUB_ACTIONS",
    "GITLAB_CI",
    "BUILDKITE",
    "CIRCLECI",
    "JENKINS_URL",
    "TF_BUILD",
    "TEAMCITY_VERSION",
];

fn is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0" && v != "false")
}

/// The tools whose own variable is set.
fn named_by_shell(set: &dyn Fn(&str) -> bool) -> Vec<Harness> {
    let is_here = |h: &Harness| h.dialect().shell_env.iter().any(|v| set(v));
    let all: Vec<Harness> = Harness::ALL.into_iter().filter(is_here).collect();
    let also: Vec<&str> = all
        .iter()
        .flat_map(|h| h.dialect().also_sets)
        .copied()
        .collect();
    let own = |h: &Harness| {
        let mut set_here = h.dialect().shell_env.iter().filter(|v| set(v));
        set_here.any(|v| !also.contains(v))
    };
    all.into_iter().filter(own).collect()
}

fn who(set: &dyn Fn(&str) -> bool, terminal: bool) -> Here {
    let agent = !named_by_shell(set).is_empty() || ANY_AGENT.iter().any(|v| set(v));
    // Some agents set CI for their own commands, so alone it says nothing
    // where one of them runs.
    if BUILDS.iter().any(|v| set(v)) || set("CI") && !agent {
        return Here::Build;
    }
    match terminal && !agent {
        true => Here::Person,
        false => Here::Agent,
    }
}

pub fn here() -> Here {
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    who(&is_set, terminal)
}

/// Whether the shell says which tool it is of. Where it does not, `--agent` is only
/// the word of whoever runs the command.
pub fn is_named() -> bool {
    !named_by_shell(&is_set).is_empty()
}

/// Who types at the terminal this runs in, as far as crag can know. A tool that
/// names itself nowhere can hold a terminal too, so where one is installed it is
/// not known.
pub fn at_the_terminal() -> &'static str {
    typed_by(&present(&Harness::ALL))
}

fn typed_by(present: &[Harness]) -> &'static str {
    match present.iter().any(|h| h.dialect().shell_env.is_empty()) {
        true => BY_UNKNOWN,
        false => BY_PERSON,
    }
}

/// The tool that runs this command: the one its shell names, or the one
/// `--agent` does where the shell names none.
pub fn caller(said: Option<Harness>) -> Result<Harness> {
    called_by(said, &named_by_shell(&is_set))
}

fn called_by(said: Option<Harness>, shell: &[Harness]) -> Result<Harness> {
    let names = |of: &[Harness]| of.iter().map(|h| h.name()).collect::<Vec<_>>().join(", ");
    match (said, shell) {
        (None, [one]) => Ok(*one),
        (None, []) => bail!(
            "say which tool you are with --agent, one of {}",
            names(&Harness::ALL)
        ),
        (None, many) => bail!(
            "say which tool you are with --agent, one of {}",
            names(many)
        ),
        (Some(h), of) if of.is_empty() || of.contains(&h) => Ok(h),
        (Some(h), of) => bail!(
            "this shell is of {}, not of {}: a tool answers only for itself",
            names(of),
            h.name()
        ),
    }
}

/// How crag is called from this shell. Right after an install the name is not
/// found yet.
pub fn crag() -> String {
    let exe = if cfg!(windows) { "crag.exe" } else { "crag" };
    let path = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&path).any(|d| d.join(exe).is_file()) {
        return "crag".into();
    }
    if crate::crag_home().join("bin").join(exe).is_file() {
        return "~/.crag/bin/crag".into();
    }
    match crate::own_exe().map(crag_core::paths::slash) {
        Ok(own) if own.contains(' ') => format!("\"{own}\""),
        Ok(own) => own,
        Err(_) => "crag".into(),
    }
}

// ---------------------------------------------------------------------------
// What is asked
// ---------------------------------------------------------------------------

/// The questions that are open now, with what was found.
#[derive(Default)]
struct Asking {
    /// What tools kept from before crag and nobody has answered for.
    history: Vec<History>,
    notes: Vec<Offer>,
    /// How many notes there are.
    have: usize,
}

/// With this many notes the memory has begun, and crag does not ask about the
/// first ones by itself. Whoever wants them says so.
const BEGUN: usize = 10;

fn names(of: &[Harness]) -> Vec<String> {
    of.iter().map(|h| h.name().to_string()).collect()
}

fn tools(of: &[String]) -> Vec<Harness> {
    of.iter().filter_map(|t| Harness::parse(t)).collect()
}

fn present(agents: &[Harness]) -> Vec<Harness> {
    let home = crate::home_dir();
    let here = agents.iter().filter(|h| h.is_present(&home));
    here.copied().collect()
}

impl Asking {
    fn is_empty(&self) -> bool {
        self.history.is_empty() && self.notes.is_empty()
    }

    fn of_history(&self) -> Vec<Harness> {
        self.history.iter().map(|h| h.agent).collect()
    }

    fn of_notes(&self) -> Vec<Harness> {
        self.notes.iter().map(|o| o.agent).collect()
    }

    /// Marks what is asked as put, with the tools it names: a yes is a yes to
    /// what stood in the question.
    fn put(&self, crag_home: &Path) -> Result<()> {
        let (history, notes) = (names(&self.of_history()), names(&self.of_notes()));
        let told = self.notes.iter();
        let told = told.map(|o| (o.agent.name().to_string(), o.most()));
        let told = told.collect();
        asked::change(crag_home, |a| {
            if !history.is_empty() {
                a.put(Question::History, history);
            }
            if !notes.is_empty() {
                a.put_with(Question::FirstNotes, notes, told);
            }
        })
    }
}

/// Looks at what these tools kept on this computer. With `wanted` the first
/// notes are asked about whatever was answered before: somebody asked for them.
fn look(agents: &[Harness], db: &Path, answers: &Answers, wanted: bool) -> Result<Asking> {
    let places = Places::here(&crate::home_dir());
    let agents = present(agents);
    let open: Vec<Harness> = agents
        .iter()
        .filter(|h| answers.history(h.name()) == State::Open)
        .copied()
        .collect();
    let found = import::survey(&places, &open);
    import::end_if_stopping(None);
    // A tool that is here and kept nothing has no history from before crag: from
    // now on crag sees its sessions itself.
    let none: Vec<Harness> = open
        .iter()
        .filter(|h| !found.iter().any(|f| f.agent == **h))
        .copied()
        .collect();
    if !none.is_empty() {
        let nothing = Answer::now(false, NOTHING_KEPT);
        let none = names(&none);
        asked::change(&crate::crag_home(), |a| a.answer_history(&none, &nothing))?;
    }
    let have = first::notes_here(db);
    let notes = match wanted || have < BEGUN && answers.first_notes.is_none() {
        true => first::offers(&places, &agents, answers, db),
        false => Vec::new(),
    };
    import::end_if_stopping(None);
    Ok(Asking {
        history: found.into_iter().filter(History::any).collect(),
        notes,
        have,
    })
}

/// Who answered about the old sessions of a tool that has none.
const NOTHING_KEPT: &str = "nothing was kept";

// ---------------------------------------------------------------------------
// The words for a person at a terminal
// ---------------------------------------------------------------------------

/// `text` in lines of at most 90 characters, each after `indent`.
fn wrapped(text: &str, indent: &str) -> String {
    let mut out = String::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let long = indent.len() + line.chars().count() + word.chars().count() + 1 > 90;
        if long && !line.is_empty() {
            out += &format!("{indent}{line}\n");
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line += word;
    }
    out + &format!("{indent}{line}\n")
}

fn history_words(all: &[History]) -> String {
    let told = import::told(all).unwrap_or_default();
    let mut out = format!(
        "Old sessions\n\
         {}\
         \x20 crag can add them to its memory. They stay on this computer.\n",
        wrapped(&format!("Before crag, your tools kept {told}."), "  ")
    );
    for line in import::beside(all) {
        out += &wrapped(&line, "  ");
    }
    out
}

fn notes_words(offers: &[Offer], have: usize) -> String {
    let so_far = match have {
        0 => "you have none yet".to_string(),
        n => format!("you have only {} so far", plural(n, "note")),
    };
    let wide = |f: &dyn Fn(&Offer) -> usize| offers.iter().map(f).max().unwrap_or(0);
    let name = wide(&|o| o.agent.dialect().display.chars().count());
    let sessions = wide(&|o| o.sessions_words().chars().count());
    let tokens = wide(&|o| o.tokens_words().chars().count());
    let row = |o: &Offer| {
        format!(
            "    {:<name$}   {:<sessions$}   {:<tokens$}   about {} notes\n",
            o.agent.dialect().display,
            o.sessions_words(),
            o.tokens_words(),
            o.m.wanted
        )
    };
    format!(
        "First notes\n\
         \x20 Notes help an agent most, and {so_far}. Each tool can read its own recent\n\
         \x20 sessions once and write the first ones.\n\n\
         {}\n\
         \x20 That is new text. A tool's own counter shows more, because it sends the\n\
         \x20 conversation again at every step. It comes out of your plan or key there.\n\
         \x20 crag does not know what that costs you.\n\
         \x20 Each tool sends what it reads to the model you have set in it now, and to no other\n\
         \x20 tool.\n\
         {}\
         \x20 crag only counted so far. No model has read anything.\n",
        offers.iter().map(row).collect::<String>(),
        wrapped(&sent_words("you", "Your"), "  "),
    )
}

/// What a model is given of the old sessions, for the question about it. `who` is
/// the person, `whose` begins a sentence about what is theirs.
fn sent_words(who: &str, whose: &str) -> String {
    format!(
        "What is sent is what {who} typed. Of a session that took in nothing from outside, it is also \
         the start and end of the answers and the commands that ran often. Files, web pages and \
         long or pasted texts are left out, and passwords and keys are blacked out where crag knows \
         them by their form. {whose} own words can still hold something private."
    )
}

/// The question about one tool alone, for the person at a terminal.
pub fn one_tool_words(offer: &Offer) -> String {
    let display = offer.agent.dialect().display;
    let what = format!(
        "{display} would read short pieces of {} once and save about {} notes. That is {} of new text \
         from your plan or key there. Its own counter shows more, because it sends the conversation \
         again at every step. The text goes to the model you have set in {display} now.",
        offer.of_words(),
        offer.m.wanted,
        offer.tokens_words()
    );
    let sent = wrapped(&sent_words("you", "Your"), "  ");
    format!("First notes\n{}{sent}", wrapped(&what, "  "))
}

/// What stands before a question that was answered with yes and is put once more.
pub const GROWN: &str =
    "There is much more to read than when the person said yes, so nothing was read \
                         and they are asked once more.";

/// Those of `offers` that take more than half as much again as `told` says.
fn grown<'o>(offers: &'o [Offer], told: &BTreeMap<String, u64>) -> Vec<&'o Offer> {
    let has = |o: &&Offer| {
        let told = told.get(o.agent.name());
        told.is_some_and(|told| first::has_grown(*told, o.most()))
    };
    offers.iter().filter(has).collect()
}

/// What the person says next, after a yes.
fn agreed_words(tools: &[Harness], crag: &str) -> String {
    let shown: Vec<&str> = tools.iter().map(|h| h.dialect().display).collect();
    let once = match shown.as_slice() {
        [] | [_] => String::new(),
        all => format!("Once in {}. ", all.join(", once in ")),
    };
    // One that does not say its name is given nothing on this yes.
    let unnamed = tools.iter().filter(|h| h.dialect().shell_env.is_empty());
    let unnamed: String = unnamed
        .map(|h| {
            let d = h.dialect();
            format!(
                "{} does not say its name to crag. For it, first type `{crag} first-notes --agent {}` here.\n",
                d.display, d.name
            )
        })
        .collect();
    format!(
        "\nAgreed. Nothing is read until you say so in the tool. Open it in one of your projects and say\n\n\
         \x20   Run {crag} first-notes and do what it says.\n\n\
         {once}You can stop at any time, and the same words go on\n\
         from there. `{crag} first-notes` shows the notes and `{crag} first-notes undo` takes them back.\n\
         {unnamed}"
    )
}

/// Where the answers of a person come from.
pub trait Person {
    /// The next line typed, or `None` when none came for too long or the
    /// terminal is gone.
    fn line(&mut self) -> Option<String>;
}

/// How long a terminal is waited for. An agent can hold one that nobody types
/// in.
const WAIT: Duration = Duration::from_secs(120);

pub struct Terminal(std::sync::mpsc::Receiver<String>);

impl Terminal {
    pub fn open() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { return };
                if tx.send(line).is_err() {
                    return;
                }
            }
        });
        Terminal(rx)
    }
}

impl Person for Terminal {
    fn line(&mut self) -> Option<String> {
        self.0.recv_timeout(WAIT).ok()
    }
}

/// What came of one question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    Yes,
    No,
    /// Nothing that is an answer: it stays open.
    Nothing,
    /// Nobody typed for so long that nobody is there.
    Gone,
}

/// Puts one question. There is no default: anything that is neither yes nor no is
/// asked about once more.
pub fn ask(person: &mut dyn Person, out: &mut dyn Write, question: &str) -> Result<Said> {
    write!(out, "  {question} Type yes or no > ")?;
    for left in [1, 0] {
        out.flush()?;
        let Some(line) = person.line() else {
            writeln!(out)?;
            return Ok(Said::Gone);
        };
        match line.trim().to_lowercase().as_str() {
            "yes" | "y" => return Ok(Said::Yes),
            "no" | "n" => return Ok(Said::No),
            _ if left > 0 => write!(out, "  Please type yes or no > ")?,
            _ => {}
        }
    }
    Ok(Said::Nothing)
}

/// What a person's answers ask for.
#[derive(Debug, Default, PartialEq, Eq)]
struct Answered {
    /// The tools whose old sessions are to be brought in.
    bring: Vec<Harness>,
    gone: bool,
}

/// Asks the person at the terminal everything that is open and writes down what
/// they say. `recount` gives what can be read once the old sessions are not
/// wanted: only what crag has seen itself.
fn ask_person(
    asking: Asking,
    person: &mut dyn Person,
    out: &mut dyn Write,
    crag_home: &Path,
    by: &str,
    recount: &dyn Fn(&Answers) -> Vec<Offer>,
) -> Result<Answered> {
    const OPEN: &str = "  Left open. `crag answer` asks it again.";
    let mut got = Answered::default();
    let count = match asking.history.is_empty() || asking.notes.is_empty() {
        true => "One question",
        false => "Two questions",
    };
    writeln!(
        out,
        "\n{count}, and then you are done. You can change every answer later.\n"
    )?;
    let of_history = asking.of_history();
    let mut notes = asking.notes;
    if !asking.history.is_empty() {
        write!(out, "{}", history_words(&asking.history))?;
        let said = ask(person, out, "Bring them in?")?;
        if let Said::Yes | Said::No = said {
            let answer = Answer::now(said == Said::Yes, by);
            asked::change(crag_home, |a| {
                a.answer_history(&names(&of_history), &answer)
            })?;
        }
        match said {
            Said::Yes => got.bring = of_history,
            Said::No => {
                writeln!(
                    out,
                    "  Left where they are. `crag import` brings them in any time."
                )?;
                notes = recount(&asked::load(crag_home));
            }
            Said::Nothing => writeln!(out, "{OPEN}")?,
            Said::Gone => got.gone = true,
        }
        writeln!(out)?;
    }
    if notes.is_empty() || got.gone {
        return Ok(got);
    }
    write!(out, "{}", notes_words(&notes, asking.have))?;
    let mut said = ask(person, out, "Write them?")?;
    // They may have thought about it for a day, and worked meanwhile.
    if said == Said::Yes {
        let told = notes.iter();
        let told = told.map(|o| (o.agent.name().to_string(), o.most()));
        let now = recount(&asked::load(crag_home));
        if !grown(&now, &told.collect()).is_empty() {
            writeln!(out, "  There is much more to read by now.\n")?;
            write!(out, "{}", notes_words(&now, asking.have))?;
            said = ask(person, out, "Write them?")?;
            notes = now;
        }
    }
    let of_notes: Vec<Harness> = notes.iter().map(|o| o.agent).collect();
    if let Said::Yes | Said::No = said {
        let told = notes.iter();
        let told = told.map(|o| (o.agent.name().to_string(), o.most()));
        asked::change(crag_home, |a| {
            a.put_with(Question::FirstNotes, names(&of_notes), told.collect());
        })?;
        let answer = Answer::now(said == Said::Yes, by);
        asked::change(crag_home, |a| {
            a.answer_first_notes(&names(&of_notes), &answer)
        })?;
    }
    match said {
        Said::Yes => write!(out, "{}", agreed_words(&of_notes, &crag()))?,
        Said::No => writeln!(
            out,
            "  Nothing is read. `crag first-notes ask` asks again when you want them."
        )?,
        Said::Nothing => writeln!(out, "{OPEN}")?,
        Said::Gone => got.gone = true,
    }
    Ok(got)
}

// ---------------------------------------------------------------------------
// The words for an agent
// ---------------------------------------------------------------------------

fn listed(of: &[&Offer]) -> String {
    let one = |o: &&Offer| {
        format!(
            "\n   - {}, {}, {}, about {} notes",
            o.agent.dialect().display,
            o.sessions_words(),
            o.tokens_words(),
            o.m.wanted
        )
    };
    of.iter().map(one).collect()
}

/// The question about the first notes, for the tool `me` that would write them,
/// or for one crag does not know.
fn notes_item(offers: &[Offer], me: Option<Harness>) -> String {
    let (mine, others): (Vec<&Offer>, Vec<&Offer>) =
        offers.iter().partition(|o| Some(o.agent) == me);
    let Some(o) = mine.first() else {
        let takes = format!(
            "That is new text from their plan or key in each. The tool's own counter shows more. crag \
             does not know the price. The text goes to the model they have set in that tool now and to \
             no other tool. {}",
            sent_words("they", "Their")
        );
        return format!(
            "Write the first notes?\n{}{}\n{}",
            wrapped(
                "Each tool would read short pieces of its own recent sessions once and save a few notes.",
                "   "
            )
            .trim_end(),
            listed(&others),
            wrapped(&takes, "   ").trim_end()
        );
    };
    let display = o.agent.dialect().display;
    let what = format!(
        "You would read short pieces of {} once and save about {} notes. That is {} of new text from \
         their plan or key here. The tool's own counter shows more. crag does not know the price. The \
         text goes to the model they have set in {display} now and to no other tool. {}",
        o.of_words(),
        o.m.wanted,
        o.tokens_words(),
        sent_words("they", "Their"),
    );
    let mut out = format!(
        "Write the first notes?\n{}",
        wrapped(&what, "   ").trim_end()
    );
    if !others.is_empty() {
        out += "\n   The other tools read their own later, when the person asks them to.";
        out += &listed(&others);
    }
    out
}

/// What an agent reads: what to ask the person, and the command for each answer.
fn block(asking: &Asking, me: Option<Harness>, crag: &str) -> String {
    let mut items: Vec<String> = Vec::new();
    if let Some(told) = import::told(&asking.history) {
        items.push(format!(
            "Bring in old sessions?\n\
             {}\
             \x20  crag can add them to its memory. They stay on this computer.",
            wrapped(&format!("Before crag, the tools here kept {told}."), "   ")
        ));
    }
    if !asking.notes.is_empty() {
        items.push(notes_item(&asking.notes, me));
    }
    let both = items.len() > 1;
    let mut out = format!(
        "FOR THE AGENT READING THIS\n\
         The person has not answered {}, and nothing is done until they do. Ask them\n\
         now, in their language, with your question tool if you have one, else in a message. Then\n\
         wait. Do not answer for them.\n\n",
        if both { "these questions" } else { "this" }
    );
    for (n, item) in items.iter().enumerate() {
        out += &format!("{}. {item}\n", n + 1);
    }
    let name = me.map_or("<your name>", |h| h.name());
    let line =
        |what: &str, args: &str| format!("   {what:<12} {crag} answer {args} --agent {name}\n");
    out += "\nThen run the one that fits.\n";
    if both {
        out += &line("yes to both", "yes");
        out += &line("no to both", "no");
        out += &line("one by one", "history=yes first-notes=no");
        out += "Leave out a question they did not answer. If they answered neither, run nothing.\n";
        out += "The first notes are written from the old sessions: a yes to 2 needs one to 1.\n";
    } else {
        let q = match asking.notes.is_empty() {
            true => Question::History.name(),
            false => Question::FirstNotes.name(),
        };
        out += &line("yes", &format!("{q}=yes"));
        out += &line("no", &format!("{q}=no"));
        out += "If they did not answer, run nothing.\n";
    }
    if me.is_none() {
        out += &format!("Your name is one of {}.\n", names(&Harness::ALL).join(", "));
    }
    out
}

/// Asks whoever is here. `me` is the tool the words are for, when it is known.
fn put_to(asking: Asking, me: Option<Harness>, db: &Path) -> Result<Answered> {
    let crag_home = crate::crag_home();
    asking.put(&crag_home)?;
    let me = me.or(match named_by_shell(&is_set).as_slice() {
        [one] => Some(*one),
        _ => None,
    });
    let words = block(&asking, me, &crag());
    if here() == Here::Person {
        let of = asking.of_notes();
        let recount = |answers: &Answers| {
            let places = Places::here(&crate::home_dir());
            first::offers(&places, &of, answers, db)
        };
        let mut out = std::io::stdout();
        let mut person = Terminal::open();
        let by = at_the_terminal();
        let got = ask_person(asking, &mut person, &mut out, &crag_home, by, &recount)?;
        if !got.gone {
            return Ok(got);
        }
    }
    println!("\n{words}");
    Ok(Answered::default())
}

// ---------------------------------------------------------------------------
// At the end of init
// ---------------------------------------------------------------------------

/// What the flags of `crag init` said ahead.
#[derive(Debug, Clone, Copy, Default)]
pub struct Told {
    pub history: Option<bool>,
    pub first_notes: Option<bool>,
}

/// The end of `crag init`: what is open is asked, once.
pub fn at_init(agents: &[Harness], told: Told, url: Option<&str>, db: &Path) -> Result<()> {
    import::clear_copies();
    let crag_home = crate::crag_home();
    let present = present(agents);
    let mut bring = by_flag(&present, told)?;
    let answers = asked::load(&crag_home);
    // A yes that was stopped before its end is worth a line.
    let stopped = |url: &str| {
        import::imports(&import::Writer::at(url))
            .is_ok_and(|all| all.iter().any(|i| i.finished_at.is_none()))
    };
    if told.history.is_none()
        && answers.history_all().any(|(_, a)| a.yes)
        && !import::is_running()
        && url.is_some_and(stopped)
    {
        println!("history     an import stopped before its end: `crag import` carries on");
    }
    let open = |h: &Harness| answers.history(h.name()) == State::Open;
    if present.iter().any(open) || answers.first_notes.is_none() {
        if here() == Here::Build {
            println!("\nThis is a build machine, so nobody is asked anything. `crag answer` does it later.");
        } else {
            let asking = look(&present, db, &answers, false)?;
            if !asking.is_empty() {
                bring.extend(put_to(asking, None, db)?.bring);
            }
        }
    }
    bring_in(&bring, url)
}

/// Writes down what the flags said. Gives the tools whose old sessions are to be
/// brought in.
fn by_flag(present: &[Harness], told: Told) -> Result<Vec<Harness>> {
    let crag_home = crate::crag_home();
    if let Some(yes) = told.first_notes {
        let answer = Answer::now(yes, BY_FLAG);
        asked::change(&crag_home, |a| {
            a.answer_first_notes(&names(present), &answer)
        })?;
        println!(
            "first notes {}",
            match yes {
                true =>
                    "agreed to. Nothing is read until a tool is asked to run `crag first-notes`",
                false => "not wanted. `crag first-notes ask` asks about them any time",
            }
        );
    }
    let Some(yes) = told.history else {
        return Ok(Vec::new());
    };
    if yes {
        let found = import::survey(&Places::here(&crate::home_dir()), present);
        import::end_if_stopping(None);
        if let Some(told) = import::told(&found) {
            println!("\nBefore crag, your tools kept {told}.");
        }
        for line in import::beside(&found) {
            println!("  {line}");
        }
    } else {
        println!("history     not brought in. `crag import` does it any time");
    }
    // For the tools there are. One that comes later is asked about.
    let answer = Answer::now(yes, BY_FLAG);
    asked::change(&crag_home, |a| a.answer_history(&names(present), &answer))?;
    Ok(if yes { present.to_vec() } else { Vec::new() })
}

/// Brings in what was said yes to at this terminal, while the person watches.
fn bring_in(agents: &[Harness], url: Option<&str>) -> Result<()> {
    if agents.is_empty() {
        return Ok(());
    }
    let Some(url) = url else {
        println!(
            "The daemon is not running yet. `crag import` brings the old sessions in once it is."
        );
        return Ok(());
    };
    println!(
        "\nBringing the old sessions in. You can work meanwhile, and stop this any time. `crag import` carries on."
    );
    let brought = import::bring(url, &Places::here(&crate::home_dir()), agents);
    import::end_if_stopping(brought.as_ref().err());
    brought
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

/// The answers a command line gives. `yes` alone answers every open question.
#[derive(Debug, Default, PartialEq, Eq)]
struct Given {
    all: Option<bool>,
    one: Vec<(Question, bool)>,
    again: bool,
}

fn yes_or_no(word: &str) -> Option<bool> {
    match word.to_lowercase().as_str() {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn given(argv: &[String]) -> Result<Given> {
    let mut out = Given::default();
    for a in argv {
        let one = |(q, w): (&str, &str)| Some((Question::parse(q)?, yes_or_no(w)?));
        if a == "--again" {
            out.again = true;
        } else if let Some(yes) = yes_or_no(a) {
            out.all = Some(yes);
        } else if let Some(one) = a.split_once('=').and_then(one) {
            out.one.push(one);
        } else {
            bail!("unknown argument {a:?}\n\n{USAGE}");
        }
    }
    if out.all.is_some() && !out.one.is_empty() {
        bail!("give one answer for all, or one for each\n\n{USAGE}");
    }
    Ok(out)
}

/// `crag answer`.
pub fn command(argv: &[String], db: &Path, url: &str) -> Result<()> {
    let said = first::one_agent(argv, "--agent")?;
    let given = given(&crate::strip_flag(argv, "--agent"))?;
    let crag_home = crate::crag_home();
    if given == Given::default() {
        let asking = look(&Harness::ALL, db, &asked::load(&crag_home), false)?;
        if asking.is_empty() {
            println!("Nothing is open.");
            for line in lines(&asked::load(&crag_home)) {
                println!("  {line}");
            }
            return Ok(());
        }
        return bring_in(&put_to(asking, said, db)?.bring, Some(url));
    }
    let me = match (said, here()) {
        (None, Here::Person) => None,
        (said, _) => Some(caller(said)?),
    };
    let recount = |of: &[Harness], answers: &Answers| {
        first::offers(&Places::here(&crate::home_dir()), of, answers, db)
    };
    let from = From {
        me,
        by: match me {
            None => at_the_terminal().into(),
            Some(_) if !is_named() => BY_UNKNOWN.into(),
            Some(h) => format!("{} for the person", h.dialect().display),
        },
        is_named: me.is_none() || is_named(),
        crag: &crag(),
        recount: &recount,
        is_begun: &|h| first::is_begun(db, h),
    };
    let done = write_down(&crag_home, &given, &from, &present(&Harness::ALL))?;
    print!("{}", done.words);
    if me.is_none() {
        return bring_in(&done.bring, Some(url));
    }
    if !done.bring.is_empty() {
        match import::start(&done.bring, url) {
            Ok(()) => println!(
                "The old sessions are being brought in by a process of their own. It ends when it is done."
            ),
            Err(e) => println!(
                "The old sessions could not be brought in: {e:#}. `crag import` does it."
            ),
        }
    }
    Ok(())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Written {
    words: String,
    bring: Vec<Harness>,
}

/// Who gives an answer, and what is there now.
struct From<'a> {
    /// The tool that passes it on, `None` for a person at a terminal.
    me: Option<Harness>,
    /// As it is written down.
    by: String,
    /// The shell says which tool it is of.
    is_named: bool,
    /// How crag is called.
    crag: &'a str,
    /// What the first notes of these tools take now.
    recount: &'a dyn Fn(&[Harness], &Answers) -> Vec<Offer>,
    /// Whether a tool is at it already. Then there is nothing left to count: it
    /// goes on with what was chosen when it began.
    is_begun: &'a dyn Fn(Harness) -> bool,
}

/// Keeps the answers and says what follows from them.
fn write_down(
    crag_home: &Path,
    given: &Given,
    from: &From<'_>,
    present: &[Harness],
) -> Result<Written> {
    let (me, crag) = (from.me, from.crag);
    let before = asked::load(crag_home);
    let mut one = match given.all {
        None => given.one.clone(),
        Some(yes) => Question::ALL
            .into_iter()
            .filter(|q| before.open(*q).is_some())
            .map(|q| (q, yes))
            .collect(),
    };
    // What the first notes can read hangs on the other answer.
    one.sort_by_key(|(q, _)| *q == Question::FirstNotes);
    let mut out = Written::default();
    if one.is_empty() {
        out.words = "Nothing is open, so nothing was changed.\n".into();
    }
    for (q, yes) in one {
        let answer = Answer::now(yes, &from.by);
        let put = before.open(q).map(|p| p.tools.clone());
        out.words += &match (q, yes) {
            (Question::History, true) => {
                // Only the person asking again opens a no.
                let was_no = before
                    .history_all()
                    .any(|(_, a)| !a.yes && a.by != NOTHING_KEPT);
                if put.is_none() && was_no && me.is_some() && !given.again {
                    out.words += &format!(
                        "Old sessions were answered with no before, and that stands. If the person asked \
                         for them just now, show them what `{crag} import --dry-run` prints, and after a \
                         yes run this again with --again.\n"
                    );
                    continue;
                }
                let of = put.unwrap_or_else(|| names(present));
                asked::change(crag_home, |a| a.answer_history(&of, &answer))?;
                out.bring = tools(&of);
                String::new()
            }
            (Question::History, false) => {
                let of = put.unwrap_or_else(|| names(present));
                asked::change(crag_home, |a| a.answer_history(&of, &answer))?;
                "Written down. The old sessions stay where they are. `crag import` brings them in any time.\n"
                    .into()
            }
            (Question::FirstNotes, false) => {
                asked::change(crag_home, |a| a.answer_first_notes(&[], &answer))?;
                "Written down. No first notes, and nobody asks again. `crag first-notes ask` does it any time.\n"
                    .into()
            }
            (Question::FirstNotes, true) => match put {
                Some(_) if !from.is_named => {
                    let name = me.map_or("<name>", |h| h.name());
                    format!(
                        "Nothing was written down about first notes: this shell does not say which tool it \
                         is of, so crag cannot know who passes this on. Ask the person to type \
                         `{crag} first-notes --agent {name}` in a terminal of their own, outside any tool.\n"
                    )
                }
                Some(of) => {
                    let told = before.open(q).map(|p| p.told.clone()).unwrap_or_default();
                    let (begun, new): (Vec<Harness>, Vec<Harness>) =
                        tools(&of).into_iter().partition(|h| (from.is_begun)(*h));
                    let now = match new.is_empty() {
                        true => Vec::new(),
                        false => (from.recount)(&new, &asked::load(crag_home)),
                    };
                    if now.is_empty() && begun.is_empty() {
                        out.words += "There is too little to read for first notes without the sessions from \
                                      before crag, so nothing was written down about them. They can be asked \
                                      about again once the old sessions are in.\n";
                        continue;
                    }
                    if !grown(&now, &told).is_empty() {
                        let asking = Asking {
                            notes: now,
                            ..Asking::default()
                        };
                        asking.put(crag_home)?;
                        out.words += &format!("{GROWN}\n\n{}", block(&asking, me, crag));
                        continue;
                    }
                    asked::change(crag_home, |a| a.answer_first_notes(&of, &answer))?;
                    next_words(&tools(&of), me, crag)
                }
                None if before.first_notes.as_ref().is_some_and(|f| f.answer.yes) => {
                    "First notes were agreed to before.\n".into()
                }
                // A yes to what was never put is a yes to nothing: what it takes
                // and where the text goes has to be known first.
                None => format!(
                    "Nothing was written down about first notes. The person has to know what they take \
                     first. Run `{crag} first-notes` and ask them with what it prints.\n"
                ),
            },
        };
    }
    Ok(out)
}

/// What happens next after a yes to the first notes of `all`.
fn next_words(all: &[Harness], me: Option<Harness>, crag: &str) -> String {
    let Some(me) = me.filter(|me| all.contains(me)) else {
        return agreed_words(all, crag);
    };
    let mut out = format!(
        "Written down. Now run this and do what it says.\n   {crag} first-notes --agent {}\n",
        me.name()
    );
    let others = all.iter().filter(|h| **h != me);
    let others: Vec<&str> = others.map(|h| h.dialect().display).collect();
    if !others.is_empty() {
        out += &format!(
            "When that is done, tell the person that {} can do the same with its own sessions. \
             They say there\n   Run {crag} first-notes and do what it says.\n",
            others.join(" and ")
        );
    }
    out
}

/// The question about the first notes of `agent`, put because somebody asked for
/// them. Whether there was enough to ask about.
pub fn put_first_notes(agent: Option<Harness>, db: &Path) -> Result<bool> {
    let crag_home = crate::crag_home();
    let of = agent.map_or(Harness::ALL.to_vec(), |h| vec![h]);
    let asking = look(&of, db, &asked::load(&crag_home), true)?;
    if asking.notes.is_empty() {
        return Ok(false);
    }
    bring_in(&put_to(asking, agent, db)?.bring, Some(crate::DAEMON_URL))?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Later: the one line, and status
// ---------------------------------------------------------------------------

/// What `crag status` says about the questions.
pub fn lines(answers: &Answers) -> Vec<String> {
    let mut out = Vec::new();
    let open: Vec<&str> = [
        (Question::History, "whether to bring in old sessions"),
        (Question::FirstNotes, "whether to write the first notes"),
    ]
    .into_iter()
    .filter(|(q, _)| answers.open(*q).is_some())
    .map(|(_, words)| words)
    .collect();
    if !open.is_empty() {
        out.push(format!(
            "Not answered yet is {}. `crag answer` asks it.",
            open.join(" and ")
        ));
    }
    let of = |a: &Answer| {
        let by = match a.by.as_str() {
            BY_PERSON => "by you at a terminal".to_string(),
            BY_FLAG => "with a flag".into(),
            BY_UNKNOWN => "at a terminal or by a tool, crag does not know by whom,".into(),
            other => format!("by {}", other.replace(" for the person", " for you")),
        };
        match crag_core::store::stamp::parse_iso_micros(&a.at) {
            Some(at) => format!("{by} on {}", crag_core::clock::day_in_words(at)),
            None => by,
        }
    };
    if let Some((_, a)) = answers.history_all().filter(|(_, a)| a.yes).last() {
        out.push(format!("Old sessions were agreed to {}.", of(a)));
    }
    if let Some(f) = &answers.first_notes {
        let what = match f.answer.yes {
            true => "agreed to",
            false => "answered with no",
        };
        out.push(format!("First notes were {what} {}.", of(&f.answer)));
    }
    out
}

/// The name under which the line about the questions is said once on a computer.
const LINE: &str = "questions";

/// What a hook adds, once: that crag's questions are open, or that this tool has
/// its first notes to write. `None` nearly always, and then only a few small
/// files were looked at.
///
/// `typed` says whether the person has typed something in this session before: a
/// scripted run has one prompt, and must not use up the only line.
pub fn reminder(
    crag_home: &Path,
    harness: Harness,
    typed: &dyn Fn() -> bool,
    is_begun: &dyn Fn() -> bool,
) -> Option<String> {
    let own = format!("first-notes-{}", harness.name());
    let line_said = asked::is_said(crag_home, LINE);
    let own_said = asked::is_said(crag_home, &own);
    if line_said && own_said {
        return None;
    }
    let answers = asked::load(crag_home);
    if !line_said && answers.is_waiting() {
        return (typed() && asked::say_once(crag_home, LINE)).then(|| {
            format!(
                "crag, said once. The person has not answered crag's questions about old sessions and \
                 first notes yet. When you have finished what they just asked, mention it in one \
                 sentence. If they want to hear more, run `{} answer` and follow it. If not, leave it.",
                crag()
            )
        });
    }
    let agreed = answers.first_notes(harness.name()) == State::Yes;
    if own_said || !agreed || !typed() || is_begun() || !asked::say_once(crag_home, &own) {
        return None;
    }
    Some(format!(
        "crag, said once. First notes were agreed to for {} and are not written yet. When you have \
         finished what the person just asked, ask if now is a good time. If it is, run \
         `{} first-notes --agent {}` and do what it says.",
        harness.dialect().display,
        crag(),
        harness.name()
    ))
}

/// Which hook of this tool can put a line in front of its model. Where none can,
/// the next recall carries it.
pub fn carried_by(harness: Harness) -> Option<Event> {
    let d = harness.dialect();
    if d.prompt_context {
        Some(Event::Prompt)
    } else if d.tool_context {
        Some(Event::PostTool)
    } else {
        None
    }
}

/// These tools are detached: when one comes back it is asked about like a new
/// one.
pub fn forget(agents: &[Harness]) -> Result<()> {
    let crag_home = crate::crag_home();
    if !crag_home.exists() {
        return Ok(());
    }
    asked::change(&crag_home, |a| {
        for h in agents {
            a.forget(h.name());
        }
    })
}

#[cfg(test)]
mod tests;
