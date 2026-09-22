//! Which commit made a claim stop holding.
//!
//! THE-LOOP §5: crag records the commits that touched the target since the
//! claim last held — candidates, not the cause — and names a cause only when
//! the state flipped across exactly one of them: the claim held at that
//! commit's parent and does not at the commit. For a kind that can read the
//! past that is asked directly, so a directory touched by thirty commits
//! still names the one that deleted it.
//!
//! "Since" is the most recent evidence that the claim held: the commit
//! Corroborate found the rule held at, narrowed by the last reading on this
//! device that held.

use crate::identity::git;
use crate::past::{read_at, short};
use crate::reply::{verdict, PreviousResult, Verdict};
use crate::spec::{Kind, Spec};
use std::path::Path;

/// How many candidate commits are examined for the flip, newest first.
const FLIP_SEARCH_LIMIT: usize = 64;

/// Whether the claim holds at `commit`, when that can be read.
fn holds_at(repo: &Path, commit: &str, kind: Kind, spec: &Spec) -> Option<bool> {
    let r = read_at(repo, commit, kind, spec)?;
    let reading = PreviousResult {
        outcome: r.outcome,
        reply: r.reply,
    };
    match verdict(kind, spec, Some(&reading), None) {
        Verdict::Holds => Some(true),
        Verdict::NotHere | Verdict::Unproven => None,
        _ => Some(false),
    }
}

/// The newest commit among `candidates` (newest first) at which the claim
/// does not hold while it held at the commit's first parent.
fn flip_among(
    repo: &Path,
    candidates: &[(String, String)],
    kind: Kind,
    spec: &Spec,
) -> Option<(String, String)> {
    for (commit, subject) in candidates.iter().take(FLIP_SEARCH_LIMIT) {
        if holds_at(repo, commit, kind, spec) != Some(false) {
            continue;
        }
        if holds_at(repo, &format!("{commit}^"), kind, spec) == Some(true) {
            return Some((commit.clone(), subject.clone()));
        }
    }
    None
}

/// One stale check's attribution, as §6's STALE group prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// Exactly one commit touched the target since it last held.
    Likely { commit: String, subject: String },
    /// More than one did.
    Candidates { count: usize, since: String },
    /// The target changed in the working tree and no commit carries it yet.
    Uncommitted,
    /// Nothing to attribute against: no known point at which it held, or the
    /// target is not in a repository.
    Unknown,
}

impl Cause {
    /// The label §6 groups stale lines under, prefixed with what happened.
    pub fn label(&self, what: &str) -> String {
        match self {
            Cause::Likely { commit, subject } => format!("{what}, likely {commit} \"{subject}\""),
            Cause::Candidates { count, since } => {
                format!("{what}, {count} candidate commits since {since}")
            }
            Cause::Uncommitted => format!("{what} in the working tree, not yet committed"),
            Cause::Unknown => format!("{what}, cause not attributed"),
        }
    }
}

