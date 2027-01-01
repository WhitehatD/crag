//! `crag status`: what this machine's crag is doing, read without the agent.
//!
//! One screen, read-only: the binary, the ledger, its size and its schema
//! version, whether crag records and what it leaves alone, whether usage counts
//! are sent, what waits to be put in its place, what the memory holds and what
//! relations agents declared on it, and per harness and moment how often the
//! hooks ran, how often they failed and how long they took. Nothing runs
//! between two calls, so there is nothing to ask but the files. Nothing here
//! writes; a ledger that cannot be opened is said, and the rest still prints.

use crate::telemetry::Here;
use anyhow::Result;
use crag_core::private_file::Guard;
use crag_core::record::{self, Install};
use crag_core::store::open;
use std::path::Path;
use std::time::Duration;

/// Print the status of this computer's ledger, written by `install`.
pub fn run(here: &Here, install: &Install) -> Result<i32> {
    print!("{}", render(here, install));
    Ok(0)
}

fn render(here: &Here, install: &Install) -> String {
    let db = here.db.as_path();
    let mut out = String::new();
    out.push_str(&format!("crag {}\n", crate::update::version()));
    out.push_str(&format!("ledger    {}\n", crag_core::paths::slash(db)));
    let folder = std::env::current_dir().unwrap_or_default();
    let rules = |broken| {
        let left_alone = crate::keep_cmd::status(&here.crag_home(), &folder, broken);
        let updates = crate::update::Here::new(here.home.clone(), here.crag_home(), db.into());
        let updates = under("updates", &crate::update::lines(&updates));
        format!(
            "{left_alone}counts    {}\n{updates}",
            crate::telemetry::line(here)
        )
    };
    if !db.exists() {
        out.push_str("          not there yet: the first session makes it\n");
        out.push_str(&rules(Some(
            "crag is not set up on this computer. `crag init` does that",
        )));
        return out;
    }
    let ledger = match open::open(db, open::Who::Hook) {
        Ok(o) => o,
        Err(e) => {
            out.push_str(&format!("          it cannot be opened: {e:#}\n"));
            out.push_str(&rules(Some("the ledger cannot be opened")));
            return out;
        }
    };
    let conn = &ledger.conn;
    let bytes = std::fs::metadata(db).map_or(0, |m| m.len());
    out.push_str(&format!(
        "          {} MB{}\n",
        bytes.div_ceil(1 << 20),
        match ledger.keeps {
            true => "",
            false => "; it can only be read, so nothing new is kept",
        }
    ));
    out.push_str(&format!("running   {}\n", at_work(conn, db)));
    let today = crag_core::usage::today();
    match crag_core::usage::unkept(&crate::crag_home(), &today) {
        0 => {}
        n => out.push_str(&format!(
            "          {} today could not be kept: the ledger was not to be written to in time\n",
            crag_core::words::plural(n as usize, "moment")
        )),
    }
    let broken = (!ledger.keeps).then_some("the ledger can only be read");
    out.push_str(&rules(broken));
    let n = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0) };
    let version = crag_core::store::schema::user_version(conn).unwrap_or(0);
    let latest = crag_core::store::schema::latest();
    out.push_str(&format!(
        "schema    v{version}{}\n",
        if ledger.ready {
            String::new()
        } else {
            format!(", v{latest} once `crag tidy` has run")
        }
    ));
    if let Some(line) = crate::moving::said(conn, db) {
        out.push_str(&format!("moving    {line}\n"));
    }
    if ledger.ready {
        out.push_str(&crate::forget_cmd::status(conn));
        out.push_str(&key_line(conn, install));
        out.push_str(&record_lines(conn, install));
        out.push_str(&shared_lines(conn));
    }

    let notes = n("SELECT COUNT(*) FROM insights
                    WHERE status = 'active' AND superseded_by IS NULL AND origin = 'ledger'");
    let replaced = n("SELECT COUNT(*) FROM insights WHERE superseded_by IS NOT NULL");
    let declared = n("SELECT COUNT(*) FROM note_refs WHERE declared_at IS NOT NULL");
    let replaces = n(
        "SELECT COUNT(*) FROM note_refs WHERE declared_at IS NOT NULL
                       AND relation = 'supersedes'",
    );
    let with_files = n("SELECT COUNT(DISTINCT note_id) FROM note_files");
    out.push_str(&format!(
        "\nmemory    {} · {} replaced · {} with declared files\n",
        crag_core::words::plural(notes as usize, "note"),
        replaced,
        with_files
    ));
    out.push_str(&format!(
        "relations {} declared by agents · {} of them replace a note\n",
        declared, replaces
    ));

    if ledger.ready {
        out.push_str(&under("pages", &[page_line(conn, &here.crag_home())]));
    }

    let asked = crate::answer::lines(&crag_core::asked::load(&crate::crag_home()));
    out.push_str(&under("asked", &asked));
    if crag_core::import::ledger::list(conn)
        .is_ok_and(|all| all.iter().any(|i| i.finished_at.is_none() && !i.leaving))
    {
        let line =
            "The old sessions are not all in. `crag import` goes on with them, if none is at \
                    it now";
        out.push_str(&under("import", &[line.to_string()]));
    }
    let first = crag_core::first::ledger::notes(conn).unwrap_or_default();
    if !first.is_empty() {
        let line = format!(
            "{}. `crag first-notes show` shows them whole, `crag first-notes undo` takes them back",
            crag_core::words::plural(first.len(), "note")
        );
        out.push_str(&under("first", &[line]));
    }

    out.push_str("\nhooks     harness      moment      runs   failed  mean   worst\n");
    let rows = crag_core::harness::all(conn).unwrap_or_default();
    let mut any = false;
    for s in rows
        .iter()
        .filter(|s| s.event == "prompt" || s.event == "post-tool")
    {
        any = true;
        let (mean, worst) = match s.elapsed_mean_ms() {
            Some(m) => (format!("{m} ms"), format!("{} ms", s.elapsed_max_ms)),
            None => ("-".into(), "-".into()),
        };
        out.push_str(&format!(
            "          {:<12} {:<11} {:>6} {:>7}  {:<6} {}\n",
            s.harness, s.event, s.seen, s.errored, mean, worst
        ));
    }
    if !any {
        out.push_str("          no hook has run yet: run `crag init`, then start a session\n");
    }

    // Per agent: what its own files say about running crag (read, not
    // guessed: crate::gates), and when crag's prompt hook last ran from it.
    let home = crate::home_dir();
    let folders = known_folders(&home);
    crate::harness::with_folders(folders, || agents(&mut out, conn, &rows, &home));
    out
}

