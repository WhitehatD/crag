//! Where the thing a failing check reads went.
//!
//! A `path`, `file_contains` or `config_key` reading that no longer finds
//! what its claim names is most useful with one more fact beside it: the file
//! was renamed, and to what; the commit that took the pattern out of the file,
//! and where that same commit put it; another config file sets the key.
//!
//! What is said about a pattern comes only from the commit that removed it:
//! never from a search of the whole repository, which finds the pattern in
//! whatever file happens to mention it (a test, a doc) and presents that as
//! where it went. That fact is looked for ONCE, when the failing
//! reading is recorded, bounded to [`BUDGET`] in all, and stored on the
//! result row (`check_results.whereabouts`) so every later render reads it
//! instead of asking git again. A reading that cannot be looked into in time
//! carries no whereabouts at all, never a guess.

use crate::reply::{CheckResult, Outcome};
use crate::spec::{Kind, Spec};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most one search for where something went may take, every git call
/// and file read included.
#[cfg(not(test))]
pub const BUDGET: Duration = Duration::from_millis(700);
/// Under test the suite runs many git processes at once: a search that
/// finds its answer must not be cut off by a loaded machine.
#[cfg(test)]
pub const BUDGET: Duration = Duration::from_secs(10);

/// How many places a moved pattern or key is reported in.
const PLACES: usize = 3;

/// One commit, as a sentence names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRef {
    pub commit: String,
    /// `YYYY-MM-DD`, the commit's author date.
    pub date: String,
    pub subject: String,
}

/// A path a moved pattern or key was found at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

/// A rename: the path the target now lives at, and the commit that moved it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Renamed {
    pub path: String,
    pub commit: CommitRef,
}

/// Where a missing target went. At most one of the four is set; a search
/// that found nothing to say is no whereabouts at all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Whereabouts {
    /// The short HEAD the search ran at. A later failing reading at the same
    /// HEAD reuses these whereabouts instead of searching again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// `path`: the commit that renamed the target, and its new path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_to: Option<Renamed>,
    /// `path`: the commit that deleted the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_in: Option<CommitRef>,
    /// `file_contains`: where the change that removed the pattern added it
    /// ([`Whereabouts::changed_in`]); `config_key`: the sibling config files
    /// that set the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub now_in: Vec<Place>,
    /// `file_contains`: the commit that took the pattern out of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_in: Option<CommitRef>,
    /// `file_contains`: the pattern left the file in the working tree, not
    /// yet committed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncommitted: bool,
    /// Read from rows an older engine stored: nothing in the repository
    /// contained the pattern. Never set now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nowhere: bool,
}

impl Whereabouts {
    /// Whether the search found anything to say.
    pub fn says_something(&self) -> bool {
        self.renamed_to.is_some()
            || self.deleted_in.is_some()
            || self.changed_in.is_some()
            || self.uncommitted
            || !self.now_in.is_empty()
            || self.nowhere
    }

    /// The stored JSON: what was found, or that a search at `at` found
    /// nothing (so it is not run again at that HEAD). `None` for a value
    /// that records neither.
    pub fn to_json(&self) -> Option<String> {
        (self.says_something() || self.at.is_some())
            .then(|| serde_json::to_string(self).ok())
            .flatten()
    }

    /// A stored value read back; `None` for anything that does not parse.
    pub fn parse(stored: &str) -> Option<Self> {
        serde_json::from_str(stored).ok()
    }
}

/// Whether a reading of `kind` is one whose whereabouts are looked for: a
/// `path`, `file_contains` or `config_key` claim that something IS there,
/// read and found without it.
pub fn wanted(kind: Kind, spec: &Spec, result: &CheckResult) -> bool {
    if !kind.reads_a_path() || spec.expect() != crate::spec::Expect::Present {
        return false;
    }
    match result.outcome {
        Outcome::Missing => true,
        Outcome::Found => {
            kind == Kind::FileContains
                && result.reply.as_deref().is_none_or(|r| r.trim().is_empty())
        }
        Outcome::Unreachable => false,
    }
}

