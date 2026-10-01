//! Tool-call markup that leaked into a note's story.
//!
//! A model writing a `save` call sometimes closes the story argument inside
//! the story itself and keeps going — `…</story>\n<parameter name="project">
//! crag` — so the fields it meant to pass as arguments arrive as the tail of
//! the prose instead. The note saves with no project, the default type and
//! no tags, and the markup is recalled as if it were part of what happened.
//!
//! [`split`] recognises such a tail and returns the story without it plus the
//! fields it carried. `save` refuses a story with one (the caller retries
//! with real arguments), and `crag repair` applies the fields to notes saved
//! before that refusal existed.
//!
//! A tail is recognised only at the END of the text: from a closing
//! `</story>` or `</content>`, or from a run of lines that are nothing but
//! argument markup through to the end. Prose that merely discusses markup —
//! a note about this very failure — has text after it and is left alone.

use serde_json::Value;

/// The fields a leaked tail carried. Each is `None` when the tail did not
/// name it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Leaked {
    pub project: Option<String>,
    pub note_type: Option<String>,
    pub tags: Option<String>,
    pub supersedes: Option<i64>,
    /// The `checks` argument, when it was a JSON array.
    pub checks: Option<Vec<Value>>,
}

/// The story with any leaked tail removed, and what the tail carried.
/// `None` when the text has no such tail.
pub fn split(text: &str) -> Option<(String, Leaked)> {
    let start = tail_start(text)?;
    let story = text[..start].trim_end().to_string();
    let tail = &text[start..];
    let mut leaked = Leaked::default();
    for (key, value) in fields(tail) {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key.as_str() {
            "project" => leaked.project = Some(value.to_string()),
            "type" => leaked.note_type = Some(value.to_string()),
            "tags" => leaked.tags = Some(value.to_string()),
            "supersedes" => leaked.supersedes = value.parse().ok(),
            "checks" => {
                leaked.checks = serde_json::from_str::<Value>(value)
                    .ok()
                    .and_then(|v| v.as_array().cloned())
            }
            _ => {}
        }
    }
    Some((story, leaked))
}

/// What repairing one note changed.
#[derive(Debug, Clone, PartialEq)]
pub struct Repaired {
    pub note_id: i64,
    pub project: Option<String>,
    pub note_type: Option<String>,
    pub tags: bool,
    pub superseded: Option<i64>,
    pub checks_attached: usize,
    /// Leaked fields not applied, and why — a stored value that disagrees,
    /// a supersede target that is not an active note, a check that would not
    /// attach.
    pub skipped: Vec<String>,
}

/// Every active note whose story ends in a leaked tail.
pub fn leaked_notes(conn: &rusqlite::Connection) -> anyhow::Result<Vec<(i64, Leaked)>> {
    let mut stmt =
        conn.prepare("SELECT id, content FROM insights WHERE status = 'active' ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, content) = row?;
        if let Some((_, leaked)) = split(&content) {
            out.push((id, leaked));
        }
    }
    Ok(out)
}

