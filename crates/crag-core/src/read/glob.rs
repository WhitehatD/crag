//! `file_contains` over a directory: a spec with a `glob` searches every file
//! under `path` whose path relative to `path` matches the glob.
//!
//! `{path: "crates", glob: "**/*.rs", pattern: "unsafe"}` is "some Rust file
//! under crates/ says unsafe"; with `expect: absent` it is "no Rust file under
//! crates/ says unsafe". The reply is the matching lines, each prefixed with
//! the file it is in (`crates/a/src/lib.rs: unsafe fn x()`), at most twenty
//! and then a count of the rest; line numbers ride in the reading's
//! locations, never in the reply, for the same reason as a single file's
//! (`line_match_reply` in [`crate::read::file`]). An empty reply is a
//! directory read whole with nothing matching.
//!
//! Which files: inside a git repository, the ones `git ls-files` names —
//! tracked, plus untracked ones `.gitignore` does not exclude — so a build
//! directory or a vendored tree is never searched. Outside one, a walk that
//! skips `.git` and never follows a symbolic link. In the past, the blobs of
//! the directory's tree at that commit. Every source hands its files to one
//! [`Search`], so now and then cannot mean two different things.
//!
//! Bounded: at most [`MAX_FILES`] files are read, none over
//! [`FILE_READ_CAP`](file::FILE_READ_CAP) (a larger one is left unread, "too large"), and at most
//! [`MAX_TOTAL_BYTES`] in all. A search cut
//! short by a bound that found a match has found it; one that found none has
//! not read the directory, and says so instead of answering `found` with
//! nothing.

use crate::read::file::{self, Found};
use crate::reply::CheckResult;
use crate::spec::Spec;
use regex::Regex;
use std::path::Path;

/// Files read by one glob search, at most.
pub const MAX_FILES: usize = 2000;

/// Bytes read by one glob search, at most, across every file.
pub const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// Directory entries a walk outside git visits before it gives up — the
/// bound on listing, as [`MAX_FILES`] is on reading.
const MAX_WALKED: usize = 100_000;

/// A compiled glob: `*` any run of characters within one path segment, `?`
/// one such character, `**` any number of whole segments (`**/` may match
/// none), `[abc]` / `[!abc]` a character class, `{a,b}` either alternative.
/// Matched against a `/`-separated path relative to the spec's `path`, whole
/// and case-sensitively.
#[derive(Debug, Clone)]
pub struct Glob(Regex);

impl Glob {
    pub fn new(glob: &str) -> Result<Self, String> {
        let glob = glob.trim();
        let glob = glob.strip_prefix("./").unwrap_or(glob);
        if glob.is_empty() {
            return Err("is empty".into());
        }
        if glob.starts_with('/') || glob.split('/').any(|seg| seg == "..") {
            return Err("must stay under \"path\": no leading / and no ..".into());
        }
        let chars: Vec<char> = glob.chars().collect();
        let mut rx = String::from("^");
        let mut in_brace = false;
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            match c {
                '*' if chars.get(i + 1) == Some(&'*') => {
                    let at_start = i == 0 || chars[i - 1] == '/';
                    match chars.get(i + 2) {
                        Some('/') if at_start => {
                            rx.push_str("(?:[^/]*/)*");
                            i += 3;
                            continue;
                        }
                        None if at_start => rx.push_str(".*"),
                        _ => rx.push_str("[^/]*"),
                    }
                    i += 2;
                    continue;
                }
                '*' => rx.push_str("[^/]*"),
                '?' => rx.push_str("[^/]"),
                '[' => {
                    let close = chars[i + 1..]
                        .iter()
                        .enumerate()
                        .skip(1)
                        .find(|(_, &c)| c == ']')
                        .map(|(at, _)| i + 1 + at)
                        .ok_or("has an unclosed [")?;
                    rx.push('[');
                    let mut inner = &chars[i + 1..close];
                    if let Some(('!' | '^', rest)) = inner.split_first() {
                        rx.push('^');
                        inner = rest;
                    }
                    for &ch in inner {
                        if matches!(ch, '\\' | '[' | '&' | '~') {
                            rx.push('\\');
                        }
                        rx.push(ch);
                    }
                    rx.push(']');
                    i = close + 1;
                    continue;
                }
                '{' if !in_brace => {
                    in_brace = true;
                    rx.push_str("(?:");
                }
                '{' => return Err("nests { inside {".into()),
                ',' if in_brace => rx.push('|'),
                '}' if in_brace => {
                    in_brace = false;
                    rx.push(')');
                }
                _ => rx.push_str(&regex::escape(&c.to_string())),
            }
            i += 1;
        }
        if in_brace {
            return Err("has an unclosed {".into());
        }
        rx.push('$');
        Regex::new(&rx).map(Glob).map_err(|e| e.to_string())
    }

    /// Whether `rel` — `/`-separated, relative to the spec's `path` — is one
    /// of the files this glob names.
    pub fn matches(&self, rel: &str) -> bool {
        self.0.is_match(rel)
    }
}

