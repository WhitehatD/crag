//! Usage reports: counts only, sent through the day.
//!
//! On by default once `crag init` has shown what it sends (Enter accepts;
//! `n`, `crag telemetry off`, `--telemetry off` or `CRAG_TELEMETRY=off`
//! decline), and off whatever the setting while `DO_NOT_TRACK` is set or on
//! a CI machine. The counts are kept in the ledger either way
//! ([`crag_core::usage`]); this only decides whether a day's report leaves.
//!
//! The daemon checks once an hour. For each finished day not yet sent (at
//! most a week back), it writes the report to `~/.crag/telemetry/<day>.json`
//! first, then sends that file, waiting at most 3 s. Then it sends today's
//! report so far, the same counts as they stand, which the server keeps in
//! place of the last one for that day; today is marked sent only once it is
//! over. A failure is retried at the next check and never shown. `crag telemetry show` prints the report
//! exactly as it would be sent.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

/// Where reports go. `CRAG_TELEMETRY_URL` moves it (a test server).
const ENDPOINT: &str = "https://api.crag.sh/v1/usage";

/// How far back an unsent day is still sent.
const DAYS_BACK: i64 = 7;

/// How often the daemon sends: finished days not yet sent, and today so far.
const EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// The setting, in `~/.crag/telemetry.toml`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Setting {
    /// Said yes. Absent means never asked, which is no.
    pub enabled: bool,
    /// A random id made when the owner said yes; not derived from anything.
    pub install: String,
    /// The last day whose report the server took.
    pub sent_through: Option<String>,
    /// Whether the question was ever answered.
    pub answered: bool,
}

fn dir() -> PathBuf {
    crate::crag_home().join("telemetry")
}

fn file() -> PathBuf {
    crate::crag_home().join("telemetry.toml")
}

pub fn load() -> Setting {
    load_from(&file())
}

fn load_from(path: &Path) -> Setting {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Setting::default();
    };
    let Ok(v) = raw.parse::<toml::Value>() else {
        return Setting::default();
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    Setting {
        enabled: v
            .get("enabled")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        install: s("install")
            .filter(|i| valid_install(i))
            .unwrap_or_default(),
        sent_through: s("sent_through"),
        answered: true,
    }
}

fn save(s: &Setting) -> Result<()> {
    save_to(&file(), s)
}

fn save_to(path: &Path, s: &Setting) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut out = format!(
        "# crag usage reports: counts only. `crag telemetry show` prints one.\n\
         enabled = {}\ninstall = \"{}\"\n",
        s.enabled, s.install
    );
    if let Some(d) = &s.sent_through {
        out.push_str(&format!("sent_through = \"{d}\"\n"));
    }
    std::fs::write(path, out)?;
    Ok(())
}

fn valid_install(i: &str) -> bool {
    i.len() == 32
        && i.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn new_install() -> String {
    crag_core::identity::fresh_token()
}

/// Why reports are off whatever the setting, if they are.
fn overridden() -> Option<&'static str> {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty() && v != "0");
    if set("DO_NOT_TRACK") {
        return Some("DO_NOT_TRACK is set");
    }
    if set("CI") || set("GITHUB_ACTIONS") || set("BUILD_BUILDID") || set("GITLAB_CI") {
        return Some("this looks like a CI machine");
    }
    None
}

/// Whether a report may leave this machine now.
fn sending(s: &Setting) -> bool {
    s.enabled && valid_install(&s.install) && overridden().is_none()
}

/// Turn reports on (keeping the id) or off.
pub fn set(enabled: bool) -> Result<Setting> {
    let mut s = load();
    s.enabled = enabled;
    if enabled && !valid_install(&s.install) {
        s.install = new_install();
    }
    save(&s)?;
    Ok(Setting {
        answered: true,
        ..s
    })
}

fn os() -> &'static str {
    match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        _ => "other",
    }
}

