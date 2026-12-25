//! What git keeps on disk, read without running git.
//!
//! Finding a repository, its HEAD and its refs is a handful of small file
//! reads, and starting a `git` process to ask costs ~60 ms on Windows, far
//! more when the machine is busy. Every hook run and every delivery asks
//! these questions, so they are answered here from the files git itself
//! writes: `.git` (a directory, or a file naming one for a worktree or a
//! submodule), `HEAD`, `commondir`, loose refs and `packed-refs`.
//!
//! Anything this module cannot read with certainty (a reftable ref store, a
//! symbolic ref chain that does not end, a malformed file) is `None`, and the
//! caller falls back to git or treats the answer as unknown. It never guesses.

use std::path::{Path, PathBuf};

/// One repository as git lays it out: the working tree, this checkout's git
/// directory, and the directory shared by every worktree of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// The top of the working tree: what `git rev-parse --show-toplevel` names.
    pub work: PathBuf,
    /// This checkout's git directory (`.git`, or `.git/worktrees/<name>`).
    pub git_dir: PathBuf,
    /// The git directory every worktree shares: refs, objects, config.
    pub common: PathBuf,
}

/// The repository whose working tree holds the directory `dir`: `dir` or the
/// nearest parent with a `.git`. `None` when `dir` is not a directory or no
/// parent is a repository.
pub fn discover(dir: &Path) -> Option<Repo> {
    if !dir.is_dir() {
        return None;
    }
    let mut at = Some(dir);
    while let Some(d) = at {
        if let Some(repo) = at_root(d) {
            return Some(repo);
        }
        at = d.parent();
    }
    None
}

/// The repository rooted at exactly `work`, when `work/.git` is one.
pub(super) fn at_root(work: &Path) -> Option<Repo> {
    let dot = work.join(".git");
    let meta = std::fs::metadata(&dot).ok()?;
    if work.parent().is_none() && !crate::private_file::is_ours(&dot) {
        return None;
    }
    // Where a `.git` leads is what its writer says. Windows signs in to a computer that is
    // named there, so another one is only asked for what is on it already.
    let may_ask = |at: &Path| !is_share(at) || is_share(work);
    let git_dir = if meta.is_dir() {
        dot
    } else {
        // `gitdir: <path>`, relative to the directory holding the file.
        let text = std::fs::read_to_string(&dot).ok()?;
        let target = text.trim().strip_prefix("gitdir:")?.trim();
        let p = Path::new(target);
        if p.is_absolute() || is_drive_path(target) {
            p.to_path_buf()
        } else {
            work.join(p)
        }
    };
    if !may_ask(&git_dir) || !git_dir.join("HEAD").is_file() {
        return None;
    }
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(c) => {
            let c = c.trim();
            let p = Path::new(c);
            if p.is_absolute() || is_drive_path(c) {
                p.to_path_buf()
            } else {
                git_dir.join(p)
            }
        }
        Err(_) => git_dir.clone(),
    };
    if !may_ask(&common) {
        return None;
    }
    Some(Repo {
        work: work.to_path_buf(),
        git_dir,
        common,
    })
}

fn is_share(path: &Path) -> bool {
    crate::paths::slash(path).starts_with("//")
}

/// `C:/...` or `C:\...`, which a POSIX path parser does not call absolute.
fn is_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

/// The longest chain of symbolic refs followed before giving up.
const SYMREF_DEPTH: usize = 5;

impl Repo {
    /// Whether refs are stored in a reftable, which this module does not read.
    fn reftable(&self) -> bool {
        self.common.join("reftable").is_dir()
    }

    /// The commit HEAD names, in full. `None` on an unborn branch, and when
    /// the refs cannot be read here.
    pub fn head(&self) -> Option<String> {
        if self.reftable() {
            return None;
        }
        let mut text = std::fs::read_to_string(self.git_dir.join("HEAD")).ok()?;
        for _ in 0..SYMREF_DEPTH {
            let t = text.trim();
            match t.strip_prefix("ref:") {
                None => return is_sha(t).then(|| t.to_string()),
                Some(name) => text = self.ref_value(name.trim())?,
            }
        }
        None
    }

    /// What one ref holds: a sha, or `ref: <name>` for a symbolic one.
    fn ref_value(&self, name: &str) -> Option<String> {
        // Per-worktree refs live in the worktree's own git directory; the
        // rest are shared.
        for dir in [&self.git_dir, &self.common] {
            if let Ok(v) = std::fs::read_to_string(dir.join(name)) {
                return Some(v);
            }
        }
        let packed = std::fs::read_to_string(self.common.join("packed-refs")).ok()?;
        packed.lines().find_map(|l| {
            let (sha, n) = l.split_once(' ')?;
            (n.trim() == name && is_sha(sha)).then(|| sha.to_string())
        })
    }

