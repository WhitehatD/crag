//! What was seen and said that bears on a question, as a recall answers it.

use crate::harness;
use anyhow::Result;
use crag_core::files::disk::{Disk, There};
use crag_core::files::named;
use crag_core::index::seen::{self, Found, Row};
use crag_core::observe::Seen;
use rusqlite::Connection;
use serde_json::{json, Value};

/// How many passages of what was said one recall returns beside the notes.
pub(crate) const PASSAGES: usize = 10;

/// The most passages one recall may ask for.
pub(crate) const PASSAGES_MAX: usize = 50;

/// The most files named of one thing seen.
const FILES: usize = 3;

/// The most words of one file's name in a patch.
const NAME_WORDS: usize = 6;

/// Out of how many times as many as are wanted those of a named project are taken.
const NAMED_FROM: usize = 4;

/// What is asked of the past.
pub(crate) struct Ask<'a> {
    /// The question, with the reply it answers.
    pub(crate) asked: &'a str,
    /// The folder and the projects asked from: what was seen there ranks higher.
    pub(crate) folder: Option<&'a str>,
    pub(crate) here: &'a [String],
    /// Whether the caller named those projects itself: what was seen in them then
    /// comes before anything else, and the rest fills what is left.
    pub(crate) named: bool,
    /// The session that what is found is put in front of unasked: what was said in
    /// it is passed over, since its agent has that already.
    pub(crate) but: Option<&'a str>,
    /// The one session that is asked about.
    pub(crate) only: Option<&'a str>,
    /// How many things seen, and how many things said, are wanted.
    pub(crate) seen: usize,
    pub(crate) said: usize,
    /// The times the question names, and whether what was said is wanted whole
    /// ([`seen::Ask`]).
    pub(crate) during: &'a [(u32, u32)],
    pub(crate) whole: bool,
}

/// What of the past a recall answers with, each best first.
pub(crate) struct Past {
    /// `id`, `seen_at`, `folder`, `seen`, `tool`, `subject` and `snippet`;
    /// `files`, the whole paths of the files the call was about, when it was about
    /// any ([`files_of`]); `also`, when else the very same was seen; `since`, when
    /// the file it was read from has changed. Passages of what was said are among
    /// them, as the message or the reply each begins with.
    pub(crate) seen: Vec<Value>,
    /// `id`, `session_id`, `folder`, `project`, `first_at`, `last_at`, `text` and
    /// `part`, the up to 200 characters of it that answer; `also`, when else the
    /// very same was said.
    pub(crate) said: Vec<Value>,
}

/// Find it. Reads. What cannot be searched is said in the log and left out: the
/// notes are still an answer.
pub(crate) fn find(conn: &Connection, ask: &Ask) -> Past {
    let past = seen::Ask {
        query: ask.asked,
        folder: ask.folder,
        here: ask.here,
        but: ask.but,
        only: ask.only,
        during: ask.during,
        whole: ask.whole,
    };
    let or_none = |what: &str, found: Result<Vec<Found>>| {
        found.unwrap_or_else(|e| {
            eprintln!("crag: searching what was {what}: {e:#}");
            Vec::new()
        })
    };
    // An agent's own search is given one more, in the place of its own question.
    let own = ask.but.is_none() && ask.only.is_none() && ask.seen > 0;
    let most = match own && ask.named && !ask.whole {
        true => ask.seen * NAMED_FROM,
        false => ask.seen + usize::from(own),
    };
    let mut seen = or_none("seen", seen::search(conn, &past, most));
    if own {
        let (mut open, others): (Vec<Found>, Vec<Found>) = seen
            .into_iter()
            .partition(|f| is_being_answered(conn, &f.row));
        seen = others;
        if !ask.whole {
            if ask.named {
                let there =
                    |f: &Found| f.row.project.as_ref().is_some_and(|p| ask.here.contains(p));
                seen.sort_by_key(|f| !there(f));
            }
            seen.truncate(ask.seen);
            open.truncate(1);
        }
        // After all that can help, and in nobody's place: which session asks is not known
        // here, and one that ended before it answered is asked about as well.
        seen.extend(open);
    }
    // Whoever reads these cuts them for itself.
    let past = seen::Ask {
        whole: false,
        ..past
    };
    let said = or_none("said", seen::said(conn, &past, ask.said));
    let mut disk = Disk::default();
    let home = crag_core::paths::slash(crate::home_dir());
    Past {
        seen: seen
            .into_iter()
            .enumerate()
            .map(|found| {
                if ask.whole {
                    found.1
                } else {
                    best_first(found)
                }
            })
            .map(|f| row(f, &home, &mut disk))
            .collect(),
        said: said.into_iter().map(passage).collect(),
    }
}

