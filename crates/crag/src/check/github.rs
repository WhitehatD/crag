//! `crag check --github`: gives the pull requests an event is about their answer,
//! as one comment and one status, and asks for a review whoever wants to be asked first.
//!
//! It runs in a workflow of the default branch, and nothing of a pull request is
//! checked out or run there. Git fetches the commits into an empty repository, for
//! the names of their files, and who is who, which core is meant and the record
//! itself come from the default branch or from the team's server. A pull request can
//! name its branch, its title and its files as it likes: they are compared and shown,
//! and nothing is done with them.
//!
//! An event only says that somebody has to look. What is true is asked of GitHub
//! right before it is answered, so that the answer of a slow run is never older than
//! that of the next one.
//!
//! A status belongs to a commit and stays until another one is written. An approval
//! can be taken back and a pull request can be made to go elsewhere, and GitHub may
//! tell nobody here. So a scheduled look goes to those that passed as well. Every look
//! works out what is true now: somebody can ask to be asked first after that, and can
//! stop asking.
//!
//! It belongs to the commit wherever that goes. A pull request into a branch anybody can
//! push to would get a green one for what is asked about on the default branch, and the
//! same commit would have it there. So one that passes in such a branch is compared with
//! the default branch as well.
//!
//! Everything is read with the token of the workflow. The answer is written with that of
//! the crag app where there is one ([`super::app`]), or with one the workflow brings.

use super::api::{GitHub, Pull, Review, User};
use super::app::{self, App};
use super::print::{self, sentence};
use super::{unreadable, Asked, Asks, Failed, Merged, Record, Repo, Reviewed, UNSEEN};
use crate::sync::{ReadKey, ASK_AGAIN};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::check::{is_github_name, Said, Settings, Void};
use crag_core::cores::{Named, CORE_FILE};
use crag_core::store::{stamp, Store};
use crag_core::words::{clip, many, one_line, printable};
use crag_crypto::encoding::base64;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the status is called.
pub const NAME: &str = "crag / decisions";

/// What a repository keeps its key in.
const KEY: &str = "CRAG_CHECK_KEY";

/// The box in the comment of a check that waits: GitHub tells nobody that somebody no
/// longer asks, so somebody does.
const BOX: &str = "- [ ] Look again now";
const TICKED: &str = "- [x] Look again now";

/// The second line of the comment, which nobody sees: who was asked already.
const ASKED: &str = "<!-- crag asked ";

/// What stands over a comment that could not be made again.
const OLD: &str = "crag could not look just now, so what is below may be old.";

/// What the status says while no note is about a file of the repository. That is so in
/// a new team, and also where the repository is called otherwise than in its notes.
const NONE_HERE: &str = "crag found no notes for this repository";

/// Where the default branch is in the repository the commits are fetched into.
const FROM: &str = "refs/remotes/origin";

/// What git has for a commit that does not exist.
const NO_COMMIT: &str = "0000000000000000000000000000000000000000";

/// What GitHub tells a step of a workflow, by its name.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Runs the command, says in `log` what it did, and returns the exit code: 0 once
/// every pull request has its answer.
pub fn run(asked: &Asked, env: Env, log: &mut dyn Write) -> i32 {
    run_with(asked, env, log, &ASK_AGAIN)
}

/// [`run`] with how long somebody who does not answer is waited for.
pub fn run_with(asked: &Asked, env: Env, log: &mut dyn Write, ask_again: &[Duration]) -> i32 {
    let done = Run::new(asked, env, log, ask_again).and_then(|mut run| {
        let done = run.go();
        run.end_token();
        done
    });
    match done {
        Ok(true) => 0,
        Ok(false) => UNSEEN,
        Err(why) => {
            println(log, &print::failed_text(COULD_NOT, &why));
            UNSEEN
        }
    }
}

const COULD_NOT: &str = "crag could not check the pull requests of this repository";

/// A line that stays one: GitHub takes some lines of a log for commands.
fn println(log: &mut dyn Write, line: &str) {
    let _ = writeln!(log, "{}", one_line(line));
}

// --- What an event is about

/// Which pull requests have to be looked at.
#[derive(Debug, PartialEq, Eq)]
enum About {
    /// One that was opened, changed or closed, and every other one that has one of
    /// these commits: those share a status.
    One { number: u64, shas: Vec<String> },
    /// Those that a run of the workflow that wakes this one was for. GitHub does not
    /// say which one that is when it comes from a fork, so they are found by the
    /// commit and by the branch.
    Woken {
        sha: String,
        branch: Option<(String, String)>,
        numbers: Vec<u64>,
    },
    /// One that waits in a merge queue. The commit the queue made gets the answer
    /// too.
    Queued { number: u64, sha: String },
    /// One where somebody ticked the box.
    Ticked { number: u64, by: Value },
    /// Every one. Those that passed are only looked at, unless somebody asked for this.
    All { by_hand: bool },
    /// None, and why.
    Nothing(&'static str),
}

impl About {
    fn read(name: &str, event: &Value) -> Result<About> {
        let text = |value: &Value| value.as_str().map(String::from);
        match name {
            "pull_request_target" => {
                let pull = &event["pull_request"];
                let head = text(&pull["head"]["sha"]).context("the event names no commit")?;
                let before = text(&event["before"]);
                Ok(About::One {
                    number: pull["number"]
                        .as_u64()
                        .context("the event names no pull request")?,
                    shas: [head].into_iter().chain(before).collect(),
                })
            }
            "workflow_run" => {
                let run = &event["workflow_run"];
                let sha = text(&run["head_sha"]).context("the event names no commit")?;
                let branch = text(&run["head_branch"]);
                let what = run["event"].as_str().unwrap_or_default();
                if what == "merge_group" {
                    let number = branch.as_deref().and_then(queued);
                    let number = number.context("the event names no pull request of the queue")?;
                    return Ok(About::Queued { number, sha });
                }
                if !["pull_request", "pull_request_review"].contains(&what) {
                    return Ok(About::Nothing("That run was not for a pull request."));
                }
                let from = text(&run["head_repository"]["full_name"]);
                let numbers = run["pull_requests"].as_array().into_iter().flatten();
                Ok(About::Woken {
                    sha,
                    branch: from.zip(branch),
                    numbers: numbers.filter_map(|p| p["number"].as_u64()).collect(),
                })
            }
            "issue_comment" => {
                let body = event["comment"]["body"].as_str().unwrap_or_default();
                let is_ticked = body.lines().next() == Some(print::MARK)
                    && body.lines().any(|line| line.eq_ignore_ascii_case(TICKED));
                if !is_ticked || event["issue"]["pull_request"].is_null() {
                    return Ok(About::Nothing("Nobody asked crag to look again."));
                }
                let number = event["issue"]["number"].as_u64();
                Ok(About::Ticked {
                    number: number.context("the event names no pull request")?,
                    by: event["comment"]["user"].clone(),
                })
            }
            "schedule" | "workflow_dispatch" => Ok(About::All {
                by_hand: name == "workflow_dispatch",
            }),
            other => bail!(
                "crag does not look at pull requests on the event {other:?}. It runs in a \
                 workflow of the default branch, which check/README.md in the repository of crag \
                 has in full"
            ),
        }
    }
}

impl About {
    fn is_about(&self, pull: &Pull) -> bool {
        match self {
            About::One { number, shas } => pull.number == *number || shas.contains(&pull.head.sha),
            About::Woken {
                sha,
                branch,
                numbers,
            } => {
                let head = &pull.head;
                let from = head.repo.as_ref().map(|repo| repo.full_name.as_str());
                let is_branch = |(repo, branch): &(String, String)| {
                    from == Some(repo) && head.branch == *branch
                };
                head.sha == *sha
                    || branch.as_ref().is_some_and(is_branch)
                    || numbers.contains(&pull.number)
            }
            About::Queued { number, .. } | About::Ticked { number, .. } => pull.number == *number,
            About::All { .. } => true,
            About::Nothing(_) => false,
        }
    }

