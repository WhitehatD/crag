//! Who wrote a message, as the harness's own record of the turn says.
//!
//! A harness puts its own turns where a person's go: a subagent handing its
//! result back, a background task finishing, a summary of a compacted
//! conversation. Their words can look like anything, so crag never reads an
//! author out of them. It reads the field the harness wrote beside the turn,
//! and where there is none it records none
//! ([`super::Observation::said_by`]).
//!
//! What a harness writes is declared, not coded: a [`Record`] says where its
//! transcripts are, which of their lines are user turns ([`Shape`]), where a
//! turn's id, text and author are in such a line, and which author value
//! means a person. One reader serves every harness, for a live prompt
//! ([`turn_author`]) and for messages recorded before ([`turns`]).

use super::OPERATOR;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// A dotted path into a JSON value: `origin.kind`, `payload.content`.
pub type At = &'static str;

/// How a harness records its conversation, so who wrote each turn can be
/// read from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    /// Where the harness keeps its transcripts, home-relative, each searched
    /// below for `*.jsonl` files of one JSON value per line.
    pub kept_in: &'static [&'static str],
    /// The prompt hook's payload fields naming the transcript being written.
    pub path_at: &'static [&'static str],
    /// The prompt hook's payload fields naming the turn being written.
    pub turn_at: &'static [&'static str],
    /// Databases the harness keeps its conversations in, read as lines too:
    /// each row a query returns is one JSON value the shapes read.
    pub stores: &'static [Store],
    /// Which session a transcript's turns belong to.
    pub session: Session,
    /// Where a line says when it was written.
    pub timestamp_at: At,
    /// The kinds of line that hold a user turn.
    pub shapes: &'static [Shape],
    /// What a line has, as JSON writes it, that says the context was folded: replaced by a
    /// summary. EMPTY where that was not seen.
    pub folded_by: &'static [&'static str],
}

/// A SQLite database a harness keeps its conversations in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Store {
    /// The database, home-relative.
    pub at: &'static str,
    /// Other databases of the harness the query reads, each attached
    /// read-only under its alias: `(alias, home-relative path)`. A store
    /// whose attached database is missing yields nothing.
    pub attach: &'static [(&'static str, &'static str)],
    /// A query returning one column, a JSON object per row, which the
    /// record's shapes read as if it were a transcript line.
    pub rows: &'static str,
    /// Where a row names its session.
    pub session_at: At,
}

/// Where a transcript names its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    /// On every line, at this path.
    EachLine(At),
    /// Once, on the first line matching `when`, at `at`.
    FirstLine {
        when: &'static [(At, &'static str)],
        at: At,
    },
}

/// One kind of transcript line that holds a user turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// The line is this kind when each path holds exactly that string.
    pub when: &'static [(At, &'static str)],
    /// Where the line names its turn, matched to the hook's `turn_at`.
    /// `None` for a line written before its turn has an id (a prompt queued
    /// while the agent works): such a line is found by its text.
    pub turn_at: Option<At>,
    pub text: Text,
    pub said: Said,
}

/// Where a user line keeps what was said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    /// A string at this path.
    Field(At),
    /// At `at`, a string, or an array of blocks whose text at `text_at` is
    /// joined by newlines; with `kind`, only blocks whose path holds that
    /// string (`("type", "text")`). A block that begins with `added` is what a hook
    /// gave the agent beside it, and nobody typed that.
    Blocks {
        at: At,
        kind: Option<(At, &'static str)>,
        text_at: At,
        added: Option<&'static str>,
    },
    /// At `at`, an array of items each said on its own: the item's text at
    /// `text_at`, and its author read ([`Said::kind_at`]) in the element of
    /// the same index of the array at `meta_at`.
    Items { at: At, text_at: At, meta_at: At },
}

/// Where a user line says who wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Said {
    /// A line where this path holds anything but `false` or nothing was
    /// written by the harness, or for another agent, and is recorded under
    /// this name. Checked first, in order.
    pub flags: &'static [(At, &'static str)],
    /// Where the author's kind is, in order: the first path the line holds
    /// a string at says it. A kind in `person` is a person, recorded as
    /// [`OPERATOR`]; any other is recorded as the harness wrote it.
    pub kind_at: &'static [At],
    pub person: &'static [&'static str],
    /// The author every line of this shape records, by what the line is: a
    /// prompt the harness's record says was pulled back before it reached
    /// the agent is a `draft`. Read before anything else.
    pub fixed: Option<&'static str>,
}

/// [`Said::fixed`] for a prompt pulled back before it reached the agent:
/// the operator's own words, not said to the agent as they stood.
pub const DRAFT: &str = "draft";

