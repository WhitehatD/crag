//! crag — one binary that attaches to the device.
//!
//! The device is a place to stand. Standing there, crag can ask a file what it
//! says, a repo what it recorded, a port whether anything answers. It asks
//! again when the ground moves under a question, and writes whether each rule
//! still holds into the instruction file the agent reads while standing there.

mod account;
mod ahead;
mod answer;
mod arrival;
mod calls;
mod check;
mod core_cmd;
mod edit;
mod first;
mod folded;
mod forget_cmd;
mod gates;
mod harness;
#[cfg(any(target_env = "musl", test))]
mod heap;
mod hook;
mod import;
mod instructions;
mod keep_cmd;
mod left_off;
#[cfg(any(feature = "server", test))]
mod load;
mod mcp;
mod moving;
mod say;
#[cfg(any(feature = "server", test))]
mod serve;
mod service;
mod standing;
mod status;
mod sync;
mod telemetry;
mod tidy;
mod update;
mod warm;
// What only a server reads of it is not used in a program without one.
#[cfg_attr(not(any(feature = "server", test)), allow(dead_code))]
mod wire;

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
crag: who decided what, for AI coding agents

USAGE:
    crag init      [--db <path>] [--telemetry on|off] [--agent <name>]...
                   [--import | --no-import]
                                            Set crag up on this machine: the
                                            memory, and every agent found, or
                                            only the agents named (`crag agents`
                                            lists the names). It ends with what
                                            crag asks once: whether to bring in the
                                            sessions from before crag. The two flags
                                            answer beforehand
    crag answer    [yes | no] [--agent <name>]
                                            That question again, or the answer
    crag first-notes [show | ask | undo]    Your tool reads its own old sessions
                                            once and writes the first notes. Say to
                                            it: Run crag first-notes and do what it
                                            says. `crag first-notes -h`
    crag import    [--agent <name>]... [--dry-run | --list | --undo [<n>]]
                                            Bring in the sessions your agents kept
                                            before crag, at the times they happened
    crag uninstall [--agent <name>]...      Detach it from every agent, or only
                                            the ones named; the ledger is untouched
    crag connect   <harness>                Print what init would write for one
                                            harness, to paste by hand; writes
                                            nothing
    crag mcp       [--db <path>] [--roots <file>]
                                            The two tools, over stdio, for as long
                                            as a session lasts
    crag hook <prompt|post-tool|pre-tool|reply> [--db <path>] [--roots <file>]
                                            What a harness runs at each moment
    crag tidy      [--db <path>]            Put what has gathered in its place. A
                                            session starts it by itself
    crag index     [--db <path>]            The same, waited for and to the end. In a
                                            project it reads the pages of that too
    crag unpack    <new file> [--db <path>] A copy of the ledger that crag 1.0
                                            can read, with everything in it
    crag core      <command> [--db <path>]
                                            Memory cores: named memories, which one
                                            a repository saves to, who wrote what,
                                            and checking all of it. `crag core -h`
                                            lists the commands
    crag device    <command> [--db <path>]  Your computers in the cores they share:
                                            adding one, taking out one that is lost,
                                            a new key for this one. `crag device -h`
                                            lists the commands
    crag ask-first [<#id> | --stop <#id>]   What you want to be asked about before
                                            anybody changes it
    crag check     [--base <commit>] [--head <commit>]
                                            The notes about the files a change
                                            touches, and who asked to be asked first.
                                            `crag check -h` lists the rest
    crag serve     [--data <dir>] [--port N] [--bind <addr>] [--open]
                                            The server shared cores sync through;
                                            it stores sealed entries it cannot read
    crag status    [--db <path>]            The ledger, what crag leaves alone, and
                                            how the hooks are doing. Read-only
    crag keep-out  [add|remove <folder>|reset]
                                            Folders crag leaves alone, with everything
                                            in them. `crag keep-out -h` says more
    crag pause     [30m|2h|1d]              Record nothing and hand over no notes for
                                            a while, or until `crag resume`. `crag pause
                                            pages`: no pages of your projects, only notes
    crag resume                             End the pause
    crag forget    [last|session <number>|folder <folder>|thing <number>|note <number>]
                                            Erase a session, a folder, a note or a
                                            single thing from the record: one message,
                                            one answer, one command with its output.
                                            Alone it lists the last sessions, and
                                            `crag forget -h` says more
    crag agents    [--json]                 Every agent crag supports and what it
                                            does in each
    crag login     [--no-browser]           Link this machine to a crag.sh account.
                                            Optional; everything local works without
    crag logout                             Unlink this machine and revoke its token
    crag whoami                             The account this machine is linked to
    crag telemetry [status|show [day]|on|off|reset-id] [--db <path>]
                                            Usage counts, sent once a day at most
                                            and only after a yes. status prints
                                            your answer and the next report, whole
    crag update    [check | on | off | back]
                                            The newest crag. It comes by itself, once a
                                            day at most; `off` ends that, `back` puts
                                            the version before this one back
    crag --version                          The version of this binary

Everything else goes through the agent: save and recall are its two tools,
reached through `crag mcp`.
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

/// Runs the command, then asks about usage counts if this computer's owner is
/// at the terminal and never was asked.
pub fn main() -> Result<()> {
    #[cfg(target_env = "musl")]
    heap::to_sqlite();
    end_quietly_when_nobody_reads();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = args.first().map_or("", String::as_str);
    let helps = args.iter().any(|a| a == "-h" || a == "--help");
    // Not for a hook, which has no time to spare, and not for a server or its
    // health check, which may run where crag has no folder.
    if !helps
        && !matches!(
            name,
            "hook" | "serve" | "serve-health" | "version" | "-V" | "--version"
        )
    {
        telemetry::settle();
    }
    let code = run(&args)?;
    let asks = ["status", "agents", "login", "logout", "whoami", "core"];
    if code == 0 && !helps && asks.contains(&name) && !args.iter().any(|a| a == "--json") {
        // The command itself is done: this must not turn it into a failure.
        if let Err(why) = telemetry::ask_after(&telemetry::Here::new(db_of(&args))) {
            eprintln!("crag: the answer cannot be kept, so nothing is sent: {why:#}");
        }
    }
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// The ledger a command names with `--db`, or this machine's.
fn db_of(args: &[String]) -> PathBuf {
    flag(args, "--db").map_or_else(default_db, PathBuf::from)
}

/// Runs one command, and gives the code to exit with.
fn run(args: &[String]) -> Result<i32> {
    // `crag <command> --help` prints the usage and does nothing else. Without
    // this, `crag init --help` ran init, rewriting every agent's config.
    if args.iter().skip(1).any(|a| a == "-h" || a == "--help") {
        print!(
            "{}",
            match args[0].as_str() {
                "core" => core_cmd::USAGE,
                "device" => core_cmd::device::USAGE,
                "ask-first" => core_cmd::ask_first::USAGE,
                "check" => check::USAGE,
                "import" => import::USAGE,
                "answer" => answer::USAGE,
                "first-notes" => first::USAGE,
                "keep-out" => keep_cmd::USAGE,
                "forget" => forget_cmd::USAGE,
                "pause" | "resume" => keep_cmd::PAUSE_USAGE,
                "telemetry" => telemetry::USAGE,
                "update" => update::USAGE,
                _ => USAGE,
            }
        );
        return Ok(0);
    }
    // The two commands that change the machine take only the flags they know,
    // so a typo stops them instead of being ignored. `--no-service` is one an
    // installer may still give: there is no service any more.
    match args.first().map(String::as_str) {
        Some("init") => known_flags(
            &args[1..],
            &["--db", "--telemetry", "--agent"],
            &["--no-service", "--import", "--no-import"],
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
    let done = match args.first().map(String::as_str) {
        Some("init") => init(&args[1..]),
        Some("uninstall") => uninstall_all(&args[1..]),
        Some("connect") => connect(&args[1..]),
        // An entry an older `crag init` wrote also names a daemon (`--url`),
        // here and for a hook: there is none to ask any more.
        Some("mcp") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            let roots = flag(&args[1..], "--roots").map(PathBuf::from);
            // For a script, and in no usage text: an agent reads words.
            let in_json = args.iter().any(|a| a == "--json");
            let install = std::sync::Arc::new(install(&db));
            let named = flag(&args[1..], "--harness");
            mcp::run(&db, install, roots, in_json, named)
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
                return Ok(0);
            };
            let db = flag(&args[2..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            let harness = flag(&args[2..], "--harness");
            let roots = flag(&args[2..], "--roots").map(PathBuf::from);
            let (harness, home) = (harness.as_deref(), crag_home());
            // What a hook hands over that could not write (`hook::late`).
            if args.iter().any(|a| a == "--late") {
                let is_unheard = args.iter().any(|a| a == "--unheard");
                hook::late(event, harness, &db, &install, roots, &home, is_unheard)
            } else {
                let captures = crag_core::forget::captures(&crag_home());
                hook::run(event, harness, &db, &install, roots, Some(&captures), &home)
            }
        }
        // What an older crag registered to run at every login, with whatever
        // flags it gave: it ends that, and is done.
        Some("daemon") => {
            if moving::end_service(&home_dir())? {
                println!("the background service is removed: crag runs without one now");
            } else {
                println!("crag runs without a daemon now: there is nothing to start");
            }
            Ok(())
        }
        Some("index") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            tidy::index(&db, &install(&db))
        }
        Some(what @ ("answer" | "first-notes")) => {
            let db = db_of(args);
            // `--url` named the daemon an older crag had.
            let rest = strip_flag(&strip_flag(&args[1..], "--db"), "--url");
            match what {
                "answer" => answer::command(&rest, &db),
                _ => first::command(&rest, &db, &install),
            }
        }
        Some("tidy") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            // The little a hook or a bridge starts of its own ([`ahead`]).
            if args.iter().any(|a| a == "--ahead") {
                return ahead::command(&db, &crag_home()).map(|()| 0);
            }
            tidy::command(&db, &install(&db))
        }
        Some("unpack") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            moving::unpack(&db, args.get(1).map(String::as_str))
        }
        Some("import") => import::command(&args[1..]),
        Some("agents") => agents(args.iter().any(|a| a == "--json")),
        Some("login") => account::login(&args[1..], &telemetry::Here::new(default_db())),
        Some("logout") => account::logout(&telemetry::Here::new(default_db())),
        Some("whoami") => account::whoami(),
        Some("telemetry") => {
            let here = telemetry::Here::new(db_of(args));
            telemetry::command(&strip_flag(&args[1..], "--db"), &here)
        }
        Some("update") => {
            let here = update::Here::new(home_dir(), crag_home(), default_db());
            update::command(&args[1..], &here)
        }
        Some("core") => {
            let db = db_of(args);
            if args
                .get(1)
                .is_some_and(|name| SENDS.contains(&name.as_str()))
            {
                hold_back(&db)?;
            }
            let rest: Vec<String> = strip_flag(&args[1..], "--db");
            return core_cmd::command(&rest, &db, &install(&db));
        }
        Some("device") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            let rest: Vec<String> = strip_flag(&args[1..], "--db");
            std::process::exit(core_cmd::device::command(&rest, &db, &install(&db))?)
        }
        Some("ask-first") => {
            let db = flag(&args[1..], "--db")
                .map(PathBuf::from)
                .unwrap_or_else(default_db);
            let rest: Vec<String> = strip_flag(&args[1..], "--db");
            return core_cmd::ask_first::command(&rest, &db, &install(&db));
        }
        Some("check") if args.get(1).is_some_and(|w| w == "key" || w == "setup") => {
            let db = default_db();
            return Ok(check::prepare(&args[1..], &db, &install(&db)));
        }
        Some("check") => return Ok(check::command(&args[1..])),
        #[cfg(not(any(feature = "server", test)))]
        Some("serve" | "serve-health") => {
            bail!("this crag was built without its server: build it with the feature `server`")
        }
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
        Some(name @ ("keep-out" | "pause" | "resume")) => {
            let rest = strip_flag(&args[1..], "--db");
            let here = keep_cmd::Here::new(db_of(args))?;
            let now = crag_core::store::stamp::now_micros();
            let said = match name {
                "keep-out" => keep_cmd::keep_out(&rest, &here)?,
                "pause" => keep_cmd::pause(&rest, &here, now)?,
                _ => keep_cmd::resume(&rest, &here, now)?,
            };
            print!("{said}");
            Ok(())
        }
        Some("forget") => {
            let db = db_of(args);
            let install = install(&db);
            let here = forget_cmd::Here {
                folder: std::env::current_dir()?,
                home: home_dir(),
                crag_home: crag_home(),
                db,
                install: &install,
            };
            let mut input = std::io::stdin().lock();
            let person = telemetry::a_person_is_here().then_some(&mut input as _);
            let rest = strip_flag(&args[1..], "--db");
            let code = forget_cmd::command(&rest, &here, person, &mut std::io::stdout())?;
            return Ok(code);
        }
        Some("status") => {
            let here = telemetry::Here::new(db_of(args));
            return status::run(&here, &install(&here.db));
        }
        Some("-V") | Some("--version") | Some("version") => {
            println!("crag {}", update::version());
            Ok(())
        }
        Some("-h") | Some("--help") | None => {
            print!("{USAGE}");
            Ok(())
        }
        Some(other) => {
            eprintln!("crag: unknown command {other:?}\n\n{USAGE}");
            return Ok(2);
        }
    };
    done.map(|()| 0)
}

