//! Every reader on a copy of its agent's own files: real ones with each word
//! replaced, laid out under a home as the agent lays them out (`fixtures/`).
//! A database is kept there as the SQL that makes it, and a compressed file
//! as its text, so what a fixture holds can be read in a diff.

use super::ledger::{self, Done};
use super::*;
use crate::observe::{Seen, OPERATOR};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// `fixtures/<agent>` as a home folder, its databases and compressed files
/// made. Removed when dropped.
struct Home(PathBuf);

impl Home {
    fn of(agent: &str, tag: &str) -> Self {
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/import/fixtures")
            .join(agent);
        let to =
            std::env::temp_dir().join(format!("crag-history-{agent}-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&to);
        std::fs::create_dir_all(&to).unwrap();
        for f in places::files(&from, 12, &|_| true) {
            let rel = f.strip_prefix(&from).unwrap();
            let at = to.join(rel);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            let text = std::fs::read_to_string(&f).unwrap();
            let name = places::name(&f).to_string();
            if let Some(db) = name.strip_suffix(".sql") {
                let conn = Connection::open(at.with_file_name(db)).unwrap();
                conn.execute_batch(&format!("BEGIN; {text} COMMIT;"))
                    .unwrap();
            } else if let Some(zst) = name.strip_suffix(".zst.txt") {
                // Two frames, as a file added to after it was compressed has.
                let (a, b) = text.split_at(text.find('\n').unwrap() + 1);
                let mut bytes = Vec::new();
                for part in [a, b] {
                    bytes.extend(ruzstd::encoding::compress_to_vec(
                        part.as_bytes(),
                        ruzstd::encoding::CompressionLevel::Fastest,
                    ));
                }
                std::fs::write(at.with_file_name(format!("{zst}.zst")), bytes).unwrap();
            } else {
                let home = crate::paths::slash(&to);
                std::fs::write(at, text.replace("@HOME@", &home)).unwrap();
            }
        }
        Home(to)
    }

    fn places(&self) -> Places {
        Places::new(&self.0, Os::Linux, [])
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn reader(agent: &str) -> &'static dyn Reader {
    *READERS.iter().find(|r| r.agent() == agent).unwrap()
}

struct Got {
    found: Found,
    entries: Vec<Entry>,
    readouts: Vec<(String, Readout)>,
}

fn all(agent: &str, at: &Places) -> Got {
    let r = reader(agent);
    let stores = Stores::look();
    let found = r.find(at, &stores);
    let mut entries = Vec::new();
    let mut readouts = Vec::new();
    for s in &found.sources {
        let got = r
            .read(at, &stores, s, &mut |e| {
                entries.push(e);
                Ok(())
            })
            .unwrap();
        readouts.push((s.id.clone(), got));
    }
    Got {
        found,
        entries,
        readouts,
    }
}

impl Got {
    fn count(&self, seen: Seen) -> usize {
        self.entries.iter().filter(|e| e.seen.seen == seen).count()
    }

    /// (messages, of them the person's, tool calls, replies)
    fn counts(&self) -> (usize, usize, usize, usize) {
        let typed = self
            .entries
            .iter()
            .filter(|e| e.seen.said_by.as_deref() == Some(OPERATOR))
            .count();
        (
            self.count(Seen::Message),
            typed,
            self.count(Seen::Tool),
            self.count(Seen::Reply),
        )
    }

    fn texts(&self, session: &str) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|e| e.seen.session_id.as_deref() == Some(session))
            .map(|e| e.seen.text.as_str())
            .collect()
    }

    fn one(&self, text: &str) -> &Entry {
        let holding = |fallback: bool| -> Vec<&Entry> {
            self.entries
                .iter()
                .filter(|e| e.fallback == fallback && e.seen.text.contains(text))
                .collect()
        };
        // A second record's own only where the first has it not.
        let first = holding(false);
        let all = if first.is_empty() {
            holding(true)
        } else {
            first
        };
        assert_eq!(all.len(), 1, "{text:?}: {all:#?}");
        all[0]
    }
}

/// What holds of every agent's history, whatever its form.
fn sound(agent: &str, got: &Got) {
    assert!(!got.entries.is_empty(), "{agent} gave nothing");
    for e in &got.entries {
        assert!(!e.key.is_empty() && !e.seen.is_empty(), "{e:?}");
        assert!(
            !e.seen.folder.is_empty() && !e.seen.folder.contains('\\'),
            "{e:?}"
        );
        assert!(
            e.seen.session_id.as_deref().is_some_and(|s| !s.is_empty()),
            "{e:?}"
        );
        assert!(
            ("2025-01-01".."2027-01-01").contains(&e.at.as_str()),
            "{agent}: a time no agent wrote: {}",
            e.at
        );
        assert_eq!(e.at.len(), "2026-01-01T00:00:00.000000+00:00".len());
        let tool = e.seen.tool.as_deref().unwrap_or_default();
        assert_eq!(e.seen.seen == Seen::Tool, !tool.is_empty(), "{e:?}");
        assert!(!tool.contains("crag"), "crag's own call: {e:?}");
    }
    for (id, r) in &got.readouts {
        assert!(!r.unknown_format(), "{id}: {r:?}");
    }
}

fn ledger() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    crate::store::schema::ensure(&conn).unwrap();
    conn
}