    /// Whether it may be about a pull request. A run can name the commit that GitHub
    /// made to try a merge, and the repository the pull request goes into, and then
    /// only the name of the branch is left, which others can have as well. One look
    /// too many costs a few seconds, and one too few leaves an approval that was
    /// taken back.
    fn can_be_about(&self, pull: &Pull) -> bool {
        match self {
            About::Woken {
                branch: Some((_, branch)),
                ..
            } => pull.head.branch == *branch,
            _ => false,
        }
    }
}

/// The pull request a branch of the merge queue is for, as in
/// `gh-readonly-queue/main/pr-214-1f0c9e`.
fn queued(branch: &str) -> Option<u64> {
    let (_, name) = branch.rsplit_once("/pr-")?;
    name.split('-').next()?.parse().ok()
}

// --- The run

/// An answer to one pull request.
struct Answer {
    state: State,
    says: String,
    /// The comment. `None` when it could not look.
    comment: Option<print::Comment>,
    /// Whether a comment is worth writing where there is none.
    is_worth_it: bool,
    /// How much here somebody asked to be asked about, and how many other notes.
    asked: usize,
    notes: usize,
    waiting_for: Vec<String>,
    /// Who is to be asked for a review.
    asks: Vec<Ask>,
    /// What else is worth knowing.
    more: Vec<String>,
    /// Why it could not look, as whatever failed says it.
    behind: Vec<String>,
}

/// Somebody to ask for a review.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ask {
    login: String,
    /// The version they approved, when that does not count any more. Then they are
    /// asked once again.
    seen: Option<String>,
    /// Whether GitHub did not take them, and the comment calls them instead.
    is_called: bool,
}

impl Ask {
    fn is_same(&self, other: &Ask) -> bool {
        self.login.eq_ignore_ascii_case(&other.login) && self.seen == other.seen
    }

    /// Those a comment says were asked.
    fn read(comment: &str) -> Vec<Ask> {
        let line = comment.lines().nth(1).unwrap_or_default();
        let all = line
            .strip_prefix(ASKED)
            .and_then(|all| all.strip_suffix(" -->"));
        let ask = |word: &str| {
            let (word, is_called) = match word.strip_suffix('!') {
                Some(word) => (word, true),
                None => (word, false),
            };
            let (login, seen) = match word.split_once('@') {
                Some((login, seen)) => (login, Some(seen.into())),
                None => (word, None),
            };
            is_github_name(login).then(|| Ask {
                login: login.into(),
                seen,
                is_called,
            })
        };
        all.unwrap_or_default().split(' ').filter_map(ask).collect()
    }

    fn write(all: &[Ask]) -> String {
        let word = |ask: &Ask| {
            let seen = ask.seen.as_ref().map(|seen| format!("@{seen}"));
            let mark = if ask.is_called { "!" } else { "" };
            format!("{}{}{mark}", ask.login, seen.unwrap_or_default())
        };
        let all: Vec<String> = all.iter().map(word).collect();
        format!("{ASKED}{} -->", all.join(" "))
    }
}

/// From the best to the worst: a commit in two pull requests has one status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Passed,
    /// It passes where it goes, and would wait on the default branch.
    NotThere,
    Waiting,
    Unreadable,
}

/// What every pull request of the repository is looked at with.
struct Source {
    repo: Repo,
    /// The default branch, and the commit it is at.
    default: String,
    trusted: String,
    merged: Merged,
    record: Record,
    project: String,
}

/// The folder the commits are fetched into, gone when the run ends.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What there is to do.
#[derive(Default)]
struct Wanted {
    /// The pull requests to look at, those of one commit together.
    groups: Vec<Group>,
    /// The one that waits in the merge queue, and the commit the queue made of it.
    queued: Option<(u64, String)>,
}

/// The pull requests of one commit.
struct Group {
    pulls: Vec<Pull>,
    /// When the commit passed, in microseconds since the epoch, when nobody did
    /// anything since that is known here.
    passed: Option<u64>,
}

/// What the answer is written with.
struct Writer {
    github: GitHub,
    /// What GitHub calls it under what it writes.
    me: String,
    /// What GitHub calls the workflow, when that is somebody else.
    workflow: Option<String>,
    /// Whether the token was given for this run and ends with it.
    is_lent: bool,
}

struct Run<'a> {
    asked: &'a Asked,
    env: Env<'a>,
    log: &'a mut dyn Write,
    ask_again: &'a [Duration],
    /// Everything is read with this.
    github: GitHub,
    /// Who writes the answer.
    writer: Option<Writer>,
    /// The crag app, when it is known here.
    app: Option<App>,
    /// As in `acme/shop`.
    name: String,
    folder: Folder,
    /// Each pull request that was answered.
    done: Vec<(Pull, Answer)>,
    /// Whether everything could be read and written so far.
    is_whole: bool,
    /// Whether anything was said.
    has_said: bool,
    /// Who works on the repository, as far as that was asked.
    works_here: RefCell<HashMap<String, bool>>,
    /// Which branches take nothing before this check passed, as far as that was asked.
    guarded: RefCell<HashMap<String, bool>>,
}

