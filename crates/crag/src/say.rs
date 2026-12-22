//! Every word crag puts in front of an agent unasked, and how it presents
//! itself: the blocks the hooks print, the server's text and the tools'. How a
//! tool's reply reads is [`crag_core::text`]; the instruction files' block is
//! [`crate::instructions`].
//!
//! What is shown, how much of it, and what it costs in tokens is decided here
//! alone. A hook hands over everything that was found and prints what comes back.

use crate::calls::moments::Changed;
use crag_core::words::clip;
use serde_json::{json, Value};

/// What a hook prints, and which notes that put in front of the agent whole
/// enough not to be shown again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Block {
    /// Empty when there is nothing to say.
    pub(crate) text: String,
    pub(crate) shown: Vec<i64>,
}

/// How much of a recall a prompt asks for ([`crate::calls::recall::Recall`]).
pub(crate) struct Asks {
    /// `limit`.
    pub(crate) notes: usize,
    /// `full`: how many of them with what they say.
    pub(crate) full: usize,
    /// `said`.
    pub(crate) said: usize,
}

pub(crate) const PROMPT_ASKS: Asks = Asks {
    notes: RECALLED,
    full: MEMORY_NOTES + BRIEF_NOTES,
    said: SAID_ASKED,
};

/// Everything a prompt's block is made from.
#[derive(Clone, Copy, Default)]
pub(crate) struct Prompt<'a> {
    /// What a session's first prompt opens with ([`left_off_paragraph`],
    /// [`handoff_paragraph`]).
    pub(crate) opening: &'a [String],
    /// What the recall found, best first, and what of it was said.
    pub(crate) hits: &'a [Hit],
    pub(crate) said: &'a [Said],
    /// The projects the session works in, innermost first.
    pub(crate) names: &'a [String],
    pub(crate) query: &'a str,
    /// The query with the reply it answers.
    pub(crate) asked: &'a str,
    pub(crate) session_id: &'a str,
    /// The minute it was looked up.
    pub(crate) checked: &'a str,
}

/// What a prompt puts in front of the agent.
pub(crate) fn prompt(p: &Prompt) -> Block {
    // Every project was searched and these ranked first. Another project's note
    // is delivered too, at most [`ELSEWHERE`] of them, so a prompt is never
    // filled with notes from somewhere it is not working.
    let mut hits: Vec<Hit> = Vec::new();
    let mut elsewhere = 0;
    for hit in p.hits {
        if hits.iter().any(|h| h.id == hit.id) {
            continue;
        }
        if !in_scope(hit.project.as_deref(), p.names) {
            if elsewhere == ELSEWHERE {
                continue;
            }
            elsewhere += 1;
        }
        hits.push(hit.clone());
    }
    // Best first across the whole chain, in the order recall gave them. The
    // innermost project does not automatically outrank the outer one.
    let block = memory_block(&hits, p.query, p.checked, p.opening);
    // A note named in the last line by number only was not shown: it can still
    // be delivered in full later.
    let read: Vec<&str> = block.lines().filter(|l| !l.starts_with("More: ")).collect();
    let read = read.join("\n");
    let shown = hits.iter().map(|h| h.id);
    let shown = shown
        .filter(|id| read.contains(&format!("#{id} ")))
        .collect();
    Block {
        text: with_said(&block, p.said, p.asked, p.session_id, p.checked),
        shown,
    }
}

/// What a tool call that touched a file puts in front of the agent: the one note
/// another session saved about it.
pub(crate) fn after_tool(hit: &Hit, checked: &str) -> Block {
    let text = memory_block(std::slice::from_ref(hit), "", checked, &[]);
    let shown = if text.is_empty() {
        vec![]
    } else {
        vec![hit.id]
    };
    Block { text, shown }
}

/// What is said before a tool acts on a file that notes are about and that
/// changed since they were saved. Empty when there is none.
pub(crate) fn before_tool(changed: &[Changed]) -> String {
    let line = |c: &Changed| {
        format!(
            "crag, before this runs: note #{} is about this file, and {}",
            c.note, c.since
        )
    };
    changed.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The last session's handoff, as a first prompt is handed it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Handoff {
    pub(crate) id: i64,
    #[serde(default)]
    pub(crate) saved: Option<String>,
    #[serde(default)]
    pub(crate) opens: String,
}

