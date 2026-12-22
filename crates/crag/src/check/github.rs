//! `crag check --github`: gives the pull requests an event is about their answer,
//! as one comment and one status.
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

use super::api::{GitHub, Pull, Review};
use super::print::{self, sentence};
use super::{unreadable, Asked, Asks, Failed, Merged, Record, Repo, Reviewed};
use super::{INCOMPLETE, UNSEEN};
use crate::sync::{ReadKey, ASK_AGAIN};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::check::Said;
use crag_core::cores::{Named, CORE_FILE};
use crag_core::store::{stamp, Store};
use crag_core::words::{many, one_line};
use crag_crypto::encoding::base64;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the status is called.
pub const NAME: &str = "crag / decisions";

/// What a repository keeps its key in.
const KEY: &str = "CRAG_CHECK_KEY";

/// The box in the comment of a check that waits: GitHub tells nobody that a note was
/// saved, so somebody does.
const BOX: &str = "- [ ] Look again now";
const TICKED: &str = "- [x] Look again now";

/// Where the default branch is in the repository the commits are fetched into.
const FROM: &str = "refs/remotes/origin";

/// What git has for a commit that does not exist.
const NO_COMMIT: &str = "0000000000000000000000000000000000000000";

/// What GitHub tells a step of a workflow, by its name.
type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Runs the command, says in `log` what it did, and returns the exit code: 0 once
/// every pull request has its answer.
pub fn run(asked: &Asked, env: Env, log: &mut dyn Write) -> i32 {
    run_with(asked, env, log, &ASK_AGAIN)
}

/// [`run`] with how long somebody who does not answer is waited for.
pub fn run_with(asked: &Asked, env: Env, log: &mut dyn Write, ask_again: &[Duration]) -> i32 {
    let done = Run::new(asked, env, log, ask_again).and_then(Run::go);
    let code = match done {
        Ok(true) => 0,
        Ok(false) => UNSEEN,
        Err(why) => {
            println(log, &print::failed_text(COULD_NOT, &why));
            UNSEEN
        }
    };
    if asked.warn {
        return 0;
    }
    code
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
    /// Every one that waits or has no answer.
    Unanswered,
    /// None, and why.
    Nothing(&'static str),
}

impl About {
    fn read(name: &str, event: &Value) -> Result<About> {
        let text = |value: &Value| value.as_str().map(String::from);
        match name {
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
            "schedule" | "workflow_dispatch" => Ok(About::Unanswered),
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
            About::Unanswered => true,
            About::Nothing(_) => false,
        }
    }

    /// Whether it may be about a pull request, when it is about none for certain. A
    /// run can name the commit that GitHub made to try a merge, and the repository
    /// the pull request goes into. One look too many costs a few seconds, and one too
    /// few leaves an approval without an answer.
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
    comment: Option<String>,
    decisions: usize,
    waiting_for: Vec<String>,
    /// What else is worth knowing.
    more: Vec<String>,
    /// Why it could not look, as whatever failed says it.
    behind: Vec<String>,
}

/// From the best to the worst: a commit in two pull requests has one status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Passed,
    Waiting,
    Unreadable,
}

/// What every pull request of the repository is looked at with.
struct Source {
    repo: Repo,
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
    groups: Vec<Vec<Pull>>,
    /// The one that waits in the merge queue, and the commit the queue made of it.
    queued: Option<(u64, String)>,
}