impl<'a> Run<'a> {
    fn new(
        asked: &'a Asked,
        env: Env<'a>,
        log: &'a mut dyn Write,
        ask_again: &'a [Duration],
    ) -> Result<Run<'a>> {
        let name = said(env, "GITHUB_REPOSITORY")?;
        let token = said(env, "GITHUB_TOKEN")?;
        let api = said(env, "GITHUB_API_URL")?;
        let graphql = given(env, "GITHUB_GRAPHQL_URL");
        let github = GitHub::new(&api, graphql, &name, token, ask_again.to_vec())?;
        Ok(Run {
            asked,
            env,
            log,
            ask_again,
            github,
            writer: None,
            app: None,
            name,
            folder: new_folder(given(env, "RUNNER_TEMP"))?,
            done: Vec::new(),
            is_whole: true,
            has_said: false,
            works_here: RefCell::default(),
            guarded: RefCell::default(),
        })
    }

    fn say(&mut self, line: &str) {
        self.has_said = true;
        println(self.log, line);
    }

    /// Answers every pull request the event is about. Says whether nothing went
    /// wrong.
    fn go(&mut self) -> Result<bool> {
        let file = said(self.env, "GITHUB_EVENT_PATH")?;
        let event = std::fs::read(&file).with_context(|| format!("reading {file}"))?;
        let event = serde_json::from_slice(&event).context("the event is not JSON")?;
        let about = About::read(&said(self.env, "GITHUB_EVENT_NAME")?, &event)?;
        let Wanted { groups, queued } = self.wanted(about)?;
        if let Some(any) = groups.first().map(|group| group.pulls[0].clone()) {
            let source = self.source(&any);
            for group in groups {
                self.answer_group(&group, &source, queued.as_ref())?;
            }
        }
        if !self.has_said {
            self.say("No open pull request needs an answer.");
        }
        self.write_down()?;
        Ok(self.is_whole)
    }

    fn wanted(&mut self, about: About) -> Result<Wanted> {
        if let About::Nothing(why) = about {
            self.say(why);
            return Ok(Wanted::default());
        }
        self.have_writer()?;
        if let About::Ticked { by, .. } = &about {
            let by = serde_json::from_value::<User>(by.clone());
            if !by.is_ok_and(|user| self.own_names().iter().any(|name| user.is(name))) {
                self.say("That comment is not one that crag wrote.");
                return Ok(Wanted::default());
            }
        }
        let me = self.writer()?.me.clone();
        let mut heads: BTreeMap<String, BTreeMap<u64, Pull>> = BTreeMap::new();
        for pull in self.github.open_pulls()? {
            let head = heads.entry(pull.head.sha.clone()).or_default();
            head.insert(pull.number, pull);
        }
        let is_meant = |pull: &Pull| about.is_about(pull) || about.can_be_about(pull);
        let mut groups = Vec::new();
        for (sha, pulls) in heads {
            if !pulls.values().any(is_meant) {
                continue;
            }
            let mut passed = None;
            if about == (About::All { by_hand: false }) {
                let status = self.github.status(&sha, NAME)?;
                // One that somebody else set says nothing about what crag found.
                let status = status.filter(|s| s.state == "success" && s.is_by(&me));
                let at = status.and_then(|status| status.created_at);
                passed = at.and_then(|at| stamp::parse_iso_micros(&at));
            }
            let pulls = pulls.into_values().collect();
            groups.push(Group { pulls, passed });
        }
        groups.sort_by_key(|group| group.pulls[0].number);
        let queued = match about {
            About::Queued { number, sha } => Some((number, sha)),
            _ => None,
        };
        if let (true, Some((number, _))) = (groups.is_empty(), &queued) {
            bail!("pull request #{number} of the queue is not open");
        }
        Ok(Wanted { groups, queued })
    }

    // --- Who writes

    /// Finds what the answer is written with: a token the workflow brings, or one of the
    /// crag app, or else the one of the workflow.
    fn have_writer(&mut self) -> Result<()> {
        let own = self.github.me()?;
        let brought = given(self.env, "CRAG_TOKEN");
        let is_lent = brought.is_none();
        let log = &mut *self.log;
        // GitHub leaves out of the log what a line like this one names.
        let mut hide = |secret: &str| {
            let _ = writeln!(log, "::add-mask::{secret}");
        };
        let token = match brought {
            Some(token) => Some(token),
            None => {
                let found = app::token(self.env, self.ask_again, &mut hide);
                self.app = found.app;
                if let Some(says) = found.says {
                    self.say(&says);
                }
                found.token
            }
        };
        let github = |token: Option<String>| {
            let token = token.map_or_else(|| said(self.env, "GITHUB_TOKEN"), Ok)?;
            let api = said(self.env, "GITHUB_API_URL")?;
            let graphql = given(self.env, "GITHUB_GRAPHQL_URL");
            GitHub::new(&api, graphql, &self.name, token, self.ask_again.to_vec())
        };
        self.writer = Some(match token {
            None => Writer {
                github: github(None)?,
                me: own,
                workflow: None,
                is_lent: false,
            },
            Some(token) => {
                let github = github(Some(token))?;
                let me = github.me()?;
                Writer {
                    workflow: (me != own).then_some(own),
                    github,
                    me,
                    is_lent,
                }
            }
        });
        Ok(())
    }

    fn writer(&self) -> Result<&Writer> {
        self.writer.as_ref().context("nobody can write the answer")
    }

    /// What crag can be called under a comment of this repository.
    fn own_names(&self) -> Vec<String> {
        let writer = self.writer.iter();
        let mut names: Vec<String> = writer
            .flat_map(|w| [Some(w.me.clone()), w.workflow.clone()])
            .flatten()
            .collect();
        names.extend(self.app.as_ref().map(App::login));
        names
    }

    /// Ends a token that was given for this run.
    fn end_token(&mut self) {
        let Some(writer) = self.writer.take().filter(|writer| writer.is_lent) else {
            return;
        };
        if let Err(why) = writer.github.end_token() {
            // It ends by itself within the hour.
            self.say(&print::failed_text(
                "The token of the crag app was not ended",
                &why,
            ));
        }
    }

    // --- What it is looked at with

    fn source(&mut self, any: &Pull) -> std::result::Result<Source, Failed> {
        let base = any.base.repo.as_ref();
        let default = base.and_then(|repo| repo.default_branch.clone());
        let default = default.context("GitHub did not say which branch is the default one")?;
        let repo = Repo::empty(&self.folder.0, self.git_env()?)?;
        repo.fetch(&[to_branch(&default)])?;
        let trusted = repo.commit(&format!("{FROM}/{default}"))?;
        let merged = Merged::read(|path| repo.text(&trusted, path))?;
        let record = self.record(&repo, &trusted, &default, merged.named.as_ref());
        let record = record.map_err(unreadable)?;
        record.must_be_whole().map_err(unreadable)?;
        // Notes are saved under the name a folder of this name gets.
        let own_name = self.name.split('/').next_back().unwrap_or_default();
        let own_name = || crate::standing::slug(own_name).unwrap_or_else(|| own_name.into());
        let project = merged.project().unwrap_or_else(own_name);
        Ok(Source {
            repo,
            default,
            trusted,
            merged,
            record,
            project,
        })
    }

    /// What git is told, and nobody else on the machine: where the commits are and
    /// the token to fetch them with. No hook is run, and nobody is asked for a
    /// password. The key to the record is kept from it.
    fn git_env(&self) -> Result<Vec<(String, Option<String>)>> {
        let server = said(self.env, "GITHUB_SERVER_URL")?;
        let server = server.trim_end_matches('/');
        let token = said(self.env, "GITHUB_TOKEN")?;
        let login = base64(format!("x-access-token:{token}").as_bytes());
        let settings = [
            (
                "remote.origin.url".into(),
                format!("{server}/{}.git", self.name),
            ),
            (
                format!("http.{server}/.extraheader"),
                format!("AUTHORIZATION: basic {login}"),
            ),
            ("core.hooksPath".into(), "/dev/null".into()),
            ("credential.helper".into(), String::new()),
            ("gc.auto".into(), "0".into()),
            ("maintenance.auto".into(), "false".into()),
        ];
        let mut env = vec![
            ("GIT_CONFIG_COUNT".into(), Some(settings.len().to_string())),
            ("GIT_TERMINAL_PROMPT".into(), Some("0".into())),
            (KEY.into(), None),
            ("GITHUB_TOKEN".into(), None),
        ];
        for (n, (name, value)) in settings.into_iter().enumerate() {
            env.push((format!("GIT_CONFIG_KEY_{n}"), Some(name)));
            env.push((format!("GIT_CONFIG_VALUE_{n}"), Some(value)));
        }
        Ok(env)
    }

    /// The record, from a file on the default branch or from the team's server.
    fn record(
        &mut self,
        repo: &Repo,
        trusted: &str,
        default: &str,
        named: Option<&Named>,
    ) -> Result<Record> {
        let key = given(self.env, KEY);
        let file = self.asked.record.as_ref().map(crag_core::paths::slash);
        let (key, file) = match (key, file) {
            (Some(_), Some(_)) => {
                bail!("There is a key and a record file, and crag reads one of them. Keep one")
            }
            (None, None) => bail!(
                "This repository has no key to your team's notes. The owner of the team's core \
                 makes one with crag check key, and it is kept here as the secret {KEY}"
            ),
            given => given,
        };
        if let Some(file) = file {
            let text = repo.file(trusted, &file)?;
            let text = text.with_context(|| format!("There is no file {file} on {default}"))?;
            let record = Record::from_export(std::io::Cursor::new(text), None, named)?;
            let file = Some(file);
            return Ok(Record { file, ..record });
        }
        let key = ReadKey::read(&key.unwrap_or_default())
            .map_err(|_| anyhow!("The secret {KEY} is not a whole key. Save the line again"))?;
        let is_meant = match named {
            None => true,
            Some(Named { id: Some(id), .. }) => *id == key.id(),
            Some(Named { name, .. }) => name == key.core(),
        };
        if !is_meant {
            let name = named.map_or("", |named| &named.name);
            bail!(
                "The secret {KEY} is for another core than the one {CORE_FILE} names. Make one \
                 with crag check key {name}"
            );
        }
        let read = key.open(self.ask_again)?;
        for line in crate::core_cmd::trouble(&read.synced).lines() {
            self.say(line);
        }
        Ok(Record {
            store: Store::over(read.conn),
            core: read.core,
            is_ledger: false,
            file: None,
            waiting: read.synced.waiting,
            remarks: Vec::new(),
        })
    }

    // --- One commit, and the pull requests it is in

    fn answer_group(
        &mut self,
        group: &Group,
        source: &std::result::Result<Source, Failed>,
        queued: Option<&(u64, String)>,
    ) -> Result<()> {
        let sha = &group.pulls[0].head.sha;
        let mut looked = Vec::new();
        for listed in &group.pulls {
            let one = match source {
                Ok(source) => self.look(listed, source),
                Err(Failed { says, why }) => Ok(self.still_open(listed)?.map(|pull| {
                    let answer = Answer::unseen(says, why);
                    (pull, answer)
                })),
            };
            let one = one.unwrap_or_else(|Failed { says, why }| {
                let answer = Answer::unseen(says, &why);
                Some((listed.clone(), answer))
            });
            match one {
                Some(one) => looked.push(one),
                None => self.say(&format!(
                    "Pull request #{} was changed or closed just now. The run for that looks at \
                     it.",
                    listed.number
                )),
            }
        }
        // One that passed is not turned red by a server that is away.
        let stays = |(_, answer): &(Pull, Answer)| {
            matches!(answer.state, State::Passed | State::Unreadable)
        };
        let is_left = group.passed.is_some() && looked.iter().all(stays);
        let mut worst: Option<Written> = None;
        for (pull, answer) in looked {
            self.is_whole &= answer.comment.is_some();
            if is_left && answer.comment.is_some() {
                continue;
            }
            let mut says = format!("{}.", answer.says);
            let more = answer.more.join(" ");
            // What more there is to say can begin with the same words.
            if more.starts_with(&says) {
                says = more;
            } else if !more.is_empty() {
                says = format!("{says} {more}");
            }
            self.say(&format!("Pull request #{}. {says}", pull.number));
            for behind in &answer.behind {
                self.say(behind);
            }
            if is_left {
                self.done.push((pull, answer));
                continue;
            }
            let comment = match self.write_comment(&pull, &answer) {
                Ok(comment) => comment,
                Err(why) => {
                    self.is_whole = false;
                    self.say(&print::failed_text(
                        "crag could not write its comment",
                        &why,
                    ));
                    None
                }
            };
            // What a comment says that could not be made again may be old, so the red
            // line does not lead there.
            let comment = comment.filter(|_| answer.comment.is_some());
            let status = (answer.state, answer.says.clone(), comment);
            if let Some((_, sha)) = queued.filter(|(number, _)| *number == pull.number) {
                self.write_status(sha, &status);
            }
            if worst.as_ref().is_none_or(|(state, ..)| *state < status.0) {
                worst = Some(status);
            }
            self.done.push((pull, answer));
        }
        if let Some(status) = worst {
            self.write_status(sha, &status);
        }
        Ok(())
    }

    /// The pull request as it is now. `None` when this is not about it any more.
    fn still_open(&self, listed: &Pull) -> Result<Option<Pull>> {
        let now = self.github.pull(listed.number)?;
        Ok((now.is_open() && now.head.sha == listed.head.sha).then_some(now))
    }

    /// Looks at a pull request.
    fn look(
        &self,
        listed: &Pull,
        source: &Source,
    ) -> std::result::Result<Option<(Pull, Answer)>, Failed> {
        let repo = &source.repo;
        let (number, head) = (listed.number, &listed.head.sha);
        let take = |pull: &Pull| -> Result<String> {
            let base = &pull.base.branch;
            repo.fetch(&[
                to_branch(base),
                format!("+refs/pull/{number}/head:refs/pull/{number}/head"),
            ])?;
            repo.commit(&format!("{FROM}/{base}"))
        };
        let mut base = take(listed)?;
        if repo.find(head).is_none() {
            repo.fetch(std::slice::from_ref(head))?;
        }
        // From here on it is asked what is true, and answered at once.
        let Some(pull) = self.still_open(listed)? else {
            return Ok(None);
        };
        if pull.base.branch != listed.base.branch {
            base = take(&pull)?;
        }
        let is_private = pull.base.repo.as_ref().is_some_and(|repo| repo.private);
        let past = self.github.past(number)?;
        let mut reviews = latest(self.github.reviews(number)?);
        self.weigh(
            &mut reviews,
            &source.merged.settings,
            past.retargeted,
            is_private,
        )?;
        for review in &reviews {
            let commit = review.commit.as_deref().unwrap_or(NO_COMMIT);
            let counts = review.said == Said::Approved && review.void.is_none();
            if counts && commit != NO_COMMIT && repo.find(commit).is_none() {
                // One that is gone for good is said to be gone.
                let _ = repo.fetch(&[commit.into()]);
            }
        }
        let author = pull.user.as_ref().map(|user| user.login.clone());
        let asks = Asks {
            base,
            head: Some(repo.commit(head)?),
            author: author.clone(),
            helped: past.by,
            opened: stamp::parse_iso_micros(&pull.created_at),
            reviews,
        };
        let project = Some(source.project.as_str());
        let shown = asks.answer(repo, &source.merged, &source.record, project)?;
        let with_words = is_private || self.asked.show_words;
        let report = &shown.report;
        let is_waiting = report.is_waiting();
        let waiting_for = report.waiting_for();
        let waiting_for = waiting_for.iter().filter_map(|who| who.github.clone());
        let is_unnamed = shown.is_unnamed && report.is_empty();
        let mut answer = Answer {
            state: match is_waiting {
                true => State::Waiting,
                false => State::Passed,
            },
            says: match is_unnamed {
                true => NONE_HERE.into(),
                false => report.says_on_github(),
            },
            asked: report.asked.len(),
            notes: report.notes.len(),
            // Where nothing of a note may be shown, that there are some is no news.
            is_worth_it: !report.asked.is_empty()
                || !report.notes.is_empty() && with_words
                || !shown.edits.is_empty(),
            waiting_for: waiting_for.collect(),
            asks: match pull.draft {
                true => Vec::new(),
                false => to_ask(report, &asks.reviews, author.as_deref()),
            },
            more: print::remarks_of(&shown).into_iter().cloned().collect(),
            behind: Vec::new(),
            comment: Some(print::markdown(&shown, with_words)),
        };
        if !is_waiting && !self.is_guarded(&pull.base.branch, source)? {
            self.look_further(&mut answer, &pull, asks, source)?;
        }
        Ok(Some((pull, answer)))
    }

    /// Whether what is in a branch had to pass this check to get there. Into the default
    /// one is where the answer is for.
    fn is_guarded(&self, branch: &str, source: &Source) -> Result<bool> {
        if branch == source.default {
            return Ok(true);
        }
        let known = self.guarded.borrow().get(branch).copied();
        if let Some(known) = known {
            return Ok(known);
        }
        let is_guarded = self.github.requires(branch, NAME)?;
        self.guarded.borrow_mut().insert(branch.into(), is_guarded);
        Ok(is_guarded)
    }

    /// Compares a pull request that passes where it goes with the default branch, and says
    /// so when it would wait there. Whoever approved it was shown what it changes here, so
    /// that is no answer for there.
    fn look_further(
        &self,
        answer: &mut Answer,
        pull: &Pull,
        asks: Asks,
        source: &Source,
    ) -> std::result::Result<(), Failed> {
        let asks = Asks {
            base: source.trusted.clone(),
            reviews: Vec::new(),
            ..asks
        };
        let project = Some(source.project.as_str());
        let there = asks.answer(&source.repo, &source.merged, &source.record, project)?;
        if !there.report.is_waiting() {
            return Ok(());
        }
        let default = clip(&printable(&source.default), 40);
        let says = there.report.says();
        let whom = says.strip_suffix(" first").unwrap_or(&says);
        answer.state = State::NotThere;
        answer.says = format!("{whom} before this goes into {default}");
        answer.is_worth_it = true;
        if let Some(comment) = &mut answer.comment {
            let says = print::not_there_yet(&there.report, &pull.base.branch, &source.default);
            comment.body.push_str(&format!("\n{says}\n"));
        }
        Ok(())
    }

    /// Says of each review that could count why it does not, as far as GitHub knows.
    fn weigh(
        &self,
        reviews: &mut [Reviewed],
        settings: &Settings,
        retargeted: Option<u64>,
        is_private: bool,
    ) -> Result<()> {
        for review in reviews {
            if review.said == Said::Dismissed || !settings.can_answer(&review.by) {
                continue;
            }
            let login = review.by.to_ascii_lowercase();
            let known = self.works_here.borrow().get(&login).copied();
            let works_here = match known {
                Some(works_here) => works_here,
                None => self.github.works_here(&review.by, is_private)?,
            };
            self.works_here.borrow_mut().insert(login, works_here);
            let is_before = review
                .at
                .zip(retargeted)
                .is_some_and(|(at, then)| at < then);
            review.void = match works_here {
                false => Some(Void::NoAccess),
                true => is_before.then_some(Void::OtherBranch),
            };
        }
        Ok(())
    }

    // --- What is written

    /// Has one comment under the pull request that says this, and gives its address.
    /// There is none while there is nothing to say, and one that is there stays.
    fn write_comment(&mut self, pull: &Pull, answer: &Answer) -> Result<Option<String>> {
        let writer = self.writer()?;
        let (me, workflow) = (writer.me.clone(), writer.workflow.clone());
        let of = |name: &str| self.github.own_comments(pull.number, name, print::MARK);
        let mut found = of(&me)?;
        // Those of the time before the app wrote here, and none beside those of the app
        // while it cannot.
        let old = workflow.as_deref().map(of).transpose()?.unwrap_or_default();
        let app = self.app.as_ref().map(App::login).filter(|app| *app != me);
        let theirs = app.as_deref().map(of).transpose()?.unwrap_or_default();
        let before = [&found, &old, &theirs].into_iter().flatten().next();
        let before = before.map(|first| first.text()).unwrap_or_default();
        let asked = self.ask(pull, &answer.asks, &Ask::read(&before));
        if found.is_empty() && !theirs.is_empty() {
            self.say("The crag app wrote the comment here, and nobody else changes it.");
            return Ok(None);
        }
        let body = match &answer.comment {
            Some(comment) => whole(comment, answer, &asked),
            // It has nothing new to say, and takes the tick away so that the box can be
            // used again.
            None => as_old(&before),
        };
        let writer = self.writer()?;
        let is_new = found.is_empty() && answer.comment.is_some();
        if is_new && (answer.is_worth_it || !old.is_empty()) {
            let new = writer.github.comment(pull.number, &body)?;
            // Another run can have done the same at the same time.
            found = self.github.own_comments(pull.number, &me, print::MARK)?;
            if found.is_empty() {
                found.push(new);
            }
        }
        if found.is_empty() {
            return Ok(None);
        }
        let first = found.remove(0);
        for more in found {
            writer.github.delete_comment(more.id)?;
        }
        for one in old {
            self.github.delete_comment(one.id)?;
        }
        if first.text() != body.trim_end() {
            writer.github.change_comment(first.id, &body)?;
        }
        Ok(Some(first.html_url))
    }

    /// Asks each of these for a review once, and says who was asked by now. Without
    /// that nobody hears that they are waited for.
    fn ask(&mut self, pull: &Pull, asks: &[Ask], before: &[Ask]) -> Vec<Ask> {
        let mut asked = Vec::new();
        for ask in asks {
            if let Some(known) = before.iter().find(|known| known.is_same(ask)) {
                asked.push(known.clone());
                continue;
            }
            let is_them = |user: &User| user.login.eq_ignore_ascii_case(&ask.login);
            if pull.requested_reviewers.iter().any(is_them) {
                asked.push(ask.clone());
                continue;
            }
            let done = self
                .writer()
                .and_then(|writer| writer.github.ask_for_review(pull.number, &ask.login));
            match done {
                Ok(is_asked) => {
                    if is_asked {
                        self.say(&format!("{} was asked for a review.", ask.login));
                    }
                    asked.push(Ask {
                        is_called: !is_asked,
                        ..ask.clone()
                    });
                }
                // The next look tries again.
                Err(why) => self.say(&print::failed_text("crag could not ask for a review", &why)),
            }
        }
        asked
    }

    fn write_status(&mut self, sha: &str, status: &Written) {
        if let Err(why) = self.have_status(sha, status) {
            self.is_whole = false;
            self.say(&print::failed_text("crag could not write its status", &why));
        }
    }

    /// Has the status of a commit say this. One that says it already is left as it
    /// is.
    fn have_status(&self, sha: &str, (state, says, comment): &Written) -> Result<()> {
        // A check that waits has to be red: GitHub shows one that is pending as if it
        // was still running.
        let state = match state {
            State::Passed => "success",
            State::Waiting => "failure",
            // This one passes. It is not green for where it does not go yet.
            State::NotThere => "pending",
            State::Unreadable => "error",
        };
        let writer = self.writer()?;
        // A rule can ask for the status of the crag app, and one that somebody else set is
        // none of that.
        let is_same = self.github.status(sha, NAME)?.is_some_and(|now| {
            now.is_by(&writer.me)
                && now.state == state
                && now.description.as_deref() == Some(says)
                && (comment.is_none() || now.target_url == *comment)
        });
        if is_same {
            return Ok(());
        }
        let run = comment.clone().or_else(|| self.address_of_run());
        let github = &writer.github;
        github.set_status(sha, NAME, state, says, run.as_deref())
    }

    /// Where the summary of this run is.
    fn address_of_run(&self) -> Option<String> {
        let server = given(self.env, "GITHUB_SERVER_URL")?;
        let run = given(self.env, "GITHUB_RUN_ID")?;
        Some(format!("{server}/{}/actions/runs/{run}", self.name))
    }

    /// The summary of the run, and what later steps of the workflow can read.
    fn write_down(&mut self) -> Result<()> {
        let append = |file: Option<String>, text: &str| -> Result<()> {
            let Some(file) = file else { return Ok(()) };
            let mut open = std::fs::OpenOptions::new();
            let open = open.append(true).create(true).open(&file);
            let mut out = open.with_context(|| format!("opening {file}"))?;
            Ok(out.write_all(text.as_bytes())?)
        };
        append(given(self.env, "GITHUB_STEP_SUMMARY"), &self.summary())?;
        let all = || self.done.iter().map(|(_, answer)| answer);
        let state = match all().map(|answer| answer.state).max() {
            None | Some(State::Passed | State::NotThere) => "passed",
            Some(State::Waiting) => "waiting",
            Some(State::Unreadable) => "unreadable",
        };
        let asked: usize = all().map(|answer| answer.asked).sum();
        let notes: usize = all().map(|answer| answer.notes).sum();
        let waiting_for: BTreeSet<&str> = all()
            .flat_map(|answer| &answer.waiting_for)
            .map(String::as_str)
            .collect();
        let waiting_for: Vec<&str> = waiting_for.into_iter().collect();
        let outputs = [
            ("state", state.to_string()),
            ("asks", asked.to_string()),
            ("notes", notes.to_string()),
            ("waiting-for", waiting_for.join(",")),
        ];
        let outputs = outputs.map(|(name, value)| format!("{name}={}\n", one_line(&value)));
        append(given(self.env, "GITHUB_OUTPUT"), &outputs.concat())
    }

    /// For one pull request the whole answer, and for more of them a line each:
    /// GitHub drops a summary that is too long.
    fn summary(&self) -> String {
        let link = |pull: &Pull| format!("[#{}]({})", pull.number, pull.html_url);
        match &self.done[..] {
            [] => String::new(),
            [(pull, answer)] => {
                let says = print::plain(&answer.says);
                let mut parts = vec![format!("### Pull request {}\n\n{says}.", link(pull))];
                let comment = answer.comment.as_ref().filter(|_| answer.is_worth_it);
                if let Some(print::Comment { body, fold }) = comment {
                    let shown = body.strip_prefix(print::MARK).unwrap_or(body);
                    parts.extend([shown.trim().into(), fold.trim().into()]);
                    parts.retain(|part: &String| !part.is_empty());
                }
                // Those of the pull request itself are in its comment.
                let more = answer.more.iter().map(|more| print::plain(more));
                let is_new = |more: &String| !parts.iter().any(|part| part.contains(more));
                let more: Vec<String> = more.filter(is_new).collect();
                parts.extend(more);
                parts.join("\n\n") + "\n"
            }
            all => {
                let line = |(pull, answer): &(Pull, Answer)| {
                    format!("- {} {}\n", link(pull), print::plain(&answer.says))
                };
                let lines: String = all.iter().map(line).collect();
                let count = many(all.len(), "pull request");
                format!("### crag looked at {count}\n\n{lines}")
            }
        }
    }
}

