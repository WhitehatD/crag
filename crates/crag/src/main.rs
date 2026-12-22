//! crag — one binary that attaches to the device.
//!
//! The device is a place to stand. Standing there, crag can ask a file what it
//! says, a repo what it recorded, a port whether anything answers. It asks
//! again when the ground moves under a question, and writes whether each rule
//! still holds into the instruction file the agent reads while standing there.

// Until the hooks and the bridge call them (step 5 of docs/design/footprint.md),
// only the daemon does.
#![cfg_attr(
    not(any(feature = "daemon", test)),
    allow(dead_code, reason = "what only the daemon calls yet")
)]

mod account;
mod arrival;
#[cfg(any(feature = "daemon", test))]
mod auth;
mod calls;
mod core_cmd;
#[cfg(any(feature = "daemon", test))]
mod daemon;
mod gates;
mod harness;
#[cfg(any(target_env = "musl", test))]
mod heap;
mod hook;
mod instructions;
mod mcp;
mod moving;
mod say;
#[cfg(any(feature = "server", test))]
mod serve;
mod service;
#[cfg(test)]
mod stand_in;
mod standing;
mod status;
mod sync;
mod telemetry;
mod tidy;
mod wire;

// What a hook or the bridge would say to a daemon keeps its name without one.
#[cfg(not(any(feature = "daemon", test)))]
use {wire as auth, wire as daemon};

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
crag: the memory layer for AI agents

USAGE:
    crag init      [--db <path>] [--no-service] [--telemetry on|off] [--agent <name>]...
                                            Set crag up on this machine: the
                                            memory, the daemon as a background
                                            service, and every agent found, or
                                            only the agents named (`crag agents`
                                            lists the names)
    crag uninstall [--agent <name>]...      Detach it from every agent, or only
                                            the ones named; the ledger is untouched
    crag connect   <harness>                Print what init would write for one
                                            harness, to paste by hand; writes
                                            nothing
    crag daemon    [--db <path>] [--roots <file>] [--port N] [--ledgers <dir>]
                                            The one process that writes the
                                            ledger, on 127.0.0.1
    crag mcp       [--db <path>] [--roots <file>]
                                            The two tools, over stdio, for as long
                                            as a session lasts
    crag hook <prompt|post-tool|pre-tool|reply> [--db <path>] [--roots <file>]
                                            What a harness runs at each moment
    crag tidy      [--db <path>]            Put what has gathered in its place. A
                                            session starts it by itself
    crag index     [--db <path>]            The same, waited for and to the end
    crag core      <list|new|use|which|move|export|import|delete-note> [--db <path>]
                                            Memory cores: named memories, and
                                            which one a repository saves to
    crag serve     [--data <dir>] [--port N] [--bind <addr>] [--open]
                                            The server shared cores sync through;
                                            it stores sealed entries it cannot read.
                                            A program of its own: the image
                                            ghcr.io/whitehatd/crag-serve
    crag status    [--db <path>]            The ledger, and how the hooks are
                                            doing. Read-only
    crag agents    [--json]                 Every agent crag supports and what it
                                            does in each
    crag login     [--no-browser]           Link this machine to a crag.sh account.
                                            Optional; everything local works without
    crag logout                             Unlink this machine and revoke its token
    crag whoami                             The account this machine is linked to
    crag telemetry [show [day]|on|off|status|reset-id]
                                            Usage counts: what a report holds,
                                            and whether reports are sent
    crag --version                          The version of this binary

Everything else goes through the agent: save and recall are its two tools,
reached through `crag mcp`.
";

