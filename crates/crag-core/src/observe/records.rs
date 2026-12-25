//! How each agent that records who wrote a prompt records it: the
//! declarations [`super::author`] reads by, for a live prompt, for messages
//! recorded before, and for history brought in ([`crate::import`]).

/// How Claude Code records who wrote a prompt, as its transcripts were seen
/// to (2.1.x, `~/.claude/projects/<project>/<session>.jsonl`). The prompt
/// hook's `prompt_id` is the `promptId` Claude Code stamps on the turn's
/// user line, written before the hook runs. A user line's `origin.kind` is
/// `human` for a person and the harness's own kind otherwise
/// (`task-notification`, `peer`, ...); `isCompactSummary` and `isMeta` mark
/// lines Claude Code inserts. A prompt typed while the agent works is first
/// written as a `queued_command` attachment, with its own `origin`, before
/// it has a turn.
pub const CLAUDE_CODE_RECORD: super::author::Record = {
    use super::author::{Record, Said, Session, Shape, Text};
    Record {
        kept_in: &[".claude/projects"],
        path_at: &["transcript_path"],
        turn_at: &["prompt_id"],
        stores: &[],
        session: Session::EachLine("sessionId"),
        timestamp_at: "timestamp",
        shapes: &[
            Shape {
                when: &[("type", "user")],
                turn_at: Some("promptId"),
                text: Text::Blocks {
                    at: "message.content",
                    kind: Some(("type", "text")),
                    text_at: "text",
                    added: None,
                },
                said: Said {
                    flags: &[("isCompactSummary", "compact-summary"), ("isMeta", "meta")],
                    // A line written before `origin` was recorded, or by a
                    // caller that sets none (`claude -p`), still says where
                    // the prompt came from in `promptSource`: `typed` in the
                    // prompt box, else `sdk`, `system`, ...
                    kind_at: &["origin.kind", "promptSource"],
                    person: &["human", "typed"],
                    fixed: None,
                },
            },
            // A queued prompt pulled back into the input box before it
            // reached the agent (`queue-operation` `popAll`; Claude Code pops
            // only entries a person can edit).
            Shape {
                when: &[("type", "queue-operation"), ("operation", "popAll")],
                turn_at: None,
                text: Text::Field("content"),
                said: Said {
                    flags: &[],
                    kind_at: &[],
                    person: &[],
                    fixed: Some(super::author::DRAFT),
                },
            },
            Shape {
                when: &[
                    ("type", "attachment"),
                    ("attachment.type", "queued_command"),
                ],
                turn_at: None,
                // A string, or text blocks when the prompt held more.
                text: Text::Blocks {
                    at: "attachment.prompt",
                    kind: Some(("type", "text")),
                    text_at: "text",
                    added: None,
                },
                said: Said {
                    flags: &[],
                    kind_at: &["attachment.origin.kind"],
                    person: &["human"],
                    fixed: None,
                },
            },
        ],
        // Its own `/compact` and the one it makes when the context is full.
        folded_by: &["\"subtype\":\"compact_boundary\""],
    }
};

/// How Qwen Code records who wrote a prompt, as its source writes it
/// (QwenLM/qwen-code, packages/core/src/services/chatRecordingService.ts), and
/// as 0.31.1 was seen to, with what a prompt hook said in a part of its own behind
/// what was typed. Transcripts are
/// `~/.qwen/projects/<project>/chats/<session>.jsonl` (`~/.qwen/tmp/...`
/// before). Every user record gets `provenance: "real_user"` from
/// `createBaseRecord('user')` unless its writer says otherwise: a Mod's
/// prompt `mod_prompt`, notifications and cron `system`, goal runtime
/// `goal_runtime`, another agent's message `external_agent`. Qwen's own
/// test of a person's prompt (`userPromptTimestamp`) also refuses a record
/// with `agentId`, `forkedFrom` or `isSidechain`; so does this. The text is
/// the Gemini-shaped `message.parts`.
pub const QWEN_CODE_RECORD: super::author::Record = {
    use super::author::{Record, Said, Session, Shape, Text};
    Record {
        kept_in: &[".qwen/projects", ".qwen/tmp"],
        path_at: &["transcript_path"],
        turn_at: &["prompt_id"],
        stores: &[],
        session: Session::EachLine("sessionId"),
        timestamp_at: "timestamp",
        shapes: &[Shape {
            when: &[("type", "user")],
            turn_at: Some("promptId"),
            text: Text::Blocks {
                at: "message.parts",
                kind: None,
                text_at: "text",
                added: Some("<qwen:user-prompt-submit-context>"),
            },
            said: Said {
                flags: &[
                    ("agentId", "subagent"),
                    ("forkedFrom", "fork"),
                    ("isSidechain", "sidechain"),
                ],
                kind_at: &["provenance"],
                person: &["real_user"],
                fixed: None,
            },
        }],
        folded_by: &[],
    }
};