/// One user turn of a transcript.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Turn {
    pub session: String,
    /// Its turn id, for a shape that has one.
    pub turn: Option<String>,
    pub text: String,
    pub at: Option<String>,
    pub said_by: Option<String>,
}

/// How much of the end of a transcript is read for the turn just written:
/// the newest turns are at the end, and a hook runs as its turn is written.
const TAIL_BYTES: u64 = 8 * 1024 * 1024;

/// How much of it is read first for a prompt that was just sent: a harness that
/// writes the turn before its hook runs has it among the last lines.
const LAST_BYTES: u64 = 256 * 1024;

/// The value at dotted path `at` in `v`, `Null` where there is none.
fn get<'a>(v: &'a Value, at: &str) -> &'a Value {
    at.split('.').fold(v, |v, key| &v[key])
}

/// Whether every path of `when` holds exactly its string in `line`.
fn matches(line: &Value, when: &[(At, &str)]) -> bool {
    when.iter()
        .all(|(at, want)| get(line, at).as_str() == Some(*want))
}

/// Who wrote what `said` reads in `v`: a flag's name, a person, or the kind
/// as recorded. `None` where `v` records none.
fn author(v: &Value, said: &Said) -> Option<String> {
    if let Some(fixed) = said.fixed {
        return Some(fixed.to_string());
    }
    if let Some((_, name)) = said
        .flags
        .iter()
        .find(|(at, _)| !matches!(get(v, at), Value::Null | Value::Bool(false)))
    {
        return Some((*name).to_string());
    }
    let kind = said
        .kind_at
        .iter()
        .find_map(|at| get(v, at).as_str().filter(|k| !k.is_empty()))?;
    if said.person.contains(&kind) {
        Some(OPERATOR.to_string())
    } else {
        Some(kind.to_string())
    }
}

/// One user turn as a line holds it: its id, text and author.
pub type LineTurn = (Option<String>, String, Option<String>);

/// The user turns `line` holds by `record`'s first shape it matches, each
/// as its turn id, text and author. Empty for a line that is no user turn.
pub fn line_turns(line: &Value, record: &Record) -> Vec<LineTurn> {
    let Some(shape) = record.shapes.iter().find(|s| matches(line, s.when)) else {
        return Vec::new();
    };
    let turn = shape
        .turn_at
        .and_then(|at| get(line, at).as_str())
        .map(str::to_string);
    match shape.text {
        Text::Field(at) => get(line, at)
            .as_str()
            .map(|t| vec![(turn, t.to_string(), author(line, &shape.said))])
            .unwrap_or_default(),
        Text::Blocks {
            at,
            kind,
            text_at,
            added,
        } => {
            let text = match get(line, at) {
                Value::String(s) => Some(s.clone()),
                Value::Array(blocks) => {
                    let texts: Vec<&str> = blocks
                        .iter()
                        .filter(|b| kind.is_none_or(|(k, want)| get(b, k).as_str() == Some(want)))
                        .filter_map(|b| get(b, text_at).as_str())
                        .filter(|text| added.is_none_or(|begins| !text.starts_with(begins)))
                        .collect();
                    (!texts.is_empty()).then(|| texts.join("\n"))
                }
                _ => None,
            };
            text.map(|t| vec![(turn, t, author(line, &shape.said))])
                .unwrap_or_default()
        }
        Text::Items {
            at,
            text_at,
            meta_at,
        } => {
            let meta = get(line, meta_at);
            get(line, at)
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(|(i, item)| {
                    let text = get(item, text_at).as_str()?;
                    Some((
                        turn.clone(),
                        text.to_string(),
                        author(&meta[i], &shape.said),
                    ))
                })
                .collect()
        }
    }
}

/// Every user turn of the transcript at `path`, read by `record`. Turns of
/// a session the transcript does not name are left out.
pub fn turns(path: &Path, record: &Record) -> Vec<Turn> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    read_turns(&lines, record)
}

/// Every user turn of the store `store` at `path`, read by `record`.
pub fn store_turns(home: &Path, store: &Store, record: &Record) -> Vec<Turn> {
    let path = home_join(home, store.at);
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
            // An attached database is named by a read-only URI.
            | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    ) else {
        return Vec::new();
    };
    for (alias, rel) in store.attach {
        let other = home_join(home, rel);
        if !other.is_file() {
            return Vec::new();
        }
        let uri = format!(
            "file:{}?mode=ro",
            other.to_string_lossy().replace('\\', "/")
        );
        if conn
            .execute(&format!("ATTACH DATABASE ?1 AS {alias}"), [uri])
            .is_err()
        {
            return Vec::new();
        }
    }
    let Ok(mut stmt) = conn.prepare(store.rows) else {
        return Vec::new();
    };
    let lines: Vec<Value> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map(|rows| {
            rows.filter_map(Result::ok)
                .filter_map(|l| serde_json::from_str(&l).ok())
                .collect()
        })
        .unwrap_or_default();
    read_turns(
        &lines,
        &Record {
            session: Session::EachLine(store.session_at),
            ..*record
        },
    )
}

