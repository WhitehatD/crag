//! Reading a value out of a configuration document.
//!
//! A parser is only ever asked to READ. The format comes from the extension,
//! the key is a dotted path, and the answer is whatever was at that address —
//! rendered as text, because a reply is text that a human reads in a diff.

use serde_json::Value;

/// A document is a JSON value regardless of the format it was written in:
/// every supported format maps onto object / array / scalar, and the dotted
/// key walk only needs those three.
pub type Document = Value;

pub enum Loaded {
    Ok {
        doc: Document,
        truncated: bool,
    },
    /// The file is there but no representation of it could be obtained.
    ParseFailed(String),
    Unsupported(String),
}

/// Format from the extension.
///
/// `.toml` deliberately reads the WHOLE file with no cap: a TOML parser needs a
/// complete document to parse at all, so an unbounded correct read beats a
/// capped one that guarantees a parse failure. Every line-based format goes
/// through the same cap and truncation flag `file_contains` uses, because those
/// formats can produce a plausible-looking PARTIAL document under truncation
/// rather than a clean parse error — and a partial document can prove a key is
/// present but never that it is absent.
pub fn load(path: &std::path::Path, text: &str, truncated: bool) -> Loaded {
    let suffix = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();

    match suffix.as_str() {
        "json" => match serde_json::from_str(text) {
            Ok(doc) => Loaded::Ok { doc, truncated },
            Err(e) => Loaded::ParseFailed(format!("parse failed: {e}")),
        },
        "toml" => match toml::from_str::<Value>(text) {
            // The whole file was handed in, so a TOML document is never
            // truncated by construction.
            Ok(doc) => Loaded::Ok {
                doc,
                truncated: false,
            },
            Err(e) => Loaded::ParseFailed(format!("parse failed: {e}")),
        },
        "ini" | "cfg" | "conf" | "properties" => Loaded::Ok {
            doc: parse_ini(text),
            truncated,
        },
        "yaml" | "yml" => Loaded::Ok {
            doc: parse_yaml_flat(text),
            truncated,
        },
        _ if suffix == "env" || name.starts_with(".env") => Loaded::Ok {
            doc: parse_env(text),
            truncated,
        },
        _ => Loaded::Unsupported(format!(
            "unsupported config format '{}'",
            if suffix.is_empty() { name } else { suffix }
        )),
    }
}

/// `key = value` lines, grouped under `[section]` headers where there are any.
///
/// Keys before the first header — or in a file with no headers at all — live
/// at the top level. A Java `.properties` file has no sections by definition,
/// and a parser that demands one either refuses the file (no representation
/// obtained) or, worse, drops every key and then reports the key as absent.
/// Both were measured against real Spring `application.properties` files;
/// the second is a false absence, which is the one thing a reader must never
/// produce.
fn parse_ini(text: &str) -> Value {
    let mut doc = serde_json::Map::new();
    let mut section: Option<String> = None;
    let mut current = serde_json::Map::new();

    let flush = |section: &Option<String>,
                 current: &mut serde_json::Map<String, Value>,
                 doc: &mut serde_json::Map<String, Value>| {
        let entries = std::mem::take(current);
        match section {
            Some(name) => {
                doc.insert(name.clone(), Value::Object(entries));
            }
            None => doc.extend(entries),
        }
    };

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            flush(&section, &mut current, &mut doc);
            section = Some(line[1..line.len() - 1].trim().to_string());
            continue;
        }
        // `.properties` also allows `key: value` and `key value`; `=` is by
        // far the common form and the one every check in the ledger uses.
        if let Some((k, v)) = line.split_once('=') {
            current.insert(k.trim().to_string(), Value::String(v.trim().to_string()));
        }
    }
    flush(&section, &mut current, &mut doc);
    Value::Object(doc)
}