impl Answer {
    /// One that could not look. It says what a person can act on. What was behind that
    /// is for the log.
    fn unseen(says: &str, why: &anyhow::Error) -> Answer {
        Answer {
            state: State::Unreadable,
            says: says.into(),
            comment: None,
            is_worth_it: false,
            asked: 0,
            notes: 0,
            waiting_for: Vec::new(),
            asks: Vec::new(),
            more: vec![sentence(why)],
            behind: why.chain().skip(1).map(|why| sentence(&why)).collect(),
        }
    }
}

/// A state, what it says and the comment it leads to.
type Written = (State, String, Option<String>);

/// Who is asked to review a pull request that `author` opened. GitHub lets nobody
/// review their own.
fn to_ask(
    report: &crag_core::check::Report,
    reviews: &[Reviewed],
    author: Option<&str>,
) -> Vec<Ask> {
    let mut found: Vec<Ask> = Vec::new();
    for (who, has_approved) in report.waiting().flat_map(|judged| judged.to_ask()) {
        let Some(login) = who.github.clone() else {
            continue;
        };
        let is_them = |name: &str| name.eq_ignore_ascii_case(&login);
        let is_app = login.ends_with(']');
        if is_app || author.is_some_and(is_them) || found.iter().any(|ask| is_them(&ask.login)) {
            continue;
        }
        let review = reviews.iter().find(|review| is_them(&review.by));
        let commit = review
            .filter(|_| has_approved)
            .and_then(|r| r.commit.as_ref());
        found.push(Ask {
            seen: commit.map(|commit| commit.chars().take(12).collect()),
            login,
            is_called: false,
        });
    }
    found
}