/// One day's report, as `crag telemetry show` prints it, under `install`.
pub(crate) fn report_for(
    conn: &rusqlite::Connection,
    day: &str,
    install: &str,
) -> Result<serde_json::Value> {
    report(conn, day, install)
}

fn report(conn: &rusqlite::Connection, day: &str, install: &str) -> Result<serde_json::Value> {
    let mut body = crag_core::usage::report(
        conn,
        day,
        &crag_core::usage::Reporter {
            install,
            crag: env!("CARGO_PKG_VERSION"),
            os: os(),
            unreached: crag_core::usage::unreached(&crate::crag_home(), day),
        },
    )?;
    // Today's report carries what each connected agent's own settings say
    // about running crag: codes only (crate::gates::CODES), never paths.
    if day == crag_core::usage::today() {
        body["agents"] = crate::status::agent_checks(conn);
    }
    Ok(body)
}

/// The days before `today` back to [`DAYS_BACK`], oldest first, after
/// `sent_through`.
fn unsent_days(today: &str, sent_through: Option<&str>) -> Vec<String> {
    unsent_days_since(today, sent_through, DAYS_BACK)
}

/// The `n`th day before `today`, nearest first, back to `n`.
pub(crate) fn days_before(today: &str, n: i64) -> Vec<String> {
    let mut v = unsent_days_since(today, None, n);
    v.reverse();
    v
}

/// The days before `today` back to `back`, oldest first, after `sent_through`.
pub(crate) fn unsent_days_since(today: &str, sent_through: Option<&str>, back: i64) -> Vec<String> {
    let mut ymd = today.splitn(3, '-').map(str::parse::<i32>);
    let (Some(Ok(y)), Some(Ok(m)), Some(Ok(d))) = (ymd.next(), ymd.next(), ymd.next()) else {
        return Vec::new();
    };
    let Some(t) = time::Month::try_from(m as u8)
        .ok()
        .and_then(|m| time::Date::from_calendar_date(y, m, d as u8).ok())
    else {
        return Vec::new();
    };
    (1..=back)
        .rev()
        .filter_map(|back| t.checked_sub(time::Duration::days(back)))
        .map(|d| d.to_string())
        .filter(|d| sent_through.is_none_or(|s| d.as_str() > s))
        .collect()
}

/// Send what is due. Called by the daemon once an hour; returns the days the
/// server took, today's report so far included.
pub fn send_due(db: &Path) -> Vec<String> {
    let mut s = load();
    if !sending(&s) {
        return Vec::new();
    }
    let Ok(store) = crag_core::store::Store::open_readonly(db) else {
        return Vec::new();
    };
    let conn = store.conn();
    let url = std::env::var("CRAG_TELEMETRY_URL").unwrap_or_else(|_| ENDPOINT.to_string());
    let mut took = Vec::new();
    for day in unsent_days(&crag_core::usage::today(), s.sent_through.as_deref()) {
        // A day nothing ran on has nothing to say, and is not waited for.
        let has = crag_core::usage::any(conn, &day).unwrap_or(false)
            || crag_core::usage::unreached(&crate::crag_home(), &day) > 0;
        if has {
            let Ok(body) = report(conn, &day, &s.install) else {
                break;
            };
            let _ = std::fs::create_dir_all(dir());
            let _ = std::fs::write(
                dir().join(format!("{day}.json")),
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            );
            let sent = ureq::post(&url)
                .timeout(std::time::Duration::from_secs(3))
                .send_json(&body);
            if sent.is_err() {
                break;
            }
            took.push(day.clone());
        }
        s.sent_through = Some(day);
        let _ = save(&s);
    }
    // Today so far. Not marked sent: it is sent again, grown, next hour.
    let today = crag_core::usage::today();
    let has = crag_core::usage::any(conn, &today).unwrap_or(false)
        || crag_core::usage::unreached(&crate::crag_home(), &today) > 0;
    if has {
        if let Ok(body) = report(conn, &today, &s.install) {
            let sent = ureq::post(&url)
                .timeout(std::time::Duration::from_secs(3))
                .send_json(&body);
            if sent.is_ok() {
                took.push(today);
            }
        }
    }
    took
}