/// `KEY=value`, quotes stripped, comments and blanks skipped.
fn parse_env(text: &str) -> Value {
    let mut doc = serde_json::Map::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim().trim_matches(['\'', '"']);
            doc.insert(k.trim().to_string(), Value::String(v.to_string()));
        }
    }
    Value::Object(doc)
}

/// A flat, line-scoped scan — NOT a YAML parser.
///
/// No YAML parser ships with the engine and adding one to read a key is not
/// worth the dependency. This answers the overwhelmingly common "does key X say
/// Y" without pretending to understand anchors, merges or nesting. First
/// occurrence of a key wins, and a key with an empty value is skipped because
/// that is how a nesting header looks.
fn parse_yaml_flat(text: &str) -> Value {
    let mut doc = serde_json::Map::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let k = k.trim();
        if k.is_empty()
            || !k
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
        {
            continue;
        }
        let v = v.trim().trim_matches(['\'', '"']);
        if v.is_empty() {
            continue;
        }
        doc.entry(k.to_string())
            .or_insert_with(|| Value::String(v.to_string()));
    }
    Value::Object(doc)
}

/// Look up a key, literally first and then as a dotted path.
///
/// A dot means two different things depending on the format it was written in.
/// In JSON or TOML `a.b` is a path into nested objects. In a `.properties` or
/// `.env` file the namespace is FLAT and `spring.jpa.hibernate.ddl-auto` is one
/// key with dots in its name — there is nothing to descend into. Trying the
/// whole string as a literal key first costs one lookup and makes the same
/// question work in both, without the check having to declare which kind of dot
/// it meant.
pub fn dig<'a>(doc: &'a Document, key: &str) -> Option<&'a Value> {
    if let Value::Object(map) = doc {
        if let Some(hit) = map.get(key) {
            return Some(hit);
        }
    }
    let mut cur = doc;
    for part in key.split('.') {
        cur = match cur {
            Value::Object(map) => map.get(part)?,
            Value::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Render a value as the reply text.
///
/// This deliberately reproduces Python's rendering — `True` not `true`, `None`
/// not `null`, `, ` and `: ` separators with sorted keys for a container.
/// Those spellings are already the stored reply for every config_key check in
/// the ledger. Changing a rendering convention is a deliberate act with its own
/// one-time cost; it is not something a rewrite gets to do as a side effect.
pub fn render(value: &Value) -> String {
    match value {
        Value::Object(_) | Value::Array(_) => {
            let mut out = String::new();
            write_container(value, &mut out);
            out
        }
        _ => render_scalar(value),
    }
}

fn render_scalar(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) => render_number(n),
        _ => value.to_string(),
    }
}

/// A float keeps its decimal point (`1.0`, not `1`) — that is what `str()` on a
/// Python float produces, and TOML/JSON both distinguish the two.
fn render_number(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    match n.as_f64() {
        Some(f) if f.fract() == 0.0 && f.is_finite() => format!("{f:.1}"),
        Some(f) => f.to_string(),
        None => n.to_string(),
    }
}

