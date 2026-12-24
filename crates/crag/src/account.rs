//! `crag login`: links this machine to a crag.sh account, the way `gh auth
//! login` does. Optional: everything local works without it.
//!
//! The device flow (RFC 8628): crag asks the API for a code, shows it, opens
//! the account page, and polls until the person approves it there. The API
//! then hands back a machine token, kept in `~/.crag/account.toml`.
//!
//! Linking sends the account what its page shows of this machine: the name, the
//! system, the crag version and the agents crag is connected to ([`card`]).
//! Being linked is no yes to usage counts. They go to the account only when the
//! owner said yes to that, one report a day, in place of the one without a name
//! ([`crate::telemetry::send_due`]); the card goes with each. `crag logout`
//! ends the link and revokes the token.

use crate::telemetry::Here;
use anyhow::{anyhow, bail, Context, Result};
use crag_core::private_file;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The API. `CRAG_API_URL` moves it (staging, a test server).
const API: &str = "https://api.crag.sh";

/// A linked machine, as kept in `~/.crag/account.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Linked {
    pub api: String,
    pub token: String,
    pub machine_id: String,
    pub login: String,
    pub linked_at: String,
}

fn file(crag_home: &Path) -> PathBuf {
    crag_home.join("account.toml")
}

fn api_base() -> String {
    std::env::var("CRAG_API_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| API.to_string())
        .trim_end_matches('/')
        .to_string()
}

/// The account this machine is linked to.
pub fn load() -> Option<Linked> {
    load_in(&crate::crag_home())
}

fn read(crag_home: &Path) -> Option<toml::Value> {
    private_file::read(&file(crag_home)).ok()?.text.parse().ok()
}

/// The account in the file under `crag_home`. The token was called `token` in
/// files of versions up to 1.0.8.
pub fn load_in(crag_home: &Path) -> Option<Linked> {
    let v = read(crag_home)?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let l = Linked {
        api: s("api")?,
        token: s("machine_token").or_else(|| s("token"))?,
        machine_id: s("machine_id").unwrap_or_default(),
        login: s("login").unwrap_or_default(),
        linked_at: s("linked_at").unwrap_or_default(),
    };
    (l.token.starts_with("crag_m_")).then_some(l)
}

fn save(crag_home: &Path, l: &Linked) -> Result<()> {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let out = format!(
        "# This machine's link to a crag.sh account. `crag logout` removes it.\n\
         api = {}\nmachine_token = {}\nmachine_id = {}\nlogin = {}\nlinked_at = {}\n",
        q(&l.api),
        q(&l.token),
        q(&l.machine_id),
        q(&l.login),
        q(&l.linked_at)
    );
    private_file::write(&file(crag_home), &out)?;
    Ok(())
}

/// Writes a file of an earlier version anew. Those versions sent counts to the
/// account every hour whatever `crag telemetry` was told. A daemon of theirs
/// that is still running reads this file each time and finds no `token` in it,
/// so it sends nothing more.
pub fn settle(crag_home: &Path) -> Result<()> {
    if read(crag_home).is_some_and(|v| v.get("token").is_some()) {
        if let Some(l) = load_in(crag_home) {
            save(crag_home, &l)?;
        }
    }
    Ok(())
}

/// Removes the link `l`, unless another took its place meanwhile.
fn forget(crag_home: &Path, l: &Linked) {
    if load_in(crag_home).is_none_or(|now| now.token == l.token) {
        let _ = std::fs::remove_file(file(crag_home));
    }
}

fn os() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        _ => "other",
    }
}

/// This machine's name, as the person would recognise it on the account page.
fn machine_name() -> String {
    let from_env = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok();
    let name = from_env
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .unwrap_or_default();
    let name: String = name.trim().chars().take(64).collect();
    if name.is_empty() {
        "this machine".into()
    } else {
        name
    }
}