/// Where agents keep their configuration: what this shell's variables name,
/// and what a variable it does not have named when crag was installed.
pub(crate) fn known_folders(home: &Path) -> Vec<(String, std::path::PathBuf)> {
    let mut folders = crate::harness::named_folders();
    for (var, seen) in crate::edit::moved(home) {
        if let Some(last) = seen
            .last()
            .filter(|_| folders.iter().all(|(v, _)| *v != var))
        {
            folders.push((var, last.into()));
        }
    }
    folders
}

fn agents(
    out: &mut String,
    conn: &rusqlite::Connection,
    rows: &[crag_core::harness::Sighting],
    home: &Path,
) {
    use crate::harness::Harness;
    let here: Vec<Harness> = Harness::ALL
        .into_iter()
        .filter(|h| h.is_present(home))
        .collect();
    let (with, without): (Vec<Harness>, Vec<Harness>) =
        here.into_iter().partition(|h| connected(*h, home));
    if !with.is_empty() {
        out.push_str(&format!(
            "\nagents    crag is connected to {} of the {} tools it works in. What each agent's own\n\
             \x20         settings say, and when crag last ran in it\n",
            Harness::products(&with).len(),
            Harness::products(&Harness::ALL).len(),
        ));
    }
    for h in with {
        let folders = recent_folders(conn, h.name());
        let last = rows
            .iter()
            .find(|s| s.harness == h.name() && s.event == "prompt")
            .map(|s| s.last_seen_at.clone());
        let ran = match &last {
            Some(at) => format!(
                "prompt hook last ran {}",
                at[..16.min(at.len())].replace('T', " ")
            ),
            None => "prompt hook has never run".to_string(),
        };
        let saved = last_save(conn, h.name())
            .map(|at| {
                format!(
                    ", last save through MCP {}",
                    at[..16.min(at.len())].replace('T', " ")
                )
            })
            .unwrap_or_default();
        out.push_str(&format!("  {:<14} {ran}{saved}\n", h.name()));
        // Which programs those are: crag's names for the two of one maker are
        // older than what it calls them now.
        let old = h.legacy();
        let mut which = Vec::new();
        match h {
            Harness::Cursor if crate::gates::has_the_app(home) => which.push(h.title()),
            Harness::Cursor if old.is_none() => which.push(
                "no program that reads ~/.cursor was found. crag is in there for when one is back."
                    .into(),
            ),
            Harness::GrokBuild if old.is_none() => which.push(h.title()),
            _ => {}
        }
        which.extend(old.iter().flat_map(legacy_lines));
        for line in which {
            out.push_str(&format!("  {:<14}     {line}\n", ""));
        }
        let mut found = crate::gates::check(h.name(), home, &folders);
        if h == Harness::OpenCode && last.is_none() {
            let version = crate::gates::opencode_version();
            plugin_never_ran(&mut found, version, !saved.is_empty());
        }
        for f in found {
            out.push_str(&format!(
                "  {:<14} {} {}\n",
                "",
                if f.ok { "ok " } else { "!! " },
                f.line
            ));
        }
    }
    if !without.is_empty() {
        let names: Vec<String> = without
            .iter()
            .map(|h| format!("{} ({})", h.title(), h.name()))
            .collect();
        out.push_str(&format!(
            "\nnot connected to {}\n          `crag init` connects every agent it finds, `crag init --agent <name>` one\n",
            names.join(", ")
        ));
    }
}

