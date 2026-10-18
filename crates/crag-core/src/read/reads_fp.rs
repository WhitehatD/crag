//! What a `judged` check's answer was taken against.
//!
//! crag never reads a judged check; the agent does, and declares in `reads`
//! what its answer depends on: files and directories of the project. An
//! answer is only as current as those. So every answer is stamped with a
//! fingerprint of what it declared, and a delivery compares the fingerprint
//! now with the one the answer carried: when they differ, the question is
//! due again, and says why. A timestamp cannot do this: a checkout of an
//! older branch moves nothing forward in time and changes everything.
//!
//! The fingerprint is of CONTENT, not of time. Inside a repository it is
//! git's own view: the index entry (mode and blob) of every tracked file
//! under each read, plus the content of every path git reports modified or
//! untracked there, so a committed change, an uncommitted edit and a branch
//! switch all move it, and touching a file without changing it does not.
//! Outside a repository it is the content of every file under the read, up
//! to a cap. A read that is not a path on this device (a URL, a `project:`
//! token) is left out; when every read is, there is no fingerprint and no
//! change is ever claimed: not knowing is not evidence that nothing moved.

use crate::identity::author::{hex, sha256};
use std::path::{Path, PathBuf};

/// The most files one unrepositoried read is fingerprinted over. Past it the
/// fingerprint says so and stops, the same way every time, so it still
/// compares.
const FILES_CAP: usize = 2_000;

/// The fingerprint of `reads`, each resolved against `root` when relative.
/// `None` when no read is a path this device can look at.
pub fn fingerprint(root: Option<&Path>, reads: &[String]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for read in reads {
        let read = read.trim();
        if read.is_empty() || read.contains("://") || read.starts_with("project:") {
            continue;
        }
        let path = Path::new(read);
        let abs: PathBuf = if path.is_absolute() {
            path.to_path_buf()
        } else {
            match root {
                Some(root) => root.join(path),
                // A relative read with nowhere to resolve it is not a path
                // this device can look at.
                None => continue,
            }
        };
        parts.push(format!("{read}={}", fingerprint_path(&abs)));
    }
    if parts.is_empty() {
        return None;
    }
    Some(hex(&sha256(parts.join("\n").as_bytes()))[..32].to_string())
}

/// One path's fingerprint: `missing`, or a hash of its content as git sees
/// it, else of its files.
fn fingerprint_path(abs: &Path) -> String {
    if !abs.exists() {
        return "missing".to_string();
    }
    let hashed = in_repository(abs).unwrap_or_else(|| on_disk(abs));
    hex(&sha256(hashed.as_bytes()))[..32].to_string()
}

/// The content of `abs` as git sees it: the index entries under it and the
/// content of every path there that differs from the index. `None` outside
/// a repository, or when git cannot be asked.
fn in_repository(abs: &Path) -> Option<String> {
    let dir = if abs.is_dir() { abs } else { abs.parent()? };
    let top = crate::identity::git_toplevel(dir)?;
    let rel = crate::paths::slash(abs.strip_prefix(&top).ok()?);
    let rel = if rel.is_empty() { "." } else { rel.as_str() };
    let index = crate::read::git::stdout(&["ls-files", "--stage", "--", rel], &top)?;
    let status = crate::read::git::stdout(
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--",
            rel,
        ],
        &top,
    )?;
    let mut out = String::new();
    out.push_str("index\n");
    out.push_str(&index);
    out.push_str("working\n");
    let mut changed: Vec<String> = status
        .lines()
        .filter(|l| l.len() > 3)
        .map(|l| {
            let path = &l[3..];
            // A rename line names both; the destination is what exists.
            path.rsplit(" -> ").next().unwrap_or(path).to_string()
        })
        .collect();
    changed.sort();
    changed.dedup();
    for p in changed {
        let full = top.join(&p);
        out.push_str(&p);
        out.push('=');
        out.push_str(&file_hash(&full));
        out.push('\n');
    }
    Some(out)
}