/// Whether `row` is a prompt of the last hour that no reply followed yet. Mostly the agent
/// that searches is answering it, and then it says nothing of the past.
fn is_being_answered(conn: &Connection, row: &Row) -> bool {
    if row.seen != Seen::Message.as_str() {
        return false;
    }
    if row.session_id.is_none() {
        return false;
    }
    let is_new = conn.query_row(
        "SELECT unixepoch(?1) > unixepoch('now') - 3600",
        [&row.seen_at],
        |r| r.get(0),
    );
    is_new.unwrap_or(false) && !seen::said_after(conn, row).unwrap_or(true)
}

/// The most characters given of the best of what was seen: a whole passage of what
/// was said, or as much of a result. With less of it an agent asks again for the
/// words beside those it was given.
const BEST_CHARS: usize = 600;

/// The best of what was found is given with more around what answers. Not where all
/// is given whole.
fn best_first((n, mut f): (usize, Found)) -> Found {
    if n == 0 {
        f.part = crag_core::text::wider(&f.row.text, &f.part, BEST_CHARS);
    }
    f
}

/// One thing seen, whole, by its number: what was sent and what came back, as it
/// was kept; and `beside`, the few before and after it in its session, each as a
/// search gives it.
pub(crate) fn whole(conn: &Connection, id: i64) -> Result<Option<Value>> {
    let mut rows = seen::moment(conn, id)?;
    let Some(asked) = rows.iter().position(|r| r.id == id) else {
        return Ok(None);
    };
    let r = rows.remove(asked);
    let mut disk = Disk::default();
    let home = crag_core::paths::slash(crate::home_dir());
    let beside = rows.into_iter().map(|r| {
        let found = Found {
            part: r.text.clone(),
            until: r.seen_at.clone(),
            row: r,
            score: 0.0,
            also: Vec::new(),
        };
        row(found, &home, &mut disk)
    });
    let beside: Vec<Value> = beside.collect();
    Ok(Some(json!({
        "id": r.id,
        "seen_at": r.seen_at,
        "folder": r.folder,
        "seen": r.seen,
        "said_by": r.said_by,
        "session_id": r.session_id,
        "tool": r.tool,
        "subject": r.subject,
        "text": r.text,
        "beside": beside,
    })))
}

/// One thing seen: the record the notes were made from, and everything no note
/// was made of.
fn row(f: Found, home: &str, disk: &mut Disk) -> Value {
    let r = f.row;
    let files = files_of(&r, home, disk);
    let mut out = json!({
        "id": r.id,
        "seen_at": r.seen_at,
        "folder": r.folder,
        "seen": r.seen,
        "said_by": r.said_by,
        "tool": r.tool,
        "subject": r.subject,
        "snippet": f.part,
    });
    if !f.also.is_empty() {
        out["also"] = json!(f.also);
    }
    // A file read then may hold something else now: said from the disk and
    // git, so an old value is not taken as current.
    let read = r.tool.as_deref().filter(|t| harness::is_file_tool(t));
    if let Some(path) = read.and(files.first()) {
        // An agent that has no name for its argument kept it as it was sent.
        out["subject"] = json!(path);
        let here = disk.there(path) != There::Away;
        let since = here.then(|| crag_core::files::seen_since(path, &r.seen_at));
        if let Some(since) = since.flatten() {
            out["since"] = json!(since);
        }
    }
    if !files.is_empty() {
        out["files"] = json!(files);
    }
    out
}