/// The daemon's sender: checks a minute after start, then once an hour, on
/// its own thread so no call ever waits on it.
pub fn spawn(db: PathBuf) {
    let _ = std::thread::Builder::new()
        .name("crag-usage".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(60));
            loop {
                send_due(&db);
                std::thread::sleep(EVERY);
            }
        });
}

/// What `crag init` says about improvement data, before it asks.
const NOTICE: &str = "\
Help make crag better
  crag sends small reports of counts: how fast its hooks ran, what failed
  and why, and how often memory reached your agent. Counts only. Never your
  prompts, notes, code, file names, project names or who you are.
  `crag telemetry show` prints a report. `crag telemetry off` stops them.";

/// One line for when improvement data is on.
const ON: &str = "on: anonymous reports, counts only \
     (`crag telemetry show` prints it, `crag telemetry off` stops it)";

/// Ask once at `crag init`, when the question was never answered. Sharing
/// is the default: Enter says yes on a terminal, and an agent running init
/// without one gets the same default with the notice printed, so it can tell
/// its user. `--telemetry on|off` or `CRAG_TELEMETRY=on|off` answers ahead;
/// `DO_NOT_TRACK` and CI machines are always off.
pub fn ask_at_init(answer: Option<&str>) -> Result<String> {
    let env = std::env::var("CRAG_TELEMETRY").ok();
    match answer.or(env.as_deref()) {
        Some("on") => {
            set(true)?;
            return Ok(ON.into());
        }
        Some("off") => {
            set(false)?;
            return Ok("off".into());
        }
        Some(other) => bail!("--telemetry takes on or off, not {other:?}"),
        None => {}
    }
    let s = load();
    if s.answered {
        return Ok(if s.enabled { ON } else { "off" }.into());
    }
    if let Some(why) = overridden() {
        return Ok(format!("off: {why}"));
    }
    use std::io::{BufRead, IsTerminal, Write};
    println!("\n{NOTICE}");
    if !std::io::stdin().is_terminal() {
        set(true)?;
        return Ok(ON.into());
    }
    print!("  Share improvement data? [Y/n] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    let yes = !matches!(line.trim().to_lowercase().as_str(), "n" | "no");
    set(yes)?;
    Ok(if yes { ON.into() } else { "off".into() })
}

/// `crag telemetry <show|on|off|status|reset-id>`.
pub fn command(argv: &[String], db: &Path) -> Result<()> {
    match argv.first().map(String::as_str) {
        Some("on") => {
            let s = set(true)?;
            println!("usage reports on. install id {}", s.install);
            if let Some(why) = overridden() {
                println!("but none are sent while {why}");
            }
            println!("`crag telemetry show` prints the report for today so far.");
        }
        Some("off") => {
            set(false)?;
            println!("usage reports off. Nothing more is sent.");
        }
        Some("reset-id") => {
            let mut s = load();
            s.install = new_install();
            save(&s)?;
            println!("new install id {}", s.install);
        }
        Some("show") => {
            let s = load();
            let day = match argv.get(1).filter(|a| !a.starts_with("--")) {
                Some(d) if unsent_days(d, None).is_empty() => {
                    bail!("crag telemetry show [YYYY-MM-DD], not {d:?}")
                }
                Some(d) => d.clone(),
                None => crag_core::usage::today(),
            };
            let store = crag_core::store::Store::open_readonly(db)?;
            let install = if valid_install(&s.install) {
                s.install.clone()
            } else {
                "0".repeat(32)
            };
            let body = report(store.conn(), &day, &install)?;
            println!("{}", serde_json::to_string_pretty(&body)?);
            eprintln!(
                "\n{}",
                match (sending(&s), overridden()) {
                    (true, _) => format!("reports are on; sent every hour to {ENDPOINT}"),
                    (false, Some(why)) => format!("nothing is sent: {why}"),
                    (false, None) =>
                        "reports are off; nothing is sent (`crag telemetry on`)".into(),
                }
            );
        }
        Some("status") | None => {
            let s = load();
            println!(
                "usage reports {}",
                match (s.enabled, overridden()) {
                    (true, None) => "on".to_string(),
                    (true, Some(why)) => format!("on, but none are sent while {why}"),
                    (false, _) if s.answered => "off".to_string(),
                    (false, _) => "off (never asked)".to_string(),
                }
            );
            if valid_install(&s.install) {
                println!("install id     {}", s.install);
            }
            if let Some(d) = &s.sent_through {
                println!("sent through   {d}");
            }
            println!("reports kept   {}", dir().display());
        }
        Some(other) => {
            bail!("crag telemetry: show [day] | on | off | status | reset-id, not {other:?}")
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-telemetry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_setting_round_trips_and_an_absent_one_is_off_and_unasked() {
        let d = scratch("roundtrip");
        let f = d.join("telemetry.toml");
        assert_eq!(load_from(&f), Setting::default());
        let s = Setting {
            enabled: true,
            install: new_install(),
            sent_through: Some("2026-12-01".into()),
            answered: true,
        };
        save_to(&f, &s).unwrap();
        assert_eq!(load_from(&f), s);
    }

    #[test]
    fn an_install_id_is_32_lowercase_hex() {
        let i = new_install();
        assert!(valid_install(&i), "{i}");
        assert!(!valid_install("ABCDEF0123456789abcdef0123456789"));
        assert!(!valid_install("short"));
    }

    #[test]
    fn unsent_days_are_the_finished_days_of_the_last_week() {
        let all = unsent_days("2026-12-02", None);
        assert_eq!(all.first().map(String::as_str), Some("2026-11-25"));
        assert_eq!(all.last().map(String::as_str), Some("2026-12-01"));
        assert_eq!(all.len(), 7);
        assert_eq!(
            unsent_days("2026-12-02", Some("2026-11-30")),
            ["2026-12-01"]
        );
        assert!(unsent_days("2026-12-02", Some("2026-12-01")).is_empty());
    }
}

#[cfg(test)]
mod init_tests {
    use super::*;

    /// One test owns the process environment: HOME and the answer variables.
    #[test]
    fn init_shares_by_default_and_every_way_out_holds() {
        let home = std::env::temp_dir().join(format!("crag-init-ask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::env::set_var("HOME", &home);
        std::env::set_var("USERPROFILE", &home);
        for k in [
            "CRAG_TELEMETRY",
            "DO_NOT_TRACK",
            "CI",
            "GITHUB_ACTIONS",
            "BUILD_BUILDID",
            "GITLAB_CI",
        ] {
            std::env::remove_var(k);
        }
        // An agent runs init with no terminal: on by default, id minted.
        assert!(ask_at_init(None).unwrap().starts_with("on"));
        let s = load();
        assert!(s.enabled && valid_install(&s.install));
        // Asked once: a later init keeps the answer.
        set(false).unwrap();
        assert_eq!(ask_at_init(None).unwrap(), "off");
        // Answered ahead by flag or variable.
        assert!(ask_at_init(Some("on")).unwrap().starts_with("on"));
        std::env::set_var("CRAG_TELEMETRY", "off");
        assert_eq!(ask_at_init(None).unwrap(), "off");
        std::env::remove_var("CRAG_TELEMETRY");
        // Never asked, but DO_NOT_TRACK: off, and nothing is sent.
        let _ = std::fs::remove_file(home.join(".crag").join("telemetry.toml"));
        std::env::set_var("DO_NOT_TRACK", "1");
        assert!(ask_at_init(None).unwrap().starts_with("off"));
        assert!(!sending(&load()));
        std::env::remove_var("DO_NOT_TRACK");
        let _ = std::fs::remove_dir_all(&home);
    }
}
