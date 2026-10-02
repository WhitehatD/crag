//! Which commit made a claim stop holding.
//!
//! THE-LOOP §6's Cause: crag records the commits that touched the target since the
//! claim last held — candidates, not the cause — and names a cause only when
//! the state flipped across one of them: the claim held at that commit's
//! first parent and does not at the commit.
//!
//! History is walked along first parents: the line of commits HEAD was built
//! on, where a merge is one step that brought a branch's changes in. A
//! candidate is a commit along that line whose object for the target differs
//! from its first parent's — found by object id, so a merge that resolved the
//! target is a candidate like any other commit. At each candidate the check's
//! own reader answers, over contents read in one batch; the newest flip is
//! the cause, because a removal that was reverted and made again is failing
//! now because of the second removal.
//!
//! "Since" is the most recent evidence that the claim held: the commit
//! Corroborate found the rule held at, narrowed by the last reading on this
//! device that held.

use crate::read::past::{at, object_ids, prefix, read_many, short, target};
use crate::reply::{verdict, PreviousResult, Verdict};
use crate::spec::{Kind, Spec};
use std::path::Path;

/// The commit HEAD's first-parent line stood at, at the instant `at` (an ISO
/// timestamp): the newest commit committed no later than `at`. For a check
/// with no corroboration commit this is the point it last held at, taken
/// from the time of the last reading that held.
pub fn commit_at(repo: &Path, at: &str) -> Option<String> {
    let before = format!("--before={at}");
    let out =
        crate::read::git::stdout(&["rev-list", "-1", "--first-parent", &before, "HEAD"], repo)?;
    let commit = out.trim();
    (!commit.is_empty()).then(|| commit.to_string())
}

/// First-parent commits examined, newest first, before the walk stops.
const HISTORY_LIMIT: usize = 5000;

/// Candidates whose contents are read to find the flip, newest first.
const FLIP_READS: usize = 200;

/// One stale check's attribution, as §6's STALE group prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// The commit across which the claim stopped holding.
    Likely { commit: String, subject: String },
    /// Several commits changed the target and none is confirmed as the flip.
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

fn holds(kind: Kind, spec: &Spec, reading: Option<&crate::reply::CheckResult>) -> Option<bool> {
    let r = reading?;
    let reading = PreviousResult {
        outcome: r.outcome,
        reply: r.reply.clone(),
        holds: None,
    };
    match verdict(kind, spec, Some(&reading), None) {
        Verdict::Holds => Some(true),
        Verdict::NotHere | Verdict::Unproven => None,
        _ => Some(false),
    }
}