/// The files a call was about, whole, in the order it names them.
///
/// For a tool that opens or changes files they are what it was given, there now
/// or not. For any other they are the first [`FILES`] of the files its command,
/// or an argument that is a path, names and that are on this machine's disk now.
fn files_of(r: &Row, home: &str, disk: &mut Disk) -> Vec<String> {
    let (Some(tool), Some(subject)) = (r.tool.as_deref(), r.subject.as_deref()) else {
        return Vec::new();
    };
    let whole = |path: &str| named::full(path, &r.folder);
    if harness::is_patch_tool(tool) {
        return patched(subject, &whole, disk);
    }
    let is_file_tool = harness::is_file_tool(tool);
    if subject.starts_with("{\"") {
        let mut files: Vec<String> = arguments(subject).iter().map(|p| whole(p)).collect();
        files.truncate(FILES);
        files.retain(|f| is_file_tool || disk.is_file(f));
        return files;
    }
    match is_file_tool {
        true => vec![whole(subject)],
        false => named::in_command(subject, &r.folder, Some(home), disk, FILES),
    }
}

/// The paths among a call's arguments, which are kept as JSON where nothing
/// shorter says what the call was about. They may have been cut short, so each is
/// looked for by its name.
fn arguments(json: &str) -> Vec<String> {
    let names = harness::path_arguments();
    let value = |name: &str| named::argument(json, name);
    names.into_iter().filter_map(value).collect()
}

/// The files of a patch. They are kept with a space between them, so a name with
/// spaces of its own is known by being there.
fn patched(subject: &str, whole: &dyn Fn(&str) -> String, disk: &mut Disk) -> Vec<String> {
    let words: Vec<&str> = subject.split(' ').filter(|w| !w.is_empty()).collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < words.len() && out.len() < FILES {
        let longest = NAME_WORDS.min(words.len() - at);
        let name = |n: usize| whole(&words[at..at + n].join(" "));
        let n = (1..=longest).find(|n| disk.is_file(&name(*n))).unwrap_or(1);
        out.push(name(n));
        at += n;
    }
    out
}