/// `rel` (forward slashes) under `home`.
fn home_join(home: &Path, rel: &str) -> std::path::PathBuf {
    rel.split('/').fold(home.to_path_buf(), |p, s| p.join(s))
}

/// The user turns of `lines`, read by `record`.
fn read_turns(lines: &[Value], record: &Record) -> Vec<Turn> {
    let file_session = match record.session {
        Session::EachLine(_) => None,
        Session::FirstLine { when, at } => match lines
            .iter()
            .find(|l| matches(l, when))
            .and_then(|l| get(l, at).as_str())
        {
            Some(s) => Some(s.to_string()),
            None => return Vec::new(),
        },
    };
    let mut out = Vec::new();
    for line in lines {
        let session = match (record.session, &file_session) {
            (_, Some(s)) => s.clone(),
            (Session::EachLine(at), None) => match get(line, at).as_str() {
                Some(s) => s.to_string(),
                None => continue,
            },
            (Session::FirstLine { .. }, None) => continue,
        };
        for (turn, text, said_by) in line_turns(line, record) {
            out.push(Turn {
                session: session.clone(),
                turn,
                text,
                at: get(line, record.timestamp_at).as_str().map(str::to_string),
                said_by,
            });
        }
    }
    out
}

/// Who wrote the prompt `prompt` of turn `turn_id`, read by `record` from
/// the end of the transcript at `path`: the author of the turn with that id
/// whose text is the prompt; with none, of the newest turn written without
/// an id (a prompt queued while the agent worked) whose text is the prompt.
/// `None` when the transcript cannot be read, holds no such turn yet (a
/// harness may write the turn after its hook runs), or does not say.
///
/// Further back than the last lines is only looked where one line is longer than
/// all that was read. A turn missed here is found at its end ([`recent_turns`]).
pub fn turn_author(path: &Path, record: &Record, turn_id: &str, prompt: &str) -> Option<String> {
    for bytes in [LAST_BYTES, TAIL_BYTES] {
        let tail = tail(path, record, bytes)?;
        if let Some(found) = turn_among(&tail.lines, record, turn_id, prompt) {
            return found.2;
        }
        if tail.whole_lines {
            break;
        }
    }
    None
}

/// The turn of `lines` that [`turn_author`] looks for.
fn turn_among(lines: &[Value], record: &Record, turn_id: &str, prompt: &str) -> Option<LineTurn> {
    let prompt = prompt.trim();
    let mut all: Vec<LineTurn> = lines.iter().flat_map(|l| line_turns(l, record)).collect();
    all.retain(|(_, text, _)| text.trim() == prompt);
    let named = |t: &LineTurn| t.0.as_deref() == Some(turn_id);
    let at = all.iter().position(named);
    let at = at.or_else(|| all.iter().rposition(|t| t.0.is_none()))?;
    Some(all.swap_remove(at))
}

/// The user turns of the end of the transcript at `path` that belong to
/// `session`, read by `record`: what a turn's end settles authors from.
pub fn recent_turns(path: &Path, record: &Record, session: &str) -> Vec<Turn> {
    let lines = tail(path, record, TAIL_BYTES).map_or_else(Vec::new, |t| t.lines);
    read_turns(&lines, record)
        .into_iter()
        .filter(|t| t.session == session)
        .collect()
}

/// The end of a transcript.
struct Tail {
    /// Its lines that may be a user turn or name the session, oldest first.
    lines: Vec<Value>,
    /// Whether it held a whole line at all.
    whole_lines: bool,
}