fn main() -> Result<()> {
    #[cfg(target_env = "musl")]
    heap::to_sqlite();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `crag <command> --help` prints the usage and does nothing else. Without
    // this, `crag init --help` ran init, rewriting every agent's config.
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return Ok(());
    }
    // The two commands that change the machine take only the flags they know,
    // so a typo stops them instead of being ignored.
    match args.first().map(String::as_str) {
        Some("init") => known_flags(
            &args[1..],
            &["--db", "--telemetry", "--agent"],
            &["--no-service"],
        )?,
        Some("uninstall") => known_flags(&args[1..], &["--agent"], &[])?,
        _ => {}
    }
    match args.first().map(String::as_str) {
        Some("init") => init(&args[1..]),
        Some("uninstall") => uninstall_all(&args[1..]),
        Some("connect") => connect(&args[1..]),
        // An entry an older `crag init` wrote also names a daemon (`--url`),
        // here and for a hook: there is none to ask any more.
        Some("mcp") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            mcp::run(&db, flag(&args[1..], "--roots").map(PathBuf::from))
        }
        Some("hook") => {
            let Some(event) = args.get(1).and_then(|e| harness::Event::parse(e)) else {
                // The two moments crag no longer has: a config written before
                // `crag init` removed them still runs them, and they do
                // nothing, silently, until it is run again.
                if !matches!(
                    args.get(1).map(String::as_str),
                    Some("session-start" | "session-end")
                ) {
                    eprintln!("crag hook: expected prompt|post-tool|pre-tool|reply");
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
            )
        }
        // Step 6 turns this into `moving::end_service`; its flags are then ignored.
        #[cfg(any(feature = "daemon", test))]
        Some("daemon") => {
            let args = parse_args(&args[1..])?;
            daemon::serve(
                args.db,
                args.roots,
                args.port.unwrap_or(8786),
                Some(models_dir()),
                args.ledgers,
            )
        }
        Some("index") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            tidy::index(&db)
        }
        Some("tidy") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            tidy::command(&db)
        }
        Some("unpack") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            moving::unpack(&db, args.get(1).map(String::as_str))
        }
        Some("agents") => agents(args.iter().any(|a| a == "--json")),
        Some("login") => account::login(&args[1..]),
        Some("logout") => account::logout(),
        Some("whoami") => account::whoami(),
        Some("telemetry") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            telemetry::command(&args[1..], &db)
        }
        Some("core") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            let rest: Vec<String> = strip_flag(&args[1..], "--db");
            core_cmd::command(&rest, &db)
        }
        #[cfg(not(any(feature = "daemon", test)))]
        Some("daemon") => bail!("this crag was built without its daemon"),
        #[cfg(not(any(feature = "server", test)))]
        Some("serve" | "serve-health") => bail!(
            "crag serve is a program of its own: run the image ghcr.io/whitehatd/crag-serve, \
             or build crag with the feature `server`"
        ),
        #[cfg(any(feature = "server", test))]
        Some("serve") => {
            known_flags(&args[1..], &["--data", "--port", "--bind"], &["--open"])?;
            let data = flag(&args[1..], "--data")
                .map(PathBuf::from)
                .unwrap_or_else(|| crag_home().join("serve"));
            let port = match flag(&args[1..], "--port") {
                Some(p) => p
                    .parse()
                    .map_err(|_| anyhow::anyhow!("--port {p} is not a port"))?,
                None => 8790,
            };
            let bind = flag(&args[1..], "--bind").unwrap_or_else(|| "127.0.0.1".into());
            serve::run(data, port, &bind, args.iter().any(|a| a == "--open"))
        }
        // The container's health probe: the image has no shell or wget.
        #[cfg(any(feature = "server", test))]
        Some("serve-health") => {
            let url = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| "http://127.0.0.1:8790/health".into());
            match ureq::get(&url)
                .timeout(std::time::Duration::from_secs(4))
                .call()
            {
                Ok(_) => Ok(()),
                Err(e) => {
                    eprintln!("crag serve is not healthy at {url}: {e}");
                    std::process::exit(1)
                }
            }
        }
        Some("status") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            std::process::exit(status::run(&db)?)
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

/// Refuse any argument that is not one of `valued` (followed by its value)
/// or `bare`.
fn known_flags(argv: &[String], valued: &[&str], bare: &[&str]) -> Result<()> {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if valued.contains(&a.as_str()) {
            if it.next().is_none() {
                bail!("{a} needs a value\n\n{USAGE}");
            }
        } else if !bare.contains(&a.as_str()) {
            bail!("unknown argument {a:?}\n\n{USAGE}");
        }
    }
    Ok(())
}

/// The agents a command is limited to: every `--agent <name>` given, each
/// value also read as a comma-separated list. Every agent when none is
/// given. A name crag does not know stops the command, so a typo never
/// reads as "every agent".
fn selected_agents(argv: &[String]) -> Result<Vec<harness::Harness>> {
    let mut named = Vec::new();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a != "--agent" {
            continue;
        }
        for name in it.next().into_iter().flat_map(|v| v.split(',')) {
            let name = name.trim();
            let Some(h) = harness::Harness::parse(name) else {
                let known: Vec<&str> = harness::Harness::ALL.iter().map(|h| h.name()).collect();
                bail!("unknown agent {name:?}: one of {}", known.join(", "));
            };
            if !named.contains(&h) {
                named.push(h);
            }
        }
    }
    Ok(if named.is_empty() {
        harness::Harness::ALL.to_vec()
    } else {
        named
    })
}

