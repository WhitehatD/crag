//! `crag check setup`: gets a repository on GitHub ready for the check.
//!
//! It writes the two workflows and a first [`SETTINGS`] with every writer of the
//! core in it, and says what only a person can do. A file that is there stays as it
//! is, whatever is in it, so the command can be given again at any time.
//!
//! Who a writer is on GitHub is guessed from what the writer says of itself and from
//! the commits here. Anybody can make up both. So a guess is marked as one in the
//! file, and [`crag_core::check`] takes it for nothing until a person confirms it.

use super::app::App;
use super::compare::Repo;
use super::github::NAME;
use super::Asked;
use crate::core_cmd::{plain, use_core, wrapped};
use crate::sync;
use anyhow::{bail, ensure, Context, Result};
use crag_core::check::{is_github_name, Settings, SETTINGS};
use crag_core::cores::{self, Named, CORE_FILE};
use crag_core::record::{self, Install, WriterSeen};
use crag_core::words::printable;
use rusqlite::Connection;
use std::io::{ErrorKind, Write as _};
use std::path::Path;

/// The workflows, each with what it is for. They are the ones of the guide.
const WORKFLOWS: [(&str, &str, &str); 2] = [
    (
        ".github/workflows/crag.yml",
        include_str!("../../../../check/workflows/crag.yml"),
        "answers each pull request",
    ),
    (
        ".github/workflows/crag-asks.yml",
        include_str!("../../../../check/workflows/crag-asks.yml"),
        "wakes the other one when somebody reviews",
    ),
];

/// Gets the repository of `here` ready, and returns what there is to say.
pub fn run(core: Option<&str>, here: &Path, db: &Path, install: &Install) -> Result<String> {
    let repo = Repo::open(here)?;
    ensure!(
        repo.has_files,
        "This repository has no files checked out. Give the command in a copy that has them"
    );
    let mut out = String::new();
    let named = match (named_in(&repo), core) {
        (Some(named), Some(core)) if named.name != cores::normalise(core)? => bail!(
            "This repository saves to {} already. crag core use {core} changes that",
            named.name
        ),
        (Some(named), _) => named,
        (None, Some(core)) => {
            out = use_core(core, &repo.folder, db, install)? + "\n";
            named_in(&repo).with_context(|| format!("{CORE_FILE} cannot be read"))?
        }
        (None, None) => bail!(
            "This repository does not say which core it saves to, so nobody can tell whose \
             notes count here. Say it with crag check setup --core <owner/name>. crag core \
             list shows the ones on this machine"
        ),
    };
    let record = Asked::default().read_ledger(db, Some(&named))?;
    let conn = record.store.conn();
    let core = cores::name_of(conn, record.core)?;
    let core = plain(&core);
    let seats = record::writers(conn, record.core)?.seats;
    // One that was taken out before it wrote anything never asked for anything.
    let writers: Vec<&WriterSeen> = seats
        .iter()
        .filter(|seat| !seat.is_removed || seat.entries > 0)
        .collect();
    let team = team(&writers, &committers(&repo));

    let mut lines = Vec::new();
    for (path, text, what) in WORKFLOWS {
        let is_same = |there: &str| there.replace("\r\n", "\n") == text;
        lines.push(match put(&repo, path, text)? {
            None => format!("{path} is written. It {what}."),
            Some(there) if is_same(&there) => format!("{path} was there already."),
            Some(_) => format!(
                "{path} was there already and stays as it is. It is not the one this crag writes: \
                 somebody changed it, or it came with another version."
            ),
        });
    }
    let there = put(&repo, SETTINGS, &settings_text(core, &team))?;
    lines.push(match there {
        None => format!("{SETTINGS} is written. It says who is who on GitHub."),
        Some(_) => format!("{SETTINGS} was there already and stays as it is."),
    });
    for path in [CORE_FILE, SETTINGS, WORKFLOWS[0].0, WORKFLOWS[1].0] {
        if repo.ignores(path) {
            lines.push(format!(
                "Git is told to leave {path} out of commits here. Add it with git add -f {path}"
            ));
        }
    }
    lines.extend(odd_name(conn, record.core, core, &named)?);
    lines.extend(only_here(conn, core, &named)?);
    out.extend(lines.iter().map(|line| wrapped(0, line)));

    let steps = Steps {
        web: repo.origin().as_deref().and_then(web_address),
        branch: branch_of(&repo),
        key: key_step(conn, record.core, core, &seats)?,
        who: who_step(there.as_deref(), &team, &writers),
        app: Some(App::known()?).filter(App::is_registered),
    };
    out.push_str("\nWhat is left to do\n");
    for (at, (title, lines)) in steps.all().iter().enumerate() {
        out.push_str(&format!("\n{}. {title}\n", at + 1));
        for line in lines {
            out.push_str(&match line {
                Line::Say(text) => wrapped(3, text),
                Line::Paste(text) => text
                    .lines()
                    .map(|line| format!("       {line}\n"))
                    .collect(),
            });
        }
    }
    Ok(out)
}

