//! What an agent reads back from a tool call: plain text.
//!
//! The daemon answers its two calls in JSON, for whatever speaks HTTP to it.
//! An agent is not that reader. A JSON reply puts field names, nesting and
//! every value crag has in front of it, and leaves it to work out which of
//! them changes its next action. These renderings say it in sentences, from
//! the same JSON the daemon returns, so nothing an agent reads can disagree
//! with what the daemon decided.
//!
//! They say what was recorded and what git saw since, as dated facts, never
//! a verdict on a note.

use serde_json::Value;

/// `field` of `v` as a string, empty when absent.
fn s<'a>(v: &'a Value, field: &str) -> &'a str {
    v[field].as_str().unwrap_or_default()
}

/// `field` of `v` as a number, when it is one.
fn n(v: &Value, field: &str) -> Option<i64> {
    v[field].as_i64()
}

/// `"text"` on one line, a quote inside it escaped.
fn quote(text: &str) -> String {
    crate::words::quote(text)
}

/// `1 note matches` / `3 notes match`.
fn matching(count: usize) -> String {
    if count == 1 {
        "1 note matches".into()
    } else {
        format!("{count} notes match")
    }
}

/// `recall(query)`: the notes that match, what each stands as, its
/// statements, and how the note opens.
///
/// ```text
/// 1 note matches "where is the entry point" (checked 2026-10-02 14:03)
///
/// #48 crag, 2026-06-02. OUT OF DATE
///   "The entry point is src/index.ts." src/index.ts does not exist. (check 812: retire(812) if the note is simply old)
///   The note opens: "Entry points and config ..." (2410 chars; all of it: recall(source_id=48))
/// ```
pub fn recall_hits(v: &Value) -> String {
    let notes = recall_notes(v);
    let no_notes = v["hits"].as_array().is_none_or(|h| h.is_empty());
    match seen_block(v) {
        // No note, but something seen: the seen lines are the answer.
        Some(seen) if no_notes => seen,
        Some(seen) => format!(
            "{notes}

{seen}"
        ),
        None => notes,
    }
}

/// What was seen that matches, from any folder, as dated lines:
///
/// ```text
/// Seen, matching (any folder, nearest first):
///   2026-11-25 21:58 D:/w/leyoda, tool Bash cat terms.txt: "pay [before] 7 Dec"
///   2026-11-20 10:02 D:/w/leyoda, tool Read D:/w/leyoda/terms.md: "pay [before] 3 Dec"
///     since seen: terms.md changed after this was seen, in 1 commit, the latest ...
/// ```
fn seen_block(v: &Value) -> Option<String> {
    let seen = v["seen"].as_array().filter(|a| !a.is_empty())?;
    let mut out = String::from("Seen, matching (any folder, nearest first):");
    for o in seen {
        let what = match (o["tool"].as_str(), o["subject"].as_str()) {
            (Some(t), Some(sub)) => format!("tool {t} {}", crate::words::clip(sub, 80)),
            (Some(t), None) => format!("tool {t}"),
            _ => "the operator said".to_string(),
        };
        out.push_str(&format!(
            "
  {} {}, {what}: {}",
            crate::clock::local_minute(s(o, "seen_at")),
            s(o, "folder"),
            quote(s(o, "snippet"))
        ));
        if let Some(since) = o["since"].as_str() {
            out.push_str(&format!(
                "
    since seen: {since}"
            ));
        }
    }
    Some(out)
}

fn recall_notes(v: &Value) -> String {
    let query = s(v, "query");
    let hits = v["hits"].as_array().cloned().unwrap_or_default();
    if hits.is_empty() {
        return match v["project"].as_str().filter(|p| !p.is_empty()) {
            Some(project) => format!("Nothing matches {} in {project}.", quote(query)),
            None => format!("Nothing matches {}.", quote(query)),
        };
    }
    let ordered: Vec<&Value> = hits.iter().collect();
    let mut out = format!(
        "{} {} (checked {})\n",
        matching(hits.len()),
        quote(query),
        s(v, "checked")
    );
    for hit in ordered {
        out.push('\n');
        out.push_str(&hit_block(hit));
    }
    out.trim_end().to_string()
}