/// The last `bytes` of the transcript at `path`. A line cut by the start of the
/// window is skipped. Most of a transcript is what tools returned: a line that
/// lacks what every shape of `record` asks for is passed over unread.
fn tail(path: &Path, record: &Record, bytes: u64) -> Option<Tail> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(bytes);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut read = Vec::new();
    file.take(bytes).read_to_end(&mut read).ok()?;
    let text = String::from_utf8_lossy(&read);
    let mut lines = text.lines();
    if start > 0 {
        lines.next();
    }
    let mut wanted: Vec<Vec<String>> = record.shapes.iter().map(|s| quoted(s.when)).collect();
    if let Session::FirstLine { when, .. } = record.session {
        wanted.push(quoted(when));
    }
    let may_match = |l: &&str| wanted.iter().any(|w| w.iter().all(|v| l.contains(v)));
    let mut whole_lines = false;
    let lines = lines.inspect(|_| whole_lines = true).filter(may_match);
    let lines = lines.filter_map(|l| serde_json::from_str(l).ok()).collect();
    Some(Tail { lines, whole_lines })
}

/// The values `when` asks for, as a line of JSON spells them.
fn quoted(when: &[(&str, &str)]) -> Vec<String> {
    let as_json = |(_, v): &(&str, &str)| Value::from(*v).to_string();
    when.iter().map(as_json).collect()
}