fn named_in(repo: &Repo) -> Option<Named> {
    cores::for_folder(&repo.folder).filter(|named| named.name != cores::PERSONAL)
}

/// What is said when notes about this repository are saved under another name than
/// the one it says it has, or it says none. Every pull request would pass, and nobody
/// would know why.
fn odd_name(conn: &Connection, n: i64, core: &str, named: &Named) -> Result<Option<String>> {
    let project = named.project.as_deref().filter(|name| !name.is_empty());
    let Some(project) = project else {
        return Ok(Some(format!(
            "{CORE_FILE} does not say what this repository is called in {core}, so its notes may \
             not be found. Run crag core use {core}, which writes it there."
        )));
    };
    let mut there = record::projects(conn, n)?;
    if there.is_empty() || there.iter().any(|name| name == project) {
        return Ok(None);
    }
    let more = there.len().saturating_sub(NAMES);
    there.truncate(NAMES);
    let mut there: Vec<String> = there.iter().map(|name| printable(name)).collect();
    if more > 0 {
        there.push(format!("{more} more"));
    }
    Ok(Some(format!(
        "No note in {core} is about a file of {}, which is what {CORE_FILE} calls this \
         repository. The notes there are about {}. If that is this one, put its name after the \
         word project in {CORE_FILE}. Without that the check finds no note.",
        printable(project),
        listed(&there)
    )))
}

/// What is said when this person asked to be asked about something in this repository
/// before it had a shared core. No pull request would ever wait for that, and nobody would
/// know why.
fn only_here(conn: &Connection, core: &str, named: &Named) -> Result<Option<String>> {
    let project = named.project.as_deref().unwrap_or_default();
    let own = record::own_asks(conn)?.marked.into_iter();
    let own = own.filter(|own| !own.is_shared && own.project == project);
    let notes: Vec<i64> = own.map(|own| own.note).collect();
    if notes.is_empty() {
        return Ok(None);
    }
    let numbers: Vec<String> = notes.iter().map(|note| format!("#{note}")).collect();
    let (is, them) = match notes.len() {
        1 => ("is", "it"),
        _ => ("are", "them"),
    };
    let ids: Vec<String> = notes.iter().map(i64::to_string).collect();
    Ok(Some(format!(
        "You asked to be asked first about {}, which {is} only on this computer. No pull request \
         waits for that before {them} {is} in {core}. Run crag core move {core} {}",
        listed(&numbers),
        ids.join(" ")
    )))
}

/// How many repositories are named one by one.
const NAMES: usize = 5;

/// Writes a file of the repository. Where there is one it is left alone, and its text
/// is returned.
fn put(repo: &Repo, path: &str, text: &str) -> Result<Option<String>> {
    let file = repo.folder.join(path);
    let writing = || format!("writing {path}");
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).with_context(writing)?;
    }
    let mut new = std::fs::OpenOptions::new();
    match new.write(true).create_new(true).open(&file) {
        Ok(mut new) => {
            new.write_all(text.as_bytes()).with_context(writing)?;
            Ok(None)
        }
        Err(why) if why.kind() == ErrorKind::AlreadyExists => {
            let there = std::fs::read(&file).with_context(|| format!("reading {path}"))?;
            Ok(Some(String::from_utf8_lossy(&there).into_owned()))
        }
        Err(why) => Err(why).with_context(writing),
    }
}

// --- Who is who

/// Somebody whose commits have an address that GitHub gave them. It has their name
/// there in it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Committer {
    name: String,
    github: String,
}