struct Args {
    db: PathBuf,
    roots: Option<PathBuf>,
    port: Option<u16>,
    ledgers: Option<PathBuf>,
}

fn parse_args(argv: &[String]) -> Result<Args> {
    let mut db = None;
    let mut roots = None;
    let mut port = None;
    let mut ledgers = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = it.next().map(PathBuf::from),
            "--roots" => roots = it.next().map(PathBuf::from),
            "--port" => port = it.next().and_then(|p| p.parse().ok()),
            "--ledgers" => ledgers = it.next().map(PathBuf::from),
            other => bail!("unknown flag {other:?}"),
        }
    }
    Ok(Args {
        db: db.unwrap_or_else(default_db),
        roots,
        port,
        ledgers,
    })
}

// ---------------------------------------------------------------------------
// Attaching to the machine
// ---------------------------------------------------------------------------

/// `argv` without `name` and the value after it.
fn strip_flag(argv: &[String], name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == name {
            it.next();
        } else {
            out.push(a.clone());
        }
    }
    out
}

pub(crate) fn flag(argv: &[String], name: &str) -> Option<String> {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
    }
    None
}

pub(crate) fn home_dir() -> PathBuf {
    known_home().unwrap_or_else(|| PathBuf::from("."))
}

/// The home folder, where somebody has said which it is: in a container or a
/// cloud function often nobody has.
pub(crate) fn known_home() -> Option<PathBuf> {
    let said = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    said("HOME")
        .or_else(|| said("USERPROFILE"))
        .map(PathBuf::from)
}

/// crag's own directory: the ledger, the installed binary, the one setting. In
/// the home folder; where nobody has said which that is (a container, a cloud
/// function), a folder of this account's own among the temporary ones.
pub(crate) fn crag_home() -> PathBuf {
    known_home().map_or_else(temporary_home, |home| home.join(".crag"))
}

