//! The harnesses crag attaches to.
//!
//! Three products, three config shapes, three payload dialects, one loop. This
//! module is the whole of what differs between them; everything past
//! [`normalize`] is harness-agnostic by construction.
//!
//! # One declaration per harness
//!
//! Everything that differs is written once, in [`Harness::dialect`], as a
//! [`Dialect`] value. Nothing else in crag branches on which harness is
//! speaking: `config_path`, `is_present`, the event names, the entry shape,
//! the stdout rules and the payload field lookups all READ that record.
//!
//! That is the whole extension story. Supporting a fourth product is adding a
//! variant and one `Dialect`; surviving a third-party update that renames an
//! event is editing one string.
//!
//! # Three rules earned the hard way, encoded here
//!
//! * **A hook command is an absolute path, never a bare name.** Writing `crag
//!   session-start` into a config assumes the binary is on the PATH of whatever
//!   process the harness spawns — which is not this shell, and on a dogfood
//!   checkout is not anything. That shipped once and left hooks that failed
//!   with "command not found" on every single session.
//! * **Detection is by config SHAPE, never by asking and never by a name
//!   list.** A fork of a harness keeps its parent's config layout, so the shape
//!   is what identifies it.
//! * **An event that stops firing must be visible.** A harness update that
//!   renames `beforeSubmitPrompt` breaks crag silently: the config still holds
//!   a valid entry under a key nothing dispatches. Every hook therefore records
//!   a SIGHTING: a tally per harness and moment of how often it fired and
//!   how often crag understood the payload.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// How a harness's hook config nests its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `{"EventName": [{"matcher": "*", "hooks": [{"type":"command","command":…}]}]}`
    Matcher,
    /// `{"eventName": [{"command": …}]}`
    Flat,
    /// Kiro CLI's own hook file, which crag owns whole:
    /// `{"version":"v1","hooks":[{"name","trigger","matcher"?,"action":{"type":"command","command"},"timeout","enabled"}]}`
    Kiro,
    /// A plugin module the harness loads from its plugin directory, which
    /// crag owns whole: the harness has no hook config, so the module is the
    /// hook. The `&str` is the module's source, holding [`PLUGIN_CONFIG`]
    /// once; [`install`] puts this machine's binary and, under each declared
    /// event key (the harness's own hook names), the arguments and seconds
    /// of that moment's `crag hook` run in its place. The module spawns that
    /// run and gives the model what it prints; every decision stays crag's.
    Plugin(&'static str),
}

/// The spot in a [`Shape::Plugin`] module's source where [`install`] writes
/// the module's configuration, as a JSON object literal.
pub const PLUGIN_CONFIG: &str = "/* crag:config */ null";

/// The first-line tag that marks a plugin module as crag's: a file at the
/// plugin's path without it is someone else's, and is never overwritten or
/// removed.
pub const PLUGIN_MARK: &str = "// crag:plugin.";

/// The prefix every tool name crag's MCP server serves carries in Claude
/// Code's spelling (`mcp__crag__save`). A harness that spells it otherwise
/// declares its own [`Dialect::mcp_tool_prefix`], and [`normalize`] rewrites
/// the name to this one, so nothing past it knows the difference.
pub const CRAG_TOOL_PREFIX: &str = "mcp__crag__";

/// How a harness's MCP registration file is serialized. Not implied by the
/// hook config's own format — Codex's hooks.json is JSON, its MCP servers
/// live in a separate, TOML config.toml.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpFormat {
    Json,
    Toml,
}

/// How a harness reads what a hook prints on stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Plain text, appended as context.
    Text,
    /// `{"hookSpecificOutput":{"hookEventName":<the event's key>,
    /// "additionalContext":...}}`: Claude Code's and Codex's envelope after
    /// a tool. After a tool it is the only shape that reaches the model;
    /// plain stdout there is transcript-only.
    HookSpecificOutput,
    /// A JSON object with `continue` and `additional_context`. Cursor PARSES
    /// stdout, so plain text there surfaces as a parse error, not as context.
    ContinueObject,
    /// `{"additionalContext": ...}` at the top level: Copilot CLI's
    /// `postToolUse`, which reads no envelope.
    AdditionalContext,
}

/// Everything that differs between one harness and another, in one record.
///
/// Paths are HOME-RELATIVE and forward-slash so the declaration reads the same
/// on every OS; they are joined against the real home directory at use.
#[derive(Debug, Clone, Copy)]
pub struct Dialect {
    /// crag's own name for it, used in `--harness` and in the ledger.
    pub name: &'static str,
    /// The product's own name, as people know it: what the site and `crag
    /// agents` show.
    pub display: &'static str,
    /// A short form for tight spaces (a tab on a phone).
    pub short: &'static str,
    /// The directory, or file, whose existence means this product is
    /// installed here.
    pub marker_dir: &'static str,
    /// The user-level file crag writes its hooks into.
    ///
    /// USER level, not project: a hook installed once per machine serves every
    /// repository on it, because every payload carries a working directory and
    /// crag resolves the project from that. Per-project installs were the last
    /// thing forcing a setup step per repo.
    pub config: &'static str,
    /// Where this harness reads MCP server registrations, if it has an
    /// established shape distinct from its hook config.
    ///
    /// `None` means "not established here" rather than "none exists" — better
    /// to register nothing than to guess a shape and write a file the harness
    /// ignores or, worse, rejects at startup.
    pub mcp_config: Option<&'static str>,
    /// The serialization `mcp_config` is written in. Meaningless when
    /// `mcp_config` is `None`.
    pub mcp_format: McpFormat,
    /// The path to crag's own entry inside the parsed document — e.g.
    /// `["mcpServers", "crag"]` for Claude Code's JSON, `["mcp_servers",
    /// "crag"]` for Codex's TOML. Two harnesses using the same format do not
    /// necessarily use the same key: JSON's `mcpServers` is a convention
    /// Claude Code chose, not something the format implies.
    pub mcp_key: &'static [&'static str],
    pub shape: Shape,
    /// What this harness calls each of crag's two moments, in [`Event::ALL`]
    /// order. `None` where a harness has no equivalent: an absence crag
    /// records rather than papers over.
    pub event_keys: [Option<&'static str>; 4],
    /// How stdout is read at a prompt and after a tool.
    pub reply_at_prompt: Reply,
    pub reply_after_tool: Reply,
    /// Whether what a prompt hook prints reaches the model at all. Where it
    /// does not, the prompt hook recalls nothing and marks nothing shown: a
    /// handoff or a broken rule handed over once into a dropped stdout is
    /// one the agent never hears.
    pub prompt_context: bool,
    /// Whether what a post-tool hook prints reaches the model at all. crag
    /// prints nothing after a tool today but its failure line; the fact is
    /// kept declared so a line there is never added for a harness that
    /// drops it.
    #[allow(dead_code)]
    pub tool_context: bool,
    /// The seconds each moment's hook is given before the harness kills it,
    /// in [`Event::ALL`] order, written into every entry crag installs. The
    /// hook's own request to the daemon waits two thirds of it
    /// ([`Event::wait_for`]), so a slow daemon is a failure line the agent
    /// reads, never a hook the harness killed mid-sentence.
    pub timeouts: [u64; 4],
    /// Whether the entry's `timeout` is written in milliseconds rather than
    /// seconds. Gemini CLI reads milliseconds; a `5` there kills the hook
    /// after five of them.
    pub timeout_ms: bool,
    /// Whether the hook command names this harness (`--harness <name>`), for
    /// a harness whose payload has no field of its own to be told apart by.
    /// Never for one that also runs another product's config and drops a
    /// second copy of an identical command: there the command must be
    /// byte-identical to the other product's, and the payload says who sent
    /// it.
    pub named_in_command: bool,
    /// The `type` an MCP registration carries, where the harness wants one.
    pub mcp_type: Option<&'static str>,
    /// Whether the MCP registration's `command` is the whole argv as one
    /// array (`["crag", "mcp", "--url", …]`) rather than a program with a
    /// separate `args` list. Meaningless for TOML.
    pub mcp_argv: bool,
    /// How this harness names crag's MCP tools in a hook payload, up to the
    /// tool's own name: `mcp__crag__` in Claude Code's spelling, which most
    /// harnesses keep.
    pub mcp_tool_prefix: &'static str,
    /// The tools whose [`Dialect::command_at`] text is a patch in Codex's
    /// format (`*** Update File: <path>`), whose files [`normalize`] reads
    /// from it.
    pub patch_tools: &'static [&'static str],
    /// A second key the post-tool hook is installed under, for a harness that
    /// reports a FAILED call through an event of its own (Claude Code's
    /// `PostToolUseFailure`). Without it a failed call never reaches the
    /// tool log, and every `session` rule judges a log missing its failures.
    pub failure_key: Option<&'static str>,
    /// Where a payload says its call failed: a field present and non-empty
    /// on a failed call only. EMPTY where the harness is not known to say;
    /// such a harness's calls are logged with no outcome, never as passed.
    pub failed_at: &'static [&'static str],
    /// Payload fields, in priority order, dotted for one level of nesting.
    /// These ARE the payload contract: what crag believes this harness sends.
    pub session_id_at: &'static [&'static str],
    pub cwd_at: &'static [&'static str],
    /// Where the touched path rides. Any field naming an ARRAY yields its
    /// first string element.
    pub touched_at: &'static [&'static str],
    pub prompt_at: &'static [&'static str],
    /// Where the agent's last answer rides when its turn ends.
    pub reply_at: &'static [&'static str],
    pub tool_at: &'static [&'static str],
    /// Where an MCP tool call's own `project` argument rides, if this
    /// harness's payload carries one. An MCP call touches no file — `crag
    /// recall`/`save`/`propose`/`report`/`retire` argue with a project slug
    /// instead, and that argument is the only signal a memory-only call into
    /// another project's ledger gives about which project it reached.
    /// EMPTY where a harness's tool-call payload is not known to carry this.
    pub project_at: &'static [&'static str],
    /// Where a shell call's command line rides — the subject a `session`
    /// check matches for a shell tool. EMPTY where not known.
    pub command_at: &'static [&'static str],
    /// Where a tool call's whole argument object rides. Declaring it is
    /// declaring that this harness reports EVERY tool call through its
    /// post-tool moment, so each one is appended to the tool log. EMPTY where
    /// that is not known: a partial log would make every `never` rule hold
    /// over the calls it happened to miss, so such a harness logs nothing.
    pub arguments_at: &'static [&'static str],
    /// Where a post-tool payload carries what the tool returned, which is
    /// what the observation stream keeps. EMPTY where that is not known: the
    /// call is then observed by its subject alone.
    pub response_at: &'static [&'static str],
    /// Where a payload says why the session started (`startup`, `resume`,
    /// `clear`, `compact`), for a harness whose prompt payload carries it. A
    /// `resume` is when a harness may hand one conversation a second id (the
    /// daemon links the two at the session's first prompt). EMPTY where not
    /// known.
    pub start_source_at: &'static [&'static str],
    /// Fields whose PRESENCE identifies this harness when nothing said which
    /// one is speaking.
    ///
    /// A hook is spawned with a payload and, on some products, no `--harness`
    /// flag to go with it. Identity then has to come from the payload's own
    /// shape. That is still a per-product fact, so it belongs here with the
    /// rest of them rather than in a hand-written ladder somewhere else —
    /// otherwise "adding a product is adding one `Dialect`" stops being true
    /// the first time someone tries it.
    ///
    /// EMPTY means "cannot be recognised from a payload alone", which is the
    /// honest declaration for the harness that has no distinguishing field.
    /// Exactly one harness may declare that, and it becomes the fallback.
    pub detect_by: &'static [&'static str],
    /// Environment variables whose PRESENCE identifies this harness, checked
    /// before any payload field: for a harness that runs another product's
    /// hook file and whose payload carries no field of its own.
    pub detect_env: &'static [&'static str],
    /// Payload fields this harness does not send but puts in the hook's
    /// environment instead: `(field, variable)`. The variable's value stands
    /// in for the field when the payload lacks it.
    pub env_fields: &'static [(&'static str, &'static str)],
    /// The `matcher` written on a tool moment's entry, `None` for none. An
    /// omitted matcher matches every tool; `*` is not a valid regex in a
    /// harness that reads matchers as regular expressions.
    pub tool_matcher: Option<&'static str>,
    /// What this harness calls itself as an MCP client, or how that begins, where it
    /// is not its [`Dialect::name`]. In small letters.
    pub client_names: &'static [&'static str],
    /// How a pre-tool hook says no to a call.
    pub refuses: Refuses,
    /// Where a payload names the session this one works for, for a harness that runs a
    /// subagent in a session of its own, and where it names the session of the subagent
    /// whose answer a call gives. EMPTY where they share one.
    pub parent_at: &'static [&'static str],
    pub child_at: &'static [&'static str],
    /// How this harness records who wrote a prompt ([`Author`]). Declared
    /// from what the harness was seen to record, never assumed:
    /// [`Author::Unrecorded`] until it is.
    pub author: Author,
}

/// How a harness is told by a pre-tool hook that a call is not to be made. crag only
/// ever says no to a call of its own tools, in a session it was told to leave alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refuses {
    /// It has no such hook, or none that can.
    No,
    /// `hookSpecificOutput.permissionDecision: "deny"`, as Claude Code documents it.
    Permission,
    /// `decision: "block"` with a `reason`.
    Decision,
    /// crag's own plugin in it reads [`REFUSED`] before the reason.
    Plugin,
}

/// What a refusal begins with that crag's OpenCode plugin passes on as one.
pub const REFUSED: &str = "crag-refuses: ";

/// How a harness records who wrote a prompt: a person, or the harness itself
/// (a subagent handing back, a background task finishing, an inserted
/// summary). Part of the payload contract, like the fields above. crag
/// never works an author out from the words of a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Author {
    /// The harness records no author crag can read: its prompts are kept
    /// with none, and never called the operator's.
    Unrecorded,
    /// The hook is only ever given what a person typed: the harness, or
    /// crag's own integration in it, passes nothing else on. The record,
    /// where there is one, is how its history says who wrote each message.
    Typed(Option<crag_core::observe::author::Record>),
    /// The harness's transcripts record each turn's author, as declared.
    Recorded(crag_core::observe::author::Record),
}

/// How Claude Code records who wrote a prompt, as its transcripts were seen
/// to (2.1.x, `~/.claude/projects/<project>/<session>.jsonl`). The prompt
/// hook's `prompt_id` is the `promptId` Claude Code stamps on the turn's
/// user line, written before the hook runs. A user line's `origin.kind` is
/// `human` for a person and the harness's own kind otherwise
/// (`task-notification`, `peer`, ...); `isCompactSummary` and `isMeta` mark
/// lines Claude Code inserts. A prompt typed while the agent works is first
/// written as a `queued_command` attachment, with its own `origin`, before
/// it has a turn.
pub const CLAUDE_CODE_RECORD: crag_core::observe::author::Record = {
    use crag_core::observe::author::{Record, Said, Session, Shape, Text};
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
                    fixed: Some(crag_core::observe::author::DRAFT),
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
                },
                said: Said {
                    flags: &[],
                    kind_at: &["attachment.origin.kind"],
                    person: &["human"],
                    fixed: None,
                },
            },
        ],
    }
};

/// How Qwen Code records who wrote a prompt, as its source writes it
/// (QwenLM/qwen-code, packages/core/src/services/chatRecordingService.ts;
/// not yet seen in a transcript on this machine). Transcripts are
/// `~/.qwen/projects/<project>/chats/<session>.jsonl` (`~/.qwen/tmp/...`
/// before). Every user record gets `provenance: "real_user"` from
/// `createBaseRecord('user')` unless its writer says otherwise: a Mod's
/// prompt `mod_prompt`, notifications and cron `system`, goal runtime
/// `goal_runtime`, another agent's message `external_agent`. Qwen's own
/// test of a person's prompt (`userPromptTimestamp`) also refuses a record
/// with `agentId`, `forkedFrom` or `isSidechain`; so does this. The text is
/// the Gemini-shaped `message.parts`.
pub const QWEN_CODE_RECORD: crag_core::observe::author::Record = {
    use crag_core::observe::author::{Record, Said, Session, Shape, Text};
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
    }
};

/// How OpenCode records who wrote a message, as its database was seen to
/// (`~/.local/share/opencode/opencode.db`, OpenCode 2.x): every message of
/// a session is a `session_message` row whose `type` is `user` for what a
/// person sent and the harness's own kind otherwise (`synthetic` for a
/// background result, `system`, `compaction`), its text in `data.text`. A
/// subagent runs in a session of its own.
pub const OPENCODE_RECORD: crag_core::observe::author::Record = {
    use crag_core::observe::author::{Record, Said, Session, Shape, Store, Text};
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
    }
};

/// How Codex records who wrote a prompt, as its rollouts were seen to
/// (`~/.codex/sessions/<y>/<m>/<d>/rollout-*.jsonl`). The session is the
/// first `session_meta` line's id. A user message is a `response_item` of
/// role `user` carrying its `turn_id`, and each content item a
/// `provenance.type` in the metadata element of the same index: `user` for
/// a person, `harness` or `agents_md` for what Codex adds.
pub const CODEX_RECORD: crag_core::observe::author::Record = {
    use crag_core::observe::author::{Record, Said, Session, Shape, Store, Text};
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
        // gone ([`kept_turns`]).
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
    }
};

/// Which product.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    ClaudeCode,
    Codex,
    Cursor,
    GrokBuild,
    Copilot,
    GeminiCli,
    Kiro,
    Devin,
    QwenCode,
    FactoryDroid,
    OpenCode,
}

impl Harness {
    pub const ALL: [Harness; 11] = [
        Harness::ClaudeCode,
        Harness::Codex,
        Harness::Cursor,
        Harness::GrokBuild,
        Harness::Copilot,
        Harness::GeminiCli,
        Harness::Kiro,
        Harness::Devin,
        Harness::QwenCode,
        Harness::FactoryDroid,
        Harness::OpenCode,
    ];

