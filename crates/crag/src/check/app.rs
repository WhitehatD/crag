//! The crag app: how the comment, the status and the request for a review get to be
//! written by crag and not by `github-actions`.
//!
//! GitHub gives a run of a workflow a signed line about itself, when the workflow says
//! `id-token: write`. Our server reads which repository that is, and gives back a token
//! of the crag app for this one repository, where the app is installed. The token writes
//! the answer and nothing is read with it. It is ended with the run.
//!
//! Without it everything goes on as before, in the name of `github-actions`: when the
//! workflow does not say `id-token: write`, which is how to do without the app, when the
//! app is not installed, and when our server does not answer.

use super::github::{given, Env};
use anyhow::{bail, ensure, Context, Result};
use crag_core::words::printable;
use serde::Deserialize;
use serde_json::Value;
use std::io::Read;
use std::time::Duration;

/// How long our server is waited for, each time it is asked.
const WAIT: Duration = Duration::from_secs(10);

/// How often it is asked.
const TRIES: usize = 3;

/// The most of a reply that is read.
const REPLY_MAX: u64 = 64 << 10;

/// Another file like `check/app.json`: for a server of one's own, and for tests.
const OTHER: &str = "CRAG_APP_FILE";

/// The app as it is registered with GitHub, from `check/app.json`. Until it is, `slug` is
/// empty and `id` is 0, and nobody is asked for anything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// As in `github.com/apps/<slug>`.
    pub slug: String,
    pub id: u64,
    /// Who gives out its tokens. The signed line is made for this address alone.
    pub exchange: String,
}

impl App {
    pub fn known() -> Result<App> {
        let app = serde_json::from_str(include_str!("../../../../check/app.json"));
        app.context("check/app.json is not one this crag reads")
    }

    /// The app a run has to do with.
    fn of(env: Env) -> Result<App> {
        let Some(file) = given(env, OTHER) else {
            return App::known();
        };
        let text = std::fs::read(&file).with_context(|| format!("reading {file}"))?;
        serde_json::from_slice(&text).with_context(|| format!("{file} is no app"))
    }

    pub fn is_registered(&self) -> bool {
        !self.slug.is_empty() && self.id > 0
    }

    /// What it is called under what it writes.
    pub fn login(&self) -> String {
        format!("{}[bot]", self.slug)
    }

    /// Where somebody installs it for a repository.
    pub fn page(&self) -> String {
        format!("https://github.com/apps/{}", self.slug)
    }
}

/// What came of asking for a token.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The app, when there is one.
    pub app: Option<App>,
    pub token: Option<String>,
    /// What the log of the run says about it.
    pub says: Option<String>,
}

/// Asks for a token of the app for the repository of this run. `waits` is how long to
/// wait before our server is asked once more.
pub fn token(env: Env, waits: &[Duration], hide: &mut dyn FnMut(&str)) -> Found {
    let app = match App::of(env) {
        Ok(app) if app.is_registered() => app,
        Ok(_) => return Found::default(),
        Err(why) => {
            return Found {
                says: Some(format!("The crag app cannot be used. {why:#}.")),
                ..Found::default()
            }
        }
    };
    let asked = (
        given(env, "ACTIONS_ID_TOKEN_REQUEST_URL"),
        given(env, "ACTIONS_ID_TOKEN_REQUEST_TOKEN"),
    );
    let (Some(line_at), Some(may_ask)) = asked else {
        return Found {
            app: Some(app),
            ..Found::default()
        };
    };
    let agent = ureq::AgentBuilder::new()
        .timeout(WAIT)
        // What is sent is for these two addresses alone.
        .redirects(0)
        .user_agent("crag")
        .build();
    let mut says = None;
    let mut token = None;
    for try_ in 0..TRIES {
        if try_ > 0 {
            let wait = waits.get(try_ - 1).or(waits.last());
            std::thread::sleep(wait.copied().unwrap_or_default());
        }
        // A new line for each time: one can be used once.
        let line = signed_line(&agent, &line_at, &may_ask, &app.exchange);
        let given = line.and_then(|line| {
            hide(&line);
            exchange(&agent, &app, &line)
        });
        match given {
            Ok(Answer::Token(found)) => {
                hide(&found);
                (token, says) = (Some(found), None);
                break;
            }
            Ok(Answer::NotInstalled) => {
                says = Some(format!(
                    "The crag app is not installed for this repository, so github-actions writes \
                     the answer. Install it at {}",
                    app.page()
                ));
                break;
            }
            Err(why) => {
                says = Some(format!(
                    "The crag app could not be used, so github-actions writes the answer. {why:#}."
                ));
            }
        }
    }
    let app = Some(app);
    Found { app, token, says }
}

