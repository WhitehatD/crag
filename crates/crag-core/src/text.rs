//! What an agent reads back from a tool call: plain text.
//!
//! The daemon answers its five calls in JSON, for whatever speaks HTTP to it.
//! An agent is not that reader. A JSON reply puts field names, nesting and
//! every value crag has in front of it, and leaves it to work out which of
//! them changes its next action. These renderings say it in sentences, from
//! the same JSON the daemon returns, so nothing an agent reads can disagree
//! with what the daemon decided.
//!
//! One rule runs through them: a check id appears only where an action is
//! expected (a statement out of date, never proven, never answered), and
//! then with the call that takes it. Everything else is what was seen.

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
    crate::verdict::quote(text)
}

/// `1 note matches` / `3 notes match`.
fn matching(count: usize) -> String {
    if count == 1 {
        "1 note matches".into()
    } else {
        format!("{count} notes match")
    }
}

/// The characters of a story the line that opens it quotes.
const OPENING_CHARS: usize = 60;

/// The first [`OPENING_CHARS`] of `story` on one line, cut at a word, with
/// ` ...` when there is more.
fn opening(story: &str) -> String {
    let flat = crate::verdict::one_line(story);
    if flat.chars().count() <= OPENING_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(OPENING_CHARS).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i > 0 => cut[..i].to_string(),
        _ => cut,
    };
    format!("{} ...", cut.trim_end())
}

/// Where a statement's source lives, for the ways out of one of its checks.
#[derive(Debug, Clone, Copy)]
pub enum Owner<'a> {
    /// A note in the ledger.
    Note(i64),
    /// An instruction file, by project and path.
    File { project: &'a str, path: &'a str },
}

/// ` (check 812: ...)` with the way out of a statement that needs one, by
/// its fact; nothing for one that does not.
fn exits(statement: &Value, owner: Owner) -> String {
    let Some(id) = n(statement, "check_id") else {
        return String::new();
    };
    let fact = crate::fact::Fact::parse(s(statement, "fact"));
    let never_held = s(statement, "unknown") == crate::fact::Unknown::NeverHeld.as_str();
    use crate::fact::Fact;
    match (fact, owner) {
        (Some(Fact::Changed | Fact::Violated), Owner::Note(source)) => format!(
            " (check {id}: if it moved, save(source_id={source}, checks=[{{..., \"replaces\": \
             {id}}}]); if the note is simply old, retire({id}))"
        ),
        (Some(Fact::Changed), Owner::File { .. }) => {
            format!(" (check {id}: fix the line, or retire({id}))")
        }
        (Some(Fact::Violated), Owner::File { .. }) => {
            format!(" (check {id}: fix the code, or change the rule and retire({id}))")
        }
        (Some(Fact::Unknown), Owner::Note(source)) if never_held => format!(
            " (check {id}, never seen to hold: save(source_id={source}, checks=[{{..., \
             \"replaces\": {id}}}]) or retire({id}))"
        ),
        (Some(Fact::Unknown), Owner::File { project, path }) if never_held => format!(
            " (check {id}, never seen to hold: propose(project=\"{project}\", path=\"{path}\") \
             with a better check, or retire({id}))"
        ),
        (Some(Fact::Answer), _) => match statement["due"].as_str() {
            Some(why) => format!(
                " (check {id}, due again, {why}: report({id}, reply, holds) or retire({id}))"
            ),
            None => {
                format!(" (check {id}, never answered: report({id}, reply, holds) or retire({id}))")
            }
        },
        _ => String::new(),
    }
}