/// Attributions already made, keyed by everything they depend on: the
/// repository, HEAD, the check, and the points it is searched after. A block
/// is rewritten at every reconcile pass; while HEAD has not moved, nothing a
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
    let Some(since) = held_at else {
        return Cause::Unknown;
    };
    if !kind.reads_the_past() || target(spec).is_none() {
        return Cause::Unknown;
    }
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
    let (Some(rel), Some(prefix)) = (target(spec), prefix(repo)) else {
        return Cause::Unknown;
    };
    let rel = rel.as_str();
    // Holding at HEAD and failing now: the change is in the working tree.
    let at_head =
        read_many(repo, &["HEAD".to_string()], kind, spec).and_then(|mut r| r.pop().flatten());
    if holds(kind, spec, at_head.as_ref()) == Some(true) {
        let dirty = crate::read::git::stdout(
            &["status", "--porcelain", "--", &format!(":/{prefix}{rel}")],
            repo,
        )
        .is_some_and(|s| !s.trim().is_empty());
        return if dirty {
            Cause::Uncommitted
        } else {
            Cause::Unknown
        };
    }

    // The first-parent line since the claim last held, each commit with its
    // first parent.
    let mut args = vec![
        "rev-list".to_string(),
        "--first-parent".to_string(),
        "--parents".to_string(),
        "-n".to_string(),
        HISTORY_LIMIT.to_string(),
    ];
    if let Some(after) = held_after {
        args.push(format!("--since={after}"));
    }
    args.push(format!("{since}..HEAD"));
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(listed) = crate::read::git::stdout(&argv, repo) else {
        return Cause::Unknown;
    };
    let steps: Vec<(String, Option<String>)> = listed
        .lines()
        .filter_map(|l| {
            let mut ids = l.split_whitespace();
            Some((ids.next()?.to_string(), ids.next().map(str::to_string)))
        })
        .collect();

    // Which steps changed the target: its object id differs from the one at
    // the step's first parent.
    let mut names = Vec::with_capacity(steps.len() * 2);
    for (commit, parent) in &steps {
        names.push(at(commit, &prefix, rel));
        // A root commit has no parent: its "before" is nothing at all.
        names.push(match parent {
            Some(p) => at(p, &prefix, rel),
            None => String::new(),
        });
    }
    let Some(ids) = object_ids(repo, &names) else {
        return Cause::Unknown;
    };
    let changed: Vec<&(String, Option<String>)> = steps
        .iter()
        .zip(ids.chunks(2))
        .filter(|(_, pair)| pair[0] != pair[1])
        .map(|(step, _)| step)
        .collect();
    if changed.is_empty() {
        return Cause::Unknown;
    }

    // Read the check at each candidate and at its first parent, in one batch,
    // and take the newest flip.
    let window: Vec<&(String, Option<String>)> = changed.iter().take(FLIP_READS).copied().collect();
    let mut revs = Vec::with_capacity(window.len() * 2);
    for (commit, parent) in &window {
        revs.push(commit.clone());
        revs.push(parent.clone().unwrap_or_else(|| format!("{commit}^")));
    }
    if let Some(readings) = read_many(repo, &revs, kind, spec) {
        for ((commit, _), pair) in window.iter().zip(readings.chunks(2)) {
            let (now, before) = (
                holds(kind, spec, pair[0].as_ref()),
                holds(kind, spec, pair[1].as_ref()),
            );
            if now == Some(false) && before == Some(true) {
                return Cause::Likely {
                    commit: short(commit),
                    subject: subject(repo, commit),
                };
            }
        }
    }
    match changed.as_slice() {
        [(commit, _)] => Cause::Likely {
            commit: short(commit),
            subject: subject(repo, commit),
        },
        many => Cause::Candidates {
            count: many.len(),
            since: short(since),
        },
    }
}