/// One passage of what was said: what no note kept is still found.
fn passage(f: Found) -> Value {
    let r = f.row;
    let mut out = json!({
        "id": r.id,
        "session_id": r.session_id,
        "folder": r.folder,
        "project": r.project,
        "first_at": r.seen_at,
        "last_at": f.until,
        "text": r.text,
        "part": f.part,
    });
    if !f.also.is_empty() {
        out["also"] = json!(f.also);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Event, Harness};
    use crag_core::paths::slash;

    /// What each agent's hook is sent when it opens a file, changes one and runs
    /// a command, as captured from it or taken from its documentation: made by
    /// `tests/install/tools.py` and, for OpenCode, by crag's own plugin. The
    /// folder it works in is written `@SHOP@`.
    const CAPTURED: &str = include_str!("captured.json");

    /// A folder as deep as a worktree of an agent is, with two files in it.
    fn shop(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!(
            "crag-past-{tag}-{}/worktrees/feature-that-has-a-long-name/packages/shop",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        for file in ["src/refunds.py", "src/two words.py"] {
            std::fs::write(dir.join(file), "TAX = 0.2\n").unwrap();
        }
        slash(dir)
    }

    fn seen(folder: &str, tool: &str, subject: &str) -> Value {
        let row = Row {
            seen_at: "2026-12-20T10:00:00+00:00".into(),
            folder: folder.into(),
            seen: "tool".into(),
            tool: Some(tool.into()),
            subject: Some(subject.into()),
            ..Default::default()
        };
        as_answered(row)
    }

    fn as_answered(row: Row) -> Value {
        let found = Found {
            row,
            part: "TAX = 0.2".into(),
            score: 1.0,
            also: Vec::new(),
            until: String::new(),
        };
        super::row(found, "/home/nobody", &mut Disk::default())
    }

    #[test]
    fn every_agents_calls_name_the_file_they_were_about() {
        let dir = shop("agents");
        let file = format!("{dir}/src/refunds.py");
        let text = CAPTURED.replace("@SHOP@", &dir);
        let captured: serde_json::Map<String, Value> = serde_json::from_str(&text).unwrap();
        let mut met = Vec::new();
        for (agent, calls) in &captured {
            let agent = agent.split(' ').next().unwrap();
            let h = Harness::parse(agent).unwrap();
            met.push(h);
            // As the hook reads it, keeps it, and a recall finds it.
            let answered = |payload: &Value| {
                let env = |name: &str| (name == "DEVIN_PROJECT_DIR").then(|| dir.clone());
                let incoming = harness::normalize_with(h, payload, &env);
                let o = crate::hook::observation_of(h, Event::PostTool, &incoming, None)?;
                Some(as_answered(Row {
                    folder: o.folder,
                    tool: o.tool,
                    subject: o.subject,
                    ..Default::default()
                }))
            };
            let edits = calls["edited"].as_array().unwrap();
            for payload in std::iter::once(&calls["opened"]).chain(edits) {
                let got = answered(payload).unwrap();
                assert_eq!(got["files"], json!([file]), "{agent}: {payload}");
                let tool = got["tool"].as_str().unwrap();
                let listed = harness::is_file_tool(tool) || harness::is_patch_tool(tool);
                assert_eq!(listed, tool != "Bash", "{agent}: {tool}");
            }
            // Its shell, by the name it has for it, given a file to print.
            let mut ran = calls["ran"].clone();
            let at = ["tool_input", "toolInput", "toolArgs"];
            let Some(at) = at.into_iter().find(|a| ran[*a].is_object()) else {
                continue;
            };
            ran[at]["command"] = json!("cd src && head -5 refunds.py gone.py");
            if h.dialect().arguments_at.is_empty() {
                // Its commands are not recorded: there is nothing to find.
                assert_eq!(answered(&ran), None, "{agent}");
                continue;
            }
            let got = answered(&ran).unwrap();
            assert_eq!(got["files"], json!([file]), "{agent}: {ran}");
        }
        for h in Harness::ALL {
            assert!(met.contains(&h), "no captured call of {}", h.name());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_call_kept_as_its_arguments_names_the_file_among_them() {
        let dir = shop("arguments");
        let file = format!("{dir}/src/refunds.py");
        let args = |v: Value| v.to_string();
        // As crag before 1.1 kept a Grok read, a search of one file, and a
        // notebook whose arguments were cut short.
        let got = seen(&dir, "read_file", &args(json!({ "target_file": file })));
        assert_eq!(
            (&got["files"], &got["subject"]),
            (&json!([file]), &json!(file))
        );
        let got = seen(
            &dir,
            "Grep",
            &args(json!({ "path": file, "pattern": "TAX" })),
        );
        assert_eq!(got["files"], json!([file]));
        let cut = r#"{"notebook_path":"/w/a.ipynb","new_source":"x… (+90 chars)"#;
        assert_eq!(
            seen("/w", "NotebookEdit", cut)["files"],
            json!(["/w/a.ipynb"])
        );
        // A folder searched is no file, and neither is a word that says `path`.
        for v in [
            json!({ "path": dir, "pattern": "TAX" }),
            json!({ "prompt": "say \"path\": \"src/refunds.py\"" }),
            json!({ "path": 7 }),
            json!({ "query": "tax" }),
        ] {
            assert!(
                seen(&dir, "Grep", &args(v.clone()))["files"].is_null(),
                "{v}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_tool_names_its_file_there_or_not_on_either_system() {
        for (folder, subject, want) in [
            ("D:/w", r"D:\w\a b\c.rs", "D:/w/a b/c.rs"),
            ("/w", "/w/a b/c.rs", "/w/a b/c.rs"),
            ("/w", "src/c.rs", "/w/src/c.rs"),
            ("/w", "//server/share/c.rs", "//server/share/c.rs"),
        ] {
            let got = seen(folder, "Read", subject);
            assert_eq!(got["files"], json!([want]), "{subject}");
            assert_eq!(got["subject"], json!(want));
        }
        assert!(seen("/w", "Bash", "npm test")["files"].is_null());
        let said = Row {
            seen: "message".into(),
            text: "see /etc/hosts".into(),
            ..Default::default()
        };
        assert!(as_answered(said)["files"].is_null());
    }

    #[test]
    fn a_patch_names_each_of_its_files() {
        let dir = shop("patch");
        let got = seen(
            &dir,
            "apply_patch",
            "src/two words.py src/new.py src/refunds.py",
        );
        let want = ["src/two words.py", "src/new.py", "src/refunds.py"];
        let want: Vec<String> = want.iter().map(|f| format!("{dir}/{f}")).collect();
        assert_eq!(got["files"], json!(want));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