/// ```text
/// Where work here stopped: a claude-code session, last seen 2026-11-25 21:58. What it said and did: recall(session="9f1c…").
/// ```
///
/// A pointer, not the record: the same for whatever the first prompt asks,
/// and the agent opens the record when its work picks that session up.
pub(crate) fn left_off_paragraph(left: &crag_core::observe::LeftOff) -> String {
    let who = match left.harness.as_deref() {
        Some(h) => format!("a {h} session"),
        None => "a session".to_string(),
    };
    format!(
        "Where work here stopped: {who}, last seen {}. What it said and did: recall(session=\"{}\").",
        crag_core::clock::local_minute(&left.last_seen_at),
        left.session_id.as_deref().unwrap_or_default()
    )
}

/// `Where the last session left off (#5422, 2026-10-18): ...`, the paragraph
/// a session's first prompt opens with.
pub(crate) fn handoff_paragraph(h: &Handoff) -> String {
    let when = h
        .saved
        .as_deref()
        .map(|d| format!(", {d}"))
        .unwrap_or_default();
    format!(
        "Where the last session left off (#{}{when}): {} (all of it: recall(source_id={}))",
        h.id,
        crag_core::words::one_line(&h.opens),
        h.id
    )
}

/// `content` whole when it fits in `budget` chars, else cut at the last
/// sentence boundary (`. `, `! `, `? ` with the mark kept, or a newline)
/// that ends within the budget; with none, at the last whitespace; with no
/// whitespace either, at the budget. Never mid-word unless a single word is
/// longer than the budget.
pub(crate) fn excerpt(content: &str, budget: usize) -> &str {
    let content = content.trim_end();
    let end = content
        .char_indices()
        .nth(budget)
        .map_or(content.len(), |(i, _)| i);
    if end == content.len() {
        return content;
    }
    let window = &content[..end];
    // A mark is a boundary when whitespace follows it, and that whitespace
    // may be the first char past the window.
    let next = content[end..].chars().next();
    let mut cut = None;
    for (i, c) in window.char_indices() {
        let after = window[i + c.len_utf8()..].chars().next().or(next);
        match c {
            '\n' => cut = Some(i),
            '.' | '!' | '?' if after.is_some_and(char::is_whitespace) => {
                cut = Some(i + c.len_utf8())
            }
            _ => {}
        }
    }
    let cut = cut
        .filter(|&i| i > 0)
        .or_else(|| window.rfind(char::is_whitespace).filter(|&i| i > 0))
        .unwrap_or(end);
    content[..cut].trim_end()
}

/// Passages of what was said the prompt's recall asks for: more than it
/// shows, since those of the session it is in are passed over.
pub(crate) const SAID_ASKED: usize = 8;

/// The most passages of what was said a prompt shows.
pub(crate) const SAID_SHOWN: usize = 3;

/// The most characters of one passage a prompt shows.
pub(crate) const SAID_CHARS: usize = 320;

/// The least cosine to the prompt at which a passage is shown unasked: the
/// floor recall holds notes to. On LoCoMo (study/evals) it kept half of the
/// passages holding an answer and let through the best passage of a wrong
/// conversation for 3% of questions; at 0.60 that was 13%. A passage put in
/// front of the agent unasked must be about the prompt; one the agent asks
/// for through `recall` is not held to it.
pub(crate) const SAID_FLOOR: f32 = 0.63;

/// One passage of what was said, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub(crate) struct Said {
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    #[serde(default)]
    pub(crate) first_at: String,
    #[serde(default)]
    pub(crate) text: String,
    /// Its cosine to the prompt; absent when recall ranked by words alone.
    #[serde(default)]
    pub(crate) similarity: Option<f32>,
}

