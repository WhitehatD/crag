//! What a statement names: its anchors, found in its own text.
//!
//! An anchor is a span of the statement that names a thing in the world: a
//! path, a URL or host, a port, a command, a config key and its value, an env
//! name, a code identifier, a quoted literal, a version, a commit, a date, a
//! number. They are found mechanically, from the text alone, so the same text
//! always has the same anchors and an agent cannot add one by paraphrasing.
//!
//! A check is admitted only when what it reads is one of its statement's
//! anchors ([`admits`]): its path, pattern, key, port or URL equals an anchor,
//! or is the file an anchored path ends in. Everything of the statement no
//! anchor accounts for is its residue ([`residue`]): the words no check can
//! read, quoted verbatim as the gap. So what a check covers is computed, never
//! declared.

use crate::spec::{Kind, MatchMode, Spec};

/// The shape of thing an anchor names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorKind {
    Path,
    Url,
    Host,
    Port,
    /// `npm run x`, `make x`, `cargo x`, any backticked command line.
    Command,
    /// `key = value` or `key: value`: the key; its value is a separate anchor.
    Key,
    Env,
    Identifier,
    /// A backticked or quoted literal that is none of the above.
    Literal,
    Version,
    Commit,
    Date,
    Number,
}

impl AnchorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Url => "url",
            Self::Host => "host",
            Self::Port => "port",
            Self::Command => "command",
            Self::Key => "key",
            Self::Env => "env",
            Self::Identifier => "identifier",
            Self::Literal => "literal",
            Self::Version => "version",
            Self::Commit => "commit",
            Self::Date => "date",
            Self::Number => "number",
        }
    }
}

/// One anchor: where it is in the statement and what it names.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Anchor {
    /// Byte range in the statement text.
    pub start: usize,
    pub end: usize,
    pub kind: AnchorKind,
    /// What it names, as written, without the backticks or quotes around it.
    pub value: String,
}

/// File extensions a word is read as a path for.
const PATH_EXTENSIONS: &[&str] = &[
    "md", "ts", "tsx", "js", "jsx", "mjs", "cjs", "rs", "py", "go", "java", "kt", "rb", "php",
    "cs", "c", "h", "cpp", "hpp", "swift", "toml", "json", "jsonl", "yaml", "yml", "lock", "sh",
    "ps1", "bat", "sql", "css", "scss", "html", "vue", "svelte", "env", "ini", "cfg", "txt", "xml",
    "gradle", "db", "log", "exe", "dll", "proto", "graphql", "tf", "lua", "zig", "ex", "exs",
    "dart", "scala", "csv", "pdf", "png", "svg", "wasm", "conf", "service", "plist",
];

/// The last labels a word is read as a host for.
const TLDS: &[&str] = &[
    "com",
    "org",
    "net",
    "io",
    "dev",
    "eu",
    "sh",
    "ai",
    "app",
    "co",
    "uk",
    "de",
    "ro",
    "fr",
    "nl",
    "us",
    "me",
    "cloud",
    "site",
    "tech",
    "xyz",
    "info",
    "biz",
    "gg",
    "so",
    "to",
    "ly",
    "page",
    "run",
    "local",
    "internal",
    "test",
    "localhost",
];

/// Tools whose first word makes a backticked span a command line.
const COMMAND_TOOLS: &[&str] = &[
    "npm",
    "pnpm",
    "yarn",
    "bun",
    "npx",
    "bunx",
    "make",
    "just",
    "cargo",
    "go",
    "python",
    "python3",
    "pip",
    "uv",
    "poetry",
    "pytest",
    "node",
    "deno",
    "docker",
    "kubectl",
    "helm",
    "git",
    "gh",
    "terraform",
    "mvn",
    "gradle",
    "./gradlew",
    "dotnet",
    "rustup",
    "curl",
    "crag",
    "rtk",
    "bash",
    "sh",
    "pwsh",
    "powershell",
    "ssh",
    "rsync",
    "systemctl",
    "brew",
    "apt",
    "winget",
    "scoop",
    "tsc",
    "eslint",
    "prettier",
    "vitest",
    "jest",
    "playwright",
    "ruff",
    "mypy",
    "black",
    "flake8",
    "rspec",
    "bundle",
    "rake",
    "composer",
    "php",
    "mix",
    "swift",
    "xcodebuild",
    "flutter",
    "dart",
];