/// The repository a check's path is read in, and the path inside it.
/// `root` is the project's root on this device when the spec is relative.
pub fn locate(spec: &Spec, root: Option<&Path>) -> Option<(PathBuf, String)> {
    let raw = crate::read::file::spec_path(spec)?;
    let p = Path::new(raw);
    let absolute = p.is_absolute() || raw.as_bytes().get(1) == Some(&b':');
    if !absolute {
        let rel = raw
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string();
        return Some((root?.to_path_buf(), rel));
    }
    // The nearest directory that still exists says which repository this is.
    let mut probe = p.parent();
    while let Some(dir) = probe {
        if dir.is_dir() {
            break;
        }
        probe = dir.parent();
    }
    let top = crate::identity::git_toplevel(probe?)?;
    let rel = crate::paths::slash(p.strip_prefix(&top).ok()?)
        .trim_end_matches('/')
        .to_string();
    (!rel.is_empty()).then_some((top, rel))
}

/// Look for where the target of a failing `kind` reading went, under `root`
/// at `rel`, within [`BUDGET`]. `None` when it could not be looked into in
/// time; a search that found nothing says so with only `at` set.
pub fn find(root: &Path, rel: &str, kind: Kind, spec: &Spec) -> Option<Whereabouts> {
    let until = Instant::now() + BUDGET;
    let at = bounded_git(root, &["rev-parse", "--short", "HEAD"], until)
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut found = match kind {
        Kind::Path => moved_path(root, rel, until)?,
        Kind::FileContains => moved_pattern(root, rel, spec, until)?,
        Kind::ConfigKey => moved_key(root, rel, spec, until)?,
        _ => return None,
    };
    found.at = at;
    Some(found)
}

/// The whereabouts of a failing reading of `kind`/`spec`, whose relative
/// paths resolve under `root`: the ones `previous` kept when they were
/// searched at the HEAD the repository is at now, else a new search.
/// `None` when the reading is not one that looks ([`wanted`]), the path is
/// in no repository here, or the search ran out of time.
pub fn of_reading(
    kind: Kind,
    spec: &Spec,
    result: &CheckResult,
    root: Option<&Path>,
    previous: impl FnOnce() -> Option<Whereabouts>,
) -> Option<Whereabouts> {
    if !wanted(kind, spec, result) {
        return None;
    }
    let (repo, rel) = locate(spec, root)?;
    let head = crate::identity::head_short(&repo);
    if let Some(prev) = previous() {
        if head.is_some() && prev.at == head {
            return Some(prev);
        }
    }
    find(&repo, &rel, kind, spec)
}

/// `spec` read at the path its file was renamed to (`w.renamed_to`), in the
/// same form: repository-relative when it was relative, absolute under the
/// repository when it was absolute. `None` when nothing was renamed or the
/// spec reads a glob, not one file.
pub fn moved_spec(spec: &Spec, w: &Whereabouts, root: Option<&Path>) -> Option<Spec> {
    let to = w.renamed_to.as_ref()?;
    if spec.glob().is_some() {
        return None;
    }
    let (repo, _) = locate(spec, root)?;
    let raw = crate::read::file::spec_path(spec)?;
    let absolute = Path::new(raw).is_absolute() || raw.as_bytes().get(1) == Some(&b':');
    let new = if absolute {
        crate::paths::slash(repo.join(&to.path))
    } else {
        // A relative spec reads under the project root, which `locate`
        // returned as the repository: the same form either way.
        to.path.clone()
    };
    let mut v = spec.0.clone();
    v["path"] = serde_json::Value::String(new);
    Some(Spec(v))
}

/// The output of one git call that ran to completion.
struct GitOut {
    code: Option<i32>,
    stdout: String,
}