/// The files under `dir` in the working tree, `/`-separated and relative to
/// `dir`, sorted — every one, before any glob. `Err` when the directory
/// cannot be listed.
pub fn list_now(dir: &Path) -> Result<Vec<String>, String> {
    if let Some(files) = list_with_git(dir) {
        return Ok(files);
    }
    walk(dir)
}

/// `git ls-files` in `dir`: tracked files and untracked ones the ignore rules
/// do not exclude, relative to `dir`. `None` when git is not installed or
/// `dir` is not inside a work tree.
fn list_with_git(dir: &Path) -> Option<Vec<String>> {
    let out = crate::read::git::run(
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            ".",
        ],
        dir,
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let mut files: Vec<String> = out
        .stdout
        .split(|&b| b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    files.sort();
    files.dedup();
    Some(files)
}

/// Every file under `dir`, found by walking it: `.git` is skipped and a
/// symbolic link is never followed, so a walk cannot leave the directory or
/// loop.
fn walk(dir: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    let mut visited = 0usize;
    while let Some((at, rel)) = pending.pop() {
        let listing = std::fs::read_dir(&at).map_err(|e| {
            format!(
                "{} cannot be listed: {e}",
                if rel.is_empty() {
                    "the directory"
                } else {
                    &rel
                }
            )
        })?;
        for entry in listing.filter_map(std::result::Result::ok) {
            visited += 1;
            if visited > MAX_WALKED {
                return Err(format!(
                    "more than {MAX_WALKED} entries under the directory; narrow \"path\""
                ));
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if kind.is_dir() && name != ".git" {
                pending.push((entry.path(), child));
            } else if kind.is_file() {
                files.push(child);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// One glob search in progress: files are handed to it in order and it keeps
/// the matching lines, the counts and the first reason the directory could
/// not be read whole.
pub(crate) struct Search {
    test: file::LineTest,
    hits: Vec<(usize, String)>,
    read: usize,
    bytes: usize,
    /// Why some of the directory went unsearched, and whether that is the
    /// glob's breadth (a bound on the whole search) rather than one file.
    unsearched: Option<(String, bool)>,
}

impl Search {
    /// `Err` with the reason when the spec's pattern does not compile.
    pub(crate) fn new(spec: &Spec) -> Result<Self, String> {
        let test = file::line_matcher(
            spec.str("pattern").unwrap_or_default(),
            spec.match_mode(),
            spec.bool("ignore_case"),
        )?;
        Ok(Self {
            test,
            hits: Vec::new(),
            read: 0,
            bytes: 0,
            unsearched: None,
        })
    }

    /// Whether a bound has stopped the search: nothing more is read. The
    /// byte bound stops it at the first file that would cross it, so a
    /// search that read exactly [`MAX_TOTAL_BYTES`] and had nothing left is
    /// not cut short.
    pub(crate) fn done(&self) -> bool {
        self.read >= MAX_FILES || self.bytes > MAX_TOTAL_BYTES
    }

    /// The files a glob named, before any was read: more than [`MAX_FILES`]
    /// and only the first are read.
    pub(crate) fn named(&mut self, count: usize) {
        if count > MAX_FILES && self.unsearched.is_none() {
            self.unsearched = Some((
                format!(
                    "{count} files match; only the first {MAX_FILES} are read — narrow the glob"
                ),
                true,
            ));
        }
    }

    /// Search one file, `display` being how the reply names it.
    pub(crate) fn add(&mut self, display: &str, found: Found) {
        if self.done() {
            return;
        }
        let bytes = match file::sized(found) {
            Found::File(bytes) => bytes,
            Found::Missing | Found::Directory => return,
            Found::Unreadable(why) => {
                self.unsearched
                    .get_or_insert((format!("{display} could not be read: {why}"), false));
                return;
            }
            Found::TooLarge(len) => {
                self.unsearched
                    .get_or_insert((format!("{display} is {}", file::too_large(len)), false));
                return;
            }
        };
        let size = bytes.len();
        if self.bytes + size > MAX_TOTAL_BYTES {
            self.bytes = MAX_TOTAL_BYTES + 1;
            self.unsearched = Some((
                format!(
                    "the files match more than the {}MB a glob search reads — narrow the glob",
                    MAX_TOTAL_BYTES / (1024 * 1024)
                ),
                true,
            ));
            return;
        }
        self.bytes += size;
        self.read += 1;
        let hits = file::lines_matching(&file::text(&bytes), &self.test);
        self.hits.extend(
            hits.into_iter()
                .map(|(line, text)| (line, format!("{display}: {text}"))),
        );
    }

    /// The reading: `found` with the matching lines when any file matched,
    /// `found` with nothing when every named file was read and none did,
    /// `unreachable` when some went unread and nothing matched in the rest.
    pub(crate) fn finish(self, receipt: String, under: &str, glob: &str) -> CheckResult {
        let receipt = format!(
            "{receipt}: {} file{} read under {under} matching {glob}",
            self.read,
            if self.read == 1 { "" } else { "s" }
        );
        match self.unsearched {
            Some((why, broad)) if self.hits.is_empty() => {
                if broad {
                    CheckResult::malformed(receipt, &why)
                } else {
                    CheckResult::unreachable(receipt, &why)
                }
            }
            _ => {
                let (reply, locations) = file::line_match_reply(&self.hits);
                CheckResult::found(reply, receipt, locations)
            }
        }
    }
}

/// How the reply names a file under a target: the spec's path as resolved,
/// then the file's path below it — `crates/a/lib.rs`, the same on every
/// device and at every commit.
pub(crate) fn display_base(target: &file::Target) -> String {
    match target {
        file::Target::Relative { rel, .. } => rel.clone(),
        file::Target::Outside { path, .. } => crate::paths::slash(path),
    }
    .trim_end_matches('/')
    .to_string()
}

pub(crate) fn display(base: &str, rel: &str) -> String {
    if base.is_empty() {
        rel.to_string()
    } else {
        format!("{base}/{rel}")
    }
}

/// The working-tree reading of a glob `file_contains` check whose `path`
/// names `target`, resolved to `abs` on this device and spelled `location` in
/// the receipt, where the file reader found `found`.
pub fn read_now(
    spec: &Spec,
    target: &file::Target,
    abs: &Path,
    location: &str,
    found: Found,
) -> CheckResult {
    let receipt = file::receipt(crate::spec::Kind::FileContains, spec, location);
    let glob_src = spec.glob().unwrap_or_default();
    let glob = match Glob::new(glob_src) {
        Ok(g) => g,
        Err(e) => return CheckResult::malformed(receipt, &format!("the glob {e}")),
    };
    match found {
        Found::Missing => return CheckResult::missing(receipt, "no such file or directory"),
        Found::Unreadable(why) => return CheckResult::unreachable(receipt, &why),
        Found::File(_) | Found::TooLarge(_) => {
            return CheckResult::malformed(
                receipt,
                "a glob searches a directory, and the path is a file",
            )
        }
        Found::Directory => {}
    }
    let mut search = match Search::new(spec) {
        Ok(s) => s,
        Err(e) => return CheckResult::malformed(receipt, "bad pattern").with_error(e),
    };
    let files = match list_now(abs) {
        Ok(files) => files,
        Err(why) => return CheckResult::unreachable(receipt, &why),
    };
    let named: Vec<&String> = files.iter().filter(|f| glob.matches(f)).collect();
    search.named(named.len());
    let base = display_base(target);
    for rel in named {
        if search.done() {
            break;
        }
        search.add(&display(&base, rel), file::find_at(&abs.join(rel)));
    }
    search.finish(receipt, location.trim_end_matches('/'), glob_src)
}

/// Files fetched from git per `cat-file` batch in the past reader, so a
/// search stopped by a bound never fetches the rest.
const PAST_BATCH: usize = 100;

/// A glob `file_contains` check read at each of `commits` in the repository
/// at `repo`, its directory being `rel` (in git's spelling under `prefix`):
/// the blobs of that directory's tree at the commit, filtered by the glob and
/// handed to the same [`Search`] the working tree's files are. `None` for a
/// commit that does not exist; `None` overall when git cannot be run.
pub(crate) fn read_past(
    repo: &Path,
    commits: &[String],
    spec: &Spec,
    target: &file::Target,
    rel: &str,
    prefix: &str,
) -> Option<Vec<Option<CheckResult>>> {
    use crate::read::past::{at, objects, short, Object};
    let glob_src = spec.glob().unwrap_or_default();
    let mut names = Vec::with_capacity(commits.len() * 2);
    for c in commits {
        names.push(format!("{c}^{{commit}}"));
        names.push(at(c, prefix, rel));
    }
    let found = objects(repo, &names, false)?;
    let base = display_base(target);
    let mut out = Vec::with_capacity(commits.len());
    for (c, pair) in commits.iter().zip(found.chunks(2)) {
        if pair[0] == Object::Missing {
            out.push(None);
            continue;
        }
        let location = format!("{rel} @ {}", short(c));
        let receipt = file::receipt(crate::spec::Kind::FileContains, spec, &location);
        let reading = match (&pair[1], Glob::new(glob_src), Search::new(spec)) {
            (_, Err(e), _) => CheckResult::malformed(receipt, &format!("the glob {e}")),
            (_, _, Err(e)) => CheckResult::malformed(receipt, "bad pattern").with_error(e),
            (Object::Missing, _, _) => CheckResult::missing(receipt, "no such file or directory"),
            (Object::Blob(_), _, _) => CheckResult::malformed(
                receipt,
                "a glob searches a directory, and the path is a file",
            ),
            (Object::Tree, Ok(glob), Ok(mut search)) => {
                let tree = at(c, prefix, rel);
                let listed = crate::read::git::run(&["ls-tree", "-r", "-z", &tree], repo).ok()?;
                if !listed.status.success() {
                    return None;
                }
                // `<mode> <type> <oid>\t<path>`, one per NUL; a submodule's
                // entry is a commit, never a file to search.
                let named: Vec<(String, String)> = listed
                    .stdout
                    .split(|&b| b == 0)
                    .filter_map(|record| {
                        let record = String::from_utf8_lossy(record);
                        let (head, path) = record.split_once('\t')?;
                        let mut fields = head.split(' ');
                        let (_, kind, oid) = (fields.next()?, fields.next()?, fields.next()?);
                        (kind == "blob" && glob.matches(path))
                            .then(|| (path.to_string(), oid.to_string()))
                    })
                    .collect();
                search.named(named.len());
                for chunk in named.chunks(PAST_BATCH) {
                    if search.done() {
                        break;
                    }
                    let oids: Vec<String> = chunk.iter().map(|(_, oid)| oid.clone()).collect();
                    let blobs = objects(repo, &oids, true)?;
                    for ((path, _), blob) in chunk.iter().zip(blobs) {
                        let found = match blob {
                            Object::Blob(bytes) => Found::File(bytes.unwrap_or_default()),
                            Object::Tree => Found::Directory,
                            Object::Missing => Found::Missing,
                        };
                        search.add(&display(&base, path), found);
                    }
                }
                search.finish(receipt, &location, glob_src)
            }
        };
        out.push(Some(reading));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::file::FILE_READ_CAP;

    #[test]
    fn a_glob_matches_whole_relative_paths() {
        let g = |s: &str| Glob::new(s).unwrap();
        assert!(g("**/*.rs").matches("a.rs"));
        assert!(g("**/*.rs").matches("x/y/a.rs"));
        assert!(!g("**/*.rs").matches("a.rs.bak"));
        assert!(g("*.rs").matches("a.rs"));
        assert!(!g("*.rs").matches("x/a.rs"));
        assert!(g("src/**").matches("src/a/b.txt"));
        assert!(g("src/**/mod.rs").matches("src/mod.rs"));
        assert!(g("src/**/mod.rs").matches("src/a/b/mod.rs"));
        assert!(g("?.md").matches("a.md"));
        assert!(!g("?.md").matches("ab.md"));
        assert!(g("[ab].md").matches("b.md"));
        assert!(!g("[!ab].md").matches("b.md"));
        assert!(g("*.{rs,toml}").matches("Cargo.toml"));
        assert!(g("a+b(c).txt").matches("a+b(c).txt"));
        assert!(g("./*.md").matches("x.md"));
        for bad in ["", "/abs/*.rs", "../x/*", "[ab", "{a,b", "{a,{b}}"] {
            assert!(Glob::new(bad).is_err(), "{bad:?}");
        }
    }

    use crate::reply::{verdict, Outcome, PreviousResult, Verdict};
    use crate::spec::Kind;
    use std::path::PathBuf;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?} failed");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, message: &str) -> String {
        git(dir, &["add", "-A"]);
        git(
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
        git(dir, &["rev-parse", "HEAD"])
    }

    fn put(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn repo(tag: &str, in_git: bool) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-glob-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if in_git {
            git(&dir, &["init", "-q"]);
        }
        dir
    }

    fn spec(v: serde_json::Value) -> Spec {
        Spec(v)
    }

    fn read_in(dir: &Path, s: &Spec) -> CheckResult {
        let d = dir.to_path_buf();
        let resolve = move |_: &str| Some(d.clone());
        crate::read::read(
            Kind::FileContains,
            s,
            &crate::read::ExecContext {
                resolve_root: &resolve,
            },
        )
        .unwrap()
    }

    fn verdict_of(s: &Spec, r: &CheckResult) -> Verdict {
        verdict(
            Kind::FileContains,
            s,
            Some(&PreviousResult {
                outcome: r.outcome,
                reply: r.reply.clone(),
                holds: None,
            }),
            None,
        )
    }

    #[test]
    fn a_match_in_a_nested_file_is_found_with_its_file_and_line() {
        let dir = repo("nested", true);
        put(&dir, "crates/a/src/lib.rs", "fn a() {}\nunsafe fn b() {}\n");
        put(&dir, "crates/a/README.md", "unsafe is discussed here\n");
        put(&dir, "crates/b/src/lib.rs", "fn c() {}\n");
        commit(&dir, "files");

        let s = spec(serde_json::json!({
            "path": "crates", "glob": "**/*.rs", "pattern": "unsafe", "project": "p"
        }));
        let r = read_in(&dir, &s);
        assert_eq!(r.outcome, Outcome::Found, "{r:?}");
        assert_eq!(
            r.reply.as_deref(),
            Some("crates/a/src/lib.rs: unsafe fn b() {}")
        );
        assert_eq!(r.locations.as_ref().map(Vec::len), Some(1));
        assert_eq!(r.locations.as_ref().unwrap()[0].line, 2);
        assert!(r.receipt.contains(": 2 files read under "), "{}", r.receipt);
        assert!(r.receipt.ends_with(" matching **/*.rs"), "{}", r.receipt);
        assert_eq!(verdict_of(&s, &r), Verdict::Holds);

        let none = spec(serde_json::json!({
            "path": "crates", "glob": "**/*.rs", "pattern": "transmute", "project": "p"
        }));
        let r = read_in(&dir, &none);
        assert_eq!(r.outcome, Outcome::Found);
        assert_eq!(r.reply.as_deref(), Some(""));
        assert_eq!(verdict_of(&none, &r), Verdict::Stale);
    }

    #[test]
    fn a_file_git_ignores_is_never_read_but_an_untracked_one_is() {
        let dir = repo("ignore", true);
        put(&dir, ".gitignore", "target/\n");
        put(&dir, "src/lib.rs", "fn clean() {}\n");
        commit(&dir, "base");
        put(&dir, "src/target/gen.rs", "let marker = 1;\n");
        put(&dir, "src/new.rs", "let marker = 2;\n");

        let s = spec(serde_json::json!({
            "path": "src", "glob": "**/*.rs", "pattern": "marker", "project": "p"
        }));
        let r = read_in(&dir, &s);
        assert_eq!(
            r.reply.as_deref(),
            Some("src/new.rs: let marker = 2;"),
            "{r:?}"
        );
        assert!(r.receipt.contains(": 2 files read under "), "{}", r.receipt);
    }

    #[test]
    fn outside_a_repository_a_walk_reads_the_same_files() {
        let dir = repo("walk", false);
        put(&dir, "docs/a.md", "the word\n");
        put(&dir, "docs/deep/b.md", "the word again\n");
        put(&dir, "docs/deep/c.txt", "the word\n");
        let s = spec(serde_json::json!({
            "path": "docs", "glob": "**/*.md", "pattern": "word", "project": "p"
        }));
        let r = read_in(&dir, &s);
        assert_eq!(r.outcome, Outcome::Found);
        assert_eq!(
            r.reply.as_deref(),
            Some("docs/a.md: the word\ndocs/deep/b.md: the word again")
        );
        assert!(r.receipt.contains(": 2 files read under "), "{}", r.receipt);
    }

    #[test]
    fn absent_holds_when_no_file_matches_and_is_violated_when_one_does() {
        let dir = repo("absent", true);
        put(&dir, "src/a.rs", "fn fine() {}\n");
        put(&dir, "src/b.rs", "fn also_fine() {}\n");
        commit(&dir, "clean");
        let s = spec(serde_json::json!({
            "path": "src", "glob": "*.rs", "pattern": "unwrap()", "expect": "absent",
            "project": "p"
        }));
        let r = read_in(&dir, &s);
        assert_eq!(verdict_of(&s, &r), Verdict::Holds, "{r:?}");

        put(&dir, "src/b.rs", "fn bad() { x.unwrap(); }\n");
        let r = read_in(&dir, &s);
        assert_eq!(verdict_of(&s, &r), Verdict::Violated, "{r:?}");
        assert_eq!(
            r.reply.as_deref(),
            Some("src/b.rs: fn bad() { x.unwrap(); }")
        );

        // A file outside the glob is not under the prohibition.
        put(&dir, "src/b.rs", "fn fine() {}\n");
        put(&dir, "src/notes.txt", "unwrap() is banned\n");
        let r = read_in(&dir, &s);
        assert_eq!(verdict_of(&s, &r), Verdict::Holds, "{r:?}");
    }

    #[test]
    fn the_file_count_and_byte_bounds_stop_the_search_and_say_so() {
        let s = spec(serde_json::json!({ "path": "d", "glob": "*", "pattern": "needle" }));
        let file = |text: &str| Found::File(text.as_bytes().to_vec());

        // More files than the cap: only the first MAX_FILES are read, so a
        // needle in the last is never seen and the reading is not a clean
        // "nothing matched".
        let mut search = Search::new(&s).unwrap();
        search.named(MAX_FILES + 5);
        for i in 0..MAX_FILES + 5 {
            let text = if i == MAX_FILES + 4 { "needle" } else { "hay" };
            search.add(&format!("d/{i}"), file(text));
        }
        assert_eq!(search.read, MAX_FILES);
        let r = search.finish("r".into(), "d", "*");
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert!(r.malformed, "the glob is too broad: {r:?}");
        assert!(r.receipt.contains("2000 files read under d matching *"));

        // A match inside the bound is a match, whatever was left unread.
        let mut search = Search::new(&s).unwrap();
        search.named(MAX_FILES + 5);
        search.add("d/0", file("needle"));
        for i in 1..MAX_FILES + 5 {
            search.add(&format!("d/{i}"), file("hay"));
        }
        let r = search.finish("r".into(), "d", "*");
        assert_eq!(r.outcome, Outcome::Found);
        assert_eq!(r.reply.as_deref(), Some("d/0: needle"));

        // Bytes: no file over FILE_READ_CAP, and all of them up to
        // MAX_TOTAL_BYTES.
        let big = vec![b'a'; FILE_READ_CAP];
        let mut search = Search::new(&s).unwrap();
        for i in 0..MAX_TOTAL_BYTES / FILE_READ_CAP + 2 {
            search.add(&format!("d/{i}"), Found::File(big.clone()));
        }
        assert_eq!(search.read, MAX_TOTAL_BYTES / FILE_READ_CAP);
        let r = search.finish("r".into(), "d", "*");
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert!(r.reason.contains("64MB"), "{}", r.reason);

        // A file over the cap is left unread and named; a match elsewhere
        // still holds, and without one the directory was not read whole.
        let mut search = Search::new(&s).unwrap();
        search.add("d/big", Found::File(vec![b'a'; FILE_READ_CAP + 1]));
        let r = search.finish("r".into(), "d", "*");
        assert_eq!(r.outcome, Outcome::Unreachable);
        assert_eq!(r.reason, "d/big is too large: 9 MB > 8 MB cap");
    }

    #[test]
    fn a_hit_list_is_capped_at_twenty_lines_with_a_count_of_the_rest() {
        let dir = repo("hits", true);
        for i in 0..25 {
            put(&dir, &format!("src/f{i:02}.rs"), "hit\n");
        }
        commit(&dir, "many");
        let s = spec(serde_json::json!({
            "path": "src", "glob": "*.rs", "pattern": "hit", "project": "p"
        }));
        let r = read_in(&dir, &s);
        let reply = r.reply.unwrap();
        assert_eq!(reply.lines().count(), 21, "{reply}");
        assert!(reply.ends_with("(+5 more)"));
        assert_eq!(r.locations.unwrap().len(), 20);
    }

    #[test]
    fn a_glob_over_a_file_is_malformed_and_a_missing_directory_is_missing() {
        let dir = repo("shape", true);
        put(&dir, "a.txt", "x\n");
        let on_file = spec(serde_json::json!({
            "path": "a.txt", "glob": "*", "pattern": "x", "project": "p"
        }));
        let r = read_in(&dir, &on_file);
        assert!(r.malformed, "{r:?}");
        assert!(r.reason.contains("path is a file"));
        let missing = spec(serde_json::json!({
            "path": "nowhere", "glob": "*", "pattern": "x", "project": "p"
        }));
        assert_eq!(read_in(&dir, &missing).outcome, Outcome::Missing);
    }

    #[test]
    fn a_glob_check_is_read_in_the_past_by_the_same_search() {
        let dir = repo("past", true);
        put(&dir, "src/a.rs", "fn old() {}\n");
        put(&dir, "src/sub/b.rs", "fn quiet() {}\n");
        let first = commit(&dir, "old");
        std::fs::remove_file(dir.join("src/a.rs")).unwrap();
        put(&dir, "src/sub/b.rs", "fn old_again() {}\n");
        let second = commit(&dir, "moved");

        let s = spec(serde_json::json!({
            "path": "src", "glob": "**/*.rs", "pattern": "fn old", "project": "p"
        }));
        let then =
            crate::read::past::read_many(&dir, &[first, second], Kind::FileContains, &s).unwrap();
        let (a, b) = (then[0].as_ref().unwrap(), then[1].as_ref().unwrap());
        assert_eq!(a.reply.as_deref(), Some("src/a.rs: fn old() {}"));
        assert_eq!(b.reply.as_deref(), Some("src/sub/b.rs: fn old_again() {}"));
        assert!(a.receipt.contains(": 2 files read under "), "{}", a.receipt);

        // Then and now agree on what a reply looks like.
        let now = read_in(&dir, &s);
        assert_eq!(now.reply, b.reply);

        // A commit that does not exist is no reading at all.
        let none = crate::read::past::read_many(
            &dir,
            &["0000000000000000000000000000000000000000".into()],
            Kind::FileContains,
            &s,
        )
        .unwrap();
        assert!(none[0].is_none());
    }

    #[test]
    fn corroboration_reads_a_glob_check_at_the_commit_its_line_was_written() {
        let dir = repo("corroborate", true);
        put(&dir, "src/a.rs", "fn old() {}\n");
        put(&dir, "AGENTS.md", "# Rules\nsome rust says fn old\n");
        commit(&dir, "the rule and the code");
        put(&dir, "src/a.rs", "fn new() {}\n");
        commit(&dir, "the code moves on");
        let s = spec(serde_json::json!({
            "path": "src", "glob": "*.rs", "pattern": "fn old"
        }));
        let out = crate::instruction::corroborate::corroborate(
            &dir,
            "AGENTS.md",
            "some rust says fn old",
            Kind::FileContains,
            &s,
        );
        assert!(
            matches!(
                out,
                crate::instruction::corroborate::Corroboration::HeldThen { .. }
            ),
            "{out:?}"
        );
    }

    #[test]
    fn a_glob_checks_surface_is_its_directory_so_a_change_beneath_wakes_it() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let note =
            crate::recall::save_note(&conn, "a story", Some("p"), "decision", None, None).unwrap();
        let draft = crate::recall::CheckDraft {
            claim: "no rust file says transmute".into(),
            kind: Kind::FileContains,
            spec: spec(serde_json::json!({
                "path": "crates", "glob": "**/*.rs", "pattern": "transmute", "expect": "absent"
            })),
            label: None,
            reads: Vec::new(),
        };
        let id = crate::recall::attach(&conn, note, &draft, &|_| None, None).unwrap();
        let fp: String = conn
            .query_row("SELECT substrate_fp FROM checks WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fp, "file:crates/");
        let moved = crate::identity::trigger::ChangeSet::new(
            Path::new("/repo"),
            &["crates/a/src/lib.rs".to_string()],
            None,
            Some("p".into()),
        );
        assert!(moved.selects(&crate::parse_surface(&fp), Some("p")));
    }
}