    /// THE declaration. Everything harness-specific in crag is here or is a
    /// bug.
    pub fn dialect(self) -> Dialect {
        match self {
            Harness::ClaudeCode => Dialect {
                name: "claude-code",
                display: "Claude Code",
                short: "Claude",
                marker_dir: ".claude",
                config: ".claude/settings.json",
                // Claude Code keeps MCP registrations in a top-level file
                // alongside its own settings, not inside .claude/.
                mcp_config: Some(".claude.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Matcher,
                event_keys: [
                    Some("UserPromptSubmit"),
                    Some("PostToolUse"),
                    Some("PreToolUse"),
                    Some("Stop"),
                ],
                reply_at_prompt: Reply::Text,
                reply_after_tool: Reply::HookSpecificOutput,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: false,
                failure_key: Some("PostToolUseFailure"),
                failed_at: &["error"],
                session_id_at: &["session_id"],
                cwd_at: &["cwd"],
                touched_at: &["tool_input.file_path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name", "hook_event_name"],
                // An MCP tool call's arguments ride in `tool_input` exactly
                // like a file-editing tool's do — `mcp__crag__recall` etc.
                // pass `project` as a named argument, one level deep.
                project_at: &["tool_input.project"],
                // Bash's command line is `tool_input.command`; every tool's
                // arguments are the `tool_input` object itself.
                command_at: &["tool_input.command"],
                arguments_at: &["tool_input"],
                response_at: &["tool_response"],
                start_source_at: &["source"],
                // The fallback: recognised by having none of the others'
                // distinguishing fields, never by a field of its own.
                detect_by: &[],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: Some("*"),
                client_names: &[],
                refuses: Refuses::Permission,
                parent_at: &[],
                child_at: &[],
                author: Author::Recorded(CLAUDE_CODE_RECORD),
            },
            Harness::Codex => Dialect {
                name: "codex",
                display: "Codex",
                short: "Codex",
                marker_dir: ".codex",
                config: ".codex/hooks.json",
                // Codex's MCP servers live in ~/.codex/config.toml, entirely
                // separate from its hooks.json — a different file AND a
                // different format, confirmed against a real installation
                // (a live `[mcp_servers.crag]` table, TOML, sitting beside
                // `[mcp_servers.github]` and hand-maintained sections crag
                // must never reformat).
                mcp_config: Some(".codex/config.toml"),
                mcp_format: McpFormat::Toml,
                mcp_key: &["mcp_servers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Matcher,
                // Both names are Claude Code's, checked against OpenAI's hook
                // docs (learn.chatgpt.com/docs/hooks, read 2026-10-01).
                // Its per-turn `Stop` carries `last_assistant_message`
                // (learn.chatgpt.com/docs/hooks, read 2026-11-28).
                event_keys: [
                    Some("UserPromptSubmit"),
                    Some("PostToolUse"),
                    Some("PreToolUse"),
                    Some("Stop"),
                ],
                reply_at_prompt: Reply::Text,
                // Codex ignores plain stdout after a tool; the envelope's
                // `additionalContext` is added as developer context.
                reply_after_tool: Reply::HookSpecificOutput,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: false,
                failure_key: None,
                failed_at: &[],
                session_id_at: &["session_id", "conversation_id"],
                cwd_at: &["cwd"],
                // Codex edits through `apply_patch`, whose patch text rides
                // in `tool_input.command` and names its files on header
                // lines; `normalize` reads those for that tool (see
                // `apply_patch_paths`). `file_path` covers any other tool
                // that names its file in a field.
                touched_at: &["tool_input.file_path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name", "hook_event_name"],
                // An MCP call's arguments ride in `tool_input` like every
                // other tool's, so a `project` argument is one level deep.
                project_at: &["tool_input.project"],
                // `Bash`'s command line is `tool_input.command`; so is
                // `apply_patch`'s patch text, which `normalize` replaces with
                // the files it touches. Every tool call reaches PostToolUse,
                // so the tool log is whole.
                command_at: &["tool_input.command"],
                arguments_at: &["tool_input"],
                response_at: &["tool_response"],
                start_source_at: &["source"],
                detect_by: &["turn_id"],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: Some("*"),
                client_names: &[],
                refuses: Refuses::Permission,
                parent_at: &[],
                child_at: &[],
                author: Author::Recorded(CODEX_RECORD),
            },
            Harness::Cursor => Dialect {
                name: "cursor",
                display: "Cursor",
                short: "Cursor",
                marker_dir: ".cursor",
                config: ".cursor/hooks.json",
                // `mcpServers.<name>` = `{command, args, env}`, user level
                // beside hooks.json (cursor.com/docs/context/mcp, read
                // 2026-10-18).
                mcp_config: Some(".cursor/mcp.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Flat,
                event_keys: [
                    Some("beforeSubmitPrompt"),
                    // afterFileEdit reports the edited path directly, which is
                    // exactly and only what the working set needs.
                    Some("afterFileEdit"),
                    None,
                    None,
                ],
                reply_at_prompt: Reply::ContinueObject,
                reply_after_tool: Reply::ContinueObject,
                // beforeSubmitPrompt answers only `continue` and
                // `user_message`: it has no field for context
                // (cursor.com/docs/agent/hooks, read 2026-10-18).
                prompt_context: false,
                // afterFileEdit has no output that reaches the model.
                tool_context: false,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: false,
                failure_key: None,
                failed_at: &[],
                session_id_at: &["conversation_id", "session_id"],
                // Cursor has no cwd: it reports the workspace roots instead,
                // and the first is the one the session is anchored to.
                cwd_at: &["cwd", "workspace_roots"],
                touched_at: &["file_path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name", "hook_event_name"],
                project_at: &[],
                // afterFileEdit reports edits alone — never shell calls or
                // reads — so it is not a tool log.
                command_at: &[],
                arguments_at: &[],
                response_at: &[],
                start_source_at: &[],
                detect_by: &["workspace_roots", "conversation_id"],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: Some("*"),
                client_names: &[],
                refuses: Refuses::No,
                parent_at: &[],
                child_at: &[],
                // Unrecorded: Cursor's hook docs name no author field, its
                // transcript lines have no published schema, and `transcript_path`
                // is reported null at beforeSubmitPrompt (checked 2026-12-20).
                author: Author::Unrecorded,
            },
            // Pinned from xai-org/grok-build's own source (crates/codegen/
            // xai-grok-hooks: event.rs, runner/, discovery.rs), read
            // 2026-10-18. Grok also runs the hooks in ~/.claude/settings.json
            // and drops a second copy of a handler with the same event,
            // command and matcher, so crag's entry here is byte-identical to
            // Claude Code's and the payload says which product sent it.
            Harness::GrokBuild => Dialect {
                name: "grok-build",
                display: "Grok Build",
                short: "Grok",
                marker_dir: ".grok",
                config: ".grok/hooks/crag.json",
                // `[mcp_servers.<name>]`; the first definition of a name
                // wins, and config.toml is read before ~/.claude.json.
                mcp_config: Some(".grok/config.toml"),
                mcp_format: McpFormat::Toml,
                mcp_key: &["mcp_servers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Matcher,
                event_keys: [Some("UserPromptSubmit"), Some("PostToolUse"), None, None],
                reply_at_prompt: Reply::HookSpecificOutput,
                reply_after_tool: Reply::HookSpecificOutput,
                // A prompt hook's reply is read for `decision` and `reason`
                // alone: `additionalContext` there is discarded.
                prompt_context: false,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: false,
                // camelCase, with a snake_case copy of most fields for
                // Claude-compatible hooks; `cwd` has only the one spelling.
                failure_key: None,
                failed_at: &[],
                session_id_at: &["sessionId", "session_id"],
                cwd_at: &["cwd", "workspaceRoot"],
                // `search_replace` and `write` both name `file_path`.
                touched_at: &["toolInput.file_path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["toolName", "tool_name"],
                // An MCP call goes through a dispatcher whose arguments sit
                // one level below `toolInput`, deeper than `at` reads.
                project_at: &[],
                command_at: &["toolInput.command"],
                arguments_at: &["toolInput"],
                response_at: &[],
                start_source_at: &[],
                // Claude Code sends `hook_event_name`; only Grok sends the
                // camelCase one, carrying its own snake_case event name.
                detect_by: &["hookEventName"],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: Some("*"),
                client_names: &["grok"],
                refuses: Refuses::No,
                parent_at: &[],
                child_at: &[],
                // Unrecorded: Grok Build records `synthetic_reason` on a user item
                // (xai-grok-sampling-types conversation.rs), but the item is keyed by
                // `prompt_index`, not the hook's `promptId`, and a plan-resume prompt
                // is recorded as human though Grok calls it synthetic (2026-12-20).
                author: Author::Unrecorded,
            },
            // docs.github.com/en/copilot/reference/hooks-configuration, read
            // 2026-10-18. Every `*.json` in ~/.copilot/hooks/ is loaded, with
            // a `version` of 1 and the camelCase events.
            Harness::Copilot => Dialect {
                name: "copilot",
                display: "GitHub Copilot",
                short: "Copilot",
                marker_dir: ".copilot",
                config: ".copilot/hooks/crag.json",
                mcp_config: Some(".copilot/mcp-config.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: Some("local"),
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Flat,
                event_keys: [Some("userPromptSubmitted"), Some("postToolUse"), None, None],
                reply_at_prompt: Reply::AdditionalContext,
                reply_after_tool: Reply::AdditionalContext,
                // "Command and HTTP config-file userPromptSubmitted hooks
                // have their output dropped."
                prompt_context: false,
                tool_context: true,
                // `timeout` is documented as an alias of `timeoutSec`.
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                // The prompt payload is `sessionId`, `timestamp`, `cwd` and
                // `prompt`: nothing Grok does not send too.
                named_in_command: true,
                failure_key: None,
                failed_at: &[],
                session_id_at: &["sessionId"],
                cwd_at: &["cwd"],
                // `view` and `create` name `path`. `toolArgs` has been seen
                // both as an object and as a JSON-encoded string; `normalize`
                // reads either.
                touched_at: &["toolArgs.path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["toolName"],
                project_at: &["toolArgs.project"],
                // An `apply_patch` call's `toolArgs` is the patch text itself.
                command_at: &["toolArgs.command", "toolArgs"],
                arguments_at: &["toolArgs"],
                response_at: &[],
                start_source_at: &[],
                detect_by: &["toolArgs"],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: Some("*"),
                client_names: &["github-copilot"],
                refuses: Refuses::No,
                parent_at: &[],
                child_at: &[],
                // Unrecorded: Copilot's session events carry `source` and
                // `isAutopilotContinuation` on a user message, but its prompt hook
                // names no transcript and no message id to find it by (2026-12-20).
                author: Author::Unrecorded,
            },
            // google-gemini/gemini-cli's source (packages/core/src/hooks/),
            // read 2026-10-18. Hooks are on by default
            // (`hooksConfig.enabled`).
            Harness::GeminiCli => Dialect {
                name: "gemini-cli",
                display: "Gemini CLI",
                short: "Gemini",
                // The settings file, not the directory: ~/.gemini also holds
                // Antigravity's files on a machine that never ran Gemini CLI.
                marker_dir: ".gemini/settings.json",
                config: ".gemini/settings.json",
                mcp_config: Some(".gemini/settings.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Matcher,
                event_keys: [Some("BeforeAgent"), Some("AfterTool"), None, None],
                // stdout must be one JSON object or nothing: plain text is
                // shown to the user as a system message.
                reply_at_prompt: Reply::HookSpecificOutput,
                reply_after_tool: Reply::HookSpecificOutput,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: true,
                // Claude Code's field names, every one of them.
                named_in_command: true,
                failure_key: None,
                failed_at: &["tool_response.error"],
                session_id_at: &["session_id"],
                cwd_at: &["cwd"],
                // `write_file`, `replace` and `read_file` all name `file_path`.
                touched_at: &["tool_input.file_path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name"],
                project_at: &["tool_input.project"],
                command_at: &["tool_input.command"],
                arguments_at: &["tool_input"],
                // `failed_at` already reads `tool_response.error`.
                response_at: &["tool_response"],
                start_source_at: &[],
                detect_by: &[],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: Some("*"),
                client_names: &[],
                refuses: Refuses::No,
                parent_at: &[],
                child_at: &[],
                // Unrecorded: Gemini CLI records no author. A message is `type`
                // user, info, error, warning or gemini, and background-task results
                // and "Please continue." are recorded as `user` (gemini-cli
                // chatRecordingTypes.ts, geminiChat.ts; checked 2026-12-20).
                author: Author::Unrecorded,
            },
            // kiro.dev/docs/hooks, /docs/hooks/types, /docs/hooks/actions,
            // /docs/cli/v3/hooks-migration, /docs/mcp/configuration,
            // /docs/steering, read 2026-12-01. Kiro CLI 3.x loads every
            // `~/.kiro/hooks/*.json`; crag owns `crag.json` there. On exit 0
            // a command's stdout is added to the agent's context (capped at
            // 3,000 characters). The prompt rides in USER_PROMPT; the
            // payload's own `prompt` field is not documented for V3.
            Harness::Kiro => Dialect {
                name: "kiro",
                display: "Kiro",
                short: "Kiro",
                marker_dir: ".kiro",
                config: ".kiro/hooks/crag.json",
                mcp_config: Some(".kiro/settings/mcp.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Kiro,
                event_keys: [Some("UserPromptSubmit"), Some("PostToolUse"), None, None],
                reply_at_prompt: Reply::Text,
                reply_after_tool: Reply::Text,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: true,
                failure_key: None,
                failed_at: &[],
                session_id_at: &["session_id"],
                cwd_at: &["cwd"],
                touched_at: &["tool_input.file_path", "tool_input.path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name", "hook_event_name"],
                project_at: &["tool_input.project"],
                command_at: &["tool_input.command"],
                arguments_at: &["tool_input"],
                response_at: &["tool_response"],
                start_source_at: &[],
                detect_by: &[],
                detect_env: &[],
                env_fields: &[("prompt", "USER_PROMPT")],
                tool_matcher: Some("*"),
                client_names: &[],
                refuses: Refuses::No,
                parent_at: &[],
                child_at: &[],
                // Unrecorded: Kiro's prompt hook names no transcript or turn, and its
                // session files have no published schema (checked 2026-12-20).
                author: Author::Unrecorded,
            },
            // Devin Desktop (formerly Windsurf) and Devin CLI share one
            // format (docs.devin.ai/cli/extensibility/hooks/overview.md,
            // lifecycle-hooks.md, mcp/configuration.md; docs.devin.ai/desktop/
            // cascade/hooks, read 2026-12-01). "Hooks from .claude/ paths are
            // loaded when read_config_from.claude is enabled (the default)",
            // so crag's hooks for Devin ARE Claude Code's, in
            // ~/.claude/settings.json, entry for entry: installing either
            // writes the same file. The payload has no `cwd`; Devin sets
            // DEVIN_PROJECT_DIR to the project root, which also says which
            // product is speaking.
            Harness::Devin => Dialect {
                name: "devin",
                display: "Devin (Windsurf)",
                short: "Devin",
                marker_dir: "{config}/devin",
                config: ".claude/settings.json",
                mcp_config: Some("{config}/devin/mcp_config.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Matcher,
                event_keys: [
                    Some("UserPromptSubmit"),
                    Some("PostToolUse"),
                    Some("PreToolUse"),
                    Some("Stop"),
                ],
                reply_at_prompt: Reply::HookSpecificOutput,
                reply_after_tool: Reply::HookSpecificOutput,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: false,
                // The same entries as Claude Code's, including its failure
                // key, so installing one never strips the other's.
                failure_key: Some("PostToolUseFailure"),
                failed_at: &["tool_response.error"],
                session_id_at: &["session_id"],
                cwd_at: &["cwd"],
                touched_at: &["tool_input.file_path", "tool_input.path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name", "hook_event_name"],
                project_at: &["tool_input.project"],
                command_at: &["tool_input.command"],
                arguments_at: &["tool_input"],
                response_at: &["tool_response"],
                start_source_at: &[],
                detect_by: &[],
                detect_env: &["DEVIN_PROJECT_DIR"],
                env_fields: &[("cwd", "DEVIN_PROJECT_DIR")],
                tool_matcher: Some("*"),
                // `rmcp` is what its CLI says (3000.18.2), and `windsurf-client` the
                // editor it was before.
                client_names: &["windsurf", "rmcp"],
                refuses: Refuses::Decision,
                parent_at: &[],
                child_at: &[],
                // Unrecorded: Devin's prompt hook gives a `prompt_id` but no
                // transcript, and no author field is documented in its local
                // session stores (checked 2026-12-20).
                author: Author::Unrecorded,
            },
            // qwenlm.github.io/qwen-code-docs/en/users/features/hooks,
            // configuration/settings, features/mcp; QwenLM/qwen-code
            // packages/core/src/config/storage.ts, read 2026-12-01. Claude's
            // matcher shape under `hooks` in ~/.qwen/settings.json, on by
            // default. Plain stdout at the prompt reaches the model; after a
            // tool only `hookSpecificOutput.additionalContext` does.
            Harness::QwenCode => Dialect {
                name: "qwen-code",
                display: "Qwen Code",
                short: "Qwen",
                marker_dir: ".qwen",
                config: ".qwen/settings.json",
                mcp_config: Some(".qwen/settings.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: None,
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Matcher,
                // `Stop` carries `last_assistant_message` and the common
                // `transcript_path` (packages/core/src/hooks/types.ts,
                // StopInput): a turn's end is where its prompt's author is
                // read, Qwen recording a prompt after UserPromptSubmit runs.
                event_keys: [
                    Some("UserPromptSubmit"),
                    Some("PostToolUse"),
                    None,
                    Some("Stop"),
                ],
                reply_at_prompt: Reply::Text,
                reply_after_tool: Reply::HookSpecificOutput,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                // Its payload is Claude's plus `timestamp`; named, so a
                // Claude-shaped payload is never guessed at.
                named_in_command: true,
                failure_key: None,
                failed_at: &[],
                session_id_at: &["session_id"],
                cwd_at: &["cwd"],
                touched_at: &["tool_input.file_path", "tool_input.path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name", "hook_event_name"],
                project_at: &["tool_input.project"],
                command_at: &["tool_input.command"],
                arguments_at: &["tool_input"],
                response_at: &["tool_response"],
                start_source_at: &[],
                detect_by: &[],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: Some("*"),
                client_names: &["qwen"],
                refuses: Refuses::No,
                parent_at: &[],
                child_at: &[],
                author: Author::Recorded(QWEN_CODE_RECORD),
            },
            // docs.factory.com/cli/configuration/hooks-guide, /mcp,
            // /agents-md, read 2026-12-01. The hook map sits under `hooks` in
            // ~/.factory/settings.json. A matcher is a JS regex, so crag
            // writes none (an omitted matcher matches every tool). Plain
            // stdout at the prompt is context; after a tool only
            // `hookSpecificOutput.additionalContext` reaches the model.
            Harness::FactoryDroid => Dialect {
                name: "factory-droid",
                display: "Factory Droid",
                short: "Droid",
                marker_dir: ".factory",
                config: ".factory/settings.json",
                mcp_config: Some(".factory/mcp.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcpServers", "crag"],
                mcp_type: Some("stdio"),
                mcp_argv: false,
                mcp_tool_prefix: CRAG_TOOL_PREFIX,
                patch_tools: &[APPLY_PATCH],
                shape: Shape::Matcher,
                event_keys: [Some("UserPromptSubmit"), Some("PostToolUse"), None, None],
                reply_at_prompt: Reply::Text,
                reply_after_tool: Reply::HookSpecificOutput,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: true,
                failure_key: None,
                failed_at: &[],
                session_id_at: &["session_id"],
                cwd_at: &["cwd"],
                touched_at: &["tool_input.file_path", "tool_input.path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name", "hook_event_name"],
                project_at: &["tool_input.project"],
                command_at: &["tool_input.command"],
                arguments_at: &["tool_input"],
                response_at: &["tool_response"],
                start_source_at: &[],
                detect_by: &[],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: None,
                client_names: &["factory", "droid"],
                refuses: Refuses::No,
                parent_at: &[],
                child_at: &[],
                // Unrecorded: Factory's docs say its prompt hook does not run in a
                // Task subagent's session or for a background result, but not every
                // automatic path is covered, and its transcript lines have no
                // documented author field (checked 2026-12-20).
                author: Author::Unrecorded,
            },
            // OpenCode 1.x and 2.x, the CLI and the desktop app alike
            // (opencode.ai/docs: config, plugins, build/plugins,
            // mcp-servers, instructions, migrate-v1; anomalyco/opencode at
            // v1.19.6 and v2.6.4). It has no hook config: its hooks are
            // plugin functions, and every `.js` file in
            // ~/.config/opencode/plugins/ is loaded at start, by both. One
            // module serves both APIs (1.x calls its `server`, 2.x its
            // `setup`). Its config directory is ~/.config/opencode on every
            // OS, Windows included, never AppData.
            //
            // The plugin builds each payload itself, so the fields below are
            // the contract between it (src/opencode/crag.js) and this
            // declaration, both crag's: Claude Code's names, where OpenCode's
            // own arguments (`filePath` in 1.x, `path` in 2.x, `patchText`)
            // ride inside `tool_input` as OpenCode sends them.
            Harness::OpenCode => Dialect {
                name: "opencode",
                display: "OpenCode",
                short: "OpenCode",
                marker_dir: ".config/opencode",
                config: ".config/opencode/plugins/crag.js",
                // `mcp.<name>` = `{type: "local", command: [argv…]}` in the
                // global config: the 1.x shape, which 2.x reads as well.
                mcp_config: Some(".config/opencode/opencode.json"),
                mcp_format: McpFormat::Json,
                mcp_key: &["mcp", "crag"],
                mcp_type: Some("local"),
                mcp_argv: true,
                // OpenCode names an MCP tool `<server>_<tool>`.
                mcp_tool_prefix: "crag_",
                // 1.x calls it `apply_patch`, 2.x `patch`; both take the
                // patch as `patchText`.
                patch_tools: &[APPLY_PATCH, "patch"],
                shape: Shape::Plugin(include_str!("opencode/crag.js")),
                // The 1.x plugin hooks each moment maps to; 2.x's are the
                // session `prompt` and `context` hooks, the tool
                // `execute.before` and `execute.after` hooks and the
                // `session.status` event. Either way, what crag says before
                // a tool has nowhere to go until its result, so it rides
                // with that; what it says at a prompt rides with the turn's
                // messages.
                event_keys: [
                    Some("chat.message"),
                    Some("tool.execute.after"),
                    Some("tool.execute.before"),
                    Some("session.idle"),
                ],
                // The plugin hands the model what the hook prints, as it is.
                reply_at_prompt: Reply::Text,
                reply_after_tool: Reply::Text,
                prompt_context: true,
                tool_context: true,
                timeouts: [8, 5, 3, 3],
                timeout_ms: false,
                named_in_command: true,
                // A failed call never reaches 1.x's `tool.execute.after`;
                // the plugin reports it from the bus event that carries the
                // tool part's error. 2.x hands it to `execute.after`.
                failure_key: Some("message.part.updated"),
                failed_at: &["error"],
                session_id_at: &["session_id"],
                cwd_at: &["cwd"],
                touched_at: &["tool_input.filePath", "tool_input.path"],
                prompt_at: &["prompt"],
                reply_at: &["last_assistant_message"],
                tool_at: &["tool_name"],
                project_at: &["tool_input.project"],
                // The shell tool (`bash` in 1.x, `shell` in 2.x) carries
                // `command`; the patch tool carries `patchText`, in Codex's
                // format, and `normalize` reads its files from it.
                command_at: &["tool_input.command", "tool_input.patchText"],
                arguments_at: &["tool_input"],
                response_at: &["tool_response"],
                start_source_at: &[],
                detect_by: &[],
                detect_env: &[],
                env_fields: &[],
                tool_matcher: None,
                client_names: &[],
                refuses: Refuses::Plugin,
                // crag's plugin writes both: OpenCode runs a subagent in a session of
                // its own.
                parent_at: &["parent_session_id"],
                child_at: &["child_session_id"],
                author: Author::Typed(Some(OPENCODE_RECORD)),
            },
        }
    }

    pub fn name(self) -> &'static str {
        self.dialect().name
    }

    /// The harness a payload that names no one and carries no tell is read
    /// as. A harness named in its own command is never guessed at.
    fn is_fallback(self) -> bool {
        let d = self.dialect();
        d.detect_by.is_empty() && d.detect_env.is_empty() && !d.named_in_command
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.name() == name)
    }

    /// The harness an MCP client is, by the name it gives itself, which can say
    /// more than the harness's own: Codex calls itself `codex-mcp-client`.
    pub fn of_client(client: &str) -> Option<Self> {
        let client = client.to_lowercase();
        Self::ALL.into_iter().find(|h| {
            let known = h.dialect().client_names.iter();
            std::iter::once(&h.name()).chain(known).any(|name| {
                let more = client.strip_prefix(name);
                more.is_some_and(|more| more.is_empty() || more.starts_with(['-', '_', ' ']))
            })
        })
    }

    /// Whether a hook of crag's runs after a call of crag's own tools, so that a note
    /// saved in a session crag leaves alone can be taken back.
    pub fn sees_a_save(self) -> bool {
        Event::PostTool.key_for(self).is_some() && !self.dialect().arguments_at.is_empty()
    }

    /// Whether a save through this MCP client is followed by a hook that says
    /// which session made it: the client itself cannot.
    pub fn says_which_session(client: &str) -> bool {
        Self::of_client(client).is_some_and(|h| Event::PostTool.key_for(h).is_some())
    }

    pub fn config_path(self, home: &Path) -> PathBuf {
        join_rel(home, self.dialect().config)
    }

    pub fn mcp_config_path(self, home: &Path) -> Option<PathBuf> {
        self.dialect().mcp_config.map(|p| join_rel(home, p))
    }

    /// Whether this harness is present, judged by the shape of what it leaves
    /// on disk rather than by asking.
    pub fn is_present(self, home: &Path) -> bool {
        join_rel(home, self.dialect().marker_dir).exists()
    }
}

/// Every supported agent and what crag does in it, derived from the
/// declarations above: the ONE list of supported agents. `crag agents --json`
/// prints it, the repository keeps it as `agents.json` (a test fails when the
/// two differ), and the site, the setup prompt and the docs are built from that
/// file. Adding an agent is adding a `Dialect`; every surface follows.
pub fn catalog() -> Value {
    let agents: Vec<Value> = Harness::ALL
        .into_iter()
        .map(|h| {
            let d = h.dialect();
            json!({
                "id": d.name,
                "name": d.display,
                "short": d.short,
                // Notes put in front of the agent with each prompt.
                "notes_with_prompt": d.prompt_context && d.event_keys[0].is_some(),
                // Notes delivered after a tool call (a file opened or edited).
                "notes_after_tool": d.tool_context && d.event_keys[1].is_some(),
                // The save and recall tools, over MCP.
                "save_and_recall": d.mcp_config.is_some(),
                // What it saw and did is recorded for every agent with hooks.
                "records_session": d.event_keys.iter().any(Option::is_some),
                "instructions": crate::instructions::path_for(h, Path::new("~")).is_some(),
            })
        })
        .collect();
    json!({ "version": env!("CARGO_PKG_VERSION"), "agents": agents })
}

/// Join a forward-slash, home-relative declaration onto a real directory.
///
/// A declaration starting `{config}/` is under the per-user config
/// directory: `~/.config` on macOS and Linux, `~/AppData/Roaming` (APPDATA)
/// on Windows, for products that follow that split.
fn join_rel(home: &Path, rel: &str) -> PathBuf {
    let (base, rel) = match rel.strip_prefix("{config}/") {
        Some(rest) if cfg!(windows) => (home.join("AppData").join("Roaming"), rest),
        Some(rest) => (home.join(".config"), rest),
        None => (home.to_path_buf(), rel),
    };
    rel.split('/').fold(base, |p, seg| p.join(seg))
}

/// The two moments crag needs, named once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Put what is relevant in front of the agent, before it answers.
    Prompt,
    /// Record what the agent just touched.
    PostTool,
    /// Before a tool runs: re-read what the memories the call names were
    /// based on, and say before the action what reads differently.
    PreTool,
    /// The agent finished its turn: what it answered is recorded, so the
    /// next prompt is searched with the reply it answers.
    Reply,
}

impl Event {
    /// In declaration order, which is also the order `Dialect::event_keys` is
    /// indexed by. The two must not drift, and a test pins them together.
    pub const ALL: [Event; 4] = [Event::Prompt, Event::PostTool, Event::PreTool, Event::Reply];

    pub fn as_str(self) -> &'static str {
        match self {
            Event::Prompt => "prompt",
            Event::PostTool => "post-tool",
            Event::PreTool => "pre-tool",
            Event::Reply => "reply",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == s)
    }

    /// The moment as a sentence names it: `prompt`, `post tool`.
    pub fn words(self) -> String {
        self.as_str().replace('-', " ")
    }

    /// The seconds one harness gives this moment's hook.
    pub fn timeout_for(self, harness: Harness) -> u64 {
        harness.dialect().timeouts[self.slot()]
    }

    /// How long this moment's hook waits on the daemon: two thirds of what
    /// the harness gives it, so the hook always outlives its own request.
    pub fn wait_for(self, harness: Harness) -> std::time::Duration {
        std::time::Duration::from_secs(self.timeout_for(harness) * 2 / 3)
    }

    /// This event's position in `Dialect::event_keys`.
    fn slot(self) -> usize {
        Self::ALL.iter().position(|e| *e == self).unwrap_or(0)
    }

    /// What one harness calls this moment, per its declaration.
    pub fn key_for(self, harness: Harness) -> Option<&'static str> {
        harness.dialect().event_keys[self.slot()]
    }

    /// Every key this moment's hook is installed under: its own, and for the
    /// post-tool moment the harness's failure event too.
    pub fn keys_for(self, harness: Harness) -> Vec<&'static str> {
        let failure = match self {
            Event::PostTool => harness.dialect().failure_key,
            Event::Prompt | Event::PreTool | Event::Reply => None,
        };
        self.key_for(harness).into_iter().chain(failure).collect()
    }
}

/// One hook payload, after the dialect is stripped off.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Incoming {
    pub session_id: Option<String>,
    /// Where the agent is standing. Every harness supplies this in some form,
    /// and it is what the project is resolved from.
    pub cwd: Option<PathBuf>,
    /// Every folder the payload says the session stands in: an editor can have
    /// several open. What decides whether crag may be there reads all of them.
    pub places: Vec<PathBuf>,
    /// The session this one works for ([`Dialect::parent_at`]).
    pub parent: Option<String>,
    /// The session of the subagent whose answer this is ([`Dialect::child_at`]).
    pub child: Option<String>,
    pub prompt: Option<String>,
    /// What the agent answered, when its turn ended.
    pub reply: Option<String>,
    /// Absolute paths the agent just touched.
    pub touched: Vec<PathBuf>,
    pub tool: Option<String>,
    /// The `project` argument of an MCP tool call, if this harness's payload
    /// carries one. A memory-only call (recall/save/report/retire)
    /// touches no file, so this is the only way it can expand a session's
    /// working set at all.
    pub project: Option<String>,
    /// This call, as the tool log records it — `Some` only when the harness
    /// declares where a call's arguments ride and this payload carries them.
    pub call: Option<LoggedCall>,
    /// A shell call's command line, when this payload carries one.
    pub command: Option<String>,
    /// All of it, for a harness that gives it in parts.
    pub whole_command: String,
    /// Every string in the arguments of the call, and the files it touched.
    pub arguments: Vec<String>,
    /// Why a session started (`startup`, `resume`, ...), when the harness's
    /// prompt payload declares it.
    pub start_source: Option<String>,
    /// Whether the call failed: `Some` only for a harness that says
    /// ([`Dialect::failed_at`]).
    pub failed: Option<bool>,
    /// What the tool returned, as text ([`response_text`]). `None` where the
    /// harness does not say.
    pub response: Option<String>,
    /// Who wrote the prompt, as the harness records it ([`said_by`]):
    /// [`crag_core::observe::OPERATOR`] for a person. `None` where the
    /// harness does not say.
    pub said_by: Option<String>,
}

/// One tool call as the tool log records it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoggedCall {
    pub tool: String,
    /// The command for a shell call, else the file path for a file tool,
    /// else the call's arguments as compact JSON. Unscrubbed: the log
    /// scrubs on write.
    pub subject: Option<String>,
    /// Whether the call succeeded, when the harness says.
    pub ok: Option<bool>,
}

/// One declared field, resolved against a payload.
///
/// A field is dotted for at most one level of nesting (`tool_input.file_path`)
/// because that is as deep as any harness puts anything crag needs. A field
/// naming an ARRAY yields its first string element, which is how Cursor's
/// `workspace_roots` becomes a working directory.
fn at(v: &Value, field: &str) -> Option<String> {
    let found = match field.split_once('.') {
        Some((outer, inner)) => v.get(outer)?.get(inner)?,
        None => v.get(field)?,
    };
    match found {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.first()?.as_str().map(str::to_string),
        _ => None,
    }
}

/// The first of `fields` that payload `v` carries, as a string.
pub fn field(v: &Value, fields: &[&str]) -> Option<String> {
    first(v, fields)
}

/// The first of several declared fields that this payload actually carries.
fn first(v: &Value, fields: &[&str]) -> Option<String> {
    fields.iter().find_map(|f| at(v, f))
}

/// Which harness sent this payload, judged by which of its declared
/// `detect_by` fields are present.
///
/// A hook is spawned with a payload and, on some products, no `--harness`
/// flag naming the sender. This is the same declaration discipline as
/// everything else in [`Dialect`]: identity comes from what each harness
/// DECLARES as its tell, never from a hand-written ladder that a fourth
/// product would need its own edit to.
///
/// Exactly one harness declares an empty `detect_by` — the fallback, tried
/// last, for the one payload shape with no distinguishing field of its own.
pub fn detect_from_payload(v: &Value) -> Harness {
    detect_with(v, &|k| std::env::var_os(k).is_some())
}

/// [`detect_from_payload`], reading the environment through `has_env`: a
/// harness whose declared variable is set wins before any payload field.
pub fn detect_with(v: &Value, has_env: &dyn Fn(&str) -> bool) -> Harness {
    if let Some(h) = Harness::ALL
        .into_iter()
        .find(|h| h.dialect().detect_env.iter().any(|k| has_env(k)))
    {
        return h;
    }
    Harness::ALL
        .into_iter()
        .find(|h| {
            let by = h.dialect().detect_by;
            !by.is_empty() && by.iter().any(|f| v.get(*f).is_some())
        })
        .unwrap_or_else(|| {
            Harness::ALL
                .into_iter()
                .find(|h| h.is_fallback())
                .expect("exactly one harness declares the empty fallback")
        })
}

/// Read one harness's payload into the shape the loop actually uses.
///
/// Every field consulted is one this harness DECLARES, so what crag believes
/// about a payload is written down rather than accumulated as a pile of
/// fallbacks. When a harness changes where it puts something, the fix is the
/// declaration.
///
/// Fail-soft everywhere: a field that is missing or shaped unexpectedly yields
/// `None`, never an error. A hook that refuses to parse is a hook that breaks
/// the session it was supposed to help.
pub fn normalize(harness: Harness, v: &Value) -> Incoming {
    normalize_with(harness, v, &|k| std::env::var(k).ok())
}

/// [`normalize`], reading the environment through `env`: a field the harness
/// puts in a variable instead of the payload ([`Dialect::env_fields`]) is
/// filled from it when the payload lacks it.
pub fn normalize_with(
    harness: Harness,
    v: &Value,
    env: &dyn Fn(&str) -> Option<String>,
) -> Incoming {
    let d = harness.dialect();
    let mut v = v.clone();
    if let Some(obj) = v.as_object_mut() {
        for (field, var) in d.env_fields {
            if !obj.contains_key(*field) {
                if let Some(value) = env(var).filter(|s| !s.is_empty()) {
                    obj.insert(field.to_string(), Value::String(value));
                }
            }
        }
    }
    let v = &v;
    let decoded = decode_encoded_objects(v, &d);
    let v = &decoded;
    let tool = first(v, d.tool_at).map(|t| match t.strip_prefix(d.mcp_tool_prefix) {
        // Only crag's own tools: another server whose name starts the same
        // way (`crag_dev_save`) keeps its name.
        Some(rest)
            if d.mcp_tool_prefix != CRAG_TOOL_PREFIX && crate::mcp::AGENT_TOOLS.contains(&rest) =>
        {
            format!("{CRAG_TOOL_PREFIX}{rest}")
        }
        _ => t,
    });
    // Cursor on Windows writes a folder as `/c:/work`.
    let folder = |path: String| PathBuf::from(crag_core::paths::without_slash(&path));
    let cwd = first(v, d.cwd_at).map(folder);
    let named = d.cwd_at.iter().filter_map(|f| raw_at(v, f));
    let places = named.flat_map(strings).map(folder).collect();
    // `apply_patch` names its files inside the patch text rather than in a
    // field, so the text is read for them: every file of a multi-file patch,
    // joined onto the payload's cwd when written relative.
    let patched: Option<Vec<String>> = tool
        .as_deref()
        .filter(|t| d.patch_tools.contains(t))
        .and_then(|_| first(v, d.command_at))
        .map(|text| apply_patch_paths(&text));
    let touched: Vec<PathBuf> = match &patched {
        Some(paths) => paths
            .iter()
            .map(|p| match &cwd {
                Some(cwd) if Path::new(p).is_relative() => cwd.join(p),
                _ => PathBuf::from(p),
            })
            .collect(),
        // Grok's `search_replace` takes a workspace-relative path as readily
        // as an absolute one.
        None => first(v, d.touched_at)
            .map(|p| match &cwd {
                Some(cwd) if Path::new(&p).is_relative() => cwd.join(p),
                _ => folder(p),
            })
            .into_iter()
            .collect(),
    };
    let failed = (!d.failed_at.is_empty()).then(|| {
        d.failed_at.iter().any(|f| match raw_at(v, f) {
            None | Some(Value::Null) => false,
            Some(Value::String(e)) => !e.trim().is_empty(),
            Some(_) => true,
        })
    });
    let call = match (d.arguments_at.iter().find_map(|f| raw_at(v, f)), &tool) {
        (Some(arguments), Some(tool)) => Some(LoggedCall {
            tool: tool.clone(),
            // A patch's subject is the files it touched, never the patch
            // text: a rule about an edit asks which file, and the text would
            // be cut at the log's cap before a later file was named.
            subject: patched
                .as_ref()
                .map(|paths| paths.join(" "))
                .filter(|s| !s.is_empty())
                .or_else(|| first(v, d.command_at))
                .or_else(|| touched.first().map(crag_core::paths::slash))
                .or_else(|| serde_json::to_string(&canonical(arguments.clone())).ok()),
            ok: failed.map(|f| !f),
        }),
        _ => None,
    };
    let arguments = d.arguments_at.iter().find_map(|f| raw_at(v, f));
    let mut arguments = arguments.map(strings).unwrap_or_default();
    arguments.extend(touched.iter().map(crag_core::paths::slash));
    let command = d.command_at.iter().find_map(|f| raw_at(v, f));
    let command = command.filter(|v| !v.is_object());
    let whole_command = command.filter(|_| patched.is_none()).map(strings);
    Incoming {
        session_id: first(v, d.session_id_at),
        cwd,
        places,
        parent: first(v, d.parent_at).filter(|id| !id.is_empty()),
        child: first(v, d.child_at).filter(|id| !id.is_empty()),
        whole_command: whole_command.unwrap_or_default().join("\n"),
        arguments,
        prompt: first(v, d.prompt_at),
        reply: first(v, d.reply_at),
        touched,
        tool,
        project: first(v, d.project_at),
        call,
        // A patch's text is not a command line; its files are in `touched`.
        command: first(v, d.command_at).filter(|_| patched.is_none()),
        start_source: first(v, d.start_source_at),
        failed,
        response: d
            .response_at
            .iter()
            .find_map(|f| raw_at(v, f))
            .map(response_text)
            .filter(|t| !t.trim().is_empty()),
        said_by: None,
    }
}

/// Who wrote the prompt of payload `v`, as `harness` records it
/// ([`Dialect::author`]). `None` for a payload with no prompt, a harness
/// that records no author, or a turn its transcript does not hold.
pub fn said_by(harness: Harness, v: &Value, prompt: &str) -> Option<String> {
    match harness.dialect().author {
        Author::Unrecorded => None,
        Author::Typed(_) => Some(crag_core::observe::OPERATOR.to_string()),
        Author::Recorded(record) => {
            let path = first(v, record.path_at).filter(|p| !p.is_empty())?;
            let turn = first(v, record.turn_at).filter(|t| !t.is_empty())?;
            crag_core::observe::author::turn_author(Path::new(&path), &record, &turn, prompt)
        }
    }
}

/// `v` with every object's keys in sorted order, at every depth: one
/// spelling for one value, whatever order it arrived in. crag's maps keep
/// the order keys were written in, so a config it edits keeps the person's
/// order; where a value is compared or hashed, it is this form.
pub fn canonical(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, canonical(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

/// A tool result as text: a string as it is, anything else as every string
/// inside it, depth first, one per line. A file read is its content and a
/// shell call its output, without the JSON around them.
pub fn response_text(v: &Value) -> String {
    strings(v).join("\n")
}

/// Every string inside `v` that says something, depth first.
pub fn strings(v: &Value) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) if !s.trim().is_empty() => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            Value::Object(o) => o.values().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut out);
    out
}

/// Codex's file-editing tool. Its `tool_input.command` is the patch text,
/// not a shell command line.
pub const APPLY_PATCH: &str = "apply_patch";

/// The files one `apply_patch` text touches, in order of first mention,
/// forward-slash, spelled as the patch spells them.
///
/// The format, per OpenAI's docs: `*** Update File: <path>`, `*** Add File:
/// <path>` and `*** Delete File: <path>` headers, an Update optionally
/// followed by `*** Move to: <path>` naming where the file went. Every
/// header counts, the destination of a move included: a rule about a file
/// is about either spelling of it. Every other line is hunk content.
pub fn apply_patch_paths(patch: &str) -> Vec<String> {
    const HEADERS: [&str; 4] = [
        "*** Update File:",
        "*** Add File:",
        "*** Delete File:",
        "*** Move to:",
    ];
    let mut out: Vec<String> = Vec::new();
    for line in patch.lines() {
        let Some(path) = HEADERS
            .iter()
            .find_map(|h| line.trim_end().strip_prefix(h))
            .map(str::trim)
            .filter(|p| !p.is_empty())
        else {
            continue;
        };
        let path = crag_core::paths::slash(path);
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// The payload with every declared outer field that arrived as a
/// JSON-encoded OBJECT, as a string, decoded in place. Copilot CLI has been
/// seen sending `toolArgs` both ways. A string that is not an encoded object
/// (a patch, a truncated input) is left as the string it is.
fn decode_encoded_objects(v: &Value, d: &Dialect) -> Value {
    let mut out = v.clone();
    let outers = [d.touched_at, d.project_at, d.command_at, d.arguments_at]
        .into_iter()
        .flatten()
        .filter_map(|f| f.split_once('.').map(|(o, _)| o));
    for outer in outers {
        let Some(Value::String(text)) = out.get(outer) else {
            continue;
        };
        if let Ok(parsed @ Value::Object(_)) = serde_json::from_str::<Value>(text) {
            out[outer] = parsed;
        }
    }
    out
}

/// One declared field as the raw JSON it is, at most one level deep — for a
/// field whose value is an object rather than a string.
fn raw_at<'a>(v: &'a Value, field: &str) -> Option<&'a Value> {
    match field.split_once('.') {
        Some((outer, inner)) => v.get(outer)?.get(inner),
        None => v.get(field),
    }
}

/// What crag prints back, and how each harness wants to hear it.
///
/// Both moments can inject: the submission of a prompt, and, once per check
/// per session, the tool call that touched what a check reads. With nothing
/// to say crag prints nothing at all.
pub fn render_context(harness: Harness, event: Event, context: &str) -> String {
    if context.is_empty() {
        return String::new();
    }
    let d = harness.dialect();
    let reply = match event {
        Event::Prompt => d.reply_at_prompt,
        Event::PostTool | Event::PreTool | Event::Reply => d.reply_after_tool,
    };
    match reply {
        // Plain text on stdout, appended as context. The JSON envelope is only
        // required where the harness documents one; sending it where it is not
        // expected prints the envelope to the user.
        Reply::Text => context.to_string(),
        Reply::HookSpecificOutput => json!({
            "hookSpecificOutput": {
                "hookEventName": event.key_for(harness).unwrap_or("PostToolUse"),
                "additionalContext": context,
            }
        })
        .to_string(),
        // A harness that PARSES stdout errors on anything else, so a
        // plain-text reply there surfaces as a parse failure rather than as
        // context.
        Reply::ContinueObject => {
            json!({ "continue": true, "additional_context": context }).to_string()
        }
        Reply::AdditionalContext => json!({ "additionalContext": context }).to_string(),
    }
}

/// What a pre-tool hook prints so that the call is not made, with `why` for the agent.
/// Nothing for a harness that cannot be told.
pub fn render_refusal(harness: Harness, why: &str) -> String {
    match harness.dialect().refuses {
        Refuses::No => String::new(),
        Refuses::Permission => json!({
            "hookSpecificOutput": {
                "hookEventName": Event::PreTool.key_for(harness).unwrap_or("PreToolUse"),
                "permissionDecision": "deny",
                "permissionDecisionReason": why,
            }
        })
        .to_string(),
        Refuses::Decision => json!({ "decision": "block", "reason": why }).to_string(),
        Refuses::Plugin => format!("{REFUSED}{why}"),
    }
}

/// One argument of a tool call by its name, when it is a string.
pub fn argument(harness: Harness, v: &Value, name: &str) -> Option<String> {
    let d = harness.dialect();
    let v = decode_encoded_objects(v, &d);
    let mut whole = d.arguments_at.iter().filter_map(|f| raw_at(&v, f));
    let found = whole.find_map(|arguments| match arguments {
        // Copilot CLI has been seen sending them as text.
        Value::String(text) => serde_json::from_str::<Value>(text).ok()?[name]
            .as_str()
            .map(String::from),
        other => other[name].as_str().map(String::from),
    });
    found.filter(|text| !text.trim().is_empty())
}

/// Which of crag's own tools a hook was run for, by the name its harness has for it:
/// `mcp__crag__save`, `mcp_crag_save`, `crag-save`, `crag__save`.
pub fn crag_call(tool: &str) -> Option<&'static str> {
    let plain = tool
        .to_lowercase()
        .replace(|c: char| !c.is_alphanumeric(), " ");
    let mut words = plain.split_whitespace().rev();
    let (last, server) = (words.next()?, words.next()?);
    let known = crate::mcp::AGENT_TOOLS.into_iter();
    known
        .filter(|_| server == "crag")
        .find(|tool| *tool == last)
}

/// The hook entry crag installs, in each harness's own schema.
/// How the binary is spelled inside a hook command.
///
/// FORWARD SLASHES, on every OS, quoted when the path contains a space.
/// Harnesses spawn a hook command through a shell, and on Windows that shell
/// may be either cmd.exe or a POSIX one — measured here: `sh -c` cannot run a
/// backslash path at all, because backslash is its escape character, and fails
/// with "No such file or directory" while the binary sits right there. Windows
/// itself accepts forward slashes in an executable path, and so does every
/// POSIX shell, so one spelling is correct in both.
fn command_path(exe: &str) -> String {
    let exe = crag_core::paths::slash(exe);
    if exe.contains(' ') {
        format!("\"{exe}\"")
    } else {
        exe
    }
}

/// Every entry one moment installs: under its own key, and for the post-tool
/// moment under the harness's failure key too, with the same command.
fn entries_for(harness: Harness, exe: &str, event: Event) -> Vec<(String, Value)> {
    event
        .keys_for(harness)
        .into_iter()
        .filter_map(|key| entry_under(harness, exe, event, key))
        .collect()
}

#[cfg(test)]
fn entry_for(harness: Harness, exe: &str, event: Event) -> Option<(String, Value)> {
    entry_under(harness, exe, event, event.key_for(harness)?)
}

fn entry_under(harness: Harness, exe: &str, event: Event, key: &str) -> Option<(String, Value)> {
    let d = harness.dialect();
    let mut command = format!("{} hook {}", command_path(exe), event.as_str());
    if d.named_in_command {
        command.push_str(&format!(" --harness {}", d.name));
    }
    let timeout = event.timeout_for(harness) * if d.timeout_ms { 1000 } else { 1 };
    Some(match d.shape {
        // Nested: groups, each with a hooks array. A `matcher` names WHICH
        // TOOL, so it belongs on the one moment that has a tool — and only
        // there. Claude Code documents UserPromptSubmit as having no matcher
        // support at all, and an omitted matcher as the match-everything
        // shape for every event. Writing `"matcher": "*"` onto the three
        // tool-less moments left them installed and never dispatched.
        Shape::Matcher if event != Event::Prompt => (
            key.to_string(),
            match d.tool_matcher {
                Some(m) => json!({ "matcher": m, "hooks": [
                    { "type": "command", "command": command, "timeout": timeout }
                ] }),
                None => json!({ "hooks": [
                    { "type": "command", "command": command, "timeout": timeout }
                ] }),
            },
        ),
        Shape::Kiro => {
            let mut e = json!({
                "name": format!("crag-{}", event.as_str()),
                "trigger": key,
                "action": { "type": "command", "command": command },
                "timeout": timeout,
                "enabled": true,
            });
            if event != Event::Prompt {
                if let Some(m) = d.tool_matcher {
                    e["matcher"] = json!(m);
                }
            }
            (key.to_string(), e)
        }
        Shape::Matcher => (
            key.to_string(),
            json!({ "hooks": [{ "type": "command", "command": command, "timeout": timeout }] }),
        ),
        // Flat: the event maps straight to a list of entries.
        Shape::Flat => (
            key.to_string(),
            json!({ "command": command, "timeout": timeout }),
        ),
        // A plugin spawns the binary itself, with no shell between: the
        // arguments as a list, and the seconds it waits for them.
        Shape::Plugin(_) => {
            let mut args = vec!["hook".to_string(), event.as_str().to_string()];
            if d.named_in_command {
                args.extend(["--harness".to_string(), d.name.to_string()]);
            }
            (key.to_string(), json!({ "args": args, "timeout": timeout }))
        }
    })
}

/// The configuration a [`Shape::Plugin`] module is written with: the binary
/// it spawns, forward-slash, and for each moment the harness declares, keyed
/// by crag's name for it (`prompt`, `post-tool`, ...), the arguments and
/// seconds of its run. Keyed by moment, not by the harness's hook names, so
/// one module serves every plugin API the harness has.
fn plugin_config(harness: Harness, exe: &str) -> Value {
    let hooks: serde_json::Map<String, Value> = Event::ALL
        .into_iter()
        .filter_map(|e| {
            let (_, entry) = entry_under(harness, exe, e, e.key_for(harness)?)?;
            Some((e.as_str().to_string(), entry))
        })
        .collect();
    json!({ "exe": crag_core::paths::slash(exe), "hooks": hooks })
}

/// The module text [`install`] writes for a [`Shape::Plugin`] harness: its
/// source with [`plugin_config`] in place of [`PLUGIN_CONFIG`].
fn plugin_text(harness: Harness, exe: &str, source: &str) -> Result<String> {
    if !source.starts_with(PLUGIN_MARK) || source.matches(PLUGIN_CONFIG).count() != 1 {
        bail!(
            "{}: the plugin source must open with its mark and hold its config spot once",
            harness.name()
        );
    }
    let config = serde_json::to_string(&plugin_config(harness, exe))?;
    Ok(source.replace(PLUGIN_CONFIG, &config))
}

/// Whether a file's text is a plugin module crag wrote.
pub fn is_crag_plugin(text: &str) -> bool {
    text.trim_start_matches('\u{feff}').starts_with(PLUGIN_MARK)
}

/// Split a hook command into the binary it spawns and the rest of the line.
///
/// A quoted binary — a path with a space in it — is ONE token, not two.
fn split_command(c: &str) -> Option<(String, String)> {
    let c = crag_core::paths::slash(c);
    let c = c.trim();
    let (binary, rest) = if let Some(after) = c.strip_prefix('"') {
        after.split_once('"').map(|(b, r)| (b, r.trim_start()))?
    } else {
        c.split_once(' ')?
    };
    Some((binary.to_string(), rest.to_string()))
}

/// Whether one command line spawns a crag binary doing one of crag's jobs.
fn is_crag_command(c: &str) -> bool {
    let Some((binary, rest)) = split_command(c) else {
        return false;
    };
    // The FILE NAME of whatever is being spawned, without its extension.
    // Matching a literal "crag hook " assumes the binary is named exactly
    // `crag` — true on Unix, false on Windows where it is crag.exe. That
    // mismatch made an install fail to recognise its OWN previous entry: it
    // appended a second hook instead of replacing the first, and uninstall
    // then removed neither.
    let file = binary.rsplit('/').next().unwrap_or(&binary);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    if stem != "crag" {
        return false;
    }
    // The historical verbs count too: they shipped before commands became
    // absolute, and leaving one behind would double-fire alongside the new
    // one. `hook session-start` and `hook session-end` are the two moments
    // crag no longer has: an install removes the entries that name them.
    let verb = rest.split_whitespace().next().unwrap_or("");
    matches!(
        verb,
        "hook" | "session-start" | "session-end" | "recall-inject"
    )
}

/// The command string of a config entry, if the entry is one of crag's.
///
/// Reads both shapes — a flat `{command}` and a matcher group whose `hooks`
/// array holds the command — because both are things an install has written.
fn crag_command(v: &Value) -> Option<String> {
    if let Some(c) = v.get("command").and_then(Value::as_str) {
        return is_crag_command(c).then(|| c.to_string());
    }
    if let Some(c) = v
        .get("action")
        .and_then(|a| a.get("command"))
        .and_then(Value::as_str)
    {
        return is_crag_command(c).then(|| c.to_string());
    }
    v.get("hooks")?
        .as_array()?
        .iter()
        .filter_map(|h| h.get("command").and_then(Value::as_str))
        .find(|c| is_crag_command(c))
        .map(str::to_string)
}

/// Whether a config entry is one of crag's.
///
/// Matched on the SHAPE of the command — any path ending in the crag binary,
/// followed by one of crag's verbs — so an entry an older or
/// differently-installed crag wrote is still recognised as crag's and replaced
/// rather than duplicated.
fn is_crag_entry(v: &Value) -> bool {
    crag_command(v).is_some()
}

#[derive(Debug)]
pub struct Installed {
    pub path: PathBuf,
    pub events: Vec<Event>,
    pub replaced: usize,
}

/// Merge crag's hooks into one harness's user config.
///
/// Every other key is preserved byte for byte, and a file that exists but does
/// not parse is BACKED UP AND LEFT ALONE rather than overwritten — settings
/// files hold permissions, model choices and other tools' hooks, and a
/// half-understood file is not a file to rewrite.
pub fn install(harness: Harness, home: &Path, exe: &str) -> Result<Installed> {
    match harness.dialect().shape {
        Shape::Kiro => return install_owned(harness, home, exe),
        Shape::Plugin(source) => return install_plugin(harness, home, exe, source),
        Shape::Matcher | Shape::Flat => {}
    }
    let path = harness.config_path(home);
    let mut root: Value = if path.exists() {
        let raw = std::fs::read_to_string(&path)?;
        match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                let backup = path.with_extension(format!(
                    "invalid-{}.bak",
                    crag_core::store::stamp::utcnow_iso().replace([':', '.', '+'], "-")
                ));
                std::fs::copy(&path, &backup)?;
                bail!(
                    "{} exists but is not valid JSON ({e}): left untouched, backed up to {}",
                    path.display(),
                    backup.display()
                );
            }
        }
    } else {
        // Cursor and Copilot require a version. A settings file that holds
        // everything else (Gemini CLI's) is not given a key it never asked
        // for.
        match harness.dialect().shape {
            Shape::Flat => json!({ "version": 1 }),
            Shape::Matcher | Shape::Kiro | Shape::Plugin(_) => json!({}),
        }
    };

    if !root.is_object() {
        bail!("{} is valid JSON but not an object", path.display());
    }

    // Claude Code and Codex nest their hooks under a "hooks" key; Cursor's
    // schema puts them there too, so one container serves all three.
    let container = root
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !container.is_object() {
        bail!(
            "{}: \"hooks\" is present but is not an object",
            path.display()
        );
    }
    let hooks = container.as_object_mut().unwrap();

    // Strip crag's own entries from every key this dialect currently does
    // NOT map an event to, before adding anything. A key this harness used
    // to install under and no longer declares would otherwise keep its old
    // entry forever — `install()` only ever touched keys it was about to
    // write to, so a Dialect narrowing its own event_keys was invisible to
    // it. Uninstalling everything crag owns and reinstalling only what is
    // currently declared is what makes "installing again" mean the SAME
    // thing as "installing after the Dialect changed".
    let current_keys: Vec<&str> = Event::ALL
        .into_iter()
        .flat_map(|e| e.keys_for(harness))
        .collect();
    let mut replaced = 0usize;
    for (key, list) in hooks.iter_mut() {
        if current_keys.contains(&key.as_str()) {
            continue;
        }
        if let Some(arr) = list.as_array_mut() {
            let before = arr.len();
            arr.retain(|e| !is_crag_entry(e));
            replaced += before - arr.len();
        }
    }
    hooks.retain(|_, v| !v.as_array().map(|a| a.is_empty()).unwrap_or(false));

    let mut events = Vec::new();
    for event in Event::ALL {
        let mut installed = false;
        for (key, entry) in entries_for(harness, exe, event) {
            let list = hooks.entry(key).or_insert_with(|| json!([]));
            let Some(arr) = list.as_array_mut() else {
                continue;
            };
            // Drop every crag entry first — including ones an older install
            // wrote under a different command shape — then add exactly one.
            // Installing twice must leave one hook, not two.
            let before = arr.len();
            arr.retain(|e| !is_crag_entry(e));
            replaced += before - arr.len();
            arr.push(entry);
            installed = true;
        }
        if installed {
            events.push(event);
        }
    }

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write beside the target and rename, so a crash never leaves a settings
    // file truncated.
    let tmp = path.with_extension("crag-tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "\n")?;
    std::fs::rename(&tmp, &path)?;

    Ok(Installed {
        path,
        events,
        replaced,
    })
}