/// How OpenCode records who wrote a message, as its database was seen to
/// (`~/.local/share/opencode/opencode.db`, OpenCode 2.x): every message of
/// a session is a `session_message` row whose `type` is `user` for what a
/// person sent and the harness's own kind otherwise (`synthetic` for a
/// background result, `system`, `compaction`), its text in `data.text`. A
/// subagent runs in a session of its own.
pub const OPENCODE_RECORD: super::author::Record = {
    use super::author::{Record, Said, Session, Shape, Store, Text};
    Record {
        kept_in: &[],
        path_at: &[],
        turn_at: &[],
        stores: &[Store {
            at: ".local/share/opencode/opencode.db",
            attach: &[],
            session_at: "session",
            rows: "SELECT json_object(
                       'session', session_id, 'type', type,
                       'at', strftime('%Y-%m-%dT%H:%M:%fZ', time_created / 1000.0, 'unixepoch'),
                       'text', json_extract(data, '$.text'))
                     FROM session_message
                    WHERE json_extract(data, '$.text') IS NOT NULL",
        }],
        session: Session::EachLine("session"),
        timestamp_at: "at",
        shapes: &[Shape {
            when: &[],
            turn_at: None,
            text: Text::Field("text"),
            said: Said {
                flags: &[],
                kind_at: &["type"],
                person: &["user"],
                fixed: None,
            },
        }],
        folded_by: &[],
    }
};

/// How Codex records who wrote a prompt, as its rollouts were seen to
/// (`~/.codex/sessions/<y>/<m>/<d>/rollout-*.jsonl`). The session is the
/// first `session_meta` line's id. A user message is a `response_item` of
/// role `user` carrying its `turn_id`, and each content item a
/// `provenance.type` in the metadata element of the same index: `user` for
/// a person, `harness` or `agents_md` for what Codex adds.
pub const CODEX_RECORD: super::author::Record = {
    use super::author::{Record, Said, Session, Shape, Store, Text};
    Record {
        kept_in: &[".codex/sessions", ".codex/archived_sessions"],
        path_at: &["transcript_path"],
        turn_at: &["turn_id"],
        // Codex's own projection of every thread (`thread_history_1.sqlite`,
        // seen Dec 2026): a `userMessage` item is a user-role message of the
        // rollout with the context Codex injects itself left out (its
        // `parse_user_message` drops contextual fragments; hook prompts are
        // items of their own). Checked on 60 sessions: all 436 such items
        // are, text for text, the rollout's user messages. Who started the
        // thread is in `state_5.sqlite`: a `source` naming `subagent` is a
        // thread another agent spawned (a worker, a guardian review), whose
        // messages that agent wrote. Read only for threads whose rollout is
        // gone (`kept_turns` in the binary).
        stores: &[Store {
            at: ".codex/thread_history_1.sqlite",
            attach: &[("state", ".codex/state_5.sqlite")],
            session_at: "session",
            rows: "SELECT json_object(
                       'line', 'thread-history', 'session', i.thread_id, 'turn', i.turn_id,
                       'timestamp', strftime('%Y-%m-%dT%H:%M:%fZ', i.created_at_ms / 1000.0, 'unixepoch'),
                       'by', CASE WHEN t.id IS NULL THEN NULL
                                  WHEN t.source LIKE '{\"subagent\"%' THEN 'subagent'
                                  ELSE 'user' END,
                       'text', json_extract(c.value, '$.text'))
                     FROM thread_items i
                     JOIN json_each(i.item_json, '$.content') c
                     LEFT JOIN state.threads t ON t.id = i.thread_id
                    WHERE i.item_type = 'userMessage'
                      AND json_extract(c.value, '$.type') = 'text'",
        }],
        session: Session::FirstLine {
            when: &[("type", "session_meta")],
            at: "payload.id",
        },
        timestamp_at: "timestamp",
        shapes: &[Shape {
            when: &[
                ("type", "response_item"),
                ("payload.type", "message"),
                ("payload.role", "user"),
            ],
            turn_at: Some("payload.internal_chat_message_metadata_passthrough.turn_id"),
            text: Text::Items {
                at: "payload.content",
                text_at: "text",
                meta_at: "payload.internal_chat_message_metadata_passthrough.content_item_metadata",
            },
            said: Said {
                flags: &[],
                kind_at: &["provenance.type"],
                person: &["user"],
                fixed: None,
            },
        },
        // A row of the thread-history store above.
        Shape {
            when: &[("line", "thread-history")],
            turn_at: Some("turn"),
            text: Text::Field("text"),
            said: Said {
                flags: &[],
                kind_at: &["by"],
                person: &["user"],
                fixed: None,
            },
        }],
        folded_by: &["\"type\":\"compacted\""],
    }
};