struct Run<'a> {
    asked: &'a Asked,
    env: Env<'a>,
    log: &'a mut dyn Write,
    ask_again: &'a [Duration],
    github: GitHub,
    /// As in `acme/shop`.
    name: String,
    folder: Folder,
    me: Option<String>,
    /// Each pull request that was answered.
    done: Vec<(Pull, Answer)>,
    /// Whether everything could be read and written so far.
    is_whole: bool,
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
            name,
            folder: new_folder(given(env, "RUNNER_TEMP"))?,
            me: None,
            done: Vec::new(),
            is_whole: true,
        })
    }

    fn say(&mut self, line: &str) {
        println(self.log, line);
    }

    /// Answers every pull request the event is about. Says whether nothing went
    /// wrong.
    fn go(mut self) -> Result<bool> {
        let file = said(self.env, "GITHUB_EVENT_PATH")?;
        let event = std::fs::read(&file).with_context(|| format!("reading {file}"))?;
        let event = serde_json::from_slice(&event).context("the event is not JSON")?;
        let about = About::read(&said(self.env, "GITHUB_EVENT_NAME")?, &event)?;
        let Wanted { groups, queued } = self.wanted(about)?;
        if !groups.is_empty() {
            let any = groups[0][0].clone();
            let source = self.source(&any);
            for group in groups {
                self.answer_group(&group, &source, queued.as_ref())?;
            }
        }
        self.write_down()?;
        Ok(self.is_whole)
    }

    fn wanted(&mut self, about: About) -> Result<Wanted> {
        if let About::Nothing(why) = about {
            self.say(why);
            return Ok(Wanted::default());
        }
        if let About::Ticked { by, .. } = &about {
            let me = self.me()?;
            let by = serde_json::from_value::<super::api::User>(by.clone());
            if !by.is_ok_and(|user| user.is(&me)) {
                self.say("That comment is not one that crag wrote.");
                return Ok(Wanted::default());
            }
        }
        let mut heads: BTreeMap<String, BTreeMap<u64, Pull>> = BTreeMap::new();
        for pull in self.github.open_pulls()? {
            let head = heads.entry(pull.head.sha.clone()).or_default();
            head.insert(pull.number, pull);
        }
        let mut open = heads.values().flat_map(BTreeMap::values);
        let is_known = open.any(|pull| about.is_about(pull));
        let is_meant = |pull: &Pull| match is_known {
            true => about.is_about(pull),
            false => about.can_be_about(pull),
        };
        let mut groups = Vec::new();
        for (sha, pulls) in heads {
            if !pulls.values().any(is_meant) {
                continue;
            }
            // One that passed is not turned red by nobody having done anything.
            if about == About::Unanswered {
                let status = self.github.status(&sha, NAME)?;
                if status.is_some_and(|status| status.state == "success") {
                    continue;
                }
            }
            groups.push(pulls.into_values().collect());
        }
        groups.sort_by_key(|pulls: &Vec<Pull>| pulls[0].number);
        let queued = match about {
            About::Queued { number, sha } => Some((number, sha)),
            _ => None,
        };
        if groups.is_empty() {
            match &queued {
                Some((number, _)) => bail!("pull request #{number} of the queue is not open"),
                None => self.say("No open pull request needs an answer."),
            }
        }
        Ok(Wanted { groups, queued })
    }

    fn me(&mut self) -> Result<String> {
        if self.me.is_none() {
            self.me = Some(self.github.me()?);
        }
        self.me.clone().context("GitHub did not say who this is")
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
        let own_name = || self.name.split('/').next_back().unwrap_or_default().into();
        let project = merged.project().unwrap_or_else(own_name);
        Ok(Source {
            repo,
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
                "This repository has no key to your team's decisions. The owner of the team's \
                 core makes one with crag check key, and it is kept here as the secret {KEY}"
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
        let mut remarks = Vec::new();
        if read.synced.waiting > 0 {
            remarks.push(INCOMPLETE.into());
        }
        Ok(Record {
            store: Store::over(read.conn),
            core: read.core,
            is_ledger: false,
            file: None,
            remarks,
        })
    }

    // --- One commit, and the pull requests it is in

    fn answer_group(
        &mut self,
        group: &[Pull],
        source: &std::result::Result<Source, Failed>,
        queued: Option<&(u64, String)>,
    ) -> Result<()> {
        let sha = &group[0].head.sha;
        let mut worst: Option<(State, String, Option<String>)> = None;
        for listed in group {
            let looked = match source {
                Ok(source) => self.look(listed, source),
                Err(Failed { says, why }) => Ok(self.still_open(listed)?.map(|pull| {
                    let answer = Answer::unseen(says, why);
                    (pull, answer)
                })),
            };
            let looked = looked.unwrap_or_else(|Failed { says, why }| {
                let answer = Answer::unseen(says, &why);
                Some((listed.clone(), answer))
            });
            let Some((pull, answer)) = looked else {
                let number = listed.number;
                self.say(&format!(
                    "Pull request #{number} was changed or closed just now. The run for that looks \
                     at it."
                ));
                continue;
            };
            let more: String = answer.more.iter().map(|more| format!(" {more}")).collect();
            self.say(&format!(
                "Pull request #{}. {}.{more}",
                pull.number, answer.says
            ));
            for behind in &answer.behind {
                self.say(behind);
            }
            self.is_whole &= answer.comment.is_some();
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
        let reviews = latest(self.github.reviews(number)?);
        for review in &reviews {
            let commit = review.commit.as_deref().unwrap_or(NO_COMMIT);
            if review.said == Said::Approved && commit != NO_COMMIT && repo.find(commit).is_none() {
                // One that is gone for good is said to be gone.
                let _ = repo.fetch(&[commit.into()]);
            }
        }
        let asks = Asks {
            base,
            head: Some(repo.commit(head)?),
            author: pull.user.as_ref().map(|user| user.login.clone()),
            opened: stamp::parse_iso_micros(&pull.created_at),
            reviews,
            warn: self.asked.warn,
        };
        let project = Some(source.project.as_str());
        let shown = asks.answer(repo, &source.merged, &source.record, project)?;
        let is_private = pull.base.repo.as_ref().is_some_and(|repo| repo.private);
        let with_words = is_private || self.asked.show_words;
        let report = &shown.report;
        let is_waiting = report.is_waiting();
        let mut comment = print::markdown(&shown, with_words);
        if is_waiting {
            comment.push_str(&format!("\n{BOX}\n"));
        }
        let waiting_for = report.waiting_for();
        let waiting_for = waiting_for.iter().filter_map(|who| who.github.clone());
        let answer = Answer {
            state: match is_waiting {
                true => State::Waiting,
                false => State::Passed,
            },
            says: report.says(),
            decisions: report.decisions.len(),
            waiting_for: waiting_for.collect(),
            more: report.remarks.clone(),
            behind: Vec::new(),
            comment: Some(comment),
        };
        Ok(Some((pull, answer)))
    }

    // --- What is written

    /// Has one comment under the pull request that says this, and gives its address.
    /// There is none while no decision applies, and one that is there stays.
    fn write_comment(&mut self, pull: &Pull, answer: &Answer) -> Result<Option<String>> {
        let me = self.me()?;
        let own = |github: &GitHub| github.own_comments(pull.number, &me, print::MARK);
        let mut found = own(&self.github)?;
        if let (true, Some(body), true) = (found.is_empty(), &answer.comment, answer.decisions > 0)
        {
            let new = self.github.comment(pull.number, body)?;
            // Another run can have done the same at the same time.
            found = own(&self.github)?;
            if found.is_empty() {
                found.push(new);
            }
        }
        if found.is_empty() {
            return Ok(None);
        }
        let first = found.remove(0);
        for more in found {
            self.github.delete_comment(more.id)?;
        }
        // One that could not look has nothing new to say, and takes the tick away so
        // that the box can be used again.
        let text = first.text();
        let body = match &answer.comment {
            Some(body) => body.clone(),
            None => text.replace(TICKED, BOX),
        };
        if text != body.trim_end() {
            self.github.change_comment(first.id, &body)?;
        }
        Ok(Some(first.html_url))
    }

    fn write_status(&mut self, sha: &str, status: &(State, String, Option<String>)) {
        if let Err(why) = self.have_status(sha, status) {
            self.is_whole = false;
            self.say(&print::failed_text("crag could not write its status", &why));
        }
    }

    /// Has the status of a commit say this. One that says it already is left as it
    /// is.
    fn have_status(
        &self,
        sha: &str,
        (state, says, comment): &(State, String, Option<String>),
    ) -> Result<()> {
        // A check that waits has to be red: GitHub shows one that is pending as if it
        // was still running.
        let state = match state {
            State::Passed => "success",
            State::Waiting => "failure",
            State::Unreadable if self.asked.warn => "success",
            State::Unreadable => "error",
        };
        let is_same = self.github.status(sha, NAME)?.is_some_and(|now| {
            now.state == state
                && now.description.as_deref() == Some(says)
                && (comment.is_none() || now.target_url == *comment)
        });
        if is_same {
            return Ok(());
        }
        let run = comment.clone().or_else(|| self.address_of_run());
        let github = &self.github;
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
            None | Some(State::Passed) => "passed",
            Some(State::Waiting) => "waiting",
            Some(State::Unreadable) => "unreadable",
        };
        let decisions: usize = all().map(|answer| answer.decisions).sum();
        let waiting_for: BTreeSet<&str> = all()
            .flat_map(|answer| &answer.waiting_for)
            .map(String::as_str)
            .collect();
        let waiting_for: Vec<&str> = waiting_for.into_iter().collect();
        let outputs = [
            ("state", state.to_string()),
            ("decisions", decisions.to_string()),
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
                if let (Some(comment), true) = (&answer.comment, answer.decisions > 0) {
                    let shown = comment.strip_prefix(print::MARK).unwrap_or(comment);
                    parts.push(shown.trim_end().trim_end_matches(BOX).trim().into());
                } else {
                    parts.extend(answer.more.iter().map(|more| print::plain(more)));
                }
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
            decisions: 0,
            waiting_for: Vec::new(),
            more: vec![sentence(why)],
            behind: why.chain().skip(1).map(|why| sentence(&why)).collect(),
        }
    }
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
        });
    }
    found
}

/// Fetches a branch to where [`FROM`] has it.
fn to_branch(name: &str) -> String {
    format!("+refs/heads/{name}:{FROM}/{name}")
}

fn given(env: Env, name: &str) -> Option<String> {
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
    let name = crate::auth::new_token()?;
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
        for trusted in [
            "pull_request:",
            "pull_request_target:",
            "pull_request_review:",
        ] {
            assert!(!WORKFLOW.contains(trusted), "{trusted}");
        }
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
        for name in ["schedule", "workflow_dispatch"] {
            assert_eq!(about(name, json!({})), About::Unanswered);
        }
        // The workflow of a pull request is one its author can change.
        for name in ["pull_request", "pull_request_target", "push"] {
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