/// Each of them once, whoever committed last first.
fn committers(repo: &Repo) -> Vec<Committer> {
    let mut found: Vec<Committer> = Vec::new();
    for (name, address) in repo.authors() {
        let Some(github) = github_of(&address) else {
            continue;
        };
        if !found.iter().any(|known| is_same(&known.github, &github)) {
            found.push(Committer { name, github });
        }
    }
    found
}

/// `emilycarter` of `1234567+emilycarter@users.noreply.github.com`.
fn github_of(address: &str) -> Option<String> {
    let address = address.trim().to_ascii_lowercase();
    let user = address.strip_suffix("@users.noreply.github.com")?;
    let github = user.rsplit('+').next()?;
    let is_person = is_github_name(github) && !github.ends_with(']');
    is_person.then(|| github.to_string())
}

fn is_same(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// A person who writes in the core, with every writer that seems to be them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    /// `None` when nothing here gives a name on GitHub away.
    github: Option<String>,
    name: String,
    writers: Vec<String>,
    /// Whether that name is known, and not only guessed.
    is_sure: bool,
    /// Where it comes from.
    why: String,
    has_left: bool,
}

fn team(writers: &[&WriterSeen], committers: &[Committer]) -> Vec<Member> {
    let mut team: Vec<Member> = Vec::new();
    for writer in writers {
        let label = writer.label.clone();
        let member = known(writer, committers);
        let mut member = member.unwrap_or_else(|| guessed(writer, committers));
        let is_known = |known: &&mut Member| match (&known.github, &member.github) {
            (Some(known), Some(github)) => is_same(known, github),
            _ => false,
        };
        if let Some(known) = team.iter_mut().find(is_known) {
            known.writers.push(label);
            known.has_left &= writer.is_removed;
            // What is only guessed of one computer is not known of the two.
            if !member.is_sure {
                known.is_sure = false;
                known.why = member.why;
            }
            continue;
        }
        member.writers.push(label);
        member.has_left = writer.is_removed;
        team.push(member);
    }
    team
}

/// Whether the logins an account service gives are names on GitHub. Those of crag.sh are:
/// it gives one of nobody who did not sign in with GitHub. Any other may call people what
/// it likes.
fn has_github_logins(server: &str) -> bool {
    let host = server.strip_prefix("https://").map(sync::host);
    host.is_some_and(|host| host.ends_with(".crag.sh"))
}

/// Who a writer is, when the server of the core knows their account on GitHub.
fn known(writer: &WriterSeen, committers: &[Committer]) -> Option<Member> {
    let person = &writer.person;
    let server = person
        .known_by
        .as_ref()
        .filter(|by| has_github_logins(by))?;
    let github = person.login.as_ref().filter(|name| is_github_name(name))?;
    let here = committers.iter().find(|who| is_same(&who.github, github));
    Some(Member {
        github: Some(github.clone()),
        name: printable(here.map_or(github, |who| &who.name)),
        writers: Vec::new(),
        is_sure: true,
        why: format!(
            "{} is {github}, who signed in to {} with GitHub.",
            printable(&writer.label),
            sync::host(server)
        ),
        has_left: false,
    })
}

/// Who a writer may be: the account it says it is of, or somebody who commits here
/// and is called like it.
fn guessed(writer: &WriterSeen, committers: &[Committer]) -> Member {
    let label = &writer.label;
    let of = |who: &Committer| Member {
        github: Some(who.github.clone()),
        name: printable(&who.name),
        writers: Vec::new(),
        is_sure: false,
        why: format!("{} commits here as {}.", printable(&who.name), who.github),
        has_left: false,
    };
    let account = writer.says.iter().find(|link| link.kind == "person");
    let account = account.map(|link| link.name.as_str());
    for word in account.into_iter().chain([label.as_str()]) {
        let called = |who: &&Committer| is_same(&who.github, word) || is_same(&who.name, word);
        if let Some(who) = committers.iter().find(called) {
            return of(who);
        }
    }
    // People are often invited by their first name, and their computers called after
    // them, as in `Emilys-MacBook`. It says something when nobody else here has that
    // name.
    let first = |name: &str| {
        let mut words = name.split(|c: char| !c.is_alphanumeric());
        words.next().unwrap_or_default().to_lowercase()
    };
    let word = first(label);
    let called = |who: &&Committer| {
        let name = first(&who.name);
        !name.is_empty()
            && word
                .strip_prefix(&name)
                .is_some_and(|s| s.is_empty() || s == "s")
    };
    if let [who] = committers.iter().filter(called).collect::<Vec<_>>()[..] {
        return of(who);
    }
    let github = account.filter(|account| is_github_name(account));
    Member {
        github: github.map(String::from),
        name: printable(label),
        writers: Vec::new(),
        is_sure: false,
        why: match github {
            Some(github) => format!("{} says it is {github} on crag.sh.", printable(label)),
            None => format!(
                "crag cannot tell who {} is on GitHub. Put the name in the quotes, and take the # \
                 in front of these lines away.",
                printable(label)
            ),
        },
        has_left: false,
    }
}

