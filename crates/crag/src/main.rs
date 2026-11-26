//! crag — one binary that attaches to the device.
//!
//! The device is a place to stand. Standing there, crag can ask a file what it
//! says, a repo what it recorded, a port whether anything answers. It asks
//! again when the ground moves under a question, and writes whether each rule
//! still holds into the instruction file the agent reads while standing there.

mod arrival;
mod backfill;
mod check;
mod daemon;
mod harness;
mod hook;
mod mcp;
mod replay;
mod service;
mod status;

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
crag: the memory layer for AI agents, checked before every use

USAGE:
    crag init      [--db <path>] [--no-service]
                                            Set crag up on this machine: the
                                            memory, the daemon as a background
                                            service, and every agent found
    crag uninstall                          Detach it; the ledger is untouched
    crag connect   <harness>                Print what init would write for one
                                            harness, to paste by hand; writes
                                            nothing
    crag daemon    [--db <path>] [--roots <file>] [--port N]
                                            The one process that writes the
                                            ledger, on 127.0.0.1
    crag mcp       [--url <daemon-url>]     stdio MCP bridge to the daemon
    crag hook <prompt|post-tool> [--db <path>] [--roots <file>] [--url <daemon-url>]
                                            What a harness runs at each moment
    crag check     [--root <dir>] [--json]  Answer .crag/checks.json against
                                            this checkout, for CI. Exits 1 when
                                            a trusted repo check is stale or
                                            violated
    crag status    [--db <path>]            The ledger, the daemon, how much of
                                            the memory is checked, and how the
                                            hooks are doing. Read-only
    crag pending   [--project <slug>]       Every remembered statement that asks for
                                            action, and whether a session heard it
    crag backfill  <answers.jsonl> [--out]  Submit propose answers written by an agent
                                            without crag's tools, one section per line
    crag replay    --db <ledger> --work <dir> [--transcripts <dir>]
                                            Run the whole model over a COPY of a
                                            ledger and its history, and say how
                                            it does. The ledger is never written
    crag scan      [--root <dir>] [--json]  Check what this repository's instruction
                                            files name (paths, scripts, make targets)
                                            with no agent; report what changed
    crag bench     <repo>... [--rev <rev>] [--json]
                                            Replay each repository's history: how
                                            often its instruction files named a
                                            path that was gone, and whether crag
                                            saw it at the commit it broke
    crag --version                          The version of this binary

Everything else goes through the agent: save, recall, propose, report and
retire are the daemon's five calls, reached through `crag mcp`.
";

/// `crag bench <repo>...`: replay each repository's history
/// ([`crag_core::bench`]). Exits 2 when no repository could be replayed.
fn bench(args: &[String]) -> Result<i32> {
    let rev = flag(args, "--rev").unwrap_or_else(|| "HEAD".to_string());
    let json = args.iter().any(|a| a == "--json");
    let mut repos = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--rev" => {
                it.next();
            }
            "--json" => {}
            _ => repos.push(PathBuf::from(a)),
        }
    }
    if repos.is_empty() {
        bail!("crag bench: name at least one repository");
    }
    let mut replays = Vec::new();
    for repo in &repos {
        match crag_core::bench::replay(repo, &rev) {
            Ok(r) => replays.push(r),
            Err(e) => eprintln!("crag bench: {e:#}"),
        }
    }
    if replays.is_empty() {
        return Ok(2);
    }
    let totals = crag_core::bench::totals(&replays);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "totals": totals,
                "repos": replays,
            }))?
        );
    } else {
        print!("{}", crag_core::bench::render(&replays, &totals));
    }
    Ok(0)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check") => std::process::exit(check::run(&args[1..])?),
        Some("init") => init(&args[1..]),
        Some("uninstall") => uninstall_all(),
        Some("connect") => connect(&args[1..]),
        Some("mcp") => mcp::run(
            &flag(&args[1..], "--url").unwrap_or_else(|| "http://127.0.0.1:8786".to_string()),
        ),
        Some("hook") => {
            let Some(event) = args.get(1).and_then(|e| harness::Event::parse(e)) else {
                // The two moments crag no longer has: a config written before
                // `crag init` removed them still runs them, and they do
                // nothing, silently, until it is run again.
                if !matches!(
                    args.get(1).map(String::as_str),
                    Some("session-start" | "session-end")
                ) {
                    eprintln!("crag hook: expected prompt|post-tool");
                }
                return Ok(());
            };
            let db = flag(&args[2..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            hook::run(
                event,
                flag(&args[2..], "--harness").as_deref(),
                &db,
                flag(&args[2..], "--roots").map(PathBuf::from),
                Some(&captures_dir()),
                &flag(&args[2..], "--url").unwrap_or_else(|| hook::DAEMON_URL.to_string()),
            )
        }
        Some("daemon") => {
            let args = parse_args(&args[1..])?;
            daemon::serve(
                args.db,
                args.roots,
                args.port.unwrap_or(8786),
                Some(models_dir()),
            )
        }
        Some("scan") => {
            let root = match flag(&args[1..], "--root") {
                Some(r) => PathBuf::from(r),
                None => {
                    let cwd = std::env::current_dir()?;
                    crag_core::identity::git_toplevel(&cwd).unwrap_or(cwd)
                }
            };
            let started = std::time::Instant::now();
            let scan = crag_core::onboard::scan(&root);
            if args[1..].iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string_pretty(&scan)?);
            } else {
                print!(
                    "{}",
                    crag_core::onboard::render(&scan, started.elapsed().as_millis())
                );
            }
            Ok(())
        }
        Some("status") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            std::process::exit(status::run(
                &db,
                &flag(&args[1..], "--url").unwrap_or_else(|| hook::DAEMON_URL.to_string()),
            )?)
        }
        Some("backfill") => std::process::exit(backfill::run(&args[1..])?),
        Some("bench") => std::process::exit(bench(&args[1..])?),
        Some("replay") => std::process::exit(replay::run(&args[1..])?),
        Some("pending") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            std::process::exit(status::pending(
                &db,
                flag(&args[1..], "--project").as_deref(),
            )?)
        }
        Some("-V") | Some("--version") | Some("version") => {
            println!("crag {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("-h") | Some("--help") | None => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => {
            eprintln!("crag: unknown command {other:?}\n\n{USAGE}");
            std::process::exit(2);
        }
    }
}