/// The anchors of `text`, in order, never overlapping.
///
/// Backticked spans are read first and each is one anchor (a command line is
/// one, however many words). Then double-quoted spans. Then, in the prose
/// between them, URLs, hosts, paths, `key = value`, env names, identifiers,
/// versions, commits, dates, ports and numbers, word by word.
pub fn anchors(text: &str) -> Vec<Anchor> {
    let mut out: Vec<Anchor> = Vec::new();
    let mut taken: Vec<(usize, usize)> = Vec::new();

    // 1. Backticked spans.
    let mut i = 0;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i] != b'`' {
            i += 1;
            continue;
        }
        let ticks = bytes[i..].iter().take_while(|b| **b == b'`').count();
        let open_end = i + ticks;
        let fence = &text[i..open_end];
        let Some(rel) = text[open_end..].find(fence) else {
            break;
        };
        let close = open_end + rel;
        let inner = &text[open_end..close];
        let value = inner.trim();
        if !value.is_empty() {
            let lead = inner.len() - inner.trim_start().len();
            let start = open_end + lead;
            out.extend(classify_span(value, start));
        }
        taken.push((i, close + ticks));
        i = close + ticks;
    }

    // 2. Double-quoted spans outside backticks.
    for (open, close) in [('"', '"'), ('\u{201c}', '\u{201d}')] {
        let mut from = 0;
        while let Some(rel) = text[from..].find(open) {
            let at = from + rel;
            let inner_start = at + open.len_utf8();
            if inside(&taken, at) {
                from = inner_start;
                continue;
            }
            let Some(rel_close) = text[inner_start..].find(close) else {
                break;
            };
            let inner_end = inner_start + rel_close;
            let inner = &text[inner_start..inner_end];
            if !inner.trim().is_empty() && !inner.contains('`') && inner.len() <= 200 {
                let lead = inner.len() - inner.trim_start().len();
                let value = inner.trim();
                let kind = classify_word(value).unwrap_or(AnchorKind::Literal);
                out.push(Anchor {
                    start: inner_start + lead,
                    end: inner_start + lead + value.len(),
                    kind,
                    value: value.to_string(),
                });
                taken.push((at, inner_end + close.len_utf8()));
            }
            from = inner_end + close.len_utf8();
        }
    }

    // 2b. Single-quoted spans: a quote not glued to a word on its outer side,
    // so an apostrophe (`isn't`, `crag's`) never opens or closes one.
    let glued = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut from = 0;
    while let Some(rel) = text[from..].find(['\'', '\u{2018}']) {
        let at = from + rel;
        let q = text[at..].chars().next().unwrap_or('\'');
        let close_q = if q == '\'' { '\'' } else { '\u{2019}' };
        let inner_start = at + q.len_utf8();
        from = inner_start;
        if inside(&taken, at) || glued(text[..at].chars().last()) {
            continue;
        }
        let mut end = None;
        let mut search = inner_start;
        while let Some(r) = text[search..].find(close_q) {
            let c = search + r;
            if !glued(text[c + close_q.len_utf8()..].chars().next()) {
                end = Some(c);
                break;
            }
            search = c + close_q.len_utf8();
        }
        let Some(inner_end) = end else { continue };
        let inner = &text[inner_start..inner_end];
        if inner.trim().is_empty()
            || inner != inner.trim()
            || inner.contains('`')
            || inner.len() > 200
            || overlaps(&taken, inner_start, inner_end)
        {
            continue;
        }
        let kind = classify_word(inner).unwrap_or(AnchorKind::Literal);
        out.push(anchor(inner_start, inner_end, kind, inner));
        taken.push((at, inner_end + close_q.len_utf8()));
        from = inner_end + close_q.len_utf8();
    }

    // 3. Words of the prose between.
    let mut words = words_of(text);
    words.retain(|(s, e)| !overlaps(&taken, *s, *e));
    let mut k = 0;
    while k < words.len() {
        let (s, e) = words[k];
        let w = &text[s..e];
        // `key = value` / `key: value`.
        if let Some(n) = key_value(text, &words, k) {
            out.extend(n);
            k += 3;
            continue;
        }
        // `port 8786`, `on :8786`.
        if w.eq_ignore_ascii_case("port") {
            if let Some(&(ns, ne)) = words.get(k + 1).filter(|n| adjacent(text, e, n.0)) {
                let next = &text[ns..ne];
                if is_port(next) {
                    out.push(anchor(ns, ne, AnchorKind::Port, next));
                    k += 2;
                    continue;
                }
            }
        }
        // `npm run x` in prose.
        if matches!(w, "npm" | "pnpm" | "yarn" | "bun") {
            if let (Some(&(rs, re)), Some(&(ns, ne))) = (words.get(k + 1), words.get(k + 2)) {
                if &text[rs..re] == "run" && adjacent(text, e, rs) && adjacent(text, re, ns) {
                    out.push(anchor(s, ne, AnchorKind::Command, &text[s..ne]));
                    k += 3;
                    continue;
                }
            }
        }
        // `KNOWN GAP`: a run of capitalised words is one literal.
        if is_shout(w) {
            let mut last = k;
            while let Some(&(ns, ne)) = words.get(last + 1) {
                if is_shout(&text[ns..ne]) && text[words[last].1..ns].trim().is_empty() {
                    last += 1;
                } else {
                    break;
                }
            }
            let end = words[last].1;
            out.push(anchor(s, end, AnchorKind::Literal, &text[s..end]));
            k = last + 1;
            continue;
        }
        // `api.version=1.44`: a key and its value in one word.
        if let Some((key, value)) = w.split_once('=') {
            if is_key(key) && !value.is_empty() && !value.contains('=') {
                let vs = s + key.len() + 1;
                out.push(anchor(s, s + key.len(), AnchorKind::Key, key));
                out.push(anchor(vs, e, value_kind(value), value));
                k += 1;
                continue;
            }
        }
        if let Some(kind) = classify_word(w) {
            out.push(anchor(s, e, kind, w));
        }
        k += 1;
    }
    out.sort_by_key(|a| a.start);
    out
}

fn anchor(start: usize, end: usize, kind: AnchorKind, value: &str) -> Anchor {
    Anchor {
        start,
        end,
        kind,
        value: value.to_string(),
    }
}

/// Whether two words are neighbours in `text`: only whitespace between them.
/// A name of several words is never stitched across a quoted or backticked
/// span, or across punctuation.
fn adjacent(text: &str, end: usize, start: usize) -> bool {
    start > end && text[end..start].chars().all(char::is_whitespace)
}

fn inside(taken: &[(usize, usize)], at: usize) -> bool {
    taken.iter().any(|(s, e)| at >= *s && at < *e)
}

fn overlaps(taken: &[(usize, usize)], s: usize, e: usize) -> bool {
    taken.iter().any(|(ts, te)| s < *te && e > *ts)
}

/// A backticked span as anchors: one command line, or `key = value` as two,
/// or one word of whatever shape it has, or a literal.
fn classify_span(value: &str, start: usize) -> Vec<Anchor> {
    if !value.chars().any(char::is_alphanumeric) {
        return Vec::new();
    }
    let first = value.split_whitespace().next().unwrap_or_default();
    if value.contains(char::is_whitespace) && COMMAND_TOOLS.contains(&first) {
        return vec![anchor(
            start,
            start + value.len(),
            AnchorKind::Command,
            value,
        )];
    }
    for sep in [" = ", "=", ": "] {
        if let Some((k, v)) = value.split_once(sep) {
            let (k, v) = (k.trim(), v.trim().trim_matches(['"', '\'']));
            if is_key(k) && !v.is_empty() && !v.contains(char::is_whitespace) {
                let ks = start + value.find(k).unwrap_or(0);
                let vs = start + value.rfind(v).unwrap_or(0);
                return vec![
                    anchor(ks, ks + k.len(), AnchorKind::Key, k),
                    anchor(vs, vs + v.len(), value_kind(v), v),
                ];
            }
        }
    }
    let kind = classify_word(value).unwrap_or(if value.contains(char::is_whitespace) {
        AnchorKind::Literal
    } else {
        AnchorKind::Identifier
    });
    vec![anchor(start, start + value.len(), kind, value)]
}

fn value_kind(v: &str) -> AnchorKind {
    classify_word(v).unwrap_or(AnchorKind::Literal)
}

/// `key = value` starting at word `k`, with `=` or a trailing `:` on the key.
fn key_value(text: &str, words: &[(usize, usize)], k: usize) -> Option<Vec<Anchor>> {
    let (ks, ke) = *words.get(k)?;
    let (ss, se) = *words.get(k + 1)?;
    let (vs, ve) = *words.get(k + 2)?;
    if &text[ss..se] != "=" || !adjacent(text, ke, ss) || !adjacent(text, se, vs) {
        return None;
    }
    let key = &text[ks..ke];
    let value = &text[vs..ve];
    if !is_key(key) || !(is_dotted_key(key) || key.contains('_')) {
        return None;
    }
    Some(vec![
        anchor(ks, ke, AnchorKind::Key, key),
        anchor(vs, ve, value_kind(value), value),
    ])
}