/// Bring in everything of `agent`, as the command does, in batches of
/// `batch`; stopped after `stop` batches when one is given.
fn bring(
    conn: &Connection,
    agent: &str,
    at: &Places,
    batch: usize,
    stop: Option<usize>,
) -> ledger::Added {
    let r = reader(agent);
    let stores = Stores::look();
    let (id, done) = ledger::begin(conn).unwrap();
    let mut total = ledger::Added::default();
    let mut sent = 0;
    for s in r.find(at, &stores).sources {
        if done.iter().any(|d| d.source == s.id && d.stamp == s.stamp) {
            continue;
        }
        let mut entries = Vec::new();
        let readout = r
            .read(at, &stores, &s, &mut |e| {
                entries.push(e);
                Ok(())
            })
            .unwrap();
        for part in entries.chunks(batch) {
            if stop == Some(sent) {
                return total;
            }
            total += ledger::add(conn, id, &s.id, part, None, &|_| None).unwrap();
            sent += 1;
        }
        if !readout.unknown_format() {
            let mark = Done::of(agent, &s, entries.len());
            ledger::add(conn, id, &s.id, &[], Some(&mark), &|_| None).unwrap();
        }
    }
    ledger::finish(conn, id).unwrap();
    total
}

/// Everything the stream holds but its row numbers.
fn stream(conn: &Connection) -> Vec<String> {
    conn.prepare(
        "SELECT seen_at || harness || session_id || folder || seen || COALESCE(tool, '')
                || COALESCE(subject, '') || text || COALESCE(said_by, '')
           FROM observations ORDER BY 1",
    )
    .unwrap()
    .query_map([], |r| r.get(0))
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

#[test]
fn every_agents_history_is_read_run_twice_and_stopped_without_a_duplicate() {
    for r in READERS {
        let agent = r.agent();
        let home = Home::of(agent, "twice");
        let at = home.places();
        let got = all(agent, &at);
        sound(agent, &got);
        assert!(got.found.sessions() > 0, "{agent}");

        let whole = ledger();
        let first = bring(&whole, agent, &at, 64, None);
        assert!(first.added > 0);
        let kept = stream(&whole);
        assert_eq!(kept.len(), first.added);
        let again = bring(&whole, agent, &at, 64, None);
        assert_eq!(again.added, 0, "{agent}: a second run adds nothing");
        assert_eq!(stream(&whole), kept);

        // Stopped after every batch there can be a stop after, and carried on.
        for stop in [0, 1, 3, 7] {
            let stopped = ledger();
            bring(&stopped, agent, &at, 5, Some(stop));
            bring(&stopped, agent, &at, 5, None);
            assert_eq!(stream(&stopped), kept, "{agent} stopped after {stop}");
            assert_eq!(ledger::list(&stopped).unwrap().len(), 1, "one import");
        }

        // And taken back, it leaves nothing.
        let id = ledger::list(&whole).unwrap().last().unwrap().id;
        while !ledger::undo(&whole, id, 100).unwrap().done {}
        assert!(stream(&whole).is_empty(), "{agent}");
    }
}

#[test]
fn nothing_is_written_into_an_agents_own_folder() {
    for r in READERS {
        let home = Home::of(r.agent(), "untouched");
        let look = |h: &Home| -> Vec<(PathBuf, String)> {
            places::files(&h.0, 12, &|_| true)
                .into_iter()
                .map(|p| {
                    let bytes = std::fs::read(&p).unwrap();
                    let d = crate::identity::author::sha256(&bytes);
                    (p, crate::identity::author::hex(&d))
                })
                .collect()
        };
        let before = look(&home);
        all(r.agent(), &home.places());
        assert_eq!(look(&home), before, "{}", r.agent());
    }
}

#[test]
fn claude_code() {
    let home = Home::of("claude-code", "read");
    let got = all("claude-code", &home.places());
    assert_eq!(got.found.sessions(), 3);
    assert_eq!(got.found.also.len(), 1, "{:?}", got.found.also);
    // A result moved to a file is read from it, whole.
    let spilled = got.one("the last line of the kettle");
    assert!(spilled.seen.text.starts_with("line 1 of the kettle"));
    assert_eq!(spilled.seen.subject.as_deref(), Some("kettle --all"));
    // Only the copy a compaction left still has this one, and it is the
    // person's, not the subagent's the copy is filed under.
    let only = got.one("only the copy still has this");
    assert_eq!(only.seen.said_by.as_deref(), Some(OPERATOR));
    // A torn line is passed over and the ones around it are not.
    let broken: usize = got.readouts.iter().map(|(_, r)| r.broken).sum();
    assert_eq!(broken, 1);
    // A subagent's file: its prompt is the parent agent's, under the
    // parent's session.
    let sub: Vec<_> = got
        .entries
        .iter()
        .filter(|e| e.seen.said_by.as_deref() == Some(SUBAGENT))
        .collect();
    assert_eq!(sub.len(), 1, "{sub:#?}");
    // The prompt log counts only for sessions with no transcript, pastes in.
    let paste = got.one("copper\nviolet");
    assert!(paste.fallback && paste.seen.text.starts_with("look at copper"));
}

#[test]
fn codex() {
    let home = Home::of("codex", "read");
    let got = all("codex", &home.places());
    // Three of its own and one from before envelopes; the subagent's thread
    // and the two copies are not counted.
    assert_eq!(got.found.sessions(), 3, "{:#?}", got.found.sources);
    assert_eq!(got.found.also.len(), 2, "{:?}", got.found.also);
    // The compressed thread, of two frames, was started by another agent.
    let asked = got.one("polish the lanterns too");
    assert_eq!(asked.seen.said_by.as_deref(), Some(SUBAGENT));
    assert!(got.texts(asked.seen.session_id.as_deref().unwrap()).len() > 3);
    // A copy whose original is gone is that agent's session; one whose
    // original is here is not read.
    let copied: Vec<_> = got.entries.iter().filter(|e| e.fallback).collect();
    assert_eq!(copied.len(), 3, "{copied:#?}");
    assert!(copied
        .iter()
        .all(|e| e.seen.harness.as_deref() == Some("claude-code")));
    let lantern = got.one("brass.txt");
    assert_eq!(lantern.seen.tool.as_deref(), Some("Bash"));
    assert_eq!(lantern.seen.subject.as_deref(), Some("ls lanterns"));
    // Shell calls of a rewritten old file have no item and are not lost.
    let old: Vec<_> = got
        .entries
        .iter()
        .filter(|e| e.at.starts_with("2025-09") && e.seen.seen == Seen::Tool)
        .collect();
    assert!(!old.is_empty());
    assert!(
        old.iter().all(|e| e.seen.tool.as_deref() == Some("Bash")),
        "{old:#?}"
    );
    // The first form: no times, no envelope, the folder in the context.
    let bare = got.one("how many kettles");
    assert_eq!(bare.seen.folder, "C:/work/shop");
    assert_eq!(
        got.one("one\ntwo").seen.subject.as_deref(),
        Some("ls kettles")
    );
}

#[test]
fn cursor() {
    let home = Home::of("cursor", "read");
    let got = all("cursor", &home.places());
    // Five of the editor, the oldest form, the command line's, a transcript;
    // the draft and the deleted one are none.
    assert_eq!(got.found.sessions(), 8, "{:#?}", got.found.sources);
    let nine = got.one("Nine candles.");
    assert_eq!(nine.seen.folder, "C:/work/candles");
    let ran = got
        .entries
        .iter()
        .find(|e| e.seen.subject.as_deref() == Some("ls candles"))
        .unwrap();
    assert_eq!(ran.seen.text, "nine");
    assert_eq!(
        ran.at, "2025-02-01T08:53:30.000000+00:00",
        "its turn's time"
    );
    // A session inside a container is in no folder of this computer.
    assert!(got
        .entries
        .iter()
        .any(|e| e.seen.folder.starts_with("vscode-remote://")));
    let boat = got.one("paint the boat");
    assert_eq!(
        (boat.seen.text.as_str(), boat.seen.folder.as_str()),
        ("paint the boat", "C:/work/boat")
    );
    assert!(boat.at.starts_with("2025-12-17"), "{}", boat.at);
    assert_eq!(got.one("painted").seen.tool.as_deref(), Some("Shell"));
    let plain = got.one("where are the lanterns");
    assert!(
        plain.fallback && plain.seen.folder == "C:/work/candles",
        "{plain:?}"
    );
    assert!(!got.entries.iter().any(|e| e.seen.text.contains("never")));
}

#[test]
fn copilot() {
    let home = Home::of("copilot", "read");
    let got = all("copilot", &home.places());
    // Two of VS Code and one of before 1.109, the command line's; a panel
    // opened and never used is none.
    assert_eq!(got.found.sessions(), 4, "{:#?}", got.found.sources);
    let birds = got.one("Heron, finch, owl.");
    assert_eq!(
        (birds.seen.seen, birds.seen.folder.as_str()),
        (Seen::Reply, NO_FOLDER)
    );
    assert!(got
        .entries
        .iter()
        .any(|e| e.seen.folder == "C:/work/garden" && e.seen.seen == Seen::Tool));
    // The log cut in two, its second half opening with copies of the first.
    let cli = got.one("It was in the harbor.");
    assert_eq!(cli.seen.folder, "C:/work/boat");
    let keys: std::collections::HashSet<_> = got.entries.iter().map(|e| &e.key).collect();
    assert_eq!(keys.len(), got.entries.len(), "an event read twice");
}

#[test]
fn gemini_cli() {
    let home = Home::of("gemini-cli", "read");
    let got = all("gemini-cli", &home.places());
    assert_eq!(got.found.sessions(), 3, "{:#?}", got.found.sources);
    // The true letters of the folder, proved by its digest.
    let tax = got.one("Add tax to the checkout page.");
    assert_eq!(tax.seen.folder, "C:/Work/shop");
    assert_eq!(tax.seen.said_by.as_deref(), Some(OPERATOR));
    assert_eq!(
        got.one("Now write hello.txt").seen.folder,
        "C:/Work/Shop App"
    );
    // Taken out of the program's view by a compression, still in the file.
    assert_eq!(got.one("Explain @notes.md").seen.text, "Explain @notes.md");
    // Taken back, and said all the same; not in the log of what was typed.
    assert_eq!(got.one("Delete everything").seen.said_by, None);
    // The first finished result, not the masked one written over it later.
    assert!(got.entries.iter().all(|e| !e.seen.text.contains("masked")));
    let cat = got
        .entries
        .iter()
        .find(|e| e.seen.subject.as_deref() == Some("cat missing.txt"));
    assert!(cat.unwrap().seen.text.contains("No such file"));
    assert_eq!(
        got.one("Find where taxes are computed")
            .seen
            .said_by
            .as_deref(),
        Some(SUBAGENT)
    );
    assert!(got.one("what is a kettle").fallback);
}

#[test]
fn devin() {
    let home = Home::of("devin", "read");
    let got = all("devin", &home.places());
    assert_eq!(got.found.sessions(), 3, "{:#?}", got.found.sources);
    assert_eq!(got.found.unread.len(), 1, "the encrypted chats are said");
    assert!(got.found.unread[0].why.contains("encrypted"));
    // What the capture's own census counts: seven typed prompts, one task
    // the agent gave a subagent.
    let db: Vec<_> = got
        .entries
        .iter()
        .filter(|e| e.seen.folder == "C:/work/boat")
        .collect();
    let by = |who: &str| {
        db.iter()
            .filter(|e| e.seen.said_by.as_deref() == Some(who))
            .count()
    };
    assert_eq!((by(OPERATOR), by(SUBAGENT)), (7, 1));
    let keys: std::collections::HashSet<_> = db.iter().map(|e| &e.key).collect();
    assert_eq!(
        keys.len(),
        db.len(),
        "a message is read once, not once per copy"
    );
}

#[test]
fn opencode() {
    let home = Home::of("opencode", "read");
    let got = all("opencode", &home.places());
    // Three of the person's and one only in the files of before 1.2; the
    // subagent's is not counted.
    assert_eq!(got.found.sessions(), 5, "{:#?}", got.found.sources);
    let recipe = got.one("water\ntea");
    assert_eq!(recipe.seen.text, "water\ntea");
    assert_eq!(recipe.seen.folder, "/home/sam/kettle");
    assert_eq!(
        got.one("read the recipe").seen.said_by.as_deref(),
        Some(OPERATOR)
    );
    assert_eq!(
        got.one("called the read tool").seen.said_by.as_deref(),
        Some("synthetic")
    );
    assert!(got
        .entries
        .iter()
        .any(|e| e.seen.said_by.as_deref() == Some(SUBAGENT)));
    let keys: std::collections::HashSet<_> = got.entries.iter().map(|e| &e.key).collect();
    assert_eq!(
        keys.len(),
        got.entries.len(),
        "a session in two forms is read once"
    );
}

#[test]
fn grok_build() {
    let home = Home::of("grok-build", "read");
    let got = all("grok-build", &home.places());
    assert_eq!(got.found.sessions(), 2);
    let (messages, typed, tools, replies) = got.counts();
    // One session of two turns; one of a turn with six calls.
    assert_eq!((messages, typed, tools, replies), (3, 3, 6, 3));
    assert!(got
        .entries
        .iter()
        .all(|e| e.seen.folder == "/home/sam/shop"));
}

#[test]
fn qwen_code() {
    let home = Home::of("qwen-code", "read");
    let got = all("qwen-code", &home.places());
    assert_eq!(got.found.sessions(), 1);
    let (messages, typed, tools, replies) = got.counts();
    assert_eq!((messages, typed, tools), (3, 1, 2), "{:#?}", got.entries);
    // Before the notice came and after it; the subagent's came back to it.
    assert_eq!(replies, 2);
}

#[test]
fn factory_droid() {
    let home = Home::of("factory-droid", "read");
    let got = all("factory-droid", &home.places());
    assert_eq!(got.found.sessions(), 1);
    let (messages, typed, tools, _) = got.counts();
    // Two prompts and the summary of a compaction; the worker's task. Three
    // calls and a command the person ran.
    assert_eq!((messages, typed, tools), (4, 2, 4), "{:#?}", got.entries);
    assert!(got
        .entries
        .iter()
        .any(|e| e.seen.tool.as_deref() == Some("bash")));
}

#[test]
fn kiro() {
    let home = Home::of("kiro", "read");
    let got = all("kiro", &home.places());
    assert_eq!(got.found.sessions(), 3);
    assert_eq!(
        got.one("The garden is").seen.text,
        "The garden is\nwatered."
    );
    let watered = got
        .entries
        .iter()
        .find(|e| e.seen.subject.as_deref() == Some("water --all"));
    assert_eq!(watered.unwrap().seen.text, "watered");
    let mown = got
        .entries
        .iter()
        .find(|e| e.seen.subject.as_deref() == Some("mow"));
    assert_eq!(mown.unwrap().seen.text, "mown");
    assert_eq!(
        got.one("The meadow is mown.").seen.folder,
        "/home/sam/meadow"
    );
    assert_eq!(
        got.one("red\nblue").seen.subject.as_deref(),
        Some("ls boats")
    );
}

#[test]
fn a_session_file_with_nothing_said_does_not_hide_the_prompts_the_log_has_of_it() {
    let dir = std::env::temp_dir().join(format!("crag-history-empty-{}", std::process::id()));
    let id = "33333333-3333-4333-8333-333333333333";
    let config = dir.join(".claude");
    std::fs::create_dir_all(config.join("projects/p")).unwrap();
    std::fs::write(
        config.join(format!("projects/p/{id}.jsonl")),
        format!(
            "{{\"type\":\"mode\",\"mode\":\"normal\",\"sessionId\":\"{id}\"}}
"
        ),
    )
    .unwrap();
    std::fs::write(
        config.join("history.jsonl"),
        format!("{{\"display\":\"typed and lost\",\"timestamp\":1790388290000,\"project\":\"/w\",\"sessionId\":\"{id}\"}}
"),
    )
    .unwrap();
    let conn = ledger();
    let got = bring(
        &conn,
        "claude-code",
        &Places::new(&dir, Os::Linux, []),
        64,
        None,
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got.added, 1);
    assert!(stream(&conn)[0].contains("typed and lost"));
}

/// Every text file of a fixture home changed by `f`.
fn change(home: &Home, f: &dyn Fn(&Path) -> Option<Vec<u8>>) {
    for p in places::files(&home.0, 12, &|_| true) {
        if let Some(bytes) = f(&p) {
            std::fs::write(&p, bytes).unwrap();
        }
    }
}

#[test]
fn damaged_files_are_passed_over_and_the_rest_is_read() {
    for r in READERS {
        let agent = r.agent();
        let home = Home::of(agent, "damaged");
        let whole = all(agent, &home.places()).entries.len();
        // Cut mid-line, with garbage before it: what every line-based store
        // looks like after a crash.
        change(&home, &|p| {
            p.extension().is_some_and(|e| e == "jsonl").then(|| {
                let mut b = std::fs::read(p).unwrap();
                b.truncate(b.len() * 3 / 4);
                b.splice(0..0, b"\0\0\0\xff\xfe{not json\n".iter().copied());
                b
            })
        });
        let got = all(agent, &home.places());
        assert!(got.entries.len() <= whole, "{agent}");
        // And files that are nothing at all.
        change(&home, &|p| {
            (p.extension().is_some_and(|e| e != "yaml")).then(|| b"\x00\x01garbage".to_vec())
        });
        let r = reader(agent);
        let stores = Stores::look();
        let found = r.find(&home.places(), &stores);
        for s in &found.sources {
            let _ = r.read(&home.places(), &stores, s, &mut |e| {
                panic!("{agent} made {e:?} out of garbage")
            });
        }
        if ["cursor", "opencode", "devin", "kiro"].contains(&agent) {
            assert!(
                !found.unread.is_empty(),
                "{agent}: a broken database is said"
            );
        }
    }
}

#[test]
fn a_form_no_reader_knows_is_told_apart_from_an_empty_one() {
    let home = Home::of("claude-code", "unknown");
    let at = home.places();
    let path = home
        .0
        .join(".claude/projects/new/11111111-1111-4111-8111-111111111111.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        "{\"v\":9,\"events\":[{\"said\":\"hello\"}]}\n{\"v\":9,\"events\":[]}\n",
    )
    .unwrap();
    let got = all("claude-code", &at);
    let (_, r) = got
        .readouts
        .iter()
        .find(|(id, _)| id.contains("11111111-1111"))
        .unwrap();
    assert!(r.unknown_format());
    // It is not marked read, so a crag that knows the form reads it later.
    let conn = ledger();
    bring(&conn, "claude-code", &at, 64, None);
    let (_, done) = ledger::begin(&conn).unwrap();
    assert!(!done.is_empty() && !done.iter().any(|d| d.source.contains("11111111-1111")));

    // A database with other tables than any version had.
    for (agent, db, says) in [
        (
            "cursor",
            ".config/Cursor/User/globalStorage/state.vscdb",
            "no table of conversations",
        ),
        (
            "opencode",
            ".local/share/opencode/opencode.db",
            "no sessions in a form",
        ),
        ("devin", ".local/share/devin/cli/sessions.db", "too old"),
    ] {
        let home = Home::of(agent, "newtables");
        let p = home.0.join(db);
        std::fs::remove_file(&p).unwrap();
        Connection::open(&p)
            .unwrap()
            .execute_batch("CREATE TABLE conversations_v9 (x)")
            .unwrap();
        let found = reader(agent).find(&home.places(), &Stores::look());
        assert!(
            found.unread.iter().any(|u| u.why.contains(says)),
            "{agent}: {:?}",
            found.unread
        );
    }
}

#[test]
fn a_huge_file_is_streamed_and_a_line_too_long_is_passed() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("crag-history-huge-{}", std::process::id()));
    let project = dir.join(".claude/projects/p");
    std::fs::create_dir_all(&project).unwrap();
    let path = project.join("22222222-2222-4222-8222-222222222222.jsonl");
    let mut f = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    let line = |i: usize, text: &str| {
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u{i}\",\"timestamp\":\"2026-10-01T10:00:00Z\",\"cwd\":\"/w\",\"origin\":{{\"kind\":\"human\"}},\"message\":{{\"content\":\"{text}\"}}}}\n"
        )
    };
    let long = "kettle ".repeat(8_000);
    for i in 0..1_000 {
        f.write_all(line(i, &long).as_bytes()).unwrap();
    }
    // One line past the limit, between two that are not.
    f.write_all(line(1_000, "before").as_bytes()).unwrap();
    f.write_all(b"{\"type\":\"user\",\"x\":\"").unwrap();
    let block = vec![b'x'; 1024 * 1024];
    for _ in 0..=lines::LINE_MAX / block.len() {
        f.write_all(&block).unwrap();
    }
    f.write_all(b"\"}\n").unwrap();
    f.write_all(line(1_001, "after").as_bytes()).unwrap();
    f.into_inner().unwrap().sync_all().unwrap();
    let got = all("claude-code", &Places::new(&dir, Os::Linux, []));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got.entries.len(), 1_002);
    assert_eq!(got.readouts[0].1.broken, 1);
    assert!(got.entries.last().unwrap().seen.text == "after");
    assert!(got.entries.iter().all(|e| e.seen.text.len() < 13_000));
}