fn write_container(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json_string(k, out);
                out.push_str(": ");
                write_container(&map[*k], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_container(item, out);
            }
            out.push(']');
        }
        Value::String(s) => write_json_string(s, out),
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&render_number(n)),
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_dotted_path_walks_objects_and_arrays() {
        let doc = json!({"a": {"b": [10, {"c": "x"}]}});
        assert_eq!(dig(&doc, "a.b.0"), Some(&json!(10)));
        assert_eq!(dig(&doc, "a.b.1.c"), Some(&json!("x")));
        assert_eq!(dig(&doc, "a.b.9"), None);
        assert_eq!(dig(&doc, "a.nope"), None);
        // Walking THROUGH a scalar is not found, never a panic.
        assert_eq!(dig(&doc, "a.b.0.deeper"), None);
    }

    #[test]
    fn scalars_render_the_way_the_stored_replies_already_read() {
        assert_eq!(render(&json!(true)), "True");
        assert_eq!(render(&json!(false)), "False");
        assert_eq!(render(&json!(null)), "None");
        assert_eq!(render(&json!("plain")), "plain");
        assert_eq!(render(&json!(42)), "42");
        assert_eq!(render(&json!(1.5)), "1.5");
        assert_eq!(render(&json!(1.0)), "1.0");
    }

    #[test]
    fn containers_render_sorted_with_spaced_separators() {
        assert_eq!(render(&json!({"b": 1, "a": 2})), r#"{"a": 2, "b": 1}"#);
        assert_eq!(render(&json!([1, "x", true])), r#"[1, "x", true]"#);
        // Inside a container the JSON spellings apply, not the scalar ones —
        // exactly as json.dumps does it.
        assert_eq!(render(&json!({"k": true})), r#"{"k": true}"#);
        assert_eq!(render(&json!({"k": null})), r#"{"k": null}"#);
    }

    #[test]
    fn ini_sections_become_nested_maps() {
        let doc = parse_ini("[a]\nx = 1\n; comment\n[b]\ny = two\n");
        assert_eq!(dig(&doc, "a.x"), Some(&json!("1")));
        assert_eq!(dig(&doc, "b.y"), Some(&json!("two")));
    }

    #[test]
    fn a_properties_file_with_no_sections_keeps_its_keys_at_the_top_level() {
        // Real Spring shape. A parser that requires a section header reports
        // this key as absent, which is a FALSE ABSENCE — the file was read
        // fine and the key is right there.
        let doc = parse_ini(
            "spring.application.name=leyoda-backend\nspring.test.context.cache.max-size=10\n",
        );
        assert_eq!(
            dig(&doc, "spring.application.name"),
            Some(&json!("leyoda-backend"))
        );
        assert_eq!(
            dig(&doc, "spring.test.context.cache.max-size"),
            Some(&json!("10"))
        );
    }

    #[test]
    fn a_literal_key_wins_over_the_same_string_read_as_a_path() {
        // Both readings are present. The flat one is what the file actually
        // declares, so it answers; the nested one would be a coincidence.
        let doc = json!({"a.b": "flat", "a": {"b": "nested"}});
        assert_eq!(dig(&doc, "a.b"), Some(&json!("flat")));
        // With no literal key, the path reading still works.
        let nested = json!({"a": {"b": "nested"}});
        assert_eq!(dig(&nested, "a.b"), Some(&json!("nested")));
    }

    #[test]
    fn keys_before_the_first_header_are_not_lost() {
        let doc = parse_ini("bare = yes\n[s]\nin_section = 1\n");
        assert_eq!(doc.get("bare"), Some(&json!("yes")));
        assert_eq!(dig(&doc, "s.in_section"), Some(&json!("1")));
    }

    #[test]
    fn env_strips_quotes_and_skips_comments() {
        let doc = parse_env("# c\nA='one'\nB=\"two\"\nBAD\nC = three \n");
        assert_eq!(dig(&doc, "A"), Some(&json!("one")));
        assert_eq!(dig(&doc, "B"), Some(&json!("two")));
        assert_eq!(dig(&doc, "C"), Some(&json!("three")));
        assert_eq!(dig(&doc, "BAD"), None);
    }

    #[test]
    fn the_yaml_scan_takes_the_first_value_and_skips_nesting_headers() {
        let doc = parse_yaml_flat("parent:\n  child: yes\nkey: first\nkey: second\n");
        // A header with no value is not a key.
        assert_eq!(dig(&doc, "parent"), None);
        assert_eq!(dig(&doc, "child"), Some(&json!("yes")));
        // First occurrence wins.
        assert_eq!(dig(&doc, "key"), Some(&json!("first")));
    }

    #[test]
    fn an_unsupported_extension_is_named_not_guessed() {
        let p = std::path::Path::new("thing.xyz");
        assert!(matches!(load(p, "", false), Loaded::Unsupported(_)));
    }
}