/// The content of every file under `abs` (or of `abs` itself), by path.
fn on_disk(abs: &Path) -> String {
    if abs.is_file() {
        return file_hash(abs);
    }
    let mut files: Vec<PathBuf> = Vec::new();
    walk(abs, &mut files);
    files.sort();
    let mut out = String::new();
    for (i, f) in files.iter().enumerate() {
        if i >= FILES_CAP {
            out.push_str("capped\n");
            break;
        }
        out.push_str(&crate::paths::slash(f.strip_prefix(abs).unwrap_or(f)));
        out.push('=');
        out.push_str(&file_hash(f));
        out.push('\n');
    }
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|n| n == ".git") {
            continue;
        }
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
        if out.len() > FILES_CAP {
            return;
        }
    }
}

fn file_hash(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => hex(&sha256(&bytes))[..16].to_string(),
        Err(_) => "unreadable".to_string(),
    }
}

/// How many days the judged check asks to be answered again after, from its
/// spec's `every_days`; seven when it does not say.
pub fn every_days(spec: &crate::spec::Spec) -> u64 {
    spec.0
        .get("every_days")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(DEFAULT_EVERY_DAYS)
}

/// How often a judged check is asked again when its spec does not say.
pub const DEFAULT_EVERY_DAYS: u64 = 7;

/// Why a judged check answered at `answered_at` (stamped `answered_fp`) is
/// due again now, or `None` when it is not: what it reads changed, or the
/// answer is older than the check asks to be re-asked after. A change can
/// only be claimed when both fingerprints exist; an answer stamped with
/// none, or reads this device cannot resolve, fall through to age alone.
pub fn due(
    check: &crate::store::Check,
    answered_at: &str,
    answered_fp: Option<&str>,
    root: Option<&Path>,
    now_unix: i64,
) -> Option<String> {
    if check.kind.is_readable() {
        return None;
    }
    let date = crate::clock::date(answered_at);
    if let Some(then) = answered_fp {
        if let Some(now) = fingerprint(root, &check.reads()) {
            if now != then {
                let reads: Vec<&str> = check
                    .declared_reads
                    .iter()
                    .map(String::as_str)
                    .filter(|r| !r.contains("://") && !r.starts_with("project:"))
                    .collect();
                return Some(format!(
                    "{} changed since the agent answered on {date}",
                    reads.join(", ")
                ));
            }
        }
    }
    let every = every_days(&check.spec);
    let answered = crate::clock::unix_seconds(answered_at)?;
    let days = (now_unix - answered).max(0) / 86_400;
    (days as u64 > every).then(|| {
        format!(
            "answered {} ago, asked again every {}",
            crate::verdict::plural(days as usize, "day"),
            crate::verdict::plural(every as usize, "day")
        )
    })
}

