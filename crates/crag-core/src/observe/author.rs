//! Who wrote a message, as the harness's own record of the turn says.
//!
//! A harness puts its own turns where a person's go: a subagent handing its
//! result back, a background task finishing, a summary of a compacted
//! conversation. Their words can look like anything, so crag never reads an
//! author out of them. It reads the field the harness wrote beside the turn,
//! and where there is none it records none
//! ([`super::Observation::said_by`]).

use super::OPERATOR;
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// How much of the end of a transcript is read for the turn just written:
/// the newest turns are at the end, and a hook runs as its turn is written.
const TAIL_BYTES: u64 = 8 * 1024 * 1024;

/// The author of one Claude Code transcript entry: [`OPERATOR`] for a turn
/// whose `origin.kind` is `human`, `compact-summary` and `meta` for the
/// turns Claude Code inserts, else the origin's own kind
/// (`task-notification`, `peer`, ...). `None` for an entry that records
/// none.
pub fn claude_code(entry: &Value) -> Option<String> {
    if entry["isCompactSummary"].as_bool() == Some(true) {
        return Some("compact-summary".into());
    }
    if entry["isMeta"].as_bool() == Some(true) {
        return Some("meta".into());
    }
    match entry["origin"]["kind"].as_str()? {
        "human" => Some(OPERATOR.into()),
        kind if !kind.is_empty() => Some(kind.into()),
        _ => None,
    }
}

/// A prompt Claude Code queued because it arrived while the agent was
/// working: an `attachment` entry of type `queued_command`, whose own
/// `origin` says who wrote it. `None` for any other entry.
fn queued(entry: &Value) -> Option<&Value> {
    let a = &entry["attachment"];
    (entry["type"] == "attachment" && a["type"] == "queued_command" && a["prompt"].is_string())
        .then_some(a)
}