/// One recall hit: where and when it was written, how it opens, and only
/// what reads differently now. crag says what it saw, never whether the
/// note is right:
///
/// ```text
/// #5747 leyoda, 2026-11-25
///   "The 0.08 must be paid before 3 Dec ..." (612 chars: recall(source_id=5747))
///   reads differently since saved: "pay before 3 Dec" terms.md no longer contains "3 Dec".
/// ```
fn hit_block(hit: &Value) -> String {
    let id = n(hit, "id").unwrap_or_default();
    let project = hit["project"].as_str().unwrap_or("no project");
    let saved = hit["saved"]
        .as_str()
        .map(|d| format!(", {d}"))
        .unwrap_or_default();
    let replaced = n(hit, "superseded_by_newer")
        .map(|c| format!(" (replaced by #{c})"))
        .unwrap_or_default();
    let mut out = format!(
        "#{id} {project}{saved}{replaced}
"
    );
    if let Some(h) = hit["headline"].as_str().filter(|h| !h.trim().is_empty()) {
        out.push_str(&format!("  headline: {}\n", crate::words::one_line(h)));
    }
    let story = s(hit, "story");
    if !story.trim().is_empty() {
        let chars = n(hit, "chars").unwrap_or(story.chars().count() as i64);
        out.push_str(&format!(
            "  {} ({chars} chars: recall(source_id={id}))
",
            quote(&crate::words::one_line(story))
        ));
    }
    for line in later_lines(hit) {
        out.push_str(&format!("  {line}\n"));
    }
    for line in subject_lines(hit) {
        out.push_str(&format!("  {line}\n"));
    }
    for line in files_lines(hit) {
        out.push_str(&format!("  {line}\n"));
    }
    for line in earlier_lines(hit) {
        out.push_str(&format!("  {line}\n"));
    }
    out
}

/// What a note's refs line says of a note it names, from its own side:
/// `replaces`, `builds on` or `points to`.
pub fn names(relation: &str) -> &'static str {
    match relation {
        "supersedes" => "replaces",
        "builds on" => "builds on",
        _ => "points to",
    }
}

/// The same relation from the named note's side: `replaced by`,
/// `built on by` or `pointed to by`.
pub fn named_by(relation: &str) -> &'static str {
    match relation {
        "supersedes" => "replaced by",
        "builds on" => "built on by",
        _ => "pointed to by",
    }
}