/// A hook file crag owns whole (Kiro's `~/.kiro/hooks/crag.json`): written
/// fresh each install, so there is nothing of anyone else's to keep.
fn install_owned(harness: Harness, home: &Path, exe: &str) -> Result<Installed> {
    let path = harness.config_path(home);
    let replaced = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("hooks").and_then(Value::as_array).map(|a| a.len()))
        .unwrap_or(0);
    let mut hooks = Vec::new();
    let mut events = Vec::new();
    for event in Event::ALL {
        let entries = entries_for(harness, exe, event);
        if !entries.is_empty() {
            events.push(event);
        }
        hooks.extend(entries.into_iter().map(|(_, e)| e));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("crag-tmp");
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(&json!({ "version": "v1", "hooks": hooks }))? + "\n",
    )?;
    std::fs::rename(&tmp, &path)?;
    Ok(Installed {
        path,
        events,
        replaced,
    })
}

/// A plugin module crag owns whole (OpenCode's `plugins/crag.js`): written
/// fresh each install. A file at that path that crag did not write is
/// someone else's plugin, and is left as it is.
fn install_plugin(harness: Harness, home: &Path, exe: &str, source: &str) -> Result<Installed> {
    let path = harness.config_path(home);
    let before = std::fs::read_to_string(&path).ok();
    if let Some(text) = &before {
        if !is_crag_plugin(text) {
            bail!(
                "{} exists and is not crag's plugin: left untouched",
                path.display()
            );
        }
    }
    let text = plugin_text(harness, exe, source)?;
    let replaced = usize::from(before.as_deref().is_some_and(|b| b != text));
    if before.as_deref() != Some(text.as_str()) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Beside the target and renamed, under an extension the harness's
        // plugin loader does not pick up, so it never loads half a module.
        let tmp = path.with_extension("crag-tmp");
        std::fs::write(&tmp, &text)?;
        std::fs::rename(&tmp, &path)?;
    }
    let events = Event::ALL
        .into_iter()
        .filter(|e| e.key_for(harness).is_some())
        .collect();
    Ok(Installed {
        path,
        events,
        replaced,
    })
}

