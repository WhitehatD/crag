//! What a tool call was about, read the same way from a hook's payload and
//! from an agent's stored history.

use serde_json::Value;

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
        let path = crate::paths::slash(path);
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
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
