//! crag — one binary that attaches to the device.
//!
//! The device is a place to stand. Standing there, crag can ask a file what it
//! says, a repo what it recorded, a port whether anything answers. It asks
//! again when the ground moves under a question, and writes whether each rule
//! still holds into the instruction file the agent reads while standing there.

mod account;
mod arrival;
mod auth;
mod core_cmd;
mod daemon;
mod edit;
mod gates;
mod harness;
mod hook;
mod instructions;
mod mcp;
mod serve;
mod service;
mod status;
mod sync;
mod telemetry;
mod wire;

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
    crag mcp       [--url <daemon-url>]     stdio MCP bridge to the daemon
    crag hook <prompt|post-tool> [--db <path>] [--roots <file>] [--url <daemon-url>]
                                            What a harness runs at each moment
    crag index     [--db <path>]            Index the sentences of every note that
                                            has none, at idle priority
    crag core      <command> [--db <path>]
                                            Memory cores: named memories, which one
                                            a repository saves to, who wrote what,
                                            and checking all of it. `crag core -h`
                                            lists the commands
    crag serve     [--data <dir>] [--port N] [--bind <addr>] [--open]
                                            The server shared cores sync through;
                                            it stores sealed entries it cannot read
    crag status    [--db <path>]            The ledger, the daemon, and how the
                                            hooks are doing. Read-only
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

Everything else goes through the agent: save and recall are the daemon's two
calls, reached through `crag mcp`.
";

/// A reader that has seen enough (`crag agents | head -3`) is no failure:
/// Rust's `println!` panics on it, and this ends the command quietly instead.
/// The hook and the MCP bridge write their own output and never come here.
fn end_quietly_when_nobody_reads() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let said = info.payload().downcast_ref::<String>();
        if said.is_some_and(|s| s.starts_with("failed printing to stdout")) {
            std::process::exit(0);
        }
        usual(info);
    }));
}

