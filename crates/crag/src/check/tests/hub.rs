//! Whole runs of `crag check --github`: the record behind a real `crag serve`, the
//! repository as a bare one, and something that answers like GitHub.
//!
//! What GitHub sends when something happens is written down here as far as crag reads
//! it. Nothing in it is taken for true but which pull request to look at.

use super::*;
use crate::serve;
use crate::sync::{self, Grant};
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

const TOKEN: &str = "ghs_theTokenOfTheWorkflow";
const ME: &str = "github-actions[bot]";
pub const REPO: &str = "acme/shop";
const NAME: &str = "crag / decisions";

pub const NOTE: &str = "\
> **Emily Carter**, December 18, 2026. Signed
>
> Prices include tax. Don't add it at checkout.
>
> <details><summary>Read the whole note</summary>
>
> Prices include tax. Don't add it at checkout.
> Emily said so when the total was wrong.
>
> </details>
";
const MARK: &str = "<!-- crag check -->\n";
const ASKED: &str = "<!-- crag asked emilycarter -->\n";
const FIRST: &str = "\
This pull request changes `src/checkout/total.ts`. Your team made a decision about that file.
";
const LAST: &str = "\
This check passes when Emily Carter approves the change or replaces the decision.
";
const BOX: &str = "
To replace a decision, tell your agent what holds now. Then tick this, and crag looks again.

- [ ] Look again now
";
const FOLD: &str = "
<details><summary>Is this not a decision?</summary>

Agents save other notes too. To show one and hold nothing back for it, add its subject to \
`only_show` in `.crag/check.toml`. The subject here is `checkout.tax`.

</details>
";

/// The comment while it waits for Emily.
fn waits() -> String {
    format!("{MARK}{ASKED}{FIRST}\n{NOTE}\n{LAST}{BOX}{FOLD}")
}

// --- Something that answers like GitHub

#[derive(Default)]
pub struct State {
    /// As in `acme/shop`.
    name: String,
    pub pulls: BTreeMap<u64, Value>,
    /// What a pull request is by the time it is asked for alone.
    since: BTreeMap<u64, Value>,
    reviews: BTreeMap<u64, Vec<Value>>,
    /// Each with the pull request it is on.
    comments: Vec<(u64, Value)>,
    /// Of each commit, the newest first.
    statuses: BTreeMap<String, Vec<Value>>,
    /// Every call that changed something.
    writes: Vec<String>,
    /// Calls that are refused, by how they start, with the status and how often.
    pub refuses: Vec<(&'static str, u16, usize)>,
    /// Who may only look, and who has nothing to do with the repository.
    pub readers: Vec<&'static str>,
    pub strangers: Vec<&'static str>,
    /// Who wrote the commits of a pull request, and when it was made to go elsewhere.
    pub wrote: BTreeMap<u64, Vec<&'static str>>,
    pub retargeted: BTreeMap<u64, String>,
    /// The day it is, in December 2026.
    pub today: u32,
    /// Another run that writes a comment right before this one does.
    is_raced: bool,
    last_id: u64,
}

impl State {
    fn comment(&mut self, on: u64, by: &str, body: &str) -> Value {
        self.last_id += 1;
        let id = self.last_id;
        let kind = if by.ends_with("[bot]") { "Bot" } else { "User" };
        let comment = json!({
            "id": id, "body": body, "user": { "login": by, "type": kind },
            "html_url": format!("https://github.com/{}/pull/{on}#issuecomment-{id}", self.name),
        });
        self.comments.push((on, comment.clone()));
        comment
    }

    fn answer(&mut self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let start = format!("{method} {path}");
        let is_refused = |(of, _, left): &&mut (&str, u16, usize)| *left > 0 && start.contains(*of);
        if let Some((_, status, left)) = self.refuses.iter_mut().find(is_refused) {
            *left -= 1;
            let why = "Resource not accessible by integration";
            return (*status, json!({ "message": why }));
        }
        if path == "/graphql" {
            if body["query"].as_str().unwrap().contains("viewer") {
                return (200, json!({ "data": { "viewer": { "login": ME } } }));
            }
            return (
                200,
                json!({ "data": { "repository": self.past(&body["variables"]) } }),
            );
        }
        let rest = path
            .strip_prefix(&format!("/repos/{}", self.name))
            .unwrap_or("");
        let parts: Vec<&str> = rest.split('/').skip(1).collect();
        let number = |at: usize| parts[at].parse::<u64>().unwrap();
        let paged = |all: Vec<Value>| {
            let asked = |name: &str| -> usize {
                let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
                pairs
                    .find(|(key, _)| *key == name)
                    .unwrap()
                    .1
                    .parse()
                    .unwrap()
            };
            let (size, page) = (asked("per_page"), asked("page"));
            assert!(size <= 100);
            let some = all.into_iter().skip(size * (page - 1)).take(size);
            some.collect::<Vec<_>>()
        };
        if method != "GET" {
            self.writes.push(format!("{method} {rest}"));
        }
        match (method, &parts[..]) {
            ("GET", ["pulls"]) => {
                assert!(query.contains("state=open"));
                let open = self.pulls.values().filter(|p| p["state"] == "open");
                (200, json!(paged(open.cloned().collect())))
            }
            ("GET", ["pulls", n]) => {
                let n = n.parse().unwrap();
                let pull = self.since.get(&n).or(self.pulls.get(&n));
                (200, pull.unwrap().clone())
            }
            ("GET", ["pulls", _, "reviews"]) => {
                let all = self.reviews.get(&number(1)).cloned();
                (200, json!(paged(all.unwrap_or_default())))
            }
            ("GET", ["collaborators", name, "permission"]) => {
                if self.strangers.contains(name) {
                    // Where everybody can look, GitHub says that they can.
                    return match self
                        .pulls
                        .values()
                        .all(|p| p["base"]["repo"]["private"] == true)
                    {
                        true => (404, json!({ "message": "Not Found" })),
                        false => (200, json!({ "permission": "read", "role_name": "read" })),
                    };
                }
                let role = if self.readers.contains(name) {
                    "read"
                } else {
                    "write"
                };
                (200, json!({ "permission": role, "role_name": role }))
            }
            ("POST", ["pulls", n, "requested_reviewers"]) => {
                let who = body["reviewers"][0].as_str().unwrap();
                let pull = self.pulls.get_mut(&n.parse().unwrap()).unwrap();
                assert_ne!(pull["user"]["login"], who, "nobody reviews their own");
                if self.strangers.contains(&who) || self.readers.contains(&who) {
                    let why = "Reviews may only be requested from collaborators.";
                    return (422, json!({ "message": why }));
                }
                let asked = pull["requested_reviewers"].as_array_mut().unwrap();
                asked.push(json!({ "login": who, "type": "User" }));
                (201, pull.clone())
            }
            ("GET", ["issues", _, "comments"]) => {
                let on = number(1);
                let all = self.comments.iter().filter(|(of, _)| *of == on);
                (200, json!(paged(all.map(|(_, c)| c.clone()).collect())))
            }
            ("POST", ["issues", _, "comments"]) => {
                let (on, body) = (number(1), body["body"].as_str().unwrap());
                if std::mem::take(&mut self.is_raced) {
                    self.comment(on, ME, body);
                }
                (201, self.comment(on, ME, body))
            }
            (_, ["issues", "comments", _]) => {
                let id = number(2);
                let is = |(_, comment): &(u64, Value)| comment["id"] == id;
                let at = self.comments.iter().position(is).unwrap();
                if method == "DELETE" {
                    self.comments.remove(at);
                    return (204, Value::Null);
                }
                self.comments[at].1["body"] = body["body"].clone();
                (200, self.comments[at].1.clone())
            }
            ("GET", ["commits", sha, "status"]) => {
                let all = self.statuses.get(*sha).cloned().unwrap_or_default();
                let mut newest: Vec<Value> = Vec::new();
                for status in all {
                    if !newest.iter().any(|n| n["context"] == status["context"]) {
                        newest.push(status);
                    }
                }
                (200, json!({ "state": "x", "statuses": paged(newest) }))
            }
            ("POST", ["statuses", sha]) => {
                assert!(body["description"].as_str().unwrap().chars().count() <= 140);
                let mut status = body.clone();
                status["created_at"] = noon(self.today).into();
                let all = self.statuses.entry(sha.to_string()).or_default();
                all.insert(0, status);
                (201, body.clone())
            }
            _ => panic!("{method} {path}"),
        }
    }

