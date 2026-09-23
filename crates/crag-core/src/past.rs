//! Asking a check about a past commit.
//!
//! THE-LOOP §4's "can read the past" column: `path`, `file_contains` and
//! `config_key` read a file's state, and a file's state at any commit is an
//! object in the repository. Each answer is produced by the SAME function the
//! present reader uses once the bytes are in hand ([`crate::reader::contains_in`],
//! [`crate::reader::config_in`]), so "held then" and "holds now" can never
//! mean two different things.
//!
//! Objects are read in batches through one `git cat-file` process, so asking
//! about fifty commits costs one process, not a hundred and fifty.

use crate::identity::git;
use crate::reply::CheckResult;
use crate::spec::{Kind, Spec};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// One object as `git cat-file` found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Object {
    Missing,
    Tree,
    /// A blob (or any non-tree object), with its bytes when they were asked
    /// for.
    Blob(Option<Vec<u8>>),
}

/// `git cat-file --batch` (with contents) or `--batch-check` (types only)
/// over `names`, one answer per name, in order. `None` when git cannot be
/// run here or its output cannot be parsed.
pub fn objects(repo: &Path, names: &[String], contents: bool) -> Option<Vec<Object>> {
    if names.is_empty() {
        return Some(Vec::new());
    }
    let mut child = Command::new("git")
        .args([
            "cat-file",
            if contents { "--batch" } else { "--batch-check" },
        ])
        .current_dir(repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let input: String = names.iter().map(|n| format!("{n}\n")).collect();
    let mut stdin = child.stdin.take()?;
    // Written from its own thread: git answers each line as it reads it, and
    // a large answer blocks git on a full stdout pipe while this side would
    // still be writing.
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let mut out = Vec::new();
    child.stdout.take()?.read_to_end(&mut out).ok()?;
    writer.join().ok()?.ok()?;
    child.wait().ok()?;

    let mut answers = Vec::with_capacity(names.len());
    let mut at = 0usize;
    for _ in names {
        let end = at + out[at..].iter().position(|&b| b == b'\n')?;
        let header = String::from_utf8_lossy(&out[at..end]);
        let header = header.trim_end();
        at = end + 1;
        // A miss echoes the name asked, which may itself hold spaces; a hit
        // is `<oid> <type> <size>`, none of which can. So a miss is told by
        // its last word, and a hit is read from the right.
        if header.ends_with(" missing") || header.ends_with(" ambiguous") {
            answers.push(Object::Missing);
            continue;
        }
        let mut fields = header.rsplitn(3, ' ');
        let (Some(size), Some(object_type)) = (fields.next(), fields.next()) else {
            answers.push(Object::Missing);
            continue;
        };
        let size = size.parse::<usize>().ok()?;
        let body = if contents {
            let b = out.get(at..at + size)?.to_vec();
            at += size + 1;
            Some(b)
        } else {
            None
        };
        answers.push(if object_type == "tree" {
            Object::Tree
        } else {
            Object::Blob(body)
        });
    }
    Some(answers)
}

/// The object id each name resolves to, in order; `None` for a name that
/// resolves to nothing, and for an empty name. Two `None`s compare equal: a
/// target absent on both sides of a commit did not change there.
pub fn object_ids(repo: &Path, names: &[String]) -> Option<Vec<Option<String>>> {
    if names.is_empty() {
        return Some(Vec::new());
    }
    let mut child = Command::new("git")
        .args(["cat-file", "--batch-check=%(objectname)"])
        .current_dir(repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // An empty line is not a valid object name; a sentinel that never
    // resolves stands in for it, so answers stay aligned with names.
    let input: String = names
        .iter()
        .map(|n| {
            if n.is_empty() {
                "0000000:
"
                .to_string()
            } else {
                format!(
                    "{n}
"
                )
            }
        })
        .collect();
    let mut stdin = child.stdin.take()?;
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    writer.join().ok()?.ok()?;
    child.wait().ok()?;
    let answers: Vec<Option<String>> = out
        .lines()
        .map(|l| {
            let l = l.trim();
            (!l.ends_with(" missing") && !l.ends_with(" ambiguous") && !l.is_empty())
                .then(|| l.to_string())
        })
        .collect();
    (answers.len() == names.len()).then_some(answers)
}

/// The directory `repo` sits at inside its repository, in git's spelling,
/// with a trailing slash — `""` at the top level.
pub fn prefix(repo: &Path) -> Option<String> {
    Some(
        git(repo, &["rev-parse", "--show-prefix"])?
            .trim()
            .to_string(),
    )
}

/// The object name of `rel` at `commit`, for `git cat-file`.
pub fn at(commit: &str, prefix: &str, rel: &str) -> String {
    format!("{commit}:{prefix}{rel}")
}

/// The repo-relative path a spec reads, when it reads one inside the
/// repository.
pub fn target(spec: &Spec) -> Option<String> {
    Some(relative(crate::reader::spec_path(spec)?)?.0)
}

/// What `spec` read at `commit` in the repository at `repo`, or `None` when
/// this kind cannot read the past, the path is outside the repository, or the
/// commit itself cannot be read.
///
/// `repo` is the directory relative paths resolve against — a project root,
/// which need not be the repository's top level.
pub fn read_at(repo: &Path, commit: &str, kind: Kind, spec: &Spec) -> Option<CheckResult> {
    read_many(repo, &[commit.to_string()], kind, spec)?
        .pop()
        .flatten()
}

/// [`read_at`] for many commits through one git process, answers in order.
pub fn read_many(
    repo: &Path,
    commits: &[String],
    kind: Kind,
    spec: &Spec,
) -> Option<Vec<Option<CheckResult>>> {
    if !kind.reads_the_past() {
        return None;
    }
    let (rel, directory) = relative(crate::reader::spec_path(spec)?)?;
    let rel = rel.as_str();
    let prefix = prefix(repo)?;
    let mut names = Vec::with_capacity(commits.len() * 2);
    for c in commits {
        // The commit must exist before an absence at it means anything.
        names.push(format!("{c}^{{commit}}"));
        names.push(at(c, &prefix, rel));
    }
    let found = objects(repo, &names, kind != Kind::Path)?;
    Some(
        commits
            .iter()
            .zip(found.chunks(2))
            .map(|(c, pair)| {
                (pair[0] != Object::Missing)
                    .then(|| answer(kind, spec, rel, directory, c, &pair[1]))
            })
            .collect(),
    )
}

/// The reading of `object`, found for `rel` at `commit`.
///
/// `directory` is whether the path was written with a trailing separator,
/// which names a directory: a file there is not what it names, as the live
/// reader and git both answer.
fn answer(
    kind: Kind,
    spec: &Spec,
    rel: &str,
    directory: bool,
    commit: &str,
    object: &Object,
) -> CheckResult {
    let receipt = format!("{} {rel} @ {}", kind.as_str(), short(commit));
    match (kind, object) {
        (_, Object::Missing) => CheckResult::absent(receipt, "not present at that commit"),
        (_, Object::Blob(_)) if directory => {
            CheckResult::absent(receipt, "not a directory at that commit")
        }
        (Kind::Path, Object::Tree) => CheckResult::reply("directory".into(), receipt, None),
        (Kind::Path, Object::Blob(_)) => CheckResult::reply("file".into(), receipt, None),
        (_, Object::Tree) => CheckResult::unreachable(receipt, "target is a directory"),
        // Read under the same cap as the present, so a file too large to read
        // whole answers the same way then as now.
        (Kind::FileContains, Object::Blob(Some(bytes))) => {
            let (text, truncated) = capped(bytes);
            crate::reader::contains_in(&text, truncated, spec, receipt)
        }
        (Kind::ConfigKey, Object::Blob(Some(bytes))) => {
            let key = spec.str("key").unwrap_or_default();
            let (text, truncated) = capped(bytes);
            crate::reader::config_in(Path::new(rel), &text, truncated, key, receipt)
        }
        _ => CheckResult::unreachable(receipt, "the object could not be read"),
    }
}

fn capped(bytes: &[u8]) -> (std::borrow::Cow<'_, str>, bool) {
    crate::reader::capped_text(bytes)
}

/// A repo-relative path in git's spelling, or `None` for a path that names
/// something outside any repository (absolute, drive-prefixed, or climbing
/// out through `..`) or holds a control character — git reads object names
/// one per line, so a newline in a path would make it read another name.
///
/// Spelled as git spells it: `.` components and repeated separators are
/// dropped, so `src/./tool.js` and `src//tool.js` name the object the live
/// reader opens for them. A trailing separator is kept as meaning — the path
/// names a directory — and returned beside the path. Separators are the ones
/// this platform's live reader splits on: `/` everywhere, and `\` on Windows.
fn relative(raw: &str) -> Option<(String, bool)> {
    let is_sep = |c: char| c == '/' || (cfg!(windows) && c == '\\');
    let b = raw.as_bytes();
    let absolute =
        raw.starts_with(is_sep) || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    if absolute || raw.chars().any(char::is_control) {
        return None;
    }
    let parts: Vec<&str> = raw
        .split(is_sep)
        .filter(|c| !c.is_empty() && *c != ".")
        .collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    // A trailing separator, or a trailing `.` component, names a directory:
    // `src/tool.js/.` is no file, whatever `src/tool.js` is.
    Some((parts.join("/"), crate::reader::names_a_directory(raw)))
}

pub(crate) fn short(commit: &str) -> String {
    commit.chars().take(7).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reply::Outcome;
    use std::path::PathBuf;
    use std::process::Command;

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, message: &str) -> String {
        run(dir, &["add", "-A"]);
        run(
            dir,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
        run(dir, &["rev-parse", "HEAD"])
    }

    fn repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-past-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        run(&dir, &["init", "-q"]);
        dir
    }

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }

    #[test]
    fn a_path_reads_as_file_or_directory_then_and_absent_after_deletion() {
        let dir = repo("path");
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").unwrap();
        let first = commit(&dir, "add");
        std::fs::remove_dir_all(dir.join("src")).unwrap();
        let second = commit(&dir, "delete");

        let file = spec(serde_json::json!({"path": "src/main.rs"}));
        let tree = spec(serde_json::json!({"path": "src/"}));
        let r = read_at(&dir, &first, Kind::Path, &file).unwrap();
        assert_eq!(r.reply.as_deref(), Some("file"));
        let r = read_at(&dir, &first, Kind::Path, &tree).unwrap();
        assert_eq!(r.reply.as_deref(), Some("directory"));
        let r = read_at(&dir, &second, Kind::Path, &file).unwrap();
        assert_eq!(r.outcome, Outcome::Absent);
    }

    #[test]
    fn contains_at_a_commit_uses_the_present_readers_matching() {
        let dir = repo("contains");
        std::fs::write(dir.join("src/lib.rs"), "pub fn alpha() {}\n").unwrap();
        let first = commit(&dir, "alpha");
        std::fs::write(dir.join("src/lib.rs"), "pub fn beta() {}\n").unwrap();
        commit(&dir, "beta");

        let s = spec(serde_json::json!({"path": "src/lib.rs", "pattern": "alpha"}));
        let r = read_at(&dir, &first, Kind::FileContains, &s).unwrap();
        assert!(r.reply.unwrap().contains("alpha"));
    }

    #[test]
    fn a_config_key_is_read_from_the_committed_document() {
        let dir = repo("config");
        std::fs::write(dir.join("package.json"), r#"{"type":"commonjs"}"#).unwrap();
        let first = commit(&dir, "cjs");
        let s = spec(serde_json::json!({"path": "package.json", "key": "type"}));
        let r = read_at(&dir, &first, Kind::ConfigKey, &s).unwrap();
        assert_eq!(r.reply.as_deref(), Some("commonjs"));
    }

    #[test]
    fn a_path_outside_the_repository_cannot_be_read_in_the_past() {
        let dir = repo("outside");
        std::fs::write(dir.join("a"), "x").unwrap();
        let c = commit(&dir, "a");
        for raw in ["/etc/hosts", "C:/Windows", "../sibling/file"] {
            let s = spec(serde_json::json!({ "path": raw }));
            assert!(read_at(&dir, &c, Kind::Path, &s).is_none(), "{raw}");
        }
    }

    #[test]
    fn a_name_with_spaces_or_other_scripts_reads_like_any_other() {
        let dir = repo("spaces");
        for name in ["my tool.js", "my big tool.js", "ü ç.yml", "plain.js"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let added = commit(&dir, "add");
        for name in ["my tool.js", "ü ç.yml", "plain.js"] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        let removed = commit(&dir, "remove");
        for name in ["my tool.js", "my big tool.js", "ü ç.yml", "plain.js"] {
            let s = spec(serde_json::json!({ "path": name }));
            let r = read_many(&dir, &[added.clone(), removed.clone()], Kind::Path, &s).unwrap();
            assert_eq!(
                r[0].as_ref().unwrap().reply.as_deref(),
                Some("file"),
                "{name}"
            );
            let expected = if name == "my big tool.js" {
                Outcome::Reply
            } else {
                Outcome::Absent
            };
            assert_eq!(r[1].as_ref().unwrap().outcome, expected, "{name}");
        }
    }

    #[test]
    fn a_path_holding_a_control_character_is_never_read_in_the_past() {
        let dir = repo("control");
        std::fs::write(dir.join("tool.js"), "x").unwrap();
        let c = commit(&dir, "add");
        for raw in ["tool.js\nHEAD:tool.js", "tool\r.js", "tool\u{0}.js"] {
            let s = spec(serde_json::json!({ "path": raw }));
            assert!(read_at(&dir, &c, Kind::Path, &s).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn a_path_spelled_with_dot_or_doubled_separators_names_the_same_object() {
        let dir = repo("spelling");
        std::fs::write(dir.join("src/tool.js"), "x").unwrap();
        let c = commit(&dir, "add");
        for raw in [
            "src/./tool.js",
            "src//tool.js",
            "./src/tool.js",
            "src\\tool.js",
        ] {
            let s = spec(serde_json::json!({ "path": raw }));
            let r = read_at(&dir, &c, Kind::Path, &s).unwrap();
            assert_eq!(r.reply.as_deref(), Some("file"), "{raw}");
        }
    }

    #[test]
    fn past_and_present_read_every_spelling_of_a_path_alike() {
        let dir = repo("alike");
        std::fs::write(dir.join("src/tool.js"), "x\n").unwrap();
        let c = commit(&dir, "add");
        let resolve = |_: &str| Some(dir.clone());
        let ctx = crate::reader::ExecContext {
            resolve_root: &resolve,
        };
        for (kind, raw) in [
            (Kind::Path, "src/tool.js/"),
            (Kind::Path, "src/"),
            (Kind::Path, " src/tool.js "),
            (Kind::FileContains, "src/tool.js "),
            (Kind::FileContains, " src/tool.js"),
            (Kind::FileContains, "src/tool.js/"),
            (Kind::FileContains, "src//./tool.js"),
            (Kind::Path, "src/tool.js/."),
            (Kind::FileContains, "src/tool.js/."),
            (Kind::Path, "src/."),
        ] {
            let s = spec(serde_json::json!({ "path": raw, "pattern": "x", "project": "p" }));
            let now = crate::reader::read(kind, &s, &ctx).unwrap();
            let then = read_at(&dir, &c, kind, &s).unwrap();
            assert_eq!(
                then.outcome, now.outcome,
                "{kind:?} {raw:?}: {now:?} vs {then:?}"
            );
            assert_eq!(then.reply, now.reply, "{kind:?} {raw:?}");
        }
    }

    #[test]
    fn a_kind_without_a_past_is_never_read_at_a_commit() {
        let dir = repo("nopast");
        std::fs::write(dir.join("a"), "x").unwrap();
        let c = commit(&dir, "a");
        let s = spec(serde_json::json!({"host": "127.0.0.1", "port": 1}));
        assert!(read_at(&dir, &c, Kind::Port, &s).is_none());
    }
}