/// Apply what a note's leaked tail carried, and strip the tail.
///
/// The tail is what the author passed; the stored columns are what arrived.
/// A stored value is kept wherever it is not the default a missing argument
/// produces: `project` and `tags` are filled only when empty, `type` only when
/// it is the save default `decision`. A supersede is applied when its target
/// is an active note. Leaked checks are attached, which is idempotent: an
/// identical live check is found, not duplicated. Returns `None` when the
/// note has no tail.
pub fn repair_note(
    conn: &rusqlite::Connection,
    note_id: i64,
    device: Option<&str>,
    resolve_root: &dyn Fn(&str) -> Option<std::path::PathBuf>,
) -> anyhow::Result<Option<Repaired>> {
    use rusqlite::params;
    let (content, project, note_type, tags): (String, Option<String>, String, Option<String>) =
        conn.query_row(
            "SELECT content, project, type, tags FROM insights WHERE id = ?1",
            [note_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    let Some((story, leaked)) = split(&content) else {
        return Ok(None);
    };
    let mut out = Repaired {
        note_id,
        project: None,
        note_type: None,
        tags: false,
        superseded: None,
        checks_attached: 0,
        skipped: Vec::new(),
    };

    let project = match (project, leaked.project) {
        (None, Some(p)) => {
            out.project = Some(p.clone());
            Some(p)
        }
        (Some(stored), Some(p)) if stored != p => {
            out.skipped
                .push(format!("project {p:?}: stored as {stored:?}"));
            Some(stored)
        }
        (stored, _) => stored,
    };
    let note_type = match leaked.note_type {
        Some(t) if note_type == "decision" && t != note_type => {
            out.note_type = Some(t.clone());
            t
        }
        Some(t) if t != note_type => {
            out.skipped
                .push(format!("type {t:?}: stored as {note_type:?}"));
            note_type
        }
        _ => note_type,
    };
    let tags = match (tags.filter(|t| !t.trim().is_empty()), leaked.tags) {
        (None, Some(t)) => {
            out.tags = true;
            Some(t)
        }
        (stored, _) => stored,
    };
    conn.execute(
        "UPDATE insights SET content = ?1, project = ?2, type = ?3, tags = ?4, updated_at = ?5
          WHERE id = ?6",
        params![
            story,
            project,
            note_type,
            tags,
            crate::store::record::utcnow_iso(),
            note_id
        ],
    )?;

    if let Some(old) = leaked.supersedes {
        let active: bool = conn
            .query_row(
                "SELECT status = 'active' FROM insights WHERE id = ?1",
                [old],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if active && old != note_id {
            crate::source::supersede(conn, note_id, old)?;
            out.superseded = Some(old);
        } else {
            out.skipped
                .push(format!("supersedes {old}: not an active note"));
        }
    }

    for check in leaked.checks.unwrap_or_default() {
        let draft = serde_json::from_value::<LeakedCheck>(check)
            .map_err(anyhow::Error::from)
            .and_then(LeakedCheck::draft);
        match draft
            .and_then(|d| crate::recall::attach(conn, note_id, &d, device, resolve_root, None))
        {
            Ok(_) => out.checks_attached += 1,
            Err(e) => out.skipped.push(format!("check: {e}")),
        }
    }
    Ok(Some(out))
}

#[derive(serde::Deserialize)]
struct LeakedCheck {
    claim: String,
    kind: String,
    spec: Value,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    reads: Vec<String>,
}

impl LeakedCheck {
    fn draft(self) -> anyhow::Result<crate::recall::CheckDraft> {
        let kind = crate::Kind::parse(&self.kind)
            .ok_or_else(|| anyhow::anyhow!("unknown kind {:?}", self.kind))?;
        Ok(crate::recall::CheckDraft {
            claim: self.claim,
            kind,
            spec: crate::spec::Spec(self.spec),
            label: self.label,
            reads: self.reads,
        })
    }
}

/// Where a leaked tail begins, if the text ends in one.
fn tail_start(text: &str) -> Option<usize> {
    for closer in ["</story>", "</content>"] {
        if let Some(at) = text.rfind(closer) {
            if is_markup(&text[at + closer.len()..]) {
                return Some(at);
            }
        }
    }
    // No closing tag: a run of markup-only lines through to the end.
    let mut start = None;
    let mut offset = text.len();
    for line in text.lines().rev() {
        let line_start = text[..offset].rfind(line).unwrap_or(0);
        if line.trim().is_empty() {
            offset = line_start;
            continue;
        }
        if !is_markup_line(line) {
            break;
        }
        start = Some(line_start);
        offset = line_start;
    }
    start
}

/// Whether `rest` holds nothing but argument markup and whitespace.
fn is_markup(rest: &str) -> bool {
    let mut open_value = false;
    for line in rest.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if is_markup_line(t) {
            // `<parameter name="k">value` may carry its value on following
            // lines until the next markup line.
            open_value = t.starts_with("<parameter name=") && !t.ends_with("</parameter>");
            continue;
        }
        if !open_value {
            return false;
        }
    }
    true
}

/// The argument names a leaked tail carries — `save`'s own, plus the wrapper
/// a tool call closes with. An ordinary tag at the end of a story (`<br>`,
/// `</details>`, `<kbd>C</kbd>`) is prose, not a leaked argument.
const ARGUMENTS: [&str; 10] = [
    "project",
    "type",
    "tags",
    "supersedes",
    "checks",
    "story",
    "content",
    "source_file",
    "parameter",
    "invoke",
];

fn is_markup_line(line: &str) -> bool {
    let t = line.trim();
    if t.starts_with("<parameter name=\"") {
        return true;
    }
    let Some(rest) = t.strip_prefix('<') else {
        return false;
    };
    let Some(end) = rest.find('>') else {
        return false;
    };
    ARGUMENTS.contains(&rest[..end].trim_start_matches('/'))
}

/// `(key, value)` pairs from a tail, in order.
fn fields(tail: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in tail.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("<parameter name=\"") {
            if let Some((key, value)) = rest.split_once("\">") {
                let value = value.strip_suffix("</parameter>").unwrap_or(value);
                out.push((key.to_string(), value.to_string()));
                continue;
            }
        }
        if let Some(rest) = t.strip_prefix('<') {
            if let Some((key, value)) = rest.split_once('>') {
                if key.starts_with('/') || key.is_empty() {
                    continue;
                }
                let close = format!("</{key}>");
                let value = value.strip_suffix(close.as_str()).unwrap_or(value);
                out.push((key.to_string(), value.to_string()));
                continue;
            }
        }
        // A continuation line of the previous value.
        if let Some((_, value)) = out.last_mut() {
            if !t.is_empty() {
                value.push('\n');
                value.push_str(t);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_story_followed_by_parameters_is_split() {
        let text = "the daemon binds loopback.</story>\n<parameter name=\"project\">crag";
        let (story, leaked) = split(text).unwrap();
        assert_eq!(story, "the daemon binds loopback.");
        assert_eq!(leaked.project.as_deref(), Some("crag"));
    }

    #[test]
    fn element_style_fields_are_all_read() {
        let text = "prose\n</story>\n<project>crag</project>\n<tags>a,b</tags>\n\
                    <type>architecture</type>\n<supersedes>5049</supersedes>\n</invoke>\n";
        let (story, leaked) = split(text).unwrap();
        assert_eq!(story, "prose");
        assert_eq!(
            leaked,
            Leaked {
                project: Some("crag".into()),
                note_type: Some("architecture".into()),
                tags: Some("a,b".into()),
                supersedes: Some(5049),
                checks: None,
            }
        );
    }

    #[test]
    fn a_content_closer_with_nothing_after_it_is_still_a_tail() {
        let (story, leaked) = split("prose\n</content>\n").unwrap();
        assert_eq!(story, "prose");
        assert_eq!(leaked, Leaked::default());
    }

    #[test]
    fn a_bare_parameter_line_at_the_end_is_a_tail() {
        let (story, leaked) =
            split("prose ends here\n<parameter name=\"project\">metrichost").unwrap();
        assert_eq!(story, "prose ends here");
        assert_eq!(leaked.project.as_deref(), Some("metrichost"));
    }

    #[test]
    fn leaked_checks_are_parsed_as_json() {
        let text = "prose</story>\n<checks>[{\"claim\": \"x\", \"kind\": \"path\", \"spec\": {\"path\": \"a\"}}]";
        let (_, leaked) = split(text).unwrap();
        assert_eq!(leaked.checks.unwrap()[0]["kind"], "path");
    }

    #[test]
    fn prose_that_discusses_markup_is_left_alone() {
        let text = "the call put `<parameter name=\"problems\">` inside the text, \
                    and the second attempt did the same.\n\nSo the fix is a guard.";
        assert!(split(text).is_none());
        let mid = "notes:\n<parameter name=\"problems\">\nthen more prose after it";
        assert!(split(mid).is_none());
    }

    fn ledger() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    /// Insert a note directly, as a ledger written before `save` refused
    /// leaked markup would hold it.
    fn raw_note(
        conn: &rusqlite::Connection,
        content: &str,
        project: Option<&str>,
        ty: &str,
    ) -> i64 {
        conn.execute(
            "INSERT INTO insights (project, type, content, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'active', 'now', 'now')",
            rusqlite::params![project, ty, content],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn repair_strips_the_tail_and_fills_only_what_arrived_empty() {
        let conn = ledger();
        let old = raw_note(&conn, "the earlier session", Some("crag"), "decision");
        let id = raw_note(
            &conn,
            &format!(
                "prose\n</story>\n<project>crag</project>\n<tags>a,b</tags>\n\
                 <type>architecture</type>\n<supersedes>{old}</supersedes>\n</invoke>\n"
            ),
            None,
            "decision",
        );
        let r = repair_note(&conn, id, None, &|_| None).unwrap().unwrap();
        assert_eq!(r.project.as_deref(), Some("crag"));
        assert_eq!(r.note_type.as_deref(), Some("architecture"));
        assert!(r.tags);
        assert_eq!(r.superseded, Some(old));
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);

        let (content, project, ty): (String, String, String) = conn
            .query_row(
                "SELECT content, project, type FROM insights WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (content.as_str(), project.as_str(), ty.as_str()),
            ("prose", "crag", "architecture")
        );
        let status: String = conn
            .query_row("SELECT status FROM insights WHERE id = ?1", [old], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "superseded");
        assert!(
            repair_note(&conn, id, None, &|_| None).unwrap().is_none(),
            "idempotent"
        );
    }

    #[test]
    fn repair_keeps_a_stored_value_that_is_not_a_default() {
        let conn = ledger();
        let id = raw_note(
            &conn,
            "prose</content>\n<parameter name=\"type\">architecture",
            Some("leyoda-dev"),
            "gotcha",
        );
        let r = repair_note(&conn, id, None, &|_| None).unwrap().unwrap();
        assert_eq!(r.note_type, None);
        assert_eq!(r.skipped.len(), 1, "{:?}", r.skipped);
        let ty: String = conn
            .query_row("SELECT type FROM insights WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(ty, "gotcha");
    }

    #[test]
    fn repair_attaches_leaked_checks() {
        let conn = ledger();
        let id = raw_note(
            &conn,
            "prose</story>\n<checks>[{\"claim\": \"README exists\", \"kind\": \"path\", \
             \"spec\": {\"path\": \"/tmp/README.md\"}}]",
            Some("crag"),
            "reference",
        );
        let r = repair_note(&conn, id, Some("dev"), &|_| None)
            .unwrap()
            .unwrap();
        assert_eq!(r.checks_attached, 1, "{:?}", r.skipped);
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM checks WHERE insight_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn repaired_prose_is_what_search_finds() {
        let conn = ledger();
        let id = raw_note(
            &conn,
            "loopback daemon</story>\n<parameter name=\"project\">crag",
            None,
            "decision",
        );
        repair_note(&conn, id, None, &|_| None).unwrap();
        let hits: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM insights_fts WHERE insights_fts MATCH 'parameter'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 0, "the markup is gone from the index too");
    }

    #[test]
    fn a_story_ending_in_an_ordinary_tag_is_prose() {
        for story in [
            "the fix is below
<details>
long log
</details>",
            "press it twice<br>",
            "then press <kbd>ctrl</kbd>+C",
            "run <code>cargo test</code>",
            "the handler fires on
<event>",
        ] {
            assert!(split(story).is_none(), "{story:?}");
        }
    }

    #[test]
    fn a_clean_story_has_no_tail() {
        assert!(split("an ordinary story about a daemon.").is_none());
        assert!(split("ends with a tag-like word <b>bold</b> and more").is_none());
    }
}