/// The words of `text` as byte ranges: runs of non-whitespace with the prose
/// punctuation around them trimmed.
fn words_of(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        if c.is_whitespace() || c == '`' {
            if let Some(s) = start.take() {
                if let Some(r) = trim_word(text, s, i) {
                    out.push(r);
                }
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    out
}

fn trim_word(text: &str, mut s: usize, mut e: usize) -> Option<(usize, usize)> {
    const LEAD: &[char] = &[
        '(', '[', '{', '<', '\'', '"', '\u{201c}', '\u{2018}', '*', '_', '!',
    ];
    const TRAIL: &[char] = &[
        ')', ']', '}', '>', '\'', '"', '\u{201d}', '\u{2019}', ',', ';', '.', ':', '!', '?', '*',
        '_',
    ];
    while s < e {
        let c = text[s..e].chars().next()?;
        if LEAD.contains(&c) {
            s += c.len_utf8();
        } else {
            break;
        }
    }
    while s < e {
        let c = text[s..e].chars().last()?;
        // A trailing `/` is a directory, kept; trailing prose punctuation is
        // not part of a name.
        // `f()` keeps its parentheses: they are balanced inside the word.
        let balanced =
            c == ')' && text[s..e].matches('(').count() >= text[s..e].matches(')').count();
        if TRAIL.contains(&c) && !balanced {
            e -= c.len_utf8();
        } else {
            break;
        }
    }
    (s < e).then_some((s, e))
}

/// The kind of thing one word names, or `None` for a word of prose.
pub fn classify_word(w: &str) -> Option<AnchorKind> {
    if w.is_empty() || w.len() > 300 {
        return None;
    }
    if w.starts_with("http://") || w.starts_with("https://") {
        return Some(AnchorKind::Url);
    }
    if is_date(w) {
        return Some(AnchorKind::Date);
    }
    if is_version(w) {
        return Some(AnchorKind::Version);
    }
    if is_host(w) {
        return Some(AnchorKind::Host);
    }
    if let Some(p) = w.strip_prefix(':') {
        if is_port(p) {
            return Some(AnchorKind::Port);
        }
    }
    if is_path(w) {
        return Some(AnchorKind::Path);
    }
    if is_env(w) {
        return Some(AnchorKind::Env);
    }
    if is_commit(w) {
        return Some(AnchorKind::Commit);
    }
    let hex = w.len() >= 3
        && (w.starts_with("0x") || w.starts_with("0X"))
        && w[2..].chars().all(|c| c.is_ascii_hexdigit());
    if hex || w.len() >= 2 && w.chars().all(|c| c.is_ascii_digit()) {
        return Some(AnchorKind::Number);
    }
    if is_identifier(w) {
        return Some(AnchorKind::Identifier);
    }
    None
}

fn is_port(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 5
        && w.chars().all(|c| c.is_ascii_digit())
        && w.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p))
}

fn is_date(w: &str) -> bool {
    let b = w.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn is_version(w: &str) -> bool {
    let v = w.strip_prefix('v').unwrap_or(w);
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() >= 2
        && parts.len() <= 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

fn is_host(w: &str) -> bool {
    let host = w.split(['/', ':']).next().unwrap_or(w);
    let octets: Vec<&str> = host.split('.').collect();
    if octets.len() == 4
        && octets
            .iter()
            .all(|o| !o.is_empty() && o.len() <= 3 && o.parse::<u8>().is_ok())
    {
        return true;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return w.len() > "localhost".len() || w == host;
    }
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && labels
            .last()
            .is_some_and(|t| TLDS.contains(&t.to_ascii_lowercase().as_str()))
        && !labels[0].chars().all(|c| c.is_ascii_digit())
}

/// Whether a word names a path: relative or absolute, with a directory or a
/// known extension or a leading dot, and no glob, variable or placeholder.
pub fn is_path(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 260
        || s.contains(char::is_whitespace)
        || s.contains("://")
        || s.chars().any(|c| "*?{}[]<>$%|\"'(),;=@!#&".contains(c))
    {
        return false;
    }
    let s = s.trim_start_matches("./").trim_start_matches('~');
    let norm = s.replace('\\', "/");
    let last = norm
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(&norm);
    let has_ext = last.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && PATH_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
    });
    let dotfile = last.starts_with('.')
        && last.len() > 1
        && last[1..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    let segments = norm
        .trim_matches('/')
        .split('/')
        .filter(|p| !p.is_empty())
        .count();
    let dir = norm.contains('/')
        && segments >= 1
        && norm
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | ':' | '~'))
        && norm.chars().any(char::is_alphabetic)
        && !norm.contains("//")
        // `and/or`, `read/write`: two short prose words, not a directory.
        && !(segments == 2 && !norm.ends_with('/') && !has_ext && norm.len() <= 12
            && norm.chars().all(|c| c.is_ascii_lowercase() || c == '/'));
    has_ext || dotfile || dir
}

/// A capitalised word that carries a name, not emphasis: `KNOWN`, `RIM`.
fn is_shout(w: &str) -> bool {
    const EMPHASIS: &[&str] = &["IMPORTANT", "NOTE", "WARNING", "CRITICAL", "TIP", "TODO"];
    w.len() >= 3
        && w.chars().filter(|c| c.is_alphabetic()).count() >= 2
        && w.chars().all(|c| c.is_ascii_uppercase() || c == '-')
        && !EMPHASIS.contains(&w)
        && !GLUE.contains(&w.to_ascii_lowercase().as_str())
}

fn is_env(w: &str) -> bool {
    let w = w.strip_prefix('$').unwrap_or(w);
    w.len() >= 3
        && w.contains('_')
        && w.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && w.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn is_commit(w: &str) -> bool {
    (7..=40).contains(&w.len())
        && w.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        && w.chars().any(|c| c.is_ascii_digit())
        && w.chars().any(|c| c.is_ascii_alphabetic())
}

fn is_dotted_key(w: &str) -> bool {
    let parts: Vec<&str> = w.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
                && p.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
        })
}

fn is_key(w: &str) -> bool {
    !w.is_empty()
        && w.len() <= 120
        && w.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && w.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// A code identifier in prose: `snake_case`, `camelCase`, `a::b`, `a.b()`,
/// `fn()`. A plain word, however long, is prose.
fn is_identifier(w: &str) -> bool {
    let core = w.trim_end_matches("()");
    let called = core.len() != w.len();
    if core.is_empty()
        || !core
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        || !core
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '.' | '-'))
    {
        return false;
    }
    let snake = core.contains('_') && core.chars().any(char::is_alphabetic);
    // `sha256`, `CM6-CM1`, `V137`: letters and digits in one name.
    let mixed = core.chars().any(|c| c.is_ascii_digit())
        && core.chars().filter(|c| c.is_alphabetic()).count() >= 2;
    // `found.titlu.rstrip`: a dotted name that is not a host.
    let dotted = is_dotted_key(core) && !is_host(core);
    let path = core.contains("::");
    let camel = core
        .chars()
        .zip(core.chars().skip(1))
        .any(|(a, b)| a.is_lowercase() && b.is_uppercase());
    called || snake || path || camel || mixed || dotted
}