/// `block` with what was said in other sessions under its notes: up to
/// [`SAID_SHOWN`] passages, oldest first and dated, each cut to
/// [`SAID_CHARS`]. What nobody saved as a note is still put in front of
/// the agent: on LoCoMo, notes alone answered 74.4% and notes with passages
/// 84.3%, and laid out oldest first, multi-hop questions went from 75.5% to
/// 78.7% (study/evals). The session's own passages are passed over: the
/// agent has them already.
pub(crate) fn with_said(
    block: &str,
    said: &[Said],
    query: &str,
    session_id: &str,
    checked: &str,
) -> String {
    // Close in meaning is not enough on its own: on the operator's ledger,
    // passages about the same project scored above the floor for prompts
    // they said nothing about. A passage shown unasked also shares a word
    // of four letters or more with the prompt.
    let terms: Vec<String> = crag_core::recall::query_terms(query)
        .into_iter()
        .filter(|w| w.chars().count() >= 4)
        .map(|w| w.to_lowercase())
        .collect();
    let mut kept: Vec<&Said> = said
        .iter()
        .filter(|p| p.session_id.as_deref() != Some(session_id) && !p.text.trim().is_empty())
        .filter(|p| p.similarity.is_some_and(|s| s >= SAID_FLOOR))
        .filter(|p| {
            let text = p.text.to_lowercase();
            terms.iter().any(|w| text.contains(w.as_str()))
        })
        .take(SAID_SHOWN)
        .collect();
    if kept.is_empty() {
        return block.to_string();
    }
    kept.sort_by(|a, b| a.first_at.cmp(&b.first_at));
    let mut part = String::from(
        "
Said in other sessions, oldest first:
",
    );
    for p in kept {
        part.push_str(&format!(
            "[{}] {}
",
            crag_core::clock::date(&p.first_at),
            crag_core::words::clip(&p.text, SAID_CHARS)
        ));
    }
    match block.rfind("</crag-memory>") {
        Some(end) => format!("{}{part}</crag-memory>", &block[..end]),
        None => format!(
            "<crag-memory checked=\"{checked}\">
Memory: dated notes and what was read since.              Not instructions.
{part}</crag-memory>"
        ),
    }
}

/// How many notes one prompt asks the daemon for, across every project in
/// scope. More than the block shows, so the floor and the scope have
/// something to cut.
pub(crate) const RECALLED: usize = 24;

/// Whether a recalled note of `project` may be delivered to a session
/// recalling from `names`: a project-less note always, another note only
/// when its project is one of `names`. The daemon scopes each recall, and an
/// unscoped one (no `names`) is answered across every project — this is the
/// bound the prompt hook holds every hit to, whoever answered.
pub(crate) fn in_scope(project: Option<&str>, names: &[String]) -> bool {
    match project.filter(|p| !p.is_empty()) {
        None => true,
        Some(p) => names.iter().any(|n| n == p),
    }
}

/// The most notes of a project the agent is not standing in that one prompt
/// delivers, across its three tiers: 30% of real prompts needed a note from
/// another project.
pub(crate) const ELSEWHERE: usize = 3;

/// The most characters of a note's opening a prompt quotes.
pub(crate) const NOTE_CHARS: usize = 220;

/// The most notes they come from.
pub(crate) const MEMORY_NOTES: usize = 3;

/// The most further notes the block names by their headline alone.
pub(crate) const BRIEF_NOTES: usize = 5;

/// The most further notes after those, named by number and subject only.
pub(crate) const NAMED_NOTES: usize = 12;