/// `git <args>` in `cwd`, killed at `until`. `None` when it could not start,
/// or did not finish in time.
fn bounded_git(cwd: &Path, args: &[&str], until: Instant) -> Option<GitOut> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    if Instant::now() >= until {
        return None;
    }
    let mut child = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    // Read on another thread so a full pipe never stalls the wait below.
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        buf
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().ok()?;
                return Some(GitOut {
                    code: status.code(),
                    stdout: String::from_utf8_lossy(&bytes).into_owned(),
                });
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// The commit a path last left the tree in, renamed or deleted.
fn moved_path(root: &Path, rel: &str, until: Instant) -> Option<Whereabouts> {
    let log = bounded_git(
        root,
        &[
            "log",
            "-1",
            "--no-renames",
            "--diff-filter=D",
            "--format=%h",
            "--",
            rel,
        ],
        until,
    )?;
    let commit = log.stdout.trim().to_string();
    if commit.is_empty() {
        // Never committed and gone, or never there: nothing to say.
        return Some(Whereabouts::default());
    }
    let show = bounded_git(
        root,
        &[
            "show",
            "-M",
            "--name-status",
            "--format=%h%x09%as%x09%s",
            &commit,
        ],
        until,
    )?;
    let mut lines = show.stdout.lines();
    let head = lines.next()?;
    let mut parts = head.splitn(3, '\t');
    let commit = CommitRef {
        commit: parts.next()?.to_string(),
        date: parts.next().unwrap_or_default().to_string(),
        subject: parts.next().unwrap_or_default().to_string(),
    };
    let dir = format!("{rel}/");
    for line in lines {
        let cols: Vec<&str> = line.split('\t').collect();
        match cols.as_slice() {
            [status, old, new] if status.starts_with('R') && *old == rel => {
                return Some(Whereabouts {
                    renamed_to: Some(Renamed {
                        path: new.to_string(),
                        commit,
                    }),
                    ..Whereabouts::default()
                });
            }
            // A directory moved: its new name is the new path less the part
            // under the old directory.
            [status, old, new] if status.starts_with('R') && old.starts_with(&dir) => {
                let tail = &old[dir.len()..];
                if let Some(base) = new.strip_suffix(tail) {
                    return Some(Whereabouts {
                        renamed_to: Some(Renamed {
                            path: base.trim_end_matches('/').to_string(),
                            commit,
                        }),
                        ..Whereabouts::default()
                    });
                }
            }
            _ => {}
        }
    }
    Some(Whereabouts {
        deleted_in: Some(commit),
        ..Whereabouts::default()
    })
}

/// The commit that took a `file_contains` pattern out of `rel`, and the
/// lines that same commit added it on, at most [`PLACES`]. The working tree
/// is the change when the file in it no longer has the pattern but HEAD's
/// does. Nothing outside that one change is looked at.
fn moved_pattern(root: &Path, rel: &str, spec: &Spec, until: Instant) -> Option<Whereabouts> {
    let pattern = spec.non_empty("pattern")?;
    let source = if spec.match_mode() == crate::spec::MatchMode::Regex {
        pattern.to_string()
    } else {
        regex::escape(pattern)
    };
    let rx = regex::RegexBuilder::new(&source)
        .case_insensitive(spec.bool("ignore_case"))
        .build()
        .ok()?;

    // Uncommitted: HEAD's file has the pattern and the working tree's does not.
    let at_head = bounded_git(root, &["show", &format!("HEAD:{rel}")], until)?;
    // The file itself moved: its new path, which the check is read at again
    // ([`moved_spec`]) before anything says the pattern is gone.
    if at_head.code != Some(0) {
        if let Some(w) = moved_path(root, rel, until).filter(|w| w.renamed_to.is_some()) {
            return Some(w);
        }
    }
    if at_head.code == Some(0) && at_head.stdout.lines().any(|l| rx.is_match(l)) {
        let diff = bounded_git(root, &["diff", "-U0", "--no-color", "HEAD"], until)?;
        return Some(Whereabouts {
            uncommitted: true,
            now_in: added_lines(&diff.stdout, &rx, rel),
            ..Whereabouts::default()
        });
    }

    // Committed: the newest commit that changed the pattern's lines in the file.
    let pick = format!("-G{source}");
    let mut args = vec!["log", "-1", "--format=%h%x09%as%x09%s", pick.as_str()];
    if spec.bool("ignore_case") {
        args.push("--regexp-ignore-case");
    }
    args.extend(["--", rel]);
    let log = bounded_git(root, &args, until)?;
    let head = log.stdout.lines().next().unwrap_or_default();
    if head.is_empty() {
        return Some(Whereabouts::default());
    }
    let mut parts = head.splitn(3, '\t');
    let commit = CommitRef {
        commit: parts.next()?.to_string(),
        date: parts.next().unwrap_or_default().to_string(),
        subject: parts.next().unwrap_or_default().to_string(),
    };
    let show = bounded_git(
        root,
        &["show", "-U0", "--no-color", "--format=", &commit.commit],
        until,
    )?;
    Some(Whereabouts {
        now_in: added_lines(&show.stdout, &rx, rel),
        changed_in: Some(commit),
        ..Whereabouts::default()
    })
}

