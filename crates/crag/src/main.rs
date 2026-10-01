//! crag — one binary that attaches to the device.
//!
//! The device is a place to stand. Standing there, crag can ask a file what it
//! says, a repo what it recorded, a port whether anything answers. It asks
//! again when the ground moves under a question, and writes whether each rule
//! still holds into the instruction file the agent reads while standing there.

mod check;
mod daemon;
mod harness;
mod hook;
mod mcp;

use anyhow::{bail, Result};
use crag_core::read::{self, ExecContext, ResolveRoot};
use crag_core::store::{DeviceRoots, Store};
use crag_core::{derive_state, ChangeSet, Kind, Occasion, Outcome};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
crag — the governance engine for coding agents

USAGE:
    crag inbox    --db <path> [--json]
    crag parity   --db <path> [--roots <file>] [--kind <kind>] [--json]
    crag identity  --repo <path> [--since <commit>] [--json]
    crag reconcile --db <path> --project <slug> [--json]
    crag refresh   --db <path> [--roots <file>] [--kind <kind>] [--limit N]
    crag repair    --db <path> [--roots <file>] [--write]
                                            Give relative-path checks the
                                            project their note was saved
                                            under, fold split lanes, rename
                                            old state words, and drop schema
                                            no part of crag reads (tables,
                                            columns, indexes, triggers), then
                                            VACUUM. Prints only, unless --write
    crag fingerprint --db <path>
    crag accept    <check_id>... [--db <path>]
    crag accept    --file <path> [--project <slug>] [--dry-run] [--db <path>]
                                            A person accepts checks: they are
                                            trusted from now on. --file lists
                                            the unproven checks an instruction
                                            file states and accepts them;
                                            --dry-run only lists. Not an MCP
                                            tool — an agent never accepts its
                                            own checks
    crag daemon    --db <path> [--roots <file>] [--port N]
    crag init      [--db <path>]            Attach crag to this machine
    crag uninstall                          Detach it
    crag harness   [--db <path>] [--json]   What each harness declares, beside
                                            what is actually true here
    crag hook <session-start|prompt|post-tool|session-end> [--db <path>] [--roots <file>]
    crag standing  [--cwd <path>] [--db <path>] [--roots <file>]
    crag mcp       [--url <daemon-url>]     stdio MCP bridge
    crag check     [--root <dir>] [--json]  Answer .crag/checks.json against
                                            this checkout, for CI. Exits 1 when
                                            a trusted repo check is stale or
                                            violated

    inbox    What crag is putting in front of you: every occasion derived
             from the results already in the ledger. Asks nothing, writes
             nothing.
    parity   Ask every readable check in the ledger and print what came back,
             so the answers can be diffed against another implementation's.
             Reads the ledger; writes nothing.
";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("check") => std::process::exit(check::run(&args[1..])?),
        Some("inbox") => inbox(&args[1..]),
        Some("parity") => parity(&args[1..]),
        Some("identity") => identity(&args[1..]),
        Some("reconcile") => reconcile(&args[1..]),
        Some("refresh") => refresh(&args[1..]),
        Some("repair") => repair(&args[1..]),
        Some("fingerprint") => fingerprint(&args[1..]),
        Some("accept") => accept(&args[1..]),
        Some("init") => init(&args[1..]),
        Some("uninstall") => uninstall_all(),
        Some("harness") => harness_cmd(&args[1..]),
        Some("standing") => standing_cmd(&args[1..]),
        Some("mcp") => mcp::run(
            &flag(&args[1..], "--url").unwrap_or_else(|| "http://127.0.0.1:8786".to_string()),
        ),
        Some("hook") => {
            let Some(event) = args.get(1).and_then(|e| harness::Event::parse(e)) else {
                eprintln!("crag hook: expected session-start|prompt|post-tool|session-end");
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
        Some("daemon") => {
            let args = parse_args(&args[1..])?;
            daemon::serve(
                args.db,
                args.roots,
                args.port.unwrap_or(8786),
                Some(models_dir()),
            )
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
    kind: Option<Kind>,
    json: bool,
    port: Option<u16>,
}

fn parse_args(argv: &[String]) -> Result<Args> {
    let mut db = None;
    let mut roots = None;
    let mut kind = None;
    let mut json = false;
    let mut port = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = it.next().map(PathBuf::from),
            "--roots" => roots = it.next().map(PathBuf::from),
            "--json" => json = true,
            "--port" => port = it.next().and_then(|p| p.parse().ok()),
            "--kind" => {
                let raw = it.next().map(String::as_str).unwrap_or("");
                kind =
                    Some(Kind::parse(raw).ok_or_else(|| anyhow::anyhow!("unknown kind {raw:?}"))?);
            }
            // Parsed by `refresh`, which re-walks argv for it.
            "--limit" => {
                it.next();
            }
            // Parsed by `repair`, likewise.
            "--write" => {}
            other => bail!("unknown flag {other:?}"),
        }
    }
    let Some(db) = db else {
        bail!("--db <path to engine.db> is required")
    };
    Ok(Args {
        db,
        roots,
        kind,
        json,
        port,
    })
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
        self.cache
            .borrow_mut()
            .insert(project.to_string(), resolved.clone());
        resolved
    }
}

fn default_roots_file(db: &Path) -> Option<PathBuf> {
    let f = db.parent()?.join(".project-roots.toml");
    f.exists().then_some(f)
}

/// What this repository is called, where HEAD is, and what has moved.
///
/// The git trigger's inputs, printed so they can be diffed against another
/// implementation's — an anchor that disagreed across implementations would
/// silently split one repository into two identities.
fn identity(argv: &[String]) -> Result<()> {
    let mut repo = PathBuf::from(".");
    let mut since: Option<String> = None;
    let mut json = false;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--repo" => repo = it.next().map(PathBuf::from).unwrap_or(repo),
            "--since" => since = it.next().cloned(),
            "--json" => json = true,
            other => bail!("unknown flag {other:?}"),
        }
    }

    let anchor = crag_core::anchor_for(&repo);
    let head = crag_core::head_commit(&repo);
    let (changed, _) = crag_core::changed_since(&repo, since.as_deref());

    if json {
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "anchor": anchor,
                "head": head,
                "changed": changed,
            }))?
        );
    } else {
        println!(
            "anchor  {}",
            anchor.as_deref().unwrap_or("(not a repo here)")
        );
        println!("head    {}", head.as_deref().unwrap_or("(unknown)"));
        println!("changed {} path(s)", changed.len());
        for p in changed.iter().take(20) {
            println!("        {p}");
        }
    }
    Ok(())
}