/// The text of a Claude Code user entry: its string content, or its text
/// blocks joined by newlines.
pub fn claude_code_text(entry: &Value) -> Option<String> {
    match &entry["message"]["content"] {
        Value::String(s) => Some(s.clone()),
        Value::Array(blocks) => {
            let texts: Vec<&str> = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

/// The author of a Codex content item: [`OPERATOR`] for provenance `user`,
/// else the provenance's own type (`harness`, `agents_md`).
pub fn codex_provenance(kind: &str) -> Option<String> {
    match kind {
        "user" => Some(OPERATOR.into()),
        "" => None,
        other => Some(other.into()),
    }
}

/// Who wrote the prompt `prompt` of Claude Code turn `prompt_id`, read from
/// the end of the transcript at `path`.
///
/// The user entries carrying that `promptId` are the candidates. The one
/// whose text is the prompt decides; with none whose text is, the
/// candidates decide only when they all record the same author. `None`
/// when the transcript cannot be read, holds no such turn, or does not say.
pub fn claude_code_turn(path: &Path, prompt_id: &str, prompt: &str) -> Option<String> {
    let entries = tail_lines(path)?;
    let candidates: Vec<(String, Option<String>)> = entries
        .iter()
        .filter(|e| e["type"] == "user" && e["promptId"].as_str() == Some(prompt_id))
        .filter_map(|e| Some((claude_code_text(e)?, claude_code(e))))
        .collect();
    if !candidates.is_empty() {
        return decide(candidates.into_iter(), prompt);
    }
    // A prompt queued while the agent worked has no turn under its id yet:
    // the newest queued entry with its exact text is the one.
    let newest = entries
        .iter()
        .rev()
        .filter_map(queued)
        .find(|a| a["prompt"].as_str().map(str::trim) == Some(prompt.trim()))?;
    claude_code(newest)
}

/// Who wrote the prompt `prompt` of Codex turn `turn_id`, read from the end
/// of the rollout at `path`: the content items of that turn's user messages
/// are the candidates, each with its own provenance, decided as in
/// [`claude_code_turn`].
pub fn codex_turn(path: &Path, turn_id: &str, prompt: &str) -> Option<String> {
    let mut items: Vec<(String, Option<String>)> = Vec::new();
    for entry in tail_lines(path)? {
        let p = &entry["payload"];
        if entry["type"] != "response_item" || p["type"] != "message" || p["role"] != "user" {
            continue;
        }
        let meta = &p["internal_chat_message_metadata_passthrough"];
        if meta["turn_id"].as_str() != Some(turn_id) {
            continue;
        }
        let provenance = meta["content_item_metadata"].as_array();
        for (i, item) in p["content"].as_array().into_iter().flatten().enumerate() {
            let Some(text) = item["text"].as_str() else {
                continue;
            };
            let author = provenance
                .and_then(|m| m.get(i))
                .and_then(|m| m["provenance"]["type"].as_str())
                .and_then(codex_provenance);
            items.push((text.to_string(), author));
        }
    }
    decide(items.into_iter(), prompt)
}

/// One user turn of a transcript: its session, what it said, when, and who
/// the transcript records as saying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub session: String,
    pub text: String,
    pub at: Option<String>,
    pub said_by: Option<String>,
}

/// Every user turn of a Claude Code transcript.
pub fn claude_code_turns(path: &Path) -> Vec<Turn> {
    lines(path)
        .into_iter()
        .filter_map(|e| {
            let session = e["sessionId"].as_str()?.to_string();
            let at = e["timestamp"].as_str().map(str::to_string);
            if let Some(a) = queued(&e) {
                return Some(Turn {
                    session,
                    text: a["prompt"].as_str()?.to_string(),
                    at,
                    said_by: claude_code(a),
                });
            }
            (e["type"] == "user").then_some(())?;
            Some(Turn {
                session,
                text: claude_code_text(&e)?,
                at,
                said_by: claude_code(&e),
            })
        })
        .collect()
}

/// Every user content item of a Codex rollout, each with its own
/// provenance. The session is the rollout's `session_meta` id.
pub fn codex_turns(path: &Path) -> Vec<Turn> {
    let all = lines(path);
    let Some(session) = all
        .iter()
        .find(|e| e["type"] == "session_meta")
        .and_then(|e| e["payload"]["id"].as_str())
        .map(str::to_string)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in &all {
        let p = &e["payload"];
        if e["type"] != "response_item" || p["type"] != "message" || p["role"] != "user" {
            continue;
        }
        let provenance =
            p["internal_chat_message_metadata_passthrough"]["content_item_metadata"].as_array();
        for (i, item) in p["content"].as_array().into_iter().flatten().enumerate() {
            let Some(text) = item["text"].as_str() else {
                continue;
            };
            out.push(Turn {
                session: session.clone(),
                text: text.to_string(),
                at: e["timestamp"].as_str().map(str::to_string),
                said_by: provenance
                    .and_then(|m| m.get(i))
                    .and_then(|m| m["provenance"]["type"].as_str())
                    .and_then(codex_provenance),
            });
        }
    }
    out
}

/// Every JSON line of `path`, oldest first.
fn lines(path: &Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

/// The author of the candidate whose text is `prompt`; else the author
/// every candidate records, when they all record the same one.
fn decide(
    candidates: impl Iterator<Item = (String, Option<String>)>,
    prompt: &str,
) -> Option<String> {
    let candidates: Vec<(String, Option<String>)> = candidates.collect();
    let prompt = prompt.trim();
    if let Some((_, author)) = candidates.iter().find(|(t, _)| t.trim() == prompt) {
        return author.clone();
    }
    let first = candidates.first()?.1.clone();
    candidates
        .iter()
        .all(|(_, a)| *a == first)
        .then_some(first)
        .flatten()
}

/// The JSON lines of the last [`TAIL_BYTES`] of `path`, oldest first. A
/// line cut by the start of the window is skipped.
fn tail_lines(path: &Path) -> Option<Vec<Value>> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if start > 0 {
        lines.next();
    }
    Some(
        lines
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(name: &str, lines: &[Value]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-author-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let body: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(&path, body.join("\n")).unwrap();
        path
    }

    #[test]
    fn a_claude_code_turn_is_the_operators_only_when_it_records_a_human() {
        let path = file(
            "cc",
            &[
                json!({"type":"user","promptId":"p1","origin":{"kind":"human"},
                       "message":{"content":"fix the recap"}}),
                json!({"type":"user","promptId":"p2","origin":{"kind":"task-notification"},
                       "message":{"content":"<task-notification>done</task-notification>"}}),
                json!({"type":"user","promptId":"p3","message":{"content":"no origin recorded"}}),
                json!({"type":"user","promptId":"p4","isCompactSummary":true,
                       "message":{"content":"This session is being continued"}}),
                json!({"type":"user","promptId":"p5","origin":{"kind":"human"},
                       "message":{"content":[{"type":"text","text":"look"},{"type":"image"}]}}),
            ],
        );
        assert_eq!(
            claude_code_turn(&path, "p1", "fix the recap").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(
            claude_code_turn(&path, "p2", "<task-notification>done</task-notification>").as_deref(),
            Some("task-notification")
        );
        assert_eq!(claude_code_turn(&path, "p3", "no origin recorded"), None);
        assert_eq!(
            claude_code_turn(&path, "p4", "x").as_deref(),
            Some("compact-summary")
        );
        assert_eq!(
            claude_code_turn(&path, "p5", "look").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(claude_code_turn(&path, "missing", "x"), None);
    }

    #[test]
    fn a_prompt_queued_while_the_agent_worked_is_read_from_its_queued_entry() {
        let path = file(
            "queued",
            &[
                json!({"type":"attachment","sessionId":"s","timestamp":"2026-11-25T21:58:23Z",
                       "attachment":{"type":"queued_command","prompt":"also this",
                                     "origin":{"kind":"human"}}}),
                json!({"type":"attachment","sessionId":"s",
                       "attachment":{"type":"queued_command","prompt":"<task-notification>x</task-notification>",
                                     "origin":{"kind":"task-notification"}}}),
            ],
        );
        assert_eq!(
            claude_code_turn(&path, "p9", "also this").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(
            claude_code_turn(&path, "p9", "<task-notification>x</task-notification>").as_deref(),
            Some("task-notification")
        );
        assert_eq!(claude_code_turn(&path, "p9", "not queued"), None);
        let turns = claude_code_turns(&path);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].said_by.as_deref(), Some(OPERATOR));
    }

    #[test]
    fn two_turns_under_one_prompt_id_are_told_apart_by_their_text_or_not_at_all() {
        let path = file(
            "cc2",
            &[
                json!({"type":"user","promptId":"p","origin":{"kind":"human"},
                       "message":{"content":"typed"}}),
                json!({"type":"user","promptId":"p","origin":{"kind":"task-notification"},
                       "message":{"content":"notice"}}),
            ],
        );
        assert_eq!(
            claude_code_turn(&path, "p", "typed").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(
            claude_code_turn(&path, "p", "notice").as_deref(),
            Some("task-notification")
        );
        assert_eq!(claude_code_turn(&path, "p", "neither"), None);
    }

    #[test]
    fn a_codex_turn_is_read_by_its_items_provenance() {
        let path = file(
            "codex",
            &[
                json!({"type":"response_item","payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":"# AGENTS.md instructions"},
                           {"type":"input_text","text":"<environment_context>"}],
                "internal_chat_message_metadata_passthrough":{"turn_id":"t1",
                    "content_item_metadata":[{"provenance":{"type":"agents_md"}},
                                             {"provenance":{"type":"harness"}}]}}}),
                json!({"type":"response_item","payload":{"type":"message","role":"user",
                "content":[{"type":"input_text","text":"reset its password"}],
                "internal_chat_message_metadata_passthrough":{"turn_id":"t1",
                    "content_item_metadata":[{"provenance":{"type":"user"}}]}}}),
            ],
        );
        assert_eq!(
            codex_turn(&path, "t1", "reset its password").as_deref(),
            Some(OPERATOR)
        );
        assert_eq!(
            codex_turn(&path, "t1", "<environment_context>").as_deref(),
            Some("harness")
        );
        assert_eq!(codex_turn(&path, "t2", "reset its password"), None);
    }
}

/// Reads every turn of a real transcript given in `CRAG_AUTHOR_TRANSCRIPT`
/// (Claude Code) or `CRAG_AUTHOR_ROLLOUT` (Codex) and prints how many each
/// author got. Run by hand: `cargo test -p crag-core real_transcripts --
/// --ignored --nocapture`.
#[cfg(test)]
mod real {
    use super::*;

    #[test]
    #[ignore]
    fn real_transcripts() {
        let mut tally = std::collections::BTreeMap::<String, usize>::new();
        if let Ok(path) = std::env::var("CRAG_AUTHOR_TRANSCRIPT") {
            let path = Path::new(&path);
            for e in tail_lines(path).unwrap() {
                let (Some(id), Some(text)) = (e["promptId"].as_str(), claude_code_text(&e)) else {
                    continue;
                };
                if e["type"] != "user" {
                    continue;
                }
                let by = claude_code_turn(path, id, &text).unwrap_or_else(|| "<none>".into());
                *tally.entry(format!("claude-code {by}")).or_default() += 1;
                if by != OPERATOR {
                    println!("{by:20} {:?}", text.chars().take(60).collect::<String>());
                }
            }
        }
        if let Ok(path) = std::env::var("CRAG_AUTHOR_ROLLOUT") {
            let path = Path::new(&path);
            for e in tail_lines(path).unwrap() {
                let p = &e["payload"];
                let Some(turn) =
                    p["internal_chat_message_metadata_passthrough"]["turn_id"].as_str()
                else {
                    continue;
                };
                if p["role"] != "user" {
                    continue;
                }
                for item in p["content"].as_array().into_iter().flatten() {
                    let Some(text) = item["text"].as_str() else {
                        continue;
                    };
                    let by = codex_turn(path, turn, text).unwrap_or_else(|| "<none>".into());
                    *tally.entry(format!("codex {by}")).or_default() += 1;
                }
            }
        }
        println!("{tally:#?}");
    }
}