fn subject(repo: &Path, commit: &str) -> String {
    crate::read::git::stdout(&["log", "-1", "--format=%s", commit], repo)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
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
    fn the_commit_at_an_instant_is_the_newest_committed_by_then() {
        let dir = repo("at");
        std::fs::write(dir.join("a"), "1").unwrap();
        let first = commit(&dir, "one");
        assert_eq!(commit_at(&dir, "2037-01-01T00:00:00+00:00"), Some(first));
        assert_eq!(commit_at(&dir, "1971-01-01T00:00:00Z"), None);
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
    fn a_flip_deep_in_a_long_history_is_found() {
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
    fn a_removal_reverted_and_made_again_is_blamed_on_the_second_removal() {
        let dir = repo("flipflop");
        std::fs::write(dir.join("ci.yml"), "guard: on\nrev: 0\n").unwrap();
        let held = commit(&dir, "add");
        std::fs::write(dir.join("ci.yml"), "rev: 1\n").unwrap();
        commit(&dir, "first removal, later reverted");
        for i in 2..=30 {
            std::fs::write(dir.join("ci.yml"), format!("rev: {i}\n")).unwrap();
            commit(&dir, &format!("edit {i}"));
        }
        std::fs::write(dir.join("ci.yml"), "guard: on\nrev: 31\n").unwrap();
        commit(&dir, "revert the first removal");
        for i in 32..=40 {
            std::fs::write(dir.join("ci.yml"), format!("guard: on\nrev: {i}\n")).unwrap();
            commit(&dir, &format!("edit {i}"));
        }
        std::fs::write(dir.join("ci.yml"), "rev: 41\n").unwrap();
        commit(&dir, "second removal");
        for i in 42..=60 {
            std::fs::write(dir.join("ci.yml"), format!("rev: {i}\n")).unwrap();
            commit(&dir, &format!("edit {i}"));
        }
        for spec in [
            serde_json::json!({"path": "ci.yml", "pattern": "guard: on"}),
            // A regex has no exact pickaxe filter: every touching commit is
            // walked, and the answer is the same.
            serde_json::json!({"path": "ci.yml", "pattern": "guard: o[n]", "mode": "regex"}),
        ] {
            match attribute(
                &dir,
                Kind::FileContains,
                &Spec(spec.clone()),
                Some(&held),
                None,
            ) {
                Cause::Likely { subject, .. } => assert_eq!(subject, "second removal", "{spec}"),
                other => panic!("{spec}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_change_only_in_the_working_tree_is_uncommitted_even_after_commits() {
        let dir = repo("dirty-after");
        std::fs::write(dir.join("bin/tool.js"), "a").unwrap();
        let held = commit(&dir, "add");
        std::fs::write(dir.join("bin/tool.js"), "b").unwrap();
        commit(&dir, "edit");
        std::fs::remove_file(dir.join("bin/tool.js")).unwrap();
        assert_eq!(
            attribute(&dir, Kind::Path, &path("bin/tool.js"), Some(&held), None),
            Cause::Uncommitted
        );
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn guard() -> Spec {
        Spec(serde_json::json!({"path": "ci.yml", "pattern": "guard: on"}))
    }

    #[test]
    fn a_removal_merged_in_from_a_side_branch_is_blamed_on_the_merge() {
        // On the line HEAD was built on, the claim held until the merge
        // brought the side branch's removal in.
        let dir = repo("merge-side");
        std::fs::write(dir.join("ci.yml"), "guard: on\n").unwrap();
        let held = commit(&dir, "add");
        let main = run(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]);
        git_ok(&dir, &["checkout", "-q", "-b", "side"]);
        std::fs::write(dir.join("ci.yml"), "rev: side\n").unwrap();
        commit(&dir, "side drops the guard");
        git_ok(&dir, &["checkout", "-q", &main]);
        std::fs::write(dir.join("other"), "x").unwrap();
        commit(&dir, "unrelated on main");
        git_ok(
            &dir,
            &["merge", "--no-ff", "-q", "-m", "merge side", "side"],
        );
        for spec in [
            guard(),
            Spec(serde_json::json!({"path": "ci.yml", "pattern": "guard: o[n]", "mode": "regex"})),
        ] {
            match attribute(&dir, Kind::FileContains, &spec, Some(&held), None) {
                Cause::Likely { subject, .. } => assert_eq!(subject, "merge side", "{spec:?}"),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_flip_resolved_inside_a_merge_is_blamed_on_that_merge() {
        // F1 removes the guard; a merge restores it while resolving; a later
        // merge removes it again. The claim fails now because of the second
        // merge, not because of F1.
        let dir = repo("evil-merge");
        std::fs::write(dir.join("ci.yml"), "guard: on\n").unwrap();
        let held = commit(&dir, "add");
        let main = run(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]);
        std::fs::write(dir.join("ci.yml"), "rev: 1\n").unwrap();
        commit(&dir, "F1 first removal");
        for (branch, text, message) in [
            ("b1", "guard: on\nrev: 2\n", "merge that restores the guard"),
            ("b2", "rev: 3\n", "merge that removes the guard"),
        ] {
            git_ok(&dir, &["checkout", "-q", "-b", branch]);
            std::fs::write(dir.join(format!("{branch}.txt")), "x").unwrap();
            commit(&dir, &format!("work on {branch}"));
            git_ok(&dir, &["checkout", "-q", &main]);
            git_ok(&dir, &["merge", "--no-ff", "--no-commit", "-q", branch]);
            std::fs::write(dir.join("ci.yml"), text).unwrap();
            git_ok(&dir, &["add", "-A"]);
            git_ok(&dir, &["commit", "-q", "-m", message]);
        }
        std::fs::write(dir.join("later"), "x").unwrap();
        commit(&dir, "edit after");
        match attribute(&dir, Kind::FileContains, &guard(), Some(&held), None) {
            Cause::Likely { subject, .. } => assert_eq!(subject, "merge that removes the guard"),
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
