//! crag — one binary that attaches to the device.
//!
//! The device is a place to stand. Standing there, crag can ask a file what it
//! says, a repo what it recorded, a port whether anything answers. It asks
//! again when the ground moves under a question, and puts the diff — never a
//! verdict — in front of the agent while it is standing exactly there.

use anyhow::{bail, Result};
use crag_core::reader::{self, ExecContext, ResolveRoot};
use crag_core::store::{DeviceRoots, Store};
use crag_core::{derive_state, Kind, Outcome};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
crag — the governance engine for coding agents

USAGE:
    crag parity --db <path> [--roots <file>] [--kind <kind>] [--json]

    parity   Ask every readable check in the ledger and print what came back,
             so the answers can be diffed against another implementation's.
             Reads the ledger; writes nothing.
";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("parity") => parity(&args[1..]),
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
    kind: Option<Kind>,
    json: bool,
}

fn parse_args(argv: &[String]) -> Result<Args> {
    let mut db = None;
    let mut roots = None;
    let mut kind = None;
    let mut json = false;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = it.next().map(PathBuf::from),
            "--roots" => roots = it.next().map(PathBuf::from),
            "--json" => json = true,
            "--kind" => {
                let raw = it.next().map(String::as_str).unwrap_or("");
                kind = Some(
                    Kind::parse(raw).ok_or_else(|| anyhow::anyhow!("unknown kind {raw:?}"))?,
                );
            }
            other => bail!("unknown flag {other:?}"),
        }
    }
    let Some(db) = db else { bail!("--db <path to engine.db> is required") };
    Ok(Args { db, roots, kind, json })
}

/// A resolver that caches per project — fifty checks about one repo must not
/// cost fifty filesystem walks.
struct CachedRoots<'a> {
    store: &'a Store,
    device: DeviceRoots,
    cache: std::cell::RefCell<HashMap<String, Option<PathBuf>>>,
}

impl ResolveRoot for CachedRoots<'_> {
    fn root_for(&self, project: &str) -> Option<PathBuf> {
        if let Some(hit) = self.cache.borrow().get(project) {
            return hit.clone();
        }
        let resolved = self.device.resolve(self.store, project);
        self.cache.borrow_mut().insert(project.to_string(), resolved.clone());
        resolved
    }
}

fn default_roots_file(db: &Path) -> Option<PathBuf> {
    let f = db.parent()?.join(".project-roots.toml");
    f.exists().then_some(f)
}

fn parity(argv: &[String]) -> Result<()> {
    let args = parse_args(argv)?;
    let store = Store::open_readonly(&args.db)?;
    let roots_file = args.roots.clone().or_else(|| default_roots_file(&args.db));

    let resolver = CachedRoots {
        store: &store,
        device: DeviceRoots::load(roots_file.as_deref()),
        cache: HashMap::new().into(),
    };
    let ctx = ExecContext { resolve_root: &resolver };

    let mut asked = 0usize;
    let mut counts: HashMap<&'static str, usize> = HashMap::new();

    for check in store.live_checks()? {
        if !check.kind.is_readable() {
            // command_output and judged are the agent's to answer. crag stores
            // the question and waits; it never degrades to guessing.
            continue;
        }
        if args.kind.is_some_and(|k| k != check.kind) {
            continue;
        }

        let result = match check.kind {
            Kind::FileContains => reader::file_contains(&check.spec, &ctx),
            Kind::GitHistory => reader::git_history(&check.spec, &ctx),
            Kind::ConfigKey => reader::config_key(&check.spec, &ctx),
            Kind::Port => reader::port(&check.spec),
            Kind::Http => reader::http(&check.spec),
            // command_output and judged are the agent's to answer — filtered
            // above by is_readable(), so this arm is unreachable.
            Kind::CommandOutput | Kind::Judged => continue,
        };

        asked += 1;
        *counts.entry(result.outcome.as_str()).or_default() += 1;

        // The state each lane WOULD record. Read-only: the Python daemon owns
        // the write path until this one passes parity.
        let lanes = store.lanes_for(check.id)?;
        let state = match lanes.first() {
            Some(lane) => {
                let previous = store.latest_result(lane.id)?;
                derive_state(result.outcome, result.reply.as_deref(), previous.as_ref())
                    .as_str()
            }
            None => "unbound",
        };

        if args.json {
            let row = serde_json::json!({
                "check_id": check.id,
                "kind": check.kind.as_str(),
                "outcome": result.outcome.as_str(),
                "state": state,
                "reply": result.reply,
                "locations": result.locations.as_ref().map(|ls| {
                    ls.iter().map(|l| l.line).collect::<Vec<_>>()
                }),
                "reason": result.reason,
            });
            println!("{}", serde_json::to_string(&row)?);
        } else {
            let shown = result
                .reply
                .as_deref()
                .map(|r| r.replace('\n', "\\n"))
                .unwrap_or_else(|| format!("({})", result.reason));
            let shown: String = shown.chars().take(90).collect();
            println!(
                "{:>5}  {:<14} {:<12} {:<20} {}",
                check.id,
                check.kind.as_str(),
                result.outcome.as_str(),
                state,
                shown
            );
        }
    }

    if !args.json {
        eprintln!("\nasked {asked} checks against {}", store.path().display());
        let mut summary: Vec<_> = counts.into_iter().collect();
        summary.sort();
        for (outcome, n) in summary {
            eprintln!("  {outcome:<12} {n}");
        }
        let _ = Outcome::Reply;
    }
    Ok(())
}