fn main() -> Result<()> {
    end_quietly_when_nobody_reads();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `crag <command> --help` prints the usage and does nothing else. Without
    // this, `crag init --help` ran init, rewriting every agent's config.
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        let core = args[0] == "core";
        print!("{}", if core { core_cmd::USAGE } else { USAGE });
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
    if matches!(
        args.first().map(String::as_str),
        Some("init" | "uninstall" | "connect" | "status" | "agents")
    ) {
        harness::look_around(&home_dir());
    }
    match args.first().map(String::as_str) {
        Some("init") => init(&args[1..]),
        Some("uninstall") => uninstall_all(&args[1..]),
        Some("connect") => connect(&args[1..]),
        Some("mcp") => mcp::run(
            &flag(&args[1..], "--url").unwrap_or_else(|| "http://127.0.0.1:8786".to_string()),
            flag(&args[1..], "--harness").as_deref(),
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
            let install = install(&args.db);
            daemon::serve(
                args.db,
                install,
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
            index(&db)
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
            std::process::exit(core_cmd::command(&rest, &db, &install(&db))?)
        }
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
            std::process::exit(status::run(
                &db,
                &install(&db),
                &flag(&args[1..], "--url").unwrap_or_else(|| hook::DAEMON_URL.to_string()),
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
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// crag's own directory: the ledger, the installed binary, the one setting.
pub(crate) fn crag_home() -> PathBuf {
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

/// `crag index`: record the sentences of every note that has none yet, at
/// idle priority, so it takes only what no other program on the machine
/// wants. Writes only `note_sentences`, rows derived from each note's own
/// words; the daemon backfills the same rows slowly, and either may run.
fn index(db: &std::path::Path) -> Result<()> {
    idle_priority();
    let sem = crag_core::recall::embed::Semantic::open(&models_dir())?;
    crag_core::private_file::new_database(db)?;
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM insights i
          WHERE i.origin = 'ledger' AND i.status = 'active' AND i.superseded_by IS NULL
            AND NOT EXISTS (SELECT 1 FROM note_sentences s WHERE s.note_id = i.id)",
        [],
        |r| r.get(0),
    )?;
    println!("{total} notes to index at idle priority");
    let started = std::time::Instant::now();
    let mut done = 0usize;
    loop {
        let batch = crag_core::recall::sentences::pending(&conn, 32)?;
        if batch.is_empty() {
            break;
        }
        // One model call for the whole batch: per note, the model ran a few
        // sentences at a time and sat mostly idle.
        let mut spans = Vec::with_capacity(batch.len());
        let mut texts: Vec<String> = Vec::new();
        for (_, content, headline) in &batch {
            let flat = crag_core::recall::sentences::flat_body(content);
            let s = crag_core::recall::sentences::split(&flat);
            texts.extend(crag_core::recall::sentences::texts(
                &flat,
                headline.as_deref(),
                &s,
            ));
            spans.push(s);
        }
        let vectors = sem.embed(&texts)?;
        let mut at = 0;
        let tx = conn.unchecked_transaction()?;
        for ((id, _, _), s) in batch.iter().zip(&spans) {
            crag_core::recall::sentences::store(&tx, *id, s, &vectors[at..at + s.len()])?;
            at += s.len();
        }
        tx.commit()?;
        done += batch.len();
        println!("  {done} indexed, {} s", started.elapsed().as_secs());
    }
    println!("done: {done} notes in {} s", started.elapsed().as_secs());
    Ok(())
}

/// Run this process at the lowest priority Windows schedules.
#[cfg(windows)]
fn idle_priority() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetPriorityClass(process: *mut std::ffi::c_void, class: u32) -> i32;
    }
    const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
    // SAFETY: the pseudo-handle of this process, which is always valid.
    unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) };
}

#[cfg(not(windows))]
fn idle_priority() {}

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
pub(crate) fn default_db() -> PathBuf {
    if let Some(env) = std::env::var_os("CRAG_DB") {
        return PathBuf::from(env);
    }
    if let Some(configured) = configured_db(&config_file()) {
        return configured;
    }
    crag_home().join("engine.db")
}

/// Who writes in the ledger at `db`: the keys it signs with, the linked account
/// and this machine. Only `main` asks for one, and passes it on: whatever runs
/// in a test gets one made for the test, and never the keys of a real ledger.
fn install(db: &Path) -> crag_core::record::Install {
    let given = std::env::var_os("CRAG_WRITER_KEY");
    let login = account::load().map(|linked| linked.login);
    crag_core::record::Install {
        key_file: key_file(db, &home_dir()),
        given: given
            .map(|seeds| seeds.to_string_lossy().into_owned())
            .filter(|seeds| !seeds.trim().is_empty()),
        person: login.filter(|login| !login.is_empty()),
        machine: crag_core::origin::this_machine(),
    }
}

/// Where the key of the ledger at `db` is kept. Nowhere for the ledger crag
/// makes in the folder it was started in when there is no home and nobody named
/// one: that folder may be a repository, and a key must never be committed.
fn key_file(db: &Path, home: &Path) -> Option<PathBuf> {
    let unnamed = home == Path::new(".") && db == home.join(".crag").join("engine.db");
    (!unnamed).then(|| crag_core::record::file_of(db))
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
    crag_core::private_file::new_database(&db)?;
    let conn = rusqlite::Connection::open(&db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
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

    // Who is here, before crag writes anything: Devin's hooks go into
    // ~/.claude, which must not read as Claude Code being installed.
    let here: Vec<harness::Harness> = agents
        .iter()
        .copied()
        .filter(|h| h.is_present(&home))
        .collect();
    let old_opencode = here
        .contains(&harness::Harness::OpenCode)
        .then(gates::opencode_version)
        .flatten()
        .filter(|v| *v < gates::OPENCODE_SINCE);
    let mut attached = Vec::new();
    for &h in &agents {
        if !here.contains(&h) {
            // One of a product's programs is not here, and the others may be.
            let which = match h.dialect().family {
                Some(_) => format!(": {}", h.title()),
                None => String::new(),
            };
            println!("  {:<12} not present{which}", h.name());
            // An earlier crag took a sister program's folder for this one's.
            if h.dialect().family.is_some() && status::connected(h, &home) {
                detach(&[h], &home);
                edit::set_connected(&home, h.name(), false)?;
            }
            continue;
        }
        let hooks = match old_opencode.filter(|_| h == harness::Harness::OpenCode) {
            None => harness::install(h, &home, &exe),
            Some((x, y, z)) => {
                // One written while it was newer, or by an older crag, would
                // stop this OpenCode from starting.
                let _ = harness::uninstall(h, &home);
                let (a, b, c) = gates::OPENCODE_SINCE;
                Err(anyhow::anyhow!(
                    "OpenCode {x}.{y}.{z} cannot run crag's plugin, so notes do not arrive by themselves; save and recall work. Update it to {a}.{b}.{c} or later and run `crag init` again"
                ))
            }
        };
        let connected = hooks.is_ok();
        match hooks {
            Ok(i) => {
                attached.push(h);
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
        if connected {
            edit::set_connected(&home, h.name(), true)?;
            // Where it was told to keep its configuration, for a later
            // command run without the variable.
            for m in h.dialect().moved_by {
                if let Some(folder) = harness::named_folder(m.var) {
                    edit::remember_moved(&home, m.var, &folder)?;
                }
            }
        }
        // The tools before the words about them: an agent is not told to use
        // what it does not have.
        let tools = match &speaks {
            Daemon::Foreign(why) => Err(anyhow::anyhow!("not touched: {why}")),
            Daemon::Ours | Daemon::Silent => harness::register_mcp(h, &home, &exe, DAEMON_URL)
                .map_err(|e| anyhow::anyhow!("SKIPPED: {e}")),
        };
        match &tools {
            Ok(Some(path)) => {
                println!("  {:<12} mcp registered in {}", h.name(), path.display())
            }
            Ok(None) => {}
            Err(e) => println!("  {:<12} mcp {e}", h.name()),
        }
        if tools.is_err() && !connected {
            continue;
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
    }

    // Codex runs a hook only once it is trusted. Running `crag init` is that
    // decision for crag's own hooks; the user's other hooks keep whatever
    // trust they had (crate::gates::codex_trust).
    let present = |name: &str| here.iter().any(|h| h.name() == name);
    if present("codex") {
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
    for name in gates::auto_approve(&home, &present) {
        println!("  {name:<12} crag's tools allowed");
    }
    instructions::settle(&home, &|h| here.contains(&h));

    match telemetry::ask_at_init(flag(argv, "--telemetry").as_deref()) {
        Ok(said) => println!("usage       {said}"),
        Err(e) => println!("usage       {e}"),
    }

    if attached.is_empty() {
        println!(
            "\nNo agent found under {}. crag is installed but nothing calls it yet.\n\
             Start your agent once, then run `crag init` again. `crag agents` lists the ones it knows.",
            home.display()
        );
    } else {
        let tools = harness::Harness::products(&attached);
        println!(
            "\nReady. crag is connected to {}: {}.\nIt works from your next session on.",
            crag_core::words::plural(tools.len(), "tool"),
            tools.iter().map(|t| t.name).collect::<Vec<_>>().join(", ")
        );
        let mut asks = Vec::new();
        if present("claude-code") {
            asks.push("  Claude Code in a terminal runs hooks only in folders you trust: choose\n  \"Yes, I trust this folder\" when it asks.");
        }
        if present("gemini-cli") {
            asks.push("  Gemini CLI runs hooks and MCP servers only in folders you trust:\n  answer Trust when it asks in a project folder.");
        }
        if present("kiro") {
            asks.push("  Kiro runs hooks only in a trusted workspace: open a project folder and trust it.\n  In scripts, start it with `kiro-cli chat --v3 --no-interactive`: without --v3 it runs no hook of crag's.");
        }
        if present("devin") || present("factory-droid") {
            asks.push("  Devin and Factory Droid run hooks only in folders you trust: trust the folder when asked.");
        }
        if present("cursor") && gates::has_the_app(&home) {
            asks.push("  The Grok Build desktop app (formerly Cursor) asks before each of crag's tools until\n  you allow them there.");
        }
        if present("grok-build") {
            asks.push("  Grok Build in a terminal runs hooks only in folders you trust: answer yes when it asks.");
        }
        if present("copilot") {
            asks.push("  Copilot CLI asks the first time in each repository before crag's save and recall:\n  choose \"Yes, and don't ask again\", or start it with --allow-tool 'crag'.");
        }
        if present("opencode") && gates::opencode_version().is_some_and(|v| v.0 == 1) {
            asks.push("  OpenCode 1.x takes a minute or two over its next start, once: it installs\n  its own plugin support the first time there is a plugin.");
        }
        if !asks.is_empty() {
            println!("\nOne step in your agent:\n{}", asks.join("\n"));
        }
        for old in attached.iter().filter_map(|h| h.legacy()) {
            println!("\n{}", status::legacy_lines(&old).join("\n"));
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
        "{:<14} {:<10} {:<7} {:<5} {:<12} agent",
        "name", "here", "prompt", "tool", "save+recall"
    );
    for (a, h) in c["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(harness::Harness::ALL)
    {
        let yes = |k: &str| if a[k] == true { "yes" } else { "-" };
        println!(
            "{:<14} {:<10} {:<7} {:<5} {:<12} {}",
            h.name(),
            if h.is_present(&home) {
                "installed"
            } else {
                "-"
            },
            yes("notes_with_prompt"),
            yes("notes_after_tool"),
            yes("save_and_recall"),
            h.title(),
        );
    }
    println!("\n{}", harness::counted());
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
    // Where they are now, and in each folder a variable named when crag was
    // installed: this shell may not have it.
    let mut removed = harness::with_folders(Vec::new(), || detach(&agents, &home));
    let mut places = harness::named_folders();
    for (var, folders) in edit::moved(&home) {
        places.extend(folders.into_iter().map(|f| (var.clone(), PathBuf::from(f))));
    }
    places.dedup();
    for place in places {
        let moved: Vec<harness::Harness> = agents
            .iter()
            .copied()
            .filter(|h| {
                h.dialect().moved_by.iter().any(|m| m.var == place.0)
                    || (*h == harness::Harness::Cursor && place.0.contains("CONFIG"))
            })
            .collect();
        removed += harness::with_folders(vec![place], || detach(&moved, &home));
    }
    for h in &agents {
        edit::set_connected(&home, h.name(), false)?;
    }
    let left = edit::connected(&home);
    instructions::settle(&home, &|h| left.iter().any(|a| a == h.name()));
    // The daemon serves every agent: it stays while any of them is attached.
    if every {
        edit::forget_moved(&home)?;
        if service::uninstall(&home, &crag_home()) {
            removed += 1;
            println!("  {:<12} background service removed", "daemon");
        }
        for name in service::off_the_path(&home, &crag_home()) {
            println!("  {:<12} taken off the PATH in ~/{name}", "crag");
        }
    }
    if removed == 0 {
        println!("nothing to remove");
    } else {
        println!("\nThe ledger is untouched.");
        if every {
            println!(
                "The program and your notes are still in {}: `{} init` connects them again,\nand removing that folder removes both.",
                crag_home().display(),
                own_exe().unwrap_or_else(|_| "crag".into())
            );
        }
    }
    Ok(())
}

/// Take crag out of `agents`, where they keep their configuration now.
/// Returns how many hooks and servers were removed.
fn detach(agents: &[harness::Harness], home: &Path) -> usize {
    let mut removed = 0usize;
    for &h in agents {
        // Devin runs Claude Code's hooks: while one of the two stays, so do
        // they.
        if let Some(other) = h.shares_hooks(home, agents) {
            println!(
                "  {:<12} hooks kept in {}: {} runs them too",
                h.name(),
                h.config_path(home).display(),
                other.dialect().display
            );
        }
        let hooks = match h.shares_hooks(home, agents) {
            None => harness::uninstall(h, home),
            Some(_) => Ok(0),
        };
        match hooks {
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
        match instructions::uninstall(h, home) {
            Ok(true) => println!("  {:<12} removed its instructions block", h.name()),
            Ok(false) => {}
            Err(e) => println!("  {:<12} instructions SKIPPED: {e}", h.name()),
        }
        match harness::unregister_mcp(h, home) {
            Ok(true) => {
                removed += 1;
                println!("  {:<12} mcp unregistered", h.name());
            }
            Ok(false) => {}
            Err(e) => println!("  {:<12} mcp SKIPPED: {e}", h.name()),
        }
    }
    // crag's allow-list and trust entries, now that its hooks and server are gone.
    gates::revoke(home, &|name| agents.iter().any(|h| h.name() == name));
    removed
}

#[cfg(test)]
mod agent_tests;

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
    fn no_key_is_kept_in_the_folder_crag_happens_to_be_started_in() {
        let nowhere = Path::new(".");
        assert_eq!(key_file(Path::new("./.crag/engine.db"), nowhere), None);
        // A ledger somebody named has its key beside it, and so has the usual one.
        let dir = scratch("key-file");
        for (db, home) in [
            (dir.join("ci.db"), nowhere),
            (dir.join(".crag/engine.db"), &dir),
        ] {
            let mut beside = db.file_name().unwrap().to_os_string();
            beside.push(".key");
            let key = key_file(&db, home).unwrap();
            assert_eq!(key.file_name(), Some(beside.as_os_str()));
            assert!(key.is_absolute(), "{}", key.display());
        }
    }

    #[test]
    fn only_main_asks_whose_keys_these_are() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&src, &mut files);
        for file in files {
            if file == src.join("main.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            for asks in ["crate::install(", "CRAG_WRITER_KEY\""] {
                assert!(!text.contains(asks), "{}: {asks}", file.display());
            }
        }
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