/// The comment as it is written: with who was asked, whoever has to be called, and
/// while it waits the box.
fn whole(comment: &print::Comment, answer: &Answer, asked: &[Ask]) -> String {
    let mut body = comment.body.clone();
    if !asked.is_empty() {
        let mark = format!("{}\n", print::MARK);
        body = body.replacen(&mark, &format!("{mark}{}\n", Ask::write(asked)), 1);
    }
    let mut parts = Vec::new();
    for ask in asked.iter().filter(|ask| ask.is_called) {
        parts.push(format!(
            "@{}, this pull request waits for you.\n",
            ask.login
        ));
    }
    if answer.state == State::Waiting {
        parts.push(format!("{BOX}\n"));
    }
    if !comment.fold.is_empty() {
        parts.push(comment.fold.clone());
    }
    for part in parts {
        body.push('\n');
        body.push_str(&part);
    }
    body
}

/// A comment that was made before, with a line over it that says so.
fn as_old(before: &str) -> String {
    let text = before.replace(TICKED, BOX);
    if text.lines().any(|line| line == OLD) {
        return text;
    }
    let is_mark = |line: &&str| line.starts_with("<!-- ");
    let marks = text.lines().take_while(is_mark).count();
    let (marks, rest): (Vec<_>, Vec<_>) = text.lines().enumerate().partition(|(at, _)| *at < marks);
    let join = |lines: Vec<(usize, &str)>| {
        let lines: Vec<&str> = lines.into_iter().map(|(_, line)| line).collect();
        lines.join("\n")
    };
    format!("{}\n{OLD}\n\n{}", join(marks), join(rest))
}