    /// The other working trees of this repository, with when git last changed
    /// anything of each, in seconds since 1970, the last first.
    pub fn others(&self) -> Vec<(PathBuf, i64)> {
        let kept = std::fs::read_dir(self.common.join("worktrees"));
        // Git writes where a tree is with its links followed, and this one may have been
        // come to by one.
        let real = crate::identity::resolved(&self.work);
        let changed = |file: PathBuf| {
            let at = std::fs::metadata(file).and_then(|m| m.modified()).ok()?;
            let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(since.as_secs() as i64)
        };
        let tree = |kept: std::fs::DirEntry| {
            let own = kept.path();
            // It names the `.git` file of the working tree.
            let at = std::fs::read_to_string(own.join("gitdir")).ok()?;
            // Newer gits may write it relative to the folder it is kept in.
            let work = match Path::new(at.trim()).parent()? {
                work if work.is_relative() && !is_drive_path(at.trim()) => own.join(work),
                work => work.to_path_buf(),
            };
            let work = PathBuf::from(crate::files::named::full(&crate::paths::slash(&work), ""));
            let last = [own.join("index"), own.join("logs/HEAD"), own.join("HEAD")];
            let last = last.into_iter().filter_map(changed).max()?;
            (work != self.work && work != real).then_some((work, last))
        };
        let mut out: Vec<(PathBuf, i64)> = Vec::new();
        // There are few, so each is put in its place.
        for (work, at) in kept.into_iter().flatten().flatten().filter_map(tree) {
            out.insert(out.partition_point(|o| o.1 >= at), (work, at));
        }
        out
    }

    /// Whether a remote of it has a branch called `branch`, as far as was last
    /// heard. `None` when it has no remotes, and when its refs cannot be read here.
    pub fn on_a_remote(&self, branch: &str) -> Option<bool> {
        if self.reftable() {
            return None;
        }
        let mut refs = Vec::new();
        walk_refs(&self.common.join("refs/remotes"), "refs/remotes", &mut refs);
        let mut names: Vec<String> = refs.into_iter().map(|r| r.0).collect();
        let packed = std::fs::read_to_string(self.common.join("packed-refs"));
        let packed = packed.unwrap_or_default();
        let named = packed.lines().filter_map(|l| Some(l.split_once(' ')?.1));
        names.extend(
            named
                .filter(|n| n.starts_with("refs/remotes/"))
                .map(str::to_string),
        );
        let of_a_remote = |n: &String| {
            let name = n.strip_prefix("refs/remotes/")?.split_once('/')?.1;
            Some(name == branch)
        };
        (!names.is_empty()).then(|| names.iter().filter_map(of_a_remote).any(|is| is))
    }

    /// Every ref and what it holds, and HEAD, as one fingerprint: it moves
    /// when and only when a commit, a checkout, a fetch, a branch or a tag
    /// changes what history is reachable. `None` when the refs cannot be read
    /// here, which a caller treats as "always look again".
    pub fn refs_fingerprint(&self) -> Option<String> {
        if self.reftable() {
            return None;
        }
        let mut lines: Vec<String> = Vec::new();
        lines.push(format!("HEAD {}", self.head().unwrap_or_default()));
        let mut loose: Vec<(String, String)> = Vec::new();
        walk_refs(&self.common.join("refs"), "refs", &mut loose);
        if let Ok(packed) = std::fs::read_to_string(self.common.join("packed-refs")) {
            for l in packed.lines() {
                // `^<sha>` peels the tag above it; a comment opens the file.
                if l.starts_with('#') {
                    continue;
                }
                lines.push(format!("packed {l}"));
            }
        }
        loose.sort();
        for (name, value) in loose {
            lines.push(format!("{name} {value}"));
        }
        Some(crate::identity::sha256_hex(lines.join("\n").as_bytes())[..32].to_string())
    }
}

/// Every loose ref under `dir`, as `(name, value)`.
fn walk_refs(dir: &Path, prefix: &str, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = format!("{prefix}/{}", e.file_name().to_string_lossy());
        let path = e.path();
        if path.is_dir() {
            walk_refs(&path, &name, out);
        } else if let Ok(v) = std::fs::read_to_string(&path) {
            out.push((name, v.trim().to_string()));
        }
    }
}