#[test]
fn a_database_in_use_is_read_with_what_is_only_in_its_log() {
    let home = Home::of("opencode", "wal");
    let db = home.0.join(".local/share/opencode/opencode.db");
    let theirs = Connection::open(&db).unwrap();
    theirs.pragma_update(None, "journal_mode", "WAL").unwrap();
    theirs.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    theirs
        .execute_batch(
            "INSERT INTO session_v2 (id, project_id, slug, directory, title, version, time_created, time_updated)
             VALUES ('ses_new', 'global', 'x', '/w', 'x', '2.6.5', 1797900000000, 1797900000000);
             INSERT INTO session_message (id, session_id, type, seq, time_created, time_updated, data)
             VALUES ('msg_new', 'ses_new', 'user', 1, 1797900000000, 1797900000000, '{\"text\":\"only in the log\"}');",
        )
        .unwrap();
    let copies = home.0.join("crag-own-folder");
    let stores = Stores::copying_to(&copies).unwrap();
    let r = reader("opencode");
    let found = r.find(&home.places(), &stores);
    let s = found
        .sources
        .iter()
        .find(|s| s.session.as_deref() == Some("ses_new"))
        .expect("the session in the log");
    let mut said = Vec::new();
    r.read(&home.places(), &stores, s, &mut |e| {
        said.push(e.seen.text);
        Ok(())
    })
    .unwrap();
    assert_eq!(said, ["only in the log"]);
    drop(stores);
    assert!(!copies.exists(), "the copies are gone when reading is done");
}