    /// Two commits on a page, so that there is more than one.
    fn past(&self, asks: &Value) -> Value {
        let number = asks["number"].as_u64().unwrap();
        let at = self.retargeted.get(&number);
        let changed: Vec<Value> = at.iter().map(|at| json!({ "createdAt": at })).collect();
        let wrote = self.wrote.get(&number).cloned().unwrap_or_default();
        let start = asks["after"]
            .as_str()
            .map_or(0, |at| at.parse::<usize>().unwrap());
        let commit = |who: &&str| {
            json!({ "commit": {
                "authors": { "nodes": [{ "user": null }, { "user": { "login": who } }] },
                "committer": { "user": { "login": "web-flow" } },
            }})
        };
        let some: Vec<Value> = wrote.iter().skip(start).take(2).map(commit).collect();
        json!({ "pullRequest": {
            "timelineItems": { "nodes": changed },
            "commits": {
                "pageInfo": {
                    "hasNextPage": start + 2 < wrote.len(), "endCursor": (start + 2).to_string(),
                },
                "nodes": some,
            },
        }})
    }
}

fn serve_github(state: Arc<Mutex<State>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for client in listener.incoming() {
            answer_one(client.unwrap(), &state);
        }
    });
    url
}

fn answer_one(mut client: TcpStream, state: &Mutex<State>) -> Option<()> {
    let mut request = Vec::new();
    let mut piece = [0; 16 << 10];
    let end = loop {
        let n = client.read(&mut piece).ok().filter(|n| *n > 0)?;
        request.extend(&piece[..n]);
        if let Some(at) = request.windows(4).position(|four| four == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&request[..end]).into_owned();
    let header = |name: &str| {
        let mut lines = head.lines().filter_map(|line| line.split_once(": "));
        lines
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.to_string())
    };
    let length = header("content-length").map_or(0, |n| n.parse::<usize>().unwrap());
    while request.len() < end + length {
        let n = client.read(&mut piece).ok().filter(|n| *n > 0)?;
        request.extend(&piece[..n]);
    }
    let body = serde_json::from_slice(&request[end..]).unwrap_or(Value::Null);
    let mut words = head.split(' ');
    let (method, path) = (words.next()?, words.next()?);
    let (status, reply) = match header("authorization") == Some(format!("Bearer {TOKEN}")) {
        true => state.lock().unwrap().answer(method, path, &body),
        false => (401, json!({ "message": "Bad credentials" })),
    };
    let reply = match reply {
        Value::Null => String::new(),
        reply => reply.to_string(),
    };
    let head = format!(
        "HTTP/1.1 {status} x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n",
        reply.len()
    );
    client
        .write_all(&[head.as_bytes(), reply.as_bytes()].concat())
        .ok()
}

// --- A repository on it

/// A team whose record is on a server, and its repository.
pub struct Hub {
    pub bed: Bed,
    /// What the repository is called on GitHub.
    name: String,
    api: String,
    pub github: Arc<Mutex<State>>,
    /// The line that reads the record.
    pub key: String,
    /// What the workflow says to the program besides `--github`.
    pub flags: Vec<String>,
}

/// What one run did.
#[derive(Debug)]
pub struct Ran {
    pub log: String,
    pub code: i32,
    pub summary: String,
    pub outputs: String,
    pub writes: Vec<String>,
}

impl Hub {
    pub fn new(bed: Bed) -> Hub {
        Hub::called(bed, REPO)
    }

    pub fn called(bed: Bed, name: &str) -> Hub {
        let url = serve::for_test(&bed.dir.join("cores.db"));
        let grant = Grant::Admin(serve::ADMIN.into());
        sync::share(&bed.conn, &installed(EMILY), bed.core, &url, &grant).unwrap();
        let key = sync::read_key(&bed.conn, bed.core, "github").unwrap();
        let there = bed.dir.join("git").join(format!("{name}.git"));
        std::fs::create_dir_all(&there).unwrap();
        std::fs::create_dir_all(bed.dir.join("temp")).unwrap();
        bed.git_in(&there, 1, &["init", "-q", "--bare"]);
        for allow in ["allowFilter", "allowAnySHA1InWant"] {
            let name = format!("uploadpack.{allow}");
            bed.git_in(&there, 1, &["config", &name, "true"]);
        }
        let github: Arc<Mutex<State>> = Default::default();
        github.lock().unwrap().today = 22;
        github.lock().unwrap().name = name.into();
        let hub = Hub {
            name: name.into(),
            api: serve_github(github.clone()),
            bed,
            github,
            key,
            flags: Vec::new(),
        };
        hub.push("main", "refs/heads/main");
        hub
    }

    /// One with Emily's decision about the total, where Josh works on a branch.
    pub fn decided(name: &str) -> Hub {
        Hub::new(Bed::decided(name))
    }

