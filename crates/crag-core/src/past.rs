//! Asking a check about a past commit.
//!
//! THE-LOOP §4's "can read the past" column: `path`, `file_contains` and
//! `config_key` read a file's state, and a file's state at any commit is one
//! `git show` away. Each answer is produced by the SAME function the present
//! reader uses once the bytes are in hand ([`crate::reader::contains_in`],
//! [`crate::reader::config_in`]), so "held then" and "holds now" can never
//! mean two different things.

use crate::identity::git;
use crate::reply::CheckResult;
use crate::spec::{Kind, Spec};
use std::path::Path;

/// What `spec` read at `commit` in the repository at `repo`, or `None` when
/// this kind cannot read the past, the path is outside the repository, or the
/// commit itself cannot be read.
///
/// `repo` is the directory relative paths resolve against — a project root,
/// which need not be the repository's top level: paths are handed to git as
/// `commit:./path`, which git resolves relative to the working directory.
pub fn read_at(repo: &Path, commit: &str, kind: Kind, spec: &Spec) -> Option<CheckResult> {
    if !kind.reads_the_past() {
        return None;
    }
    let raw = spec.non_empty("path")?;
    let rel = relative(raw)?;
    // The commit must exist before an absence at it means anything.
    git(repo, &["cat-file", "-e", &format!("{commit}^{{commit}}")])?;
    let receipt = format!("{} {rel} @ {}", kind.as_str(), short(commit));
    let object = format!("{commit}:./{rel}");

    let object_type = git(repo, &["cat-file", "-t", &object]).map(|t| t.trim().to_string());
    Some(match (kind, object_type.as_deref()) {
        (_, None) => CheckResult::absent(receipt, "not present at that commit"),
        (Kind::Path, Some("tree")) => CheckResult::reply("directory".into(), receipt, None),
        (Kind::Path, Some(_)) => CheckResult::reply("file".into(), receipt, None),
        (_, Some("tree")) => CheckResult::unreachable(receipt, "target is a directory"),
        (Kind::FileContains, Some(_)) => {
            let text = git(repo, &["show", &object])?;
            crate::reader::contains_in(&text, false, spec, receipt)
        }
        (Kind::ConfigKey, Some(_)) => {
            let text = git(repo, &["show", &object])?;
            let key = spec.str("key").unwrap_or_default();
            crate::reader::config_in(Path::new(rel), &text, false, key, receipt)
        }
        _ => return None,
    })
}

/// A repo-relative path in git's spelling, or `None` for a path that names
/// something outside any repository (absolute, drive-prefixed, or climbing
/// out through `..`).
fn relative(raw: &str) -> Option<&str> {
    let p = raw.trim_start_matches("./");
    let b = p.as_bytes();
    let absolute = p.starts_with('/')
        || p.starts_with('\\')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    let escapes = p.split(['/', '\\']).any(|c| c == "..");
    (!absolute && !escapes && !p.is_empty()).then(|| p.trim_end_matches('/'))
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
    fn a_kind_without_a_past_is_never_read_at_a_commit() {
        let dir = repo("nopast");
        std::fs::write(dir.join("a"), "x").unwrap();
        let c = commit(&dir, "a");
        let s = spec(serde_json::json!({"host": "127.0.0.1", "port": 1}));
        assert!(read_at(&dir, &c, Kind::Port, &s).is_none());
    }
}