/// Register crag as an MCP server, if this harness has an established shape
/// for it.
///
/// Ground truth read back from the file after writing, never trusted from the
/// write succeeding: a registration that silently pointed at the wrong binary
/// is worse than no registration, because it looks attached and is not.
pub fn register_mcp(
    harness: Harness,
    home: &Path,
    exe: &str,
    daemon_url: &str,
) -> Result<Option<PathBuf>> {
    let Some(path) = harness.mcp_config_path(home) else {
        return Ok(None);
    };
    let [outer, leaf] = harness.dialect().mcp_key else {
        bail!(
            "{}: mcp_key must name exactly a table and an entry",
            harness.name()
        );
    };
    match harness.dialect().mcp_format {
        McpFormat::Json => register_mcp_json(&path, outer, leaf, exe, daemon_url, harness)?,
        McpFormat::Toml => register_mcp_toml(&path, outer, leaf, exe, daemon_url)?,
    }
    Ok(Some(path))
}

/// crag's MCP registration in one harness's JSON: the program and its
/// arguments, or the whole argv as one list where the harness wants that,
/// and the `type` it asks for.
fn mcp_entry(harness: Harness, exe: &str, daemon_url: &str) -> Value {
    let d = harness.dialect();
    let mut entry = if d.mcp_argv {
        json!({ "command": [exe, "mcp", "--url", daemon_url] })
    } else {
        json!({ "command": exe, "args": ["mcp", "--url", daemon_url] })
    };
    if let Some(kind) = d.mcp_type {
        entry["type"] = json!(kind);
    }
    entry
}

fn register_mcp_json(
    path: &Path,
    outer: &str,
    leaf: &str,
    exe: &str,
    daemon_url: &str,
    harness: Harness,
) -> Result<()> {
    let mut root: Value = if path.exists() {
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw)?
    } else {
        json!({})
    };
    if !root.is_object() {
        bail!("{} is valid JSON but not an object", path.display());
    }

    let servers = root
        .as_object_mut()
        .unwrap()
        .entry(outer)
        .or_insert_with(|| json!({}));
    if !servers.is_object() {
        bail!(
            "{}: \"{outer}\" is present but is not an object",
            path.display()
        );
    }
    // A subprocess, not an HTTP endpoint: `crag mcp` speaks stdio MCP and is
    // itself a thin client of the daemon's five HTTP calls — the harness
    // launches the bridge, the bridge talks to the daemon, never the harness
    // to the daemon directly.
    //
    // Update command/args on an existing entry rather than replacing it: an
    // existing registration may carry keys this function knows nothing
    // about — an `env` table, a per-tool `approval_mode`, which is a trust
    // setting — and replacing the whole object would drop them silently.
    let entry = servers
        .as_object_mut()
        .unwrap()
        .entry(leaf.to_string())
        .or_insert_with(|| json!({}));
    if !entry.is_object() {
        bail!(
            "{}: \"{outer}.{leaf}\" is present but is not an object",
            path.display()
        );
    }
    let entry = entry.as_object_mut().unwrap();
    let want = mcp_entry(harness, exe, daemon_url);
    for (k, v) in want.as_object().into_iter().flatten() {
        entry.insert(k.clone(), v.clone());
    }
    // An argv harness reads no `args`: one left from another shape would be
    // an unknown key there, or a rejected one.
    if harness.dialect().mcp_argv {
        entry.remove("args");
    }

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("crag-tmp");
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(&root)?
            + "
",
    )?;
    std::fs::rename(&tmp, path)?;

    // Read it back and check it names THIS binary. The write succeeding says
    // nothing about whether it points at what was intended — a registration
    // that silently keeps a stale binary path is worse than none, because it
    // looks attached and answers with someone else's version.
    let check: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    if check[outer][leaf]["command"] != want["command"] {
        bail!(
            "wrote {} but the registration did not read back",
            path.display()
        );
    }
    Ok(())
}

/// The TOML counterpart, via `toml_edit` rather than `toml::Value`. A file
/// like `~/.codex/config.toml` is not crag's — it holds other MCP servers,
/// comments, hand-formatting — and re-serializing a fully-parsed
/// `toml::Value` gives no guarantee any of that survives. `toml_edit` edits
/// the document in place: only the table this function touches changes: every
/// other byte, key order and comment in the file is untouched.
fn register_mcp_toml(
    path: &Path,
    outer: &str,
    leaf: &str,
    exe: &str,
    daemon_url: &str,
) -> Result<()> {
    let raw = if path.exists() {
        std::fs::read_to_string(path)?
    } else {
        String::new()
    };
    let mut doc: toml_edit::DocumentMut = raw
        .parse()
        .with_context(|| format!("{} is not valid TOML", path.display()))?;

    if doc.get(outer).is_none() {
        doc[outer] = toml_edit::table();
    }
    let Some(servers) = doc[outer].as_table_like_mut() else {
        bail!(
            "{}: \"{outer}\" is present but is not a table",
            path.display()
        );
    };

    // Update command/args on an existing entry rather than replacing it, for
    // the reason register_mcp_json gives: keys this function does not know,
    // trust settings among them, survive.
    if servers.get(leaf).is_none() {
        servers.insert(leaf, toml_edit::table());
    }
    let Some(entry) = servers.get_mut(leaf).and_then(|e| e.as_table_like_mut()) else {
        bail!(
            "{}: \"{outer}.{leaf}\" is present but is not a table",
            path.display()
        );
    };
    entry.insert("command", toml_edit::value(exe));
    let mut args = toml_edit::Array::new();
    args.push("mcp");
    args.push("--url");
    args.push(daemon_url);
    entry.insert(
        "args",
        toml_edit::Item::Value(toml_edit::Value::Array(args)),
    );

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("crag-tmp");
    std::fs::write(&tmp, doc.to_string())?;
    std::fs::rename(&tmp, path)?;

    // Same read-back discipline as the JSON path: the write succeeding says
    // nothing about whether it names THIS binary.
    let check: toml_edit::DocumentMut = std::fs::read_to_string(path)?
        .parse()
        .with_context(|| format!("{} did not read back as TOML", path.display()))?;
    if check[outer][leaf]["command"].as_str() != Some(exe) {
        bail!(
            "wrote {} but the registration did not read back",
            path.display()
        );
    }
    Ok(())
}