    pub fn push(&self, from: &str, to: &str) {
        let there = self.bed.dir.join("git").join(format!("{}.git", self.name));
        let there = crag_core::paths::slash(there);
        let what = format!("+{from}:{to}");
        self.bed.git(1, &["push", "-q", &there, &what]);
    }

    /// Changes something on main, and comes back to the branch.
    pub fn on_main(&self, day: u32, change: impl FnOnce(&Bed)) {
        let branch = self.bed.git(1, &["rev-parse", "--abbrev-ref", "HEAD"]);
        self.bed.git(day, &["checkout", "-q", "main"]);
        change(&self.bed);
        self.bed.commit(day);
        self.push("main", "refs/heads/main");
        self.bed.git(day, &["checkout", "-q", &branch]);
    }

    /// Says a note at the server as well.
    pub fn decide(&self, key: u8, day: u32, note: Note) {
        self.bed.decide(key, day, note);
        self.sync();
    }

    pub fn sync(&self) {
        sync::sync(&self.bed.conn, &installed(EMILY), self.bed.core).unwrap();
    }

    /// Opens a pull request from what is checked out, or puts that in one that is
    /// open. Gives the id of its commit.
    pub fn pull(&self, number: u64, by: &str, from: &str) -> String {
        let sha = self.bed.git(1, &["rev-parse", "HEAD"]);
        self.push("HEAD", &format!("refs/pull/{number}/head"));
        let repo =
            |name: &str| json!({ "full_name": name, "private": true, "default_branch": "main" });
        let pull = json!({
            "number": number, "state": "open", "created_at": noon(22),
            "html_url": format!("https://github.com/{REPO}/pull/{number}"),
            "user": { "login": by, "type": "User" }, "draft": false,
            "requested_reviewers": [],
            "head": { "ref": "rework", "sha": sha, "repo": repo(from) },
            "base": { "ref": "main", "sha": "x", "repo": repo(REPO) },
        });
        self.github.lock().unwrap().pulls.insert(number, pull);
        sha
    }

    pub fn change_pull(&self, number: u64, change: impl FnOnce(&mut Value)) {
        let mut github = self.github.lock().unwrap();
        change(github.pulls.get_mut(&number).unwrap());
    }

    pub fn review(&self, number: u64, by: &str, state: &str, sha: &str) {
        let mut github = self.github.lock().unwrap();
        let review = json!({
            "user": { "login": by, "type": "User" }, "state": state, "commit_id": sha,
            "submitted_at": noon(github.today),
        });
        github.reviews.entry(number).or_default().push(review);
        // Whoever reviewed is not one of those that were asked any more.
        let asked = github.pulls.get_mut(&number).unwrap()["requested_reviewers"].as_array_mut();
        asked.unwrap().retain(|user| user["login"] != by);
    }

    /// It is another day from now on.
    pub fn today(&self, day: u32) {
        self.github.lock().unwrap().today = day;
    }

    /// What GitHub sends once the workflow that wakes this one is done.
    pub fn woken(&self, number: u64, by: &str) -> Ran {
        let pull = self.github.lock().unwrap().pulls[&number].clone();
        let from = &pull["head"]["repo"];
        let is_fork = from["full_name"] != REPO;
        // It does not say which pull request a fork is for.
        let pulls = if is_fork {
            json!([])
        } else {
            json!([{ "number": number }])
        };
        let run = json!({
            "event": by, "head_sha": pull["head"]["sha"], "head_branch": pull["head"]["ref"],
            "head_repository": from, "pull_requests": pulls,
        });
        self.run(
            "workflow_run",
            json!({ "action": "completed", "workflow_run": run }),
        )
    }

    /// What GitHub sends when a pull request was opened, changed or closed.
    pub fn told(&self, number: u64, action: &str) -> Ran {
        let pull = self.github.lock().unwrap().pulls[&number].clone();
        let event = json!({ "action": action, "number": number, "pull_request": pull });
        self.run("pull_request_target", event)
    }

    pub fn opened(&self, number: u64) -> Ran {
        self.told(number, "opened")
    }

    pub fn reviewed(&self, number: u64) -> Ran {
        self.woken(number, "pull_request_review")
    }

    /// Somebody ticks the box in a comment.
    pub fn ticked(&self, id: u64) -> Ran {
        let (on, comment) = {
            let mut github = self.github.lock().unwrap();
            let is = |(_, comment): &&mut (u64, Value)| comment["id"] == id;
            let (on, comment) = github.comments.iter_mut().find(is).unwrap();
            let body = comment["body"].as_str().unwrap();
            comment["body"] = body.replace("- [ ]", "- [x]").replace('\n', "\r\n").into();
            (*on, comment.clone())
        };
        let issue = json!({ "number": on, "pull_request": {} });
        let event = json!({ "action": "edited", "comment": comment, "issue": issue });
        self.run("issue_comment", event)
    }

    pub fn scheduled(&self) -> Ran {
        self.run("schedule", json!({ "schedule": "17 */2 * * *" }))
    }

    pub fn run(&self, name: &str, event: Value) -> Ran {
        let at = |file: &str| crag_core::paths::slash(self.bed.dir.join(file));
        for file in ["summary.md", "outputs"] {
            let _ = std::fs::remove_file(at(file));
        }
        std::fs::write(at("event.json"), event.to_string()).unwrap();
        let git = at("git");
        let env = |asked: &str| {
            Some(match asked {
                "GITHUB_EVENT_NAME" => name.into(),
                "GITHUB_EVENT_PATH" => at("event.json"),
                "GITHUB_REPOSITORY" => self.name.clone(),
                "GITHUB_TOKEN" => TOKEN.into(),
                "GITHUB_API_URL" => self.api.clone(),
                "GITHUB_SERVER_URL" => format!("file:///{}", git.trim_start_matches('/')),
                "GITHUB_RUN_ID" => "77".into(),
                "GITHUB_STEP_SUMMARY" => at("summary.md"),
                "GITHUB_OUTPUT" => at("outputs"),
                "RUNNER_TEMP" => at("temp"),
                "CRAG_CHECK_KEY" => self.key.clone(),
                _ => return None,
            })
        };
        let words = [&["--github".to_string()], &self.flags[..]].concat();
        let asked = Asked::read(&words).unwrap();
        let mut log = Vec::new();
        self.github.lock().unwrap().writes.clear();
        let code = github::run_with(&asked, &env, &mut log, &[]);
        let read = |file: &str| std::fs::read_to_string(at(file)).unwrap_or_default();
        let ran = Ran {
            log: String::from_utf8(log).unwrap(),
            code,
            summary: read("summary.md"),
            outputs: read("outputs"),
            writes: self.github.lock().unwrap().writes.clone(),
        };
        for text in [&ran.log, &ran.summary, &ran.outputs] {
            assert_judges_nothing(text);
        }
        // Nothing it fetched is left behind.
        assert_eq!(std::fs::read_dir(at("temp")).unwrap().count(), 0);
        ran
    }