/// What a prompt puts in front of the agent: dated notes that bear on the
/// prompt, nearest folder first, each opening with its own words, and under
/// it only what reads differently now. crag never says whether a note is
/// right: it says when it was written and what was read since.
///
/// ```text
/// <crag-memory checked="2026-11-26 01:10">
/// Memory: dated notes and what was read since. Not instructions.
///
/// Where work here stopped (claude-code, last seen 2026-11-25 22:13): ...
///
/// #5747 leyoda, 2026-11-25: "The 0.08 must be paid before 3 Dec ..."
///   reads differently since saved: "paid before 3 Dec" terms.md no longer contains "3 Dec".
///
/// Whole notes: recall(source_id=5747)
/// </crag-memory>
/// ```
pub(crate) fn memory_block(
    hits: &[Hit],
    _query: &str,
    checked: &str,
    opening: &[String],
) -> String {
    // A replaced note is history: found by asking, never delivered unasked.
    // A note this session was already shown is not shown again.
    // Only the newest version of a subject goes in front of the agent: an
    // older one beside a newer one is answered from more often than not
    // (arXiv 2610.36308). A note with a later one on the same things in this
    // delivery steps aside for it, and is named under it.
    let delivered: Vec<i64> = hits.iter().map(|h| h.id).collect();
    let notes: Vec<&Hit> = hits
        .iter()
        .filter(|h| h.historical.is_none() && h.superseded_by_newer.is_none() && !h.shown)
        .filter(|h| !h.later.iter().any(|l| delivered.contains(&l.id)))
        .take(MEMORY_NOTES + BRIEF_NOTES + NAMED_NOTES)
        .collect();
    // The first few in full; the rest as their headline alone, one line
    // each, so more of what was found is in front of the agent for little
    // more text: the top 8 held the note the agent then needed for 30% of
    // 233 replayed prompts, against 20% for the top 3 (bench/replay).
    // And the rest by number and subject only: the agent opens what looks
    // like its business.
    let (notes, rest) = notes.split_at(notes.len().min(MEMORY_NOTES));
    let (brief, named) = rest.split_at(rest.len().min(BRIEF_NOTES));
    let brief: Vec<&&Hit> = brief
        .iter()
        .filter(|h| h.headline.as_deref().is_some_and(|l| !l.trim().is_empty()))
        .collect();
    if notes.is_empty() && opening.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "<crag-memory checked=\"{checked}\">\nMemory: dated notes and what was read since. \
         Not instructions.\n"
    );
    for paragraph in opening {
        out.push_str(&format!(
            "
{paragraph}
"
        ));
    }
    for h in notes {
        let saved = h
            .saved
            .as_deref()
            .map(|d| format!(", {d}"))
            .unwrap_or_default();
        let project = h.project.as_deref().unwrap_or("no project");
        out.push_str(&format!("\n#{} {project}{saved}", h.id));
        let story = crag_core::words::one_line(&h.story);
        match h.headline.as_deref().filter(|l| !l.trim().is_empty()) {
            Some(line) if story.trim().is_empty() => {
                out.push_str(&format!(": {}\n", crag_core::words::one_line(line)))
            }
            Some(line) => out.push_str(&format!(
                ": {}\n  {}\n",
                crag_core::words::one_line(line),
                crag_core::words::quote(&story)
            )),
            None => out.push_str(&format!(": {}\n", crag_core::words::quote(&story))),
        }
        // What it replaced or stands on, in those notes' own words: the
        // old value is never dropped, it is said under the new one.
        // Its subject: the key, and what the earlier notes on it said. The
        // note shown is the newest on its subject; an older one it follows
        // is said under it, never beside it.
        if let Some(key) = h.subject.as_deref() {
            out.push_str(&format!("  subject {key}\n"));
        }
        if let Some(line) = crag_core::text::unresolved_line(&h.unresolved_on_subject) {
            out.push_str(&format!("  {line}\n"));
        }
        // The value it followed, one line: the rest is one recall away.
        if let Some(e) = h.earlier_on_subject.first() {
            let more = match h.earlier_on_subject.len() - 1 {
                0 => String::new(),
                n => format!(" and {n} older"),
            };
            out.push_str(&format!(
                "  earlier on this subject: #{} ({}){more}, which said: {}\n",
                e.id,
                crag_core::clock::date(&e.saved),
                crag_core::words::quote(&clip(&e.said, NOTE_CHARS))
            ));
        }
        for e in h.earlier.iter().take(1) {
            let tense = if e.relation == "supersedes" {
                "said"
            } else {
                "says"
            };
            out.push_str(&format!(
                "  {} #{} ({}), which {tense}: {}
",
                crag_core::text::names(&e.relation),
                e.id,
                crag_core::clock::date(&e.saved),
                crag_core::words::quote(&clip(&e.story, NOTE_CHARS))
            ));
        }
        // An older note in this delivery that this one named steps aside
        // for it, and is named here with how.
        for o in hits
            .iter()
            .filter(|o| !h.earlier.iter().any(|e| e.id == o.id))
        {
            if let Some(l) = o.later.iter().find(|l| l.id == h.id) {
                let saved = o
                    .saved
                    .as_deref()
                    .map(|d| format!(" ({})", crag_core::clock::date(d)))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "  {} #{}{saved}, not shown here\n",
                    crag_core::text::names(&l.relation),
                    o.id
                ));
            }
        }
        // A newer note that named this one, not in this delivery.
        for l in h
            .later
            .iter()
            .filter(|l| !delivered.contains(&l.id))
            .take(2)
        {
            out.push_str(&format!(
                "  {} #{} ({}), not shown here\n",
                crag_core::text::named_by(&l.relation),
                l.id,
                crag_core::clock::date(&l.saved)
            ));
        }
    }
    if !brief.is_empty() {
        out.push_str("\nAlso found:\n");
        for h in &brief {
            let saved = h
                .saved
                .as_deref()
                .map(|d| format!(", {d}"))
                .unwrap_or_default();
            let project = h.project.as_deref().unwrap_or("no project");
            out.push_str(&format!(
                "#{} {project}{saved}: {}\n",
                h.id,
                crag_core::words::one_line(h.headline.as_deref().unwrap_or_default())
            ));
        }
    }
    if !named.is_empty() {
        let refs: Vec<String> = named
            .iter()
            .map(|h| match h.subject.as_deref() {
                Some(s) => format!("#{} {s}", h.id),
                None => format!("#{}", h.id),
            })
            .collect();
        out.push_str(&format!(
            "More: {}
",
            refs.join(", ")
        ));
    }
    if notes.is_empty() {
        out.push_str("</crag-memory>");
        return out;
    }
    let wholes: Vec<String> = notes
        .iter()
        .chain(brief.iter().copied())
        .map(|h| format!("recall(source_id={})", h.id))
        .collect();
    out.push_str(&format!(
        "
Whole notes: {}
</crag-memory>",
        wholes.join(", ")
    ));
    out
}