/// A first text of [`SETTINGS`], for a person to go through.
fn settings_text(core: &str, team: &[Member]) -> String {
    let mut out = format!(
        "# Who is who on GitHub, for the crag check of {core}.\n\
         # It counts once it is on the default branch.\n\
         #\n\
         # A part with guess = true counts for nothing. See that the name on GitHub is the\n\
         # right one, and take that line out.\n\
         \n\
         # Who may answer for anybody, by their names on GitHub. Nobody else is ever asked.\n\
         stand_in = []\n"
    );
    for member in team {
        out.push_str(&format!("\n{}\n", member.part()));
    }
    out.push_str(
        "\n[files]\n\
         # Paths that bring no note up, for example [\"**/*.lock\", \"CHANGELOG.md\"]\n\
         ignore = []\n",
    );
    out
}

impl Member {
    /// The part of the settings about them.
    fn part(&self) -> String {
        let quoted = |text: &str| toml::Value::from(text).to_string();
        let writers: Vec<String> = self.writers.iter().map(|label| quoted(label)).collect();
        let mut said = vec![self.why.clone()];
        if self.has_left {
            said.push(format!(
                "The seat of {} has ended. If they write from another computer now, add its name \
                 to these writers. Otherwise name who may answer in their place under stand_in.",
                self.name
            ));
        }
        let said: String = said.iter().map(|line| comment(&wrapped(0, line))).collect();
        let part = |github: &str| {
            format!(
                "[people.{github}]\nname = {}\nwriters = [{}]\nstand_in = []",
                quoted(&self.name),
                writers.join(", ")
            )
        };
        match &self.github {
            Some(github) if self.is_sure => said + &part(github),
            Some(github) => format!("{said}{}\nguess = true", part(github)),
            // A name nobody can have, so that one that is left in is noticed.
            None => said + comment(&part("\"NAME ON GITHUB\"")).trim_end(),
        }
    }
}

/// The lines of `text`, each as a comment.
fn comment(text: &str) -> String {
    text.lines().map(|line| format!("# {line}\n")).collect()
}

// --- What is left to do

enum Line {
    Say(String),
    /// To copy as it is, on lines of its own.
    Paste(String),
}

fn say(text: impl Into<String>) -> Line {
    Line::Say(text.into())
}