/// The last thing each person said in a review that is an answer. A remark is none,
/// and leaves what they said before.
fn latest(all: Vec<Review>) -> Vec<Reviewed> {
    let mut found: Vec<Reviewed> = Vec::new();
    for review in all {
        let said = match review.state.as_str() {
            "APPROVED" => Said::Approved,
            "CHANGES_REQUESTED" => Said::Refused,
            "DISMISSED" => Said::Dismissed,
            _ => continue,
        };
        let Some(user) = review.user else { continue };
        found.retain(|earlier| !earlier.by.eq_ignore_ascii_case(&user.login));
        found.push(Reviewed {
            by: user.login,
            said,
            commit: Some(review.commit_id.unwrap_or_else(|| NO_COMMIT.into())),
            at: review
                .submitted_at
                .as_deref()
                .and_then(stamp::parse_iso_micros),
            void: None,
        });
    }
    found
}

/// Fetches a branch to where [`FROM`] has it.
fn to_branch(name: &str) -> String {
    format!("+refs/heads/{name}:{FROM}/{name}")
}

pub fn given(env: Env, name: &str) -> Option<String> {
    env(name).filter(|value| !value.trim().is_empty())
}

fn said(env: Env, name: &str) -> Result<String> {
    given(env, name).with_context(|| {
        format!("{name} is not set. crag check --github runs in a workflow on GitHub")
    })
}