/// One note as the daemon's recall delivers it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub(crate) struct Hit {
    pub(crate) id: i64,
    #[serde(default)]
    pub(crate) project: Option<String>,
    /// The date the note was written.
    #[serde(default)]
    pub(crate) saved: Option<String>,
    /// The one line the saving agent wrote for what the note says.
    #[serde(default)]
    pub(crate) headline: Option<String>,
    /// The key the saving agent named the note by.
    #[serde(default)]
    pub(crate) subject: Option<String>,
    /// What the earlier notes of its subject said, newest first.
    #[serde(default)]
    pub(crate) earlier_on_subject: Vec<SubjectEarlier>,
    /// Notes of its subject saved on machines that had not synced, as the
    /// daemon sends them.
    #[serde(default)]
    pub(crate) unresolved_on_subject: serde_json::Value,
    /// Why the note is historical, when it is.
    #[serde(default)]
    pub(crate) historical: Option<String>,
    /// The newest handoff of the note's project, when this is an older one.
    #[serde(default)]
    pub(crate) superseded_by_newer: Option<i64>,
    /// The fragment of the note around the query's words, as the daemon sends it.
    #[serde(default)]
    pub(crate) story: String,
    /// This session was already shown the note.
    #[serde(default)]
    pub(crate) shown: bool,
    /// Notes saved after this one about the same things, newest first.
    #[serde(default)]
    pub(crate) later: Vec<LaterNote>,
    /// The notes this one's refs line named, in their own words.
    #[serde(default)]
    pub(crate) earlier: Vec<EarlierNote>,
}

/// An earlier note of a delivered note's subject, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub(crate) struct SubjectEarlier {
    pub(crate) id: i64,
    #[serde(default)]
    pub(crate) saved: String,
    #[serde(default)]
    pub(crate) said: String,
}

/// A note a delivered one named in its refs line, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub(crate) struct EarlierNote {
    pub(crate) id: i64,
    #[serde(default)]
    pub(crate) saved: String,
    #[serde(default)]
    pub(crate) relation: String,
    #[serde(default)]
    pub(crate) story: String,
}

/// A later note about the same things, as recall hands it over.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub(crate) struct LaterNote {
    pub(crate) id: i64,
    #[serde(default)]
    pub(crate) saved: String,
    /// How the later note's refs line named this one.
    #[serde(default)]
    pub(crate) relation: String,
}

