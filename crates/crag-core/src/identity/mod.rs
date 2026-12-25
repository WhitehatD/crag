//! Who is answering, and what they are answering about.
//!
//! A PATH is two facts: WHICH REPOSITORY, and WHERE INSIDE IT. The repository
//! is named by its root commits — sorted, joined, identical across every clone
//! on any operating system, and unrenameable. The location inside it is
//! relative and forward-slash, the way git itself says it.

use crag_crypto::{encoding::hex, sha256, Message};
use std::path::{Path, PathBuf};

/// The SHA-256 of `bytes` in hex, for a file, a repository's first commits, a
/// token or a setting another program hashes the same way.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&sha256(Message::external(bytes)))
}

/// Root commits are joined with this. A repository with more than one root —
/// a history that had two beginnings grafted together — is named by all of
/// them, sorted, so the name does not depend on which one git happened to
/// print first.
const ANCHOR_SEP: &str = "+";

fn nonempty_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// The repository's anchor — its sorted, joined root commit(s).
///
/// `None` covers every reason this machine cannot answer: the path does not
/// exist, git is not installed here, the invocation failed. `repo_path` need
/// not be the literal repository root; git resolves upward from any directory
/// inside the working tree on its own.
pub fn anchor_for(repo_path: &Path) -> Option<String> {
    if !repo_path.exists() {
        return None;
    }
    // The root commits change only with the history: kept per repository
    // and HEAD, so a hook run that decomposes many paths asks git once.
    type Anchors = std::sync::Mutex<std::collections::HashMap<(PathBuf, String), String>>;
    static ANCHORS: std::sync::OnceLock<Anchors> = std::sync::OnceLock::new();
    let key =
        crate::read::gitdir::discover(repo_path).and_then(|r| Some((r.work.clone(), r.head()?)));
    if let Some(k) = &key {
        if let Some(a) = ANCHORS.get_or_init(Default::default).lock().ok()?.get(k) {
            return Some(a.clone());
        }
    }
    let anchor = anchor_from_git(repo_path)?;
    if let (Some(k), Ok(mut m)) = (key, ANCHORS.get_or_init(Default::default).lock()) {
        m.insert(k, anchor.clone());
    }
    Some(anchor)
}

fn anchor_from_git(repo_path: &Path) -> Option<String> {
    let out = crate::read::git::stdout(&["rev-list", "--max-parents=0", "HEAD"], repo_path)?;
    let mut roots = nonempty_lines(&out);
    roots.sort();
    roots.dedup();
    (!roots.is_empty()).then(|| roots.join(ANCHOR_SEP))
}

/// The top of the working tree holding `path`, read from what git keeps on
/// disk ([`crate::read::gitdir`]); `None` outside every repository.
pub fn git_toplevel(path: &Path) -> Option<PathBuf> {
    crate::read::gitdir::discover(path).map(|r| resolved(&r.work))
}

/// The main working tree of the repository `repo` is a working tree of: the
/// directory holding git's common directory. For the main checkout that is
/// `repo` itself; for a linked worktree (`git worktree add`) it is the
/// checkout the worktree was added from. `None` when git cannot say, or the
/// common directory is not a `.git` inside a working tree (a bare repository).
pub fn main_worktree(repo: &Path) -> Option<PathBuf> {
    let common = resolved(&crate::read::gitdir::discover(repo)?.common);
    if common.file_name()? != ".git" {
        return None;
    }
    Some(resolved(common.parent()?))
}

/// An absolute path in one comparable form.
///
/// Windows' `canonicalize` returns a VERBATIM path (`\\?\D:\...`), and the
/// prefix appears only when the target exists. A check on a file that is not
/// there — which is a perfectly ordinary check, since `missing` is an answer —
/// then has a plain path on one side of a prefix comparison and a verbatim one
/// on the other, and the two never match. That silently drops the decomposed
/// fingerprint for exactly the checks whose answer is "it is not there".
pub(crate) fn resolved(p: &Path) -> PathBuf {
    // A file that no longer exists cannot be canonicalized; its directory
    // can. Without this a deleted file kept the spelling it was given while
    // its repository's root was resolved (macOS's /var -> /private/var, a
    // Windows short name), and the two never shared a prefix.
    let c = p.canonicalize().unwrap_or_else(|_| {
        match (
            p.parent().and_then(|d| d.canonicalize().ok()),
            p.file_name(),
        ) {
            (Some(dir), Some(name)) => dir.join(name),
            _ => p.to_path_buf(),
        }
    });
    PathBuf::from(strip_verbatim(&c.to_string_lossy()).to_string())
}