/// Give relative-path checks the project their note was saved under.
///
/// A one-time repair for checks authored before `save` stamped this in. A
/// relative path is relative to a project, and a check that never said which
/// cannot be resolved on ANY machine — including the one that wrote it. On
/// this ledger that was 22 live checks reporting `no_vantage` forever, several
/// of them about files in the very repository they were authored in.
///
/// Re-derives `substrate_fp` through the SAME `file_substrate_fp` the
/// authoring path uses. Stamping the spec without recomputing the fingerprint
/// would fix the reader and leave the git trigger blind — the half-fix
/// `the_stamp_reaches_the_fingerprint_not_just_the_spec` exists to catch.
///
/// Never touches `proposition_fp` or any lane: the question and everything it
/// has ever answered are unchanged. This only says where to look.
fn repair(argv: &[String]) -> Result<()> {
    let args = parse_args(argv)?;
    let write = argv.iter().any(|a| a == "--write");

    let canonical = args.db.canonicalize().unwrap_or_else(|_| args.db.clone());
    if write && is_the_live_ledger(&canonical)? {
        bail!(
            "{} is being served by the daemon on 127.0.0.1:8786.\n\
             Stop it first: this rewrites check specs and drops schema, and the daemon \
             has the ledger open.",
            canonical.display()
        );
    }

    let conn = rusqlite::Connection::open(&args.db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;

    // Every later step reads through the shape `ensure` builds, so a ledger
    // short of it is brought up first. A dry run writes nothing, so it says
    // what is short and skips only the step that cannot read without it.
    println!("shape — columns crag reads that this ledger lacks");
    let short = crag_core::repair::prune::find(&conn)?.incomplete;
    for i in &short {
        println!("  {}: {}", i.table, i.missing.join(", "));
    }
    if write {
        crag_core::store::schema::ensure(&conn)?;
    }
    if short.is_empty() {
        println!("  none");
    } else if write {
        println!("  added");
    } else {
        println!("  --write adds them before anything else runs\n");
        println!("check specs — skipped until the columns above exist");
    }
    println!();

    if write || short.is_empty() {
        respecify_relative_checks(&args, &conn, write)?;
    }

    println!("\nlanes — one vantage recorded under several labels");
    merge_split_lanes(&conn, write)?;

    println!("\nvocabulary — old state words surviving in stored rows");
    rename_state_vocabulary(&conn, write)?;

    println!("\nleaked arguments — notes whose story swallowed its own save arguments");
    repair_leaked_markup(&args, &conn, write)?;

    println!("\ndead schema — tables, columns, indexes and triggers no part of crag reads");
    prune_dead_schema(&conn, write)?;

    if write {
        println!("\nrepaired {}", args.db.display());
    } else {
        println!("\nre-run with --write to apply");
    }
    Ok(())
}

/// The leaked-arguments step of `repair`: every active note whose story ends
/// in tool-call markup gets the markup stripped and its fields applied (see
/// [`crag_core::repair::markup::repair_note`]). A dry run lists what each would change.
fn repair_leaked_markup(args: &Args, conn: &rusqlite::Connection, write: bool) -> Result<()> {
    let leaked = crag_core::repair::markup::leaked_notes(conn)?;
    if leaked.is_empty() {
        println!("  none");
        return Ok(());
    }
    for (id, l) in &leaked {
        let mut parts = Vec::new();
        if let Some(p) = &l.project {
            parts.push(format!("project={p}"));
        }
        if let Some(t) = &l.note_type {
            parts.push(format!("type={t}"));
        }
        if l.tags.is_some() {
            parts.push("tags".to_string());
        }
        if let Some(s) = l.supersedes {
            parts.push(format!("supersedes={s}"));
        }
        if let Some(c) = &l.checks {
            parts.push(format!("{} check(s)", c.len()));
        }
        println!(
            "  #{id:<5} {}",
            if parts.is_empty() {
                "closing tag only".into()
            } else {
                parts.join(" ")
            }
        );
    }
    if !write {
        println!(
            "
{} note(s) would be repaired",
            leaked.len()
        );
        return Ok(());
    }
    let store = Store::open_readonly(&args.db)?;
    let roots_file = args.roots.clone().or_else(|| default_roots_file(&args.db));
    let device_roots = DeviceRoots::load(roots_file.as_deref());
    let resolve = |p: &str| device_roots.resolve(&store, p);
    let device = crag_core::device_id(&args.db);
    let tx = conn.unchecked_transaction()?;
    for (id, _) in &leaked {
        if let Some(r) = crag_core::repair::markup::repair_note(&tx, *id, Some(&device), &resolve)?
        {
            for why in &r.skipped {
                println!("  #{id:<5} kept as stored — {why}");
            }
        }
    }
    tx.commit()?;
    println!(
        "
{} note(s) repaired",
        leaked.len()
    );
    Ok(())
}

/// The check-spec step of `repair`; see there.
fn respecify_relative_checks(args: &Args, conn: &rusqlite::Connection, write: bool) -> Result<()> {
    let store = Store::open_readonly(&args.db)?;
    let roots_file = args.roots.clone().or_else(|| default_roots_file(&args.db));
    let device = DeviceRoots::load(roots_file.as_deref());
    let resolve = |p: &str| device.resolve(&store, p);

    let mut changed = 0usize;
    for check in store.live_checks()? {
        if !check.kind.reads_a_path() {
            continue;
        }
        let Some(path) = check.spec.str("path") else {
            continue;
        };
        if check.spec.project().is_some() || crag_core::identity::author::is_device_path(path) {
            continue;
        }
        // The note's project, which is what "relative" was relative to.
        let project: Option<String> = crag_core::source::head(conn, check.source_id)
            .ok()
            .flatten()
            .and_then(|s| s.project)
            .filter(|p: &String| !p.trim().is_empty())
            // The note had no project either. The filesystem can still settle
            // it, but ONLY when the answer is unambiguous: a path present
            // under exactly one configured root is a measurement. Present
            // under two (README.md, Cargo.toml) it stays unplaced, because a
            // guess written into the ledger would be indistinguishable from a
            // fact later.
            .or_else(|| device.sole_owner_of(path));
        let Some(project) = project else { continue };

        let mut spec = check.spec.clone();
        let Some(obj) = spec.0.as_object_mut() else {
            continue;
        };
        obj.insert("project".into(), serde_json::Value::String(project.clone()));

        let fp = crag_core::file_substrate_fp(path, &spec, &resolve);
        println!(
            "  #{:<5} {:<10} {}\n         {} -> {}",
            check.id,
            project,
            path,
            check.substrate_fp.as_deref().unwrap_or("-"),
            fp
        );
        if write {
            conn.execute(
                "UPDATE checks SET spec_json = ?1, substrate_fp = ?2, updated_at = ?3
                  WHERE id = ?4",
                rusqlite::params![
                    serde_json::to_string(&spec.0)?,
                    fp,
                    crag_core::store::record::utcnow_iso(),
                    check.id
                ],
            )?;
        }
        changed += 1;
    }

    if write {
        println!("\n{changed} check spec(s) repaired");
    } else {
        println!("\n{changed} check spec(s) would be repaired");
    }
    Ok(())
}

/// Rewrite every stored `state` still spelled in a retired vocabulary.
///
/// A LABEL rename, never a reply rewrite: `derive_state`'s verdict for a given
/// row does not change, only the word it is spelled with — `baseline` becomes
/// `first_look`, `different` becomes `changed`, and so on. `State::parse`
/// already accepts both spellings (a mid-migration read, or a row synced from
/// an unmigrated device, must never render as "unknown"), so this is a
/// convenience that makes the ledger speak one vocabulary again, not a
/// correctness requirement — nothing breaks if it is never run, and nothing
/// but this UPDATE ever needs to know the old words existed.
///
/// Reuses `State::parse` / `State::as_str` as the ONLY mapping table. A second,
/// hand-written old-word -> new-word list here would be the exact drift this
/// design exists to prevent: the day someone adds a state and forgets to
/// update a duplicate table, repair silently stops covering it.
fn rename_state_vocabulary(conn: &rusqlite::Connection, write: bool) -> Result<usize> {
    let mut stmt = conn.prepare("SELECT DISTINCT state FROM check_results")?;
    let stored: Vec<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;

    let mut changed = 0usize;
    for old in stored {
        let Some(state) = crag_core::State::parse(&old) else {
            continue;
        };
        let new = state.as_str();
        if new == old {
            continue;
        }
        let n: usize = conn.query_row(
            "SELECT COUNT(*) FROM check_results WHERE state = ?1",
            [&old],
            |r| r.get(0),
        )?;
        println!("  {old:<20} -> {new:<12} ({n} row(s))");
        if write {
            conn.execute(
                "UPDATE check_results SET state = ?1 WHERE state = ?2",
                rusqlite::params![new, old],
            )?;
        }
        changed += n;
    }
    Ok(changed)
}

/// Rejoin the histories of lanes that are one vantage under several names.
///
/// A lane is keyed `(check, device, binding_desc)` and the desc is what each
/// engine generation happened to call this vantage: `migrated from v2
/// assertions substrate`, then `local`, then the checkout's real lane token.
/// Every rename minted a NEW lane beside the old one, so one checkout's answers
/// to one question were split across two and three parallel histories.
///
/// The cost is the comparison itself. On this ledger check #1 answered at
/// 08-24, six more times through 09-04 in the OTHER lane, then again at 09-05 —
/// and the 09-05 answer was compared against 08-24, skipping everything
/// between. `same` and `different` were being decided against the wrong
/// predecessor for 254 checks.
///
/// New damage is already impossible: `lane_for` reuses `binding.existing`
/// before it ever consults the desc. This is the residue.
///
/// LOSSLESS. Every result row survives with its reply, receipt, grade and
/// timestamp untouched. Only two things change, and both are corrections:
/// `seq` renumbers into true chronological order, and `state` is re-derived
/// against the predecessor that actually preceded it — through the same
/// `derive_state` the engine uses, so a repaired history is indistinguishable
/// from one that was never split.
fn merge_split_lanes(conn: &rusqlite::Connection, write: bool) -> Result<usize> {
    // Grouped by the VANTAGE, which is the device — never by the desc, since
    // the desc disagreeing with itself is the whole defect.
    let mut groups: std::collections::BTreeMap<(i64, String), Vec<(i64, String)>> =
        std::collections::BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT l.id, l.check_id, l.device_id, l.binding_desc
               FROM check_lanes l JOIN checks c ON c.id = l.check_id
              WHERE c.retired_at IS NULL
              ORDER BY l.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            ))
        })?;
        for row in rows {
            let (lane, check, device, desc) = row?;
            groups
                .entry((check, device))
                .or_default()
                .push((lane, desc));
        }
    }

    let mut merged = 0usize;
    let mut rows_moved = 0usize;
    let mut restated = 0usize;
    for ((check, _device), lanes) in groups.iter().filter(|(_, l)| l.len() > 1) {
        // The lowest id survives: it is the one `lanes_for().first()` already
        // hands to refresh and to delivery, so nothing has to learn a new id.
        let keep = lanes[0].0;
        let doomed: Vec<i64> = lanes[1..].iter().map(|(id, _)| *id).collect();

        // A checkout token is the vantage's real name; `local` and the
        // migration's label are placeholders. If the group knows the real one,
        // the survivor should carry it.
        let token = lanes
            .iter()
            .map(|(_, d)| d)
            .find(|d| is_lane_token(d))
            .cloned();

        // Every result across the whole group, in the order the world was
        // actually observed. `id` breaks ties so two answers recorded in the
        // same instant keep the order they were written in.
        let mut stmt = conn.prepare(
            "SELECT id, outcome, reply FROM check_results
              WHERE check_lane_id IN (SELECT id FROM check_lanes WHERE check_id = ?1)
              ORDER BY ran_at, id",
        )?;
        let history: Vec<(i64, String, Option<String>)> = stmt
            .query_map([check], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);

        let mut previous: Option<crag_core::PreviousResult> = None;
        let mut plan: Vec<(i64, i64, &'static str)> = Vec::new();
        for (n, (row, outcome, reply)) in history.iter().enumerate() {
            let Some(outcome) = crag_core::Outcome::parse(outcome) else {
                continue;
            };
            let state = crag_core::derive_state(outcome, reply.as_deref(), previous.as_ref());
            plan.push((*row, n as i64 + 1, state.as_str()));
            previous = Some(crag_core::PreviousResult {
                outcome,
                reply: reply.clone(),
                holds: None,
            });
        }

        if write {
            // TWO PASSES, because `seq` is UNIQUE per lane. Both lanes number
            // their own history from 1, so moving a row at a time collides the
            // moment an incoming seq lands on one the survivor already has —
            // and a half-applied merge is worse than none. The first pass
            // parks every row on a NEGATIVE seq, which no real result can
            // hold, so the space is guaranteed free; the second lays down the
            // true order.
            for (row, seq, _) in &plan {
                conn.execute(
                    "UPDATE check_results SET check_lane_id = ?1, seq = ?2 WHERE id = ?3",
                    rusqlite::params![keep, -seq, row],
                )?;
            }
            for (row, seq, state) in &plan {
                conn.execute(
                    "UPDATE check_results SET seq = ?1, state = ?2 WHERE id = ?3",
                    rusqlite::params![seq, state, row],
                )?;
            }
            for lane in &doomed {
                conn.execute("DELETE FROM check_lanes WHERE id = ?1", [lane])?;
            }
            if let Some(token) = &token {
                conn.execute(
                    "UPDATE check_lanes SET binding_desc = ?1 WHERE id = ?2",
                    rusqlite::params![token, keep],
                )?;
            }
        }
        merged += doomed.len();
        rows_moved += plan.len();
        restated += 1;
    }

    println!(
        "  {restated} check(s) had a split history — {merged} extra lane(s) folded in, \
         {rows_moved} result(s) re-sequenced"
    );
    Ok(merged)
}