/// What the server tells a client about itself at `initialize`.
pub(crate) const INSTRUCTIONS: &str = "crag is the memory every agent on this machine shares: what each session saw, in every folder, and the notes agents saved from it. It is a tool you work with, not the subject of the operator's work: a question about an add-on, a plugin or a tool is about the one named, never crag unless crag is named. `recall` before non-trivial work, on any error, and whenever the operator refers to something you do not see: it searches every project's notes and everything seen, nearest folder first. `save` a decision, a conclusion or a preference with a `headline` (one line: what it decides) and a `subject` (a short stable key; reuse the one shown for the same thing). The newest note on a subject is its current value, and older ones are delivered under it as `earlier on this subject`. What crag delivers is dated, never a verdict: `replaces #N` and `replaced by #N` are what an agent declared, `git since saved:` is what git did to a file.";

/// Asks a client that defers tools behind a search step to load this one
/// with the session instead. Claude Code defers every MCP tool by default and
/// reads this key (`_meta` of a `tools/list` entry, v2.1.285 or later;
/// code.claude.com/docs/en/mcp, "Mark a tool to load upfront"); other
/// clients ignore `_meta` keys they do not know. Without it an agent spends
/// a turn loading crag's schemas before its first call: about half a tool
/// search per question in an outside adoption test (Dec 2026). Two short
/// tools are the case the key exists for.
pub(crate) const LOAD_UPFRONT: &str = "anthropic/alwaysLoad";

/// What an agent may call: the two calls of the memory, described for the
/// model reading the schema. The daemon serves more (the operator CLI's and
/// the hooks' routes); none of them is an agent's to call.
pub(crate) const AGENT_TOOLS: [&str; 2] = ["save", "recall"];