/// Attribute the check's current failure to a commit in the repository at
/// `repo`, searching after the commit `held_at` and — when known — after the
/// instant `held_after` (an ISO timestamp of the last reading that held).
pub fn attribute(
    repo: &Path,
    kind: Kind,
    spec: &Spec,
    held_at: Option<&str>,
    held_after: Option<&str>,
) -> Cause {
    let (Some(since), Some(target)) = (held_at, spec.str("path")) else {
        return Cause::Unknown;
    };
    let target = target.trim_start_matches("./").trim_end_matches('/');
    let mut args: Vec<String> = vec![
        "log".into(),
        "--format=%h%x09%s".into(),
        format!("{since}..HEAD"),
    ];
    if let Some(after) = held_after {
        args.push(format!("--since={after}"));
    }
    args.push("--".into());
    args.push(target.into());
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(out) = git(repo, &argv) else {
        return Cause::Unknown;
    };
    let commits: Vec<(String, String)> = out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(c, s)| (c.to_string(), s.to_string()))
        .collect();
    if commits.is_empty() {
        let dirty = git(repo, &["status", "--porcelain", "--", target])
            .is_some_and(|s| !s.trim().is_empty());
        return if dirty {
            Cause::Uncommitted
        } else {
            Cause::Unknown
        };
    }
    if let Some((commit, subject)) = flip_among(repo, &commits, kind, spec) {
        return Cause::Likely { commit, subject };
    }
    match commits.as_slice() {
        [(commit, subject)] => Cause::Likely {
            commit: commit.clone(),
            subject: subject.clone(),
        },
        many => Cause::Candidates {
            count: many.len(),
            since: short(since),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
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

    fn path(p: &str) -> Spec {
        Spec(serde_json::json!({ "path": p }))
    }

    fn repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-cause-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        run(&dir, &["init", "-q"]);
        dir
    }

    #[test]
    fn one_commit_touching_the_target_is_named() {
        let dir = repo("one");
        std::fs::write(dir.join("bin/tool.js"), "x").unwrap();
        std::fs::write(dir.join("other"), "1").unwrap();
        let held = commit(&dir, "add tool");
        std::fs::write(dir.join("other"), "2").unwrap();
        commit(&dir, "unrelated");
        std::fs::remove_file(dir.join("bin/tool.js")).unwrap();
        commit(&dir, "retire the tool");

        let cause = attribute(&dir, Kind::Path, &path("bin/tool.js"), Some(&held), None);
        match &cause {
            Cause::Likely { subject, .. } => assert_eq!(subject, "retire the tool"),
            other => panic!("{other:?}"),
        }
        assert!(cause.label("gone").starts_with("gone, likely "));
    }

    #[test]
    fn among_several_commits_the_one_the_claim_flipped_across_is_named() {
        let dir = repo("many");
        std::fs::write(dir.join("bin/tool.js"), "a").unwrap();
        let held = commit(&dir, "add");
        std::fs::write(dir.join("bin/tool.js"), "b").unwrap();
        commit(&dir, "edit");
        std::fs::remove_file(dir.join("bin/tool.js")).unwrap();
        commit(&dir, "delete");
        match attribute(&dir, Kind::Path, &path("bin/tool.js"), Some(&held), None) {
            Cause::Likely { subject, .. } => assert_eq!(subject, "delete"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_pattern_removed_among_other_edits_is_attributed_to_its_removal() {
        let dir = repo("pattern");
        std::fs::write(dir.join("ci.yml"), "jobs:\n  no-cross-imports:\n  test:\n").unwrap();
        let held = commit(&dir, "add ci");
        std::fs::write(dir.join("ci.yml"), "jobs:\n  test:\n").unwrap();
        commit(&dir, "drop the import guard");
        std::fs::write(dir.join("ci.yml"), "jobs:\n  test:\n  lint:\n").unwrap();
        commit(&dir, "add lint");
        let spec = Spec(serde_json::json!({"path": "ci.yml", "pattern": "no-cross-imports"}));
        match attribute(&dir, Kind::FileContains, &spec, Some(&held), None) {
            Cause::Likely { subject, .. } => assert_eq!(subject, "drop the import guard"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn edits_that_never_flipped_the_claim_are_only_candidates() {
        let dir = repo("noflip");
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let held = commit(&dir, "add");
        std::fs::write(dir.join("a.txt"), "y").unwrap();
        commit(&dir, "edit one");
        std::fs::write(dir.join("a.txt"), "z").unwrap();
        commit(&dir, "edit two");
        // The claim reads `pattern: q`, which never matched at any commit.
        let spec = Spec(serde_json::json!({"path": "a.txt", "pattern": "q"}));
        assert!(matches!(
            attribute(&dir, Kind::FileContains, &spec, Some(&held), None),
            Cause::Candidates { count: 2, .. }
        ));
    }

    #[test]
    fn a_deletion_nobody_committed_is_uncommitted() {
        let dir = repo("dirty");
        std::fs::write(dir.join("bin/tool.js"), "a").unwrap();
        let held = commit(&dir, "add");
        std::fs::remove_file(dir.join("bin/tool.js")).unwrap();
        assert_eq!(
            attribute(&dir, Kind::Path, &path("bin/tool.js"), Some(&held), None),
            Cause::Uncommitted
        );
    }

    #[test]
    fn without_a_point_it_held_there_is_no_attribution() {
        let dir = repo("unknown");
        assert_eq!(
            attribute(&dir, Kind::Path, &path("bin/tool.js"), None, None),
            Cause::Unknown
        );
    }

    #[test]
    fn a_whole_directory_deleted_in_one_commit_is_attributed() {
        let dir = repo("dir");
        std::fs::write(dir.join("bin/a.js"), "a").unwrap();
        std::fs::write(dir.join("bin/b.js"), "b").unwrap();
        let held = commit(&dir, "add bin");
        std::fs::remove_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("keep"), "k").unwrap();
        commit(&dir, "retire bin/");
        assert!(matches!(
            attribute(&dir, Kind::Path, &path("bin/"), Some(&held), None),
            Cause::Likely { .. }
        ));
    }
}