/// Print, and with `write` drop, everything the ledger carries that a ledger
/// fresh from `schema::ensure` does not.
///
/// The keep set is derived by `crag_core::repair::prune`, never listed here. The drop
/// is one transaction; `VACUUM` and `integrity_check` follow it, so the space
/// actually comes back and the operator sees the file is sound.
fn prune_dead_schema(conn: &rusqlite::Connection, write: bool) -> Result<()> {
    let dead = crag_core::repair::prune::find(conn)?;
    let count = |n: Option<i64>| n.map_or_else(|| "?".to_string(), |n| n.to_string());

    for t in &dead.tables {
        println!("  table   {:<40} {:>8} row(s)", t.name, count(t.rows));
    }
    for c in &dead.columns {
        let name = format!("{}.{}", c.table, c.column);
        println!("  column  {:<40} {:>8} filled", name, count(c.filled));
    }
    for (kind, list) in [
        ("index", &dead.indexes),
        ("trigger", &dead.triggers),
        ("view", &dead.views),
    ] {
        for o in list {
            println!("  {kind:<7} {:<40} on {}", o.name, o.table);
        }
    }
    for i in &dead.incomplete {
        println!(
            "  left alone: {} lacks {} — `ensure` adds it; nothing on it is pruned until then",
            i.table,
            i.missing.join(", ")
        );
    }

    let rows: i64 = dead.tables.iter().filter_map(|t| t.rows).sum();
    println!(
        "  {} table(s) holding {rows} row(s), {} column(s), {} index(es), {} trigger(s), {} view(s)",
        dead.tables.len(),
        dead.columns.len(),
        dead.indexes.len(),
        dead.triggers.len(),
        dead.views.len()
    );

    if write && !dead.is_empty() {
        crag_core::repair::prune::apply(conn, &dead)?;
        println!("  dropped; compacting");
        let integrity = crag_core::repair::prune::compact(conn)?;
        println!("  integrity_check: {integrity}");
        if integrity != "ok" {
            bail!("integrity_check did not return ok after pruning: {integrity}");
        }
    }
    Ok(())
}