type Step = (&'static str, Vec<Line>);

struct Steps {
    /// The repository on GitHub, as in `https://github.com/acme/shop`.
    web: Option<String>,
    /// What the default branch is called.
    branch: String,
    who: Vec<Line>,
    key: Key,
    /// The crag app, once it is registered.
    app: Option<App>,
}

/// How the key gets to GitHub.
struct Key {
    /// What has to come first, and what the key is.
    says: Vec<Line>,
    /// The command that prints it. `None` when somebody else has to give it.
    command: Option<String>,
}

impl Steps {
    fn all(self) -> Vec<Step> {
        let branch = &self.branch;
        let page = |path: &str, words: &str| match &self.web {
            Some(web) => format!("Open {web}/{path}"),
            None => format!("Open your repository on GitHub, and there {words}"),
        };
        let repo = self
            .web
            .as_deref()
            .and_then(|web| web.strip_prefix("https://github.com/"));
        let repo = repo.unwrap_or("OWNER/NAME");

        let mut steps: Vec<Step> = Vec::new();
        if let Some(app) = &self.app {
            steps.push((
                "Install the crag app",
                vec![
                    say(format!(
                        "Open {}/installations/new and choose this repository. The answer then \
                         comes from crag.",
                        app.page()
                    )),
                    say(
                        "Without it the answer comes from github-actions, and everything else is \
                         the same.",
                    ),
                ],
            ));
        }

        let mut key = self.key.says;
        key.push(say(format!(
            "These make a place for the key that only {branch} can use. They need gh, the command \
             line of GitHub."
        )));
        let environment = format!("repos/{repo}/environments/crag");
        key.push(Line::Paste(format!(
            "gh api -X PUT {environment} \
             -F \"deployment_branch_policy[protected_branches]=false\" \
             -F \"deployment_branch_policy[custom_branch_policies]=true\"\n\
             gh api {environment}/deployment-branch-policies -f name={branch}"
        )));
        let secret = format!("gh secret set CRAG_CHECK_KEY --env crag --repo {repo}");
        match self.key.command {
            Some(command) => {
                key.push(say(
                    "This makes the key and keeps it there. Nobody gets to see it.",
                ));
                key.push(Line::Paste(format!("{command} | {secret}")));
            }
            None => {
                key.push(say("This asks for the line, and keeps it there."));
                key.push(Line::Paste(secret));
            }
        }
        key.extend([
            say(format!(
                "The website can do the same. {}. Make an environment called crag, let only {branch} \
                 use it, and add the line to it as a secret called CRAG_CHECK_KEY.",
                page("settings/environments", "Settings, Environments")
            )),
            say(format!(
                "A private repository on GitHub's free plan has no environments. Then add the \
                 secret under Settings, Secrets and variables, Actions, and take the three lines \
                 from environment to deployment out of {}. Whoever can push to the repository \
                 can read the key there.",
                WORKFLOWS[0].0
            )),
        ]);
        steps.push(("Keep the key on GitHub", key));

        let mut merge = self.who;
        merge.extend([
            say(format!(
                "Commit {CORE_FILE}, {SETTINGS} and the two workflows, and merge them into \
                 {branch}. Nothing is checked before that. After it every pull request has its \
                 answer within two hours, and a new one at once."
            )),
            say(format!(
                "In a public repository GitHub does not run the first workflow until you allow it. \
                 Under Settings, Actions, Policies, allow pull_request_target for {}.",
                WORKFLOWS[0].0
            )),
        ]);
        steps.push(("See who is who, and merge", merge));

        let rule = rule(self.app.as_ref());
        steps.push((
            "Have the merge button wait",
            vec![
                say(
                    "The check is red while somebody has to be asked. The merge button waits for \
                     it once you require it.",
                ),
                Line::Paste(format!(
                    "echo '{rule}' | gh api repos/{repo}/rulesets --input -"
                )),
                say(format!(
                    "The website can do the same. {}. Make a rule for {branch} that requires the \
                     status check {NAME}. A private repository needs a paid plan of GitHub for it.",
                    page("settings/rules", "Settings, Rules, Rulesets")
                )),
                say("An administrator can still merge by changing the rule."),
                say(
                    "To try it, have somebody else open a pull request that changes a file of a \
                     note you marked. One you open yourself does not wait for you.",
                ),
            ],
        ));
        steps
    }
}

/// The rule for the default branch, as GitHub's API takes it. It goes to `gh` as it
/// is: written as `-f rules[]...`, gh makes two rules of it.
fn rule(app: Option<&App>) -> serde_json::Value {
    let mut check = serde_json::json!({ "context": NAME });
    if let Some(app) = app {
        // Then a status of this name counts from nobody else.
        check["integration_id"] = app.id.into();
    }
    serde_json::json!({
        "name": "Ask me first",
        "target": "branch",
        "enforcement": "active",
        "conditions": { "ref_name": { "include": ["~DEFAULT_BRANCH"], "exclude": [] } },
        "rules": [{
            "type": "required_status_checks",
            "parameters": {
                "strict_required_status_checks_policy": false,
                "required_status_checks": [check],
            },
        }],
    })
}

/// What a person has to look at in the settings. `there` is the text of a file that
/// was there before.
fn who_step(there: Option<&str>, team: &[Member], writers: &[&WriterSeen]) -> Vec<Line> {
    let Some(text) = there else {
        return new_who_step(team);
    };
    let settings = match Settings::read(text) {
        Ok(settings) => settings,
        Err(why) => return vec![say(why)],
    };
    let mut lines = Vec::new();
    let guesses = writers.iter().filter_map(|writer| {
        let who = settings.who(&writer.label);
        who.guess.map(|guess| (who.name, guess.github))
    });
    lines.extend(to_confirm(guesses.collect()));
    let is_missing = |label: &String| !settings.names(label);
    let missing: Vec<Member> = team
        .iter()
        .filter(|member| member.writers.iter().any(is_missing))
        .cloned()
        .map(|mut member| {
            member.writers.retain(|label| is_missing(label));
            member
        })
        .collect();
    if !missing.is_empty() {
        let names = missing.iter().flat_map(|member| &member.writers);
        let names: Vec<String> = names.map(|label| printable(label)).collect();
        let they = if names.len() == 1 { "is" } else { "are" };
        lines.push(say(format!(
            "{} {they} not in {SETTINGS} yet. Add this, or put the name beside the others of the \
             same person under writers.",
            listed(&names)
        )));
        lines.extend(missing.iter().map(|member| Line::Paste(member.part())));
    }
    if lines.is_empty() {
        lines.push(say(format!(
            "Everybody who writes in the core is in {SETTINGS}."
        )));
    }
    lines
}

fn new_who_step(team: &[Member]) -> Vec<Line> {
    let mut lines = vec![say(format!("Open {SETTINGS} and go through it."))];
    let label = |member: &Member| {
        let names: Vec<String> = member.writers.iter().map(|w| printable(w)).collect();
        listed(&names)
    };
    let guesses = team.iter().filter(|member| !member.is_sure);
    let guesses = guesses.filter_map(|member| {
        let github = member.github.clone()?;
        Some((label(member), github))
    });
    lines.extend(to_confirm(guesses.collect()));
    let unknown = team.iter().filter(|member| member.github.is_none());
    let unknown: Vec<String> = unknown.map(label).collect();
    if !unknown.is_empty() {
        let are = if unknown.len() == 1 { "is" } else { "are" };
        lines.push(say(format!(
            "crag cannot tell who {} {are} on GitHub. Write it there.",
            listed(&unknown)
        )));
    }
    lines
}

fn to_confirm(guesses: Vec<(String, String)>) -> Option<Line> {
    let said = guesses
        .iter()
        .map(|(who, github)| format!("{who} is {github}"));
    let said: Vec<String> = said.collect();
    if said.is_empty() {
        return None;
    }
    Some(say(format!(
        "crag guesses that on GitHub {}. A guess counts for nothing until somebody takes its line guess = \
         true out.",
        listed(&said)
    )))
}

/// `a`, `a and b`, `a, b and c`.
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// How the key is made: only from the machine of the core's owner, and only of a core
/// that is on a server.
fn key_step(conn: &Connection, n: i64, core: &str, seats: &[WriterSeen]) -> Result<Key> {
    let what = "The key is one line. It reads your team's notes and can do nothing else.";
    let command = Some(format!("crag check key {core}"));
    let remote = sync::remotes(conn)?.into_iter().find(|r| r.core == n);
    let Some(remote) = remote.filter(|remote| remote.is_ready()) else {
        let says = vec![
            say(what),
            say(format!(
                "{core} is only on this machine. Share it first, on a server of your own. \
                 deploy/serve/README.md in crag's repository says how to set one up."
            )),
            Line::Paste(format!(
                "crag core share {core} --server <address> --admin-token <token>"
            )),
        ];
        return Ok(Key { says, command });
    };
    if remote.is_owner {
        let says = vec![say(what)];
        return Ok(Key { says, command });
    }
    let owner = seats.iter().find(|seat| seat.is_owner && !seat.is_removed);
    let owner = owner.map_or("the owner".into(), |seat| printable(&seat.label));
    let says = vec![
        say(what),
        say(format!(
            "Only {owner} can make it, whose core this is. Ask for the line that crag check key \
             {core} prints."
        )),
    ];
    Ok(Key {
        says,
        command: None,
    })
}

fn branch_of(repo: &Repo) -> String {
    let name = repo.default_branch().unwrap_or_default();
    let short = ["refs/remotes/origin/", "refs/heads/"]
        .iter()
        .find_map(|start| name.strip_prefix(start));
    short.unwrap_or("your default branch").to_string()
}

/// Where a repository on github.com is for a browser. `None` for one that is
/// elsewhere. A password in the address is left out.
fn web_address(origin: &str) -> Option<String> {
    let origin = origin.trim();
    let (host, path) = match origin.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        // As in `git@github.com:acme/shop.git`.
        None => origin.split_once(':')?,
    };
    let host = host.rsplit('@').next()?.split(':').next()?;
    if !["github.com", "www.github.com", "ssh.github.com"].contains(&host) {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    let (owner, name) = path.split_once('/')?;
    let is_name = |name: &str| !name.is_empty() && name.chars().all(is_plain);
    (is_name(owner) && is_name(name)).then(|| format!("https://github.com/{owner}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_of_a_repository_is_found_without_what_is_secret_in_it() {
        let shop = Some("https://github.com/acme/shop".to_string());
        for origin in [
            "https://github.com/acme/shop.git",
            "https://github.com/acme/shop/",
            "https://x-access-token:ghs_secret@github.com/acme/shop",
            "git@github.com:acme/shop.git\n",
            "ssh://git@ssh.github.com:443/acme/shop.git",
        ] {
            assert_eq!(web_address(origin), shop, "{origin}");
        }
        for origin in [
            "https://github.com.example.com/acme/shop",
            "https://git.acme.com/acme/shop",
            "https://github.com/acme",
            "https://github.com/acme/shop/tree",
            "/srv/git/shop.git",
            "C:/work/shop",
            "",
        ] {
            assert_eq!(web_address(origin), None, "{origin}");
        }
    }

    #[test]
    fn github_gives_people_an_address_with_their_name_in_it() {
        let of = |address: &str| github_of(address);
        let emily = Some("emilycarter".to_string());
        assert_eq!(of("1234567+EmilyCarter@users.noreply.github.com"), emily);
        assert_eq!(of("emilycarter@users.noreply.github.com"), emily);
        assert_eq!(of("emily@example.com"), None);
        assert_eq!(
            of("49699333+dependabot[bot]@users.noreply.github.com"),
            None
        );
        assert_eq!(of("@users.noreply.github.com"), None);
    }

    fn writer(label: &str, account: Option<&str>) -> WriterSeen {
        let says = account.map(|name| record::Link {
            kind: "person".into(),
            name: name.into(),
            vouched: None,
        });
        WriterSeen {
            label: label.into(),
            is_owner: false,
            key: None,
            entries: 1,
            uncounted: 0,
            last: None,
            says: says.into_iter().collect(),
            unproven: Vec::new(),
            person: record::Person::default(),
            is_out: false,
            is_removed: false,
            removal_waits: false,
            twice: Vec::new(),
        }
    }

    #[test]
    fn a_name_is_guessed_only_from_something_that_is_there() {
        let who = |name: &str, github: &str| Committer {
            name: name.into(),
            github: github.into(),
        };
        let here = [
            who("Emily Carter", "emilycarter"),
            who("Josh Miller", "joshm"),
            who("Josh Allen", "jallen"),
        ];
        let guess = |label: &str, account: Option<&str>| {
            let member = guessed(&writer(label, account), &here);
            (member.github, member.name)
        };
        let is = |github: Option<&str>, name: &str| (github.map(String::from), name.to_string());
        let emily = is(Some("emilycarter"), "Emily Carter");
        for label in [
            "emily",
            "Emily-desktop",
            "Emilys-MacBook.local",
            "emilycarter",
        ] {
            assert_eq!(guess(label, None), emily, "{label}");
        }
        assert_eq!(guess("the big one", Some("EmilyCarter")), emily);
        // Two people here are called Josh, and his account says which.
        assert_eq!(guess("josh", None), is(None, "josh"));
        let josh = is(Some("joshm"), "Josh Miller");
        assert_eq!(guess("josh", Some("joshm")), josh);
        // The account is of somebody who has not committed here.
        let sarah = is(Some("sarahjones"), "sarah-laptop");
        assert_eq!(guess("sarah-laptop", Some("sarahjones")), sarah);
        // An account need not have the name of one on GitHub.
        let none = is(None, "sarah-laptop");
        assert_eq!(guess("sarah-laptop", Some("Sarah Jones")), none);
        assert_eq!(guess("---", None), is(None, "---"));
    }

    /// What crag.sh says of an account is what GitHub said, and nobody has to look whether
    /// it is right. The word of any other server is a guess, and so is one computer of two.
    #[test]
    fn whoever_signed_in_with_github_is_known_and_not_guessed() {
        let of = |label: &str, server: &str, login: &str| WriterSeen {
            person: record::Person {
                name: Some(login.into()),
                named_by: Some(server.into()),
                known_by: Some(server.into()),
                login: Some(login.into()),
                ..record::Person::default()
            },
            ..writer(label, None)
        };
        let here = [Committer {
            name: "Emily Carter".into(),
            github: "emilycarter".into(),
        }];
        let sure = of("DESKTOP-1", "https://api.crag.sh", "EmilyCarter");
        let member = known(&sure, &here).unwrap();
        assert_eq!(member.github.as_deref(), Some("EmilyCarter"));
        assert_eq!(member.name, "Emily Carter");

        let text = |writers: &[&WriterSeen]| settings_text("acme/shop", &team(writers, &here));
        let one = text(&[&sure]);
        assert!(
            !one.contains(
                "
guess = true"
            ),
            "{one}"
        );
        assert!(
            one.contains("# DESKTOP-1 is EmilyCarter, who signed in to api.crag.sh with GitHub."),
            "{one}"
        );
        let settings = Settings::read(&one).unwrap();
        let who = settings.who("DESKTOP-1");
        assert_eq!(who.github.as_deref(), Some("EmilyCarter"));

        // Her other computer is only called like her.
        let other = writer("emily-old", None);
        let two = text(&[&sure, &other]);
        assert!(
            two.contains(
                "
guess = true"
            ),
            "{two}"
        );
        assert_eq!(Settings::read(&two).unwrap().who("DESKTOP-1").github, None);

        for server in [
            "https://cores.acme.com",
            "http://api.crag.sh",
            "https://api.crag.sh.example.com",
            "https://notcrag.sh",
        ] {
            assert!(!has_github_logins(server), "{server}");
            assert_eq!(known(&of("a", server, "emilycarter"), &here), None);
        }
        assert_eq!(
            known(&of("a", "https://api.crag.sh", "Emily Carter"), &here),
            None
        );
    }

    fn steps(app: Option<App>, command: Option<&str>) -> String {
        let steps = Steps {
            web: Some("https://github.com/acme/shop".into()),
            branch: "main".into(),
            who: vec![say("Look at the names.")],
            key: Key {
                says: Vec::new(),
                command: command.map(String::from),
            },
            app,
        };
        let steps = steps.all().into_iter();
        let text = |line: &Line| match line {
            Line::Say(text) | Line::Paste(text) => format!("{text}\n"),
        };
        steps
            .map(|(title, lines)| {
                format!("{title}\n{}", lines.iter().map(text).collect::<String>())
            })
            .collect()
    }

    /// Until the app is registered nobody is sent to it.
    #[test]
    fn the_app_is_a_step_once_there_is_one() {
        let without = steps(None, Some("crag check key acme/backend"));
        assert!(without.starts_with("Keep the key on GitHub\n"), "{without}");
        assert!(!without.contains("crag app") && !without.contains("integration_id"));
        let app = App {
            slug: "crag-check".into(),
            id: 1234,
            exchange: String::new(),
        };
        let with = steps(Some(app), None);
        assert!(with.starts_with(
            "Install the crag app\nOpen https://github.com/apps/crag-check/installations/new"
        ));
        for (steps, check) in [
            (&without, r#"[{"context":"crag / decisions"}]"#),
            (
                &with,
                r#"[{"context":"crag / decisions","integration_id":1234}]"#,
            ),
        ] {
            let line = steps.lines().find(|line| line.starts_with("echo '"));
            let (rule, rest) = line.unwrap()["echo '".len()..].split_once("' | ").unwrap();
            assert_eq!(rest, "gh api repos/acme/shop/rulesets --input -");
            // In one pair of quotes, in every shell.
            assert!(!rule.contains('\''), "{rule}");
            let rule: serde_json::Value = serde_json::from_str(rule).unwrap();
            assert_eq!(rule["rules"].as_array().unwrap().len(), 1);
            let wants = &rule["rules"][0]["parameters"]["required_status_checks"];
            assert_eq!(wants.to_string(), check);
        }
        assert!(with.contains("gh secret set CRAG_CHECK_KEY --env crag --repo acme/shop\n"));
    }
}