/// What a person is told of a program its maker calls legacy, which is here.
pub(crate) fn legacy_lines(old: &crate::harness::Legacy) -> [String; 2] {
    let next = crate::harness::Harness::GrokBuild.dialect().display;
    [
        format!(
            "{} ({}) is here. Its maker calls it legacy. crag works in it.",
            old.name, old.command
        ),
        format!(
            "Once {next} has replaced it (`{}`), run `crag init` again.",
            old.update
        ),
    ]
}

/// Why OpenCode has not run crag's plugin yet, when that can be told: its
/// file being there does not say it loaded. A release that cannot run it is
/// given no plugin, so that is said instead of a plugin that is missing.
fn plugin_never_ran(
    found: &mut Vec<crate::gates::Finding>,
    version: Option<(u64, u64, u64)>,
    saved: bool,
) {
    let line = match version.filter(|v| *v < crate::gates::OPENCODE_SINCE) {
        Some((x, y, z)) => {
            let (a, b, c) = crate::gates::OPENCODE_SINCE;
            found.retain(|f| f.code != "hook_missing");
            format!("OpenCode {x}.{y}.{z} cannot run crag's plugin: update it to {a}.{b}.{c} or later and run `crag init` again")
        }
        None if saved && found.iter().all(|f| f.code != "hook_missing") => {
            "crag's plugin is in place and has never run, though this agent has saved a note: OpenCode's log says why".into()
        }
        None => return,
    };
    found.retain(|f| !f.ok);
    found.push(crate::gates::Finding {
        ok: false,
        code: "hook_off",
        line,
    });
}

/// The key the ledger signs with, and what a person should know about it.
/// Nothing for a ledger that has not needed one.
fn key_line(conn: &rusqlite::Connection, install: &Install) -> String {
    let key = match install.seen(conn) {
        Ok(Some(key)) => key,
        Ok(None) if install.key_file.is_none() && install.given.is_none() => {
            return "key       none, and none is made in the folder crag was started in: \
                    name a ledger with --db or CRAG_DB\n"
                .into();
        }
        Ok(None) => return String::new(),
        Err(why) => return format!("key       nothing is signed: {why:#}\n"),
    };
    let personal = crag_core::cores::id_of(conn, crag_core::cores::PERSONAL);
    let mut out = format!(
        "key       {}{} signs for this ledger{}\n",
        key.key,
        if key.file.is_none() {
            ", from CRAG_WRITER_KEY,"
        } else {
            ""
        },
        match personal {
            Ok(Some(id)) => format!(", whose core personal is {}", id.short()),
            _ => String::new(),
        }
    );
    if let Some(file) = &key.file {
        let file = crag_core::paths::slash(file);
        if key.was_open {
            out.push_str(&format!(
                "          other accounts could read {file} until now\n"
            ));
        }
        if key.guard == Guard::Folder {
            out.push_str(&format!(
                "          {file} is only as private as its folder\n"
            ));
        }
    }
    out
}