/// What names a check may be anchored by: [`crate::anchor::candidates`] for
/// the target, plus the value it must equal.
fn targets(kind: Kind, spec: &Spec) -> Vec<String> {
    let mut out = crate::anchor::candidates(kind, spec);
    if let Some(v) = spec.non_empty("equals") {
        out.push(v.to_string());
    }
    if kind == Kind::Port {
        if let Some(p) = spec.0.get("port") {
            out.push(format!(":{}", p.to_string().trim_matches('"')));
        }
    }
    out
}

/// `s` as names are compared: lower case, `\` as `/`, a leading `./`
/// and a trailing `/` dropped, whitespace runs one space.
pub fn norm(s: &str) -> String {
    let s = s.replace('\\', "/");
    let s = s.trim().trim_start_matches("./").trim_end_matches('/');
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether anchor `a` names target `t`.
fn names(a: &Anchor, t: &str) -> bool {
    let (av, tv) = (norm(&a.value), norm(t));
    if av.is_empty() || tv.is_empty() {
        return false;
    }
    if av == tv {
        return true;
    }
    match a.kind {
        // A path anchor names a deeper path it ends: `src/daemon.rs` names
        // `crates/crag/src/daemon.rs`.
        AnchorKind::Path => tv.ends_with(&format!("/{av}")),
        // `127.0.0.1:8786` names the host `127.0.0.1` and the URL on it.
        AnchorKind::Host => {
            av.starts_with(&format!("{tv}:"))
                || av.starts_with(&format!("{tv}/"))
                || tv.contains(&format!("//{av}"))
        }
        // A command names what it runs and a URL its host and path.
        AnchorKind::Command | AnchorKind::Url | AnchorKind::Literal => {
            tv.chars().count() >= MIN_LITERAL && crate::anchor::contains_word(&av, &tv)
        }
        _ => false,
    }
}

/// The shortest text a pattern and a literal anchor are related by.
const MIN_LITERAL: usize = 4;

/// What a check reads, as the names a statement may use for it: its
/// pattern (or a regex's literal runs) for `file_contains`; for a config key
/// the key, its trailing segments joined by a space (`rate-limit
/// trust-proxy`), and its leaf; otherwise
/// [`targets`].
fn read_names(kind: Kind, spec: &Spec) -> Vec<String> {
    match kind {
        Kind::FileContains => match spec.match_mode() {
            MatchMode::Regex => crate::anchor::candidates(kind, spec),
            _ => spec
                .non_empty("pattern")
                .map(str::to_string)
                .into_iter()
                .collect(),
        },
        Kind::ConfigKey => {
            let key = spec.non_empty("key").unwrap_or_default();
            let segs: Vec<&str> = key.split('.').filter(|s| !s.is_empty()).collect();
            let mut out = vec![key.to_string()];
            for from in 0..segs.len().saturating_sub(1) {
                out.push(segs[from..].join(" "));
            }
            // The leaf says which key, as the old rule had it: `port` names
            // `server.port`. Only a statement that says the word admits it.
            if let Some(leaf) = segs.last().filter(|_| segs.len() > 1) {
                out.push(leaf.to_string());
            }
            out.extend(spec.non_empty("equals").map(str::to_string));
            out
        }
        // A rev is a branch or commit name every statement about a branch
        // uses: what a history check reads is its path or its `matches`.
        Kind::GitHistory => {
            let mut out = crate::anchor::candidates(kind, spec);
            // With `matches`, the rev is only where to look (`main`) and
            // what is read is the match; without it, the rev itself (a
            // commit, a tag) is what the check reads, so it anchors.
            if let Some(rev) = spec
                .non_empty("rev")
                .filter(|_| spec.non_empty("matches").is_some())
            {
                out.retain(|n| n != rev);
            }
            out.extend(spec.non_empty("matches").map(str::to_string));
            out
        }
        _ => targets(kind, spec),
    }
}

/// Where `name` is written verbatim in `text`, as a span that can be an
/// anchor: word-bounded (`port` is not in `export`), compared without case or
/// quotes, with something besides glue in it. A plain word the statement
/// says is named by it; how little such a check reads of the statement is
/// what [`coverage`] reports.
fn verbatim(text: &str, name: &str) -> Option<(usize, usize)> {
    let name = name.trim().trim_matches(['"', '\'']).trim();
    let words: Vec<&str> = name.split_whitespace().collect();
    let content = words.iter().any(|w| {
        let w = w.to_lowercase();
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        !w.is_empty() && !GLUE.contains(&w)
    });
    let ok = match words.as_slice() {
        [] => false,
        [one] => {
            one.trim_matches(|c: char| !c.is_alphanumeric())
                .chars()
                .count()
                >= 3
                && content
        }
        _ => content,
    };
    if !ok {
        return None;
    }
    // Compare over a lower-cased copy whose bytes line up with `text`.
    let hay: String = text
        .chars()
        .map(|c| {
            let l: Vec<char> = c.to_lowercase().collect();
            if l.len() == 1 && l[0].len_utf8() == c.len_utf8() {
                l[0]
            } else {
                c
            }
        })
        .collect();
    let needle = words.join(" ").to_lowercase();
    // Whitespace runs in the text match one space in the name.
    let flat: String = hay.split_whitespace().collect::<Vec<_>>().join(" ");
    if !crate::anchor::contains_word(&flat, &needle) {
        return None;
    }
    let mut from = 0;
    while let Some(i) = hay[from..].find(words[0].to_lowercase().as_str()) {
        let s = from + i;
        let mut e = s;
        let mut ok = true;
        for (k, w) in words.iter().enumerate() {
            if k > 0 {
                let gap = hay[e..].len() - hay[e..].trim_start().len();
                if gap == 0 {
                    ok = false;
                    break;
                }
                e += gap;
            }
            let w = w.to_lowercase();
            if !hay[e..].starts_with(&w) {
                ok = false;
                break;
            }
            e += w.len();
        }
        let wordy = |c: char| c.is_alphanumeric() || c == '_';
        let left = !needle.starts_with(wordy) || hay[..s].chars().last().is_none_or(|c| !wordy(c));
        let right = !needle.ends_with(wordy) || hay[e..].chars().next().is_none_or(|c| !wordy(c));
        if ok && left && right {
            return Some((s, e));
        }
        from = s + words[0].len().max(1);
        while from < hay.len() && !hay.is_char_boundary(from) {
            from += 1;
        }
    }
    None
}

/// The anchor that what `kind`/`spec` reads is named by in `text`, by index
/// into `anchors`. An extracted anchor that names it is preferred; otherwise
/// a verbatim span of `text` that names it is added to `anchors` as a
/// literal. `Some(None)` for a kind that is always anchored (a session rule,
/// an agent's answer); `None` when the statement does not name it.
pub fn admit(
    kind: Kind,
    spec: &Spec,
    text: &str,
    anchors: &mut Vec<Anchor>,
) -> Option<Option<usize>> {
    if matches!(kind, Kind::Session | Kind::Judged) {
        return Some(None);
    }
    let names_read = read_names(kind, spec);
    let related = |a: &Anchor| {
        if kind != Kind::FileContains {
            return names_read.iter().any(|t| names(a, t));
        }
        // A pattern is named by an anchor it equals, an anchor it contains
        // (`fn deliver_checks(` by `deliver_checks`), or an anchor that
        // contains it (`"fitNda"` in `home.deal.v.fitNda`).
        // A function named with its call parentheses (`head()`) is the same
        // name as its declaration (`pub fn head(`).
        let av = norm(&a.value);
        let av = av.strip_suffix("()").map_or(av.clone(), str::to_string);
        names_read.iter().any(|r| {
            let r = norm(r.trim_matches(['"', '\'']));
            !r.is_empty()
                && (av == r
                    || av.chars().count() >= MIN_LITERAL && r.contains(&av)
                    || r.chars().count() >= MIN_LITERAL && av.contains(&r))
        })
    };
    if let Some(i) = anchors.iter().position(related) {
        return Some(Some(i));
    }
    for name in &names_read {
        if let Some((s, e)) = verbatim(text, name) {
            anchors.push(anchor(s, e, AnchorKind::Literal, &text[s..e]));
            return Some(Some(anchors.len() - 1));
        }
    }
    None
}

/// Whether `text` names what `kind`/`spec` reads.
pub fn admits(kind: Kind, spec: &Spec, text: &str) -> bool {
    admit(kind, spec, text, &mut anchors(text)).is_some()
}

/// Words that carry no claim of their own: articles, prepositions,
/// auxiliaries, pronouns, conjunctions, and the words that say how an anchor
/// stands (`never`, `must`, `is`), which a check's polarity reads.
const GLUE: &[&str] = &[
    "a",
    "an",
    "the",
    "this",
    "that",
    "these",
    "those",
    "it",
    "its",
    "it's",
    "they",
    "them",
    "their",
    "we",
    "our",
    "you",
    "your",
    "i",
    "my",
    "me",
    "he",
    "she",
    "his",
    "her",
    "one",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "am",
    "has",
    "have",
    "had",
    "do",
    "does",
    "did",
    "done",
    "will",
    "would",
    "shall",
    "should",
    "can",
    "could",
    "may",
    "might",
    "must",
    "need",
    "needs",
    "not",
    "no",
    "never",
    "always",
    "only",
    "don't",
    "doesn't",
    "isn't",
    "aren't",
    "won't",
    "can't",
    "cannot",
    "shouldn't",
    "mustn't",
    "of",
    "in",
    "on",
    "at",
    "to",
    "into",
    "onto",
    "from",
    "by",
    "with",
    "without",
    "for",
    "as",
    "via",
    "per",
    "under",
    "over",
    "inside",
    "within",
    "through",
    "about",
    "after",
    "before",
    "since",
    "until",
    "between",
    "across",
    "behind",
    "beside",
    "and",
    "or",
    "nor",
    "but",
    "so",
    "then",
    "than",
    "if",
    "when",
    "where",
    "while",
    "because",
    "also",
    "still",
    "now",
    "here",
    "there",
    "all",
    "any",
    "each",
    "every",
    "both",
    "either",
    "neither",
    "some",
    "same",
    "other",
    "more",
    "most",
    "less",
    "very",
    "just",
    "even",
    "e.g",
    "i.e",
    "etc",
    "eg",
    "ie",
    "use",
    "uses",
    "using",
    "used",
    "lives",
    "live",
    "exists",
    "exist",
    "present",
    "contains",
    "contain",
    "holds",
    "hold",
    "set",
    "sets",
    "equals",
    "equal",
    "named",
    "called",
    "file",
    "files",
    "folder",
    "directory",
    "dir",
    "path",
    "key",
    "value",
    "line",
    "lines",
    "command",
    "run",
    "runs",
    "script",
    // Relation verbs: they say how a name stands, which the check's kind
    // and polarity read.
    "says",
    "say",
    "said",
    "mentions",
    "mention",
    "mentioned",
    "names",
    "lists",
    "list",
    "defines",
    "define",
    "declares",
    "declare",
    "includes",
    "include",
    "points",
    "refers",
    "reads",
    "read",
    "returns",
    "return",
    "answers",
    "answer",
    "serves",
    "serve",
    "listens",
    "listen",
    "gone",
    "removed",
    "absent",
    "missing",
    "found",
];

/// What of `text` no anchor accounts for: the runs of words between anchors
/// that are not all glue, verbatim, in order. Empty when every word of the
/// statement is an anchor or glue: then a check on each anchor reads all of it.
pub fn residue(text: &str, anchors: &[Anchor]) -> Vec<String> {
    // A run spans its first content word to its last: glue at its edges is
    // not part of what is left over.
    let mut out = Vec::new();
    let mut run: Option<(usize, usize)> = None;
    let flush = |run: &mut Option<(usize, usize)>, out: &mut Vec<String>| {
        if let Some((s, e)) = run.take() {
            out.push(text[s..e].to_string());
        }
    };
    for (s, e) in words_of(text) {
        // An anchor on this word, or between the run and this word (one
        // whose text is punctuation the words leave out), ends the run: a
        // run never spans a name.
        let from = run.map_or(s, |(_, re)| re);
        if anchors.iter().any(|a| from < a.end && e > a.start) {
            flush(&mut run, &mut out);
            if anchors.iter().any(|a| s < a.end && e > a.start) {
                continue;
            }
        }
        let w = text[s..e].to_lowercase();
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'');
        if w.is_empty() || GLUE.contains(&w) || !w.chars().any(char::is_alphabetic) {
            continue;
        }
        run = Some(match run {
            Some((rs, _)) => (rs, e),
            None => (s, e),
        });
    }
    flush(&mut run, &mut out);
    out
}