/// Every user turn of the transcript at `path` with the author the live
/// lookup gives it, one per line (`tag`, turn id, author, text opening): a
/// record two builds are compared by.
pub fn dump(path: &Path, record: &Record, tag: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let lines = tail(path, record, TAIL_BYTES).map_or_else(Vec::new, |t| t.lines);
    for line in &lines {
        for (turn, text, _) in line_turns(line, record) {
            let id = turn.as_deref().unwrap_or("-");
            let by = turn_among(&lines, record, id, &text).and_then(|t| t.2);
            let opening: String = text.chars().take(80).collect();
            writeln!(out, "{tag}\t{id}\t{by:?}\t{opening:?}").unwrap();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A harness of no real product's shape: lines `{kind, sid, id, said,
    /// by}`, a person's turns `by: "me"`, inserted ones flagged `inserted`.
    const PLAIN: Record = Record {
        kept_in: &[],
        path_at: &[],
        turn_at: &[],
        stores: &[],
        session: Session::EachLine("sid"),
        timestamp_at: "at",
        folded_by: &[],
        shapes: &[
            Shape {
                when: &[("kind", "turn")],
                turn_at: Some("id"),
                text: Text::Blocks {
                    at: "said",
                    kind: Some(("type", "text")),
                    text_at: "text",
                    added: None,
                },
                said: Said {
                    flags: &[("inserted", "inserted")],
                    kind_at: &["by"],
                    person: &["me"],
                    fixed: None,
                },
            },
            Shape {
                when: &[("kind", "queued")],
                turn_at: None,
                text: Text::Field("said"),
                said: Said {
                    flags: &[],
                    kind_at: &["by"],
                    person: &["me"],
                    fixed: None,
                },
            },
        ],
    };

    /// One line per message, each item said on its own, the session named
    /// once.
    const ITEMS: Record = Record {
        stores: &[],
        session: Session::FirstLine {
            when: &[("kind", "meta")],
            at: "sid",
        },
        shapes: &[Shape {
            when: &[("kind", "turn")],
            turn_at: Some("id"),
            text: Text::Items {
                at: "items",
                text_at: "text",
                meta_at: "meta",
            },
            said: Said {
                flags: &[],
                kind_at: &["from"],
                person: &["me"],
                fixed: None,
            },
        }],
        ..PLAIN
    };

    fn file(name: &str, lines: &[Value]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-author-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let body: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(&path, body.join("\n")).unwrap();
        path
    }

    #[test]
    fn a_turn_is_a_persons_only_when_its_declared_author_field_says_so() {
        let path = file(
            "plain",
            &[
                json!({"kind":"turn","sid":"s","id":"1","said":"fix it","by":"me"}),
                json!({"kind":"turn","sid":"s","id":"2","said":"done","by":"subagent"}),
                json!({"kind":"turn","sid":"s","id":"3","said":"x"}),
                json!({"kind":"turn","sid":"s","id":"4","said":"summary","by":"me","inserted":true}),
                json!({"kind":"turn","sid":"s","id":"5",
                       "said":[{"type":"text","text":"look"},{"type":"image"}],"by":"me"}),
                json!({"kind":"reply","sid":"s","id":"6","said":"not a user turn","by":"me"}),
            ],
        );
        let by = |id: &str, text: &str| turn_author(&path, &PLAIN, id, text);
        assert_eq!(by("1", "fix it").as_deref(), Some(OPERATOR));
        assert_eq!(by("2", "done").as_deref(), Some("subagent"));
        assert_eq!(by("3", "x"), None);
        assert_eq!(by("4", "summary").as_deref(), Some("inserted"));
        assert_eq!(by("5", "look").as_deref(), Some(OPERATOR));
        assert_eq!(by("6", "not a user turn"), None);
        assert_eq!(by("9", "missing"), None);
    }

    #[test]
    fn two_turns_under_one_id_are_told_apart_by_their_text_or_not_at_all() {
        let path = file(
            "two",
            &[
                json!({"kind":"turn","sid":"s","id":"p","said":"typed","by":"me"}),
                json!({"kind":"turn","sid":"s","id":"p","said":"notice","by":"task"}),
            ],
        );
        assert_eq!(
            turn_author(&path, &PLAIN, "p", "typed").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(
            turn_author(&path, &PLAIN, "p", "notice").as_deref(),
            Some("task")
        );
        assert_eq!(turn_author(&path, &PLAIN, "p", "neither"), None);
    }

    #[test]
    fn a_turn_not_yet_written_has_no_author_whatever_else_its_id_holds() {
        // A harness that writes the prompt after its hook runs: only its own
        // insert is under the id so far. It says nothing of the prompt.
        let path = file(
            "late",
            &[json!({"kind":"turn","sid":"s","id":"t","said":"# rules file","by":"rules"})],
        );
        assert_eq!(turn_author(&path, &PLAIN, "t", "fix the bug"), None);
    }

    #[test]
    fn a_turn_written_before_it_has_an_id_is_found_by_its_text_newest_first() {
        let path = file(
            "queued",
            &[
                json!({"kind":"queued","sid":"s","said":"also this","by":"task"}),
                json!({"kind":"queued","sid":"s","said":"also this","by":"me"}),
            ],
        );
        assert_eq!(
            turn_author(&path, &PLAIN, "p", "also this").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(turn_author(&path, &PLAIN, "p", "not queued"), None);
    }

    #[test]
    fn items_of_one_message_each_carry_their_own_author() {
        let path = file(
            "items",
            &[
                json!({"kind":"meta","sid":"s9"}),
                json!({"kind":"turn","id":"t","items":[{"text":"rules"},{"text":"reset it"}],
                       "meta":[{"from":"rules_file"},{"from":"me"}]}),
            ],
        );
        assert_eq!(
            turn_author(&path, &ITEMS, "t", "reset it").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(
            turn_author(&path, &ITEMS, "t", "rules").as_deref(),
            Some("rules_file")
        );
        let all = turns(&path, &ITEMS);
        assert_eq!(all.len(), 2);
        assert!(all
            .iter()
            .all(|t| t.session == "s9" && t.turn.as_deref() == Some("t")));
    }

    #[test]
    fn a_prompt_is_looked_for_among_the_last_lines_and_at_its_turns_end_further_back() {
        let turn =
            |id: &str, said: String| json!({"kind":"turn","sid":"s","id":id,"said":said,"by":"me"});
        let output = json!({"kind":"output","sid":"s","said":"x".repeat(LAST_BYTES as usize)});
        let path = file(
            "far",
            &[turn("1", "first".into()), output, turn("2", "next".into())],
        );
        let by = |id: &str, text: &str| turn_author(&path, &PLAIN, id, text);
        assert_eq!(by("2", "next").as_deref(), Some(OPERATOR));
        assert_eq!(by("1", "first"), None, "not a prompt that was just sent");
        assert_eq!(recent_turns(&path, &PLAIN, "s").len(), 2);
        // A prompt that is longer than the last lines are.
        let long = "y".repeat(2 * LAST_BYTES as usize);
        let path = file(
            "long",
            &[turn("1", "first".into()), turn("2", long.clone())],
        );
        assert_eq!(
            turn_author(&path, &PLAIN, "2", &long).as_deref(),
            Some(OPERATOR)
        );
    }

    #[test]
    fn a_transcript_read_whole_gives_each_turn_its_session_time_and_author() {
        let path = file(
            "whole",
            &[
                json!({"kind":"turn","sid":"a","id":"1","at":"2026-12-20T10:00:00Z","said":"one","by":"me"}),
                json!({"kind":"turn","id":"2","said":"no session","by":"me"}),
                json!({"kind":"queued","sid":"a","said":"later","by":"task"}),
            ],
        );
        let got = turns(&path, &PLAIN);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].at.as_deref(), Some("2026-12-20T10:00:00Z"));
        assert_eq!(got[0].said_by.as_deref(), Some(OPERATOR));
        assert_eq!(
            (got[1].turn.as_deref(), got[1].said_by.as_deref()),
            (None, Some("task"))
        );
        // A transcript naming its session nowhere gives nothing.
        let nameless = file("nameless", &[json!({"kind":"turn","id":"t","items":[]})]);
        assert!(turns(&nameless, &ITEMS).is_empty());
    }
}