#[test]
fn each_system_keeps_them_where_its_agents_do() {
    let home = Path::new("/h");
    let shown = |p: PathBuf| crate::paths::slash(p);
    for (os, config, local) in [
        (Os::Windows, "/h/AppData/Roaming", "/h/AppData/Local"),
        (
            Os::Mac,
            "/h/Library/Application Support",
            "/h/Library/Application Support",
        ),
        (Os::Linux, "/h/.config", "/h/.local/share"),
    ] {
        let at = Places::new(home, os, []);
        assert_eq!(shown(at.config()), config);
        assert_eq!(shown(at.local()), local);
        assert_eq!(shown(at.xdg_data()), "/h/.local/share", "on every system");
    }
    let moved = |k: &str, v: &str| (k.to_string(), v.to_string());
    let at = Places::new(
        home,
        Os::Linux,
        [
            moved("XDG_CONFIG_HOME", "/c"),
            moved("CODEX_HOME", "~/x"),
            moved("GROK_HOME", " "),
        ],
    );
    assert_eq!(shown(at.config()), "/c");
    assert_eq!(at.var_dir("CODEX_HOME").map(shown).as_deref(), Some("/h/x"));
    assert_eq!(at.var("GROK_HOME"), None, "set to nothing is not set");
}

#[test]
fn a_folder_is_read_out_of_the_address_an_editor_keeps() {
    for (uri, want) in [
        ("file:///d%3A/work/a%20b", "D:/work/a b"),
        ("file:///home/sam/shop", "/home/sam/shop"),
        ("file://server/share/x", "//server/share/x"),
        (
            "vscode-remote://ssh-remote%2Bbox/srv/x",
            "vscode-remote://ssh-remote+box/srv/x",
        ),
        ("D:\\work", "D:\\work"),
    ] {
        assert_eq!(uri_path(uri), want);
    }
}

#[test]
fn an_instant_is_read_in_every_unit_agents_write_it_in() {
    let want = Some(1_790_388_290_000_000);
    for v in [
        serde_json::json!("2026-09-26T02:04:50Z"),
        serde_json::json!(1_790_388_290),
        serde_json::json!(1_790_388_290_000_i64),
        serde_json::json!(1_790_388_290_000_000_i64),
        serde_json::json!("1790388290000"),
    ] {
        assert_eq!(when(&v), want, "{v}");
    }
    for v in [
        serde_json::json!(0),
        serde_json::json!(2_338_287.3),
        serde_json::json!(null),
    ] {
        assert_eq!(when(&v), None, "{v} is no date");
    }
}