    /// The state of a commit, what it says and where it leads.
    pub fn status(&self, sha: &str) -> (String, String, String) {
        let github = self.github.lock().unwrap();
        let Some(status) = github.statuses.get(sha).and_then(|all| all.first()) else {
            return Default::default();
        };
        assert_eq!(status["context"], NAME);
        let word = |key: &str| status[key].as_str().unwrap_or_default().to_string();
        (word("state"), word("description"), word("target_url"))
    }

    /// The state of a commit and what it says.
    pub fn says(&self, sha: &str) -> (String, String) {
        let (state, says, _) = self.status(sha);
        (state, says)
    }

    /// What this program wrote under a pull request.
    pub fn comments(&self, number: u64) -> Vec<(u64, String)> {
        let github = self.github.lock().unwrap();
        let own = github
            .comments
            .iter()
            .filter(|(on, comment)| *on == number && comment["user"]["login"] == ME);
        let read = |(_, comment): &(u64, Value)| {
            let body = comment["body"].as_str().unwrap();
            assert_no_colons(body);
            assert_judges_nothing(body);
            (comment["id"].as_u64().unwrap(), body.to_string())
        };
        own.map(read).collect()
    }

    pub fn comment(&self, number: u64) -> String {
        let [(_, body)] = &self.comments(number)[..] else {
            panic!("not one comment: {:?}", self.comments(number));
        };
        body.clone()
    }
}

pub fn red(says: &str) -> (String, String) {
    ("failure".into(), says.into())
}

pub fn green(says: &str) -> (String, String) {
    ("success".into(), says.into())
}

// --- What happens to a pull request

#[test]
fn a_pull_request_waits_until_the_decider_approves_and_again_when_that_is_taken_back() {
    let hub = Hub::decided("hub-whole");
    let first = hub.bed.change(21);
    hub.pull(214, "joshmiller", REPO);
    let ran = hub.opened(214);
    assert_eq!(ran.code, 0, "{}", ran.log);
    let asked = "emilycarter was asked for a review.\n";
    assert_eq!(
        ran.log,
        format!("Pull request #214. {WAITS_FOR_EMILY}.\n{asked}")
    );
    assert_eq!(hub.says(&first), red(WAITS_FOR_EMILY));
    assert_eq!(hub.comment(214), waits());
    let leads_to = format!("https://github.com/{REPO}/pull/214#issuecomment-1");
    assert_eq!(hub.status(&first).2, leads_to);
    assert_eq!(
        ran.outputs,
        "state=waiting\ndecisions=1\nwaiting-for=emilycarter\n"
    );
    assert_eq!(
        ran.summary,
        format!(
            "### Pull request [#214](https://github.com/{REPO}/pull/214)\n\n{WAITS_FOR_EMILY}.\n\n\
             {FIRST}\n{NOTE}\n{LAST}"
        )
    );
    // With nothing new it writes nothing.
    assert_eq!(hub.opened(214).writes, [] as [&str; 0]);

    // New commits have a status of their own, and the comment says the same.
    hub.bed.add_to("src/other.ts", "changed");
    let second = hub.bed.commit(22);
    hub.pull(214, "joshmiller", REPO);
    assert_eq!(hub.opened(214).writes, [format!("POST /statuses/{second}")]);
    assert_eq!(hub.says(&second), red(WAITS_FOR_EMILY));

    // Somebody nobody listed, and then whoever decided.
    hub.review(214, "sarahjones", "APPROVED", &second);
    hub.review(214, "emilycarter", "COMMENTED", &second);
    assert_eq!(hub.reviewed(214).writes, [] as [&str; 0]);
    hub.review(214, "emilycarter", "APPROVED", &second);
    let ran = hub.reviewed(214);
    let passes = "1 decision reviewed by Emily Carter";
    assert_eq!(hub.says(&second), green(passes));
    assert_eq!(ran.writes.len(), 2, "{:?}", ran.writes);
    assert_eq!(ran.outputs, "state=passed\ndecisions=1\nwaiting-for=\n");
    let approved = "Emily Carter approved the change, so this check passes.\n";
    assert_eq!(
        hub.comment(214),
        format!("{MARK}{FIRST}\n{NOTE}\n{approved}")
    );

    // A run for a review can name the commit GitHub made to try the merge, and the
    // repository the pull request goes into.
    let run = |branch: &str| {
        let run = json!({
            "event": "pull_request_review", "head_sha": "ab".repeat(20), "head_branch": branch,
            "head_repository": { "full_name": "acme/elsewhere" }, "pull_requests": [],
        });
        hub.run("workflow_run", json!({ "workflow_run": run }))
    };
    assert!(run("rework")
        .log
        .starts_with("Pull request #214. 1 decision"));
    assert_eq!(
        run("no-such").log,
        "No open pull request needs an answer.\n"
    );

    // GitHub changes the review itself when it is dismissed.
    let mut github = hub.github.lock().unwrap();
    let last = github.reviews.get_mut(&214).unwrap().last_mut().unwrap();
    last["state"] = "DISMISSED".into();
    drop(github);
    hub.reviewed(214);
    assert_eq!(hub.says(&second), red(WAITS_FOR_EMILY));
    assert_eq!(hub.comment(214), waits());
    hub.review(214, "emilycarter", "CHANGES_REQUESTED", &second);
    hub.reviewed(214);
    assert_eq!(hub.says(&second), red("Emily Carter asked for changes"));

    // What brought the decision up is taken out again.
    hub.bed.git(23, &["checkout", "-q", "main", "--", TOTAL]);
    let third = hub.bed.commit(23);
    hub.pull(214, "joshmiller", REPO);
    hub.opened(214);
    assert_eq!(hub.says(&third), green("No decision applies"));
    let none = "<!-- crag check -->\nNo decision applies.\n";
    assert_eq!(hub.comment(214), none);
}