/// The notes that are not signed, and the keys of this ledger that were used
/// twice. Nothing when there are none.
fn record_lines(conn: &rusqlite::Connection, install: &Install) -> String {
    let mut lines = match record::unsigned(conn, install, None) {
        Ok(unsigned) => crate::core_cmd::unsigned_lines(&unsigned),
        Err(why) => vec![format!("cannot be read: {why:#}")],
    };
    for (core, twice) in record::own_keys_used_twice(conn).unwrap_or_default() {
        let what = crate::core_cmd::twice_text(&twice);
        lines.push(format!("{core}: {what}"));
    }
    match record::changed_notes(conn, 5) {
        Ok(changed) if !changed.is_empty() => {
            let ids: Vec<String> = changed.iter().map(|id| format!("#{id}")).collect();
            lines.push(format!(
                "!! the words of {} were changed after they were signed, so no agent is shown \
                 them: run `crag core verify`",
                ids.join(", ")
            ));
        }
        Ok(_) => {}
        Err(why) => lines.push(format!("cannot be read: {why:#}")),
    }
    under("record", &lines)
}

/// Each core that is shared, with its server and when it last synced. Nothing
/// when there is none.
fn shared_lines(conn: &rusqlite::Connection) -> String {
    let line = |r: crate::sync::Remote| {
        let how = match r.synced_at.as_deref() {
            _ if !r.is_ready() && r.is_owner => {
                "it was not shared to the end: run `crag core share` again".into()
            }
            _ if !r.is_ready() => {
                "it was not joined to the end: run `crag core join` with the same invite again"
                    .into()
            }
            Some(at) => format!("last synced {}", crag_core::clock::local_minute(at)),
            None => "never synced to the end".into(),
        };
        let label = crag_core::words::printable(&r.label);
        let said = format!("{} through {} as {label}, {how}", r.name, r.url);
        let trouble = record::server::trouble(conn, r.core).ok().flatten();
        let trouble = trouble.map(|why| format!("  !! {}", crag_core::words::printable(&why)));
        [Some(said), trouble]
    };
    let lines = match crate::sync::remotes(conn) {
        Ok(remotes) => remotes.into_iter().flat_map(line).flatten().collect(),
        Err(why) => vec![format!("cannot be read: {why:#}")],
    };
    under("shared", &lines)
}

/// These lines, the first behind its name and the others under it.
fn under(name: &str, lines: &[String]) -> String {
    let start = |(at, line)| {
        let name = if at == 0 { name } else { "" };
        format!("{name:<10}{line}\n")
    };
    lines.iter().enumerate().map(start).collect()
}

/// The connected agents and what their own settings say, as a report sends
/// it: `{agent: {blocked: {code: count}}}`.
pub(crate) fn agent_checks(conn: &rusqlite::Connection, home: &Path) -> serde_json::Value {
    crate::harness::with_folders(known_folders(home), || {
        let agents: Vec<(&str, Vec<String>)> = crate::harness::Harness::ALL
            .into_iter()
            .filter(|h| h.is_present(home) && connected(*h, home))
            .map(|h| (h.name(), recent_folders(conn, h.name())))
            .collect();
        crate::gates::report(home, &agents)
    })
}

/// Whether crag is in `h`'s configuration: its hooks, or its server alone.
pub(crate) fn connected(h: crate::harness::Harness, home: &Path) -> bool {
    let holds = |path: std::path::PathBuf, what: &str| {
        std::fs::read_to_string(path).is_ok_and(|t| t.contains("crag") && t.contains(what))
    };
    // `crag hook prompt`, and `"mcp"` as an argument of its own.
    holds(h.config_path(home), " hook ")
        || h.mcp_config_path(home).is_some_and(|p| holds(p, "\"mcp\""))
}