/// Seconds since the Unix epoch, now.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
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

    fn repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-readsfp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/errors")).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("src/errors/mod.rs"), "pub fn e() {}\n").unwrap();
        std::fs::write(dir.join("README.md"), "hi\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "first"]);
        dir
    }

    fn judged(reads: &[&str], every_days: Option<u64>) -> crate::store::Check {
        let spec = match every_days {
            Some(d) => serde_json::json!({ "every_days": d }),
            None => serde_json::json!({}),
        };
        crate::store::Check {
            id: 1,
            source_id: 1,
            label: String::new(),
            asks: "are the error messages friendly".into(),
            proposition_fp: String::new(),
            kind: crate::Kind::Judged,
            spec: crate::spec::Spec(spec),
            retired_at: None,
            substrate_fp: None,
            declared_reads: reads.iter().map(|r| r.to_string()).collect(),
            trust: "trusted".into(),
            covers: None,
            gap: None,
            statement: None,
        }
    }

    #[test]
    fn the_fingerprint_moves_with_content_and_not_with_time() {
        let root = repo("content");
        let reads = vec!["src/errors/".to_string()];
        let a = fingerprint(Some(&root), &reads).unwrap();
        // Touching without changing: the same.
        std::fs::write(root.join("src/errors/mod.rs"), "pub fn e() {}\n").unwrap();
        assert_eq!(fingerprint(Some(&root), &reads).unwrap(), a);
        // A change elsewhere in the repository: the same.
        std::fs::write(root.join("README.md"), "changed\n").unwrap();
        assert_eq!(fingerprint(Some(&root), &reads).unwrap(), a);
        // An uncommitted edit under the read: different.
        std::fs::write(root.join("src/errors/mod.rs"), "pub fn e() { panic!() }\n").unwrap();
        let b = fingerprint(Some(&root), &reads).unwrap();
        assert_ne!(a, b);
        // Committed: still different from the first, and a new untracked
        // file under it moves it again.
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "second"]);
        let c = fingerprint(Some(&root), &reads).unwrap();
        assert_ne!(a, c);
        std::fs::write(root.join("src/errors/new.rs"), "").unwrap();
        assert_ne!(fingerprint(Some(&root), &reads).unwrap(), c);
    }

    #[test]
    fn checking_out_an_older_commit_moves_the_fingerprint_back() {
        // The case a timestamp misses: the answer is newer than every
        // commit, yet the tree under the read is different.
        let root = repo("branch");
        let reads = vec!["src/errors".to_string()];
        let first = fingerprint(Some(&root), &reads).unwrap();
        std::fs::write(root.join("src/errors/mod.rs"), "v2\n").unwrap();
        git(&root, &["commit", "-q", "-am", "v2"]);
        let second = fingerprint(Some(&root), &reads).unwrap();
        assert_ne!(first, second);
        git(&root, &["checkout", "-q", "HEAD~1"]);
        assert_eq!(fingerprint(Some(&root), &reads).unwrap(), first);
    }

    #[test]
    fn reads_that_are_not_paths_here_give_no_fingerprint() {
        let root = repo("nopath");
        assert_eq!(
            fingerprint(
                Some(&root),
                &["https://example.com".into(), "project:crag".into()]
            ),
            None
        );
        // A relative read with no root cannot be looked at either.
        assert_eq!(fingerprint(None, &["src/errors/".into()]), None);
        // A missing path is a fingerprint (of its absence), not none.
        assert!(fingerprint(Some(&root), &["gone/".into()]).is_some());
    }

    #[test]
    fn outside_a_repository_the_content_still_decides() {
        let dir = std::env::temp_dir().join(format!("crag-readsfp-plain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("docs/a.md"), "a\n").unwrap();
        let reads = vec!["docs".to_string()];
        let a = fingerprint(Some(&dir), &reads).unwrap();
        std::fs::write(dir.join("docs/a.md"), "b\n").unwrap();
        assert_ne!(fingerprint(Some(&dir), &reads).unwrap(), a);
    }

    #[test]
    fn due_names_the_change_or_the_age_and_is_quiet_otherwise() {
        let root = repo("due");
        let check = judged(&["src/errors/"], None);
        let answered_fp = fingerprint(Some(&root), &check.reads());
        let now = now_unix();
        let at = crate::store::record::utcnow_iso();
        assert_eq!(
            due(&check, &at, answered_fp.as_deref(), Some(&root), now),
            None,
            "nothing changed, answered just now"
        );
        std::fs::write(root.join("src/errors/mod.rs"), "changed\n").unwrap();
        let why = due(&check, &at, answered_fp.as_deref(), Some(&root), now).unwrap();
        assert_eq!(
            why,
            format!(
                "src/errors/ changed since the agent answered on {}",
                crate::clock::date(&at)
            )
        );
        // No fingerprint on the answer: a change cannot be claimed; age can.
        let old = "2026-01-01T00:00:00.000000+00:00";
        let why = due(&check, old, None, Some(&root), now).unwrap();
        assert!(
            why.starts_with("answered ") && why.ends_with(", asked again every 7 days"),
            "{why}"
        );
        let patient = judged(&["src/errors/"], Some(10_000));
        assert_eq!(due(&patient, old, None, Some(&root), now), None);
        // A kind crag reads is never due this way.
        let mut readable = judged(&["src/errors/"], None);
        readable.kind = crate::Kind::Path;
        assert_eq!(due(&readable, old, None, Some(&root), now), None);
    }
}
