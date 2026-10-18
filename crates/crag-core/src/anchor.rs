//! Whether a statement names what its check reads.
//!
//! crag says what it saw "in the statement's own terms": `CHANGED` means
//! what the statement names is no longer as it says, `HOLDS` that it is.
//! Both are true only when the statement names the thing the check reads.
//! A check on `daemon.rs` containing `deliver_checks` under the statement
//! "refresh-on-delivery is wired" reads something the statement never
//! mentions, and a change to it is not a change to anything the statement
//! says. So the anchor is decided here, mechanically, and
//! [`crate::fact::Fact::of`] makes an unanchored check `UNKNOWN` whatever it
//! read: no surface can state a fact about a statement from a check whose
//! target the statement does not name.
//!
//! An anchor is named when it appears in the statement's text (the check's
//! claim, or the sentence it was proposed on), compared without case,
//! without the quoting and backticks prose wraps names in, and with every
//! run of whitespace one space. Kinds whose claim IS the reading (`session`,
//! a rule about what the agent did; `judged`, the agent's own answer) are
//! always anchored.

use crate::spec::{Kind, MatchMode, Spec};

/// The shortest literal a regex pattern is anchored by.
const MIN_LITERAL: usize = 4;

/// The names a statement may use for what `kind`/`spec` reads, longest
/// first. Empty for the kinds that are always anchored.
pub fn candidates(kind: Kind, spec: &Spec) -> Vec<String> {
    let field = |k: &str| spec.non_empty(k).map(str::to_string);
    let mut out: Vec<String> = match kind {
        Kind::Session | Kind::Judged => return Vec::new(),
        Kind::Path => path_names(field("path").as_deref()),
        Kind::FileContains => match spec.match_mode() {
            MatchMode::Regex => literals(field("pattern").as_deref().unwrap_or_default()),
            _ => field("pattern").into_iter().collect(),
        },
        Kind::ConfigKey => {
            let key = field("key").unwrap_or_default();
            let mut names = vec![key.clone()];
            if let Some(leaf) = key.rsplit('.').next().filter(|l| *l != key) {
                names.push(leaf.to_string());
            }
            names
        }
        Kind::Port => spec
            .0
            .get("port")
            .map(|p| p.to_string().trim_matches('"').to_string())
            .into_iter()
            .collect(),
        Kind::Http => {
            let url = field("url").unwrap_or_default();
            let mut names = vec![url.trim_end_matches('/').to_string()];
            if let Ok(u) = url::Url::parse(&url) {
                if let Some(host) = u.host_str() {
                    let path = u.path().trim_end_matches('/');
                    names.push(format!("{host}{path}"));
                    names.push(host.to_string());
                }
            }
            names
        }
        Kind::GitHistory => {
            let mut names = path_names(field("path").as_deref());
            names.extend(field("rev"));
            names
        }
    };
    out.retain(|n| !normal(n).is_empty());
    out.sort_by_key(|n| std::cmp::Reverse(n.len()));
    out.dedup();
    out
}

/// The anchor `texts` name for `kind`/`spec`: the first candidate found in
/// any of them. `Some("")` for a kind that is always anchored; `None` when
/// no text names what the check reads.
pub fn named(kind: Kind, spec: &Spec, texts: &[&str]) -> Option<String> {
    let names = candidates(kind, spec);
    if matches!(kind, Kind::Session | Kind::Judged) {
        return Some(String::new());
    }
    let haystacks: Vec<String> = texts.iter().map(|t| normal(t)).collect();
    names.into_iter().find(|n| {
        let n = normal(n);
        haystacks.iter().any(|h| contains_word(h, &n))
    })
}

/// Whether `texts` name what `kind`/`spec` reads.
pub fn is_named(kind: Kind, spec: &Spec, texts: &[&str]) -> bool {
    named(kind, spec, texts).is_some()
}

/// Why a check is refused for reading what its statement does not name, with
/// the way in: the names it could use.
pub fn refusal(kind: Kind, spec: &Spec) -> String {
    let names = candidates(kind, spec);
    let read = crate::spec::read_of(kind, spec);
    match names.first() {
        Some(name) => format!(
            "unanchored: the check reads {read}, and its claim does not name it. A change \
             to something the statement never mentions is not a change to what it says. \
             Name it in the claim (for example \"... {name} ...\"), or check what the \
             statement does name"
        ),
        None => format!("unanchored: the check reads {read}, which nothing in its claim names"),
    }
}

/// `p`, and its last segment when it has more than one.
fn path_names(p: Option<&str>) -> Vec<String> {
    let Some(p) = p else { return Vec::new() };
    let p = p.replace('\\', "/");
    let p = p.trim_start_matches("./").trim_end_matches('/').to_string();
    let mut names = vec![p.clone()];
    if let Some(last) = p.rsplit('/').next().filter(|l| *l != p) {
        names.push(last.to_string());
    }
    names
}

/// The literal runs of a regex at least [`MIN_LITERAL`] long: the words a
/// statement can name it by.
fn literals(pattern: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut run = String::new();
    let mut escaped = false;
    for c in pattern.chars() {
        let literal = if escaped {
            escaped = false;
            !c.is_ascii_alphanumeric()
        } else if c == '\\' {
            escaped = true;
            false
        } else {
            c.is_alphanumeric()
                || matches!(c, '_' | '-' | ':' | '/' | '.' | ' ') && !matches!(c, '.')
        };
        if literal {
            run.push(c);
        } else {
            if run.trim().chars().count() >= MIN_LITERAL {
                out.push(run.trim().to_string());
            }
            run.clear();
        }
    }
    if run.trim().chars().count() >= MIN_LITERAL {
        out.push(run.trim().to_string());
    }
    out
}