/// `replaces #5801 (2026-11-25), which said: "..."` for each note the
/// note's refs line named, in that note's own words. A replaced note is
/// never delivered alone; this is where what it said still is.
pub fn earlier_lines(hit: &Value) -> Vec<String> {
    hit["earlier"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(hit["close"].as_array().into_iter().flatten())
        .map(|e| {
            let id = n(e, "id").unwrap_or_default();
            let date = crate::clock::date(s(e, "saved")).to_string();
            let relation = s(e, "relation");
            let tense = if relation == "supersedes" {
                "said"
            } else {
                "says"
            };
            format!(
                "{} #{id} ({date}), which {tense}: {}",
                names(relation),
                quote(s(e, "story"))
            )
        })
        .collect()
}

/// `replaced by #5801 (2026-11-25)` for each note saved after this one
/// whose refs line named it. Said as a dated fact, never as a verdict on
/// the note: the note stays true as of its date.
pub fn later_lines(hit: &Value) -> Vec<String> {
    hit["later"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|l| {
            let id = n(l, "id").unwrap_or_default();
            let date = crate::clock::date(s(l, "saved")).to_string();
            format!("{} #{id} ({date})", named_by(s(l, "relation")))
        })
        .collect()
}

/// What a hit's subject says around it: the key, the note that is current
/// on it when the hit is not, and what the earlier notes said.
pub fn subject_lines(hit: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(key) = hit["subject"].as_str() else {
        return out;
    };
    if let Some(stood) = hit["stood_in_for"].as_i64() {
        out.push(format!(
            "subject {key}: current, shown for #{stood}, which it follows"
        ));
    } else {
        out.push(format!("subject {key}"));
    }
    if let Some(c) = hit.get("current_on_subject").filter(|v| v.is_object()) {
        out.push(format!(
            "current on this subject: #{} ({}){}",
            c["id"].as_i64().unwrap_or_default(),
            crate::clock::date(c["saved"].as_str().unwrap_or_default()),
            c["headline"]
                .as_str()
                .map(|h| format!(" {}", quote(h)))
                .unwrap_or_default()
        ));
    }
    if let Some(line) = unresolved_line(&hit["unresolved_on_subject"]) {
        out.push(line);
    }
    for e in hit["earlier_on_subject"].as_array().into_iter().flatten() {
        out.push(format!(
            "earlier on this subject: #{} ({}), which said: {}",
            e["id"].as_i64().unwrap_or_default(),
            crate::clock::date(e["saved"].as_str().unwrap_or_default()),
            quote(e["said"].as_str().unwrap_or_default())
        ));
    }
    out
}

/// `unresolved on this subject: #12 (laptop, claude-code, 2026-12-21) and
/// #15 (desktop, codex, 2026-12-21) were saved without seeing each other;
/// neither replaces the other`: when two machines each saved a value before
/// they synced. Nothing when there is no such pair.
pub fn unresolved_line(v: &Value) -> Option<String> {
    let notes = v.as_array().filter(|a| a.len() > 1)?;
    let named: Vec<String> = notes
        .iter()
        .map(|n| {
            let mut from: Vec<String> = Vec::new();
            for k in ["machine", "harness"] {
                if let Some(x) = n[k].as_str() {
                    from.push(x.to_string());
                }
            }
            from.push(crate::clock::date(n["saved"].as_str().unwrap_or_default()).to_string());
            format!(
                "#{} ({})",
                n["id"].as_i64().unwrap_or_default(),
                from.join(", ")
            )
        })
        .collect();
    let (last, rest) = named.split_last()?;
    Some(format!(
        "unresolved on this subject: {} and {last} were saved without seeing each other; neither replaces the other, so a note saved over them says which stands",
        rest.join(", ")
    ))
}

/// `git since saved: crates/a.rs changed in 3 commits, the latest ...` for
/// each file a note declared that git says changed since it was saved.
pub fn files_lines(hit: &Value) -> Vec<String> {
    hit["files_since"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|l| format!("git since saved: {l}"))
        .collect()
}

/// The fence a story is shown in: three backticks, or more than the
/// longest run of backticks inside it.
fn fence(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat((longest + 1).max(3))
}

/// One session's record as an agent reads it: who worked, when, the
/// operator's own words, messages whose harness recorded no author, and the
/// last actions, each list oldest first. A turn the harness wrote itself is
/// not in it.
pub fn session(v: &Value) -> String {
    let harness = s(v, "harness");
    let mut out = format!(
        "Session {} ({}), last seen {}.",
        s(v, "session"),
        if harness.is_empty() {
            "harness not recorded"
        } else {
            harness
        },
        crate::clock::local_minute(s(v, "last_seen_at"))
    );
    let list = |field: &str| -> Vec<String> {
        v[field]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    for (field, title) in [
        ("said", "The operator said"),
        ("unattributed", "Messages of no recorded author"),
        ("did", "Last done"),
    ] {
        let items = list(field);
        if !items.is_empty() {
            out.push_str(&format!(
                "
{title}:"
            ));
            for item in items {
                out.push_str(&format!(
                    "
  - {item}"
                ));
            }
        }
    }
    out
}

/// `recall(source_id)`: one note whole (its header, its story verbatim, and
/// every statement with what was seen), or an instruction file's statements
/// with their verdicts, never the file.
pub fn whole_note(v: &Value) -> String {
    let id = n(v, "id").unwrap_or_default();
    let project = v["project"].as_str().unwrap_or("no project");
    let mut header = format!("#{id} {project}");
    if let Some(t) = v["type"].as_str() {
        header.push_str(&format!(", {t}"));
    }
    if let Some(d) = v["saved"].as_str() {
        header.push_str(&format!(", saved {d}"));
    }
    if let Some(d) = v["updated"]
        .as_str()
        .filter(|u| Some(*u) != v["saved"].as_str())
    {
        header.push_str(&format!(", updated {d}"));
    }
    if let Some(c) = n(v, "superseded_by") {
        header.push_str(&format!(", replaced by #{c}"));
    }
    let story = s(v, "story");
    let fence = fence(story);
    let headline = v["headline"]
        .as_str()
        .filter(|h| !h.trim().is_empty())
        .map(|h| format!("headline: {}\n\n", crate::words::one_line(h)))
        .unwrap_or_default();
    let mut out = format!(
        "{header}\n\n{headline}{fence}\n{}\n{fence}\n",
        story.trim_end()
    );
    // Only what reads differently now: crag never says whether a note is
    // right, and a source that reads the same needs no line.
    let mut now: Vec<String> = later_lines(v);
    now.extend(files_lines(v));
    if !now.is_empty() {
        out.push_str(&format!("\nSince it was saved:\n  {}\n", now.join("\n  ")));
    }
    let earlier = earlier_lines(v);
    if !earlier.is_empty() {
        out.push_str(&format!(
            "\nWhat its refs line names:\n  {}\n",
            earlier.join("\n  ")
        ));
    }
    out.trim_end().to_string()
}

/// `save`: what was saved, what its checks found, and what is owed.
///
/// `Saved #5310 in crag. 3 checks admitted, 2 hold now. 1 born failing: "the
/// hook has a 3 s timeout": crates/crag/src/hook.rs does not contain "3_000".
/// Fix it: save(source_id=5310, checks=[{..., "replaces": 9931}]) or
/// retire(9931). 6 statements of the story owed a verdict:
/// propose(source_id=5310).`
pub fn saved(v: &Value) -> String {
    let id = n(v, "source_id").unwrap_or_default();
    let project = v["project"].as_str().unwrap_or("no project");
    // A note in a shared core says so: it reaches every copy of that core.
    let core = v["core"]
        .as_str()
        .filter(|c| *c != crate::cores::PERSONAL)
        .map(|c| format!(", core {c}"))
        .unwrap_or_default();
    let mut parts = vec![if v["created"].as_bool().unwrap_or(true) {
        format!("Saved #{id} in {project}{core}.")
    } else {
        format!("Added to #{id} in {project}{core}.")
    }];
    let refs: Vec<String> = v["refs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            format!(
                "{} #{}",
                s(r, "relation").replace('_', " "),
                n(r, "id").unwrap_or_default()
            )
        })
        .collect();
    if !refs.is_empty() {
        parts.push(format!("Recorded: {}.", refs.join(", ")));
    }
    let unshown: Vec<String> = v["unshown"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .map(|i| format!("#{i}"))
        .collect();
    if !unshown.is_empty() {
        parts.push(format!(
            "{} not shown to you here in the last {} days: check the number before relying on it.",
            unshown.join(", "),
            crate::refs::SHOWN_DAYS
        ));
    }
    let subjects: Vec<&str> = v["subjects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let files: Vec<String> = v["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| match f["missing"].as_bool() {
            Some(true) => format!("{} (not there now)", s(f, "path")),
            _ => s(f, "path").to_string(),
        })
        .collect();
    if !files.is_empty() {
        parts.push(format!(
            "Files recorded as they are now: {}.",
            files.join(", ")
        ));
    }
    if !subjects.is_empty() {
        parts.push(format!(
            "Subjects in this project: {}.",
            subjects.join(", ")
        ));
    }
    parts.join(" ")
}

/// `text` as a sentence: trimmed, with a full stop when it has none.
fn sentence(text: &str) -> String {
    let t = text.trim();
    if t.is_empty() || t.ends_with(['.', '!', '?']) {
        t.to_string()
    } else {
        format!("{t}.")
    }
}

/// A refused call, in words: `propose`'s refusals name the statements and
/// reasons they are about, word for word; any other refusal is its error.
///
/// `Refused: 3 statements of ## Build and test have no verdict: 4 "cargo
/// test runs before every commit", 7 "...", 9 "...".`
pub fn refused(v: &Value) -> String {
    let error = s(v, "error");
    if error.is_empty() {
        "Refused.".to_string()
    } else {
        sentence(error)
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn two_values_saved_apart_are_named_with_where_each_came_from() {
        let v = serde_json::json!([
            {"id": 15, "saved": "2026-12-21T14:02:00Z", "machine": "desktop", "harness": "codex"},
            {"id": 12, "saved": "2026-12-21T14:01:00Z", "machine": "laptop"},
        ]);
        assert_eq!(
            unresolved_line(&v).unwrap(),
            "unresolved on this subject: #15 (desktop, codex, 2026-12-21) and #12 (laptop, 2026-12-21) were saved without seeing each other; neither replaces the other, so a note saved over them says which stands"
        );
        assert_eq!(unresolved_line(&serde_json::json!([])), None);
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn a_recall_that_finds_nothing_says_where_it_looked() {
        let v = json!({ "ok": true, "query": "kubernetes", "project": "crag", "hits": [] });
        assert_eq!(recall_hits(&v), r#"Nothing matches "kubernetes" in crag."#);

        // What was seen is shown under the notes, and alone when no note matches.
        let v = json!({ "query": "deadline", "project": "crag", "hits": [], "seen": [{
            "id": 4, "seen_at": "2026-11-25T20:58:00+00:00", "folder": "D:/w/leyoda",
            "seen": "tool", "tool": "Bash", "subject": "cat terms.txt",
            "snippet": "pay before 7 Dec [deadline]"
        }]});
        let out = recall_hits(&v);
        assert!(
            out.starts_with("Seen, matching (any folder, nearest first):"),
            "{out}"
        );
        assert!(
            out.contains("D:/w/leyoda, tool Bash cat terms.txt: \"pay before 7 Dec [deadline]\""),
            "{out}"
        );
        assert!(!out.contains("since seen"), "{out}");

        // A file read then that changed after: said under it, from git.
        let v = json!({ "query": "deadline", "hits": [], "seen": [{
            "id": 5, "seen_at": "2026-11-20T09:02:00+00:00", "folder": "D:/w/leyoda",
            "seen": "tool", "tool": "Read", "subject": "D:/w/leyoda/terms.md",
            "snippet": "pay before 3 Dec [deadline]",
            "since": "terms.md changed after this was seen, in 1 commit, the latest ab12cd3 (2026-11-24, \"new terms\")."
        }]});
        let out = recall_hits(&v);
        assert!(
            out.contains(
                "
    since seen: terms.md changed after this was seen, in 1 commit"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_replaced_note_names_the_one_that_replaced_it_and_says_no_verdict() {
        let v = json!({ "query": "handoff", "checked": "2026-10-02 14:03", "hits": [
            { "id": 5300, "project": "crag", "saved": "2026-09-01", "facts": { "unknown": 1 },
              "superseded_by_newer": 5302, "story": "occasion.rs ends at NeverAnswered.",
              "statements": [
                  { "text": "occasion.rs ends at NeverAnswered.", "fact": "unknown",
                    "observed": "crates/x/occasion.rs does not exist.", "check_id": 795 }
              ] }
        ]});
        assert_eq!(
            recall_hits(&v),
            r#"1 note matches "handoff" (checked 2026-10-02 14:03)

#5300 crag, 2026-09-01 (replaced by #5302)
  "occasion.rs ends at NeverAnswered." (34 chars: recall(source_id=5300))"#
        );
    }

    #[test]
    fn a_hit_says_what_replaced_it_what_it_replaced_and_what_git_saw() {
        let hit = serde_json::json!({
            "id": 20, "project": "crag", "saved": "2026-11-05",
            "story": "the coffee ratio is now one tablespoon per eight ounces",
            "chars": 58,
            "later": [{"id": 31, "saved": "2026-11-09T10:00:00Z", "relation": "supersedes"}],
            "earlier": [{"id": 10, "saved": "2026-11-01T09:00:00Z", "relation": "supersedes",
                         "story": "one tablespoon per 6 oz of water"}],
            "files_since": ["src/a.rs changed since, in 3 commits."],
        });
        let out = hit_block(&hit);
        assert!(out.contains("replaced by #31 (2026-11-09)"), "{out}");
        assert!(
            out.contains(
                "replaces #10 (2026-11-01), which said: \"one tablespoon per 6 oz of water\""
            ),
            "{out}"
        );
        assert!(
            out.contains("git since saved: src/a.rs changed since"),
            "{out}"
        );
    }

    #[test]
    fn a_save_says_what_was_recorded() {
        let said = saved(&serde_json::json!({
            "source_id": 7, "project": "crag", "created": true,
            "refs": [{"relation": "supersedes", "id": 3}, {"relation": "builds_on", "id": 5}],
            "files": [{"path": "src/a.rs", "missing": false}],
        }));
        assert_eq!(
            said,
            "Saved #7 in crag. Recorded: supersedes #3, builds on #5. Files recorded as they are now: src/a.rs."
        );
    }
}