/// An empty folder nobody else can look into.
fn new_folder(parent: Option<String>) -> Result<Folder> {
    let parent = parent.map_or_else(std::env::temp_dir, PathBuf::from);
    let name = crate::wire::new_token()?;
    let folder = parent.join(format!("crag-check-{}", &name[..16]));
    make_private(&folder).with_context(|| format!("making {}", folder.display()))?;
    let is_empty = std::fs::read_dir(&folder)?.next().is_none();
    ensure!(is_empty, "{} is not empty", folder.display());
    Ok(Folder(folder))
}

#[cfg(unix)]
fn make_private(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(folder)
}

#[cfg(not(unix))]
fn make_private(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crag_core::check::Settings;
    use serde_json::json;

    const GUIDE: &str = include_str!("../../../../check/README.md");
    const WORKFLOW: &str = include_str!("../../../../check/workflows/crag.yml");
    const ASKS: &str = include_str!("../../../../check/workflows/crag-asks.yml");
    const FIX: &str = include_str!("../../../../check/workflows/crag-fix.yml");

    /// People copy these files, and nothing else tells them that one is out of date.
    #[test]
    fn what_people_copy_fits_the_program() {
        let version = env!("CARGO_PKG_VERSION");
        let uses = format!("uses: WhitehatD/crag/check@v{version}\n");
        assert_eq!(WORKFLOW.matches(&uses).count(), 1);
        assert_eq!(
            WORKFLOW.matches("- uses:").count(),
            1,
            "nothing is checked out"
        );
        assert!(WORKFLOW.contains(&format!("'{TICKED}'")));
        assert!(WORKFLOW.contains(&format!("secrets.{KEY} ")));
        assert!(WORKFLOW.contains("\n  id-token: write\n"), "the crag app");
        // Every comment the app writes starts a run, and must not end one that looks.
        let ticked = format!(
            "github.event.comment.user.type == 'Bot' && \
             contains(github.event.comment.body, '{TICKED}')"
        );
        let own_group = format!(
            "github.event_name == 'issue_comment' && !({ticked}) && github.run_id || \
             github.event.pull_request.number"
        );
        assert!(WORKFLOW.contains(&own_group));
        // Nor does one with the same words that somebody else wrote.
        assert_eq!(WORKFLOW.matches(&ticked).count(), 2);
        // What a pull request can change wakes the other one, and does nothing else.
        for own in ["pull_request:", "pull_request_review:", "merge_group:"] {
            assert!(!WORKFLOW.contains(own), "{own}");
        }
        assert!(WORKFLOW.contains("\n  pull_request_target:\n"));
        assert!(!ASKS.contains("secrets.") && ASKS.contains("permissions: {}"));
        assert!(ASKS.contains("name: crag asks\n"));
        assert!(WORKFLOW.contains("workflows: [crag asks]\n"));
        assert!(GUIDE.contains(NAME) && GUIDE.contains(KEY));

        let (_, settings) = GUIDE.split_once("```toml\n").unwrap();
        let (settings, _) = settings.split_once("```").unwrap();
        let settings: String = settings
            .lines()
            .map(|line| format!("{}\n", line.trim()))
            .collect();
        let settings = Settings::read(&settings).unwrap();
        assert_eq!(settings.ignore, ["**/*.lock"]);
    }

    /// It reads the status and the comment with patterns of its own.
    #[test]
    fn the_workflow_of_the_agent_reads_what_crag_writes() {
        assert!(WORKFLOW.contains("\nname: crag\n") && FIX.contains("workflows: [crag]\n"));
        assert!(WORKFLOW.contains("\n  workflow_dispatch:\n"));
        assert!(FIX.contains("gh workflow run crag.yml\n"));
        for pattern in [
            format!("context(name: \"{NAME}\")"),
            format!("$lines[0] == \"{}\"", print::MARK),
            format!("startswith(\"{ASKED}\")"),
            format!("ltrimstr(\"{ASKED}\") | rtrimstr(\" -->\")"),
            format!("{}|@)", BOX.replace("- [ ]", "- \\\\[.\\\\]")),
            "^crag (does not know who|only guesses that) ".into(),
        ] {
            assert!(FIX.contains(&pattern), "{pattern}");
        }
        assert!(GUIDE.contains("workflows/crag-fix.yml"));

        // What runs code of a pull request can write nothing, and what can write runs none.
        let (find, rest) = FIX.split_once("\n  repair:\n").unwrap();
        let (repair, push) = rest.split_once("\n  push:\n").unwrap();
        assert!(!repair.contains(": write") && repair.contains("persist-credentials: false"));
        assert!(repair.contains("secrets.") && repair.contains("env.TEST"));
        for writes in [find, push] {
            assert!(!writes.contains("secrets.") && !writes.contains("env.TEST"));
        }
        assert!(FIX.contains("\npermissions: {}\n") && !FIX.contains("id-token"));
    }

    fn about(name: &str, event: Value) -> About {
        About::read(name, &event).unwrap()
    }

    #[test]
    fn an_event_says_which_pull_requests_to_look_at() {
        let run = |what: &str, branch: &str| {
            json!({ "workflow_run": {
                "event": what, "head_sha": "abc", "head_branch": branch,
                "head_repository": { "full_name": "sarahjones/shop" },
                "pull_requests": [{ "number": 7 }],
            }})
        };
        let woken = About::Woken {
            sha: "abc".into(),
            branch: Some(("sarahjones/shop".into(), "rework".into())),
            numbers: vec![7],
        };
        for what in ["pull_request", "pull_request_review"] {
            assert_eq!(about("workflow_run", run(what, "rework")), woken);
        }
        let queue = "gh-readonly-queue/release/pr-9-fixes/pr-214-0a1b2c";
        let queued = About::Queued {
            number: 214,
            sha: "abc".into(),
        };
        assert_eq!(about("workflow_run", run("merge_group", queue)), queued);
        assert!(About::read("workflow_run", &run("merge_group", "main")).is_err());
        assert!(matches!(
            about("workflow_run", run("push", "main")),
            About::Nothing(_)
        ));
        for (name, by_hand) in [("schedule", false), ("workflow_dispatch", true)] {
            assert_eq!(about(name, json!({})), About::All { by_hand });
        }
        let pull = json!({ "number": 7, "head": { "sha": "abc" } });
        let pushed = json!({ "action": "synchronize", "before": "old", "pull_request": pull });
        let one = About::One {
            number: 7,
            shas: vec!["abc".into(), "old".into()],
        };
        assert_eq!(about("pull_request_target", pushed), one);
        // The workflow of a pull request is one its author can change.
        for name in ["pull_request", "push"] {
            let why = About::read(name, &json!({})).unwrap_err().to_string();
            assert!(why.contains("a workflow of the default branch"), "{why}");
        }
    }

    #[test]
    fn a_comment_asks_for_a_look_once_its_box_is_ticked() {
        let edited = |body: &str, issue: Value| {
            let comment = json!({ "body": body, "user": { "login": "crag[bot]" } });
            about(
                "issue_comment",
                json!({ "comment": comment, "issue": issue }),
            )
        };
        let pull = || json!({ "number": 7, "pull_request": {} });
        let ticked = format!("{}\nWords\r\n\r\n- [X] Look again now\r\n", print::MARK);
        let asks = |about: &About| matches!(about, About::Ticked { number: 7, .. });
        assert!(asks(&edited(&ticked, pull())));
        for body in [
            format!("{}\n{BOX}", print::MARK),
            format!("{}\n> {TICKED}", print::MARK),
            format!("Hello\n{TICKED}"),
        ] {
            assert!(!asks(&edited(&body, pull())), "{body}");
        }
        // The same in an issue is about no pull request.
        assert!(!asks(&edited(&ticked, json!({ "number": 7 }))));
    }

    #[test]
    fn who_was_asked_is_read_back_from_the_comment() {
        let ask = |login: &str, seen: Option<&str>, is_called| Ask {
            login: login.into(),
            seen: seen.map(String::from),
            is_called,
        };
        let all = [
            ask("emilycarter", None, false),
            ask("josh-m", Some("0a1b2c3d4e5f"), true),
        ];
        let line = Ask::write(&all);
        assert_eq!(line, "<!-- crag asked emilycarter josh-m@0a1b2c3d4e5f! -->");
        let comment = format!("{}\n{line}\nWords", print::MARK);
        assert_eq!(Ask::read(&comment), all);
        for odd in ["", "<!-- crag check -->", "a\n<!-- crag asked --x y$ -->"] {
            assert_eq!(Ask::read(odd), []);
        }
    }

    #[test]
    fn the_last_answer_of_each_person_counts_and_a_remark_is_none() {
        let review = |by: Option<&str>, state: &str, commit: Option<&str>| {
            let user = by.map(|login| json!({ "login": login, "type": "User" }));
            let review = json!({ "user": user, "state": state, "commit_id": commit });
            serde_json::from_value::<Review>(review).unwrap()
        };
        let all = vec![
            review(Some("emily"), "APPROVED", Some("a")),
            review(Some("josh"), "CHANGES_REQUESTED", Some("a")),
            review(Some("Emily"), "COMMENTED", Some("b")),
            review(Some("Josh"), "APPROVED", None),
            review(None, "APPROVED", Some("a")),
            review(Some("sarah"), "DISMISSED", Some("a")),
            review(Some("sarah"), "PENDING", None),
        ];
        let said: Vec<_> = latest(all)
            .into_iter()
            .map(|r| (r.by, r.said, r.commit.unwrap()))
            .collect();
        assert_eq!(
            said,
            [
                ("emily".into(), Said::Approved, "a".into()),
                ("Josh".into(), Said::Approved, NO_COMMIT.into()),
                ("sarah".into(), Said::Dismissed, "a".to_string()),
            ]
        );
    }
}