/// Remove crag's MCP registration, leaving every other server untouched.
pub fn unregister_mcp(harness: Harness, home: &Path) -> Result<bool> {
    let Some(path) = harness.mcp_config_path(home) else {
        return Ok(false);
    };
    if !path.exists() {
        return Ok(false);
    }
    let [outer, leaf] = harness.dialect().mcp_key else {
        bail!(
            "{}: mcp_key must name exactly a table and an entry",
            harness.name()
        );
    };
    match harness.dialect().mcp_format {
        McpFormat::Json => unregister_mcp_json(&path, outer, leaf),
        McpFormat::Toml => unregister_mcp_toml(&path, outer, leaf),
    }
}

fn unregister_mcp_json(path: &Path, outer: &str, leaf: &str) -> Result<bool> {
    let mut root: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let Some(servers) = root.get_mut(outer).and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let removed = servers.remove(leaf).is_some();
    if removed {
        let tmp = path.with_extension("crag-tmp");
        std::fs::write(
            &tmp,
            serde_json::to_string_pretty(&root)?
                + "
",
        )?;
        std::fs::rename(&tmp, path)?;
    }
    Ok(removed)
}

fn unregister_mcp_toml(path: &Path, outer: &str, leaf: &str) -> Result<bool> {
    let mut doc: toml_edit::DocumentMut = std::fs::read_to_string(path)?
        .parse()
        .with_context(|| format!("{} is not valid TOML", path.display()))?;
    let Some(servers) = doc.get_mut(outer).and_then(|t| t.as_table_like_mut()) else {
        return Ok(false);
    };
    let removed = servers.remove(leaf).is_some();
    if removed {
        let tmp = path.with_extension("crag-tmp");
        std::fs::write(&tmp, doc.to_string())?;
        std::fs::rename(&tmp, path)?;
    }
    Ok(removed)
}

/// What [`install`] and [`register_mcp`] would write for one harness, as text
/// to paste: each file under its real path, holding only crag's own part.
///
/// The same entries the writers build, never a second template of them, so
/// the snippet cannot drift from what an install does.
pub fn snippet(harness: Harness, home: &Path, exe: &str, daemon_url: &str) -> String {
    let d = harness.dialect();
    let mut hooks = serde_json::Map::new();
    for event in Event::ALL {
        for (key, entry) in entries_for(harness, exe, event) {
            hooks.insert(key, json!([entry]));
        }
    }
    let mut root = json!({ "hooks": hooks });
    if d.shape == Shape::Flat {
        root["version"] = json!(1);
    }
    if d.shape == Shape::Kiro {
        let list: Vec<Value> = Event::ALL
            .into_iter()
            .flat_map(|e| entries_for(harness, exe, e))
            .map(|(_, e)| e)
            .collect();
        root = json!({ "version": "v1", "hooks": list });
    }
    let mut out = match d.shape {
        Shape::Plugin(source) => format!(
            "{}\n{}",
            harness.config_path(home).display(),
            plugin_text(harness, exe, source).unwrap_or_default()
        ),
        Shape::Matcher | Shape::Flat | Shape::Kiro => format!(
            "{}\n{}\n",
            harness.config_path(home).display(),
            serde_json::to_string_pretty(&root).unwrap_or_default()
        ),
    };
    if let (Some(path), [outer, leaf]) = (harness.mcp_config_path(home), d.mcp_key) {
        let mcp = match d.mcp_format {
            McpFormat::Json => serde_json::to_string_pretty(
                &json!({ *outer: { *leaf: mcp_entry(harness, exe, daemon_url) } }),
            )
            .unwrap_or_default(),
            McpFormat::Toml => format!(
                "[{outer}.{leaf}]\ncommand = {}\nargs = [\"mcp\", \"--url\", {}]",
                toml_edit::Value::from(exe).to_string().trim(),
                toml_edit::Value::from(daemon_url).to_string().trim(),
            ),
        };
        out.push_str(&format!("\n{}\n{mcp}\n", path.display()));
    }
    out
}