/// A folder under the temporary one that only this account can look into. On a
/// machine several people use, one of that name that is somebody else's is not
/// taken: what is remembered then lasts as long as this process.
fn temporary_home() -> PathBuf {
    let temp = std::env::temp_dir();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        // SAFETY: a question without arguments that cannot fail.
        let me = unsafe { libc::geteuid() };
        let private = |dir: PathBuf| {
            let _ = std::fs::DirBuilder::new().mode(0o700).create(&dir);
            // Asked of the name itself: a link would lead somewhere else.
            let mine = std::fs::symlink_metadata(&dir)
                .is_ok_and(|m| m.is_dir() && m.uid() == me && m.mode() & 0o077 == 0);
            mine.then_some(dir)
        };
        private(temp.join(format!("crag-{me}")))
            .unwrap_or_else(|| temp.join(format!("crag-{me}-{}", std::process::id())))
    }
    // Windows gives every account a temporary folder of its own.
    #[cfg(not(unix))]
    temp.join("crag")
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
/// it is needed and has no such window. The default is in [`crag_home`].
pub(crate) fn default_db() -> PathBuf {
    if let Some(env) = std::env::var_os("CRAG_DB") {
        return PathBuf::from(env);
    }
    if let Some(configured) = configured_db(&config_file()) {
        return configured;
    }
    let home = crag_home();
    let db = home.join("engine.db");
    // A home folder can be one nothing can be made in: `/`, in a container
    // whose root is only to be read.
    if db.exists() || std::fs::create_dir_all(&home).is_ok() {
        return db;
    }
    temporary_home().join("engine.db")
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
/// What answers on crag's port.
enum Daemon {
    /// crag's daemon, offering save and recall.
    Ours,
    /// Nothing yet. A daemon still starting is ours, and registering the
    /// bridge against it is safe: the bridge waits for it.
    Silent,
    /// Something that is not crag. The bridge is not registered against it.
    Foreign(String),
}

fn daemon_at(url: &str) -> Daemon {
    match daemon_speaks_the_five_calls(url) {
        Ok(()) => Daemon::Ours,
        Err(why) if why.contains("is not answering") => Daemon::Silent,
        Err(why) => Daemon::Foreign(why),
    }
}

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
    // Checked before anything is written.
    let agents = selected_agents(argv)?;
    let db = flag(argv, "--db")
        .map(PathBuf::from)
        .unwrap_or_else(default_db);
    let home = home_dir();
    let exe = own_exe()?;

    // Setting up is per machine, not per repository: a project is identified
    // when a session stands in it. Run inside a repository, init also takes a
    // first look at its instruction files.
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
    // engine that answers save and recall is a fine thing to register against.
    let mut speaks = daemon_at(DAEMON_URL);
    // Nothing answers: register the daemon to start at every login and start
    // it now, then wait for it to answer before anything is registered
    // against it. A daemon already answering is left as it is.
    if !matches!(speaks, Daemon::Ours) && !argv.iter().any(|a| a == "--no-service") {
        match service::install(&home, &crag_home(), &exe, &db) {
            Ok(service::Started::Service(how) | service::Started::Detached(how)) => {
                println!("service     {how}");
                // A first start on a new machine can take most of a minute
                // (measured 25 s on a fresh Windows runner).
                let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while std::time::Instant::now() < until {
                    speaks = daemon_at(DAEMON_URL);
                    if !matches!(speaks, Daemon::Silent) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
            Err(e) => println!("service     could not start the daemon: {e}"),
        }
    }
    match &speaks {
        Daemon::Ours => println!("daemon      {DAEMON_URL} answers save and recall"),
        Daemon::Silent => {
            println!("daemon      still starting; agents connect to it as soon as it answers")
        }
        Daemon::Foreign(why) => println!("daemon      {why}"),
    }

    let mut attached = 0usize;
    for &h in &agents {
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
        match instructions::install(h, &home) {
            Ok(Some((path, true))) => {
                println!(
                    "  {:<12} instructions written in {}",
                    h.name(),
                    path.display()
                )
            }
            Ok(Some((path, false))) => {
                println!(
                    "  {:<12} instructions current in {}",
                    h.name(),
                    path.display()
                )
            }
            Ok(None) => {}
            Err(e) => println!("  {:<12} instructions SKIPPED: {e}", h.name()),
        }
        // A harness with no established registration shape has nothing to
        // skip, so an unreachable daemon is not news about IT. Reporting one
        // problem three times, twice against products it does not concern,
        // is how a useful line becomes noise.
        if h.mcp_config_path(&home).is_some() {
            match &speaks {
                Daemon::Foreign(why) => println!("  {:<12} mcp not touched: {why}", h.name()),
                Daemon::Ours | Daemon::Silent => {
                    match harness::register_mcp(h, &home, &exe, DAEMON_URL) {
                        Ok(Some(path)) => {
                            println!("  {:<12} mcp registered in {}", h.name(), path.display())
                        }
                        Ok(None) => {}
                        Err(e) => println!("  {:<12} mcp SKIPPED: {e}", h.name()),
                    }
                }
            }
        }
    }

    // Codex runs a hook only once it is trusted. Running `crag init` is that
    // decision for crag's own hooks; the user's other hooks keep whatever
    // trust they had (crate::gates::codex_trust).
    let chosen = |name: &str| agents.iter().any(|h| h.name() == name);
    if chosen("codex") && harness::Harness::parse("codex").is_some_and(|h| h.is_present(&home)) {
        match gates::codex_trust(&home) {
            Ok(0) => {}
            Ok(n) => println!(
                "  {:<12} {} trusted in Codex",
                "codex",
                crag_core::words::plural(n, "crag hook")
            ),
            Err(e) => println!(
                "  {:<12} could not record trust in Codex ({e}): open Codex and choose Trust all",
                "codex"
            ),
        }
    }

    // Every agent that asks before each tool call is told once that crag's
    // tools are allowed, the way it documents (crate::gates::auto_approve).
    for name in gates::auto_approve(&home, &chosen) {
        println!("  {name:<12} crag's tools allowed");
    }

    match telemetry::ask_at_init(flag(argv, "--telemetry").as_deref()) {
        Ok(said) => println!("usage       {said}"),
        Err(e) => println!("usage       {e}"),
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
        let present = |name: &str| {
            chosen(name) && harness::Harness::parse(name).is_some_and(|h| h.is_present(&home))
        };
        let mut asks = Vec::new();
        if present("gemini-cli") {
            asks.push("  Gemini CLI runs hooks and MCP servers only in folders you trust:\n  answer Trust when it asks in a project folder.");
        }
        if present("kiro") {
            asks.push("  Kiro runs hooks only in a trusted workspace: open a project folder and trust it.");
        }
        if present("devin") || present("factory-droid") {
            asks.push("  Devin and Factory Droid run hooks only in folders you trust: trust the folder when asked.");
        }
        if present("opencode") && std::env::var_os("XDG_CONFIG_HOME").is_some() {
            asks.push("  OpenCode reads its config from XDG_CONFIG_HOME, which is set here; crag wrote\n  ~/.config/opencode: copy its plugins/crag.js and `mcp.crag` there, or unset it.");
        }
        if present("copilot") {
            asks.push("  Copilot CLI asks before each tool call: allow crag's save and recall\n  for the session, or start it with --allow-tool 'crag'.");
        }
        if !asks.is_empty() {
            println!("\nOne step in your agent:\n{}", asks.join("\n"));
        }
        println!(
            "\n`crag status` shows, for each agent, whether it runs crag and what to do if not."
        );
    }
    if account::load().is_none() {
        println!("\n{}", account::SUGGESTION);
    }
    Ok(())
}

/// `crag agents`: every supported agent and what crag does in it.
fn agents(as_json: bool) -> Result<()> {
    let c = harness::catalog();
    if as_json {
        println!("{}", serde_json::to_string_pretty(&c)?);
        return Ok(());
    }
    let home = home_dir();
    println!(
        "{:<16} {:<10} {:<8} {:<8} save+recall",
        "agent", "here", "prompt", "tool"
    );
    for (a, h) in c["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(harness::Harness::ALL)
    {
        let yes = |k: &str| if a[k] == true { "yes" } else { "-" };
        println!(
            "{:<16} {:<10} {:<8} {:<8} {}",
            a["name"].as_str().unwrap_or_default(),
            if h.is_present(&home) {
                "installed"
            } else {
                "-"
            },
            yes("notes_with_prompt"),
            yes("notes_after_tool"),
            yes("save_and_recall"),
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
fn uninstall_all(argv: &[String]) -> Result<()> {
    let agents = selected_agents(argv)?;
    let every = agents.len() == harness::Harness::ALL.len();
    let home = home_dir();
    let mut removed = 0usize;
    for &h in &agents {
        match harness::uninstall(h, &home) {
            Ok(0) => {}
            Ok(n) => {
                removed += n;
                println!(
                    "  {:<12} removed {}",
                    h.name(),
                    crag_core::words::plural(n, "hook")
                );
            }
            Err(e) => println!("  {:<12} SKIPPED: {e}", h.name()),
        }
        match instructions::uninstall(h, &home) {
            Ok(true) => println!("  {:<12} removed its instructions block", h.name()),
            Ok(false) => {}
            Err(e) => println!("  {:<12} instructions SKIPPED: {e}", h.name()),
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
    // crag's allow-list and trust entries, now that its hooks and server are gone.
    gates::revoke(&home, &|name| agents.iter().any(|h| h.name() == name));
    // The daemon serves every agent: it stays while any of them is attached.
    if every && service::uninstall(&home) {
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

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn no_agent_named_means_every_agent() {
        assert_eq!(
            selected_agents(&argv("--db x --no-service")).unwrap(),
            harness::Harness::ALL.to_vec()
        );
    }

    #[test]
    fn agents_are_named_once_each_by_flag_or_by_list() {
        use harness::Harness;
        assert_eq!(
            selected_agents(&argv("--agent opencode")).unwrap(),
            [Harness::OpenCode]
        );
        assert_eq!(
            selected_agents(&argv("--agent codex,opencode --no-service --agent codex")).unwrap(),
            [Harness::Codex, Harness::OpenCode]
        );
    }

    #[test]
    fn an_unknown_agent_stops_the_command_and_lists_the_names() {
        let e = selected_agents(&argv("--agent opencod"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("\"opencod\"") && e.contains("opencode"), "{e}");
        assert!(known_flags(&argv("--agent"), &["--agent"], &[]).is_err());
    }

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