/// `text` as names are compared: lower case, the quotes and backticks prose
/// wraps names in removed, path separators one way, whitespace runs one
/// space.
fn normal(text: &str) -> String {
    let stripped: String = text
        .chars()
        .map(|c| match c {
            '`' | '"' | '\'' | '\u{201c}' | '\u{201d}' | '\u{2018}' | '\u{2019}' => ' ',
            '\\' => '/',
            c => c,
        })
        .collect();
    stripped
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether `needle` occurs in `hay` not glued to a longer word: `8786` is
/// not named by `87860`, `port` not by `export`.
fn contains_word(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let wordy = |c: char| c.is_alphanumeric() || c == '_';
    let first_wordy = needle.chars().next().is_some_and(wordy);
    let last_wordy = needle.chars().last().is_some_and(wordy);
    let mut start = 0;
    while let Some(i) = hay[start..].find(needle) {
        let at = start + i;
        let before = hay[..at].chars().last();
        let after = hay[at + needle.len()..].chars().next();
        let left_ok = !first_wordy || before.is_none_or(|c| !wordy(c));
        let right_ok = !last_wordy || after.is_none_or(|c| !wordy(c));
        if left_ok && right_ok {
            return true;
        }
        start = at + needle.len().max(1);
        while start < hay.len() && !hay.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }

    #[test]
    fn the_false_alarm_of_2026_10_18_is_anchored_only_where_the_claim_names_the_function() {
        let s = spec(serde_json::json!({
            "path": "crates/crag/src/daemon.rs", "pattern": "crag_core::deliver_checks"
        }));
        assert!(is_named(
            Kind::FileContains,
            &s,
            &["Is refresh-on-delivery still wired: does the recall call `crag_core::deliver_checks`?"]
        ));
        assert!(!is_named(
            Kind::FileContains,
            &s,
            &["refresh-on-delivery is wired"]
        ));
    }

    #[test]
    fn a_path_is_named_by_itself_or_its_file_name() {
        let s = spec(serde_json::json!({ "path": "./config/settings.toml" }));
        assert!(is_named(
            Kind::Path,
            &s,
            &["Config lives in config/settings.toml."]
        ));
        assert!(is_named(
            Kind::Path,
            &s,
            &["Config lives in `settings.toml`."]
        ));
        assert!(!is_named(
            Kind::Path,
            &s,
            &["Config lives in the config folder."]
        ));
        let dir = spec(serde_json::json!({ "path": "pages/api/" }));
        assert!(is_named(Kind::Path, &dir, &["never create pages/api"]));
    }

    #[test]
    fn a_name_glued_to_a_longer_word_is_not_named() {
        let port = spec(serde_json::json!({ "port": 8786 }));
        assert!(is_named(
            Kind::Port,
            &port,
            &["The daemon listens on 8786."]
        ));
        assert!(!is_named(
            Kind::Port,
            &port,
            &["The daemon listens on 87860."]
        ));
        let key = spec(serde_json::json!({ "path": "a.toml", "key": "server.port" }));
        assert!(is_named(Kind::ConfigKey, &key, &["server.port is 8786"]));
        assert!(is_named(Kind::ConfigKey, &key, &["the port is 8786"]));
        assert!(!is_named(Kind::ConfigKey, &key, &["we export it"]));
    }

    #[test]
    fn case_quotes_and_whitespace_do_not_unname_a_name() {
        let s = spec(serde_json::json!({ "path": "x.rs", "pattern": "fn  Deliver" }));
        assert!(is_named(
            Kind::FileContains,
            &s,
            &["the \"fn deliver\" line"]
        ));
    }

    #[test]
    fn a_regex_is_named_by_one_of_its_literal_runs() {
        let s = spec(serde_json::json!({
            "path": "x.rs", "pattern": "timeout_ms\\s*=\\s*8000", "mode": "regex"
        }));
        assert!(is_named(
            Kind::FileContains,
            &s,
            &["the hook sets timeout_ms to 8000"]
        ));
        assert!(!is_named(
            Kind::FileContains,
            &s,
            &["the hook has a timeout"]
        ));
    }

    #[test]
    fn a_url_is_named_by_itself_or_its_host() {
        let s = spec(serde_json::json!({ "url": "https://docs.example.com/api/" }));
        assert!(is_named(
            Kind::Http,
            &s,
            &["the docs live at docs.example.com/api"]
        ));
        assert!(is_named(Kind::Http, &s, &["docs.example.com answers"]));
        assert!(!is_named(Kind::Http, &s, &["the docs site answers"]));
    }

    #[test]
    fn a_rule_about_the_agent_or_an_answer_is_always_anchored() {
        let s = spec(serde_json::json!({}));
        assert!(is_named(Kind::Session, &s, &[""]));
        assert!(is_named(Kind::Judged, &s, &[""]));
    }

    #[test]
    fn the_refusal_names_what_the_check_reads_and_how_to_name_it() {
        let s = spec(serde_json::json!({ "path": "crates/x.rs", "pattern": "fn main" }));
        let why = refusal(Kind::FileContains, &s);
        assert!(
            why.starts_with("unanchored: the check reads file_contains crates/x.rs"),
            "{why}"
        );
        assert!(why.contains("\"... fn main ...\""), "{why}");
    }
}
