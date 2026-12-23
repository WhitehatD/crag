//! `crag login`: links this machine to a crag.sh account, the way `gh auth
//! login` does. Optional: everything local works without it.
//!
//! The device flow (RFC 8628): crag asks the API for a code, shows it, opens
//! the account page, and polls until the person approves it there. The API
//! then hands back a machine token, kept in `~/.crag/account.toml`.
//!
//! A linked machine tells its account how it is doing: the daemon sends a
//! heartbeat at start and once an hour (crag version, connected agents, a
//! band for the memory's size), and the same usage counts the improvement
//! data holds, tied to the account: each finished day, and today so far. Being logged in is that
//! consent, and `crag login` says so before it starts. `crag logout` stops
//! both and revokes the token.

use anyhow::{anyhow, bail, Context, Result};
use crag_core::private_file;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The API. `CRAG_API_URL` moves it (staging, a test server).
const API: &str = "https://api.crag.sh";

/// How often the daemon tells the account it is alive.
const EVERY: Duration = Duration::from_secs(3600);

/// How far back an unsent day of usage is still sent.
const DAYS_BACK: i64 = 7;

/// A linked machine, as kept in `~/.crag/account.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Linked {
    pub api: String,
    pub token: String,
    pub machine_id: String,
    pub login: String,
    pub linked_at: String,
    /// The last day whose usage the account took.
    pub usage_through: Option<String>,
}

fn file() -> PathBuf {
    crate::crag_home().join("account.toml")
}