struct Args {
    db: PathBuf,
    roots: Option<PathBuf>,
    port: Option<u16>,
}

fn parse_args(argv: &[String]) -> Result<Args> {
    let mut db = None;
    let mut roots = None;
    let mut port = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = it.next().map(PathBuf::from),
            "--roots" => roots = it.next().map(PathBuf::from),
            "--port" => port = it.next().and_then(|p| p.parse().ok()),
            other => bail!("unknown flag {other:?}"),
        }
    }
    Ok(Args {
        db: db.unwrap_or_else(default_db),
        roots,
        port,
    })
}

// ---------------------------------------------------------------------------
// Attaching to the machine
// ---------------------------------------------------------------------------

pub(crate) fn flag(argv: &[String], name: &str) -> Option<String> {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
    }
    None
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// crag's own directory: the ledger, the installed binary, the one setting.
fn crag_home() -> PathBuf {
    home_dir().join(".crag")
}

/// The file that records which ledger this machine uses.
fn config_file() -> PathBuf {
    crag_home().join("config.toml")
}

/// Where a hook keeps a payload it could not read, so an unknown harness
/// shape is seen whole rather than guessed at. `CRAG_CAPTURES` moves it,
/// which is how a test keeps a hook out of the real home.
fn captures_dir() -> PathBuf {
    std::env::var_os("CRAG_CAPTURES")
        .map(PathBuf::from)
        .unwrap_or_else(|| crag_home().join("captures"))
}