#[test]
fn a_pull_request_no_decision_is_about_gets_a_status_and_no_comment() {
    let hub = Hub::decided("hub-none");
    hub.bed.add_to("src/other.ts", "changed");
    let sha = hub.bed.commit(21);
    hub.pull(7, "sarahjones", REPO);
    let ran = hub.opened(7);
    assert_eq!(ran.writes, [format!("POST /statuses/{sha}")]);
    assert_eq!(hub.says(&sha), green("No decision applies"));
    assert_eq!(hub.comments(7), []);
    // It leads to the run, which is another one every time.
    assert!(hub.status(&sha).2.ends_with("/acme/shop/actions/runs/77"));
    assert_eq!(hub.opened(7).writes, [] as [&str; 0]);
    assert!(
        ran.summary.ends_with("\n\nNo decision applies.\n"),
        "{}",
        ran.summary
    );

    // Emily's own change has somebody to show it to, and nobody to wait for.
    let sha = hub.bed.change(22);
    hub.pull(8, "EmilyCarter", REPO);
    hub.opened(8);
    let own = "1 decision applies, made by Emily Carter";
    assert_eq!(hub.says(&sha), green(own));
    assert!(!hub.comment(8).contains("- [ ]"));
}

#[test]
fn an_approval_from_before_a_force_push_is_found_and_judged_by_what_it_saw() {
    let hub = Hub::decided("hub-forced");
    let gone = hub.bed.change(21);
    hub.push("HEAD", "refs/heads/gone");
    hub.push("main", "refs/heads/gone");
    hub.bed.git(22, &["commit", "-q", "--amend", "-m", "again"]);
    let sha = hub.pull(9, "sarahjones", REPO);
    assert_ne!(sha, gone);
    hub.review(9, "emilycarter", "APPROVED", &gone);
    hub.reviewed(9);
    assert_eq!(hub.says(&sha), green("1 decision reviewed by Emily Carter"));
    // A version GitHub does not have any more.
    hub.review(9, "emilycarter", "APPROVED", &"ab".repeat(20));
    hub.reviewed(9);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    assert!(hub
        .comment(9)
        .contains("Emily Carter approved a version that is gone"));
}

// --- When GitHub is not told

#[test]
fn a_ticked_box_finds_the_note_that_replaced_the_decision() {
    let hub = Hub::decided("hub-tick");
    let sha = hub.bed.change(21);
    hub.pull(214, "joshmiller", REPO);
    hub.opened(214);
    // Nothing is new, and the tick is gone.
    let ran = hub.ticked(1);
    assert_eq!(ran.writes, ["PATCH /issues/comments/1"]);
    assert_eq!(hub.comment(214), waits());

    let mut newer = hub
        .bed
        .note("Show prices before tax. Add it at checkout.", &[TOTAL]);
    newer.story = "Show prices before tax. Add it at checkout.".into();
    hub.decide(EMILY, 23, newer);
    hub.ticked(1);
    let replaced = "1 decision replaced by Emily Carter";
    assert_eq!(hub.says(&sha), green(replaced));
    assert_eq!(
        hub.comment(214),
        format!(
            "{MARK}{FIRST}\n\
             > **Emily Carter**, December 18, 2026. Replaced\n\
             >\n\
             > <del>Prices include tax. Don't add it at checkout.</del>\n\
             \n\
             > **Emily Carter**, December 23, 2026. Signed\n\
             >\n\
             > Show prices before tax. Add it at checkout.\n\
             \n\
             Emily Carter replaced it on December 23, 2026.\n"
        )
    );

    // Somebody who ticks a box of their own making asks nobody anything.
    let forged = format!("{MARK}{FIRST}\n{LAST}{BOX}");
    let id = {
        let mut github = hub.github.lock().unwrap();
        github.comment(214, "mallory", &forged)["id"]
            .as_u64()
            .unwrap()
    };
    let ran = hub.ticked(id);
    assert_eq!(ran.log, "That comment is not one that crag wrote.\n");
    assert_eq!((ran.code, ran.writes.len()), (0, 0));
}

#[test]
fn a_scheduled_look_goes_to_those_that_wait_or_have_no_answer() {
    let hub = Hub::decided("hub-schedule");
    let waits = hub.bed.change(21);
    hub.pull(1, "joshmiller", REPO);
    hub.opened(1);
    hub.bed.git(21, &["checkout", "-q", "-b", "other", "main"]);
    hub.bed.add_to("src/other.ts", "changed");
    let passed = hub.bed.commit(21);
    hub.pull(2, "sarahjones", REPO);
    hub.opened(2);
    // Nobody was told of this one.
    hub.bed.git(21, &["checkout", "-q", "-b", "third", "main"]);
    hub.bed.write(
        "docs.md", "new
",
    );
    let new = hub.bed.commit(22);
    hub.pull(3, "sarahjones", REPO);
    let ran = hub.scheduled();
    // Those that passed are looked at, and nothing is said of them.
    assert_eq!(ran.writes, [format!("POST /statuses/{new}")]);
    assert_eq!(
        ran.log,
        format!("Pull request #1. {WAITS_FOR_EMILY}.\nPull request #3. No decision applies.\n")
    );
    let link = |n: u64| format!("[#{n}](https://github.com/{REPO}/pull/{n})");
    assert_eq!(
        ran.summary,
        format!(
            "### crag looked at 2 pull requests\n\n- {} {WAITS_FOR_EMILY}\n- {} No decision \
             applies\n",
            link(1),
            link(3)
        )
    );

    // A decision that is made now is asked about at the next push, and not before.
    let mut later = hub.bed.note("Leave this one alone", &["src/other.ts"]);
    later.subject = Some("other".into());
    hub.decide(JOSH, 23, later);
    let newer = hub.bed.note("Add it at checkout", &[TOTAL]);
    hub.decide(EMILY, 23, newer);
    hub.scheduled();
    assert_eq!(hub.says(&passed), green("No decision applies"));
    assert_eq!(
        hub.says(&waits),
        green("1 decision replaced by Emily Carter")
    );
    let ran = hub.scheduled();
    assert_eq!(ran.log, "No open pull request needs an answer.\n");
    hub.opened(2);
    assert_eq!(
        hub.says(&passed),
        red("Waiting for Josh Miller to review 1 decision")
    );
}

#[test]
fn a_merge_queue_gets_the_answer_of_the_pull_request_it_is_for() {
    let hub = Hub::decided("hub-queue");
    let sha = hub.bed.change(21);
    hub.pull(214, "joshmiller", REPO);
    let made = "ab12".repeat(10);
    let event = |number: u64| {
        let branch = format!("gh-readonly-queue/main/pr-{number}-{sha}");
        let repo = json!({ "full_name": REPO });
        let run = json!({
            "event": "merge_group", "head_sha": made, "head_branch": branch,
            "head_repository": repo, "pull_requests": [],
        });
        json!({ "workflow_run": run })
    };
    hub.run("workflow_run", event(214));
    assert_eq!(hub.says(&made), red(WAITS_FOR_EMILY));
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    hub.review(214, "emilycarter", "APPROVED", &sha);
    hub.run("workflow_run", event(214));
    let passes = green("1 decision reviewed by Emily Carter");
    assert_eq!((hub.says(&made), hub.says(&sha)), (passes.clone(), passes));
    let ran = hub.run("workflow_run", event(9));
    assert_eq!(ran.code, 2);
    assert!(
        ran.log
            .contains("Pull request #9 of the queue is not open."),
        "{}",
        ran.log
    );
}