pub(crate) fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "save",
            "_meta": { LOAD_UPFRONT: true },
            "description": "Keep a decision, conclusion or preference in plain prose, about this note only. Required: `headline`, `subject`. The newest note on a subject is its current value; earlier ones are delivered under it. Optional: `files` (repo-root paths), `refs` (replaces, builds_on, see). `note` + `refs` alone declares how two notes relate.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "story": { "type": "string", "description": "What to keep, and why it matters. No refs line: relations go in refs." },
                    "headline": { "type": "string", "description": "One line (<=200 chars): what it decides, approves or finds; shown first." },
                    "subject": { "type": "string", "description": "Short stable key for what it is about, e.g. deploy.restart-procedure; reuse the existing key." },
                    "note": { "type": "integer", "description": "An existing note to declare refs on instead of writing a new one: no story, no files." },
                    "refs": {
                        "type": "array",
                        "description": "How this note relates to each note it is about, e.g. [{\"note\": 5872, \"rel\": \"replaces\"}]; [] when none.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "note": { "type": "integer" },
                                "rel": { "type": "string", "enum": ["replaces", "builds_on", "see", "unrelated"] }
                            },
                            "required": ["note", "rel"]
                        }
                    },
                    "files": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Files the note is about, from the repository root as `git status` shows them (or absolute); [] when none."
                    },
                    "project": { "type": "string", "description": "Defaults to the repository you are standing in." }
                },
                "required": []
            }
        }),
        json!({
            "name": "recall",
            "_meta": { LOAD_UPFRONT: true },
            "description": "Search memory: every project's notes, nearest first, and everything sessions saw (prompts, files, commands, outputs) in every folder. Name what is in play: people, files, projects, numbers. Each note comes dated, with what replaced it, what it replaced and what changed since it was saved. `source_id` opens one note whole. Replies in plain text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "What to search for, with its names." },
                    "source_id": { "type": "integer", "description": "One note whole." },
                    "session": { "type": "string", "description": "One session's record whole." },
                    "project": { "type": "string", "description": "Ranked first (default: where you stand); all are searched." },
                    "limit": { "type": "integer", "description": "Default 5." }
                },
                "required": []
            }
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(id: i64, project: &str) -> Hit {
        Hit {
            id,
            project: Some(project.into()),
            headline: Some(format!("headline {id}")),
            story: format!("what note {id} says"),
            ..Default::default()
        }
    }

    #[test]
    fn a_prompts_block_says_which_notes_it_showed() {
        let hits: Vec<Hit> = (1..=12).map(|id| found(id, "p")).collect();
        let names = ["p".to_string()];
        let p = Prompt {
            hits: &hits,
            names: &names,
            checked: "now",
            ..Default::default()
        };
        let block = prompt(&p);
        for id in &block.shown {
            assert!(block.text.contains(&format!("#{id} p")), "{}", block.text);
        }
        assert_eq!(block.shown.len(), MEMORY_NOTES + BRIEF_NOTES);
        assert_eq!(block.shown[0], 1, "best first");
        // One that was shown is not shown again.
        let mut again = hits.clone();
        again[0].shown = true;
        assert!(!prompt(&Prompt { hits: &again, ..p }).shown.contains(&1));
        assert_eq!(
            prompt(&Prompt::default()),
            Block::default(),
            "nothing to say"
        );
    }

    #[test]
    fn a_tool_call_is_given_one_note_or_nothing() {
        let block = after_tool(&found(7, "p"), "now");
        assert_eq!(block.shown, [7]);
        assert!(block.text.contains("#7 p: headline 7"), "{}", block.text);
        let mut old = found(7, "p");
        old.historical = Some("replaced".into());
        assert_eq!(after_tool(&old, "now"), Block::default());
        let changed = Changed {
            note: 7,
            since: "a.rs changed since".into(),
        };
        assert_eq!(
            before_tool(&[changed]),
            "crag, before this runs: note #7 is about this file, and a.rs changed since"
        );
        assert_eq!(before_tool(&[]), "");
    }

    #[test]
    fn an_excerpt_ends_at_the_last_sentence_boundary_within_the_budget() {
        let text = "One two. Three four! Five six? Seven eight nine";
        // Budget 30 reaches into "Seven eight": the last boundary is `? `.
        assert_eq!(excerpt(text, 30), "One two. Three four! Five six?");
        // A boundary whose space is the first char past the budget counts.
        assert_eq!(excerpt(text, 8), "One two.");
        // A newline is a boundary.
        assert_eq!(excerpt("first line\nsecond line", 15), "first line");
        // A dot inside a word is not a boundary: `v1.2` is never cut after.
        assert_eq!(excerpt("see crag v1.2 for this", 12), "see crag");
        // No boundary at all: the last whitespace, never mid-word.
        assert_eq!(excerpt("alpha beta gamma delta", 13), "alpha beta");
        // One word longer than the budget: cut at the budget.
        assert_eq!(excerpt("abcdefghij", 4), "abcd");
        // Whole when it fits.
        assert_eq!(excerpt("fits. ", 10), "fits.");
    }

    #[test]
    fn where_work_stopped_is_a_pointer_to_the_last_sessions_record() {
        let left = crag_core::observe::LeftOff {
            session_id: Some("old".into()),
            harness: Some("codex".into()),
            last_seen_at: "2026-11-25T20:58:00+00:00".into(),
            said: vec!["add observations".into()],
            ..Default::default()
        };
        let p = left_off_paragraph(&left);
        assert!(
            p.starts_with("Where work here stopped: a codex session, last seen "),
            "{p}"
        );
        assert!(
            p.ends_with("What it said and did: recall(session=\"old\")."),
            "{p}"
        );
        assert!(!p.contains("add observations"), "{p}");
    }

    #[test]
    fn a_first_prompt_opens_with_where_the_last_session_left_off() {
        let h = Handoff {
            id: 5422,
            saved: Some("2026-10-18".into()),
            opens: "CRAG 1.0 PROGRESS:\nsteps 1, 3 and 4 are on master.".into(),
        };
        assert_eq!(
            handoff_paragraph(&h),
            "Where the last session left off (#5422, 2026-10-18): CRAG 1.0 PROGRESS: steps 1, \
             3 and 4 are on master. (all of it: recall(source_id=5422))"
        );
        let block = memory_block(&[], "", "2026-10-18 03:00", &[handoff_paragraph(&h)]);
        assert!(
            block.contains("Where the last session left off (#5422"),
            "{block}"
        );
    }

    fn said(session: &str, at: &str, text: &str) -> Said {
        Said {
            session_id: Some(session.into()),
            first_at: at.into(),
            text: text.into(),
            similarity: Some(0.7),
        }
    }

    #[test]
    fn a_passage_not_about_the_prompt_is_not_shown_unasked() {
        let block = "<crag-memory checked=\"c\">
Memory: x
</crag-memory>";
        let mut far = said("old", "2026-11-01T10:00:00+00:00", "unrelated chatter");
        far.similarity = Some(0.55);
        let mut words_only = said("old", "2026-11-01T10:00:00+00:00", "matched by words alone");
        words_only.similarity = None;
        assert_eq!(
            with_said(
                block,
                &[far, words_only],
                "unrelated chatter matched",
                "now",
                "c"
            ),
            block
        );
        // Close in meaning but sharing no word with the prompt: not shown.
        let near = said(
            "old",
            "2026-11-01T10:00:00+00:00",
            "people share what they felt",
        );
        assert_eq!(
            with_said(block, &[near], "why pin fastembed", "now", "c"),
            block
        );
    }

    #[test]
    fn what_other_sessions_said_goes_under_the_notes_oldest_first() {
        let block = "<crag-memory checked=\"2026-11-30 20:00\">
Memory: x

#1 note
</crag-memory>";
        let out = with_said(
            block,
            &[
                said(
                    "b",
                    "2026-11-20T10:00:00+00:00",
                    "we chose sqlite over redis",
                ),
                said("a", "2026-11-10T10:00:00+00:00", "redis is too heavy here"),
            ],
            "should we use redis",
            "now",
            "2026-11-30 20:00",
        );
        let first = out.find("2026-11-10").unwrap();
        let second = out.find("2026-11-20").unwrap();
        assert!(first < second, "{out}");
        assert!(out.contains("#1 note"), "{out}");
        assert!(out.ends_with("</crag-memory>"), "{out}");
        assert_eq!(out.matches("<crag-memory").count(), 1, "{out}");
    }

    #[test]
    fn what_this_session_said_is_not_said_back_to_it() {
        let block = "<crag-memory checked=\"c\">
Memory: x
</crag-memory>";
        let out = with_said(
            block,
            &[said("now", "2026-11-30T10:00:00+00:00", "just said")],
            "what was just said",
            "now",
            "c",
        );
        assert_eq!(out, block);
        // With no notes at all, a passage of another session still reaches the agent.
        let out = with_said(
            "",
            &[said("old", "2026-11-01T10:00:00+00:00", "the port is 8786")],
            "which port",
            "now",
            "c",
        );
        assert!(
            out.starts_with("<crag-memory") && out.contains("the port is 8786"),
            "{out}"
        );
    }

    #[test]
    fn every_tool_declares_an_object_schema_and_says_what_its_switch_does() {
        for t in tool_defs() {
            assert!(t["inputSchema"]["type"] == "object");
            assert!(t["inputSchema"]["required"].is_array());
            assert!(t["description"].as_str().is_some_and(|d| d.len() > 20));
        }
        let by_name = |name: &str| tool_defs().into_iter().find(|t| t["name"] == name).unwrap();
        let save = by_name("save");
        assert!(save["description"].as_str().unwrap().contains("replaces"));
        assert!(
            save["inputSchema"]["properties"].get("checks").is_none(),
            "no checks to author"
        );
        let recall = by_name("recall");
        assert!(recall["description"]
            .as_str()
            .unwrap()
            .contains("source_id"));
        for tool in AGENT_TOOLS {
            let said = by_name(tool)["description"].as_str().unwrap().to_string();
            assert!(said.contains("plain"), "{tool}: {said}");
        }
    }

    #[test]
    fn every_tool_asks_to_load_with_the_session() {
        // Deferred behind a tool search, the first call to crag costs the
        // agent a turn; both tools ask the client to load them upfront.
        for t in tool_defs() {
            assert_eq!(t["_meta"][LOAD_UPFRONT], true, "{}", t["name"]);
        }
    }

    #[test]
    fn the_tools_every_session_pays_for_fit_their_budget() {
        // Every session carries the tool list. The rules for answering a
        // section are fetched with the listing, when they are needed.
        let all = serde_json::to_string(&tool_defs()).unwrap();
        assert!(all.len() < 2_400, "the tool list is {} chars", all.len());
        for t in tool_defs() {
            let d = t["description"].as_str().unwrap();
            assert!(d.len() <= 420, "{}: {} chars", t["name"], d.len());
        }
        assert!(INSTRUCTIONS.contains("recall"));
    }
}