/// One statement as every recall reply lists it: its words, what was seen,
/// what its check does not read when that is part of it, and the way out
/// when one is expected.
///
/// `"Config lives in settings.toml." settings.toml exists. Not checked: that the app loads it.`
pub fn statement_line(statement: &Value, owner: Owner) -> String {
    let fact = crate::fact::Fact::parse(s(statement, "fact")).unwrap_or(crate::fact::Fact::Unknown);
    let mut line = format!(
        "{} {} {}",
        fact.heading(),
        quote(s(statement, "text")),
        s(statement, "observed").trim()
    );
    if s(statement, "fact") == crate::fact::Fact::Holds.as_str() {
        if let Some(gap) = statement["gap"].as_str().filter(|g| !g.trim().is_empty()) {
            line.push_str(&format!(
                " Not checked: {}.",
                crate::ground::brief_gap(gap.trim().trim_end_matches('.'), 3)
            ));
        }
    }
    if statement["late"].as_bool().unwrap_or(false) {
        if let Some(at) = statement["read_at"].as_str() {
            line.push_str(&format!(" (read {})", crate::clock::date(at)));
        }
    }
    line.push_str(&exits(statement, owner));
    line.trim_end().to_string()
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
/// ```
fn seen_block(v: &Value) -> Option<String> {
    let seen = v["seen"].as_array().filter(|a| !a.is_empty())?;
    let mut out = String::from("Seen, matching (any folder, nearest first):");
    for o in seen {
        let what = match (o["tool"].as_str(), o["subject"].as_str()) {
            (Some(t), Some(sub)) => format!("tool {t} {}", crate::verdict::clip(sub, 80)),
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
    let story = s(hit, "story");
    if !story.trim().is_empty() {
        let chars = n(hit, "chars").unwrap_or(story.chars().count() as i64);
        out.push_str(&format!(
            "  {} ({chars} chars: recall(source_id={id}))
",
            quote(&opening(story))
        ));
    }
    for line in later_lines(hit) {
        out.push_str(&format!("  {line}\n"));
    }
    for st in hit["statements"].as_array().into_iter().flatten() {
        if let Some(now) = differs(st) {
            out.push_str(&format!("  {now}\n"));
        }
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
        "close_later" => "close, saved later, no relation declared:",
        "close_earlier" => "close, saved earlier, no relation declared:",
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

/// `reads differently since saved: "<statement>" <what was read>` for a
/// statement whose source reads differently than when it was written;
/// nothing for one that reads the same or cannot be read again.
pub fn differs(statement: &Value) -> Option<String> {
    use crate::fact::Fact;
    match Fact::parse(s(statement, "fact"))? {
        Fact::Changed | Fact::Violated => Some(format!(
            "reads differently since saved: {} {}",
            quote(&crate::verdict::clip(s(statement, "text"), 160)),
            s(statement, "observed").trim()
        )),
        _ => None,
    }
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

/// `recall(source_id)`: one note whole (its header, its story verbatim, and
/// every statement with what was seen), or an instruction file's statements
/// with their verdicts, never the file.
pub fn whole_note(v: &Value) -> String {
    let id = n(v, "id").unwrap_or_default();
    let project = v["project"].as_str().unwrap_or("no project");
    let statements = v["statements"].as_array().cloned().unwrap_or_default();
    if s(v, "origin") == "repo" {
        let path = s(v, "path");
        let mut texts: Vec<&str> = statements.iter().map(|st| s(st, "text")).collect();
        texts.dedup();
        let mut out = format!(
            "{path} in {project} (instruction file), {}\n",
            crate::verdict::plural(texts.len(), "statement")
        );
        for st in &statements {
            out.push_str(&format!(
                "  {}\n",
                statement_line(st, Owner::File { project, path })
            ));
        }
        return out.trim_end().to_string();
    }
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
    let mut out = format!("{header}\n\n{fence}\n{}\n{fence}\n", story.trim_end());
    // Only what reads differently now: crag never says whether a note is
    // right, and a source that reads the same needs no line.
    let mut now: Vec<String> = later_lines(v);
    now.extend(statements.iter().filter_map(differs));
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

/// `renamed to src/main.ts in a41f2c9`, from a reading's whereabouts.
fn whereabouts(w: &Value) -> Option<String> {
    let w: crate::read::whereabouts::Whereabouts = serde_json::from_value(w.clone()).ok()?;
    if let Some(r) = &w.renamed_to {
        return Some(format!("renamed to {} in {}", r.path, r.commit.commit));
    }
    if let Some(c) = &w.deleted_in {
        return Some(format!("deleted in {}", c.commit));
    }
    if !w.now_in.is_empty() {
        let places: Vec<String> = w
            .now_in
            .iter()
            .map(|p| match p.line {
                Some(l) => format!("{}:{l}", p.path),
                None => p.path.clone(),
            })
            .collect();
        return Some(format!("now in {}", places.join(", ")));
    }
    w.nowhere.then(|| "nowhere in the repository".to_string())
}

/// `recall(check_id)`: one check, read again now, one fact a line.
///
/// ```text
/// Check 812 of #48 (crag). OUT OF DATE
/// Statement: "The entry point is src/index.ts."
/// Sited: note #48
/// Reads: path src/index.ts
/// Covers: existence
/// Now: src/index.ts does not exist.
/// Trusted since 2026-03-04
/// Readings:
///   2026-06-18 this device: missing
/// Cause: a41f2c9 "move the entry point"
/// Where it went: renamed to src/main.ts in a41f2c9
/// If the note is simply old: retire(812).
/// ```
pub fn check(v: &Value) -> String {
    let id = n(v, "check_id").unwrap_or_default();
    let source = n(v, "source_id").unwrap_or_default();
    let project = v["project"].as_str().unwrap_or("no project");
    let site = &v["site"];
    let path = site["path"].as_str();
    let of = match path {
        Some(p) => p.to_string(),
        None => format!("#{source}"),
    };
    let mut out = format!("Check {id} of {of} ({project})");
    let retired = &v["retired"];
    if retired.is_object() {
        out.push_str(&format!(
            ", retired on {}",
            crate::clock::date(s(retired, "at"))
        ));
        if let Some(why) = retired["reason"].as_str() {
            out.push_str(&format!(": {why}"));
        }
        out.push('\n');
    } else {
        let fact = crate::fact::Fact::parse(s(v, "fact")).unwrap_or(crate::fact::Fact::Unknown);
        match v["unknown"].as_str() {
            Some(why) if fact == crate::fact::Fact::Unknown => {
                out.push_str(&format!(". {} ({why})\n", fact.heading()))
            }
            _ => out.push_str(&format!(". {}\n", fact.heading())),
        }
    }
    out.push_str(&format!("Statement: {}\n", quote(s(v, "statement"))));
    let lines: Vec<i64> = site["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .collect();
    let at_line = lines
        .first()
        .map(|l| format!(" line {l}"))
        .unwrap_or_default();
    match path {
        Some(p) => out.push_str(&format!("Sited: {p}{at_line}\n")),
        None => out.push_str(&format!("Sited: note #{source}{at_line}\n")),
    }
    out.push_str(&format!("Reads: {}\n", s(v, "reads")));
    match s(v, "covers") {
        "partial" => {
            let gap = v["gap"].as_str().unwrap_or("what it does not read");
            out.push_str(&format!(
                "Covers: partial. Not checked: {}.\n",
                gap.trim().trim_end_matches('.')
            ));
        }
        "full" | "existence" => out.push_str(&format!("Covers: {}\n", s(v, "covers"))),
        _ => out.push_str("Covers: not stated\n"),
    }
    if let Some(now) = v["observed"].as_str().filter(|o| !o.is_empty()) {
        out.push_str(&format!("Now: {now}\n"));
    }
    if let Some(why) = v["due"].as_str().filter(|d| !d.is_empty()) {
        out.push_str(&format!("Due: {why}\n"));
    }
    if s(v, "kind") != "judged" {
        match v["trusted_since"].as_str() {
            Some(d) => out.push_str(&format!("Trusted since {d}\n")),
            None if s(v, "trust") == "trusted" => out.push_str("Trusted\n"),
            None => out.push_str("Never held\n"),
        }
    }
    match v["reviewed"].as_str() {
        Some(d) => out.push_str(&format!(
            "Reviewed {d}: an agent was shown it beside its statement\n"
        )),
        None => out.push_str("Unreviewed: no agent has been shown it beside its statement yet\n"),
    }
    let readings = v["readings"].as_array().cloned().unwrap_or_default();
    if !readings.is_empty() {
        out.push_str("Readings:\n");
        let device = s(v, "device");
        for r in readings.iter().take(5) {
            let lane = s(r, "lane");
            let who = if !device.is_empty() && lane == device {
                "this device".to_string()
            } else {
                format!("device {}", lane.chars().take(8).collect::<String>())
            };
            // What was seen, in the words `Now:` uses: an outcome alone
            // ("found") says the file opened, not what it held.
            let what = if s(r, "grade") == "reported" {
                "answered by the agent".to_string()
            } else {
                match r["found"].as_str().filter(|f| !f.is_empty()) {
                    Some(found) => found.to_string(),
                    None => s(r, "outcome").to_string(),
                }
            };
            out.push_str(&format!(
                "  {} {who}: {what}\n",
                crate::clock::date(s(r, "at"))
            ));
        }
    }
    if let Some(c) = v["cause"].as_object() {
        let commit = c.get("commit").and_then(Value::as_str).unwrap_or_default();
        let subject = c.get("subject").and_then(Value::as_str).unwrap_or_default();
        out.push_str(&format!("Cause: {commit} {}\n", quote(subject)));
    }
    if let Some(went) = whereabouts(&v["whereabouts"]) {
        out.push_str(&format!("Where it went: {went}\n"));
    }
    if let Some(says) = v["corroboration"]["says"].as_str() {
        out.push_str(&format!("Corroborated: {says}\n"));
    }
    if !retired.is_object() {
        let owner = match path {
            Some(p) => Owner::File { project, path: p },
            None => Owner::Note(source),
        };
        let line = check_exits(id, v, owner);
        if !line.is_empty() {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

/// The ways out of one check, as `recall(check_id)` ends: a sentence by its
/// fact, nothing when none is expected.
fn check_exits(id: i64, v: &Value, owner: Owner) -> String {
    use crate::fact::Fact;
    let never_held = s(v, "unknown") == crate::fact::Unknown::NeverHeld.as_str();
    match (Fact::parse(s(v, "fact")), owner) {
        (Some(Fact::Changed | Fact::Violated), Owner::Note(source)) => format!(
            "If what it says moved: save(source_id={source}, checks=[{{..., \"replaces\": {id}}}]). \
             If the note is simply old: retire({id})."
        ),
        (Some(Fact::Changed), Owner::File { .. }) => {
            format!("Fix the line it is sited on, or retire({id}).")
        }
        (Some(Fact::Violated), Owner::File { .. }) => {
            format!("Fix the code, or change the rule on purpose and retire({id}).")
        }
        (Some(Fact::Unknown), Owner::Note(source)) if never_held => format!(
            "Never seen to hold: save(source_id={source}, checks=[{{..., \"replaces\": {id}}}]) \
             or retire({id})."
        ),
        (Some(Fact::Unknown), Owner::File { project, path }) if never_held => format!(
            "Never seen to hold: propose(project=\"{project}\", path=\"{path}\") with a better \
             check, or retire({id})."
        ),
        (Some(Fact::Answer), _) if v["due"].is_string() => {
            format!("Due again: report({id}, reply, holds) or retire({id}).")
        }
        (Some(Fact::Answer), _) => {
            format!("Never answered: report({id}, reply, holds) or retire({id}).")
        }
        _ => String::new(),
    }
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
    let accepted = v["accepted"].as_array().map_or(0, Vec::len);
    let failing = v["born_failing"].as_array().cloned().unwrap_or_default();
    let rejected = v["rejected"].as_array().cloned().unwrap_or_default();
    let mut parts = vec![if v["created"].as_bool().unwrap_or(true) {
        format!("Saved #{id} in {project}.")
    } else {
        format!("Added to #{id} in {project}.")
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
    let unreferenced: Vec<String> = v["unreferenced"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_i64)
        .map(|i| format!("#{i}"))
        .collect();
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
    if !unreferenced.is_empty() {
        parts.push(format!(
            "You wrote refs: none, and this session was shown {} on the same names: \
             if one is related, name it in your next save's refs.",
            unreferenced.join(", ")
        ));
    }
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
    if accepted > 0 {
        parts.push(format!(
            "{} admitted, {} now.",
            crate::verdict::plural(accepted, "check"),
            match accepted.saturating_sub(failing.len()) {
                1 => "1 holds".to_string(),
                held => format!("{held} hold"),
            }
        ));
    }
    if !failing.is_empty() {
        let each: Vec<String> = failing
            .iter()
            .map(|f| {
                let check = n(f, "check_id").unwrap_or_default();
                format!(
                    "{}: {} Fix it: save(source_id={id}, checks=[{{..., \"replaces\": {check}}}]) \
                     or retire({check}).",
                    quote(s(f, "claim")),
                    sentence(s(f, "found"))
                )
            })
            .collect();
        parts.push(format!(
            "{} born failing: {}",
            failing.len(),
            each.join(" ")
        ));
    }
    if !rejected.is_empty() {
        let each: Vec<String> = rejected
            .iter()
            .map(|r| format!("{}: {}", quote(s(r, "claim")), sentence(s(r, "reason"))))
            .collect();
        parts.push(format!("{} rejected: {}", rejected.len(), each.join(" ")));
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

/// `report`: `Check 812 answered: holds. Recorded on this device,
/// 2026-10-02 14:03.`
pub fn reported(v: &Value) -> String {
    let id = n(v, "check_id").unwrap_or_default();
    let said = match crate::fact::Fact::parse(s(v, "fact")) {
        Some(crate::fact::Fact::Holds) => "holds".to_string(),
        Some(crate::fact::Fact::Violated | crate::fact::Fact::Changed) => {
            "does not hold".to_string()
        }
        Some(crate::fact::Fact::Answer) => "changed since the last answer".to_string(),
        _ => s(v, "fact").to_string(),
    };
    format!(
        "Check {id} answered: {said}. Recorded on this device, {}.{}",
        s(v, "checked"),
        owed_tail(v)
    )
}

/// ` Still owed in crag: 2 (crag pending).`, or ` Nothing else is owed in
/// crag.`: where a call that changed a check leaves its project. Empty when
/// the reply does not say.
fn owed_tail(v: &Value) -> String {
    let Some(count) = v["owed"]["count"].as_u64() else {
        return String::new();
    };
    let project = v["owed"]["project"].as_str().unwrap_or("the ledger");
    if count == 0 {
        format!(" Nothing else is owed in {project}.")
    } else {
        format!(" Still owed in {project}: {count} (`crag pending --project {project}`).")
    }
}

/// The ways a reply to an agent breaks the language crag speaks, one
/// sentence each; empty when it keeps it. Every reply an agent reads is held
/// to it in the tests:
///
/// 1. A state is named in the one vocabulary the agent sees: `HOLDS`,
///    `CHANGED`, `VIOLATED`, `ANSWER`, `UNKNOWN`, never an internal word
///    (`STALE`, `UNPROVEN`, `NOT_HERE`, `UNANSWERED`).
/// 2. What asks for action carries its way out: a `CHANGED` or `VIOLATED`
///    line is followed, within its entry, by a call to make.
/// 3. Text, never data: no raw JSON object, no `null` or `undefined`.
pub fn language_violations(reply: &str) -> Vec<String> {
    const INTERNAL: &[&str] = &["STALE", "UNPROVEN", "NOT_HERE", "UNANSWERED"];
    const CALLS: &[&str] = &["retire(", "save(", "recall(", "report(", "propose("];
    let mut out = Vec::new();
    if reply.trim_start().starts_with('{') {
        out.push("the reply is raw JSON, not text".to_string());
    }
    for word in ["null", "undefined"] {
        if reply
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|w| w == word)
        {
            out.push(format!("the reply says `{word}`"));
        }
    }
    let lines: Vec<&str> = reply.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let head = line.trim_start();
        for w in INTERNAL {
            if head.starts_with(&format!("{w}:")) || head.starts_with(&format!("{w} ")) {
                out.push(format!(
                    "line {}: `{w}` is not a state the agent sees",
                    i + 1
                ));
            }
        }
        let asks = ["CHANGED", "VIOLATED"]
            .iter()
            .any(|w| head.starts_with(&format!("{w}:")) || head.starts_with(&format!("{w} ")));
        if asks {
            // The entry: this line and the indented lines under it.
            let mut entry = vec![*line];
            entry.extend(
                lines[i + 1..]
                    .iter()
                    .take_while(|l| l.starts_with("  ") && !l.trim().is_empty())
                    .copied(),
            );
            let text = entry.join(
                "
",
            );
            if !CALLS.iter().any(|c| text.contains(c)) {
                out.push(format!(
                    "line {}: what asks for action has no call to make",
                    i + 1
                ));
            }
        }
    }
    out
}

/// `retire`: `Check 812 retired.` / `Check 812 was already retired.`
pub fn retired(v: &Value) -> String {
    let id = n(v, "check_id").unwrap_or_default();
    if v["retired"].as_bool().unwrap_or(false) {
        format!("Check {id} retired.{}", owed_tail(v))
    } else {
        format!("Check {id} was already retired.{}", owed_tail(v))
    }
}

/// `propose`'s reply to one answered section:
///
/// `## Build and test answered: 6 kept, 1 admitted, 1 retired, 0 ignored. 1
/// born failing: ... Status block written to AGENTS.md. 2 sections still
/// need verdicts.`
pub fn proposed(v: &Value) -> String {
    let heading = v["heading"].as_str().unwrap_or("The section");
    let admitted: Vec<&Value> = v["admitted"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["check_id"].is_i64())
        .collect();
    let refused: Vec<&Value> = v["admitted"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["rejected"].is_string())
        .collect();
    let count = |k: &str| v[k].as_array().map_or(0, Vec::len);
    let mut parts = vec![format!(
        "{heading} answered: {} kept, {} admitted, {} retired, {} ignored.",
        count("kept"),
        admitted.len(),
        count("retired"),
        count("ignored")
    )];
    let path = v["path"].as_str();
    let project = s(v, "project");
    let failing = v["born_failing"].as_array().cloned().unwrap_or_default();
    if !failing.is_empty() {
        let each: Vec<String> = failing
            .iter()
            .map(|f| {
                let check = n(f, "check_id").unwrap_or_default();
                let fix = match path {
                    Some(p) => format!(
                        "propose(project=\"{project}\", path=\"{p}\") with the check corrected"
                    ),
                    None => format!(
                        "propose(source_id={}) with the check corrected",
                        n(v, "source_id").unwrap_or_default()
                    ),
                };
                format!(
                    "{}: {} Fix it: {fix}, or retire({check}).",
                    quote(s(f, "claim")),
                    sentence(s(f, "found"))
                )
            })
            .collect();
        parts.push(format!(
            "{} born failing: {}",
            failing.len(),
            each.join(" ")
        ));
    }
    if !refused.is_empty() {
        let each: Vec<String> = refused
            .iter()
            .map(|r| {
                format!(
                    "statement {} (line {}): {}",
                    n(r, "statement").unwrap_or_default(),
                    n(r, "line").unwrap_or_default(),
                    sentence(s(r, "rejected"))
                )
            })
            .collect();
        parts.push(format!("{} rejected: {}", refused.len(), each.join(" ")));
    }
    for a in v["ambiguous"].as_array().into_iter().flatten() {
        parts.push(format!(
            "Statement {} is ambiguous; your rewrite: {}.",
            n(a, "statement").unwrap_or_default(),
            quote(s(a, "rewrite"))
        ));
    }
    match path {
        Some(p) if v["status_block_written"].as_bool().unwrap_or(false) => {
            parts.push(format!("Status block written to {p}."))
        }
        _ => {}
    }
    let coverage = &v["coverage"];
    if coverage.is_object() {
        parts.push(format!(
            "{} of {} statements answered.",
            n(coverage, "statements_answered").unwrap_or_default(),
            n(coverage, "statements_owed").unwrap_or_default()
        ));
    }
    let remaining = count("sections_awaiting_extraction");
    parts.push(match remaining {
        0 => "Every section has its verdicts.".to_string(),
        1 => "1 section still needs verdicts.".to_string(),
        r => format!("{r} sections still need verdicts."),
    });
    parts.join(" ")
}

/// A refused call, in words: `propose`'s refusals name the statements and
/// reasons they are about, word for word; any other refusal is its error.
///
/// `Refused: 3 statements of ## Build and test have no verdict: 4 "cargo
/// test runs before every commit", 7 "...", 9 "...".`
pub fn refused(v: &Value) -> String {
    let error = s(v, "error");
    let heading = v["heading"].as_str().unwrap_or("the section");
    let listed = |field: &str| -> Vec<String> {
        v[field]
            .as_array()
            .into_iter()
            .flatten()
            .map(|st| match st.as_i64() {
                Some(i) => i.to_string(),
                None => format!(
                    "{} {}",
                    n(st, "statement").unwrap_or_default(),
                    quote(s(st, "text"))
                ),
            })
            .collect()
    };
    if v["missing_statements"].is_array() {
        let missing = listed("missing_statements");
        let have = if missing.len() == 1 { "has" } else { "have" };
        return format!(
            "Refused: {} of {heading} {have} no verdict: {}.",
            crate::verdict::plural(missing.len(), "statement"),
            missing.join(", ")
        );
    }
    if v["inadequate"].is_array() {
        let each: Vec<String> = v["inadequate"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| {
                format!(
                    "statement {}: {}",
                    n(i, "statement").unwrap_or_default(),
                    s(i, "error")
                )
            })
            .collect();
        return format!("Refused: {error}. {}", each.join(" "));
    }
    for field in [
        "reasonless_statements",
        "unknown_statements",
        "statements_answered_twice",
    ] {
        if v[field].is_array() {
            return format!("Refused: {error}: {}.", listed(field).join(", "));
        }
    }
    if error.is_empty() {
        "Refused.".to_string()
    } else {
        sentence(error)
    }
}

/// `propose`'s listing, trimmed to what the agent answers from: each
/// file's path and sections, each section's hash, heading, lines,
/// statements (`{index, lines, text, kind}`) and whether it needs
/// extraction. Structured, because the agent answers it field by field.
pub fn listing(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("ok");
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hits() -> Value {
        json!({
            "ok": true, "query": "where is the entry point", "project": "crag",
            "checked": "2026-10-02 14:03", "ranking": "words",
            "hits": [
                { "id": 3737, "project": "crag", "type": "decision", "saved": "2026-07-20",
                  "facts": {}, "statements": [],
                  "story": "THE LOOP is how crag keeps every claim it holds honest, one reading at a time.",
                  "chars": 3900 },
                { "id": 48, "project": "crag", "type": "decision", "saved": "2026-06-02",
                  "facts": { "changed": 1, "answer": 1, "holds": 1 },
                  "statements": [
                      { "text": "The entry point is src/index.ts.", "fact": "changed",
                        "observed": "src/index.ts does not exist. Commit a41f2c9 (2026-06-18, \"move the entry point to main.ts\") renamed it to src/main.ts.",
                        "check_id": 812 },
                      { "text": "Config lives in settings.toml.", "fact": "holds",
                        "observed": "settings.toml exists.", "gap": "that the app loads it",
                        "check_id": 813 },
                      { "text": "The release build passes.", "fact": "answer",
                        "observed": "Never answered.", "check_id": 814 }
                  ],
                  "story": "Entry points and config: the app starts in src/index.ts and reads settings.toml.",
                  "chars": 2410 }
            ]
        })
    }

    #[test]
    fn a_recall_dates_each_note_and_says_only_what_reads_differently_now() {
        let out = recall_hits(&hits());
        assert!(
            out.starts_with(
                r#"2 notes match "where is the entry point" (checked 2026-10-02 14:03)"#
            ),
            "{out}"
        );
        assert!(out.contains("#48 crag, 2026-06-02\n"), "{out}");
        assert!(
            out.contains(
                r#"  reads differently since saved: "The entry point is src/index.ts." src/index.ts does not exist."#
            ),
            "{out}"
        );
        assert!(out.contains("#3737 crag, 2026-07-20\n"), "{out}");
        // What reads the same, and what only the agent could answer, is no line.
        for gone in ["HOLDS", "ANSWER", "retire(", "report(", "propose("] {
            assert!(!out.contains(gone), "{gone}: {out}");
        }
    }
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
    fn a_whole_note_is_its_header_its_story_fenced_and_what_differs() {
        let v = json!({
            "id": 48, "origin": "ledger", "project": "crag", "type": "decision",
            "saved": "2026-06-02", "updated": "2026-09-30",
            "story": "Config lives in settings.toml.\n\n```\ncat settings.toml\n```",
            "statements": [
                { "text": "Config lives in settings.toml.", "fact": "holds",
                  "observed": "settings.toml exists.", "check_id": 813 },
                { "text": "The port is 8786.", "fact": "changed",
                  "observed": "settings.toml says port = 9000.", "check_id": 814 }
            ]
        });
        assert_eq!(
            whole_note(&v),
            "#48 crag, decision, saved 2026-06-02, updated 2026-09-30\n\n\
             ````\nConfig lives in settings.toml.\n\n```\ncat settings.toml\n```\n````\n\n\
             Since it was saved:\n  reads differently since saved: \"The port is 8786.\" settings.toml says port = 9000."
        );
    }
    #[test]
    fn an_instruction_files_source_is_its_statements_never_the_file() {
        let v = json!({
            "id": 7, "origin": "repo", "project": "crag", "path": "AGENTS.md",
            "statements": [
                { "text": "Never run rm -rf inside the repo.", "fact": "holds",
                  "observed": "The previous session ran no call matching rm -rf.", "check_id": 1 },
                { "text": "Tests live in tests/.", "fact": "unknown", "unknown": "never seen to hold",
                  "observed": "tests/ does not exist.", "check_id": 2 }
            ]
        });
        assert_eq!(
            whole_note(&v),
            "AGENTS.md in crag (instruction file), 2 statements\n  \
             HOLDS \"Never run rm -rf inside the repo.\" The previous session ran no call matching rm -rf.\n  \
             UNKNOWN \"Tests live in tests/.\" tests/ does not exist. (check 2, never seen to hold: \
             propose(project=\"crag\", path=\"AGENTS.md\") with a better check, or retire(2))"
        );
    }

    #[test]
    fn a_check_is_one_fact_a_line_and_ends_with_its_ways_out() {
        let v = json!({
            "check_id": 812, "source_id": 48, "project": "crag", "origin": "ledger",
            "statement": "The entry point is src/index.ts.", "kind": "path",
            "reads": "path src/index.ts", "fact": "changed",
            "observed": "src/index.ts does not exist. Commit a41f2c9 (2026-06-18, \"move the entry point\") renamed it to src/main.ts.",
            "site": { "note": 48, "lines": [], "statement": null },
            "trust": "trusted", "trusted_since": "2026-03-04", "covers": "existence",
            "reviewed": "2026-06-19", "device": "d1",
            "readings": [
                { "at": "2026-06-18T10:00:00+00:00", "lane": "d1", "grade": "measured",
                  "outcome": "missing" },
                { "at": "2026-03-04T10:00:00+00:00", "lane": "abcdef1234", "grade": "measured",
                  "outcome": "found" }
            ],
            "cause": { "commit": "a41f2c9", "subject": "move the entry point" },
            "whereabouts": { "at": "b0b0b0b", "renamed_to": { "path": "src/main.ts",
                "commit": { "commit": "a41f2c9", "date": "2026-06-18", "subject": "move the entry point" } } }
        });
        assert_eq!(
            check(&v),
            r#"Check 812 of #48 (crag). CHANGED
Statement: "The entry point is src/index.ts."
Sited: note #48
Reads: path src/index.ts
Covers: existence
Now: src/index.ts does not exist. Commit a41f2c9 (2026-06-18, "move the entry point") renamed it to src/main.ts.
Trusted since 2026-03-04
Reviewed 2026-06-19: an agent was shown it beside its statement
Readings:
  2026-06-18 this device: missing
  2026-03-04 device abcdef12: found
Cause: a41f2c9 "move the entry point"
Where it went: renamed to src/main.ts in a41f2c9
If what it says moved: save(source_id=48, checks=[{..., "replaces": 812}]). If the note is simply old: retire(812)."#
        );
    }

    #[test]
    fn a_check_crag_retired_says_when_and_why_and_offers_nothing() {
        let v = json!({
            "check_id": 9, "source_id": 3, "project": "crag",
            "statement": "PLAN.md exists", "kind": "path", "reads": "path PLAN.md",
            "fact": "unknown", "site": { "note": 3, "lines": [] }, "trust": "unproven",
            "covers": "coverage not stated", "device": "d1",
            "readings": [ { "at": "2026-09-20T10:00:00+00:00", "lane": "d1",
                            "grade": "measured", "outcome": "missing" } ],
            "retired": { "at": "2026-10-02T09:00:00+00:00",
                         "reason": "never held, target never existed" }
        });
        assert_eq!(
            check(&v),
            "Check 9 of #3 (crag), retired on 2026-10-02: never held, target never existed\n\
             Statement: \"PLAN.md exists\"\nSited: note #3\nReads: path PLAN.md\n\
             Covers: not stated\nNever held\n\
             Unreviewed: no agent has been shown it beside its statement yet\nReadings:\n  2026-09-20 this device: missing"
        );
    }

    #[test]
    fn a_save_says_what_holds_what_was_born_failing_and_what_is_owed() {
        let v = json!({
            "ok": true, "source_id": 5310, "project": "crag", "created": true,
            "accepted": [9930, 9931, 9932],
            "rejected": [ { "claim": "the port is open", "reason": "a port check needs a host" } ],
            "born_failing": [ { "check_id": 9931, "claim": "the hook has a 3 s timeout",
                "fact": "unknown",
                "found": "crates/crag/src/hook.rs does not contain \"3_000\"" } ],
            "statements_owed": 6
        });
        assert_eq!(
            saved(&v),
            "Saved #5310 in crag. 3 checks admitted, 2 hold now. 1 born failing: \"the hook \
             has a 3 s timeout\": crates/crag/src/hook.rs does not contain \"3_000\". Fix it: \
             save(source_id=5310, checks=[{..., \"replaces\": 9931}]) or retire(9931). 1 \
             rejected: \"the port is open\": a port check needs a host."
        );
        let plain = json!({ "source_id": 12, "project": "crag", "created": false,
                            "accepted": [], "rejected": [], "born_failing": [],
                            "statements_owed": 0 });
        assert_eq!(saved(&plain), "Added to #12 in crag.");
        let linked = json!({ "source_id": 14, "project": "crag", "created": true,
                             "refs": [ { "relation": "supersedes", "id": 4993 },
                                       { "relation": "builds_on", "id": 5832 } ],
                             "unreferenced": [] });
        assert_eq!(
            saved(&linked),
            "Saved #14 in crag. Recorded: supersedes #4993, builds on #5832."
        );
        let guessed = json!({ "source_id": 16, "project": "crag", "created": true,
                              "refs": [ { "relation": "see", "id": 57 } ], "unshown": [57] });
        assert_eq!(
            saved(&guessed),
            "Saved #16 in crag. Recorded: see #57. #57 not shown to you here in the last 3 \
             days: check the number before relying on it."
        );
        let alone = json!({ "source_id": 15, "project": "crag", "created": true,
                            "refs": [], "unreferenced": [5747, 5748] });
        assert_eq!(
            saved(&alone),
            "Saved #15 in crag. You wrote refs: none, and this session was shown #5747, \
             #5748 on the same names: if one is related, name it in your next save's refs."
        );
        // A save that declared files says they were recorded as they are.
        let note = json!({ "source_id": 13, "project": "crag", "created": true,
                           "accepted": [], "rejected": [], "born_failing": [],
                           "files": [ { "path": "src/hook.rs", "missing": false },
                                      { "path": "docs/x.md", "missing": true } ] });
        assert_eq!(
            saved(&note),
            "Saved #13 in crag. Files recorded as they are now: src/hook.rs, docs/x.md (not there now)."
        );
    }

    #[test]
    fn a_report_and_a_retire_are_one_sentence_each() {
        let v = json!({ "check_id": 812, "fact": "holds", "checked": "2026-10-02 14:03" });
        assert_eq!(
            reported(&v),
            "Check 812 answered: holds. Recorded on this device, 2026-10-02 14:03."
        );
        let v = json!({ "check_id": 812, "fact": "changed", "checked": "2026-10-02 14:03" });
        assert_eq!(
            reported(&v),
            "Check 812 answered: does not hold. Recorded on this device, 2026-10-02 14:03."
        );
        assert_eq!(
            retired(&json!({ "check_id": 812, "retired": true })),
            "Check 812 retired."
        );
        assert_eq!(
            retired(&json!({ "check_id": 812, "retired": false })),
            "Check 812 was already retired."
        );
    }

    #[test]
    fn a_proposed_section_is_counted_and_a_refused_one_names_its_statements() {
        let v = json!({
            "ok": true, "source_id": 7, "project": "crag", "path": "AGENTS.md",
            "heading": "## Build and test",
            "admitted": [ { "check_id": 40, "statement": 2, "line": 9, "verdict": "unproven" },
                          { "statement": 3, "line": 10, "rejected": "a regex that does not compile" } ],
            "kept": [ {}, {}, {}, {}, {}, {} ], "retired": [33], "ignored": [],
            "born_failing": [ { "check_id": 40, "claim": "cargo test passes",
                                "found": "Cargo.toml does not exist" } ],
            "ambiguous": [], "sections_awaiting_extraction": ["a", "b"],
            "status_block_written": true
        });
        assert_eq!(
            proposed(&v),
            "## Build and test answered: 6 kept, 1 admitted, 1 retired, 0 ignored. 1 born \
             failing: \"cargo test passes\": Cargo.toml does not exist. Fix it: \
             propose(project=\"crag\", path=\"AGENTS.md\") with the check corrected, or \
             retire(40). 1 rejected: statement 3 (line 10): a regex that does not compile. \
             Status block written to AGENTS.md. 2 sections still need verdicts."
        );
        let missing = json!({
            "ok": false, "heading": "## Build and test",
            "error": "incomplete: every statement of the section needs a verdict",
            "missing_statements": [
                { "statement": 4, "lines": [12], "text": "cargo test runs before every commit" },
                { "statement": 7, "lines": [15], "text": "clippy is clean" }
            ]
        });
        assert_eq!(
            refused(&missing),
            "Refused: 2 statements of ## Build and test have no verdict: 4 \"cargo test runs \
             before every commit\", 7 \"clippy is clean\"."
        );
        let inadequate = json!({
            "ok": false,
            "error": "inadequate: a verdict's covers does not match what its checks read",
            "inadequate": [ { "statement": 0, "error": "path only proves the thing exists." } ]
        });
        assert_eq!(
            refused(&inadequate),
            "Refused: inadequate: a verdict's covers does not match what its checks read. \
             statement 0: path only proves the thing exists."
        );
        assert_eq!(
            refused(&json!({ "ok": false, "error": "check 9 not found" })),
            "check 9 not found."
        );
    }

    #[test]
    fn the_language_rules_catch_what_they_name_and_pass_what_keeps_them() {
        assert!(language_violations(
            "CHANGED \"x\" (#4) gone. (check 4: retire(4))
HOLDS \"y\" fine."
        )
        .is_empty());
        let bad = language_violations(
            "STALE: x
CHANGED: y
  nothing to do
{\"ok\":null}",
        );
        assert!(bad.iter().any(|b| b.contains("`STALE`")), "{bad:?}");
        assert!(bad.iter().any(|b| b.contains("no call to make")), "{bad:?}");
        assert!(bad.iter().any(|b| b.contains("`null`")), "{bad:?}");
        // A call only in the block's footer does not keep rule 2: the way out
        // belongs to the entry.
        assert!(!language_violations(
            "CHANGED: y
  gone.

Full notes: recall(source_id=1)"
        )
        .is_empty());
    }
}