#[test]
fn two_pull_requests_from_one_commit_share_the_worse_answer() {
    let hub = Hub::decided("hub-shared");
    let sha = hub.bed.change(21);
    // Emily opened one herself. Josh opened another from the same commit.
    hub.pull(5, "emilycarter", REPO);
    hub.pull(6, "joshmiller", REPO);
    let ran = hub.opened(5);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    assert!(hub.status(&sha).2.contains("/pull/6#"));
    assert!(!hub.comment(5).contains("- [ ]") && hub.comment(6).contains("- [ ]"));
    assert!(ran.outputs.starts_with("state=waiting\ndecisions=2\n"));
    assert_eq!(hub.opened(6).writes, [] as [&str; 0]);
    hub.review(6, "emilycarter", "APPROVED", &sha);
    hub.reviewed(6);
    assert_eq!(hub.says(&sha).0, "success");
}

// --- Strangers

/// Everything somebody who can only open a pull request can try.
#[test]
fn a_pull_request_from_a_fork_says_nothing_about_its_own_answer() {
    let mut hub = Hub::decided("hub-fork");
    let bed = &hub.bed;
    let settings = "stand_in = ['mallory']\n[decisions]\nwait_for = []\n[files]\nignore = ['**']\n";
    bed.write(SETTINGS, settings);
    bed.write(CORE_FILE, "mallory/core\n");
    bed.write("team.jsonl", "{\"nothing\": 1}\n");
    bed.change(21);
    // A name that would be a flag, or a command in a shell.
    let sha = hub.pull(3, "mallory", "mallory/shop");
    hub.change_pull(3, |pull| {
        pull["title"] = "$(id) `id` --upload-pack=id".into();
        pull["head"]["ref"] = "--upload-pack=$(id)".into();
    });
    hub.review(3, "mallory", "APPROVED", &sha);
    let ran = hub.opened(3);
    assert_eq!((ran.code, hub.says(&sha)), (0, red(WAITS_FOR_EMILY)));
    let comment = hub.comment(3);
    for path in [SETTINGS, CORE_FILE] {
        let edits = format!("This change also edits {path}. What it says there counts once it is");
        assert!(comment.contains(&edits), "{comment}");
    }

    // The same with the record in a file on main, and theirs beside it.
    let export = std::fs::read_to_string(hub.bed.export()).unwrap();
    hub.on_main(20, |bed| bed.write("team.jsonl", &export));
    hub.flags = vec!["--record".into(), "team.jsonl".into()];
    let ran = hub.opened(3);
    assert_eq!(ran.code, 2, "a key and a file");
    assert!(ran.log.contains("crag reads one of them"), "{}", ran.log);
    hub.key.clear();
    let ran = hub.opened(3);
    assert_eq!((ran.code, hub.says(&sha)), (0, red(WAITS_FOR_EMILY)));
    let edits = "This change also edits team.jsonl.";
    assert!(hub.comment(3).contains(edits), "{}", hub.comment(3));
}

#[test]
fn a_public_repository_is_not_told_what_was_decided() {
    let mut hub = Hub::decided("hub-public");
    let sha = hub.bed.change(21);
    hub.pull(3, "mallory", "mallory/shop");
    hub.change_pull(3, |pull| pull["base"]["repo"]["private"] = false.into());
    let ran = hub.opened(3);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    assert_eq!(
        hub.comment(3),
        format!(
            "{MARK}{ASKED}{FIRST}\n\
             > **Emily Carter**, December 18, 2026. Signed\n\
             \n\
             This repository is public, so what the decision says is not shown here. People on the \
             team can ask their agent, or read it with `crag check --page`.\n\
             \n{LAST}{BOX}{}",
            FOLD.replace(
                "The subject here is `checkout.tax`",
                "Your agent can tell you the subject"
            )
        )
    );
    for text in [&ran.log, &ran.summary, &hub.comment(3)] {
        assert!(
            !text.contains("Prices") && !text.contains("checkout.tax"),
            "{text}"
        );
    }
    // One that is replaced says no more.
    let newer = hub.bed.note("Show prices before tax", &[TOTAL]);
    hub.decide(EMILY, 23, newer);
    hub.opened(3);
    let comment = hub.comment(3);
    assert!(comment.contains("> **Emily Carter**, December 18, 2026. Replaced\n\n> **Emily"));
    assert!(!comment.to_lowercase().contains("prices"), "{comment}");
    hub.flags = vec!["--show-words".into()];
    hub.opened(3);
    assert!(hub.comment(3).contains("Show prices before tax"));
    // GitHub not saying which it is counts as public.
    hub.flags.clear();
    hub.change_pull(3, |pull| {
        pull["base"]["repo"]
            .as_object_mut()
            .unwrap()
            .remove("private");
    });
    hub.opened(3);
    assert!(!hub.comment(3).to_lowercase().contains("prices"));
}

/// Somebody writes the line crag finds its comment by, and two runs at once write
/// one each.
#[test]
fn there_is_one_comment_of_crag_and_those_of_others_are_left_alone() {
    let hub = Hub::decided("hub-one");
    hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    let theirs = |hub: &Hub| -> Vec<Value> {
        let github = hub.github.lock().unwrap();
        let all = github.comments.iter().map(|(_, comment)| comment.clone());
        all.filter(|comment| comment["user"]["login"] != ME)
            .collect()
    };
    {
        let mut github = hub.github.lock().unwrap();
        github.comment(3, "mallory", &waits());
        github.comment(3, "other-app[bot]", &waits());
        // One that quotes crag, in the name of the same workflow token.
        github.comment(3, ME, "The build is done.\n<!-- crag check -->");
        github.is_raced = true;
    }
    let before = theirs(&hub);
    let ran = hub.opened(3);
    let of_crag = |hub: &Hub| {
        let all = hub.comments(3).into_iter();
        all.filter(|(_, body)| body.starts_with("<!--"))
            .collect::<Vec<_>>()
    };
    let [(first, _)] = of_crag(&hub)[..] else {
        panic!("{:?}", of_crag(&hub))
    };
    assert_eq!(first, 4, "the older one stays");
    let writes = [
        "POST /pulls/3/requested_reviewers",
        "POST /issues/3/comments",
        "DELETE /issues/comments/5",
    ];
    assert_eq!(ran.writes[..3], writes);
    assert_eq!(theirs(&hub), before);
    assert_eq!(hub.comments(3).len(), 2);
    assert_eq!(hub.opened(3).writes, [] as [&str; 0]);
}

