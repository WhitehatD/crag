//! The calls to GitHub that `crag check --github` makes: they read pull requests
//! and who said what about them, write one comment and one status, and ask for a review.
//!
//! Everything read here was written by somebody else, and stays data. A name is
//! compared and never made into an address, and an id of a commit goes into one
//! only once it looks like that.

use anyhow::{anyhow, bail, ensure, Context, Result};
use crag_core::check::is_github_name;
use crag_core::store::stamp::parse_iso_micros;
use crag_core::words::printable;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

/// A repository on GitHub, as the token may use it.
pub struct GitHub {
    /// As in `https://api.github.com/repos/acme/shop`.
    repo: String,
    /// As in `https://api.github.com`.
    api: String,
    owner: String,
    name: String,
    graphql: String,
    token: String,
    agent: ureq::Agent,
    /// How long GitHub is waited for before something is read again.
    ask_again: Vec<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct User {
    pub login: String,
    #[serde(default, rename = "type")]
    kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Pull {
    pub number: u64,
    pub html_url: String,
    state: String,
    /// `None` for somebody who is not on GitHub any more.
    pub user: Option<User>,
    pub created_at: String,
    pub head: Side,
    pub base: Side,
    /// Whoever opened it is not done yet, and nobody is asked to look.
    #[serde(default)]
    pub draft: bool,
    /// Who was asked for a review and has given none since.
    #[serde(default)]
    pub requested_reviewers: Vec<User>,
}

/// What GitHub knows of how a pull request came to be.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Past {
    /// When it was last made to go into another branch, in microseconds since the
    /// epoch.
    pub retargeted: Option<u64>,
    /// Who its commits are by. A commit says that of itself, and anybody can say
    /// anything.
    pub by: Vec<String>,
}

/// One of the two branches of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Side {
    #[serde(rename = "ref")]
    pub branch: String,
    pub sha: String,
    /// `None` for a fork that is deleted.
    pub repo: Option<Repository>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Repository {
    pub full_name: String,
    /// Not said is public: that is the one with less to show.
    #[serde(default)]
    pub private: bool,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Review {
    pub user: Option<User>,
    pub state: String,
    pub commit_id: Option<String>,
    pub submitted_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Comment {
    pub id: u64,
    pub html_url: String,
    pub user: Option<User>,
    body: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Status {
    context: String,
    pub state: String,
    pub description: Option<String>,
    pub target_url: Option<String>,
    pub created_at: Option<String>,
    /// Who set it. Anybody who may write in the repository can.
    creator: Option<User>,
}

impl Status {
    pub fn is_by(&self, me: &str) -> bool {
        self.creator.as_ref().is_some_and(|user| user.is(me))
    }
}

impl Pull {
    pub fn is_open(&self) -> bool {
        self.state == "open"
    }
}

impl Comment {
    /// What it says. GitHub gives lines that end in two characters once somebody
    /// wrote in it on the website.
    pub fn text(&self) -> String {
        let body = self.body.as_deref().unwrap_or_default();
        body.replace("\r\n", "\n").trim_end().to_string()
    }
}

/// What GitHub answered instead of doing what it was asked.
#[derive(Debug)]
struct Refused {
    status: u16,
    why: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GitHub refused it ({}): {}", self.status, self.why)
    }
}

impl std::error::Error for Refused {}

/// The most of a reply that is read: a hundred of anything, each as long as it can
/// be.
const REPLY_MAX: u64 = 64 << 20;

/// How many of something one reply has.
const PAGE: usize = 100;

const VIEWER: &str = "query { viewer { login } }";

/// Those who wrote a commit with somebody else are only told here.
const PAST: &str = "\
query($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      timelineItems(itemTypes: [BASE_REF_CHANGED_EVENT], last: 1) {
        nodes { ... on BaseRefChangedEvent { createdAt } }
      }
      commits(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          commit {
            authors(first: 20) { nodes { user { login } } }
            committer { user { login } }
          }
        }
      }
    }
  }
}";

