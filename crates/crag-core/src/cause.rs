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

/// The commit among `candidates` (oldest first) across which the claim
/// stopped holding: it holds at the commit's first parent and not at the
/// commit.
///
/// The claim held before the first candidate and fails after the last, and
/// the target is unchanged between consecutive candidates, so bisection over
/// them finds a flip in about log2(n) reads. The one it lands on is then read
/// at its parent as well: a history that merged the target back and forth can
/// defeat bisection, and a cause is named only when the flip is confirmed.
fn flip_among(
    repo: &Path,
    candidates: &[(String, String)],
    kind: Kind,
    spec: &Spec,
) -> Option<(String, String)> {
    let (mut lo, mut hi) = (0usize, candidates.len().checked_sub(1)?);
    if holds_at(repo, &candidates[hi].0, kind, spec) != Some(false) {
        return None;
    }
    // Invariant: the claim fails at candidates[hi].
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        match holds_at(repo, &candidates[mid].0, kind, spec) {
            Some(false) => hi = mid,
            Some(true) => lo = mid + 1,
            None => return None,
        }
    }
    let (commit, subject) = &candidates[hi];
    (holds_at(repo, &format!("{commit}^"), kind, spec) == Some(true))
        .then(|| (commit.clone(), subject.clone()))
}

/// Attributions already made, keyed by everything they depend on: the
/// repository, HEAD, the check, and the points it is searched after. A block
/// is rewritten at every session start; while HEAD has not moved, nothing a
/// committed cause is computed from has either.
fn cached(key: String, compute: impl FnOnce() -> Cause) -> Cause {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Cause>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return hit;
    }
    let cause = compute();
    if let Ok(mut c) = cache.lock() {
        if c.len() > 4096 {
            c.clear();
        }
        c.insert(key, cause.clone());
    }
    cause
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
    let (Some(since), Some(_)) = (held_at, spec.str("path")) else {
        return Cause::Unknown;
    };
    let Some(head) = crate::identity::head_commit(repo) else {
        return Cause::Unknown;
    };
    let key = [
        repo.display().to_string(),
        head,
        kind.as_str().to_string(),
        serde_json::to_string(&spec.0).unwrap_or_default(),
        since.to_string(),
        held_after.unwrap_or("").to_string(),
    ]
    .join("\n");
    // Only a committed cause is remembered: a working-tree change is not part
    // of HEAD, and the answer for it can change without HEAD moving.
    match cached(key, || search(repo, kind, spec, since, held_after)) {
        Cause::Uncommitted | Cause::Unknown => search(repo, kind, spec, since, held_after),
        committed => committed,
    }
}

fn search(repo: &Path, kind: Kind, spec: &Spec, since: &str, held_after: Option<&str>) -> Cause {
    let Some(target) = spec.str("path") else {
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
    let mut commits: Vec<(String, String)> = out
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
    // `git log` lists newest first; the search runs oldest first.
    commits.reverse();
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
    fn a_flip_deep_in_a_long_history_is_found_by_bisection() {
        let dir = repo("deep");
        std::fs::write(
            dir.join("ci.yml"),
            "guard: on
rev: 0
",
        )
        .unwrap();
        let held = commit(&dir, "add");
        for i in 1..=60 {
            std::fs::write(
                dir.join("ci.yml"),
                format!(
                    "guard: on
rev: {i}
"
                ),
            )
            .unwrap();
            commit(&dir, &format!("edit {i}"));
        }
        std::fs::write(
            dir.join("ci.yml"),
            "rev: 61
",
        )
        .unwrap();
        commit(&dir, "drop the guard");
        for i in 62..=100 {
            std::fs::write(
                dir.join("ci.yml"),
                format!(
                    "rev: {i}
"
                ),
            )
            .unwrap();
            commit(&dir, &format!("edit {i}"));
        }
        let spec = Spec(serde_json::json!({"path": "ci.yml", "pattern": "guard: on"}));
        let started = std::time::Instant::now();
        match attribute(&dir, Kind::FileContains, &spec, Some(&held), None) {
            Cause::Likely { subject, .. } => assert_eq!(subject, "drop the guard"),
            other => panic!("{other:?}"),
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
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
