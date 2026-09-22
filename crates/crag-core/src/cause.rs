//! Which commit likely made a claim stop holding.
//!
//! THE-LOOP §5: "When a state changes, crag records the commits that touched
//! the target since the last HOLDS — candidates, not the cause. It names a
//! cause only when exactly one commit touched the target and the state
//! flipped across it."
//!
//! "Since" is the most recent evidence that the claim held: the last reading
//! on this device whose verdict was HOLDS, bounded below by the commit
//! Corroborate found the rule held at. Candidates are the commits after that
//! point whose diff touches the check's target.

use crate::identity::git;
use crate::past::short;
use std::path::Path;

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

/// Attribute a change in `target` (repo-relative) inside the repository at
/// `repo`, after the commit `held_at` and — when known — after the instant
/// `held_after` (an ISO timestamp of the last reading that held).
pub fn attribute(
    repo: &Path,
    target: &str,
    held_at: Option<&str>,
    held_after: Option<&str>,
) -> Cause {
    let Some(since) = held_at else {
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
    let commits: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('\t')).collect();
    match commits.as_slice() {
        [] => {
            let dirty = git(repo, &["status", "--porcelain", "--", target])
                .is_some_and(|s| !s.trim().is_empty());
            if dirty {
                Cause::Uncommitted
            } else {
                Cause::Unknown
            }
        }
        [(commit, subject)] => Cause::Likely {
            commit: (*commit).to_string(),
            subject: (*subject).to_string(),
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

        let cause = attribute(&dir, "bin/tool.js", Some(&held), None);
        match &cause {
            Cause::Likely { subject, .. } => assert_eq!(subject, "retire the tool"),
            other => panic!("{other:?}"),
        }
        assert!(cause.label("gone").starts_with("gone, likely "));
    }

    #[test]
    fn several_commits_are_candidates_not_a_cause() {
        let dir = repo("many");
        std::fs::write(dir.join("bin/tool.js"), "a").unwrap();
        let held = commit(&dir, "add");
        std::fs::write(dir.join("bin/tool.js"), "b").unwrap();
        commit(&dir, "edit");
        std::fs::remove_file(dir.join("bin/tool.js")).unwrap();
        commit(&dir, "delete");
        assert!(matches!(
            attribute(&dir, "bin/tool.js", Some(&held), None),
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
            attribute(&dir, "bin/tool.js", Some(&held), None),
            Cause::Uncommitted
        );
    }

    #[test]
    fn without_a_point_it_held_there_is_no_attribution() {
        let dir = repo("unknown");
        assert_eq!(attribute(&dir, "bin/tool.js", None, None), Cause::Unknown);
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
            attribute(&dir, "bin/", Some(&held), None),
            Cause::Likely { .. }
        ));
    }
}