/// A minted checkout token: 32 lowercase hex characters, and nothing else.
///
/// The labels it has to be told apart from are prose (`local`, `migrated from
/// v2 assertions substrate`), so the test is deliberately narrow — a desc that
/// is merely plausible is not a vantage's name.
fn is_lane_token(desc: &str) -> bool {
    desc.len() == 32
        && desc
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Recompute every stored fingerprint and report where it disagrees with the
/// one the ledger holds.
///
/// `proposition_fp` names the question and `substrate_fp` names what the answer
/// rests on, and the gate that decides when a check is asked again compares
/// against the stored values. A fingerprint computed differently from the one
/// stored detaches a check from its own history, so this compares against the
/// ledger rather than against itself.
fn fingerprint(argv: &[String]) -> Result<()> {
    let args = parse_args(argv)?;
    let store = Store::open_readonly(&args.db)?;
    let roots = DeviceRoots::load(default_roots_file(&args.db).as_deref());
    let resolve = |p: &str| roots.resolve(&store, p);

    let (mut prop_ok, mut prop_bad) = (0usize, 0usize);
    let (mut sub_ok, mut sub_bad, mut sub_absent) = (0usize, 0usize, 0usize);
    let mut samples: Vec<String> = Vec::new();

    for check in store.live_checks()? {
        if crag_core::proposition_fp(&check.asks) == check.proposition_fp {
            prop_ok += 1;
        } else {
            prop_bad += 1;
            if samples.len() < 5 {
                samples.push(format!(
                    "  #{} proposition\n    stored {}\n    rust   {}\n    asks   {}",
                    check.id,
                    check.proposition_fp,
                    crag_core::proposition_fp(&check.asks),
                    check.asks.chars().take(70).collect::<String>()
                ));
            }
        }

        // Only the file-shaped kinds have a fingerprint this engine derives the
        // same way; the rest are checked when their authoring lands.
        if !matches!(check.kind, Kind::FileContains | Kind::ConfigKey) {
            continue;
        }
        let Some(stored) = check.substrate_fp.as_deref() else {
            sub_absent += 1;
            continue;
        };
        let Some(path) = check.spec.str("path") else {
            sub_absent += 1;
            continue;
        };
        let computed = crag_core::file_substrate_fp(path, &check.spec, &resolve);
        if computed == stored {
            sub_ok += 1;
        } else {
            sub_bad += 1;
            if samples.len() < 10 {
                samples.push(format!(
                    "  #{} substrate\n    stored {stored}\n    rust   {computed}",
                    check.id
                ));
            }
        }
    }

    println!("proposition_fp  {prop_ok} match, {prop_bad} differ");
    println!("substrate_fp    {sub_ok} match, {sub_bad} differ, {sub_absent} not comparable");
    for s in &samples {
        println!("{s}");
    }
    Ok(())
}

/// A person accepts checks — THE-LOOP §3: "trust is raised by corroboration
/// or by a person accepting." `session` and `judged` checks have no other
/// way in (§5).
///
/// An operator command and never an MCP tool: a person's act must not come
/// through the agent's tool surface, where the agent would accept its own
/// checks — the same reason `witnessed` is stamped by the harness and never
/// claimed by the caller.
///
/// Writes `checks.trust` and one `corroborations` row per check; it appends
/// nothing to any lane, so it is safe beside a running daemon.
fn accept(argv: &[String]) -> Result<()> {
    let db = flag(argv, "--db")
        .map(PathBuf::from)
        .unwrap_or_else(default_db);
    let file = flag(argv, "--file").map(PathBuf::from);
    let project = flag(argv, "--project");
    let dry_run = argv.iter().any(|a| a == "--dry-run");

    let mut ids: Vec<i64> = Vec::new();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" | "--file" | "--project" => {
                it.next();
            }
            "--dry-run" => {}
            other if other.starts_with("--") => bail!("unknown flag {other:?}"),
            raw => ids.push(
                raw.parse()
                    .map_err(|_| anyhow::anyhow!("{raw:?} is not a check id"))?,
            ),
        }
    }
    if ids.is_empty() && file.is_none() {
        bail!("nothing to accept: give check ids, or --file <instruction file>");
    }
    if !ids.is_empty() && file.is_some() {
        bail!("give check ids or --file, not both");
    }

    let conn = rusqlite::Connection::open(&db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;

    if let Some(file) = file {
        let store = Store::open_readonly(&db)?;
        let roots = DeviceRoots::load(default_roots_file(&db).as_deref());
        let (project, path) = locate_instruction_file(&file, project, &store, &roots)?;
        let Some(checks) = checks_stated_in(&store, &project, &path)? else {
            bail!(
                "{path} in project {project} has no note in {}: it has not been scanned",
                db.display()
            );
        };
        let unproven: Vec<_> = checks
            .into_iter()
            .filter(|c| c.trust != "trusted")
            .collect();
        println!("{path} ({project}) · {} unproven check(s)", unproven.len());
        for c in &unproven {
            println!("  #{:<5} {:<14} {}", c.id, c.kind.as_str(), c.asks);
        }
        if dry_run {
            println!("dry run: nothing written");
            return Ok(());
        }
        ids = unproven.iter().map(|c| c.id).collect();
    }

    let mut accepted = 0usize;
    for id in ids {
        match crag_core::instruction::corroborate::accept(&conn, id)? {
            crag_core::instruction::corroborate::Acceptance::Accepted { at } => {
                accepted += 1;
                println!("#{id:<5} accepted — trusted by acceptance on {}", &at[..10]);
            }
            crag_core::instruction::corroborate::Acceptance::NoSuchCheck => {
                println!("#{id:<5} refused — no check has this id");
            }
            crag_core::instruction::corroborate::Acceptance::Retired { at } => {
                println!(
                    "#{id:<5} refused — retired on {}, no longer asked",
                    &at[..at.len().min(10)]
                );
            }
        }
    }
    eprintln!("accepted {accepted} check(s) in {}", db.display());
    Ok(())
}

/// The live checks an instruction file states, by the (project, repo-relative
/// path) its repo source is keyed on ([`crag_core::source::find_repo`]);
/// `None` when no source stands for that file. Only checks that hold a site
/// in the file count: a check on the source with no site is not stated
/// anywhere in it.
fn checks_stated_in(
    store: &Store,
    project: &str,
    path: &str,
) -> Result<Option<Vec<crag_core::store::Check>>> {
    let Some(source) = crag_core::source::find_repo(store.conn(), project, path) else {
        return Ok(None);
    };
    let sited: std::collections::HashSet<i64> =
        crag_core::instruction::site::sites_for_source(store.conn(), source)?
            .into_iter()
            .map(|s| s.check_id)
            .collect();
    Ok(Some(
        store
            .live_checks_for(source)?
            .into_iter()
            .filter(|c| sited.contains(&c.id))
            .collect(),
    ))
}

/// `(project, repo-relative path)` for an instruction file named on the
/// command line.
///
/// With `--project`, a relative path is taken as already repo-relative and
/// an absolute one is made relative to the project's root on this device.
/// Without it, the file's own repository names the project — the same
/// resolution the hooks use — and the path is made relative to that root.
fn locate_instruction_file(
    file: &Path,
    project: Option<String>,
    store: &Store,
    roots: &DeviceRoots,
) -> Result<(String, String)> {
    // Both sides in one spelling: Windows' `canonicalize` adds a verbatim
    // prefix only to a path that exists.
    let plain = |p: &Path| -> PathBuf {
        let c = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        PathBuf::from(crag_core::identity::strip_verbatim(&c.to_string_lossy()))
    };
    let relative = |root: &Path, abs: &Path| -> Result<String> {
        let (abs, root) = (plain(abs), plain(root));
        let rel = abs
            .strip_prefix(&root)
            .map_err(|_| anyhow::anyhow!("{} is not inside {}", abs.display(), root.display()))?;
        Ok(crag_core::paths::slash(rel))
    };
    if let Some(project) = project {
        if file.is_relative() {
            return Ok((project, crag_core::paths::slash(file)));
        }
        let Some(root) = roots.resolve(store, &project) else {
            bail!("project {project} has no root on this device");
        };
        let rel = relative(&root, file)?;
        return Ok((project, rel));
    }
    let abs = if file.is_absolute() {
        file.to_path_buf()
    } else {
        std::env::current_dir()?.join(file)
    };
    let Some(parent) = abs.parent() else {
        bail!("{} has no parent directory", abs.display());
    };
    let Some(root) = crag_core::identity::git_toplevel(parent) else {
        bail!(
            "{} is not inside a git repository; name the project with --project",
            abs.display()
        );
    };
    let Some(project) = hook::project_at(&root, store, roots) else {
        bail!(
            "{} is not a registered project; name it with --project",
            root.display()
        );
    };
    let rel = relative(&root, &abs)?;
    Ok((project, rel))
}

/// Ask every readable check and APPEND what came back.
///
/// The write path. Refuses to open the ledger the live daemon is serving:
/// two engines appending to one lane would interleave sequence numbers from
/// two different ideas of what the previous reply was, and the comparison
/// that makes this whole system work is `reply[n]` against `reply[n-1]` in
/// one lane. With a daemon running, it is the daemon that asks.
fn refresh(argv: &[String]) -> Result<()> {
    let args = parse_args(argv)?;
    let mut limit = usize::MAX;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == "--limit" {
            limit = it.next().and_then(|n| n.parse().ok()).unwrap_or(usize::MAX);
        }
    }

    let canonical = args.db.canonicalize().unwrap_or_else(|_| args.db.clone());
    if is_the_live_ledger(&canonical)? {
        bail!(
            "{} is being served by the daemon on 127.0.0.1:8786.\n\
             Two engines appending to one lane interleave sequence numbers and \
             break the only comparison that matters.\n\
             Copy it first, or stop the daemon.",
            canonical.display()
        );
    }

    let store = Store::open_readonly(&args.db)?;
    let roots_file = args.roots.clone().or_else(|| default_roots_file(&args.db));
    let resolver = crag_core::CachedRoots::new(&store, DeviceRoots::load(roots_file.as_deref()));

    let checks: Vec<_> = store
        .live_checks()?
        .into_iter()
        .filter(|c| c.kind.is_readable() && args.kind.is_none_or(|k| k == c.kind))
        .take(limit)
        .collect();

    // The reader borrows the read-only handle; the writer needs its own.
    let conn = rusqlite::Connection::open(&args.db)?;
    conn.busy_timeout(std::time::Duration::from_secs(30))?;
    let device = crag_core::device_id(&args.db);

    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    let mut written = 0usize;
    // An operator at a terminal: a harness name and no session.
    let session = crag_core::Session {
        harness: Some(harness::CLI.to_string()),
        ..Default::default()
    };

    for check in &checks {
        let Some(recorded) =
            crag_core::ask_and_record(&store, &conn, &resolver, &device, check, &session)?
        else {
            continue;
        };
        *counts.entry(recorded.state.as_str()).or_default() += 1;
        written += 1;
    }

    eprintln!("appended {written} result(s) to {}", args.db.display());
    let mut summary: Vec<_> = counts.into_iter().collect();
    summary.sort();
    for (state, n) in summary {
        eprintln!("  {state:<20} {n}");
    }
    Ok(())
}