impl GitHub {
    pub fn new(
        api: &str,
        graphql: Option<String>,
        repo: &str,
        token: String,
        ask_again: Vec<Duration>,
    ) -> Result<GitHub> {
        let api = api.trim_end_matches('/');
        let is_name = |part: &str| {
            let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
            !part.is_empty() && part.chars().all(is_plain)
        };
        let parts = repo.split_once('/');
        let parts = parts.filter(|(owner, name)| is_name(owner) && is_name(name));
        let (owner, name) =
            parts.with_context(|| format!("{repo:?} is no repository. That is owner/name"))?;
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(60))
            .timeout_write(Duration::from_secs(60))
            // The token is for GitHub alone.
            .redirects(0)
            .user_agent("crag")
            .build();
        Ok(GitHub {
            repo: format!("{api}/repos/{repo}"),
            api: api.into(),
            owner: owner.into(),
            name: name.into(),
            graphql: graphql.unwrap_or_else(|| format!("{api}/graphql")),
            token,
            agent,
            ask_again,
        })
    }

    fn call(&self, method: &str, url: &str, body: Option<&Value>) -> Result<Value> {
        let request = self
            .agent
            .request(method, url)
            .set("authorization", &format!("Bearer {}", self.token))
            .set("accept", "application/vnd.github+json")
            .set("x-github-api-version", "2022-11-28");
        let reply = match body {
            Some(body) => request
                .set("content-type", "application/json")
                .send_bytes(&serde_json::to_vec(body)?),
            None => request.call(),
        };
        let read = |reply: ureq::Response| -> Result<Value> {
            let mut text = Vec::new();
            reply.into_reader().take(REPLY_MAX).read_to_end(&mut text)?;
            match text.is_empty() {
                true => Ok(Value::Null),
                false => Ok(serde_json::from_slice(&text)?),
            }
        };
        match reply {
            Ok(reply) if (200..300).contains(&reply.status()) => {
                read(reply).context("GitHub's reply cannot be read")
            }
            Ok(reply) | Err(ureq::Error::Status(_, reply)) => {
                let status = reply.status();
                let said = read(reply).unwrap_or_default();
                let why = printable(said["message"].as_str().unwrap_or("it gave no reason"));
                Err(anyhow!(Refused { status, why }))
            }
            Err(why) => bail!("GitHub did not answer: {why}"),
        }
    }

    fn get(&self, url: &str) -> Result<Value> {
        self.patiently(|| self.call("GET", url, None))
    }

    /// Reads something, and once more when GitHub did not answer or failed.
    fn patiently(&self, read: impl Fn() -> Result<Value>) -> Result<Value> {
        for wait in &self.ask_again {
            match read() {
                Err(why) if why.downcast_ref().is_none_or(|r: &Refused| r.status >= 500) => {
                    std::thread::sleep(*wait);
                }
                done => return done,
            }
        }
        read()
    }

    fn query(&self, query: &str, variables: Value) -> Result<Value> {
        let asks = json!({ "query": query, "variables": variables });
        let mut reply = self.patiently(|| self.call("POST", &self.graphql, Some(&asks)))?;
        if let Some(why) = reply["errors"][0]["message"].as_str() {
            bail!("GitHub did not answer the question: {}", printable(why));
        }
        Ok(reply["data"].take())
    }

    /// Every page of a list.
    fn all<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        self.pages(path, |_| false)
    }

    /// The pages of a list up to the one `is_enough` says yes to.
    fn pages<T: DeserializeOwned>(
        &self,
        path: &str,
        is_enough: impl Fn(&[T]) -> bool,
    ) -> Result<Vec<T>> {
        let mut found = Vec::new();
        let and = if path.contains('?') { '&' } else { '?' };
        for page in 1.. {
            let url = format!("{}{path}{and}per_page={PAGE}&page={page}", self.repo);
            let list: Vec<T> = serde_json::from_value(self.get(&url)?)
                .with_context(|| format!("GitHub's reply about {path} is not one crag reads"))?;
            let is_last = list.len() < PAGE || is_enough(&list);
            found.extend(list);
            if is_last {
                break;
            }
        }
        Ok(found)
    }

    // --- What is asked

    pub fn open_pulls(&self) -> Result<Vec<Pull>> {
        self.all("/pulls?state=open&sort=created&direction=desc")
    }

    pub fn pull(&self, number: u64) -> Result<Pull> {
        let reply = self.get(&format!("{}/pulls/{number}", self.repo))?;
        serde_json::from_value(reply).context("GitHub's reply is not one crag reads")
    }

    /// Everything said in the reviews of a pull request, the oldest first.
    pub fn reviews(&self, number: u64) -> Result<Vec<Review>> {
        self.all(&format!("/pulls/{number}/reviews"))
    }

    /// Who the token belongs to, as GitHub names them under what they write.
    pub fn me(&self) -> Result<String> {
        let reply = self.query(VIEWER, json!({}))?;
        let login = reply["viewer"]["login"].as_str();
        Ok(login
            .context("GitHub did not say whose token this is")?
            .into())
    }

    /// How a pull request came to be.
    pub fn past(&self, number: u64) -> Result<Past> {
        let mut past = Past::default();
        let mut after = Value::Null;
        loop {
            let variables = json!({
                "owner": self.owner, "name": self.name, "number": number, "after": after,
            });
            let mut reply = self.query(PAST, variables)?;
            let pull = reply["repository"]["pullRequest"].take();
            ensure!(pull.is_object(), "GitHub's reply is not one crag reads");
            let changed = pull["timelineItems"]["nodes"][0]["createdAt"].as_str();
            past.retargeted = changed.and_then(parse_iso_micros);
            let commits = &pull["commits"];
            for node in commits["nodes"].as_array().into_iter().flatten() {
                let commit = &node["commit"];
                let authors = commit["authors"]["nodes"].as_array().into_iter().flatten();
                for who in authors.chain([&commit["committer"]]) {
                    let login = who["user"]["login"].as_str().map(String::from);
                    past.by
                        .extend(login.filter(|login| !past.by.contains(login)));
                }
            }
            let page = &commits["pageInfo"];
            if page["hasNextPage"] != true || !page["endCursor"].is_string() {
                return Ok(past);
            }
            after = page["endCursor"].clone();
        }
    }

    /// Whether somebody is one of those who work on the repository: whoever may write
    /// in it, and in one that is not public whoever can see it.
    pub fn works_here(&self, login: &str, is_private: bool) -> Result<bool> {
        if !is_github_name(login) || login.ends_with(']') {
            // An app has no permission of its own to ask about. It can only review
            // where somebody let it in.
            return Ok(login.ends_with("[bot]"));
        }
        let url = format!("{}/collaborators/{login}/permission", self.repo);
        let reply = match self.get(&url) {
            Err(why) if status_of(&why) == Some(404) => return Ok(false),
            reply => reply.context("GitHub did not say who works on this repository")?,
        };
        Ok(match reply["permission"].as_str() {
            Some("admin" | "write") => true,
            Some("read") => is_private || reply["role_name"] == "triage",
            _ => false,
        })
    }

    /// The comments on a pull request that `me` wrote and that start with this line,
    /// the oldest first. Anybody can write the same line.
    pub fn own_comments(&self, number: u64, me: &str, first_line: &str) -> Result<Vec<Comment>> {
        let all: Vec<Comment> = self.all(&format!("/issues/{number}/comments"))?;
        let is_own = |comment: &Comment| {
            let by = comment.user.as_ref();
            let starts = comment.text().lines().next() == Some(first_line);
            starts && by.is_some_and(|user| user.is(me))
        };
        let mut own: Vec<Comment> = all.into_iter().filter(is_own).collect();
        own.sort_by_key(|comment| comment.id);
        Ok(own)
    }

    /// The newest status of this name on a commit, which is the one GitHub goes by. It is
    /// looked for in the list of all of them: the short one leaves out who set it.
    pub fn status(&self, sha: &str, context: &str) -> Result<Option<Status>> {
        let path = format!("/commits/{}/statuses", hex(sha)?);
        // GitHub reads the name without regard to case.
        let is_this = |status: &Status| status.context.eq_ignore_ascii_case(context);
        let all: Vec<Status> = self.pages(&path, |page: &[Status]| page.iter().any(is_this))?;
        Ok(all.into_iter().find(is_this))
    }

    /// Whether a branch takes nothing before the check of this name passed, by a rule of
    /// the repository or by the older settings of the branch.
    pub fn requires(&self, branch: &str, context: &str) -> Result<bool> {
        let branch = in_address(branch);
        let is_this = |name: &Value| {
            let name = name.as_str();
            name.is_some_and(|name| name.eq_ignore_ascii_case(context))
        };
        let has = |checks: &Value| {
            let mut checks = checks.as_array().into_iter().flatten();
            checks.any(|check| is_this(check) || is_this(&check["context"]))
        };
        // Whoever may not be told, or a branch that is gone, has no rule crag can go by.
        let known = |reply: Result<Value>| match reply {
            Err(why) if matches!(status_of(&why), Some(403 | 404)) => Ok(Value::Null),
            reply => reply.context("GitHub did not say what a branch requires"),
        };
        let rules = format!("{}/rules/branches/{branch}?per_page={PAGE}", self.repo);
        let rules = known(self.get(&rules))?;
        let mut rules = rules.as_array().into_iter().flatten();
        if rules.any(|rule| has(&rule["parameters"]["required_status_checks"])) {
            return Ok(true);
        }
        let there = known(self.get(&format!("{}/branches/{branch}", self.repo)))?;
        let checks = &there["protection"]["required_status_checks"];
        Ok(has(&checks["checks"]) || has(&checks["contexts"]))
    }

    // --- What is written

    pub fn comment(&self, number: u64, body: &str) -> Result<Comment> {
        let url = format!("{}/issues/{number}/comments", self.repo);
        let reply = self.call("POST", &url, Some(&json!({ "body": body })));
        serde_json::from_value(needs(reply, "pull-requests")?)
            .context("GitHub's reply is not one crag reads")
    }

    pub fn change_comment(&self, id: u64, body: &str) -> Result<()> {
        let url = format!("{}/issues/comments/{id}", self.repo);
        let reply = self.call("PATCH", &url, Some(&json!({ "body": body })));
        needs(reply, "pull-requests").map(drop)
    }

    pub fn delete_comment(&self, id: u64) -> Result<()> {
        let url = format!("{}/issues/comments/{id}", self.repo);
        needs(self.call("DELETE", &url, None), "pull-requests").map(drop)
    }

    /// Asks somebody to review a pull request, as anybody who works on it can on the
    /// website. Whether GitHub did: it takes nobody who does not work here.
    pub fn ask_for_review(&self, number: u64, login: &str) -> Result<bool> {
        let url = format!("{}/pulls/{number}/requested_reviewers", self.repo);
        let done = self.call("POST", &url, Some(&json!({ "reviewers": [login] })));
        match done {
            Err(why) if matches!(status_of(&why), Some(403 | 404 | 422)) => Ok(false),
            done => done.map(|_| true),
        }
    }

    pub fn set_status(
        &self,
        sha: &str,
        context: &str,
        state: &str,
        says: &str,
        leads_to: Option<&str>,
    ) -> Result<()> {
        let url = format!("{}/statuses/{}", self.repo, hex(sha)?);
        let body = json!({
            "context": context, "state": state, "description": says, "target_url": leads_to,
        });
        needs(self.call("POST", &url, Some(&body)), "statuses").map(drop)
    }

    /// Ends the token, which has to be one of an app.
    pub fn end_token(&self) -> Result<()> {
        let url = format!("{}/installation/token", self.api);
        self.call("DELETE", &url, None).map(drop)
    }
}

impl User {
    /// Whether this is who the token belongs to. GitHub gives an app two spellings.
    pub fn is(&self, me: &str) -> bool {
        let plain = self.login.strip_suffix("[bot]");
        self.login == me || (self.kind == "Bot" && plain == Some(me))
    }
}

fn status_of(why: &anyhow::Error) -> Option<u16> {
    why.downcast_ref().map(|refused: &Refused| refused.status)
}

/// Says which permission is missing when GitHub refuses to write something.
fn needs(done: Result<Value>, permission: &str) -> Result<Value> {
    done.map_err(|why| match why.downcast_ref::<Refused>() {
        Some(Refused { status: 403, .. }) => why.context(format!(
            "GitHub did not let crag write this. The workflow needs the permission {permission} \
             with write"
        )),
        _ => why,
    })
}

/// A name of a branch, for an address: with nothing in it that means something there.
fn in_address(name: &str) -> String {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
    let one = |b: u8| match is_plain(b) {
        true => char::from(b).to_string(),
        false => format!("%{b:02X}"),
    };
    name.bytes().map(one).collect()
}

fn hex(sha: &str) -> Result<&str> {
    let is_hex = sha.len() >= 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    ensure!(is_hex, "GitHub gave a commit without an id");
    Ok(sha)
}