/// The lines a unified diff with no context adds that match `rx`, outside
/// `rel` (the file the pattern left), each with its file and new line number.
fn added_lines(diff: &str, rx: &regex::Regex, rel: &str) -> Vec<Place> {
    let mut out = Vec::new();
    let mut file: Option<String> = None;
    let mut line = 0usize;
    for l in diff.lines() {
        if let Some(path) = l.strip_prefix("+++ ") {
            file = path.strip_prefix("b/").map(str::to_string);
            continue;
        }
        if l.starts_with("--- ") {
            continue;
        }
        if let Some(hunk) = l.strip_prefix("@@ ") {
            // `@@ -a,b +c,d @@`: the new side starts at c.
            line = hunk
                .split_whitespace()
                .find_map(|w| w.strip_prefix('+'))
                .and_then(|w| w.split(',').next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            continue;
        }
        if let Some(added) = l.strip_prefix('+') {
            if let Some(f) = file.as_deref().filter(|f| *f != rel) {
                if rx.is_match(added) && out.len() < PLACES {
                    out.push(Place {
                        path: f.to_string(),
                        line: Some(line),
                    });
                }
            }
            line += 1;
        }
    }
    out
}

/// The sibling config files, of the same extension, that set the key.
fn moved_key(root: &Path, rel: &str, spec: &Spec, until: Instant) -> Option<Whereabouts> {
    let key = spec.non_empty("key")?;
    let leaf = key.rsplit('.').next().unwrap_or(key);
    let file = root.join(rel);
    let dir = file.parent()?;
    let ext = file.extension()?.to_string_lossy().to_lowercase();
    let mut siblings: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file() && *p != file)
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.to_string_lossy().to_lowercase() == ext)
        })
        .collect();
    siblings.sort();
    let mut now_in = Vec::new();
    for sibling in siblings {
        if Instant::now() >= until || now_in.len() >= PLACES {
            break;
        }
        let Ok(text) = std::fs::read_to_string(&sibling) else {
            continue;
        };
        let crate::read::config::Loaded::Ok(doc) = crate::read::config::load(&sibling, &text)
        else {
            continue;
        };
        if crate::read::config::dig(&doc, key).is_some() || has_leaf(&doc, leaf) {
            let path = sibling
                .strip_prefix(root)
                .map(crate::paths::slash)
                .unwrap_or_else(|_| crate::paths::slash(&sibling));
            now_in.push(Place { path, line: None });
        }
    }
    Some(Whereabouts {
        now_in,
        ..Whereabouts::default()
    })
}