/// Whether this path is the database the running daemon has open.
///
/// Asked of the daemon itself rather than inferred from the path, because the
/// daemon is the only thing that knows for certain and a guess here is a
/// corrupted lane.
fn is_the_live_ledger(db: &Path) -> Result<bool> {
    let Ok(resp) = ureq::get("http://127.0.0.1:8786/health")
        .timeout(std::time::Duration::from_millis(600))
        .call()
    else {
        return Ok(false); // No daemon answering: nothing to collide with.
    };
    let Ok(body) = resp.into_string() else {
        return Ok(false);
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Ok(false);
    };
    let Some(live) = v.get("db_path").and_then(|p| p.as_str()) else {
        return Ok(false);
    };
    let live = std::path::Path::new(live);
    let live = live.canonicalize().unwrap_or_else(|_| live.to_path_buf());
    Ok(live == db)
}

/// Session start: what moved since this checkout last looked, and which
/// questions might care.
///
/// The watermark is keyed by LANE — the opaque token minted for this checkout —
/// never by project or path, because two worktrees of one project can be
/// checked out at different revisions and each has its own "since when". A
/// renamed directory keeps its watermark exactly as it keeps its lane.
///
/// This reads and reports and never advances the watermark: advancing it is
/// the daemon's, through `/reconcile`, which a session-start hook drives. This
/// command shows what that reconciliation would select.
fn reconcile(argv: &[String]) -> Result<()> {
    let mut db = None;
    let mut project = None;
    let mut json = false;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--db" => db = it.next().map(PathBuf::from),
            "--project" => project = it.next().cloned(),
            "--json" => json = true,
            other => bail!("unknown flag {other:?}"),
        }
    }
    let Some(db) = db else {
        bail!("--db <path to engine.db> is required")
    };
    let Some(project) = project else {
        bail!("--project <slug> is required")
    };

    let store = Store::open_readonly(&db)?;
    let roots = DeviceRoots::load(default_roots_file(&db).as_deref());

    // A project with no root on this device produces no feed — silently, never
    // an error. A repo you do not have can never make a claim false here.
    let Some(root) = roots.resolve(&store, &project) else {
        if json {
            println!("{}", serde_json::json!({"project": project, "feed": null}));
        } else {
            println!("{project}: no root on this device — no feed");
        }
        return Ok(());
    };

    let lane = crag_core::lane_binding(Some(&root));
    let watermark = store.watermark(&lane)?;
    let since = watermark.as_ref().map(|w| w.commit.clone());
    let (changed, head) = crag_core::changed_since(&root, since.as_deref());

    let Some(head) = head else {
        if !json {
            println!(
                "{project}: {} is not a reachable git repo here",
                root.display()
            );
        }
        return Ok(());
    };

    let anchor = crag_core::anchor_for(&root);
    let changeset = ChangeSet::new(&root, &changed, anchor, Some(project.clone()));

    let mut selected: Vec<(i64, String, &'static str)> = Vec::new();
    for check in store.live_checks()? {
        let check_project = check.spec.project().map(str::to_string);
        let picked = if crag_core::identity::trigger::fingerprint_is_surface(check.kind) {
            check
                .substrate_fp
                .as_deref()
                .map(crag_core::parse_surface)
                .is_some_and(|s| changeset.selects(&s, check_project.as_deref()))
        } else if check.kind == Kind::GitHistory {
            changeset.repo_check_selects(&check.reads)
        } else {
            false
        };
        if picked {
            selected.push((check.id, check.label.clone(), check.kind.as_str()));
        }
    }

    if json {
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "project": project,
                "lane": lane,
                "since": since,
                "head": head,
                "files_moved": changed.len(),
                "selected": selected.iter().map(|(id, label, kind)| {
                    serde_json::json!({"check_id": id, "label": label, "kind": kind})
                }).collect::<Vec<_>>(),
            }))?
        );
    } else {
        println!("project   {project}");
        println!("lane      {lane}");
        println!("since     {}", since.as_deref().unwrap_or("(first look)"));
        println!("head      {head}");
        println!("moved     {} file(s)", changed.len());
        println!("selected  {} check(s) that might care", selected.len());
        for (id, label, kind) in selected.iter().take(25) {
            let label: String = label.chars().take(70).collect();
            println!("          #{id:<5} {kind:<14} {label}");
        }
    }
    Ok(())
}