/// What the checks of one statement cover, computed from its anchors.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Coverage {
    pub anchors: Vec<Anchor>,
    /// The anchors some check reads, by index into `anchors`.
    pub checked: Vec<usize>,
    /// Anchors no check reads.
    pub unchecked: Vec<usize>,
    /// The words no anchor accounts for.
    pub residue: Vec<String>,
}

impl Coverage {
    /// `full` when every anchor is read and nothing is left over; otherwise
    /// `partial`; `none` when no check reads any anchor.
    pub fn covers(&self) -> &'static str {
        if self.checked.is_empty() {
            "none"
        } else if self.unchecked.is_empty() {
            "full"
        } else {
            "partial"
        }
    }

    /// The names of the statement no check reads, in one line, or `None`
    /// when every name is read: `` `make ship`; `npm run deploy` ``. Words
    /// that name nothing (`residue`) are prose a check cannot read, never a
    /// gap in what is checked.
    pub fn gap(&self) -> Option<String> {
        let parts: Vec<String> = self
            .unchecked
            .iter()
            .map(|i| format!("`{}`", self.anchors[*i].value))
            .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

/// `gap` as a prompt says it: at most `keep` of its parts, then how many
/// more. The whole gap stays on the check, for `recall(check_id)`.
pub fn brief_gap(gap: &str, keep: usize) -> String {
    let parts: Vec<&str> = gap.split("; ").collect();
    if parts.len() <= keep {
        return gap.to_string();
    }
    format!(
        "{} and {} more",
        parts[..keep].join("; "),
        parts.len() - keep
    )
}

/// Whether `a` is a literal made of capitalised words written bare in
/// `text`, not inside quotes or backticks.
fn is_bare_shout(text: &str, a: &Anchor) -> bool {
    let delimited = text[..a.start]
        .chars()
        .next_back()
        .is_some_and(|c| matches!(c, '`' | '"' | '\'' | '\u{201c}' | '\u{2018}'));
    a.kind == AnchorKind::Literal && !delimited && a.value.split_whitespace().all(is_shout)
}

/// The coverage of `text` by the checks `checks`.
pub fn coverage(text: &str, checks: &[(Kind, Spec)]) -> Coverage {
    let mut anchors = anchors(text);
    let mut checked: Vec<usize> = Vec::new();
    for (k, s) in checks {
        checked.extend(admit(*k, s, text, &mut anchors).flatten());
        // A check reading a file reads the file the statement names too:
        // `AGENTS.md contains "# One"` is read on both its names.
        if k.reads_a_path() && *k != Kind::Path {
            let file = crate::anchor::candidates(Kind::Path, s);
            checked
                .extend((0..anchors.len()).filter(|i| file.iter().any(|t| names(&anchors[*i], t))));
        }
    }
    checked.sort_unstable();
    checked.dedup();
    let unchecked = (0..anchors.len())
        .filter(|i| !checked.contains(i))
        // A number beside an anchor that is read is that anchor's value.
        .filter(|i| anchors[*i].kind != AnchorKind::Number || checked.is_empty())
        // A capitalised run (`CHANGED`, `KNOWN GAP`) admits a check that
        // quotes it, but names nothing a reader could look for: it is never
        // a gap.
        .filter(|i| !is_bare_shout(text, &anchors[*i]))
        // A date says when, not what: nothing a reader could look for.
        .filter(|i| anchors[*i].kind != AnchorKind::Date)
        .collect();
    let residue = residue(text, &anchors);
    Coverage {
        anchors,
        checked,
        unchecked,
        residue,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(text: &str) -> Vec<(AnchorKind, String)> {
        anchors(text)
            .into_iter()
            .map(|a| (a.kind, a.value))
            .collect()
    }

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }

    #[test]
    fn a_backticked_command_line_is_one_anchor() {
        assert_eq!(
            kinds("Deploy with `make ship`, never `npm run deploy`."),
            vec![
                (AnchorKind::Command, "make ship".into()),
                (AnchorKind::Command, "npm run deploy".into()),
            ]
        );
    }

    #[test]
    fn prose_names_paths_hosts_ports_and_identifiers_without_backticks() {
        assert_eq!(
            kinds("Config lives in config/settings.toml; the daemon listens on port 8786 and docs.example.com/api serves the docs."),
            vec![
                (AnchorKind::Path, "config/settings.toml".into()),
                (AnchorKind::Port, "8786".into()),
                (AnchorKind::Host, "docs.example.com/api".into()),
            ]
        );
        assert_eq!(
            kinds("recall calls crag_core::deliver_checks before deliverChecks()."),
            vec![
                (AnchorKind::Identifier, "crag_core::deliver_checks".into()),
                (AnchorKind::Identifier, "deliverChecks()".into()),
            ]
        );
    }

    #[test]
    fn plain_words_and_slashed_prose_are_not_anchors() {
        assert!(kinds("Read and/or write the config folder, then refresh.").is_empty());
        assert!(kinds("The hook has a timeout.").is_empty());
    }

    #[test]
    fn key_value_is_a_key_and_its_value() {
        assert_eq!(
            kinds("Set `server.port = 8786` and STRIPE_KEY in `.env`."),
            vec![
                (AnchorKind::Key, "server.port".into()),
                (AnchorKind::Number, "8786".into()),
                (AnchorKind::Env, "STRIPE_KEY".into()),
                (AnchorKind::Path, ".env".into()),
            ]
        );
    }

    #[test]
    fn quoted_text_versions_dates_and_commits_are_anchors() {
        assert_eq!(
            kinds("The \"fn deliver\" line landed in a41f2c9 on 2026-10-18 with node 20.11.1."),
            vec![
                (AnchorKind::Literal, "fn deliver".into()),
                (AnchorKind::Commit, "a41f2c9".into()),
                (AnchorKind::Date, "2026-10-18".into()),
                (AnchorKind::Version, "20.11.1".into()),
            ]
        );
    }

    #[test]
    fn a_check_is_admitted_only_by_an_anchor_of_its_own_statement() {
        let fc = spec(serde_json::json!({
            "path": "crates/crag/src/daemon.rs", "pattern": "crag_core::deliver_checks"
        }));
        let named = "Is refresh wired: does recall call `crag_core::deliver_checks`?";
        assert!(admits(Kind::FileContains, &fc, named));
        assert!(!admits(
            Kind::FileContains,
            &fc,
            "refresh-on-delivery is wired"
        ));

        let path = spec(serde_json::json!({ "path": "./config/settings.toml" }));
        assert!(admits(
            Kind::Path,
            &path,
            "Config lives in `settings.toml`."
        ));
        assert!(admits(
            Kind::Path,
            &path,
            "Config lives in config/settings.toml."
        ));
        assert!(!admits(
            Kind::Path,
            &path,
            "Config lives in the config folder."
        ));
        let deep = spec(serde_json::json!({ "path": "crates/crag/src/daemon.rs" }));
        assert!(admits(Kind::Path, &deep, "see src/daemon.rs"));
        assert!(!admits(Kind::Path, &deep, "see rs"));
    }

    #[test]
    fn a_bare_capitalised_word_is_never_a_gap_but_a_quoted_one_is() {
        let path = spec(json!({ "path": "crates/x/src/ground.rs" }));
        let bare = coverage(
            "It covered grounding in crates/x/src/ground.rs and a way out on every CHANGED line.",
            &[(Kind::Path, path.clone())],
        );
        assert_eq!(bare.covers(), "full", "{:?}", bare.gap());
        let quoted = coverage(
            "crates/x/src/ground.rs prints `CHANGED` on that line.",
            &[(Kind::Path, path)],
        );
        assert_eq!(quoted.covers(), "partial");
        let dated = coverage(
            "Verified 2026-05-18: crates/x/src/ground.rs is current.",
            &[(
                Kind::Path,
                spec(json!({ "path": "crates/x/src/ground.rs" })),
            )],
        );
        assert_eq!(dated.covers(), "full", "{:?}", dated.gap());
    }

    #[test]
    fn a_name_the_statement_does_not_say_never_admits_a_check() {
        let fc = spec(serde_json::json!({ "path": "x.rs", "pattern": "timeout_ms" }));
        assert!(!admits(Kind::FileContains, &fc, "the hook has a timeout"));
        let key = spec(serde_json::json!({ "path": "a.toml", "key": "server.port" }));
        assert!(!admits(Kind::ConfigKey, &key, "we export it"));
        assert!(admits(Kind::ConfigKey, &key, "`server.port` is 8786"));
        let valued =
            spec(serde_json::json!({ "path": "a.toml", "key": "server.port", "equals": "8786" }));
        assert!(admits(Kind::ConfigKey, &valued, "the port is 8786"));
        let port = spec(serde_json::json!({ "host": "127.0.0.1", "port": 8786 }));
        assert!(admits(Kind::Port, &port, "listens on 8786"));
        assert!(!admits(Kind::Port, &port, "listens on 87860"));
    }

    #[test]
    fn a_phrase_or_a_visible_name_the_statement_writes_verbatim_admits_a_check() {
        let fc = |p: &str| spec(serde_json::json!({ "path": "x.txt", "pattern": p }));
        assert!(admits(
            Kind::FileContains,
            &fc("hard-fails in CI"),
            "the real-Postgres native-enum gate exists and hard-fails in CI"
        ));
        assert!(admits(
            Kind::FileContains,
            &fc("Attendi"),
            "the run output contains the Attendi Amsterdam posting"
        ));
        // A plain word the statement says names it; glued to a longer word,
        // or glue, it does not.
        assert!(admits(
            Kind::FileContains,
            &fc("upload"),
            "the non-blocking upload state machine exists"
        ));
        assert!(!admits(
            Kind::FileContains,
            &fc("load"),
            "the upload state machine"
        ));
        assert!(!admits(
            Kind::FileContains,
            &fc("the"),
            "the upload state machine"
        ));
        assert!(admits(
            Kind::FileContains,
            &fc("upload"),
            "the `upload` state machine exists"
        ));
        let key = spec(serde_json::json!({
            "path": "application.properties", "key": "leyoda.rate-limit.trust-proxy"
        }));
        assert!(admits(
            Kind::ConfigKey,
            &key,
            "What is the default of the backend rate-limit trust-proxy flag?"
        ));
        let decl = spec(serde_json::json!({ "path": "source.rs", "pattern": "pub fn head(" }));
        assert!(admits(
            Kind::FileContains,
            &decl,
            "`head()` reads a source by id"
        ));
        let log = spec(serde_json::json!({ "rev": "main", "matches": "uncertain occupancy" }));

        assert!(!admits(Kind::GitHistory, &log, "the guard landed on main"));
        let commit = spec(serde_json::json!({ "rev": "fd77b82" }));
        assert!(admits(
            Kind::GitHistory,
            &commit,
            "shipped in fd77b82 on 2026-07-03"
        ));
        assert!(!admits(Kind::GitHistory, &commit, "shipped on 2026-07-03"));
        let tag = spec(serde_json::json!({ "rev": "rotcut-final-snap" }));
        assert!(admits(
            Kind::GitHistory,
            &tag,
            "tagged rotcut-final-snap before the cut"
        ));
    }

    #[test]
    fn a_regex_is_admitted_by_a_literal_run_an_anchor_names() {
        let s = spec(serde_json::json!({
            "path": "x.rs", "pattern": "timeout_ms\\s*=\\s*8000", "mode": "regex"
        }));
        assert!(admits(
            Kind::FileContains,
            &s,
            "the hook sets timeout_ms to 8000"
        ));
        assert!(!admits(Kind::FileContains, &s, "the hook has a timeout"));
    }

    #[test]
    fn coverage_is_computed_and_the_gap_quotes_what_no_check_reads() {
        let text = "Deploy with `make ship`, never `npm run deploy`.";
        let ship = (
            Kind::FileContains,
            spec(serde_json::json!({ "path": "Makefile", "pattern": "make ship" })),
        );
        let c = coverage(text, std::slice::from_ref(&ship));
        assert_eq!(c.covers(), "partial");
        assert_eq!(c.gap().as_deref(), Some("`npm run deploy`"));
        let c = coverage(
            "`settings.toml` exists.",
            &[(
                Kind::Path,
                spec(serde_json::json!({ "path": "settings.toml" })),
            )],
        );
        assert_eq!(c.covers(), "full");
        assert_eq!(c.gap(), None);
        assert_eq!(coverage(text, &[]).covers(), "none");
    }

    #[test]
    fn a_long_gap_is_cut_to_three_parts_and_a_count_in_a_prompt() {
        assert_eq!(brief_gap("`a`; `b`", 3), "`a`; `b`");
        assert_eq!(
            brief_gap("`a`; `b`; `c`; `d`; \"e f\"", 3),
            "`a`; `b`; `c` and 2 more"
        );
    }

    #[test]
    fn anchors_are_spans_of_the_text_and_never_overlap() {
        for text in [
            "Deploy with `make ship`, never `npm run deploy`.",
            "Set `server.port = 8786` and STRIPE_KEY in `.env` \u{201c}quoted\u{201d}.",
            "unterminated `tick and \"quote",
            "https://x.dev/a?b=c, then :8443, crates/a/b.rs:12.",
        ] {
            let a = anchors(text);
            for w in a.windows(2) {
                assert!(w[0].end <= w[1].start, "{text}: {a:?}");
            }
            for x in &a {
                assert_eq!(&text[x.start..x.end], x.value, "{text}");
            }
        }
    }

    /// A deterministic generator: the same seed is the same run, so a
    /// failure is a test case, never a flake.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[(self.next() % xs.len() as u64) as usize]
        }
    }

    /// The pieces generated statements are made of: prose, every shape of
    /// name, every delimiter, and the text that breaks naive parsers
    /// (unterminated quotes and ticks, multi-byte characters, apostrophes).
    const PIECES: &[&str] = &[
        "the",
        "config",
        "lives",
        "in",
        "never",
        "deploy",
        "with",
        "and/or",
        "isn't",
        "crag's",
        "settings.toml",
        "src/daemon.rs",
        "./a/b/",
        ".env",
        "C:\\x\\y.rs",
        "~/.crag/bin",
        "https://docs.example.com/api?x=1",
        "docs.example.com",
        "127.0.0.1:8786",
        ":8443",
        "port",
        "8786",
        "server.port",
        "=",
        "a=b",
        "STRIPE_KEY",
        "$HOME_DIR",
        "deliver_checks",
        "fooBar()",
        "a::b::c",
        "v1.2.3",
        "a41f2c9",
        "2026-10-18",
        "0x08",
        "KNOWN",
        "GAP",
        "npm",
        "run",
        "build",
        "`",
        "``",
        "`make ship`",
        "`server.port = 8786`",
        "\"",
        "'",
        "\u{201c}",
        "\u{201d}",
        "\u{2018}",
        "\u{2019}",
        "é",
        "漢字",
        "🦀",
        "(",
        ")",
        ",",
        ";",
        ".",
        ":",
        "!",
        "?",
        "*",
        "_",
        "\\",
        "/",
        "-",
        "\t",
        "\n",
        "e.g.",
        "i.e.",
    ];

    fn statement(r: &mut Rng) -> String {
        let n = 1 + r.next() % 14;
        let mut out = String::new();
        for _ in 0..n {
            out.push_str(r.pick(PIECES));
            if !r.next().is_multiple_of(3) {
                out.push(' ');
            }
        }
        out
    }

    /// Over thousands of generated statements: extraction never panics, is
    /// the same every time, and every anchor is a real span of the text,
    /// sorted and never overlapping; every word of residue is text no anchor
    /// covers.
    #[test]
    fn anchors_and_residue_are_exact_spans_of_any_text() {
        let mut r = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..20_000 {
            let text = statement(&mut r);
            let a = anchors(&text);
            assert_eq!(a, anchors(&text), "deterministic: {text:?}");
            for x in &a {
                assert!(x.start < x.end && x.end <= text.len(), "{text:?}: {x:?}");
                assert!(text.is_char_boundary(x.start) && text.is_char_boundary(x.end));
                assert_eq!(&text[x.start..x.end], x.value, "{text:?}");
            }
            for w in a.windows(2) {
                assert!(w[0].end <= w[1].start, "{text:?}: {a:?}");
            }
            for piece in residue(&text, &a) {
                let at = text.find(&piece).expect("residue is verbatim text");
                assert!(
                    a.iter().all(|x| at + piece.len() <= x.start || at >= x.end)
                        || text.matches(&piece).count() > 1,
                    "{text:?}: residue {piece:?} overlaps an anchor"
                );
            }
        }
    }

    /// Soundness: a check whose target the statement does not write is
    /// never admitted, whatever else the statement says. Completeness: the
    /// same check is admitted once the statement writes it, backticked or
    /// bare.
    #[test]
    fn a_check_is_admitted_exactly_when_its_statement_writes_its_target() {
        let mut r = Rng(0xD1B5_4A32_D192_ED03);
        for i in 0..5_000 {
            let text = statement(&mut r);
            let token = format!("zq{i}x");
            assert!(!text.to_lowercase().contains("zq"));
            let checks = [
                (Kind::Path, json!({ "path": format!("lib/{token}.rs") })),
                (
                    Kind::FileContains,
                    json!({ "path": "a.rs", "pattern": format!("{token}_fn") }),
                ),
                (
                    Kind::ConfigKey,
                    json!({ "path": "a.toml", "key": format!("{token}.limit_x") }),
                ),
                (
                    Kind::Http,
                    json!({ "url": format!("https://{token}.example.dev/") }),
                ),
                (
                    Kind::GitHistory,
                    json!({ "rev": "main", "matches": format!("{token} landed") }),
                ),
            ];
            for (kind, spec) in checks {
                let spec = Spec(spec);
                assert!(!admits(kind, &spec, &text), "{kind:?} {spec:?} in {text:?}");
                let name = crate::anchor::candidates(kind, &spec)
                    .into_iter()
                    .chain(spec.non_empty("matches").map(str::to_string))
                    .find(|n| n.contains(&token))
                    .unwrap();
                for written in [
                    format!("{text} `{name}` {text}"),
                    format!("{text} {name} ."),
                ] {
                    assert!(
                        admits(kind, &spec, &written),
                        "{kind:?} {spec:?} in {written:?}"
                    );
                }
            }
            let port = 40_000 + (i % 20_000) as u64;
            if !text.contains(&port.to_string()) {
                let spec = Spec(json!({ "host": "127.0.0.1", "port": port }));
                assert!(!admits(Kind::Port, &spec, &text), "{port} in {text:?}");
                assert!(admits(Kind::Port, &spec, &format!("{text} on port {port}")));
            }
        }
    }

    /// Coverage is a function of the statement and its checks alone: full
    /// only when every anchor is read and nothing is left over, and adding a
    /// check never makes a statement less covered.
    #[test]
    fn coverage_never_shrinks_as_checks_are_added_and_is_full_only_when_nothing_is_left() {
        let mut r = Rng(0x2545_F491_4F6C_DD1D);
        let rank = |c: &str| match c {
            "none" => 0,
            "partial" => 1,
            _ => 2,
        };
        for _ in 0..5_000 {
            let text = statement(&mut r);
            let a = anchors(&text);
            let mut checks: Vec<(Kind, Spec)> = Vec::new();
            let mut last = coverage(&text, &checks);
            assert_eq!(last.covers(), "none");
            for x in &a {
                checks.push((
                    Kind::FileContains,
                    Spec(json!({ "path": "a", "pattern": x.value })),
                ));
                let now = coverage(&text, &checks);
                assert!(rank(now.covers()) >= rank(last.covers()), "{text:?}");
                assert!(now.unchecked.len() <= last.unchecked.len().max(now.anchors.len()));
                if now.covers() == "full" {
                    assert!(now.unchecked.is_empty() && now.gap().is_none());
                } else if now.covers() == "partial" {
                    assert!(now.gap().is_some(), "{text:?}");
                }
                last = now;
            }
        }
    }
}