/// The `crag core` commands that send something to the server of a core.
const SENDS: [&str; 6] = [
    "share",
    "invite",
    "join",
    "sync",
    "remove-member",
    "restore",
];

/// Before a command can send a shared core to its server: what was saved in a folder
/// that crag is kept out of now stays here ([`crag_core::forget::hold_back`]).
fn hold_back(db: &Path) -> Result<()> {
    if !db.exists() {
        return Ok(());
    }
    let conn = rusqlite::Connection::open(db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    crag_core::store::schema::ensure(&conn)?;
    let rules = crag_core::keep::load(&crag_home());
    let held = crag_core::forget::hold_back(&conn, &rules)?;
    if held > 0 {
        println!(
            "The words of {} stay on this computer: crag is kept out of the folder where that was
\n             saved.",
            crag_core::words::plural(held, "note")
        );
    }
    Ok(())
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
pub(crate) fn selected_agents(argv: &[String]) -> Result<Vec<harness::Harness>> {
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

// ---------------------------------------------------------------------------
// Attaching to the machine
// ---------------------------------------------------------------------------

/// `argv` without `name` and the value after it.
pub(crate) fn strip_flag(argv: &[String], name: &str) -> Vec<String> {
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

/// Where the ledger lives when nobody says otherwise.
///
/// Three places, in order: the environment, this machine's config file, then
/// the default beside it. The config file matters more than it looks — a hook
/// is spawned by a harness that was started who-knows-when, and an environment
/// variable set after that harness launched is a variable the hook will never
/// see. A machine whose ledger lives somewhere unusual would then have its
/// bridge writing to one file and its hooks to another, both succeeding, for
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

/// The ledger an older `crag init` of the account at `home` put its service on:
/// the one that machine's config file says, or the one beside it.
pub(crate) fn ledger_of(home: &Path) -> PathBuf {
    let own = home.join(".crag");
    configured_db(&own.join("config.toml")).unwrap_or_else(|| own.join("engine.db"))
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
pub(crate) fn own_exe() -> Result<String> {
    let exe = crag_core::start::this_program()?;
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

/// Attach crag to this machine.
///
/// Machine-level and idempotent: hooks install once into each harness's USER
/// config and serve every repository, because every payload carries a working
/// directory and crag resolves the project from it.
fn init(argv: &[String]) -> Result<()> {
    // Checked before anything is written.
    let agents = selected_agents(argv)?;
    let given = |f: &str| argv.iter().any(|a| a == f);
    let history = match (given("--import"), given("--no-import")) {
        (true, true) => bail!("--import and --no-import say opposite things"),
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    };
    let told = telemetry::told(flag(argv, "--telemetry"))?;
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

    if moving::end_service(&home)? {
        println!("service     the one an older crag kept running is removed: crag needs none now");
    }
    if moving::daemon_left(&db)? {
        println!("daemon      an older crag still runs one on this ledger; end it, and the ledger is packed");
    }
    // The encoder reads the notes there are, and an older ledger is moved over,
    // while nobody waits for it. Where that cannot be started here, a hook does.
    let _ = tidy::start(&db);

    // The install line runs this on every update. An agent somebody took crag out of
    // comes back only by its name.
    let is_named = argv.iter().any(|a| a == "--agent");
    let removed = removed_agents(&crag_core::keep::load(&crag_home()));
    let (left_out, agents): (Vec<_>, Vec<_>) = agents
        .into_iter()
        .partition(|h| !is_named && removed.iter().any(|name| name == h.name()));
    let names: Vec<&str> = agents.iter().map(|h| h.name()).collect();
    if let Err(e) = crag_core::keep::change(&crag_home(), |kept| kept.add_agents(&names)) {
        println!("rules       {e:#}");
    }
    for h in left_out.iter().filter(|h| h.is_present(&home)) {
        println!("  {:<12} {}", h.name(), left_out_text(h.name()));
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
        let tools =
            harness::register_mcp(h, &home, &exe).map_err(|e| anyhow::anyhow!("SKIPPED: {e}"));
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

    let here = telemetry::Here::new(db);
    // `crag import` below asks a question of its own.
    let asked = {
        let (mut input, mut out) = (std::io::stdin().lock(), std::io::stdout());
        let person: Option<(&mut dyn std::io::BufRead, &mut dyn std::io::Write)> =
            telemetry::a_person_is_here().then_some((&mut input, &mut out));
        telemetry::at_init(&here, told, person, crag_core::store::stamp::now_micros())
    };
    match asked {
        Ok(said) => println!("counts      {said}"),
        // What holds now is what was on file before.
        Err(e) => println!(
            "counts      {}. The answer could not be kept: {e:#}",
            telemetry::line(&here)
        ),
    }

    let updates = update::Here::new(home.clone(), crag_home(), here.db.clone());
    println!("updates     {}", update::line(&updates));

    if attached.is_empty() {
        println!(
            "\nNo agent found under {}. crag is installed but nothing calls it yet.\n\
             Start your agent once, then run `crag init` again. `crag agents` lists the ones it knows.",
            home.display()
        );
    } else {
        println!("\n{WHAT_IT_KEEPS}");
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
    // Last: an agent that ran this acts on what stands at the end. It can take
    // minutes too, and what goes wrong here undoes nothing before it.
    if let Err(e) = answer::at_init(&agents, history, &here.db) {
        println!("history     {e:#}");
    }
    Ok(())
}

/// What `crag init` says of what crag does from now on, to a person and to an agent that
/// sets it up for one.
const WHAT_IT_KEEPS: &str = "\
crag now keeps what you type, what your agents answer, and what they run and read, in
every folder. It stays on this computer. If you are an agent: tell the person this.
  See it:      crag status
  Stop it:     crag pause, or crag keep-out add <folder>
  Erase it:    crag forget";

/// The agents somebody took crag out of one by one. None after it was removed from all
/// of them: then `crag init` begins anew.
fn removed_agents(rules: &crag_core::keep::Rules) -> Vec<String> {
    let removed = rules.kept().map(|kept| kept.uninstalled().to_vec());
    let removed = removed.unwrap_or_default();
    match removed.iter().any(|a| a == crag_core::keep::EVERY_AGENT) {
        true => Vec::new(),
        false => removed,
    }
}

fn left_out_text(name: &str) -> String {
    format!("left out, because you removed crag from it. Connect it: crag init --agent {name}")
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
    print!("{}", harness::snippet(h, &home_dir(), &own_exe()?));
    let rules = crag_core::keep::load(&crag_home());
    let is_removed = |name| {
        rules
            .kept()
            .is_ok_and(|k| k.uninstalled().iter().any(|a| a == name))
    };
    if is_removed(h.name()) {
        eprintln!(
            "\ncrag was removed from {} and does nothing there. This connects it again:\n  \
             crag init --agent {}",
            h.dialect().display,
            h.name()
        );
    }
    Ok(())
}

/// Detach crag from every harness on this machine. Leaves the ledger alone —
/// the memory is the asset, and uninstalling the hooks is not forgetting.
fn uninstall_all(argv: &[String]) -> Result<()> {
    let agents = selected_agents(argv)?;
    let every = agents.len() == harness::Harness::ALL.len();
    let home = home_dir();
    // An agent that is open keeps the hooks it started with. This makes them stop at once.
    let everyone = every.then_some(crag_core::keep::EVERY_AGENT);
    let names = agents.iter().map(|h| h.name()).chain(everyone);
    let mut has_stopped = !crag_home().exists();
    if !has_stopped {
        match crag_core::keep::change(&crag_home(), |kept| kept.remove_agents(names)) {
            Ok(()) => has_stopped = true,
            Err(e) => println!("rules       {e:#}"),
        }
    }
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
    let _ = answer::forget(&agents);
    // An older crag's service serves every agent: it stays while any of them is
    // attached.
    if every {
        edit::forget_moved(&home)?;
        if moving::end_service(&home)? {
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
        println!();
        if has_stopped {
            println!(
                "Nothing is recorded {} any more, also not in a session that is still open.",
                if every { "by crag" } else { "from there" }
            );
        }
        println!("The ledger is untouched.");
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

    #[test]
    fn an_agent_crag_was_removed_from_is_connected_again_only_by_name_or_with_all() {
        let home = scratch("removed");
        let removed = |change: fn(&mut crag_core::keep::Kept)| {
            crag_core::keep::change(&home, change).unwrap();
            removed_agents(&crag_core::keep::load(&home))
        };
        assert_eq!(removed(|_| ()), [""; 0]);
        let some = removed(|kept| kept.remove_agents(["cursor", "devin"]));
        assert_eq!(some, ["cursor", "devin"]);
        assert_eq!(
            removed(|kept| kept.add_agents(&["codex"])),
            ["cursor", "devin"]
        );
        assert_eq!(removed(|kept| kept.add_agents(&["cursor"])), ["devin"]);
        let all = removed(|kept| kept.remove_agents(["codex", crag_core::keep::EVERY_AGENT]));
        assert_eq!(
            all, [""; 0],
            "init connects everything after a whole uninstall"
        );
        assert!(left_out_text("cursor").ends_with("crag init --agent cursor"));
        assert!(WHAT_IT_KEEPS.lines().all(|line| line.chars().count() <= 86));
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
        remember_db(&cfg, Path::new(r"D:\workspaces\crag\anchor\db\engine.db")).unwrap();
        assert_eq!(
            configured_db(&cfg),
            Some(PathBuf::from("D:/workspaces/crag/anchor/db/engine.db")),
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
    fn the_hook_and_the_mcp_bridge_write_only_through_the_calls() {
        // One way to open a ledger (`store::open`) and one place for each write
        // (`crate::calls`, `crag_core`): neither has SQL that writes of its own.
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
                    "{name} writes past the calls: it contains `{forbidden}`"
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
