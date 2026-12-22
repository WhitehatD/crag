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
            _ => speaker(o),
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

/// Who wrote words a session saw: the agent, for a reply; the operator only
/// where the agent's own record says a person wrote the prompt; else the name
/// that record gives, or that nobody says.
fn speaker(o: &Value) -> String {
    match (s(o, "seen"), s(o, "said_by")) {
        ("reply", _) => "the agent replied".into(),
        (_, crate::observe::OPERATOR) => "the operator said".into(),
        (_, "") => "a prompt said".into(),
        (_, by) => format!("a prompt from {by} said"),
    }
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
/// on it when the hit is not, the other answers when it is open, and what the
/// earlier notes said.
pub fn subject_lines(hit: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(key) = hit["subject"].as_str() else {
        return out;
    };
    let open = open_line(&hit["open_on_subject"]);
    // Of an open subject no note is the current one, only the newest to follow.
    let (is, says) = match &open {
        Some(_) => ("", "newer"),
        None => ("current, ", "current"),
    };
    if let Some(stood) = hit["stood_in_for"].as_i64() {
        out.push(format!(
            "subject {key}: {is}shown for #{stood}, which it follows"
        ));
    } else {
        out.push(format!("subject {key}"));
    }
    if let Some(c) = hit.get("current_on_subject").filter(|v| v.is_object()) {
        out.push(format!(
            "{says} on this subject: #{} ({}){}",
            c["id"].as_i64().unwrap_or_default(),
            crate::clock::date(c["saved"].as_str().unwrap_or_default()),
            c["headline"]
                .as_str()
                .map(|h| format!(" {}", quote(h)))
                .unwrap_or_default()
        ));
    }
    out.extend(open);
    let shown = n(hit, "id").unwrap_or_default();
    out.extend(also_open(&hit["open_on_subject"], shown, ALSO_OPEN));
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

/// How many other answers of an open subject a recall quotes under a hit.
const ALSO_OPEN: usize = 2;

/// `open: 2 answers, neither replaces the other (#15, #12)`, from what a hit's
/// `open_on_subject` holds: every head of its subject, newest first. Nothing for
/// a subject with one answer.
pub fn open_line(open: &Value) -> Option<String> {
    let notes = open["notes"].as_array().filter(|notes| notes.len() > 1)?;
    let how = match (open["circle"].as_bool().unwrap_or(false), notes.len()) {
        (false, 2) => "neither replaces the other",
        (false, _) => "none replaces the others",
        (true, 2) => "each said to replace the other",
        (true, _) => "each said to replace another",
    };
    let ids = notes.iter().filter_map(|note| n(note, "id"));
    Some(format!(
        "open: {} answers, {how} ({})",
        notes.len(),
        numbers(ids)
    ))
}

/// `also open: #12 (2026-12-21), which says: "the key is in the CI secrets now"`
/// for each answer of an open subject other than the note `shown`, at most
/// `limit` of them.
pub fn also_open(open: &Value, shown: i64, limit: usize) -> Vec<String> {
    let notes = open["notes"].as_array().into_iter().flatten();
    notes
        .filter(|note| n(note, "id") != Some(shown))
        .take(limit)
        .map(|note| {
            format!(
                "also open: #{} ({}), which says: {}",
                n(note, "id").unwrap_or_default(),
                crate::clock::date(s(note, "saved")),
                quote(s(note, "said"))
            )
        })
        .collect()
}

/// `#15, #12`.
fn numbers(ids: impl Iterator<Item = i64>) -> String {
    ids.map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(", ")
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
    if let Some(t) = v["type"].as_str().filter(|t| !t.is_empty()) {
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
    // A note that does not count is read by its number like any other, so this
    // comes before its words.
    let outside = match v["outside"].as_str() {
        Some(why) => format!("{why}\n\n"),
        None => String::new(),
    };
    let mut out = format!("{header}\n\n{outside}{headline}");
    if outside.is_empty() || !story.is_empty() {
        out.push_str(&format!("{fence}\n{}\n{fence}\n", story.trim_end()));
    }
    // Only what reads differently now: crag never says whether a note is
    // right, and a source that reads the same needs no line.
    let mut now: Vec<String> = later_lines(v);
    now.extend(open_line(&v["open_on_subject"]));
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
    if let Some(name) = v["wanted"]["core"].as_str() {
        parts.push(format!("Its core {name} {}.", s(&v["wanted"], "why")));
    }
    let closed = v["closed"].as_array().into_iter().flatten();
    let closed = numbers(closed.filter_map(Value::as_i64));
    if !closed.is_empty() {
        parts.push(format!(
            "{} was open ({closed}). This note now stands for it, so it must say which holds.",
            s(v, "subject")
        ));
    }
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
    let unshown = v["unshown"].as_array().into_iter().flatten();
    let unshown = numbers(unshown.filter_map(Value::as_i64));
    if !unshown.is_empty() {
        parts.push(format!(
            "{unshown} not shown to you here in the last {} days: check the number before relying on it.",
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
    use super::*;

    #[test]
    fn what_was_said_is_said_to_be_whose_it_was() {
        let said = |seen: &str, by: Option<&str>| {
            let o = serde_json::json!({ "seen": seen, "said_by": by, "seen_at": "2026-12-22T10:00:00Z",
                                        "folder": "/w", "snippet": "x" });
            let out = seen_block(&serde_json::json!({ "seen": [o] })).unwrap();
            out.lines()
                .last()
                .unwrap()
                .split("/w, ")
                .nth(1)
                .unwrap()
                .to_string()
        };
        assert_eq!(said("reply", None), "the agent replied: \"x\"");
        assert_eq!(
            said("message", Some("operator")),
            "the operator said: \"x\""
        );
        // Only the agent's own record makes a prompt the operator's.
        assert_eq!(said("message", None), "a prompt said: \"x\"");
        assert_eq!(
            said("message", Some("sdk")),
            "a prompt from sdk said: \"x\""
        );
    }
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
    fn an_open_subject_names_its_answers_the_newest_first() {
        let open = |circle: bool, ids: &[i64]| {
            let note = |id: &i64| {
                json!({ "id": id, "saved": format!("2026-12-{:02}T10:00:00Z", id + 9),
                        "said": format!("answer {id}") })
            };
            let notes: Vec<Value> = ids.iter().map(note).collect();
            json!({ "circle": circle, "notes": notes })
        };
        let line = |circle: bool, ids: &[i64]| open_line(&open(circle, ids)).unwrap();
        assert_eq!(
            line(false, &[15, 12]),
            "open: 2 answers, neither replaces the other (#15, #12)"
        );
        assert_eq!(
            line(false, &[15, 14, 12]),
            "open: 3 answers, none replaces the others (#15, #14, #12)"
        );
        assert_eq!(
            line(true, &[15, 12]),
            "open: 2 answers, each said to replace the other (#15, #12)"
        );
        assert_eq!(
            line(true, &[15, 14, 12]),
            "open: 3 answers, each said to replace another (#15, #14, #12)"
        );
        assert_eq!(open_line(&open(false, &[15])), None);
        assert_eq!(open_line(&Value::Null), None);

        let four = open(false, &[15, 14, 13, 12]);
        let also = |shown: i64, n: usize| also_open(&four, shown, n);
        assert_eq!(
            also(14, 2),
            [
                r#"also open: #15 (2026-12-24), which says: "answer 15""#,
                r#"also open: #13 (2026-12-22), which says: "answer 13""#,
            ]
        );
        assert_eq!(also(15, 0), [""; 0]);
        assert_eq!(also(15, 9).len(), 3);
        assert_eq!(also_open(&Value::Null, 15, 2), [""; 0]);

        // Under a hit, at most two of them, before the earlier values.
        let mut hit = json!({
            "id": 15, "subject": "deploy.key", "open_on_subject": four,
            "earlier_on_subject": [{ "id": 9, "saved": "2026-12-01", "said": "before" }],
        });
        assert_eq!(
            subject_lines(&hit),
            [
                "subject deploy.key",
                "open: 4 answers, none replaces the others (#15, #14, #13, #12)",
                r#"also open: #14 (2026-12-23), which says: "answer 14""#,
                r#"also open: #13 (2026-12-22), which says: "answer 13""#,
                r#"earlier on this subject: #9 (2026-12-01), which said: "before""#,
            ]
        );
        // A note that follows another is not the current one while others stand
        // beside it.
        hit["stood_in_for"] = 8.into();
        assert_eq!(
            subject_lines(&hit)[0],
            "subject deploy.key: shown for #8, which it follows"
        );
        hit["open_on_subject"] = Value::Null;
        assert_eq!(
            subject_lines(&hit)[0],
            "subject deploy.key: current, shown for #8, which it follows"
        );
    }

    #[test]
    fn a_save_over_an_open_subject_and_one_without_its_core_say_so() {
        let mut v = json!({
            "source_id": 16, "project": "backend", "core": "personal", "subject": "deploy.key",
            "closed": [15, 12],
        });
        assert_eq!(
            saved(&v),
            "Saved #16 in backend. deploy.key was open (#15, #12). This note now stands for it, \
             so it must say which holds."
        );
        v["closed"] = json!([]);
        v["wanted"] = json!({
            "core": "acme/backend",
            "why": "is not on this machine: the note is in personal until crag core join adds it",
        });
        assert_eq!(
            saved(&v),
            "Saved #16 in backend. Its core acme/backend is not on this machine: the note is in \
             personal until crag core join adds it."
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