/// When `harness` last saved a note through crag's MCP server: proof the
/// agent loaded and may call it. MCP clients name themselves; Codex's says
/// codex-mcp-client.
fn last_save(conn: &rusqlite::Connection, harness: &str) -> Option<String> {
    conn.query_row(
        "SELECT max(at) FROM save_attempts WHERE harness = ?1 OR harness LIKE ?1 || '-%'",
        [harness],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

/// The working folders crag saw `harness` in over the last 14 days, most
/// recent first, at most five: where per-folder trust matters.
fn recent_folders(conn: &rusqlite::Connection, harness: &str) -> Vec<String> {
    let since = crag_core::store::stamp::utc_iso_days_ago(14);
    crag_core::observe::folders_of(conn, harness, &since, 5).unwrap_or_default()
}

/// What runs on this machine: nothing between two calls, but for `crag tidy` now
/// and then. When it last did, what went wrong, and what waits for it.
fn at_work(conn: &rusqlite::Connection, db: &Path) -> String {
    let (now, failure) = crate::tidy::last_failure(db);
    if now {
        return "`crag tidy`, at low priority; nothing else between calls".into();
    }
    let mut said = String::from("nothing between calls");
    match crate::tidy::since_last(db) {
        Some(ago) => said.push_str(&format!("; tidied {} ago", ago_words(ago))),
        None => said.push_str("; never tidied yet"),
    }
    let unread = crag_core::index::notes::unread_count(conn).unwrap_or(0);
    if unread > 0 {
        said.push_str(&format!(
            "; the encoder has yet to read {}",
            crag_core::words::plural(unread as usize, "note")
        ));
    }
    let unmeant = crag_core::index::meant::left(conn).unwrap_or(0);
    if unread == 0 && unmeant > 0 {
        let notes = crag_core::words::plural(unmeant, "note");
        said.push_str(&format!("; what {notes} mean has yet to be read"));
    }
    if !failure.is_empty() {
        said.push_str(&format!("\n          {failure}"));
    }
    said
}

/// How many pages of how many projects a prompt is held against, and what waits.
pub(crate) fn page_line(conn: &rusqlite::Connection, crag_home: &Path) -> String {
    use crag_core::words::{grouped, plural};
    if crag_core::pages::are_off(crag_home) {
        return "turned off. `crag resume pages` turns them on".into();
    }
    let all = match crag_core::pages::counts(conn) {
        Ok(all) => all,
        Err(why) => return format!("cannot be read: {why:#}"),
    };
    if all.pages == 0 {
        return "none yet: those of a project are read after somebody asked something there".into();
    }
    let mut said = format!(
        "{} of {}",
        plural(all.pages, "page"),
        plural(all.projects, "project")
    );
    if all.waiting > 0 {
        said += &format!(" · {} yet to be read", grouped(all.waiting));
    }
    if all.left_out > 0 {
        said += &format!(" · {} left out, over the limit", grouped(all.left_out));
    }
    said
}

fn ago_words(ago: Duration) -> String {
    match ago.as_secs() {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s if s < 172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ledger_is_told_of_without_asking_any_process() {
        let dir = std::env::temp_dir().join(format!("crag-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("engine.db");
        assert!(render(
            &Here::of(db.parent().unwrap().to_path_buf(), db.clone()),
            &Install::default()
        )
        .contains("not there yet"));
        assert!(!db.exists(), "looking makes nothing");
        let o = open::open(&db, open::Who::Bridge).unwrap();
        let note = record::NewNote {
            story: "the kettle is blue",
            note_type: "decision",
            ..Default::default()
        };
        crag_core::save_note(&o.conn, &note).unwrap();
        crag_core::index::settle(&o.conn).unwrap();
        let said = render(
            &Here::of(db.parent().unwrap().to_path_buf(), db.clone()),
            &Install::default(),
        );
        assert!(
            said.contains("nothing between calls; never tidied yet; the encoder has yet to read 1"),
            "{said}"
        );
        assert!(said.contains("memory    1 note"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_line_says_how_many_pages_of_how_many_projects_there_are() {
        let shop = crate::calls::bed::Shop::new("status");
        let line = || page_line(&shop.conn(), &shop.crag_home());
        assert!(line().starts_with("none yet"), "{}", line());
        let place = crag_core::pages::Place::at(&shop.top);
        crag_core::pages::stood(&shop.conn(), &place, false).unwrap();
        shop.tidy();
        assert_eq!(line(), "3 pages of 1 project");
        let waits = "UPDATE page_text SET version = 0; UPDATE page_place SET left_out = 1200";
        shop.conn().execute_batch(waits).unwrap();
        assert_eq!(
            line(),
            "3 pages of 1 project · 3 yet to be read · 1,200 left out, over the limit"
        );
        crag_core::pages::turn(&shop.crag_home(), false).unwrap();
        assert!(line().starts_with("turned off."), "{}", line());
    }

    #[test]
    fn a_plugin_that_never_ran_is_given_one_reason() {
        let finding = |ok, code| crate::gates::Finding {
            ok,
            code,
            line: code.to_string(),
        };
        let said = |found: &[(bool, &'static str)], version, saved| {
            let mut found = found.iter().map(|(ok, c)| finding(*ok, c)).collect();
            plugin_never_ran(&mut found, version, saved);
            let lines: Vec<String> = found.into_iter().map(|f| f.line).collect();
            lines.join(" | ")
        };
        let (fine, gone) = ([(true, "ok")], [(false, "hook_missing")]);
        let old = said(&gone, Some((1, 2, 27)), true);
        assert!(old.starts_with("OpenCode 1.2.27 cannot run"), "{old}");
        assert!(!old.contains(" | "), "{old}");
        assert_eq!(said(&gone, Some((1, 19, 6)), true), "hook_missing");
        assert_eq!(said(&fine, Some((1, 19, 6)), false), "ok");
        let silent = said(&fine, Some((2, 6, 7)), true);
        assert!(silent.contains("has never run"), "{silent}");
        assert!(!silent.contains(" | "), "{silent}");
    }

    #[test]
    fn the_notes_that_are_not_signed_are_counted_and_the_ones_that_cannot_be_are_named() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        let seed = "01".repeat(32);
        let given = install(None, Some(&seed));
        assert_eq!(record_lines(&conn, &given), "");
        for story in ["one", &"x".repeat(2 << 20), "two"] {
            crag_core::save_note(
                &conn,
                &record::NewNote {
                    story,
                    project: Some("p"),
                    note_type: "decision",
                    ..Default::default()
                },
            )
            .unwrap();
        }
        conn.execute(
            "UPDATE insights SET content = CAST(x'61ff62' AS TEXT) WHERE id = 3",
            [],
        )
        .unwrap();
        assert_eq!(
            record_lines(&conn, &given),
            "record    3 notes are not signed yet\n"
        );
        let nowhere = install(None, None);
        assert_eq!(
            record_lines(&conn, &nowhere),
            "record    3 notes are not signed yet: this ledger is in the folder crag was \
             started in, and no key is made there: name a ledger with --db or CRAG_DB\n"
        );
        record::enter(&conn, &given, record::Scope::All, 10).unwrap();
        let lines = record_lines(&conn, &given);
        let lines: Vec<&str> = lines.lines().collect();
        let [long, bytes] = lines[..] else {
            panic!("{lines:?}")
        };
        assert!(long.starts_with("record    #2 cannot be signed: the words are 2097"));
        assert!(long.ends_with(" bytes; an entry of this kind holds at most 1048576"));
        assert_eq!(
            bytes,
            "          #3 cannot be signed: its story is not valid UTF-8"
        );

        // Somebody wrote other words into the file.
        let new = record::NewNote {
            story: "the port is 9131",
            project: Some("p"),
            note_type: "decision",
            ..Default::default()
        };
        let saved = record::save(&conn, &given, &new).unwrap();
        assert_eq!(record_lines(&conn, &given).lines().count(), 2);
        conn.execute_batch("DROP TRIGGER signed_note_unchanged")
            .unwrap();
        conn.execute(
            "UPDATE insights SET content = 'the port is 80' WHERE id = ?1",
            [saved.id],
        )
        .unwrap();
        let lines = record_lines(&conn, &given);
        let last = lines.lines().last().unwrap().trim_start();
        assert!(
            last.starts_with("!! the words of #4 were changed after they were signed"),
            "{lines}"
        );
        conn.execute("DELETE FROM note_origin WHERE note_id = ?1", [saved.id])
            .unwrap();

        // A key somebody else used as well.
        conn.execute("UPDATE record_writers SET elsewhere = 41", [])
            .unwrap();
        let lines = record_lines(&conn, &given);
        let last = lines.lines().last().unwrap();
        assert!(
            last.starts_with("          personal: entries from number 41 on were signed with"),
            "{last}"
        );
    }

    #[test]
    fn a_shared_core_is_shown_with_its_server_and_when_it_synced() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        assert_eq!(shared_lines(&conn), "");
        conn.execute_batch(
            "INSERT INTO cores (n, id, name, created_at) VALUES
                 (2, zeroblob(32), 'acme/a', 't'), (3, randomblob(32), 'acme/b', 't'),
                 (4, randomblob(32), 'acme/c', 't');
             INSERT INTO core_remotes (core, url, token, label, member, owner, key, synced_at)
             VALUES (2, 'https://x', 't', 'laptop', lower(hex(zeroblob(32))), 0, zeroblob(32),
                     '2026-12-22T14:02:00.000000+00:00'),
                    (3, 'https://x', 't', 'laptop', lower(hex(zeroblob(32))), 1, NULL, NULL),
                    (4, 'https://y', 't', 'ben', lower(hex(zeroblob(32))), 0, NULL, NULL);",
        )
        .unwrap();
        let at = crag_core::clock::local_minute("2026-12-22T14:02:00.000000+00:00");
        assert_eq!(
            shared_lines(&conn),
            format!(
                "shared    acme/a through https://x as laptop, last synced {at}\n\
                 \x20         acme/b through https://x as laptop, it was not shared to the end: \
                 run `crag core share` again\n\
                 \x20         acme/c through https://y as ben, it was not joined to the end: run \
                 `crag core join` with the same invite again\n"
            )
        );
        // What the last sync could not do stands under its core until one can.
        record::server::keep_trouble(&conn, 2, "1 note is here without its words").unwrap();
        let lines = shared_lines(&conn);
        let second = lines.lines().nth(1).unwrap();
        assert_eq!(second.trim_start(), "!! 1 note is here without its words");
        record::server::keep_trouble(&conn, 2, "").unwrap();
        assert!(!shared_lines(&conn).contains("!!"));
    }

    /// Where a test's own ledger is, with its key.
    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-status-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn install(key_file: Option<std::path::PathBuf>, given: Option<&str>) -> Install {
        Install {
            key_file,
            given: given.map(String::from),
            person: None,
            machine: Some("laptop".into()),
        }
    }

    #[test]
    fn the_key_of_a_ledger_is_shown_once_there_is_one_and_so_is_why_there_is_none() {
        let dir = folder("key");
        let db = dir.join("engine.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        let seed = "0101010101010101010101010101010101010101010101010101010101010101";

        let own = install(Some(record::file_of(&db)), None);
        assert_eq!(key_line(&conn, &own), "", "nothing was signed yet");
        assert!(!record::file_of(&db).exists(), "and looking makes no key");
        let nowhere = install(None, None);
        let line = key_line(&conn, &nowhere);
        assert!(line.starts_with("key       none, and none is made in the folder"));
        let given = install(None, Some(seed));
        assert_eq!(
            key_line(&conn, &given),
            "key       8a88e3dd, from CRAG_WRITER_KEY, signs for this ledger\n"
        );

        let tx = record::begin(&conn).unwrap();
        record::writer(&tx, &own, 1).unwrap();
        tx.commit().unwrap();
        let line = key_line(&conn, &own);
        let id = crag_core::cores::id_of(&conn, "personal").unwrap().unwrap();
        let ends = format!(
            " signs for this ledger, whose core personal is {}\n",
            id.short()
        );
        assert!(line.ends_with(&ends), "{line}");
        assert_eq!(line.lines().count(), 1, "{line}");
        let key = line.strip_prefix("key       ").unwrap();
        assert!(key[..8].chars().all(|c| c.is_ascii_hexdigit()), "{line}");

        // Written by hand, or by a restore: whoever can read the folder can
        // read it.
        let text = std::fs::read_to_string(record::file_of(&db)).unwrap();
        std::fs::remove_file(record::file_of(&db)).unwrap();
        std::fs::write(record::file_of(&db), &text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let open = std::fs::Permissions::from_mode(0o644);
            std::fs::set_permissions(record::file_of(&db), open).unwrap();
        }
        // In a folder of one's own Windows gives it to nobody else by itself.
        #[cfg(windows)]
        {
            let mut to_all = crag_core::start::program("icacls");
            to_all
                .arg(record::file_of(&db))
                .args(["/grant", "*S-1-1-0:R"]);
            assert!(to_all.output().unwrap().status.success());
        }
        let said = key_line(&conn, &own);
        let more = said.strip_prefix(&line).unwrap();
        assert_eq!(more.lines().count(), 1, "{more}");
        assert!(more.contains("engine.db.key"), "{more}");

        std::fs::write(record::file_of(&db), "ed25519 0101").unwrap();
        let line = key_line(&conn, &own);
        assert!(line.starts_with("key       nothing is signed: the key file "));
        assert!(line.ends_with("cannot be read: line 1 is not a key\n"));
        assert!(!line.contains("0101"), "{line}");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