/// Everything the ledger supports handing over, refreshed first.
///
/// REFRESH-ON-DELIVERY IS AN INVARIANT, not an optimisation, and skipping it
/// does not merely serve stale answers — it manufactures occasions that are
/// false. Measured here: deriving over stored history alone reported 317 checks
/// as having never once had a vantage, and 246 of those answered immediately
/// when asked. Their history was frozen before a repair that fixed them, so
/// every attempt on record was out of reach while the world had moved on. A
/// view over a history nobody refreshed is a claim about the past wearing the
/// present tense.
///
/// Local reads — a file, a config, git, this device's own loopback — refresh
/// here, every time, with no floor and no batch: opening one is not expensive
/// and bothers nobody else. Reads of another host keep to their own cadence,
/// so an inbox never turns into 55 network round trips.
fn inbox(argv: &[String]) -> Result<()> {
    let args = parse_args(argv)?;
    let store = Store::open_readonly(&args.db)?;
    let roots_file = args.roots.clone().or_else(|| default_roots_file(&args.db));
    let resolver = CachedRoots {
        store: &store,
        device: DeviceRoots::load(roots_file.as_deref()),
        cache: HashMap::new().into(),
    };
    let ctx = ExecContext {
        resolve_root: &resolver,
    };

    let mut found: Vec<(i64, String, Occasion, usize)> = Vec::new();
    for check in store.live_checks()? {
        let lanes = store.lanes_for(check.id)?;

        // Before the per-lane derivations, because this one is about a check
        // that HAS no lane. A question only the agent can answer gets no lane
        // until the agent answers it, so every per-lane view is blind to it
        // exactly while it most needs handing over.
        let answered_anywhere = lanes
            .iter()
            .map(|l| store.lane_history(l.id).map(|h| h.len()).unwrap_or(0))
            .sum::<usize>();
        if let Some(occasion) = crag_core::never_answered(check.kind, answered_anywhere) {
            found.push((check.id, check.label.clone(), occasion, 0));
        }

        for lane in lanes {
            let mut history = store.lane_history(lane.id)?;

            if crag_core::spec::is_local_read(check.kind, &check.spec) {
                if let Some(result) = read::read(check.kind, &check.spec, &ctx) {
                    let previous = store.latest_result(lane.id)?;
                    let state =
                        derive_state(result.outcome, result.reply.as_deref(), previous.as_ref());
                    // Newest first, and not written: `inbox` asks nothing it
                    // records. The derivation is the one `record` applies.
                    history.insert(0, crag_core::Attempt { state });
                }
            }

            for occasion in crag_core::occasions_for_lane(&history) {
                found.push((check.id, check.label.clone(), occasion, history.len()));
            }
        }
    }

    // Longest-running first. This is an ORDERING, not a ranking: nothing is
    // hidden below a line, and the count is shown so the agent triages rather
    // than trusting crag's opinion.
    found.sort_by_key(|(_, _, occasion, _)| {
        std::cmp::Reverse(match occasion {
            Occasion::KeepsChanging { run_length } | Occasion::Changed { run_length } => {
                *run_length
            }
            Occasion::NowhereToLook { attempts } => *attempts,
            // Nothing to count: never answered, or answered and due again.
            Occasion::NeverAnswered | Occasion::Due { .. } => 0,
        })
    });

    if args.json {
        for (check_id, label, occasion, attempts) in &found {
            println!(
                "{}",
                serde_json::json!({
                    "check_id": check_id,
                    "label": label,
                    "occasion": occasion.kind(),
                    "asks": occasion.asks(),
                    "run_length": match occasion {
                        Occasion::KeepsChanging { run_length }
                        | Occasion::Changed { run_length } => Some(*run_length),
                        Occasion::NowhereToLook { .. }
                        | Occasion::NeverAnswered
                        | Occasion::Due { .. } => None,
                    },
                    "attempts": attempts,
                })
            );
        }
        return Ok(());
    }

    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for (_, _, occasion, _) in &found {
        *counts.entry(occasion.kind()).or_default() += 1;
    }

    for (check_id, label, occasion, attempts) in &found {
        let detail = match occasion {
            Occasion::KeepsChanging { run_length } => {
                format!("answered differently on each of its last {run_length} asks")
            }
            Occasion::Changed { run_length } if *run_length > 1 => {
                format!("answers differently ({run_length} in a row)")
            }
            Occasion::Changed { .. } => "answers differently".to_string(),
            Occasion::NowhereToLook { attempts } => {
                format!("nowhere to look — {attempts} attempts, every one out of reach")
            }
            Occasion::NeverAnswered => "only you can answer this, and nobody has".to_string(),
            Occasion::Due { .. } => "only you can answer this, and it is due again".to_string(),
        };
        let label: String = label.chars().take(72).collect();
        println!("  #{check_id:<5} {:<10} {label}", occasion.kind());
        println!("         {detail}  ·  {}", occasion.asks());
        let _ = attempts;
    }

    if found.is_empty() {
        eprintln!("\nnothing to hand over. Every check that answered, answered the same.");
    } else {
        let mut summary: Vec<_> = counts.into_iter().collect();
        summary.sort();
        let line: Vec<String> = summary.iter().map(|(k, n)| format!("{n} {k}")).collect();
        eprintln!("\n{}", line.join(" · "));
    }
    Ok(())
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
    let ctx = ExecContext {
        resolve_root: &resolver,
    };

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

        let Some(result) = read::read(check.kind, &check.spec, &ctx) else {
            continue;
        };

        asked += 1;
        *counts.entry(result.outcome.as_str()).or_default() += 1;

        // The state each lane WOULD record. Read-only: parity asks and
        // compares, it never writes.
        let lanes = store.lanes_for(check.id)?;
        let state = match lanes.first() {
            Some(lane) => {
                let previous = store.latest_result(lane.id)?;
                derive_state(result.outcome, result.reply.as_deref(), previous.as_ref()).as_str()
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

// ---------------------------------------------------------------------------
// Attaching to the machine
// ---------------------------------------------------------------------------

fn flag(argv: &[String], name: &str) -> Option<String> {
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
        bail!("crag's own path contains '%' ({s}) — cmd.exe would expand it; move the binary");
    }
    Ok(s)
}

/// Where the bridge looks for the engine. One machine, one daemon, one port.
const DAEMON_URL: &str = "http://127.0.0.1:8786";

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
        .map_err(|_| format!("{url} is not answering — start it with `crag daemon`"))?;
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
        "{url} is answering, but as {who} — it does not offer {}. \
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

    // crag depends on git. A directory outside a repository has no identity two
    // machines could agree on, so there is no project to attach to and init
    // refuses rather than half-attaching.
    let cwd = std::env::current_dir()?;
    match crag_core::identity::git_toplevel(&cwd) {
        Some(root) => println!("repository  {}", root.display()),
        None => bail!(
            "{} is not inside a git repository.\n\
             crag identifies a project by its repository — git's root commits are the one name \
             for it that survives a rename, a move and a clone.\n\
             Run `git init` here, or run crag init from inside a repository.",
            cwd.display()
        ),
    }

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
    let speaks = daemon_speaks_the_five_calls(DAEMON_URL);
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

    if attached == 0 {
        println!(
            "\nNo harness found under {}. crag is installed but nothing calls it yet.",
            home.display()
        );
    } else {
        println!("\nAttached to {attached} harness(es). Start a new session to pick them up.");
    }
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
                println!("  {:<12} removed {n} hook(s)", h.name());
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
    if removed == 0 {
        println!("nothing to remove");
    } else {
        println!("\nThe ledger is untouched.");
    }
    Ok(())
}

/// What each harness DECLARES, beside what is actually true on this machine.
///
/// crag lives inside products it does not control, and every way that
/// attachment can rot is silent: a renamed event leaves a valid-looking entry
/// nothing dispatches, a moved payload field leaves a hook firing into
/// nothing, a rebuilt binary leaves a command pointing at a path that is gone.
/// None of those raise an error anywhere. This is the surface that makes them
/// say so.
fn harness_cmd(argv: &[String]) -> Result<()> {
    let json_out = argv.iter().any(|a| a == "--json");
    let db = flag(argv, "--db")
        .map(PathBuf::from)
        .unwrap_or_else(default_db);
    let home = home_dir();
    let exe = own_exe().unwrap_or_default();

    // Sightings are the observed half. A ledger that does not exist yet means
    // nothing has been seen, which is a fine answer and not an error.
    let sightings =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()
            .and_then(|c| crag_core::harness::all(&c).ok())
            .unwrap_or_default();

    let reports: Vec<harness::Report> = harness::Harness::ALL
        .into_iter()
        .map(|h| harness::inspect(h, &home, &exe))
        .collect();

    if json_out {
        let out: Vec<serde_json::Value> = reports
            .iter()
            .map(|r| {
                let d = r.harness.dialect();
                serde_json::json!({
                    "harness": d.name,
                    "declared": {
                        "marker_dir": d.marker_dir,
                        "config": d.config,
                        "mcp_config": d.mcp_config,
                        "shape": format!("{:?}", d.shape),
                        "reply_at_start": format!("{:?}", d.reply_at_start),
                        "reply_elsewhere": format!("{:?}", d.reply_elsewhere),
                        "session_id_at": d.session_id_at,
                        "cwd_at": d.cwd_at,
                        "touched_at": d.touched_at,
                        "prompt_at": d.prompt_at,
                    },
                    "present": r.present,
                    "config": r.config.to_string_lossy(),
                    "config_state": match &r.config_state {
                        harness::ConfigState::Absent => "absent".to_string(),
                        harness::ConfigState::Read => "read".to_string(),
                        harness::ConfigState::Unreadable(e) => format!("unreadable: {e}"),
                    },
                    "events": r.events.iter().map(|e| {
                        let seen = crag_core::harness::find(&sightings, d.name, e.event.as_str());
                        serde_json::json!({
                            "moment": e.event.as_str(),
                            "key": e.key,
                            "entries": e.entries,
                            "command": e.command,
                            "binary_exists": e.binary_exists,
                            "is_running_binary": e.is_running_binary,
                            "seen": seen.map(|s| s.seen).unwrap_or(0),
                            "understood": seen.map(|s| s.understood).unwrap_or(0),
                            "last_seen_at": seen.map(|s| s.last_seen_at.clone()),
                            "verdict": harness::verdict(e, seen, sightings.iter().any(|s| s.harness == d.name && s.seen > 0)).as_str(),
                        })
                    }).collect::<Vec<_>>(),
                    "mcp": r.mcp.as_ref().map(|m| serde_json::json!({
                        "path": m.path.to_string_lossy(),
                        "command": m.command,
                        "args": m.args,
                        "binary_exists": m.binary_exists,
                        "is_running_binary": m.is_running_binary,
                    })),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!("crag {} at {exe}", env!("CARGO_PKG_VERSION"));
    println!("ledger {}\n", db.display());

    let mut trouble = 0usize;
    for r in &reports {
        let d = r.harness.dialect();
        if !r.present {
            println!(
                "{}  not present ({} does not exist)\n",
                d.name, d.marker_dir
            );
            continue;
        }
        println!("{}", d.name);
        match &r.config_state {
            harness::ConfigState::Absent => {
                println!("  config      {} — not written yet", r.config.display());
            }
            harness::ConfigState::Unreadable(e) => {
                trouble += 1;
                println!("  config      {} — NOT VALID JSON: {e}", r.config.display());
                println!(
                    "              crag will not rewrite it. Fix or move it, then re-run init."
                );
            }
            harness::ConfigState::Read => println!("  config      {}", r.config.display()),
        }
        println!(
            "  shape       {:?}, replies {:?} at start / {:?} elsewhere",
            d.shape, d.reply_at_start, d.reply_elsewhere
        );

        let ever = sightings.iter().any(|s| s.harness == d.name && s.seen > 0);
        for e in &r.events {
            let seen = crag_core::harness::find(&sightings, d.name, e.event.as_str());
            let v = harness::verdict(e, seen, ever);
            if v.is_trouble() {
                trouble += 1;
            }
            // What `understood` MEANS differs by moment, so the tally says it
            // rather than printing a bare ratio the reader has to interpret.
            // post-tool fires for every tool, and only some tools touch a
            // file — a fraction there is health, not drift. Zero is drift.
            let tally = match seen {
                None => String::new(),
                Some(s) if e.event == harness::Event::PostTool => {
                    format!("{} fired, {} carried a path", s.seen, s.understood)
                }
                Some(s) if s.seen == s.understood => format!("{} fired", s.seen),
                Some(s) => format!("{} fired, {} located", s.seen, s.understood),
            };
            println!(
                "  {:<12} {:<20} {:<14} {}",
                e.event.as_str(),
                e.key.unwrap_or("—"),
                v.as_str(),
                tally
            );
            if e.entries > 1 {
                println!(
                    "               {} crag entries under this key — it will fire {} times",
                    e.entries, e.entries
                );
            }
            if let Some(c) = &e.command {
                if !e.binary_exists {
                    println!("               points at a binary that is gone: {c}");
                } else if !e.is_running_binary {
                    println!("               points at another crag: {c}");
                }
            }
        }

        if let Some(m) = &r.mcp {
            match &m.command {
                None => println!("  mcp         not registered in {}", m.path.display()),
                Some(c) if !m.binary_exists => {
                    trouble += 1;
                    println!("  mcp         registered but the binary is gone: {c}");
                }
                Some(c) if !m.is_running_binary => {
                    println!(
                        "  mcp         registered, another crag: {c} {}",
                        m.args.join(" ")
                    );
                }
                Some(_) => println!("  mcp         registered {}", m.args.join(" ")),
            }
        } else {
            println!("  mcp         no established registration shape for this harness");
        }
        println!();
    }

    // The two failures worth naming, because neither looks like a failure
    // anywhere else: the config stays valid and every hook still exits zero.
    if trouble > 0 {
        println!("{trouble} thing(s) to look at.\n");
        println!("NOT ARRIVING  the harness dispatches other moments but not this one —");
        println!("              it renamed the event out from under crag.");
        println!("PAYLOAD MOVED the moment still fires and has never once carried what");
        println!("              crag reads — the field moved, not the event.");
        println!("Both are fixed in one place: Harness::dialect in harness.rs.");
    } else {
        println!("Nothing to look at.");
    }
    Ok(())
}

/// What crag sees from here: the chain of repositories, each one's name, its
/// identity, and where it last looked.
///
/// The diagnostic for "is crag actually aware of this repo, and which project
/// does it think it is" — asked of the same code the hooks use, never a
/// re-implementation that could answer differently.
fn standing_cmd(argv: &[String]) -> Result<()> {
    let db = flag(argv, "--db")
        .map(PathBuf::from)
        .unwrap_or_else(default_db);
    let cwd = flag(argv, "--cwd")
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    let store = Store::open_readonly(&db)?;
    let roots = DeviceRoots::load(
        flag(argv, "--roots")
            .map(PathBuf::from)
            .or_else(|| {
                db.parent()
                    .map(|d| d.join(".project-roots.toml"))
                    .filter(|p| p.exists())
            })
            .as_deref(),
    );

    let incoming = crate::harness::Incoming {
        cwd: Some(cwd.clone()),
        ..Default::default()
    };
    let Some(here) = hook::standing(&incoming, &store, &roots) else {
        println!("{}", cwd.display());
        println!("  not inside a git repository — crag has nothing to say here");
        return Ok(());
    };

    println!("standing in {}", cwd.display());
    for (i, link) in here.chain.iter().enumerate() {
        let indent = "  ".repeat(i + 1);
        let name = link.project.as_deref().unwrap_or("(no project registered)");
        println!("{indent}{} [{name}]", link.root.display());
        if let Some(anchor) = crag_core::anchor_for(&link.root) {
            println!("{indent}  anchor    {anchor}");
        }
        if let Some(head) = crag_core::head_commit(&link.root) {
            println!("{indent}  head      {head}");
        }
        let lane = crag_core::lane_binding(Some(&link.root));
        match store.watermark(&lane)? {
            Some(w) => println!(
                "{indent}  last seen {} at {}",
                &w.commit[..w.commit.len().min(12)],
                w.at
            ),
            None => println!("{indent}  last seen never — first look"),
        }
        let (changed, _) = crag_core::changed_since(
            &link.root,
            store.watermark(&lane)?.map(|w| w.commit).as_deref(),
        );
        println!("{indent}  moved     {} path(s)", changed.len());
        // Repositories nested inside this one that git says moved.
        for path in changed.iter().filter(|p| p.ends_with('/')) {
            let nested = link.root.join(path.trim_end_matches('/'));
            if crag_core::identity::is_git_repo(&nested) {
                println!("{indent}  nested    {path} (its own repository)");
            }
        }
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

    fn repair_ledger(tag: &str) -> (PathBuf, rusqlite::Connection) {
        let dir = std::env::temp_dir().join(format!("crag-repair-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        (db, conn)
    }

    fn seed_check(conn: &rusqlite::Connection) -> i64 {
        let id = crag_core::save_note(conn, "story", Some("crag"), "decision", None, None).unwrap();
        crag_core::attach(
            conn,
            id,
            &crag_core::CheckDraft {
                claim: "does it still say x".into(),
                kind: Kind::FileContains,
                spec: crag_core::spec::Spec(
                    serde_json::json!({ "path": "x.txt", "pattern": "x", "project": "p" }),
                ),
                label: None,
                reads: Vec::new(),
            },
            None,
            &|_| None,
            None,
        )
        .unwrap()
    }

    fn mint_lane(conn: &rusqlite::Connection, check: i64, device: &str, desc: &str) -> i64 {
        conn.execute(
            "INSERT INTO check_lanes (check_id, device_id, binding_desc, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![check, device, desc, crag_core::store::record::utcnow_iso()],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn record(conn: &rusqlite::Connection, lane: i64, seq: i64, ran_at: &str, reply: &str) {
        conn.execute(
            "INSERT INTO check_results
                (check_lane_id, seq, outcome, reply, state, grade, ran_at)
             VALUES (?1, ?2, 'REPLY', ?3, 'first_look', 'measured', ?4)",
            rusqlite::params![lane, seq, reply, ran_at],
        )
        .unwrap();
    }

    /// The exact defect measured on the live ledger: one vantage split across
    /// two labels, with real answers interleaved in time between them, and
    /// the newest answer compared against the wrong predecessor.
    #[test]
    fn a_split_history_is_rejoined_in_true_time_order() {
        let (_db, conn) = repair_ledger("split");
        let check = seed_check(&conn);
        let old = mint_lane(
            &conn,
            check,
            "dev1",
            "migrated from v2 assertions substrate",
        );
        let new = mint_lane(&conn, check, "dev1", "local");

        record(&conn, old, 1, "2026-08-24T20:50:58Z", "A");
        record(&conn, new, 1, "2026-08-25T00:30:46Z", "A");
        record(&conn, new, 2, "2026-08-26T00:56:43Z", "A");
        record(&conn, old, 2, "2026-09-05T20:30:53Z", "B");

        merge_split_lanes(&conn, true).unwrap();

        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM check_lanes WHERE check_id = ?1",
                [check],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 1, "the split lanes become one");

        let mut stmt = conn
            .prepare(
                "SELECT seq, reply, state FROM check_results
                  WHERE check_lane_id IN (SELECT id FROM check_lanes WHERE check_id = ?1)
                  ORDER BY seq",
            )
            .unwrap();
        let rows: Vec<(i64, String, String)> = stmt
            .query_map([check], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (1, "A".into(), "first_look".into()),
                (2, "A".into(), "same".into()),
                (3, "A".into(), "same".into()),
                // Compared against the THIRD answer (same day, same reply),
                // not the FIRST (11 days earlier) -- the whole point.
                (4, "B".into(), "changed".into()),
            ]
        );
    }

    #[test]
    fn a_dry_run_changes_nothing() {
        let (_db, conn) = repair_ledger("dry");
        let check = seed_check(&conn);
        let a = mint_lane(&conn, check, "dev1", "local");
        let b = mint_lane(
            &conn,
            check,
            "dev1",
            "migrated from v2 assertions substrate",
        );
        record(&conn, a, 1, "2026-08-25T00:00:00Z", "A");
        record(&conn, b, 1, "2026-08-24T00:00:00Z", "A");

        merge_split_lanes(&conn, false).unwrap();

        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM check_lanes WHERE check_id = ?1",
                [check],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 2, "nothing merges without --write");
    }

    #[test]
    fn no_reply_is_ever_dropped() {
        let (_db, conn) = repair_ledger("lossless");
        let check = seed_check(&conn);
        let a = mint_lane(&conn, check, "dev1", "local");
        let b = mint_lane(
            &conn,
            check,
            "dev1",
            "migrated from v2 assertions substrate",
        );
        let c = mint_lane(&conn, check, "dev1", "225202b9ff0b4e7887c6eadf834e9642");
        for (i, lane) in [a, b, c].into_iter().enumerate() {
            record(
                &conn,
                lane,
                1,
                &format!("2026-08-2{i}T00:00:00Z"),
                &format!("reply-{i}"),
            );
        }

        merge_split_lanes(&conn, true).unwrap();

        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM check_results", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 3, "every reply survives the merge");

        // The real checkout token, when the group has one, replaces the
        // placeholder labels on the survivor.
        let desc: String = conn
            .query_row(
                "SELECT binding_desc FROM check_lanes WHERE check_id = ?1",
                [check],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(desc, "225202b9ff0b4e7887c6eadf834e9642");
    }

    #[test]
    fn an_unsplit_check_is_left_alone() {
        let (_db, conn) = repair_ledger("single");
        let check = seed_check(&conn);
        let lane = mint_lane(&conn, check, "dev1", "local");
        record(&conn, lane, 1, "2026-08-25T00:00:00Z", "A");

        merge_split_lanes(&conn, true).unwrap();

        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM check_lanes WHERE check_id = ?1",
                [check],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    /// A ledger with one instruction file's note holding two checks sited in
    /// the file and one check on an ordinary note, all unproven.
    fn accept_ledger(tag: &str) -> (PathBuf, i64, i64, i64) {
        let (db, conn) = repair_ledger(&format!("accept-{tag}"));
        const FILE: &str = "# Rules\nthe entry is bin/x.js\nnever write to /etc\n";
        let note = crag_core::source::find_or_create_repo(&conn, "p", "AGENTS.md").unwrap();
        let draft = |claim: &str, kind: Kind, spec: serde_json::Value| crag_core::CheckDraft {
            claim: claim.into(),
            kind,
            spec: crag_core::spec::Spec(spec),
            label: None,
            reads: Vec::new(),
        };
        let a = crag_core::attach(
            &conn,
            note,
            &draft(
                "the entry is bin/x.js",
                Kind::Path,
                serde_json::json!({ "path": "bin/x.js", "project": "p" }),
            ),
            None,
            &|_| None,
            None,
        )
        .unwrap();
        let b = crag_core::attach(
            &conn,
            note,
            &draft(
                "never write to /etc",
                Kind::Session,
                serde_json::json!({ "rule": "never", "call": { "tool": "Write", "matches": "^/etc" } }),
            ),
            None,
            &|_| None,
            None,
        )
        .unwrap();
        let section = &crag_core::instruction::section::split(FILE)[0];
        crag_core::instruction::site::restate(&conn, note, section, FILE, &[(a, 2), (b, 3)])
            .unwrap();
        let elsewhere = seed_check(&conn);
        (db, a, b, elsewhere)
    }

    fn trust_of(db: &Path, id: i64) -> String {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row("SELECT trust FROM checks WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn accepting_by_id_trusts_the_live_ones_and_refuses_the_rest() {
        let (db, a, b, _) = accept_ledger("ids");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::retire_check(&conn, b).unwrap();
        drop(conn);

        let db_s = db.to_string_lossy().to_string();
        accept(&argv(&[
            &a.to_string(),
            &b.to_string(),
            "999",
            "--db",
            &db_s,
        ]))
        .unwrap();

        assert_eq!(trust_of(&db, a), "trusted");
        assert_ne!(trust_of(&db, b), "trusted", "retired: refused, continued");
        let stored = crag_core::instruction::corroborate::stored(
            &rusqlite::Connection::open(&db).unwrap(),
            a,
        )
        .unwrap();
        assert!(stored.describe().starts_with("trusted by acceptance on 20"));
        assert_eq!(stored.outcome(), "accepted");
    }

    #[test]
    fn accepting_a_file_takes_only_the_unproven_checks_it_states() {
        let (db, a, b, elsewhere) = accept_ledger("file");
        let store = Store::open_readonly(&db).unwrap();
        let stated = checks_stated_in(&store, "p", "AGENTS.md").unwrap().unwrap();
        let mut ids: Vec<i64> = stated.iter().map(|c| c.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![a, b], "the file's checks, not every check");
        assert!(checks_stated_in(&store, "p", "CLAUDE.md")
            .unwrap()
            .is_none());
        assert!(
            checks_stated_in(&store, "q", "AGENTS.md")
                .unwrap()
                .is_none(),
            "the same path in another project is another file"
        );
        drop(store);

        let db_s = db.to_string_lossy().to_string();
        accept(&argv(&[
            "--file",
            "AGENTS.md",
            "--project",
            "p",
            "--dry-run",
            "--db",
            &db_s,
        ]))
        .unwrap();
        assert_ne!(trust_of(&db, a), "trusted", "a dry run writes nothing");

        accept(&argv(&[
            "--file",
            "AGENTS.md",
            "--project",
            "p",
            "--db",
            &db_s,
        ]))
        .unwrap();
        assert_eq!(trust_of(&db, a), "trusted");
        assert_eq!(
            trust_of(&db, b),
            "trusted",
            "a session check is trusted only this way"
        );
        assert_ne!(
            trust_of(&db, elsewhere),
            "trusted",
            "not stated in the file"
        );
    }

    #[test]
    fn accept_refuses_an_argv_that_names_nothing_or_both_things() {
        let (db, a, ..) = accept_ledger("argv");
        let db_s = db.to_string_lossy().to_string();
        assert!(accept(&argv(&["--db", &db_s])).is_err());
        assert!(accept(&argv(&[
            "--db",
            &db_s,
            "--file",
            "AGENTS.md",
            &a.to_string()
        ]))
        .is_err());
        assert!(accept(&argv(&["--db", &db_s, "not-a-number"])).is_err());
        assert_ne!(trust_of(&db, a), "trusted");
    }

    #[test]
    fn a_lane_token_is_told_apart_from_prose() {
        assert!(is_lane_token("225202b9ff0b4e7887c6eadf834e9642"));
        assert!(!is_lane_token("local"));
        assert!(!is_lane_token("migrated from v2 assertions substrate"));
        assert!(!is_lane_token("default"));
        // 32 hex-LOOKING characters is not enough on its own if it is a
        // sentence; this is a length-and-alphabet check, not a semantic one,
        // and that is fine as long as nothing crafts a lookalike label.
        assert!(!is_lane_token(""));
    }
}