/// The run was slow, and there is a newer one already.
#[test]
fn a_run_that_is_late_writes_nothing() {
    let hub = Hub::decided("hub-late");
    hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    for (key, value) in [
        ("state", json!("closed")),
        ("head", json!({"ref": "rework", "sha": "ab".repeat(20)})),
    ] {
        let mut now = hub.github.lock().unwrap().pulls[&3].clone();
        now[key] = value;
        hub.github.lock().unwrap().since.insert(3, now);
        let ran = hub.opened(3);
        assert_eq!((ran.code, ran.writes.len()), (0, 0));
        let says =
            "Pull request #3 was changed or closed just now. The run for that looks at it.\n";
        assert_eq!(ran.log, says);
    }
}

#[test]
fn more_than_a_page_of_everything_is_read() {
    let hub = Hub::decided("hub-pages");
    let sha = hub.bed.change(21);
    hub.pull(1, "joshmiller", REPO);
    let copy = hub.github.lock().unwrap().pulls[&1].clone();
    for number in 1000..1150 {
        let mut other = copy.clone();
        other["number"] = number.into();
        other["head"]["sha"] = format!("{number:040}").into();
        other["head"]["ref"] = format!("branch-{number}").into();
        hub.github.lock().unwrap().pulls.insert(number, other);
    }
    for n in 0..120 {
        hub.review(1, "sarahjones", "COMMENTED", &sha);
        hub.github
            .lock()
            .unwrap()
            .comment(1, "sarahjones", &format!("{n}"));
    }
    hub.review(1, "emilycarter", "APPROVED", &sha);
    hub.reviewed(1);
    assert_eq!(hub.says(&sha), green("1 decision reviewed by Emily Carter"));
    assert_eq!(hub.opened(1).writes, [] as [&str; 0]);
    assert_eq!(hub.comments(1).len(), 1);
}

// --- When it cannot look

#[test]
fn a_record_it_cannot_read_gives_a_sentence_and_no_green_check() {
    let mut hub = Hub::decided("hub-unread");
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    hub.opened(3);
    let whole = hub.key.clone();
    let text = crag_crypto::encoding::unbase64url(whole.split_once(':').unwrap().1).unwrap();
    let mut carried: Value = serde_json::from_slice(&text).unwrap();
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    carried["url"] = format!("http://{}", nobody.unwrap()).into();
    let text = crag_crypto::encoding::base64url(carried.to_string().as_bytes());
    let unreachable = format!("crag-check-key:{text}");
    let removed = sync::read_key(&hub.bed.conn, hub.bed.core, "old").unwrap();
    let (conn, emily) = (&hub.bed.conn, installed(EMILY));
    sync::remove_member(conn, &emily, hub.bed.core, "old", &[]).unwrap();
    let other = Bed::decided("hub-unread-other");
    let theirs = Hub::new(other).key.clone();

    let cannot = "crag could not read your team's decisions";
    for (key, why) in [
        (
            String::new(),
            "This repository has no key to your team's decisions. The owner of the team's core \
             makes one with crag check key, and it is kept here as the secret CRAG_CHECK_KEY.",
        ),
        (
            removed,
            "The key of this check does not open acme/backend any more. Its owner can make another \
             one with crag check key acme/backend.",
        ),
        (
            unreachable,
            "The server of acme/backend, http://127.0.0.1:",
        ),
        (
            theirs,
            "The secret CRAG_CHECK_KEY is for another core than the one .crag/core names. Make one \
             with crag check key acme/backend.",
        ),
        (
            whole[..whole.len() - 9].into(),
            "The secret CRAG_CHECK_KEY is not a whole key. Save the line again.",
        ),
    ] {
        hub.key = key;
        hub.flags.clear();
        let ran = hub.opened(3);
        assert_eq!(ran.code, 2, "{}", ran.log);
        let says = format!("Pull request #3. {cannot}. {why}");
        assert!(ran.log.starts_with(&says), "{}", ran.log);
        // One sentence for a person. What was behind it is in the log alone.
        assert!(!ran.summary.contains("refused"), "{}", ran.summary);
        let summary = ran.summary.replace("&#8203;", "").replace('\\', "");
        assert!(summary.contains(&why[..40]), "{summary}");
        assert_eq!(hub.says(&sha), ("error".into(), cannot.into()));
        assert!(ran.outputs.starts_with("state=unreadable\ndecisions=0\n"));
        // What the comment says stays, and says that it may be old. Whoever follows the
        // red line comes to the reason.
        let old = "crag could not look just now, so what is below may be old.\n\n";
        let kept = format!("{MARK}{ASKED}{old}{FIRST}\n{NOTE}");
        assert!(hub.comment(3).starts_with(&kept), "{}", hub.comment(3));
        assert!(hub.status(&sha).2.ends_with("/actions/runs/77"));
        // Nothing is held back in warn-only mode, not even by that.
        hub.flags = vec!["--warn".into()];
        let ran = hub.opened(3);
        assert_eq!((ran.code, hub.says(&sha)), (0, green(cannot)));
        // The box can be ticked again later.
        hub.ticked(1);
        assert!(hub.comment(3).contains("\n- [ ] Look again now\n"));
        assert_eq!(hub.comment(3).matches("may be old").count(), 1);
    }

    // And then it is there again.
    hub.key = whole;
    hub.flags.clear();
    hub.opened(3);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    assert_eq!(hub.comment(3), waits());
}

