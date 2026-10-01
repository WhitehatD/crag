//! Tool-call markup that leaked into a note's story.
//!
//! A model writing a `save` call sometimes closes the story argument inside
//! the story itself and keeps going — `…</story>\n<parameter name="project">
//! crag` — so the fields it meant to pass as arguments arrive as the tail of
//! the prose instead. The note would save with no project, the default type
//! and no tags, and the markup would be recalled as if it were part of what
//! happened.
//!
//! [`split`] recognises such a tail and returns the story without it plus the
//! fields it carried; `save` refuses a story with one, naming the fields, so
//! the caller retries with real arguments.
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