fn machine() -> Value {
    json!({
        "name": machine_name(),
        "os": os(),
        "arch": std::env::consts::ARCH,
        "crag_version": env!("CARGO_PKG_VERSION"),
    })
}

/// A short id for an agent, from its display name: "Claude Code" -> "claude-code".
fn agent_id(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').chars().take(32).collect()
}

/// The agents crag is connected to on this machine: installed, and their
/// config names crag.
fn connected_agents(home: &Path) -> Vec<String> {
    crate::harness::Harness::ALL
        .into_iter()
        .filter(|h| h.is_present(home))
        .filter(|h| {
            std::fs::read_to_string(h.config_path(home)).is_ok_and(|c| c.contains("crag"))
                || h.mcp_config_path(home)
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .is_some_and(|c| c.contains("crag"))
        })
        .map(|h| agent_id(h.name()))
        .take(20)
        .collect()
}

/// What the account page shows of this machine. No count is in it: how many
/// notes there are is in the report, as a range.
pub fn card(home: &Path) -> Value {
    let mut card = machine();
    card["agents"] = json!(connected_agents(home));
    card
}

/// What an API call came back with.
enum Reply {
    Ok(Value),
    /// A 4xx with the server's `error` string.
    Refused(u16, String),
}

fn post(url: &str, token: Option<&str>, body: &Value, wait: Duration) -> Result<Reply> {
    let mut req = ureq::post(url).timeout(wait);
    if let Some(t) = token {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    match req.send_json(body) {
        Ok(r) => Ok(Reply::Ok(r.into_json().unwrap_or(Value::Null))),
        Err(ureq::Error::Status(code, r)) if (400..500).contains(&code) => {
            let v: Value = r.into_json().unwrap_or(Value::Null);
            Ok(Reply::Refused(
                code,
                v["error"].as_str().unwrap_or_default().to_string(),
            ))
        }
        Err(e) => Err(anyhow!(e)),
    }
}

fn open_browser(url: &str) -> bool {
    let spawned = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    spawned.is_ok()
}

/// What `crag init` says at the end on a machine with no account. A
/// suggestion, never a step: everything works without it.
pub const SUGGESTION: &str = "\
Next: run `crag login` (free). It opens a sign-in page in the browser; the
person signs in and presses Connect, and the machine is linked. If you are an
agent setting crag up, run it now and tell the person to press Connect.
The account page then lists this machine and says when an update is out. With
usage counts on, it also shows what crag does: sessions that started with
notes, notes saved, and notes one agent saved and another one used. Notes stay
on this machine until somebody shares them, and are sealed then: crag.sh cannot
read them.";

const WHAT_IT_SENDS: &str = "\
Your account page will show this machine: its name, its system, its crag
version, and the agents crag is connected to. Usage counts go to the account
only if you say yes to them. Your prompts and code stay on this machine. So do
your notes, until you share a core: its notes are sealed here first, and crag.sh
cannot read them.";

/// `crag login [--no-browser]`.
pub fn login(argv: &[String], here: &Here) -> Result<()> {
    if let Some(l) = load() {
        println!(
            "This machine is already linked to {} on {}. `crag logout` first to link another account.",
            if l.login.is_empty() { "an account" } else { &l.login },
            l.api
        );
        return Ok(());
    }
    let base = api_base();
    let start = match post(
        &format!("{base}/v1/device/code"),
        None,
        &json!({ "machine": machine() }),
        Duration::from_secs(10),
    )
    .with_context(|| format!("could not reach {base}"))?
    {
        Reply::Ok(v) => v,
        Reply::Refused(code, e) => bail!("{base} refused the request ({code} {e})"),
    };
    let device_code = start["device_code"]
        .as_str()
        .ok_or_else(|| anyhow!("the server sent no device code"))?
        .to_string();
    let user_code = start["user_code"].as_str().unwrap_or_default();
    let uri = start["verification_uri"].as_str().unwrap_or_default();
    let full = start["verification_uri_complete"].as_str().unwrap_or(uri);
    let expires = start["expires_in"].as_u64().unwrap_or(900);
    let mut interval = start["interval"].as_u64().unwrap_or(5).max(1);

    println!("\n{WHAT_IT_SENDS}\n");
    let no_browser = argv.iter().any(|a| a == "--no-browser");
    if !no_browser && open_browser(full) {
        println!("Your browser is open. Press Connect there if it shows the code {user_code}.");
    } else {
        println!(
            "Open this link and press Connect if it shows the code {user_code}:
  {full}"
        );
    }
    println!("Waiting...");

    let deadline = std::time::Instant::now() + Duration::from_secs(expires);
    loop {
        std::thread::sleep(Duration::from_secs(interval));
        if std::time::Instant::now() > deadline {
            bail!("the code expired. Run `crag login` again.");
        }
        let reply = match post(
            &format!("{base}/v1/device/token"),
            None,
            &json!({ "device_code": device_code }),
            Duration::from_secs(10),
        ) {
            Ok(r) => r,
            // A dropped connection is retried at the next interval.
            Err(_) => continue,
        };
        match reply {
            Reply::Ok(v) => {
                let token = v["token"].as_str().unwrap_or_default().to_string();
                if !token.starts_with("crag_m_") {
                    bail!("the server sent no machine token");
                }
                let login = v["account"]["login"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let l = Linked {
                    api: base.clone(),
                    token,
                    machine_id: v["machine_id"].as_str().unwrap_or_default().to_string(),
                    login: login.clone(),
                    linked_at: now_iso(),
                };
                save(&here.crag_home(), &l)?;
                println!(
                    "\nLinked to {}. This machine now shows on your account page.",
                    if login.is_empty() {
                        "your account"
                    } else {
                        &login
                    }
                );
                if v["account"]["founding_member"] == true {
                    println!("Founding member. Thank you for being here early.");
                }
                // The page shows the agents at once. This is the card alone.
                let _ = post_as(&l, "heartbeat", &card(&here.home));
                whose_it_is_changed(&here.db);
                if let Some(said) = crate::telemetry::after_login(here) {
                    println!("{said}");
                }
                return Ok(());
            }
            Reply::Refused(_, e) => match e.as_str() {
                "authorization_pending" => {}
                "slow_down" => interval += 5,
                "access_denied" => bail!("the request was denied in the browser."),
                "expired_token" => bail!("the code expired. Run `crag login` again."),
                other => bail!("the server refused: {other}"),
            },
        }
    }
}

/// Has the servers of shared cores say whose this machine is at the next sync, and not up
/// to an hour later. A ledger that cannot be opened now does it then.
fn whose_it_is_changed(db: &Path) {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE;
    if let Ok(conn) = rusqlite::Connection::open_with_flags(db, flags) {
        let _ = conn.busy_timeout(Duration::from_secs(2));
        let _ = crag_core::record::identity::ask_again(&conn);
    }
}

/// `crag logout`: revoke this machine's token and forget it.
pub fn logout(here: &Here) -> Result<()> {
    let Some(l) = load() else {
        println!("This machine is not linked to an account.");
        return Ok(());
    };
    let revoked = post_as(&l, "logout", &json!({}));
    forget(&here.crag_home(), &l);
    whose_it_is_changed(&here.db);
    match revoked {
        Ok(_) => println!("Logged out. This machine is no longer linked to {}.", l.login),
        Err(_) => println!(
            "Logged out here. The server could not be reached, so also disconnect this machine on your account page."
        ),
    }
    if let Some(said) = crate::telemetry::after_logout(here) {
        println!("{said}");
    }
    Ok(())
}

/// What the account service signs about whose machine this is, for a server of a core
/// that works with that service: the core's id, the machine's key, the account. `None`
/// when this machine is linked to none, when `server` is not one of that service, which is
/// then told nothing of it, and when it does not answer. An error where it says that this
/// account may not have a place in that core, with its reason.
pub fn seat(server: &str, core: &str, key: &str) -> Result<Option<String>> {
    let Some(linked) = linked() else {
        return Ok(None);
    };
    let api = linked.api.trim_end_matches('/');
    match is_one_service(api, server) {
        true => crate::sync::identity::ask_for_seat(api, &linked.token, core, key),
        false => Ok(None),
    }
}

/// The account this machine is linked to.
#[cfg(not(test))]
pub fn linked() -> Option<Linked> {
    load()
}

/// In a test never the account of whoever runs it.
#[cfg(test)]
pub fn linked() -> Option<Linked> {
    FOR_TEST.with_borrow(Clone::clone)
}

#[cfg(test)]
thread_local! {
    pub(crate) static FOR_TEST: std::cell::RefCell<Option<Linked>> =
        const { std::cell::RefCell::new(None) };
}

/// Whether two addresses are of one service: they have one host, or the names `api` and
/// `cores` in one domain, as api.crag.sh and cores.crag.sh have. That two names share an
/// ending says little: whoever wants one gets one below `co.uk`.
fn is_one_service(api: &str, server: &str) -> bool {
    let parts = |url: &str| {
        let url = ureq::get(url).request_url().ok()?;
        let url = url.as_url();
        Some((url.scheme().to_string(), url.host_str()?.to_string()))
    };
    let (Some(api), Some(server)) = (parts(api), parts(server)) else {
        return false;
    };
    let domain = |host: &str, name: &str| host.strip_prefix(name).map(String::from);
    let of_api = domain(&api.1, "api.");
    api.0 == server.0
        && (api.1 == server.1 || of_api.is_some() && of_api == domain(&server.1, "cores."))
}

/// `crag whoami`.
pub fn whoami() -> Result<()> {
    match load() {
        Some(l) => println!(
            "{} on {} (linked {})",
            if l.login.is_empty() {
                "linked"
            } else {
                &l.login
            },
            l.api,
            l.linked_at.get(..10).unwrap_or(&l.linked_at)
        ),
        None => println!("Not logged in. `crag login` links this machine to a crag.sh account."),
    }
    Ok(())
}

fn now_iso() -> String {
    let secs = crag_core::store::stamp::system().as_secs() as i64;
    let t =
        time::OffsetDateTime::from_unix_timestamp(secs).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// The machine id as the usage report's `install` field: the same 32
/// lowercase hex characters an anonymous report carries, so the server checks
/// both with one schema.
pub fn install_of(machine_id: &str) -> String {
    machine_id
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Posts to one of the calls a linked machine has.
fn post_as(l: &Linked, call: &str, body: &Value) -> Result<Reply> {
    post(
        &format!("{}/v1/machine/{call}", l.api.trim_end_matches('/')),
        Some(&l.token),
        body,
        Duration::from_secs(5),
    )
}

/// Sends the account one report, after the card its page shows, and says
/// whether it took the report. A machine that was disconnected on the account
/// page learns it here, and forgets the link. Only
/// [`crate::telemetry::send_due`] calls this: it knows whether counts may go.
pub fn send_counts(crag_home: &Path, l: &Linked, card: &Value, report: &Value) -> bool {
    let mut taken = false;
    for (call, body) in [("heartbeat", card), ("usage", report)] {
        taken = match post_as(l, call, body) {
            Ok(Reply::Ok(_)) => true,
            Ok(Reply::Refused(401, _)) => {
                forget(crag_home, l);
                return false;
            }
            Ok(Reply::Refused(..)) => false,
            Err(_) => return false,
        };
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-account-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_link_round_trips_and_a_bad_one_is_none() {
        let home = scratch("rt");
        assert_eq!(load_in(&home), None);
        let l = Linked {
            api: "https://staging.api.crag.sh".into(),
            token: "crag_m_abc\"def".into(),
            machine_id: "m-1".into(),
            login: "emily".into(),
            linked_at: "2026-12-02T18:00:00Z".into(),
        };
        save(&home, &l).unwrap();
        assert_eq!(load_in(&home), Some(l.clone()));
        let other = Linked {
            token: "crag_m_other".into(),
            ..l.clone()
        };
        forget(&home, &other);
        assert_eq!(load_in(&home), Some(l.clone()), "a newer link stays");
        forget(&home, &l);
        assert_eq!(load_in(&home), None);
        std::fs::write(
            file(&home),
            "api = \"x\"\ntoken = \"not-a-machine-token\"\n",
        )
        .unwrap();
        assert_eq!(load_in(&home), None);
    }

    #[test]
    fn a_link_an_earlier_version_made_holds_and_that_version_finds_none() {
        let home = scratch("settle");
        // What versions up to 1.0.8 need to find before they send anything.
        let old_version_is_linked = || {
            let text = std::fs::read_to_string(file(&home)).unwrap();
            let v = text.parse::<toml::Value>().unwrap();
            v.get("token").and_then(|t| t.as_str()).is_some()
        };
        std::fs::write(
            file(&home),
            "# This machine's link to a crag.sh account. `crag logout` removes it.\n\
             api = \"https://api.crag.sh\"\ntoken = \"crag_m_0123\"\nmachine_id = \"m-1\"\n\
             login = \"emily\"\nlinked_at = \"2026-12-02T18:00:00Z\"\n\
             usage_through = \"2026-12-20\"\n",
        )
        .unwrap();
        assert!(old_version_is_linked());
        let before = load_in(&home).unwrap();
        assert_eq!(before.token, "crag_m_0123");
        settle(&home).unwrap();
        assert_eq!(load_in(&home), Some(before));
        assert!(!old_version_is_linked());
        let text = std::fs::read(file(&home)).unwrap();
        settle(&home).unwrap();
        assert_eq!(
            std::fs::read(file(&home)).unwrap(),
            text,
            "and is left alone after"
        );
    }

    /// Whose machine this is goes to servers of the service it is linked to alone, and
    /// that service hears of no other.
    #[test]
    fn a_server_is_of_the_account_service_by_its_domain() {
        for (server, is) in [
            ("https://cores.crag.sh", true),
            ("https://CORES.crag.sh/v2", true),
            ("https://cores.crag.sh.example", false),
            ("https://crag.sh@evil.example", false),
            ("https://evilcrag.sh", false),
            ("https://evil.example\\@cores.crag.sh", false),
            ("https://cores.crag.sh@evil.example", false),
            ("https://evil.crag.sh", false),
            ("http://cores.crag.sh", false),
            ("https://api.crag.sh:8443", true),
            ("https://cores.acme.example", false),
            ("http://127.0.0.1:8790", false),
            ("cores.crag.sh", false),
        ] {
            assert_eq!(
                is_one_service("https://api.crag.sh", server),
                is,
                "{server}"
            );
        }
        let (one, other) = ("http://127.0.0.1:1", "http://127.0.0.1:2");
        assert!(is_one_service(one, other));
        assert!(!is_one_service(one, "http://128.0.0.1:2"));
        let (api, evil) = ("https://api.acme.co.uk", "https://cores.co.uk");
        assert!(!is_one_service(api, evil));
        assert!(!is_one_service(api, "https://evil.co.uk"));
        assert!(is_one_service(api, "https://cores.acme.co.uk"));
    }

    #[test]
    fn agent_ids_are_short_lowercase_slugs() {
        assert_eq!(agent_id("Claude Code"), "claude-code");
        assert_eq!(agent_id("GitHub Copilot"), "github-copilot");
        assert_eq!(agent_id("Codex"), "codex");
        assert_eq!(agent_id(" Cursor  (CLI) "), "cursor-cli");
    }

    #[test]
    fn a_machine_id_reports_as_32_hex() {
        assert_eq!(
            install_of("0F8FAD5B-D9CB-469F-A165-70867728950E"),
            "0f8fad5bd9cb469fa16570867728950e"
        );
    }
}