/// Strip crag's hooks back out — the exact inverse, leaving every other key
/// untouched.
pub fn uninstall(harness: Harness, home: &Path) -> Result<usize> {
    let path = harness.config_path(home);
    if !path.exists() {
        return Ok(0);
    }
    if let Shape::Plugin(_) = harness.dialect().shape {
        // crag's own module, known by its mark: someone else's file at the
        // same path is never removed.
        if !std::fs::read_to_string(&path).is_ok_and(|t| is_crag_plugin(&t)) {
            return Ok(0);
        }
        let n = Event::ALL
            .into_iter()
            .filter(|e| e.key_for(harness).is_some())
            .count();
        std::fs::remove_file(&path)?;
        return Ok(n);
    }
    if harness.dialect().shape == Shape::Kiro {
        // crag's own file: removing it removes exactly crag's hooks.
        let n = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| v.get("hooks").and_then(Value::as_array).map(|a| a.len()))
            .unwrap_or(0);
        std::fs::remove_file(&path)?;
        return Ok(n);
    }
    let raw = std::fs::read_to_string(&path)?;
    let mut root: Value = serde_json::from_str(&raw)?;
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return Ok(0);
    };

    let mut removed = 0usize;
    for list in hooks.values_mut() {
        if let Some(arr) = list.as_array_mut() {
            let before = arr.len();
            arr.retain(|e| !is_crag_entry(e));
            removed += before - arr.len();
        }
    }
    hooks.retain(|_, v| !v.as_array().map(|a| a.is_empty()).unwrap_or(false));

    if removed > 0 {
        let tmp = path.with_extension("crag-tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&root)? + "\n")?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod new_agent_tests {
    use super::*;

    fn tmphome(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-agents-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn kiro_gets_its_own_hook_file_in_its_v1_shape_and_loses_it_on_uninstall() {
        let home = tmphome("kiro");
        let i = install(Harness::Kiro, &home, "/bin/crag").unwrap();
        assert_eq!(i.path, home.join(".kiro").join("hooks").join("crag.json"));
        assert_eq!(i.events, vec![Event::Prompt, Event::PostTool]);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&i.path).unwrap()).unwrap();
        assert_eq!(v["version"], "v1");
        let hooks = v["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 2);
        assert_eq!(hooks[0]["trigger"], "UserPromptSubmit");
        assert_eq!(hooks[0]["action"]["type"], "command");
        assert_eq!(
            hooks[0]["action"]["command"],
            "/bin/crag hook prompt --harness kiro"
        );
        assert!(
            hooks[0].get("matcher").is_none(),
            "a prompt has no tool to match"
        );
        assert_eq!(hooks[1]["trigger"], "PostToolUse");
        assert_eq!(hooks[1]["matcher"], "*");
        // Installing again leaves exactly crag's two, never four.
        install(Harness::Kiro, &home, "/bin/crag").unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&i.path).unwrap()).unwrap();
        assert_eq!(v["hooks"].as_array().unwrap().len(), 2);
        assert_eq!(uninstall(Harness::Kiro, &home).unwrap(), 2);
        assert!(!i.path.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn kiro_reads_the_prompt_from_user_prompt_when_the_payload_lacks_it() {
        let v =
            json!({ "hook_event_name": "UserPromptSubmit", "session_id": "k1", "cwd": "/repo" });
        let env = |k: &str| (k == "USER_PROMPT").then(|| "where is the deploy script".to_string());
        let got = normalize_with(Harness::Kiro, &v, &env);
        assert_eq!(got.prompt.as_deref(), Some("where is the deploy script"));
        assert_eq!(got.cwd, Some(PathBuf::from("/repo")));
        // A prompt the payload does carry wins over the variable.
        let v = json!({ "session_id": "k1", "cwd": "/repo", "prompt": "from payload" });
        assert_eq!(
            normalize_with(Harness::Kiro, &v, &env).prompt.as_deref(),
            Some("from payload")
        );
    }

    #[test]
    fn devin_is_told_from_claude_code_by_its_project_dir_and_gets_its_cwd_from_it() {
        let v = json!({ "session_id": "d1", "prompt_id": "p1", "hook_event_name": "UserPromptSubmit",
                        "prompt": "hi" });
        let devin = |k: &str| k == "DEVIN_PROJECT_DIR";
        assert_eq!(detect_with(&v, &devin), Harness::Devin);
        assert_eq!(detect_with(&v, &|_| false), Harness::ClaudeCode);
        let env = |k: &str| (k == "DEVIN_PROJECT_DIR").then(|| "/work/app".to_string());
        assert_eq!(
            normalize_with(Harness::Devin, &v, &env).cwd,
            Some(PathBuf::from("/work/app"))
        );
    }

    #[test]
    fn devin_and_claude_code_share_one_hook_file_and_installing_both_leaves_one_entry_each() {
        let home = tmphome("devin-claude");
        install(Harness::ClaudeCode, &home, "/bin/crag").unwrap();
        install(Harness::Devin, &home, "/bin/crag").unwrap();
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(home.join(".claude").join("settings.json")).unwrap(),
        )
        .unwrap();
        for key in [
            "UserPromptSubmit",
            "PostToolUse",
            "PreToolUse",
            "Stop",
            "PostToolUseFailure",
        ] {
            assert_eq!(v["hooks"][key].as_array().unwrap().len(), 1, "{key}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn devin_lives_under_the_per_user_config_dir() {
        let home = Path::new("/h");
        let base = if cfg!(windows) {
            home.join("AppData").join("Roaming")
        } else {
            home.join(".config")
        };
        assert_eq!(
            Harness::Devin.mcp_config_path(home).unwrap(),
            base.join("devin").join("mcp_config.json")
        );
    }

    #[test]
    fn droid_writes_no_matcher_and_qwen_and_droid_name_themselves() {
        let home = tmphome("droid-qwen");
        install(Harness::FactoryDroid, &home, "/bin/crag").unwrap();
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(home.join(".factory").join("settings.json")).unwrap(),
        )
        .unwrap();
        assert!(v["hooks"]["PostToolUse"][0].get("matcher").is_none(), "{v}");
        assert_eq!(
            v["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
            "/bin/crag hook prompt --harness factory-droid"
        );
        install(Harness::QwenCode, &home, "/bin/crag").unwrap();
        let q: Value = serde_json::from_str(
            &std::fs::read_to_string(home.join(".qwen").join("settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            q["hooks"]["PostToolUse"][0]["hooks"][0]["command"],
            "/bin/crag hook post-tool --harness qwen-code"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[cfg(test)]
mod catalog_tests {
    /// agents.json at the repository root is what the site reads. It must be
    /// exactly what this binary declares: regenerate with
    /// `cargo run -p crag -- agents --json > agents.json`.
    #[test]
    fn the_published_agent_list_is_what_the_binary_declares() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../agents.json");
        let published: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&path).expect("agents.json at the repository root"),
        )
        .expect("agents.json is JSON");
        assert_eq!(
            published["agents"],
            super::catalog()["agents"],
            "agents.json is stale: run `cargo run -p crag -- agents --json > agents.json`"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- The declaration holds itself to account -------------------------
    //
    // These tests read `Harness::ALL`, so a fourth product added tomorrow is
    // covered by every one of them the moment its variant exists. That is the
    // point: extending crag to a new harness should not require remembering
    // which invariants a harness has to satisfy — the suite already knows.

    #[test]
    fn every_harness_declares_a_distinct_name_that_parses_back() {
        let mut seen = Vec::new();
        for h in Harness::ALL {
            let n = h.name();
            assert!(!n.is_empty());
            assert!(!seen.contains(&n), "two harnesses named {n:?}");
            seen.push(n);
            assert_eq!(
                Harness::parse(n),
                Some(h),
                "{n} does not parse back to itself"
            );
        }
        assert_eq!(Harness::parse("emacs"), None);
    }

    #[test]
    fn declared_paths_are_relative_and_forward_slash() {
        // Home-relative, so the same declaration reads correctly on every OS.
        // An absolute path here would silently install nothing on a machine
        // whose home is somewhere else.
        for h in Harness::ALL {
            let d = h.dialect();
            for p in [Some(d.marker_dir), Some(d.config), d.mcp_config]
                .into_iter()
                .flatten()
            {
                assert!(!p.contains('\\'), "{}: {p} uses a backslash", d.name);
                assert!(!p.starts_with('/'), "{}: {p} is absolute", d.name);
                assert!(!p.contains(':'), "{}: {p} looks absolute", d.name);
            }
            // And the config must live under the marker, or `is_present` is
            // answering a different question than `config_path` asks.
            // A marker that is a file is the config itself.
            let under_marker =
                d.config.starts_with(&format!("{}/", d.marker_dir)) || d.config == d.marker_dir;
            let beside_marker = d.mcp_config.is_some_and(|m| !m.contains('/'));
            // A product that runs another's hook file (Devin runs Claude
            // Code's) declares that file as its config; its own marker still
            // holds its MCP registration.
            let borrowed = !d.detect_env.is_empty()
                && d.mcp_config
                    .is_some_and(|m| m.starts_with(&format!("{}/", d.marker_dir)));
            assert!(
                under_marker || beside_marker || borrowed,
                "{}: config is unrelated to marker",
                d.name
            );
        }
    }

    #[test]
    fn init_removes_the_session_start_and_end_hooks_crag_no_longer_has() {
        // A config an older crag wrote carries entries for the two moments
        // crag no longer has, beside another tool's hook under the same key.
        // Installing again removes crag's, keeps the other tool's, and drops
        // a key left with nothing under it.
        for h in Harness::ALL
            .into_iter()
            .filter(|h| matches!(h.dialect().shape, Shape::Matcher | Shape::Flat))
        {
            let home = tmphome(&format!("retired-moments-{}", h.name()));
            let cfg = h.config_path(&home);
            std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
            let (start, end) = match h {
                Harness::Cursor => ("sessionStart", "sessionEnd"),
                _ => ("SessionStart", "SessionEnd"),
            };
            let entry = |command: &str| match h.dialect().shape {
                Shape::Matcher => json!({ "hooks": [{ "type": "command", "command": command }] }),
                Shape::Flat => json!({ "command": command }),
                Shape::Kiro | Shape::Plugin(_) => unreachable!("filtered out above"),
            };
            std::fs::write(
                &cfg,
                json!({
                    "version": 1,
                    "hooks": {
                        start: [entry("/bin/crag hook session-start"), entry("other-tool --start")],
                        end: [entry("/bin/crag hook session-end")],
                    }
                })
                .to_string(),
            )
            .unwrap();

            let installed = install(h, &home, "/bin/crag").unwrap();
            assert_eq!(installed.replaced, 2, "{}", h.name());
            let declared: Vec<Event> = Event::ALL
                .into_iter()
                .filter(|e| e.key_for(h).is_some())
                .collect();
            assert_eq!(installed.events, declared, "{}", h.name());
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
            let kept = v["hooks"][start].as_array().unwrap();
            assert_eq!(kept.len(), 1, "{}: {v}", h.name());
            assert!(!is_crag_entry(&kept[0]), "{}: {v}", h.name());
            assert!(v["hooks"].get(end).is_none(), "{}: {v}", h.name());
            for key in Event::ALL.into_iter().filter_map(|e| e.key_for(h)) {
                assert!(v["hooks"][key].is_array(), "{}", h.name());
            }
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    #[test]
    fn every_harness_names_both_moments_distinctly() {
        for h in Harness::ALL {
            let keys = h.dialect().event_keys;
            let named: Vec<&str> = keys.iter().flatten().copied().collect();
            let mut uniq = named.clone();
            uniq.sort_unstable();
            uniq.dedup();
            assert_eq!(
                uniq.len(),
                named.len(),
                "{}: two moments share a key",
                h.name()
            );
            for e in Event::ALL {
                // A harness declaring `None` for a moment means it has no
                // equivalent at all, checked against its own docs: not a gap
                // to fill later. Every harness crag knows today has both; a
                // `None` appearing anywhere is a surprise this test catches
                // rather than silently accepts.
                // Before a tool runs is declared only where the harness
                // documents a pre-tool hook whose reply reaches the model.
                // A turn's end is declared where its payload carries the
                // agent's last answer: Claude Code's and Codex's `Stop`.
                let deliberate = matches!(e, Event::PreTool | Event::Reply)
                    && matches!(
                        h,
                        Harness::Cursor
                            | Harness::Copilot
                            | Harness::GeminiCli
                            | Harness::GrokBuild
                            // Pre-tool and turn-end are in their docs, but
                            // no payload carries the last answer and a
                            // pre-tool reply reaching the model is not
                            // verified: declared when it is.
                            | Harness::Kiro
                            | Harness::QwenCode
                            | Harness::FactoryDroid
                    );
                assert!(
                    e.key_for(h).is_some() || deliberate,
                    "{} has no key for {}: if this is deliberate, name it here",
                    h.name(),
                    e.as_str()
                );
            }
        }
    }

    #[test]
    fn an_events_slot_matches_its_position_in_the_declaration() {
        // `event_keys` is indexed by `slot()`. If the two ever disagree, every
        // harness silently installs its hooks under the wrong event names.
        for (i, e) in Event::ALL.into_iter().enumerate() {
            assert_eq!(e.slot(), i);
            assert_eq!(Event::parse(e.as_str()), Some(e));
        }
        assert_eq!(Event::parse("session-start"), None);
    }

    #[test]
    fn every_declared_field_is_at_most_one_level_deep() {
        // `at` resolves exactly one dot. A two-dot field would silently never
        // match, which reads as "the harness stopped sending it".
        for h in Harness::ALL {
            let d = h.dialect();
            let all = [
                d.session_id_at,
                d.cwd_at,
                d.touched_at,
                d.prompt_at,
                d.tool_at,
                d.command_at,
                d.arguments_at,
                d.response_at,
                d.start_source_at,
            ];
            for field in all.iter().flat_map(|g| g.iter()) {
                assert!(!field.is_empty(), "{}: empty field name", d.name);
                assert!(
                    field.matches('.').count() <= 1,
                    "{}: {field} is deeper than `at` can resolve",
                    d.name
                );
            }
            assert!(
                !d.session_id_at.is_empty(),
                "{}: no session id field",
                d.name
            );
            assert!(
                !d.cwd_at.is_empty(),
                "{}: no working directory field",
                d.name
            );
            assert!(
                !d.touched_at.is_empty(),
                "{}: no touched-path field",
                d.name
            );
        }
    }

    #[test]
    fn a_payload_built_from_a_declaration_is_read_back_by_it() {
        // Derived from the declaration rather than written per harness, so a
        // new harness gets this coverage for free and a typo'd field name is
        // caught by the test that read the same typo.
        for h in Harness::ALL {
            let d = h.dialect();
            let mut payload = json!({});
            let put = |p: &mut Value, field: &str, val: &str| {
                match field.split_once('.') {
                    // MERGE into the outer object rather than replace it —
                    // ClaudeCode's touched_at and project_at share one outer
                    // key (`tool_input`), and a replace would let the second
                    // `put` silently erase the first field's value.
                    Some((outer, inner)) => {
                        if !p[outer].is_object() {
                            p[outer] = json!({});
                        }
                        p[outer][inner] = json!(val);
                    }
                    None => p[field] = json!(val),
                };
            };
            put(&mut payload, d.session_id_at[0], "sess-1");
            put(&mut payload, d.cwd_at[0], "/repo");
            put(&mut payload, d.touched_at[0], "/repo/src/a.rs");
            put(&mut payload, d.prompt_at[0], "hello");
            put(&mut payload, d.tool_at[0], "Edit");
            if !d.project_at.is_empty() {
                put(&mut payload, d.project_at[0], "crag");
            }

            let got = normalize(h, &payload);
            assert_eq!(got.session_id.as_deref(), Some("sess-1"), "{}", d.name);
            assert_eq!(got.cwd, Some(PathBuf::from("/repo")), "{}", d.name);
            assert_eq!(
                got.touched,
                vec![PathBuf::from("/repo/src/a.rs")],
                "{}",
                d.name
            );
            assert_eq!(got.prompt.as_deref(), Some("hello"), "{}", d.name);
            assert_eq!(got.tool.as_deref(), Some("Edit"), "{}", d.name);
            if !d.project_at.is_empty() {
                assert_eq!(got.project.as_deref(), Some("crag"), "{}", d.name);
            }
        }
    }

    #[test]
    fn an_mcp_calls_project_argument_is_read_one_level_deep() {
        // The exact shape Claude Code sends for an MCP tool call: no file
        // path anywhere in the payload, a `project` argument nested under
        // `tool_input` alongside the tool's other arguments.
        let v = json!({
            "tool_name": "mcp__crag__recall",
            "tool_input": { "query": "session handoff", "project": "crag" }
        });
        assert_eq!(
            normalize(Harness::ClaudeCode, &v).project.as_deref(),
            Some("crag")
        );
        assert!(normalize(Harness::ClaudeCode, &v).touched.is_empty());
    }

    #[test]
    fn a_field_declared_as_a_fallback_is_only_read_when_the_first_is_absent() {
        // Cursor declares conversation_id first and session_id after it. The
        // order is the contract, not an accident of which arm ran first.
        let d = Harness::Cursor.dialect();
        assert_eq!(d.session_id_at, &["conversation_id", "session_id"]);
        let both = json!({ "conversation_id": "c", "session_id": "s" });
        assert_eq!(
            normalize(Harness::Cursor, &both).session_id.as_deref(),
            Some("c")
        );
        let only_fallback = json!({ "session_id": "s" });
        assert_eq!(
            normalize(Harness::Cursor, &only_fallback)
                .session_id
                .as_deref(),
            Some("s")
        );
    }

    #[test]
    fn a_declared_array_field_yields_its_first_element() {
        // Cursor sends workspace_roots, not cwd. Reading the array's head is
        // what makes "where is the agent standing" answerable there at all.
        let v = json!({ "workspace_roots": ["/first", "/second"] });
        assert_eq!(
            normalize(Harness::Cursor, &v).cwd,
            Some(PathBuf::from("/first"))
        );
        let empty = json!({ "workspace_roots": [] });
        assert_eq!(normalize(Harness::Cursor, &empty).cwd, None);
        let wrong_type = json!({ "workspace_roots": 7 });
        assert_eq!(normalize(Harness::Cursor, &wrong_type).cwd, None);
    }

    #[test]
    fn what_crag_prints_back_is_shaped_the_way_each_harness_reads_stdout() {
        for h in Harness::ALL {
            let d = h.dialect();
            for e in Event::ALL {
                let out = render_context(h, e, "hello");
                let reply = match e {
                    Event::Prompt => d.reply_at_prompt,
                    Event::PostTool | Event::PreTool | Event::Reply => d.reply_after_tool,
                };
                match reply {
                    Reply::Text => assert_eq!(out, "hello", "{} {}", d.name, e.as_str()),
                    // A harness that parses stdout must never receive
                    // anything that is not valid JSON.
                    Reply::HookSpecificOutput
                    | Reply::ContinueObject
                    | Reply::AdditionalContext => {
                        let v: Value = serde_json::from_str(&out)
                            .unwrap_or_else(|_| panic!("{} {}: not JSON", d.name, e.as_str()));
                        assert!(v.to_string().contains("hello"));
                    }
                }
                // Nothing to say means nothing printed, in every dialect: an
                // empty envelope is still a line in the transcript.
                assert!(render_context(h, e, "").is_empty());
            }
        }
    }

    #[test]
    fn exactly_one_harness_is_the_fallback_and_the_rest_have_a_tell() {
        // detect_from_payload needs exactly one `unwrap_or_else` target. Two
        // empty detect_by lists would make the fallback ambiguous; zero would
        // make the function panic on the payload shape it exists to handle —
        // a real product's whose fields none of the others claim.
        let fallbacks: Vec<_> = Harness::ALL.iter().filter(|h| h.is_fallback()).collect();
        assert_eq!(fallbacks.len(), 1, "{fallbacks:?}");
        // A harness with no tell of its own is named in its command instead,
        // and that name is never overruled by another's tell in the payload.
        for h in Harness::ALL {
            let d = h.dialect();
            assert!(
                !d.detect_by.is_empty()
                    || !d.detect_env.is_empty()
                    || d.named_in_command
                    || h.is_fallback(),
                "{}: no way to be told apart",
                d.name
            );
        }
    }

    #[test]
    fn a_harnesss_own_tell_is_never_claimed_by_another() {
        // Two harnesses sharing a detect_by field would make identification
        // depend on iteration order — the same bug class the matcher fix
        // exists to prevent, just one layer up.
        for h in Harness::ALL {
            for field in h.dialect().detect_by {
                for other in Harness::ALL {
                    if other == h {
                        continue;
                    }
                    assert!(
                        !other.dialect().detect_by.contains(field),
                        "{field:?} claimed by both {} and {}",
                        h.name(),
                        other.name()
                    );
                }
            }
        }
    }

    /// The names the real programs gave when crag was installed for each of them.
    #[test]
    fn an_mcp_client_is_known_by_the_name_it_really_gives() {
        for (client, h) in [
            ("claude-code", Harness::ClaudeCode),
            ("codex-mcp-client", Harness::Codex),
            ("cursor-vscode", Harness::Cursor),
            ("Cursor", Harness::Cursor),
            ("copilot-cli", Harness::Copilot),
            ("gemini-cli-mcp-client", Harness::GeminiCli),
            ("kiro-cli", Harness::Kiro),
            ("rmcp", Harness::Devin),
            ("windsurf-client", Harness::Devin),
            ("qwen-cli-mcp-client-crag", Harness::QwenCode),
            ("factory-cli", Harness::FactoryDroid),
            ("opencode", Harness::OpenCode),
            ("grok-build", Harness::GrokBuild),
        ] {
            assert_eq!(Harness::of_client(client), Some(h), "{client}");
        }
        for client in ["codexter", "claude-ai", "", "Visual Studio Code"] {
            assert_eq!(Harness::of_client(client), None, "{client}");
        }
        for (tool, call) in [
            ("mcp__crag__save", Some("save")),
            ("mcp_crag_recall", Some("recall")),
            ("crag_save", Some("save")),
            ("MCP:crag-save", Some("save")),
            ("crag_dev_save", None),
            ("mycrag_save", None),
            ("save", None),
        ] {
            assert_eq!(crag_call(tool), call, "{tool}");
        }
    }

    #[test]
    fn a_matcher_is_written_only_where_there_is_a_tool_to_match() {
        // The bug the observability surface found, pinned. A `matcher` names
        // WHICH TOOL; the prompt has no tool, and Claude Code
        // documents UserPromptSubmit as having no matcher support at all.
        // Installed-and-never-dispatched is the most expensive failure in this
        // module, because everything about it looks correct.
        let home = tmphome("matcher-placement");
        let exe = home.join("crag.exe");
        std::fs::write(&exe, b"binary").unwrap();
        let exe = exe.to_string_lossy().to_string();
        install(Harness::ClaudeCode, &home, &exe).unwrap();

        let root: Value = serde_json::from_str(
            &std::fs::read_to_string(Harness::ClaudeCode.config_path(&home)).unwrap(),
        )
        .unwrap();
        for event in Event::ALL {
            let key = event.key_for(Harness::ClaudeCode).unwrap();
            let group = &root["hooks"][key][0];
            assert!(
                group["hooks"][0]["command"].is_string(),
                "{key}: no command"
            );
            if event != Event::Prompt {
                assert_eq!(
                    group["matcher"], "*",
                    "{key} matches a tool and must say which"
                );
            } else {
                assert!(group.get("matcher").is_none(), "{key} has no tool to match");
            }
        }
    }

    fn tmphome(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-h-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn claude_code_reports_the_touched_path_inside_tool_input() {
        let v = json!({
            "session_id": "s1", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Edit",
            "tool_input": { "file_path": "/repo/src/a.rs", "old_string": "x", "new_string": "y" }
        });
        let got = normalize(Harness::ClaudeCode, &v);
        assert_eq!(got.session_id.as_deref(), Some("s1"));
        assert_eq!(got.cwd, Some(PathBuf::from("/repo")));
        assert_eq!(got.touched, vec![PathBuf::from("/repo/src/a.rs")]);
        assert_eq!(got.tool.as_deref(), Some("Edit"));
    }

    #[test]
    fn claude_code_logs_every_call_by_its_command_path_or_arguments() {
        let call = |v: Value| normalize(Harness::ClaudeCode, &v).call.unwrap();
        let bash = call(json!({
            "session_id": "s1", "cwd": "/repo", "tool_name": "Bash",
            "tool_input": { "command": "cargo test --workspace", "description": "tests" }
        }));
        assert_eq!(bash.tool, "Bash");
        assert_eq!(bash.subject.as_deref(), Some("cargo test --workspace"));

        let read = call(json!({
            "session_id": "s1", "cwd": "/repo", "tool_name": "Read",
            "tool_input": { "file_path": "/repo/governance.md" }
        }));
        assert_eq!(read.subject.as_deref(), Some("/repo/governance.md"));

        // A call with neither a command nor a path is still a call: a rule
        // about it matches its arguments.
        let grep = call(json!({
            "session_id": "s1", "cwd": "/repo", "tool_name": "Grep",
            "tool_input": { "pattern": "todo" }
        }));
        assert_eq!(grep.subject.as_deref(), Some(r#"{"pattern":"todo"}"#));
    }

    #[test]
    fn a_harness_that_does_not_declare_its_arguments_logs_no_call() {
        // A log that caught only some calls would make every `never` rule
        // hold over the calls it missed. Cursor fires only on file edits.
        let v = json!({
            "conversation_id": "c", "workspace_roots": ["/repo"],
            "hook_event_name": "afterFileEdit", "file_path": "/repo/a.ts"
        });
        assert!(normalize(Harness::Cursor, &v).call.is_none());
    }

    /// A Codex PostToolUse payload as its docs describe it, around one
    /// tool's name and input.
    fn codex_post_tool(tool_name: &str, tool_input: Value) -> Value {
        json!({
            "session_id": "s1", "transcript_path": null, "cwd": "/repo",
            "hook_event_name": "PostToolUse", "model": "gpt-5-codex",
            "permission_mode": "default", "turn_id": "t1",
            "tool_name": tool_name, "tool_use_id": "u1",
            "tool_input": tool_input, "tool_response": { "output": "" }
        })
    }

    #[test]
    fn codex_logs_a_bash_call_by_its_command_line() {
        let got = normalize(
            Harness::Codex,
            &codex_post_tool("Bash", json!({ "command": "cargo test --workspace" })),
        );
        assert_eq!(got.session_id.as_deref(), Some("s1"));
        assert_eq!(got.cwd, Some(PathBuf::from("/repo")));
        assert!(got.touched.is_empty());
        let call = got.call.expect("Codex declares where arguments ride");
        assert_eq!(call.tool, "Bash");
        assert_eq!(call.subject.as_deref(), Some("cargo test --workspace"));
    }

    #[test]
    fn codex_apply_patch_touches_the_file_the_patch_names() {
        let patch = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-old\n+new\n*** End Patch\n";
        let got = normalize(
            Harness::Codex,
            &codex_post_tool("apply_patch", json!({ "command": patch })),
        );
        assert_eq!(got.touched, vec![PathBuf::from("/repo").join("src/lib.rs")]);
        let call = got.call.unwrap();
        assert_eq!(call.tool, "apply_patch");
        assert_eq!(
            call.subject.as_deref(),
            Some("src/lib.rs"),
            "the subject is the file, never the patch text"
        );
    }

    #[test]
    fn codex_apply_patch_touches_every_file_of_a_multi_file_patch() {
        let patch = [
            "*** Begin Patch",
            "*** Update File: src/a.rs",
            "@@",
            "-x",
            "+y",
            "*** Add File: docs/new.md",
            "+# new",
            "*** Delete File: old.txt",
            r"*** Update File: src\b.rs",
            "*** Move to: src/c.rs",
            "@@",
            "-1",
            "+2",
            "*** End Patch",
        ]
        .join("\n");
        let got = normalize(
            Harness::Codex,
            &codex_post_tool("apply_patch", json!({ "command": patch })),
        );
        let rel: Vec<String> = got
            .touched
            .iter()
            .map(|p| {
                p.strip_prefix("/repo")
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(
            rel,
            vec!["src/a.rs", "docs/new.md", "old.txt", "src/b.rs", "src/c.rs"]
        );
        assert_eq!(
            got.call.unwrap().subject.as_deref(),
            Some("src/a.rs docs/new.md old.txt src/b.rs src/c.rs")
        );
        // Hunk content that happens to start with a header-like word is not
        // a path, and a header with nothing after it names nothing.
        assert_eq!(
            apply_patch_paths("+*** Update File: not/a/header\n*** Add File:   \n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn codex_logs_an_mcp_call_by_its_arguments_and_reads_its_project() {
        let got = normalize(
            Harness::Codex,
            &codex_post_tool(
                "mcp__crag__recall",
                json!({ "query": "port", "project": "leyoda" }),
            ),
        );
        assert!(got.touched.is_empty());
        assert_eq!(got.project.as_deref(), Some("leyoda"));
        let call = got.call.unwrap();
        assert_eq!(call.tool, "mcp__crag__recall");
        assert_eq!(
            call.subject.as_deref(),
            Some(r#"{"project":"leyoda","query":"port"}"#)
        );
    }

    #[test]
    fn cursor_reports_a_workspace_root_and_a_top_level_path() {
        // No cwd and no session_id: the dialect differs, the loop does not.
        let v = json!({
            "conversation_id": "c1",
            "workspace_roots": ["/repo", "/other"],
            "hook_event_name": "afterFileEdit",
            "file_path": "/repo/src/b.ts",
            "edits": [{ "old_string": "a", "new_string": "b" }]
        });
        let got = normalize(Harness::Cursor, &v);
        assert_eq!(got.session_id.as_deref(), Some("c1"));
        assert_eq!(got.cwd, Some(PathBuf::from("/repo")));
        assert_eq!(got.touched, vec![PathBuf::from("/repo/src/b.ts")]);
    }

    #[test]
    fn a_payload_missing_everything_yields_nothing_and_never_an_error() {
        // A hook that refuses to parse is a hook that breaks the session it
        // was supposed to help.
        let got = normalize(Harness::Codex, &json!({}));
        assert_eq!(got, Incoming::default());
        let got = normalize(Harness::Cursor, &json!({ "workspace_roots": [] }));
        assert_eq!(got.cwd, None);
        let got = normalize(
            Harness::ClaudeCode,
            &json!({ "tool_input": "not-an-object" }),
        );
        assert!(got.touched.is_empty());
    }

    #[test]
    fn cursor_needs_json_on_stdout_and_the_others_do_not() {
        // Cursor PARSES stdout; plain text there surfaces as a parse error
        // instead of as context.
        let out = render_context(Harness::Cursor, Event::Prompt, "remembered");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["additional_context"], "remembered");

        // Claude Code's prompt hook takes bare text.
        assert_eq!(
            render_context(Harness::ClaudeCode, Event::Prompt, "remembered"),
            "remembered"
        );

        // After a tool, Claude Code and Codex read only the envelope, named
        // for the event; plain stdout there never reaches the model.
        for h in [Harness::ClaudeCode, Harness::Codex] {
            let after = render_context(h, Event::PostTool, "touched");
            let v: Value = serde_json::from_str(&after).unwrap();
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
            assert_eq!(v["hookSpecificOutput"]["additionalContext"], "touched");
        }

        // Nothing to say means nothing printed, in every dialect.
        for h in Harness::ALL {
            assert_eq!(render_context(h, Event::Prompt, ""), "");
        }
    }

    #[test]
    fn every_installed_entry_carries_its_moments_timeout_and_the_hook_waits_less() {
        // What `crag init` writes, per harness: every moment, each with the
        // seconds the harness gives it. The hook's own wait on the daemon is
        // below it, so the harness never kills a hook mid-answer.
        for h in Harness::ALL {
            let home = tmphome(&format!("timeouts-{}", h.name()));
            install(h, &home, "/bin/crag").unwrap();
            let written = std::fs::read_to_string(h.config_path(&home)).unwrap();
            let v: Value = match h.dialect().shape {
                Shape::Plugin(_) => plugin_config_in(&written),
                Shape::Matcher | Shape::Flat | Shape::Kiro => {
                    serde_json::from_str(&written).unwrap()
                }
            };
            for e in Event::ALL {
                let Some(key) = e.key_for(h) else { continue };
                let kiro_entry;
                let plugin_entry;
                let hook = match h.dialect().shape {
                    Shape::Matcher => &v["hooks"][key][0]["hooks"][0],
                    Shape::Flat => &v["hooks"][key][0],
                    // The plugin spawns `exe` with `args`, no shell between:
                    // the same command, as the list it is.
                    Shape::Plugin(_) => {
                        let entry = &v["hooks"][e.as_str()];
                        let args: Vec<&str> = entry["args"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|a| a.as_str().unwrap())
                            .collect();
                        plugin_entry = json!({
                            "command": format!("{} {}", v["exe"].as_str().unwrap(), args.join(" ")),
                            "timeout": entry["timeout"],
                        });
                        &plugin_entry
                    }
                    Shape::Kiro => {
                        let found = v["hooks"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|x| x["trigger"] == key)
                            .unwrap();
                        kiro_entry = json!({
                            "command": found["action"]["command"],
                            "timeout": found["timeout"],
                        });
                        &kiro_entry
                    }
                };
                let named = if h.dialect().named_in_command {
                    format!(" --harness {}", h.name())
                } else {
                    String::new()
                };
                assert_eq!(
                    hook["command"],
                    format!("/bin/crag hook {}{named}", e.as_str()),
                    "{} {key}",
                    h.name()
                );
                let unit = if h.dialect().timeout_ms { 1000 } else { 1 };
                let want = unit
                    * match e {
                        Event::Prompt => 8,
                        Event::PostTool => 5,
                        Event::PreTool | Event::Reply => 3,
                    };
                assert_eq!(hook["timeout"], want, "{} {key}", h.name());
                assert!(e.wait_for(h).as_secs() < want, "{} {key}", h.name());
            }
            let _ = std::fs::remove_dir_all(&home);
        }
        assert_eq!(Event::Prompt.wait_for(Harness::ClaudeCode).as_secs(), 5);
    }

    /// The configuration `install` wrote into a plugin module.
    fn plugin_config_in(text: &str) -> Value {
        let at = text.find("const CRAG = ").expect("the module's config") + "const CRAG = ".len();
        let line = &text[at..text[at..].find('\n').unwrap() + at];
        serde_json::from_str(line.trim_end().trim_end_matches(';')).expect("config is JSON")
    }

    #[test]
    fn opencode_gets_crags_own_plugin_module_with_each_hooks_run_and_loses_it_on_uninstall() {
        let home = tmphome("opencode-plugin");
        let exe = r"C:\Program Files\crag\crag.exe";
        let i = install(Harness::OpenCode, &home, exe).unwrap();
        assert_eq!(
            i.path,
            home.join(".config")
                .join("opencode")
                .join("plugins")
                .join("crag.js")
        );
        assert_eq!(i.events, Event::ALL.to_vec());
        assert_eq!(i.replaced, 0);
        let text = std::fs::read_to_string(&i.path).unwrap();
        assert!(text.starts_with(PLUGIN_MARK));
        assert!(!text.contains(PLUGIN_CONFIG), "the config spot is filled");
        let v = plugin_config_in(&text);
        // Spawned with no shell between, so the path is unquoted, and
        // forward-slash like every command crag writes.
        assert_eq!(v["exe"], "C:/Program Files/crag/crag.exe");
        // Keyed by crag's moment, once each, so one module serves OpenCode
        // 1.x's hooks and 2.x's alike.
        assert_eq!(v["hooks"].as_object().unwrap().len(), 4);
        for moment in ["prompt", "post-tool", "pre-tool", "reply"] {
            assert_eq!(
                v["hooks"][moment]["args"],
                json!(["hook", moment, "--harness", "opencode"]),
                "{moment}"
            );
        }

        // Installing again changes nothing; a new binary path replaces it.
        assert_eq!(install(Harness::OpenCode, &home, exe).unwrap().replaced, 0);
        assert_eq!(
            install(Harness::OpenCode, &home, "/bin/crag")
                .unwrap()
                .replaced,
            1
        );
        assert_eq!(
            plugin_config_in(&std::fs::read_to_string(&i.path).unwrap())["exe"],
            "/bin/crag"
        );

        assert_eq!(uninstall(Harness::OpenCode, &home).unwrap(), 4);
        assert!(!i.path.exists());
        assert_eq!(uninstall(Harness::OpenCode, &home).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_plugin_crag_did_not_write_is_never_overwritten_or_removed() {
        let home = tmphome("opencode-foreign");
        let path = Harness::OpenCode.config_path(&home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mine = "export const Mine = async () => ({})\n";
        std::fs::write(&path, mine).unwrap();
        assert!(install(Harness::OpenCode, &home, "/bin/crag").is_err());
        assert_eq!(uninstall(Harness::OpenCode, &home).unwrap(), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_config_crag_edits_keeps_the_order_its_keys_were_written_in() {
        // Order can carry meaning (OpenCode cycles a model's variants in it),
        // and a file rewritten in another order is a diff the person never
        // asked for.
        let home = tmphome("key-order");
        let cfg = home.join(".config").join("opencode").join("opencode.json");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        let mine = r#"{"zeta":1,"provider":{"p":{"models":{"m":{"variants":{"off":{},"low":{},"high":{},"xhigh":{}}}}}},"alpha":2}"#;
        std::fs::write(&cfg, mine).unwrap();
        register_mcp(Harness::OpenCode, &home, "/bin/crag", "http://127.0.0.1:1").unwrap();
        let after = std::fs::read_to_string(&cfg).unwrap();
        let at = |k: &str| after.find(k).unwrap();
        assert!(at("\"zeta\"") < at("\"provider\"") && at("\"provider\"") < at("\"alpha\""));
        assert!(
            at("\"off\"") < at("\"low\"")
                && at("\"low\"") < at("\"high\"")
                && at("\"high\"") < at("\"xhigh\"")
        );
        // crag's own entry goes after everything the person wrote.
        assert!(at("\"alpha\"") < at("\"mcp\""));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn opencode_mcp_is_one_argv_list_and_keeps_the_users_other_keys() {
        let home = tmphome("opencode-mcp");
        let cfg = home.join(".config").join("opencode").join("opencode.json");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg,
            json!({
                "model": "desktop/qwen4",
                "mcp": {
                    "other": { "type": "remote", "url": "https://x" },
                    // An entry another shape wrote: `args` must not survive.
                    "crag": { "command": "/old/crag", "args": ["mcp"], "timeout": 9000 }
                }
            })
            .to_string(),
        )
        .unwrap();
        register_mcp(
            Harness::OpenCode,
            &home,
            "/bin/crag",
            "http://127.0.0.1:8786",
        )
        .unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["model"], "desktop/qwen4");
        assert_eq!(v["mcp"]["other"]["url"], "https://x");
        assert_eq!(
            v["mcp"]["crag"],
            json!({
                "type": "local",
                "command": ["/bin/crag", "mcp", "--url", "http://127.0.0.1:8786"],
                "timeout": 9000
            })
        );
        assert!(unregister_mcp(Harness::OpenCode, &home).unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert!(v["mcp"].get("crag").is_none());
        assert_eq!(v["mcp"]["other"]["url"], "https://x");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn opencode_names_crags_tools_its_own_way_and_normalize_spells_them_as_everyone_else() {
        let saved = normalize(
            Harness::OpenCode,
            &json!({ "session_id": "ses_1", "cwd": "/w", "tool_name": "crag_save",
                     "tool_input": { "project": "crag", "headline": "h" },
                     "tool_response": [{ "type": "text", "text": "Saved #12 in crag." }] }),
        );
        assert_eq!(saved.tool.as_deref(), Some("mcp__crag__save"));
        assert_eq!(saved.project.as_deref(), Some("crag"));
        assert!(saved.response.unwrap().contains("Saved #12 in crag."));
        // Another server's tool whose name happens to start alike is not crag's.
        for name in ["cragslist_find", "crag_dev_save", "crag_attach"] {
            let other = normalize(Harness::OpenCode, &json!({ "tool_name": name }));
            assert_eq!(other.tool.as_deref(), Some(name));
        }
        // Every other harness's spelling is left as it is.
        let claude = normalize(Harness::ClaudeCode, &json!({ "tool_name": "crag_save" }));
        assert_eq!(claude.tool.as_deref(), Some("crag_save"));
    }

    #[test]
    fn opencode_payloads_carry_its_own_argument_names_and_its_patches_name_their_files() {
        let edit = normalize(
            Harness::OpenCode,
            &json!({ "session_id": "ses_1", "cwd": "/w", "tool_name": "edit",
                     "tool_input": { "filePath": "/w/src/a.rs", "oldString": "x", "newString": "y" },
                     "tool_response": "Edit applied successfully." }),
        );
        assert_eq!(edit.touched, vec![PathBuf::from("/w/src/a.rs")]);
        assert_eq!(
            edit.call.as_ref().unwrap().subject.as_deref(),
            Some("/w/src/a.rs")
        );

        let shell = normalize(
            Harness::OpenCode,
            &json!({ "tool_name": "bash", "tool_input": { "command": "cargo test" } }),
        );
        assert_eq!(shell.command.as_deref(), Some("cargo test"));

        let patch = normalize(
            Harness::OpenCode,
            &json!({ "cwd": "/w", "tool_name": "apply_patch", "tool_input": { "patchText":
                "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n*** Add File: b.md\n+hi\n*** End Patch" } }),
        );
        assert_eq!(
            patch.touched,
            vec![
                PathBuf::from("/w").join("src/a.rs"),
                PathBuf::from("/w").join("b.md")
            ]
        );
        assert_eq!(patch.command, None, "a patch is not a command line");

        // 2.x: files ride as `path`, the shell is `shell`, the patch tool is
        // `patch`.
        let edit2 = normalize(
            Harness::OpenCode,
            &json!({ "cwd": "/w", "tool_name": "edit",
                     "tool_input": { "path": "src/a.rs", "oldString": "x", "newString": "y" } }),
        );
        assert_eq!(edit2.touched, vec![PathBuf::from("/w").join("src/a.rs")]);
        let shell2 = normalize(
            Harness::OpenCode,
            &json!({ "tool_name": "shell", "tool_input": { "command": "cargo test" } }),
        );
        assert_eq!(shell2.command.as_deref(), Some("cargo test"));
        let patch2 = normalize(
            Harness::OpenCode,
            &json!({ "cwd": "/w", "tool_name": "patch", "tool_input": { "patchText":
                "*** Begin Patch\n*** Delete File: old.md\n*** End Patch" } }),
        );
        assert_eq!(patch2.touched, vec![PathBuf::from("/w").join("old.md")]);
        // A tool named `patch` elsewhere is not read as one.
        let other = normalize(
            Harness::Codex,
            &json!({ "tool_name": "patch", "tool_input": { "command": "*** Add File: x" } }),
        );
        assert!(other.touched.is_empty());

        let failed = normalize(
            Harness::OpenCode,
            &json!({ "tool_name": "bash", "tool_input": { "command": "false" }, "error": "exit 1" }),
        );
        assert_eq!(failed.failed, Some(true));
        assert_eq!(failed.call.unwrap().ok, Some(false));

        let reply = normalize(
            Harness::OpenCode,
            &json!({ "session_id": "ses_1", "cwd": "/w", "last_assistant_message": "done" }),
        );
        assert_eq!(reply.reply.as_deref(), Some("done"));
    }

    #[test]
    fn a_command_is_spelled_the_one_way_both_shells_accept() {
        // `sh -c` cannot run a backslash path — backslash is its escape
        // character — and fails with "No such file or directory" while the
        // binary sits right there. Windows accepts forward slashes in an
        // executable path; so does every POSIX shell.
        assert_eq!(command_path(r"D:\crag\crag.exe"), "D:/crag/crag.exe");
        assert_eq!(command_path("/usr/local/bin/crag"), "/usr/local/bin/crag");
        // A space needs quoting, and the quoted form still parses back as ours.
        let quoted = command_path(r"C:\Program Files\crag\crag.exe");
        assert_eq!(quoted, "\"C:/Program Files/crag/crag.exe\"");
        assert!(is_crag_entry(
            &json!({ "command": format!("{quoted} hook prompt") })
        ));
    }

    #[test]
    fn a_hook_command_is_an_absolute_path() {
        // A bare name assumes crag is on the PATH of whatever process the
        // harness spawns. That shipped once and left every session failing
        // with "command not found".
        let (_, e) = entry_for(Harness::ClaudeCode, "/usr/local/bin/crag", Event::Prompt).unwrap();
        let cmd = e["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(cmd, "/usr/local/bin/crag hook prompt");
        assert!(cmd.starts_with('/'));
    }

    #[test]
    fn installing_twice_leaves_one_hook_and_replaces_the_old_shape() {
        let home = tmphome("twice");
        let cfg = Harness::ClaudeCode.config_path(&home);
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        // A settings file carrying an older crag install AND another tool's
        // hook AND unrelated keys.
        std::fs::write(
            &cfg,
            json!({
                "model": "opus",
                "permissions": { "defaultMode": "auto" },
                "hooks": {
                    "UserPromptSubmit": [
                        { "matcher": "*", "hooks": [{ "type": "command", "command": "crag recall-inject --hook" }] },
                        { "matcher": "*", "hooks": [{ "type": "command", "command": "other-tool --go" }] }
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();

        let a = install(Harness::ClaudeCode, &home, "/bin/crag").unwrap();
        assert!(
            a.replaced >= 1,
            "the old bare-command entry must be recognised as crag's"
        );
        let b = install(Harness::ClaudeCode, &home, "/bin/crag").unwrap();
        assert!(b.replaced >= 1);

        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        let ups = v["hooks"]["UserPromptSubmit"].as_array().unwrap();
        let crag_entries = ups.iter().filter(|e| is_crag_entry(e)).count();
        assert_eq!(
            crag_entries, 1,
            "installing twice must leave ONE hook, not two"
        );
        // Everything else survives untouched.
        assert_eq!(v["model"], "opus");
        assert_eq!(v["permissions"]["defaultMode"], "auto");
        assert_eq!(ups.iter().filter(|e| !is_crag_entry(e)).count(), 1);

        let removed = uninstall(Harness::ClaudeCode, &home).unwrap();
        assert!(removed >= 1);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["model"], "opus", "uninstall is the exact inverse");
        let ups = v["hooks"]["UserPromptSubmit"].as_array().unwrap();
        assert_eq!(ups.len(), 1, "the other tool's hook stays");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_moment_the_dialect_no_longer_declares_is_cleaned_up_on_reinstall() {
        // The shape this guards: a crag entry sitting under a key the
        // Dialect does not declare — here Codex's `SessionEnd`, which
        // crag has never mapped a moment to. install() only ever touched
        // keys it was about to write to, so a Dialect narrowing its own
        // event_keys left such an entry installed forever with nothing to
        // clean it. This asserts the cleanup pass removes it.
        let home = tmphome("stray-moment");
        let cfg = Harness::Codex.config_path(&home);
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg,
            json!({
                "hooks": {
                    "SessionEnd": [
                        { "hooks": [{ "type": "command", "command": "/bin/crag hook session-end" }] }
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();

        let r = install(Harness::Codex, &home, "/bin/crag").unwrap();
        assert!(
            r.replaced >= 1,
            "the stray entry must be recognised and removed"
        );

        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert!(
            v["hooks"].get("SessionEnd").is_none(),
            "a key with nothing left under it is dropped, not left as an empty array"
        );
        assert!(
            v["hooks"].get("PostToolUse").is_some(),
            "and the moments Codex does declare are installed"
        );
    }

    #[test]
    fn mcp_registration_launches_the_bridge_as_a_subprocess_not_an_http_call() {
        let home = tmphome("mcpreg");
        let path = register_mcp(
            Harness::ClaudeCode,
            &home,
            "/bin/crag",
            "http://127.0.0.1:8786",
        )
        .unwrap()
        .expect("Claude Code has an established MCP shape");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["crag"]["command"], "/bin/crag");
        assert_eq!(
            v["mcpServers"]["crag"]["args"],
            json!(["mcp", "--url", "http://127.0.0.1:8786"])
        );
        // Cursor's file lives inside its marker directory, which a fresh
        // machine may not have yet: the registration creates it.
        let path = register_mcp(Harness::Cursor, &home, "/bin/crag", "http://127.0.0.1:8786")
            .unwrap()
            .expect("Cursor has an established MCP shape");
        assert!(path.ends_with(".cursor/mcp.json"));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["crag"]["command"], "/bin/crag");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn mcp_registration_preserves_other_servers_and_top_level_keys() {
        let home = tmphome("mcpother");
        let path = Harness::ClaudeCode.mcp_config_path(&home).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!({
                "someOtherKey": "kept",
                "mcpServers": { "github": { "type": "http", "url": "https://api.githubcopilot.com/mcp/" } }
            })
            .to_string(),
        )
        .unwrap();

        register_mcp(
            Harness::ClaudeCode,
            &home,
            "/bin/crag",
            "http://127.0.0.1:8786",
        )
        .unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["someOtherKey"], "kept");
        assert_eq!(
            v["mcpServers"]["github"]["url"],
            "https://api.githubcopilot.com/mcp/"
        );
        assert_eq!(v["mcpServers"]["crag"]["command"], "/bin/crag");

        assert!(unregister_mcp(Harness::ClaudeCode, &home).unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(v["mcpServers"].get("crag").is_none());
        assert_eq!(
            v["mcpServers"]["github"]["url"],
            "https://api.githubcopilot.com/mcp/"
        );
        assert_eq!(v["someOtherKey"], "kept");
        // Uninstalling twice is honest about having nothing left to remove.
        assert!(!unregister_mcp(Harness::ClaudeCode, &home).unwrap());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn re_registering_updates_commandargs_without_deleting_other_keys_on_crags_own_entry() {
        // Same regression the TOML preserve test below guards, for the JSON
        // path: register must UPDATE crag's own entry, not replace it, so a
        // key this function does not know about survives re-registration.
        let home = tmphome("mcp-json-merge");
        let path = Harness::ClaudeCode.mcp_config_path(&home).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!({
                "mcpServers": {
                    "crag": { "command": "/old/crag", "someUnknownKey": "kept" }
                }
            })
            .to_string(),
        )
        .unwrap();

        register_mcp(
            Harness::ClaudeCode,
            &home,
            "/bin/crag",
            "http://127.0.0.1:8786",
        )
        .unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["crag"]["command"], "/bin/crag");
        assert_eq!(v["mcpServers"]["crag"]["someUnknownKey"], "kept");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn codexs_toml_registration_preserves_every_other_byte() {
        // Mirrors the JSON test above, but for a file crag does NOT own —
        // real shape of ~/.codex/config.toml: other MCP servers, an env
        // sub-table, a comment. Only [mcp_servers.crag] may change.
        let home = tmphome("codex-mcp-preserve");
        let path = Harness::Codex.mcp_config_path(&home).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"# hand-maintained, do not clobber
[mcp_servers.node_repl]
command = "C:/node_repl.exe"

[mcp_servers.node_repl.env]
NODE_REPL_NATIVE_PIPE_CONNECT_TIMEOUT_MS = "1000"

[mcp_servers.crag]
command = "D:/playground/crag/.venv/Scripts/crag-anchor-mcp.exe"

[mcp_servers.crag.env]
CRAG_ANCHOR_URL = "http://127.0.0.1:8786"

[mcp_servers.crag.tools.recall]
approval_mode = "approve"

[mcp_servers.github]
url = "https://api.githubcopilot.com/mcp/"
bearer_token_env_var = "GH_TOKEN"

[shell_environment_policy]
inherit = "core"
"#;
        std::fs::write(&path, original).unwrap();

        register_mcp(Harness::Codex, &home, "/bin/crag", "http://127.0.0.1:8786").unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        let doc: toml_edit::DocumentMut = written.parse().unwrap();

        assert_eq!(
            doc["mcp_servers"]["crag"]["command"].as_str(),
            Some("/bin/crag")
        );
        assert_eq!(
            doc["mcp_servers"]["crag"]["args"].as_array().unwrap().len(),
            3
        );
        // crag's OWN entry is UPDATED, not replaced — a stale command/args
        // must not take a trust setting down with it. approval_mode governs whether Codex asks before
        // running this tool; silently deleting it is a behavior change, not
        // housekeeping.
        assert_eq!(
            doc["mcp_servers"]["crag"]["tools"]["recall"]["approval_mode"].as_str(),
            Some("approve"),
            "an existing trust setting under crag's own entry must survive re-registration"
        );
        assert_eq!(
            doc["mcp_servers"]["crag"]["env"]["CRAG_ANCHOR_URL"].as_str(),
            Some("http://127.0.0.1:8786")
        );
        // Every OTHER server's table, untouched.
        assert_eq!(
            doc["mcp_servers"]["node_repl"]["command"].as_str(),
            Some("C:/node_repl.exe")
        );
        assert_eq!(
            doc["mcp_servers"]["node_repl"]["env"]["NODE_REPL_NATIVE_PIPE_CONNECT_TIMEOUT_MS"]
                .as_str(),
            Some("1000")
        );
        assert_eq!(
            doc["mcp_servers"]["github"]["bearer_token_env_var"].as_str(),
            Some("GH_TOKEN")
        );
        assert_eq!(
            doc["shell_environment_policy"]["inherit"].as_str(),
            Some("core")
        );
        assert!(written.contains("# hand-maintained, do not clobber"));

        assert!(unregister_mcp(Harness::Codex, &home).unwrap());
        let after = std::fs::read_to_string(&path).unwrap();
        let doc: toml_edit::DocumentMut = after.parse().unwrap();
        assert!(doc["mcp_servers"].get("crag").is_none());
        assert_eq!(
            doc["mcp_servers"]["node_repl"]["command"].as_str(),
            Some("C:/node_repl.exe")
        );
        assert!(after.contains("# hand-maintained, do not clobber"));
        assert!(!unregister_mcp(Harness::Codex, &home).unwrap());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_settings_file_that_does_not_parse_is_backed_up_and_left_alone() {
        // These files hold permissions, model choices and other tools' hooks.
        // A half-understood file is not a file to rewrite.
        let home = tmphome("invalid");
        let cfg = Harness::ClaudeCode.config_path(&home);
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(&cfg, "{ this is not json").unwrap();

        let err = install(Harness::ClaudeCode, &home, "/bin/crag").unwrap_err();
        assert!(err.to_string().contains("not valid JSON"), "{err}");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "{ this is not json");
        let backups: Vec<_> = std::fs::read_dir(cfg.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("invalid-"))
            .collect();
        assert_eq!(backups.len(), 1, "the raw bytes are kept");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn cursor_gets_a_flat_schema_and_a_version() {
        let home = tmphome("cursor");
        install(Harness::Cursor, &home, "/bin/crag").unwrap();
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(Harness::Cursor.config_path(&home)).unwrap(),
        )
        .unwrap();
        assert_eq!(v["version"], 1);
        // Flat: command directly on the entry, no matcher group.
        let entry = &v["hooks"]["beforeSubmitPrompt"][0];
        assert_eq!(entry["command"], "/bin/crag hook prompt");
        assert!(entry.get("hooks").is_none());
        // And its own name for the post-tool moment.
        assert!(v["hooks"]["afterFileEdit"].is_array());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn connect_prints_exactly_what_an_install_writes() {
        // The snippet is built from the same entries the writers use, so
        // pasting it by hand attaches crag the way `crag init` would.
        for h in Harness::ALL {
            let home = tmphome(&format!("snippet-{}", h.name()));
            let text = snippet(h, &home, "/bin/crag", "http://127.0.0.1:8786");
            let cfg = h.config_path(&home).display().to_string();
            assert!(text.starts_with(&cfg), "{}: {text}", h.name());
            assert!(!h.config_path(&home).exists(), "connect writes nothing");

            install(h, &home, "/bin/crag").unwrap();
            let written = std::fs::read_to_string(h.config_path(&home)).unwrap();
            let body = &text[cfg.len() + 1..];
            if let Shape::Plugin(_) = h.dialect().shape {
                // A module is printed whole, byte for byte as written.
                assert!(body.starts_with(&written), "{}", h.name());
            } else {
                let written: Value = serde_json::from_str(&written).unwrap();
                let end = body.find("\n}\n").map(|i| i + 2).unwrap();
                let printed: Value = serde_json::from_str(&body[..end]).unwrap();
                assert_eq!(printed["hooks"], written["hooks"], "{}", h.name());
            }

            if let Some(mcp) = h.mcp_config_path(&home) {
                assert!(
                    text.contains(&mcp.display().to_string()),
                    "{}: no MCP file named",
                    h.name()
                );
                assert!(text.contains("\"mcp\""), "{}: {text}", h.name());
            }
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    #[test]
    fn grok_is_told_apart_from_claude_code_by_its_camel_case_event_field() {
        // The same command runs from ~/.claude/settings.json for both, so the
        // payload is all there is to go on.
        let grok = json!({
            "hookEventName": "post_tool_use", "hook_event_name": "PostToolUse",
            "sessionId": "g1", "session_id": "g1", "cwd": "/repo", "workspaceRoot": "/repo",
            "toolName": "search_replace", "tool_name": "search_replace",
            "toolInput": { "file_path": "src/a.rs", "old_string": "a", "new_string": "b" }
        });
        assert_eq!(detect_from_payload(&grok), Harness::GrokBuild);
        let got = normalize(Harness::GrokBuild, &grok);
        assert_eq!(got.session_id.as_deref(), Some("g1"));
        assert_eq!(got.touched, vec![PathBuf::from("/repo").join("src/a.rs")]);
        let claude = json!({ "hook_event_name": "PostToolUse", "session_id": "c1", "cwd": "/r" });
        assert_eq!(detect_from_payload(&claude), Harness::ClaudeCode);
    }

    #[test]
    fn copilot_tool_args_are_read_as_an_object_or_as_encoded_json() {
        let object = json!({
            "sessionId": "s", "cwd": "/repo", "toolName": "bash",
            "toolArgs": { "command": "cargo test" }
        });
        let encoded = json!({
            "sessionId": "s", "cwd": "/repo", "toolName": "bash",
            "toolArgs": "{\"command\":\"cargo test\"}"
        });
        for v in [&object, &encoded] {
            assert_eq!(detect_from_payload(v), Harness::Copilot);
            let got = normalize(Harness::Copilot, v);
            assert_eq!(got.command.as_deref(), Some("cargo test"), "{v}");
            assert_eq!(got.call.unwrap().subject.as_deref(), Some("cargo test"));
        }
        let view = json!({
            "sessionId": "s", "cwd": "/repo", "toolName": "view",
            "toolArgs": "{\"path\":\"/repo/README.md\"}"
        });
        assert_eq!(
            normalize(Harness::Copilot, &view).touched,
            vec![PathBuf::from("/repo/README.md")]
        );
        // A patch is a string that is not an object, and stays one.
        let patch = json!({
            "sessionId": "s", "cwd": "/repo", "toolName": "apply_patch",
            "toolArgs": "*** Begin Patch\n*** Update File: src/a.rs\n*** End Patch"
        });
        assert_eq!(
            normalize(Harness::Copilot, &patch).touched,
            vec![PathBuf::from("/repo").join("src/a.rs")]
        );
        let out = render_context(Harness::Copilot, Event::PostTool, "touched");
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            json!({ "additionalContext": "touched" })
        );
    }

    #[test]
    fn gemini_cli_is_given_milliseconds_and_its_settings_keep_every_other_key() {
        let home = tmphome("gemini");
        assert!(!Harness::GeminiCli.is_present(&home));
        // Antigravity's directory alone is not Gemini CLI.
        std::fs::create_dir_all(home.join(".gemini/antigravity")).unwrap();
        assert!(!Harness::GeminiCli.is_present(&home));
        let cfg = Harness::GeminiCli.config_path(&home);
        std::fs::write(
            &cfg,
            r#"{"theme":"dark","mcpServers":{"other":{"command":"x"}}}"#,
        )
        .unwrap();
        assert!(Harness::GeminiCli.is_present(&home));
        install(Harness::GeminiCli, &home, "/bin/crag").unwrap();
        register_mcp(
            Harness::GeminiCli,
            &home,
            "/bin/crag",
            "http://127.0.0.1:8786",
        )
        .unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark");
        assert!(v.get("version").is_none(), "{v}");
        assert_eq!(v["mcpServers"]["other"]["command"], "x");
        assert_eq!(v["mcpServers"]["crag"]["command"], "/bin/crag");
        let prompt = &v["hooks"]["BeforeAgent"][0];
        assert!(prompt.get("matcher").is_none());
        assert_eq!(prompt["hooks"][0]["timeout"], 8000);
        assert_eq!(
            prompt["hooks"][0]["command"],
            "/bin/crag hook prompt --harness gemini-cli"
        );
        assert_eq!(v["hooks"]["AfterTool"][0]["hooks"][0]["timeout"], 5000);
        assert_eq!(uninstall(Harness::GeminiCli, &home).unwrap(), 2);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn copilot_registers_a_local_server_and_a_versioned_hook_file() {
        let home = tmphome("copilot");
        install(Harness::Copilot, &home, "/bin/crag").unwrap();
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(Harness::Copilot.config_path(&home)).unwrap(),
        )
        .unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(
            v["hooks"]["postToolUse"][0]["command"],
            "/bin/crag hook post-tool --harness copilot"
        );
        let path = register_mcp(
            Harness::Copilot,
            &home,
            "/bin/crag",
            "http://127.0.0.1:8786",
        )
        .unwrap()
        .unwrap();
        let m: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(m["mcpServers"]["crag"]["type"], "local");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_failed_call_reaches_the_log_through_claude_codes_failure_event() {
        let home = tmphome("failure-event");
        install(Harness::ClaudeCode, &home, "/bin/crag").unwrap();
        let v: Value = serde_json::from_str(
            &std::fs::read_to_string(Harness::ClaudeCode.config_path(&home)).unwrap(),
        )
        .unwrap();
        let failure = &v["hooks"]["PostToolUseFailure"][0];
        assert_eq!(failure["matcher"], "*", "{v}");
        assert_eq!(failure["hooks"][0]["command"], "/bin/crag hook post-tool");
        // prompt, post-tool, its failure event, pre-tool and the turn's end.
        assert_eq!(uninstall(Harness::ClaudeCode, &home).unwrap(), 5);

        // The documented payload: the call, and an `error` beside it.
        let failed = json!({
            "session_id": "s", "cwd": "/repo", "hook_event_name": "PostToolUseFailure",
            "tool_name": "Bash", "tool_input": { "command": "npm test" },
            "error": "Exit code 1\nError: Cannot find module 'express'"
        });
        let call = normalize(Harness::ClaudeCode, &failed).call.unwrap();
        assert_eq!(
            (call.subject.as_deref(), call.ok),
            (Some("npm test"), Some(false))
        );
        let passed = json!({
            "session_id": "s", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Bash", "tool_input": { "command": "npm test" }
        });
        assert_eq!(
            normalize(Harness::ClaudeCode, &passed).call.unwrap().ok,
            Some(true)
        );
        // A harness that does not say leaves the outcome unknown.
        let codex = json!({ "turn_id": "t", "cwd": "/r", "tool_name": "Bash",
                            "tool_input": { "command": "npm test" } });
        assert_eq!(normalize(Harness::Codex, &codex).call.unwrap().ok, None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn presence_is_judged_by_shape_not_by_asking() {
        let home = tmphome("detect");
        for h in Harness::ALL {
            assert!(!h.is_present(&home));
        }
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        assert!(Harness::ClaudeCode.is_present(&home));
        assert!(!Harness::Cursor.is_present(&home));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_tool_result_is_read_as_the_text_inside_it() {
        // Claude Code's Read returns an object holding the file; Bash returns
        // stdout and stderr. What is kept is the text, not the JSON around it.
        let payload = serde_json::json!({
            "session_id": "s", "cwd": "/repo", "hook_event_name": "PostToolUse",
            "tool_name": "Bash", "tool_input": { "command": "date" },
            "tool_response": { "stdout": "deadline 7 Dec", "stderr": "", "interrupted": false }
        });
        let got = normalize(Harness::ClaudeCode, &payload);
        assert_eq!(got.response.as_deref(), Some("deadline 7 Dec"));

        let read = serde_json::json!({
            "session_id": "s", "cwd": "/repo", "tool_name": "Read",
            "tool_input": { "file_path": "/repo/a.md" },
            "tool_response": { "type": "text", "file": { "filePath": "/repo/a.md", "content": "line one\nline two" } }
        });
        let text = normalize(Harness::ClaudeCode, &read).response.unwrap();
        assert!(text.contains("line one\nline two"), "{text}");

        // A plain string result is kept as it is.
        let plain =
            serde_json::json!({ "cwd": "/repo", "tool_name": "X", "tool_response": "done" });
        assert_eq!(
            normalize(Harness::ClaudeCode, &plain).response.as_deref(),
            Some("done")
        );
    }

    #[test]
    fn a_harness_that_does_not_declare_where_results_ride_reads_none() {
        let payload = serde_json::json!({
            "toolName": "edit", "toolArgs": { "path": "/repo/a" }, "cwd": "/repo",
            "tool_response": "should not be read"
        });
        assert_eq!(normalize(Harness::Copilot, &payload).response, None);
    }
}

/// The user turns of every transcript `harness` keeps under `home`
/// ([`Author::Transcript`]'s `kept_in`), and how many files they came from.
/// Empty for a harness that keeps none crag can read.
pub fn kept_turns(harness: Harness, home: &Path) -> (Vec<crag_core::observe::author::Turn>, usize) {
    let record = match harness.dialect().author {
        Author::Recorded(record) | Author::Typed(Some(record)) => record,
        Author::Unrecorded | Author::Typed(None) => return (Vec::new(), 0),
    };
    let files = transcripts(harness, home);
    let mut turns: Vec<_> = files
        .iter()
        .flat_map(|f| crag_core::observe::author::turns(f, &record))
        .collect();
    let mut read = files.len();
    // A store is the harness's projection of its conversations: read for the
    // sessions whose transcript is gone, never beside a transcript it copies.
    let in_files: std::collections::HashSet<String> =
        turns.iter().map(|t| t.session.clone()).collect();
    for store in record.stores {
        if join_rel(home, store.at).is_file() {
            turns.extend(
                crag_core::observe::author::store_turns(home, store, &record)
                    .into_iter()
                    .filter(|t| !in_files.contains(&t.session)),
            );
            read += 1;
        }
    }
    (turns, read)
}

/// The transcripts `harness` keeps under `home`, one file a session, as far as crag
/// knows where.
pub fn transcripts(harness: Harness, home: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Author::Recorded(record) | Author::Typed(Some(record)) = harness.dialect().author {
        for dir in record.kept_in {
            jsonl_below(&join_rel(home, dir), &mut files);
        }
    }
    files
}

/// Gives a ledger's old notes the sessions the Claude Code and Codex transcripts
/// under `home` show, unless it does not wait for that
/// ([`crag_core::origin::awaits_sessions`]). Everything that signs comes after
/// this. `conn` gives the ledger, which is not held while the transcripts are
/// read: that can take a minute. Returns how many notes got one.
pub(crate) fn settle_sessions<C>(conn: impl Fn() -> C, home: &Path) -> anyhow::Result<usize>
where
    C: std::ops::Deref<Target = rusqlite::Connection>,
{
    use crag_core::origin;
    if !origin::awaits_sessions(&conn())? {
        return origin::settle_sessions(&conn(), &[]);
    }
    let mut found = Vec::new();
    for (dir, read) in [
        (
            home.join(".claude").join("projects"),
            origin::saves_in_claude_code as fn(&str) -> Vec<_>,
        ),
        (home.join(".codex").join("sessions"), origin::saves_in_codex),
    ] {
        let mut files = Vec::new();
        jsonl_below(&dir, &mut files);
        for file in files {
            if let Ok(text) = std::fs::read_to_string(&file) {
                if text.contains("Saved #") {
                    found.extend(read(&text));
                }
            }
        }
    }
    // The id of a session that was forgotten does not come back this way.
    let rules = crag_core::keep::load(&home.join(".crag"));
    found.retain(|saved| !rules.forgot(&saved.session));
    origin::settle_sessions(&conn(), &found)
}

/// Every `*.jsonl` file at or below `dir`.
pub(crate) fn jsonl_below(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            jsonl_below(&path, out);
        } else if path.extension().is_some_and(|x| x == "jsonl") {
            out.push(path);
        }
    }
}

/// Writes the live lookup's author for every user turn of the transcripts in
/// `CRAG_AUTHOR_TRANSCRIPT` (Claude Code) and `CRAG_AUTHOR_ROLLOUT` (Codex)
/// to `CRAG_AUTHOR_OUT`, read by their declared records: what two builds
/// are compared by. Run by hand with `--ignored`.
#[cfg(test)]
mod declared_records_on_real_transcripts {
    #[test]
    #[ignore]
    fn dump() {
        use crag_core::observe::author::dump;
        let mut out = String::new();
        if let Ok(p) = std::env::var("CRAG_AUTHOR_TRANSCRIPT") {
            out += &dump(std::path::Path::new(&p), &super::CLAUDE_CODE_RECORD, "cc");
        }
        if let Ok(p) = std::env::var("CRAG_AUTHOR_ROLLOUT") {
            out += &dump(std::path::Path::new(&p), &super::CODEX_RECORD, "codex");
        }
        std::fs::write(std::env::var("CRAG_AUTHOR_OUT").unwrap(), out).unwrap();
    }
}

/// For the Codex rollout in `CRAG_AUTHOR_ROLLOUT`: for every person-typed
/// item, the rollout cut just before the line that holds it (what Codex has
/// written when its prompt hook runs) must give no author, and the whole
/// rollout (what a turn's end reads) must give the operator. Prints the
/// counts. Run by hand with `--ignored`.
#[cfg(test)]
mod codex_hook_time_on_a_real_rollout {
    #[test]
    #[ignore]
    fn cut() {
        use crag_core::observe::{author, OPERATOR};
        let src = std::env::var("CRAG_AUTHOR_ROLLOUT").unwrap();
        let text = std::fs::read_to_string(&src).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let dir = std::env::temp_dir().join(format!("crag-codex-cut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cut_path = dir.join("cut.jsonl");
        let (mut checked, mut wrong_at_hook, mut right_at_end) = (0, 0, 0);
        for (i, l) in lines.iter().enumerate() {
            let v: serde_json::Value = serde_json::from_str(l).unwrap_or_default();
            for (turn, said, by) in author::line_turns(&v, &super::CODEX_RECORD) {
                if by.as_deref() != Some(OPERATOR) {
                    continue;
                }
                let turn = turn.unwrap();
                checked += 1;
                std::fs::write(&cut_path, lines[..i].join("\n")).unwrap();
                if author::turn_author(&cut_path, &super::CODEX_RECORD, &turn, &said).is_some() {
                    wrong_at_hook += 1;
                }
                let whole = std::path::Path::new(&src);
                if author::turn_author(whole, &super::CODEX_RECORD, &turn, &said).as_deref()
                    == Some(OPERATOR)
                {
                    right_at_end += 1;
                }
            }
        }
        println!("typed prompts {checked}: author given before written {wrong_at_hook}, operator at turn end {right_at_end}");
        assert_eq!(wrong_at_hook, 0);
        assert_eq!(right_at_end, checked);
    }
}

#[cfg(test)]
mod qwen_code_record {
    use crag_core::observe::{author, OPERATOR};
    use serde_json::json;

    /// Records as QwenLM/qwen-code's chatRecordingService writes them.
    #[test]
    fn only_a_real_users_own_record_is_the_operators() {
        let dir = std::env::temp_dir().join(format!("crag-qwen-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let base = |id: &str, text: &str| {
            json!({"uuid": id, "parentUuid": null, "sessionId": "s", "timestamp": "2026-12-20T10:00:00Z",
                   "type": "user", "cwd": "/w", "version": "1", "promptId": id,
                   "message": {"role": "user", "parts": [{"text": text}]}})
        };
        let mut typed = base("p1", "fix the build");
        typed["provenance"] = json!("real_user");
        let mut cron = base("p2", "nightly check");
        cron["provenance"] = json!("system");
        cron["subtype"] = json!("cron");
        let mut sub = base("p3", "subagent task");
        sub["provenance"] = json!("real_user");
        sub["agentId"] = json!("a1");
        let mut modp = base("p4", "from a mod");
        modp["provenance"] = json!("mod_prompt");
        let legacy = base("p5", "no provenance written");
        let lines = [typed, cron, sub, modp, legacy];
        std::fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
        let by =
            |id: &str, text: &str| author::turn_author(&path, &super::QWEN_CODE_RECORD, id, text);
        assert_eq!(by("p1", "fix the build").as_deref(), Some(OPERATOR));
        assert_eq!(by("p2", "nightly check").as_deref(), Some("system"));
        assert_eq!(by("p3", "subagent task").as_deref(), Some("subagent"));
        assert_eq!(by("p4", "from a mod").as_deref(), Some("mod_prompt"));
        assert_eq!(by("p5", "no provenance written"), None);
        assert_eq!(author::turns(&path, &super::QWEN_CODE_RECORD).len(), 5);
    }

    #[test]
    fn qwen_ends_a_turn_with_stop_and_says_what_it_answered() {
        let d = super::Harness::QwenCode.dialect();
        assert_eq!(d.event_keys[3], Some("Stop"));
        let v = json!({"session_id": "s", "cwd": "/w", "hook_event_name": "Stop",
                       "transcript_path": "/t.jsonl", "last_assistant_message": "done"});
        assert_eq!(
            super::normalize(super::Harness::QwenCode, &v)
                .reply
                .as_deref(),
            Some("done")
        );
    }
}

#[cfg(test)]
mod opencode_record {
    use crag_core::observe::{author, OPERATOR};

    /// A database shaped as OpenCode 2.x writes its `session_message` rows.
    #[test]
    fn a_session_message_is_the_operators_only_when_its_type_is_user() {
        let home = std::env::temp_dir().join(format!("crag-opencode-{}", std::process::id()));
        let dir = home.join(".local/share/opencode");
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("opencode.db");
        let _ = std::fs::remove_file(&db);
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT, seq INTEGER,
                 time_created INTEGER, time_updated INTEGER, data TEXT);
             INSERT INTO session_message VALUES
               ('m1','ses_a','user',1,1797717577256,0,'{\"text\":\"what did you do\"}'),
               ('m2','ses_a','synthetic',2,1797717731330,0,'{\"text\":\"<background-result>\"}'),
               ('m3','ses_a','assistant',3,1797717731400,0,'{\"content\":[]}'),
               ('m4','ses_a','system',4,1797717602841,0,'{\"text\":\"Today is\"}');",
        )
        .unwrap();
        drop(conn);
        let store = &super::OPENCODE_RECORD.stores[0];
        let turns = author::store_turns(&home, store, &super::OPENCODE_RECORD);
        let got: Vec<(&str, Option<&str>)> = turns
            .iter()
            .map(|t| (t.text.as_str(), t.said_by.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("what did you do", Some(OPERATOR)),
                ("<background-result>", Some("synthetic")),
                ("Today is", Some("system")),
            ]
        );
        assert!(turns.iter().all(|t| t.session == "ses_a"));
        assert_eq!(turns[0].at.as_deref(), Some("2026-12-19T21:59:37.256Z"));
    }
}

#[cfg(test)]
mod codex_thread_history {
    use crag_core::observe::OPERATOR;

    /// Codex's thread history and state databases, shaped as Codex writes
    /// them (Dec 2026): who wrote a message is the thread's `source`.
    #[test]
    fn a_thread_history_message_is_the_operators_unless_another_agent_spawned_the_thread() {
        let home = std::env::temp_dir().join(format!("crag-codex-th-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let codex = home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        let th = rusqlite::Connection::open(codex.join("thread_history_1.sqlite")).unwrap();
        th.execute_batch(
            r#"CREATE TABLE thread_items (thread_id TEXT, turn_id TEXT, item_id TEXT,
                   rollout_ordinal INTEGER, created_at_ms INTEGER, item_json TEXT, item_type TEXT);
               INSERT INTO thread_items VALUES
                 ('t-top','turn-1','i1',1,1797717577256,
                  '{"type":"userMessage","id":"i1","clientId":null,"content":[{"type":"text","text":"ship it"},{"type":"localImage","path":"a.png"}]}','userMessage'),
                 ('t-top','turn-1','i2',2,1797717577300,
                  '{"type":"agentMessage","id":"i2","content":[{"type":"text","text":"done"}]}','agentMessage'),
                 ('t-sub','turn-1','i3',1,1797717600000,
                  '{"type":"userMessage","id":"i3","clientId":null,"content":[{"type":"text","text":"audit the repo"}]}','userMessage'),
                 ('t-unknown','turn-1','i4',1,1797717700000,
                  '{"type":"userMessage","id":"i4","clientId":null,"content":[{"type":"text","text":"who am i"}]}','userMessage');"#,
        )
        .unwrap();
        drop(th);
        let st = rusqlite::Connection::open(codex.join("state_5.sqlite")).unwrap();
        st.execute_batch(
            r#"CREATE TABLE threads (id TEXT PRIMARY KEY, source TEXT);
               INSERT INTO threads VALUES
                 ('t-top','vscode'),
                 ('t-sub','{"subagent":{"thread_spawn":{"parent_thread_id":"t-top","depth":1}}}');"#,
        )
        .unwrap();
        drop(st);
        let (turns, read) = super::kept_turns(super::Harness::Codex, &home);
        assert_eq!(read, 1, "the store is read");
        let mut got: Vec<(&str, &str, Option<&str>)> = turns
            .iter()
            .map(|t| (t.session.as_str(), t.text.as_str(), t.said_by.as_deref()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("t-sub", "audit the repo", Some("subagent")),
                ("t-top", "ship it", Some(OPERATOR)),
                // A thread Codex's state does not know: no author.
                ("t-unknown", "who am i", None),
            ]
        );
        assert!(turns[0]
            .at
            .as_deref()
            .is_some_and(|a| a.starts_with("2026-")));

        // A thread whose rollout still exists is read from the rollout alone.
        let day = codex.join("sessions/2026/12/20");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("rollout-t-top.jsonl"),
            [
                r#"{"timestamp":"2026-12-20T10:00:00Z","type":"session_meta","payload":{"id":"t-top"}}"#,
                r#"{"timestamp":"2026-12-20T10:00:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"ship it"}]},"provenance":{"type":"user"}}"#,
            ]
            .join("
"),
        )
        .unwrap();
        let (turns, _) = super::kept_turns(super::Harness::Codex, &home);
        assert_eq!(turns.iter().filter(|t| t.session == "t-top").count(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }
}