/// Where the embedding model's files are kept once fetched. `CRAG_MODELS`
/// moves it, which is how a test keeps a model out of the real home.
fn models_dir() -> PathBuf {
    std::env::var_os("CRAG_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| crag_home().join("models"))
}

/// Where the ledger lives when nobody says otherwise.
///
/// Three places, in order: the environment, this machine's config file, then
/// the default beside it. The config file matters more than it looks — a hook
/// is spawned by a harness that was started who-knows-when, and an environment
/// variable set after that harness launched is a variable the hook will never
/// see. A machine whose ledger lives somewhere unusual would then have its
/// daemon writing to one file and its hooks to another, both succeeding, for
/// as long as it took someone to notice. A file on disk is read at the moment
/// it is needed and has no such window.
fn default_db() -> PathBuf {
    if let Some(env) = std::env::var_os("CRAG_DB") {
        return PathBuf::from(env);
    }
    if let Some(configured) = configured_db(&config_file()) {
        return configured;
    }
    crag_home().join("engine.db")
}

/// The `db` key of a config file, if it has one. Never an error: an
/// unreadable or malformed config falls through to the default rather than
/// stopping a hook, which must not fail over a setting.
fn configured_db(path: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: toml::Value = raw.parse().ok()?;
    let db = parsed.get("db")?.as_str()?.trim();
    (!db.is_empty()).then(|| PathBuf::from(db))
}

/// Record which ledger this machine uses, so every later process agrees.
///
/// Rewrites only the `db` key and leaves every other line as it was.
fn remember_db(path: &Path, db: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut out: Vec<String> = existing
        .lines()
        .filter(|l| !l.trim_start().starts_with("db "))
        .filter(|l| !l.trim_start().starts_with("db="))
        .map(str::to_string)
        .collect();
    // Forward slashes: TOML reads a backslash as an escape, so a Windows path
    // spelled natively would either fail to parse or come back mangled.
    out.push(format!("db = \"{}\"", crag_core::paths::slash(db)));
    std::fs::write(path, out.join("\n") + "\n")?;
    Ok(())
}

/// This executable's own absolute path.
///
/// What gets written into every harness config. A bare `crag` assumes the
/// binary is on the PATH of whatever process the harness spawns — which is not
/// this shell, and on a checkout that was never installed is nothing at all.
fn own_exe() -> Result<String> {
    let exe = std::env::current_exe()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let s = crag_core::identity::strip_verbatim(&exe.to_string_lossy()).to_string();
    if s.contains('%') {
        // cmd.exe expands %VAR% in a separate pass BEFORE it parses quotes, so
        // there is no quoting that makes such a path safe to embed in a
        // command string. Refusing is the only correct answer.
        bail!("crag's own path contains '%' ({s}): cmd.exe would expand it; move the binary");
    }
    Ok(s)
}

/// Where the bridge looks for the engine. One machine, one daemon, one port.
pub(crate) const DAEMON_URL: &str = "http://127.0.0.1:8786";

/// Whether whatever answers on this URL can be asked crag's five calls.
///
/// A capability handshake, not a version check: `/health` lists the calls the
/// daemon actually put on its router, and this asks whether the five are among
/// them. Something else answering on the port — an older engine, another
/// product — reports as exactly that, and the caller can decline rather than
/// register a bridge that will 404 on every write.
fn daemon_speaks_the_five_calls(url: &str) -> std::result::Result<(), String> {
    let resp = ureq::get(&format!("{url}/health"))
        .timeout(std::time::Duration::from_millis(1500))
        .call()
        .map_err(|_| format!("{url} is not answering: start it with `crag daemon`"))?;
    let body: serde_json::Value = resp
        .into_json()
        .map_err(|_| format!("{url}/health did not return JSON"))?;
    let spoken: Vec<&str> = body["calls"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let missing: Vec<&str> = daemon::CALLS
        .iter()
        .map(|(_, name)| *name)
        .filter(|n| !spoken.contains(n))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let who = body["engine"].as_str().unwrap_or("something else");
    Err(format!(
        "{url} is answering, but as {who}: it does not offer {}. \
         Not registering the MCP bridge against it.",
        missing.join(", ")
    ))
}

/// Attach crag to this machine.
///
/// Machine-level and idempotent: hooks install once into each harness's USER
/// config and serve every repository, because every payload carries a working
/// directory and crag resolves the project from it.
fn init(argv: &[String]) -> Result<()> {
    let db = flag(argv, "--db")
        .map(PathBuf::from)
        .unwrap_or_else(default_db);
    let home = home_dir();
    let exe = own_exe()?;

    // Setting up is per machine, not per repository: a project is identified
    // when a session stands in it. Run inside a repository, init also takes a
    // first look at its instruction files.
    let cwd = std::env::current_dir()?;

    if let Some(dir) = db.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A ledger is created here or adopted here, and the difference is worth
    // saying out loud: adopting means an existing corpus just gained a second
    // reader, and starting means the first thing this machine remembers has
    // not happened yet.
    let conn = rusqlite::Connection::open(&db)?;
    let adopted = crag_core::store::schema::is_established(&conn);
    crag_core::store::schema::ensure(&conn)?;
    let notes: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM insights WHERE status = 'active'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    drop(conn);
    println!(
        "ledger      {} ({})",
        db.display(),
        if adopted {
            format!("adopted, {notes} notes")
        } else {
            "created".into()
        }
    );
    // The hooks written below carry no ledger path — they resolve it at run
    // time — so a `--db` has to be RECORDED or it applies to this one command
    // and nothing else. Writing it down is what makes the choice stick across
    // every hook, on every later session, without an environment variable that
    // a long-running harness would never see.
    if let Err(e) = remember_db(&config_file(), &db) {
        println!(
            "            could not record it in {}: {e}",
            config_file().display()
        );
    } else {
        println!("            recorded in {}", config_file().display());
    }
    if let Some(env) = std::env::var_os("CRAG_DB") {
        let env = PathBuf::from(env);
        if env != db {
            println!(
                "            NOTE: CRAG_DB is set to {} and overrides the file",
                env.display()
            );
        }
    }
    println!("binary      {exe}");

    // An MCP registration points a harness at a bridge that will only ever
    // reach ONE daemon. Registering without asking whether that daemon can
    // answer the five calls is how a session ends up with working reads and
    // silently dead writes — the registration looks attached, the bridge
    // starts, and every save 404s. So ask first, and say so when the answer
    // is no. Reads capability, never a version or an engine name: a future
    // engine that answers the five calls is a fine thing to register against.
    let mut speaks = daemon_speaks_the_five_calls(DAEMON_URL);
    // Nothing answers: register the daemon to start at every login and start
    // it now, then wait for it to answer before anything is registered
    // against it. A daemon already answering is left as it is.
    if speaks.is_err() && !argv.iter().any(|a| a == "--no-service") {
        match service::install(&home, &crag_home(), &exe, &db) {
            Ok(service::Started::Service(how) | service::Started::Detached(how)) => {
                println!("service     {how}");
                let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                while std::time::Instant::now() < until {
                    speaks = daemon_speaks_the_five_calls(DAEMON_URL);
                    if speaks.is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
            Err(e) => println!("service     could not start the daemon: {e}"),
        }
    }
    match &speaks {
        Ok(()) => println!("daemon      {DAEMON_URL} answers the five calls"),
        Err(why) => println!("daemon      {why}"),
    }

    let mut attached = 0usize;
    for h in harness::Harness::ALL {
        if !h.is_present(&home) {
            println!("  {:<12} not present", h.name());
            continue;
        }
        match harness::install(h, &home, &exe) {
            Ok(i) => {
                attached += 1;
                let events: Vec<&str> = i.events.iter().map(|e| e.as_str()).collect();
                let replaced = if i.replaced > 0 {
                    format!(" (replaced {} stale)", i.replaced)
                } else {
                    String::new()
                };
                println!(
                    "  {:<12} {} [{}]{replaced}",
                    h.name(),
                    i.path.display(),
                    events.join(" ")
                );
            }
            Err(e) => println!("  {:<12} SKIPPED: {e}", h.name()),
        }
        // A harness with no established registration shape has nothing to
        // skip, so an unreachable daemon is not news about IT. Reporting one
        // problem three times, twice against products it does not concern,
        // is how a useful line becomes noise.
        if h.mcp_config_path(&home).is_some() {
            match &speaks {
                Err(why) => println!("  {:<12} mcp not touched: {why}", h.name()),
                Ok(()) => match harness::register_mcp(h, &home, &exe, DAEMON_URL) {
                    Ok(Some(path)) => {
                        println!("  {:<12} mcp registered in {}", h.name(), path.display())
                    }
                    Ok(None) => {}
                    Err(e) => println!("  {:<12} mcp SKIPPED: {e}", h.name()),
                },
            }
        }
    }

    if let Some(root) = crag_core::identity::git_toplevel(&cwd) {
        let started = std::time::Instant::now();
        let scan = crag_core::onboard::scan(&root);
        println!();
        print!(
            "{}",
            crag_core::onboard::render(&scan, started.elapsed().as_millis())
        );
    }

    if attached == 0 {
        println!(
            "\nNo harness found under {}. crag is installed but nothing calls it yet.",
            home.display()
        );
    } else {
        println!(
            "\nReady. crag is connected to {attached} agent(s): start a new session in any of them."
        );
    }
    Ok(())
}

/// Print what `crag init` would write for one harness, and write nothing: for
/// a config crag may not touch, or a product installed somewhere it does not
/// look.
fn connect(argv: &[String]) -> Result<()> {
    let names: Vec<&str> = harness::Harness::ALL.iter().map(|h| h.name()).collect();
    let Some(h) = argv.first().and_then(|n| harness::Harness::parse(n)) else {
        bail!("crag connect <harness>: one of {}", names.join(", "));
    };
    print!(
        "{}",
        harness::snippet(h, &home_dir(), &own_exe()?, DAEMON_URL)
    );
    Ok(())
}

/// Detach crag from every harness on this machine. Leaves the ledger alone —
/// the memory is the asset, and uninstalling the hooks is not forgetting.
fn uninstall_all() -> Result<()> {
    let home = home_dir();
    let mut removed = 0usize;
    for h in harness::Harness::ALL {
        match harness::uninstall(h, &home) {
            Ok(0) => {}
            Ok(n) => {
                removed += n;
                println!(
                    "  {:<12} removed {}",
                    h.name(),
                    crag_core::verdict::plural(n, "hook")
                );
            }
            Err(e) => println!("  {:<12} SKIPPED: {e}", h.name()),
        }
        match harness::unregister_mcp(h, &home) {
            Ok(true) => {
                removed += 1;
                println!("  {:<12} mcp unregistered", h.name());
            }
            Ok(false) => {}
            Err(e) => println!("  {:<12} mcp SKIPPED: {e}", h.name()),
        }
    }
    if service::uninstall(&home) {
        removed += 1;
        println!("  {:<12} background service removed", "daemon");
    }
    if removed == 0 {
        println!("nothing to remove");
    } else {
        println!("\nThe ledger is untouched.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-cfg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_recorded_ledger_is_read_back() {
        let cfg = scratch("roundtrip").join("config.toml");
        assert_eq!(configured_db(&cfg), None, "nothing recorded yet");
        remember_db(&cfg, Path::new(r"D:\playground\crag\anchor\db\engine.db")).unwrap();
        assert_eq!(
            configured_db(&cfg),
            Some(PathBuf::from("D:/playground/crag/anchor/db/engine.db")),
            "a Windows path survives TOML, which reads a backslash as an escape"
        );
    }

    #[test]
    fn recording_twice_leaves_one_setting() {
        let cfg = scratch("twice").join("config.toml");
        remember_db(&cfg, Path::new("/one/engine.db")).unwrap();
        remember_db(&cfg, Path::new("/two/engine.db")).unwrap();
        assert_eq!(configured_db(&cfg), Some(PathBuf::from("/two/engine.db")));
        let raw = std::fs::read_to_string(&cfg).unwrap();
        assert_eq!(
            raw.matches("db =").count(),
            1,
            "the old setting was replaced, not appended"
        );
    }

    #[test]
    fn recording_leaves_every_other_line_alone() {
        let cfg = scratch("preserve").join("config.toml");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(&cfg, "# this machine\nport = 8786\ndb = \"/old.db\"\n").unwrap();
        remember_db(&cfg, Path::new("/new.db")).unwrap();
        let raw = std::fs::read_to_string(&cfg).unwrap();
        assert!(raw.contains("# this machine"));
        assert!(raw.contains("port = 8786"));
        assert!(!raw.contains("/old.db"));
        assert_eq!(configured_db(&cfg), Some(PathBuf::from("/new.db")));
    }

    #[test]
    fn a_config_that_does_not_parse_is_ignored_never_fatal() {
        // A hook must not fail over a setting. Falling through to the default
        // keeps the session working; refusing to start would not.
        let dir = scratch("broken");
        let cfg = dir.join("config.toml");
        std::fs::write(&cfg, "db = [this is not toml").unwrap();
        assert_eq!(configured_db(&cfg), None);
        std::fs::write(&cfg, "db = \"\"\n").unwrap();
        assert_eq!(
            configured_db(&cfg),
            None,
            "an empty setting is not a setting"
        );
        assert_eq!(configured_db(&dir.join("absent.toml")), None);
    }

    /// Every `.rs` file under `dir`, recursively.
    fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn the_hook_and_the_mcp_bridge_never_write_the_ledger() {
        // The daemon is the only writer. The hook and the MCP bridge are
        // relays: outside their tests they open the ledger read-only, if at
        // all, and every write goes to the daemon.
        for (name, src) in [
            ("hook.rs", include_str!("hook.rs")),
            ("mcp.rs", include_str!("mcp.rs")),
        ] {
            let code = src.split("#[cfg(test)]").next().unwrap();
            for forbidden in [
                "Connection::open(",
                "schema::ensure(",
                ".execute(",
                "execute_batch(",
                "record_touch(",
                "harness::record",
            ] {
                assert!(
                    !code.contains(forbidden),
                    "{name} writes the ledger: it contains `{forbidden}`"
                );
            }
        }
    }

    #[test]
    fn no_em_dash_reaches_anything_crag_prints() {
        // What crag prints is built from the string literals in these two
        // crates; a comment line is the only place one may sit. A note an
        // agent wrote can still hold one: code that reads it spells it as
        // an escape.
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut files = Vec::new();
        for krate in ["crag", "crag-core"] {
            sources(&crates.join(krate).join("src"), &mut files);
        }
        assert!(files.len() > 20, "found {} files", files.len());
        let dash = char::from_u32(0x2014).unwrap();
        let mut found = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for (i, line) in text.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                if line.contains(dash) {
                    found.push(format!("{}:{}", file.display(), i + 1));
                }
            }
        }
        assert!(found.is_empty(), "an em dash in code: {found:#?}");
    }
}