/// A full sha-1 or sha-256 object name.
fn is_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-gitdir-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["config", "user.email", "t@t"]);
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "first"]);
        dir
    }

    #[test]
    fn head_and_toplevel_agree_with_git_from_a_subdirectory() {
        let dir = scratch("head");
        std::fs::create_dir_all(dir.join("x/y")).unwrap();
        let repo = discover(&dir.join("x/y")).unwrap();
        assert_eq!(repo.work, dir);
        assert_eq!(repo.head().unwrap(), git(&dir, &["rev-parse", "HEAD"]));
        // Packed, the branch is still found.
        git(&dir, &["pack-refs", "--all"]);
        assert_eq!(repo.head().unwrap(), git(&dir, &["rev-parse", "HEAD"]));
        // Detached, HEAD holds the sha itself.
        git(&dir, &["checkout", "-q", "--detach"]);
        assert_eq!(repo.head().unwrap(), git(&dir, &["rev-parse", "HEAD"]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_linked_worktree_has_its_own_head_and_shares_the_common_directory() {
        let dir = scratch("wt");
        let wt = dir.with_file_name(format!("{}-wt", dir.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&wt);
        git(
            &dir,
            &["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()],
        );
        std::fs::write(wt.join("b.txt"), "b\n").unwrap();
        git(&wt, &["add", "."]);
        git(&wt, &["commit", "-q", "-m", "side"]);
        let repo = discover(&wt).unwrap();
        assert_eq!(repo.work, wt);
        assert_eq!(repo.head().unwrap(), git(&wt, &["rev-parse", "HEAD"]));
        assert_ne!(repo.head(), discover(&dir).unwrap().head());
        assert_eq!(
            repo.common.canonicalize().unwrap(),
            dir.join(".git").canonicalize().unwrap()
        );
        let _ = std::fs::remove_dir_all(&wt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_repository_knows_its_other_working_trees_however_git_wrote_where_they_are() {
        let dir = scratch("others");
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut made = Vec::new();
        for tree in ["one", "two"] {
            let at = dir.with_file_name(format!("{name}-{tree}"));
            let _ = std::fs::remove_dir_all(&at);
            git(
                &dir,
                &["worktree", "add", "-q", "-b", tree, at.to_str().unwrap()],
            );
            made.push(at);
        }
        let kept = dir.join(format!(".git/worktrees/{name}-two/gitdir"));
        std::fs::write(&kept, format!("../../../../{name}-two/.git\n")).unwrap();
        // Git writes a folder with its links followed, and a person need not.
        let slash = |p: &Path| crate::paths::slash(crate::identity::resolved(p));
        let others = |at: &Path| {
            let mut all: Vec<String> = discover(at)
                .unwrap()
                .others()
                .iter()
                .map(|o| slash(&o.0))
                .collect();
            all.sort();
            all
        };
        assert_eq!(others(&dir), [slash(&made[0]), slash(&made[1])]);
        assert_eq!(others(&made[0]), [slash(&made[1])], "but not itself");
        for at in made.iter().chain([&dir]) {
            let _ = std::fs::remove_dir_all(at);
        }
    }

    #[test]
    fn the_refs_fingerprint_moves_with_history_and_only_with_it() {
        let dir = scratch("fp");
        let repo = discover(&dir).unwrap();
        let a = repo.refs_fingerprint().unwrap();
        std::fs::write(dir.join("untracked.txt"), "x").unwrap();
        assert_eq!(
            repo.refs_fingerprint().unwrap(),
            a,
            "a working-tree edit is not history"
        );
        git(&dir, &["branch", "other"]);
        let b = repo.refs_fingerprint().unwrap();
        assert_ne!(b, a, "a new branch is");
        git(&dir, &["branch", "-D", "other"]);
        assert_eq!(
            repo.refs_fingerprint().unwrap(),
            a,
            "and its deletion undoes it"
        );
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "second"]);
        assert_ne!(repo.refs_fingerprint().unwrap(), a, "a commit is");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nothing answers at that address: asking it would take half a minute.
    #[cfg(windows)]
    #[test]
    fn a_repository_that_is_said_to_be_on_another_computer_is_not_looked_for() {
        let started = std::time::Instant::now();
        let dir = scratch("far");
        let far = r"\\192.0.2.1\share\.git";
        let inner = dir.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join(".git"), format!("gitdir: {far}\n")).unwrap();
        assert_eq!(discover(&inner).unwrap().work, dir);
        std::fs::write(dir.join(".git/commondir"), far.replace('\\', "/")).unwrap();
        assert!(discover(&dir).is_none_or(|found| found.work != dir));
        assert!(started.elapsed().as_secs() < 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outside_any_repository_there_is_none() {
        let dir = std::env::temp_dir().join(format!("crag-gitdir-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The temp directory is under no repository on any machine crag runs on.
        assert!(discover(&dir).is_none_or(|r| !r.work.starts_with(&dir)));
        assert!(discover(&dir.join("not-there")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