fn api_base() -> String {
    std::env::var("CRAG_API_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| API.to_string())
        .trim_end_matches('/')
        .to_string()
}

pub fn load() -> Option<Linked> {
    load_from(&file())
}

fn load_from(path: &Path) -> Option<Linked> {
    let v = private_file::read(path)
        .ok()?
        .text
        .parse::<toml::Value>()
        .ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let l = Linked {
        api: s("api")?,
        token: s("token")?,
        machine_id: s("machine_id").unwrap_or_default(),
        login: s("login").unwrap_or_default(),
        linked_at: s("linked_at").unwrap_or_default(),
        usage_through: s("usage_through"),
    };
    (l.token.starts_with("crag_m_")).then_some(l)
}

fn save(l: &Linked) -> Result<()> {
    save_to(&file(), l)
}

fn save_to(path: &Path, l: &Linked) -> Result<()> {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let mut out = format!(
        "# This machine's link to a crag.sh account. `crag logout` removes it.\n\
         api = {}\ntoken = {}\nmachine_id = {}\nlogin = {}\nlinked_at = {}\n",
        q(&l.api),
        q(&l.token),
        q(&l.machine_id),
        q(&l.login),
        q(&l.linked_at)
    );
    if let Some(d) = &l.usage_through {
        out.push_str(&format!("usage_through = {}\n", q(d)));
    }
    private_file::write(path, &out)?;
    Ok(())
}

fn forget() {
    let _ = std::fs::remove_file(file());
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
fn connected_agents() -> Vec<String> {
    let home = crate::home_dir();
    crate::harness::Harness::ALL
        .into_iter()
        .filter(|h| h.is_present(&home))
        .filter(|h| {
            std::fs::read_to_string(h.config_path(&home)).is_ok_and(|c| c.contains("crag"))
                || h.mcp_config_path(&home)
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .is_some_and(|c| c.contains("crag"))
        })
        .map(|h| agent_id(h.name()))
        .take(20)
        .collect()
}

/// The size of a memory as a band, never the number.
pub fn notes_band(n: i64) -> &'static str {
    match n {
        i64::MIN..=0 => "0",
        1..=99 => "1-99",
        100..=999 => "100-999",
        1000..=9999 => "1k-10k",
        10000..=99999 => "10k-100k",
        _ => "100k+",
    }
}

fn memory(db: &Path) -> Value {
    let Ok(store) = crag_core::store::Store::open_readonly(db) else {
        return json!({ "notes_band": "0", "projects": 0 });
    };
    let notes: i64 = store
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM insights
             WHERE status = 'active' AND superseded_by IS NULL AND origin = 'ledger'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let projects = store.projects().map(|p| p.len()).unwrap_or(0).min(10_000);
    json!({ "notes_band": notes_band(notes), "projects": projects })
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
The account page then shows what crag does for them: sessions that started
with their memory, decisions remembered, notes shared between agents, and
whether crag runs in each agent. Notes stay on this machine until somebody
shares them, and are sealed then: crag.sh cannot read them.";

const WHAT_IT_SENDS: &str = "\
A linked machine shows on your account page with its crag version, the
agents crag is connected to, and how many notes it holds (as a range).
It also sends the same counts as improvement data. Your prompts and
code stay on this machine. So do your notes, until you share a core:
its notes are sealed here first, and crag.sh cannot read them.";

/// `crag login [--no-browser]`.
pub fn login(argv: &[String]) -> Result<()> {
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
                    // Usage starts from today: earlier days were not covered
                    // by this consent.
                    usage_through: Some(yesterday()),
                };
                save(&l)?;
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
                // Tell the account at once rather than at the daemon's next hour.
                let _ = heartbeat(&l, &crate::default_db());
                whose_it_is_changed(&crate::default_db());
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
pub fn logout() -> Result<()> {
    let Some(l) = load() else {
        println!("This machine is not linked to an account.");
        return Ok(());
    };
    let revoked = post(
        &format!("{}/v1/machine/logout", l.api),
        Some(&l.token),
        &json!({}),
        Duration::from_secs(5),
    );
    forget();
    whose_it_is_changed(&crate::default_db());
    match revoked {
        Ok(_) => println!("Logged out. This machine is no longer linked to {}.", l.login),
        Err(_) => println!(
            "Logged out here. The server could not be reached, so also disconnect this machine on your account page."
        ),
    }
    Ok(())
}

/// What the account service signs about whose machine this is, for a server of a core
/// that works with that service: the core's id, the machine's key, the account. `None`
/// when this machine is linked to none, when `server` is not one of that service, which is
/// then told nothing of it, and when it does not answer.
pub fn seat(server: &str, core: &str, key: &str) -> Option<String> {
    let linked = linked()?;
    let api = linked.api.trim_end_matches('/');
    if !is_one_service(api, server) {
        return None;
    }
    crate::sync::identity::ask_for_seat(api, &linked.token, core, key)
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

/// Whether two addresses are of one service: they have one host, or hosts of one domain,
/// as api.crag.sh and cores.crag.sh have.
fn is_one_service(one: &str, other: &str) -> bool {
    fn domain(url: &str) -> Option<String> {
        let host = url.split_once("://")?.1;
        let host = host.split(['/', '?', '#']).next()?;
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        let name = host.split(':').next()?.to_ascii_lowercase();
        // An address, or a name without a domain, is one machine.
        let is_name = name.contains('.') && name.contains(|c: char| c.is_ascii_alphabetic());
        if !is_name {
            return Some(name);
        }
        let labels: Vec<&str> = name.rsplit('.').take(2).collect();
        Some(format!("{}.{}", labels[1], labels[0]))
    }
    domain(one).is_some_and(|one| !one.is_empty() && domain(other) == Some(one))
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
    let t = time::OffsetDateTime::now_utc();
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
fn install_of(machine_id: &str) -> String {
    machine_id
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn yesterday() -> String {
    let today = crag_core::usage::today();
    crate::telemetry::days_before(&today, 1)
        .into_iter()
        .next()
        .unwrap_or(today)
}

/// Whether the server says this token is gone; then the link is forgotten.
fn revoked(r: &Reply) -> bool {
    matches!(r, Reply::Refused(401, _))
}

fn heartbeat(l: &Linked, db: &Path) -> Result<()> {
    let mut body = machine();
    body["agents"] = json!(connected_agents());
    body["memory"] = memory(db);
    let r = post(
        &format!("{}/v1/machine/heartbeat", l.api),
        Some(&l.token),
        &body,
        Duration::from_secs(5),
    )?;
    if revoked(&r) {
        forget();
        bail!("revoked");
    }
    Ok(())
}

/// Send each finished day of usage the account has not taken yet.
fn send_usage(l: &mut Linked, db: &Path) -> Result<()> {
    let Ok(store) = crag_core::store::Store::open_readonly(db) else {
        return Ok(());
    };
    let conn = store.conn();
    let today = crag_core::usage::today();
    for day in crate::telemetry::unsent_days_since(&today, l.usage_through.as_deref(), DAYS_BACK) {
        let has = crag_core::usage::any(conn, &day).unwrap_or(false);
        if has {
            let body = crate::telemetry::report_for(conn, &day, &install_of(&l.machine_id))?;
            let r = post(
                &format!("{}/v1/machine/usage", l.api),
                Some(&l.token),
                &body,
                Duration::from_secs(5),
            )?;
            if revoked(&r) {
                forget();
                bail!("revoked");
            }
            if let Reply::Refused(..) = r {
                // A report the server will not take is not retried forever.
            }
        }
        l.usage_through = Some(day);
        save(l)?;
    }
    // Today so far, so the account page is current within the hour. Not
    // marked sent: the server replaces it each hour until the day is over.
    if crag_core::usage::any(conn, &today).unwrap_or(false) {
        let body = crate::telemetry::report_for(conn, &today, &install_of(&l.machine_id))?;
        let r = post(
            &format!("{}/v1/machine/usage", l.api),
            Some(&l.token),
            &body,
            Duration::from_secs(5),
        )?;
        if revoked(&r) {
            forget();
            bail!("revoked");
        }
    }
    Ok(())
}

/// The daemon's side: a heartbeat at start and once an hour, then any
/// finished days of usage. On its own thread; nothing waits on it, and a
/// failure is retried at the next hour without a word.
pub fn spawn(db: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("crag-account".into())
        .spawn(move || loop {
            if let Some(mut l) = load() {
                if heartbeat(&l, &db).is_ok() {
                    let _ = send_usage(&mut l, &db);
                }
            }
            std::thread::sleep(EVERY);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-account-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("account.toml")
    }

    #[test]
    fn a_link_round_trips_and_a_bad_one_is_none() {
        let p = scratch("rt");
        assert_eq!(load_from(&p), None);
        let l = Linked {
            api: "https://staging.api.crag.sh".into(),
            token: "crag_m_abc\"def".into(),
            machine_id: "m-1".into(),
            login: "someone".into(),
            linked_at: "2026-12-02T18:00:00Z".into(),
            usage_through: Some("2026-12-01".into()),
        };
        save_to(&p, &l).unwrap();
        assert_eq!(load_from(&p), Some(l));
        std::fs::write(&p, "api = \"x\"\ntoken = \"not-a-machine-token\"\n").unwrap();
        assert_eq!(load_from(&p), None);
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

    #[test]
    fn note_counts_become_bands() {
        assert_eq!(notes_band(0), "0");
        assert_eq!(notes_band(1), "1-99");
        assert_eq!(notes_band(999), "100-999");
        assert_eq!(notes_band(4204), "1k-10k");
        assert_eq!(notes_band(250_000), "100k+");
    }
}