enum Answer {
    Token(String),
    NotInstalled,
}

/// What GitHub signs about this run, for `audience`.
fn signed_line(agent: &ureq::Agent, at: &str, may_ask: &str, audience: &str) -> Result<String> {
    let request = agent
        .get(at)
        .query("audience", audience)
        .set("authorization", &format!("Bearer {may_ask}"));
    let reply = match request.call() {
        Ok(reply) => reply,
        Err(ureq::Error::Status(status, _)) => {
            bail!("GitHub did not say which run this is ({status})")
        }
        Err(why) => bail!("GitHub did not say which run this is: {}", kind_of(&why)),
    };
    let reply = read(reply).context("GitHub's word about this run cannot be read")?;
    let line = reply["value"].as_str().unwrap_or_default();
    ensure!(
        is_token(line),
        "GitHub's word about this run cannot be read"
    );
    Ok(line.into())
}

fn exchange(agent: &ureq::Agent, app: &App, line: &str) -> Result<Answer> {
    let request = agent
        .post(&app.exchange)
        .set("authorization", &format!("Bearer {line}"));
    let reply = match request.call() {
        Ok(reply) => reply,
        Err(ureq::Error::Status(404, reply)) => {
            let reply = read(reply).unwrap_or_default();
            ensure!(
                reply["error"] == "not_installed",
                "The server of the crag app does not know this address (404)"
            );
            return Ok(Answer::NotInstalled);
        }
        Err(ureq::Error::Status(status, reply)) => {
            let reply = read(reply).unwrap_or_default();
            let why = reply["error"].as_str().map(printable).unwrap_or_default();
            let why = if why.is_empty() {
                why
            } else {
                format!(", {why}")
            };
            bail!("The server of the crag app refused ({status}{why})")
        }
        Err(why) => bail!(
            "The server of the crag app did not answer: {}",
            kind_of(&why)
        ),
    };
    let reply = read(reply).context("The reply of the crag app's server cannot be read")?;
    let token = reply["token"].as_str().unwrap_or_default();
    ensure!(
        is_token(token),
        "The reply of the crag app's server cannot be read"
    );
    Ok(Answer::Token(token.into()))
}

/// What went wrong on the way, without the address: that can have a secret in it.
fn kind_of(why: &ureq::Error) -> String {
    why.kind().to_string()
}

/// Whether this can go into a header, and into a line of the log that hides it.
fn is_token(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_graphic())
}

fn read(reply: ureq::Response) -> Result<Value> {
    let mut text = Vec::new();
    reply.into_reader().take(REPLY_MAX).read_to_end(&mut text)?;
    Ok(serde_json::from_slice(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// It is filled in once the app is registered. Half of it would send people to a page
    /// that is not there.
    #[test]
    fn the_app_is_registered_whole_or_not_at_all() {
        let app = App::known().unwrap();
        assert_eq!(app.slug.is_empty(), app.id == 0);
        assert_eq!(app.exchange, "https://api.crag.sh/v1/github/token");
        let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        assert!(app.slug.chars().all(is_plain));
    }

    #[test]
    fn nobody_is_asked_before_the_app_is_registered() {
        if App::known().unwrap().is_registered() {
            return;
        }
        let env = |name: &str| (name != OTHER).then(|| format!("http://127.0.0.1:1/{name}"));
        let mut hidden = Vec::new();
        let found = token(&env, &[], &mut |text| hidden.push(text.to_string()));
        assert_eq!((found, hidden), (Found::default(), vec![]));
    }
}