/// Whether a key named `leaf` appears anywhere in `doc`.
fn has_leaf(doc: &serde_json::Value, leaf: &str) -> bool {
    match doc {
        serde_json::Value::Object(map) => {
            map.contains_key(leaf) || map.values().any(|v| has_leaf(v, leaf))
        }
        serde_json::Value::Array(items) => items.iter().any(|v| has_leaf(v, leaf)),
        _ => false,
    }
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

    /// A repository with `src/index.ts` (holding `hook failed`) and
    /// `settings.toml` (holding `server.port`), committed.
    fn repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-where-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(
            dir.join("src/index.ts"),
            "export const x = 1;\n// hook failed\n",
        )
        .unwrap();
        std::fs::write(dir.join("settings.toml"), "[server]\nport = 8786\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "first"]);
        dir
    }

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }

    /// Real git on Windows can be slow to start; the tests allow it the
    /// whole budget several times over by retrying once.
    fn find_twice(root: &Path, rel: &str, kind: Kind, s: &Spec) -> Option<Whereabouts> {
        find(root, rel, kind, s).or_else(|| find(root, rel, kind, s))
    }

    #[test]
    fn a_renamed_file_names_its_new_path_and_the_commit() {
        let dir = repo("rename");
        git(&dir, &["mv", "src/index.ts", "src/main.ts"]);
        git(
            &dir,
            &["commit", "-q", "-m", "move the entry point to main.ts"],
        );
        let w = find_twice(
            &dir,
            "src/index.ts",
            Kind::Path,
            &spec(serde_json::json!({})),
        )
        .unwrap();
        let r = w.renamed_to.unwrap();
        assert_eq!(r.path, "src/main.ts");
        assert_eq!(r.commit.subject, "move the entry point to main.ts");
        assert_eq!(r.commit.date.len(), 10);
        assert!(w.at.is_some());
    }

    #[test]
    fn a_pattern_in_a_renamed_file_names_the_new_path_to_read_it_at() {
        let dir = repo("rename-pattern");
        std::fs::create_dir_all(dir.join("src/entry")).unwrap();
        git(&dir, &["mv", "src/index.ts", "src/entry/mod.ts"]);
        git(&dir, &["commit", "-q", "-m", "entry becomes a module"]);
        let s = spec(serde_json::json!({ "path": "src/index.ts", "pattern": "hook failed" }));
        let w = find_twice(&dir, "src/index.ts", Kind::FileContains, &s).unwrap();
        assert_eq!(w.renamed_to.as_ref().unwrap().path, "src/entry/mod.ts");
        let moved = moved_spec(&s, &w, Some(&dir)).unwrap();
        assert_eq!(moved.0["path"], "src/entry/mod.ts");
        assert_eq!(moved.0["pattern"], "hook failed");
        let abs = spec(serde_json::json!({
            "path": crate::paths::slash(dir.join("src/index.ts")),
            "pattern": "hook failed",
        }));
        let moved = moved_spec(&abs, &w, None).unwrap();
        assert!(
            moved.0["path"]
                .as_str()
                .unwrap()
                .ends_with("/src/entry/mod.ts"),
            "{moved:?}"
        );
    }

    #[test]
    fn a_deleted_file_names_the_commit_that_deleted_it() {
        let dir = repo("delete");
        git(&dir, &["rm", "-q", "src/index.ts"]);
        git(&dir, &["commit", "-q", "-m", "drop the old entry"]);
        let w = find_twice(
            &dir,
            "src/index.ts",
            Kind::Path,
            &spec(serde_json::json!({})),
        )
        .unwrap();
        assert_eq!(w.deleted_in.unwrap().subject, "drop the old entry");
        assert!(w.renamed_to.is_none());
    }

    #[test]
    fn a_moved_directory_names_its_new_directory() {
        let dir = repo("dir");
        git(&dir, &["mv", "src", "lib"]);
        git(&dir, &["commit", "-q", "-m", "src is lib now"]);
        let w = find_twice(&dir, "src", Kind::Path, &spec(serde_json::json!({}))).unwrap();
        assert_eq!(w.renamed_to.unwrap().path, "lib");
    }

    #[test]
    fn a_pattern_moved_in_a_commit_names_that_commit_and_where_it_put_it() {
        let dir = repo("pattern");
        // A test file mentions the pattern too: it is never offered as where
        // the pattern went, because the commit that moved it did not touch it.
        std::fs::write(dir.join("src/test.ts"), "expect('hook failed')\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "a test"]);
        std::fs::write(dir.join("src/index.ts"), "export const x = 1;\n").unwrap();
        std::fs::write(dir.join("src/main.ts"), "a\nb\n// hook failed\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "move the hook message"]);
        let s = spec(serde_json::json!({ "path": "src/index.ts", "pattern": "hook failed" }));
        let w = find_twice(&dir, "src/index.ts", Kind::FileContains, &s).unwrap();
        assert_eq!(
            w.changed_in.as_ref().unwrap().subject,
            "move the hook message"
        );
        assert_eq!(
            w.now_in,
            vec![Place {
                path: "src/main.ts".into(),
                line: Some(3)
            }]
        );
        assert!(!w.uncommitted && !w.nowhere);
    }

    #[test]
    fn a_pattern_removed_with_nothing_in_its_place_names_only_the_commit() {
        let dir = repo("removed");
        std::fs::write(dir.join("src/other.ts"), "// hook failed, says the doc\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "a doc"]);
        std::fs::write(dir.join("src/index.ts"), "export const x = 1;\n").unwrap();
        git(&dir, &["commit", "-qam", "drop the message"]);
        let s = spec(serde_json::json!({ "path": "src/index.ts", "pattern": "hook failed" }));
        let w = find_twice(&dir, "src/index.ts", Kind::FileContains, &s).unwrap();
        assert_eq!(w.changed_in.as_ref().unwrap().subject, "drop the message");
        assert!(
            w.now_in.is_empty(),
            "src/other.ts was not part of the change: {w:?}"
        );
    }

    #[test]
    fn a_pattern_removed_in_the_working_tree_says_so_and_where_the_tree_added_it() {
        let dir = repo("uncommitted");
        std::fs::write(dir.join("src/index.ts"), "export const x = 1;\n").unwrap();
        std::fs::write(dir.join("src/main.ts"), "// hook failed\n").unwrap();
        git(&dir, &["add", "src/main.ts"]);
        let s = spec(serde_json::json!({ "path": "src/index.ts", "pattern": "hook failed" }));
        let w = find_twice(&dir, "src/index.ts", Kind::FileContains, &s).unwrap();
        assert!(w.uncommitted, "{w:?}");
        assert!(w.changed_in.is_none());
        assert_eq!(w.now_in[0].path, "src/main.ts");
    }

    #[test]
    fn a_key_another_sibling_sets_is_named() {
        let dir = repo("key");
        std::fs::write(dir.join("settings.toml"), "[server]\n").unwrap();
        std::fs::write(dir.join("config.toml"), "[server]\nport = 8786\n").unwrap();
        let s = spec(serde_json::json!({ "path": "settings.toml", "key": "server.port" }));
        let w = find_twice(&dir, "settings.toml", Kind::ConfigKey, &s).unwrap();
        assert_eq!(w.now_in[0].path, "config.toml");
    }

    #[test]
    fn a_reading_that_holds_or_a_prohibition_is_never_looked_into() {
        let present = spec(serde_json::json!({ "path": "a" }));
        let absent = spec(serde_json::json!({ "path": "a", "expect": "absent" }));
        let missing = CheckResult::missing("r".into(), "gone");
        let found = CheckResult::found("file".into(), "r".into(), None);
        assert!(wanted(Kind::Path, &present, &missing));
        assert!(!wanted(Kind::Path, &present, &found));
        assert!(!wanted(Kind::Path, &absent, &missing));
        assert!(!wanted(Kind::Port, &present, &missing));
        let empty = CheckResult::found(String::new(), "r".into(), None);
        assert!(wanted(Kind::FileContains, &present, &empty));
    }

    #[test]
    fn whereabouts_round_trip_through_their_stored_json() {
        let w = Whereabouts {
            at: Some("abc1234".into()),
            now_in: vec![Place {
                path: "a.rs".into(),
                line: Some(4),
            }],
            ..Whereabouts::default()
        };
        let json = w.to_json().unwrap();
        assert_eq!(Whereabouts::parse(&json), Some(w));
        assert_eq!(Whereabouts::default().to_json(), None);
        // A search that found nothing is kept, so it is not run again.
        let searched = Whereabouts {
            at: Some("abc1234".into()),
            ..Whereabouts::default()
        };
        assert!(searched.to_json().is_some());
        assert!(!searched.says_something());
    }
}