/// Drop Windows' verbatim prefix if it is there.
///
/// One place, because the near-miss spellings of this four-character prefix
/// strip three characters and leave a path beginning with a stray separator —
/// which then fails every comparison it is used in, silently. That is exactly
/// what happened to the binary path written into harness configs.
pub fn strip_verbatim(s: &str) -> &str {
    s.strip_prefix(r"\\?\").unwrap_or(s)
}

/// Split a resolved path into `(anchor, relative_path)`.
///
/// The repository is discovered from `abs_path` ITSELF, not from `repo_root` —
/// a file inside a nested repository (a submodule, or any checkout living
/// inside a larger one) belongs to its OWN repository, not its container's.
/// `repo_root` is only a fallback, used when `abs_path`'s own location cannot
/// answer because its parent does not exist yet.
///
/// `None` is the honest answer whenever there is nothing to decompose, rather
/// than a guessed one. `relative_path` is empty exactly when `abs_path` IS the
/// top level — there is no sub-path to name, only the anchor matters.
pub fn decompose(abs_path: &Path, repo_root: Option<&Path>) -> Option<(String, String)> {
    let (top, rel) = locate_in_repo(abs_path, repo_root)?;
    Some((anchor_for(&top)?, rel))
}

/// [`decompose`]'s `relative_path` alone: where inside its repository a
/// path is, without naming which repository (no git is run).
pub fn relative_in_repo(abs_path: &Path, repo_root: Option<&Path>) -> Option<String> {
    locate_in_repo(abs_path, repo_root).map(|(_, rel)| rel)
}

fn locate_in_repo(abs_path: &Path, repo_root: Option<&Path>) -> Option<(PathBuf, String)> {
    let top = abs_path
        .parent()
        .and_then(git_toplevel)
        .or_else(|| repo_root.and_then(git_toplevel))?;
    let ap = resolved(abs_path);
    let rel = crate::paths::slash(ap.strip_prefix(&top).ok()?);
    Some((top, if rel == "." { String::new() } else { rel }))
}

/// A random, path-agnostic vantage token.
///
/// Hand-rolled rather than pulled from a uuid crate: this needs 128 bits that
/// no two checkouts share, not RFC-4122 conformance, and the value is opaque
/// to everything that reads it.
pub fn fresh_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let nanos = crate::store::stamp::system().as_nanos();
    // RandomState is seeded per-process from the OS, so two processes starting
    // in the same nanosecond still diverge.
    let mut h = RandomState::new().build_hasher();
    h.write_u128(nanos);
    h.write_usize(std::process::id() as usize);
    let a = h.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(a);
    h2.write_u128(nanos.rotate_left(17));
    format!("{a:016x}{:016x}", h2.finish())
}

const DEVICE_ID_FILE: &str = "device_id";

/// This device's stable id, minted and persisted beside the ledger on first
/// use.
///
/// Beside the ledger, not in a home directory: a ledger copied into a scratch
/// directory gets its OWN device id, so two copies are
/// genuinely distinct devices — which is exactly what a two-device simulation
/// needs, and exactly what keeps a test from writing into the live device's
/// lanes. A random token hashed, never hardware-derived: nothing about the
/// machine is recoverable from it.
pub fn device_id(db_path: &Path) -> String {
    let dir = db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let path = dir.join(DEVICE_ID_FILE);
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim();
        if !existing.is_empty() {
            return existing.to_string();
        }
    }
    let token = fresh_token();
    let _ = std::fs::write(&path, &token);
    token
}

/// The current HEAD sha, or `None` when this machine cannot answer.
pub fn head_commit(repo: &Path) -> Option<String> {
    let found = crate::read::gitdir::discover(repo)?;
    found.head().or_else(|| {
        // A ref store this build does not read: git answers.
        let out = crate::read::git::stdout(&["rev-parse", "HEAD"], repo)?;
        let head = out.lines().next()?.trim().to_string();
        (!head.is_empty()).then_some(head)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hashes already in a ledger are compared with new ones.
    #[test]
    fn a_hash_is_plain_sha_256_in_lower_case_hex() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_lane_token_is_minted_not_derived() {
        let a = fresh_token();
        let b = fresh_token();
        assert_ne!(a, b, "two mints must never collide");
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn this_repository_names_itself_by_its_root_commits() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let Some(anchor) = anchor_for(here) else {
            return;
        }; // git absent: nothing to assert
        assert!(anchor.chars().all(|c| c.is_ascii_hexdigit() || c == '+'));
        // Identical from anywhere inside the same working tree — that is what
        // makes it a name for the REPOSITORY and not for a directory.
        assert_eq!(
            anchor_for(&here.join("src")).as_deref(),
            Some(anchor.as_str())
        );
    }

    #[test]
    fn a_file_that_is_not_there_still_decomposes() {
        // `missing` is an answer, so a check on a missing file is ordinary and
        // must keep its decomposed fingerprint. On Windows the existing
        // directory canonicalizes to a verbatim \\?\ path while the missing
        // file does not, and comparing the two silently drops the anchor for
        // precisely the checks whose answer is "it is not there".
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ghost = here.join("src").join("definitely-not-here.rs");
        assert!(!ghost.exists());
        let Some((anchor, rel)) = decompose(&ghost, Some(here)) else {
            return; // git absent
        };
        assert_eq!(anchor_for(here).as_deref(), Some(anchor.as_str()));
        assert_eq!(rel, "crates/crag-core/src/definitely-not-here.rs");
    }

    #[test]
    fn a_path_decomposes_into_which_repo_and_where_inside_it() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let file = here.join("src").join("identity").join("mod.rs");
        let Some((anchor, rel)) = decompose(&file, Some(here)) else {
            return;
        };
        assert_eq!(anchor_for(here).as_deref(), Some(anchor.as_str()));
        assert_eq!(rel, "crates/crag-core/src/identity/mod.rs");
        assert!(
            !rel.contains('\\'),
            "git speaks forward slashes on every OS"
        );
    }
}