/// What is in a file is fetched when it is read. When that fails, it must not look as
/// if the repository named no core: then no decision would be about it.
#[test]
fn a_file_that_does_not_come_is_not_one_that_is_not_there() {
    let hub = Hub::decided("hub-lost");
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    hub.opened(3);
    let there = hub.bed.dir.join("git").join(format!("{REPO}.git"));
    let blob = hub.bed.git(1, &["rev-parse", &format!("main:{CORE_FILE}")]);
    // The commits and their names are whole. One file is lost at the source.
    hub.bed.git_in(&there, 1, &["repack", "-q", "-a", "-d"]);
    let pack = std::fs::read_dir(there.join("objects/pack")).unwrap();
    let pack = pack.map(|file| file.unwrap().path());
    let pack = pack.filter(|file| file.extension().is_some_and(|end| end == "pack"));
    let packs: Vec<PathBuf> = pack.collect();
    for pack in &packs {
        let away = hub.bed.dir.join("away.pack");
        std::fs::rename(pack, &away).unwrap();
        std::fs::remove_file(pack.with_extension("idx")).unwrap();
        let mut unpack = std::process::Command::new("git");
        let input = std::fs::File::open(&away).unwrap();
        let unpack = unpack.args(["unpack-objects", "-q"]).current_dir(&there);
        assert!(unpack.stdin(input).status().unwrap().success());
    }
    let (start, rest) = blob.split_at(2);
    std::fs::remove_file(there.join("objects").join(start).join(rest)).unwrap();
    let ran = hub.opened(3);
    assert_eq!(ran.code, 2, "{}", ran.log);
    let says = "crag could not check this change";
    assert_eq!(hub.says(&sha), ("error".into(), says.into()), "{}", ran.log);
}

#[test]
fn settings_nobody_can_read_hold_everything_back() {
    let hub = Hub::decided("hub-settings");
    hub.on_main(20, |bed| {
        bed.write(SETTINGS, "[people.emilycarter]\nstandin = ['x']\n")
    });
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    let ran = hub.opened(3);
    assert_eq!(ran.code, 2);
    let says = "crag could not check this change";
    assert_eq!(hub.says(&sha), ("error".into(), says.into()));
    assert!(
        ran.log
            .contains("crag cannot read .crag/check.toml. Line 2."),
        "{}",
        ran.log
    );
    assert_eq!(hub.comments(3), []);
    assert!(hub.status(&sha).2.ends_with("/actions/runs/77"));
}

#[test]
fn warn_only_mode_says_the_same_and_is_green() {
    let mut hub = Hub::decided("hub-warn");
    hub.flags = vec!["--warn".into()];
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    let ran = hub.opened(3);
    let says = "1 decision applies, made by Emily Carter";
    assert_eq!((ran.code, hub.says(&sha)), (0, green(says)));
    assert_eq!(hub.comment(3), format!("{MARK}{FIRST}\n{NOTE}"));
}

#[test]
fn a_permission_that_is_missing_is_named_and_the_status_goes_out_all_the_same() {
    let hub = Hub::decided("hub-refused");
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    hub.github.lock().unwrap().refuses = vec![("POST /repos/acme/shop/issues", 403, 1)];
    let ran = hub.opened(3);
    assert_eq!(ran.code, 2);
    let needs = "crag could not write its comment. GitHub did not let crag write this. The \
                 workflow needs the permission pull-requests with write.";
    assert!(ran.log.contains(needs), "{}", ran.log);
    assert_eq!(hub.says(&sha), red(WAITS_FOR_EMILY));
    hub.github.lock().unwrap().refuses = vec![("POST /repos/acme/shop/statuses", 403, 1)];
    let ran = hub.opened(3);
    assert!(
        ran.log
            .contains("needs the permission statuses with write."),
        "{}",
        ran.log
    );
    assert_eq!(ran.code, 2);
    // GitHub failing for a moment is not the end.
    hub.github.lock().unwrap().refuses = vec![("GET /repos/acme/shop/pulls", 502, 1)];
    let ran = hub.opened(3);
    assert_eq!(ran.code, 2, "it was asked once here");
    assert!(ran
        .log
        .starts_with("crag could not check the pull requests of this repository."));
}

// --- What must not come out

/// The key, every part of it, the core's own keys, the token of the workflow, and
/// every note that is about no file of this change.
#[test]
fn nothing_that_is_secret_is_printed_or_written() {
    let hub = Hub::decided("hub-secret");
    let mut other = hub
        .bed
        .note("Ship the acquisition quietly", &["src/other.ts"]);
    other.subject = Some("secret.acquisition".into());
    hub.decide(JOSH, 17, other);
    let mut none = hub.bed.note("Fire nobody before March", &[]);
    none.subject = Some("secret.march".into());
    hub.decide(EMILY, 17, none);
    let sha = hub.bed.change(21);
    hub.pull(3, "joshmiller", REPO);
    let text = crag_crypto::encoding::unbase64url(hub.key.split_once(':').unwrap().1).unwrap();
    let carried: Value = serde_json::from_slice(&text).unwrap();
    let part = |name: &str| carried[name].as_str().unwrap().to_string();
    let sql = "SELECT secret FROM core_keys";
    let core_key: String = hub.bed.conn.query_row(sql, [], |r| r.get(0)).unwrap();
    let login = crag_crypto::encoding::base64(format!("x-access-token:{TOKEN}").as_bytes());
    let secrets = [
        hub.key.clone(),
        hub.key[20..60].into(),
        part("token"),
        part("member"),
        core_key,
        TOKEN.into(),
        login,
        "acquisition".into(),
        "Fire nobody".into(),
        "secret.march".into(),
        "Nobody else sees this one".into(),
    ];
    let mut seen = String::new();
    let mut look = |ran: Ran| {
        seen.push_str(&[ran.log, ran.summary, ran.outputs, ran.writes.concat()].concat());
        let github = hub.github.lock().unwrap();
        seen.push_str(&format!("{:?}{:?}", github.comments, github.statuses));
    };
    look(hub.opened(3));
    hub.review(3, "emilycarter", "APPROVED", &sha);
    look(hub.reviewed(3));
    hub.github.lock().unwrap().refuses = vec![("statuses", 500, 9)];
    look(hub.scheduled());
    look(hub.reviewed(3));
    assert!(seen.contains(TAX), "what applies is there");
    for secret in &secrets {
        assert!(!seen.contains(secret.as_str()), "{secret}");
    }
}

#[test]
fn it_runs_only_where_a_workflow_runs_it() {
    let asked = Asked::read(&["--github".to_string()]).unwrap();
    let mut log = Vec::new();
    let code = github::run_with(&asked, &|_| None, &mut log, &[]);
    assert_eq!(code, 2);
    assert_eq!(
        String::from_utf8(log).unwrap(),
        "crag could not check the pull requests of this repository. GITHUB_REPOSITORY is not set. \
         crag check --github runs in a workflow on GitHub.\n"
    );
    for bad in [
        &["--github", "--json"][..],
        &["--github", "--base", "main"],
        &["--github", "--approved-by", "emily"],
        &["--show-words"],
    ] {
        let words: Vec<String> = bad.iter().map(|word| word.to_string()).collect();
        assert!(Asked::read(&words).is_err(), "{bad:?}");
    }
}
