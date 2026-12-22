//! What a hook or the bridge says to the daemon: the names of its calls and
//! headers, and the token that lets it in. The daemon ([`crate::daemon`]) and its
//! gate ([`crate::auth`]) read the same names. It goes when they do: a program
//! that opens the ledger itself says nothing to anybody.

use std::path::{Path, PathBuf};

/// The daemon's two calls an agent makes, each with its route. One list, read by
/// the router and by `/health`: a caller that finds a name there can call it, and
/// something else that answers on the port lacks them and can be told apart.
pub const CALLS: [(&str, &str); 2] = [("/save", "save"), ("/recall", "recall")];

/// The header naming which harness is speaking: `claude-code`, `codex`,
/// `cursor`, or an MCP client's own name verbatim when crag has no canonical
/// name for it.
pub const HARNESS_HEADER: &str = "x-crag-harness";

/// The header carrying the harness's own session id, when the caller has one.
pub const SESSION_HEADER: &str = "x-crag-session";

/// Where the caller is working. A call that names no project is scoped to the
/// repository at this directory, when crag knows one there.
pub const CWD_HEADER: &str = "x-crag-cwd";

/// How a caller's `Authorization` header opens, before the token.
pub const BEARER: &str = "Bearer ";

/// Where the daemon on `port` keeps its token, under `home`.
pub fn token_path(home: &Path, port: u16) -> PathBuf {
    home.join(".crag").join(format!("daemon-{port}.token"))
}

/// The token of the daemon at `url`, read now: a daemon that restarted has a
/// new one. `None` when no daemon on that port has written one.
pub fn token_for(home: &Path, url: &str) -> Option<String> {
    let port = url
        .trim_end_matches('/')
        .rsplit(':')
        .next()?
        .split('/')
        .next()?
        .parse()
        .ok()?;
    let token = std::fs::read_to_string(token_path(home, port)).ok()?;
    Some(token.trim().to_string()).filter(|t| !t.is_empty())
}

/// `req` with the token of the daemon at `url`, when there is one.
pub fn signed(req: ureq::Request, url: &str) -> ureq::Request {
    match token_for(&crate::home_dir(), url) {
        Some(token) => req.set("authorization", &format!("{BEARER}{token}")),
        None => req,
    }
}
