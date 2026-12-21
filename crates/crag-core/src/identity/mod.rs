//! Who is answering, and what they are answering about.
//!
//! Two identities, and neither is inferred from a name.
//!
//! A CHECKOUT is a vantage — one working tree on one machine. Its token
//! ([`lane_binding`]) is MINTED on first use and persisted, never derived from
//! a path, a directory name, a remote or a branch, because equivalence is
//! identity and not inference. Two clones of the same repository are two
//! vantages that can legitimately disagree, and anything derived from what they
//! have in common would collapse them into one. The token keys where git last
//! looked from that checkout (the watermark); a check's answers are kept per
//! device, in its lane.
//!
//! A PATH is two facts: WHICH REPOSITORY, and WHERE INSIDE IT. The repository
//! is named by its root commits — sorted, joined, identical across every clone
//! on any operating system, and unrenameable. The location inside it is
//! relative and forward-slash, the way git itself says it.

pub mod author {
    // ---------------------------------------------------------------------------
    // sha256 — the fingerprint has to match what is already in the ledger, and one
    // hash is not worth a dependency.
    // ---------------------------------------------------------------------------

    pub fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn sha256(data: &[u8]) -> [u8; 32] {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];

        let mut msg = data.to_vec();
        let bitlen = (data.len() as u64) * 8;
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bitlen.to_be_bytes());

        for chunk in msg.chunks(64) {
            let mut w = [0u32; 64];
            for (i, word) in chunk.chunks(4).enumerate() {
                w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
                (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let t1 = hh
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                hh = g;
                g = f;
                f = e;
                e = d.wrapping_add(t1);
                d = c;
                c = b;
                b = a;
                a = t1.wrapping_add(t2);
            }
            for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
                *slot = slot.wrapping_add(v);
            }
        }

        let mut out = [0u8; 32];
        for (i, word) in h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

use std::path::{Path, PathBuf};

/// Root commits are joined with this. A repository with more than one root —
/// a history that had two beginnings grafted together — is named by all of
/// them, sorted, so the name does not depend on which one git happened to
/// print first.
const ANCHOR_SEP: &str = "+";

const LANE_DIR: &str = ".crag";
const LANE_FILE: &str = "lane";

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

/// This checkout's current commit, abbreviated. `None` outside a repository
/// or on a history with no commits yet — a status block written at either
/// simply names no HEAD rather than inventing one.
pub fn head_short(repo: &Path) -> Option<String> {
    head_commit(repo).map(|h| h[..7].to_string())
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
fn resolved(p: &Path) -> PathBuf {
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

/// This checkout's opaque vantage token, minted and persisted on first use at
/// `<project_root>/.crag/lane`. It keys the checkout's git watermark.
///
/// A checkout that cannot persist one still gets a token for this process, with
/// the honest consequence that the next process will mint a different one.
/// Degrading is required; collapsing into another checkout's identity is not.
/// Never fails.
pub fn lane_binding(project_root: Option<&Path>) -> String {
    let Some(root) = project_root else {
        return fresh_token();
    };
    let Ok(root) = root.canonicalize() else {
        return fresh_token();
    };
    let path = root.join(LANE_DIR).join(LANE_FILE);

    // Present and non-empty means this IS the identity. Present but empty or
    // unreadable is treated as absent and minted fresh — an empty file is not
    // a vantage.
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim();
        if !existing.is_empty() {
            return existing.to_string();
        }
    }

    let token = fresh_token();
    if let Some(dir) = path.parent() {
        if std::fs::create_dir_all(dir).is_ok() {
            ensure_self_ignoring(dir);
            let _ = std::fs::write(&path, &token);
        }
    }
    token
}

/// Keep this checkout's lane token out of git, and `checks.json` in it,
/// whatever else `.crag/.gitignore` says.
///
/// The lane token is per checkout and never committed; `checks.json` is what
/// CI reads (see [`crate::instruction::manifest`]) and must be. A project's own lines are
/// kept, in its own line endings, except an ignore-everything `*`, which
/// would hide `checks.json`. The two lines crag needs are kept last, so the
/// negation outranks any broader rule above it. The project's top-level
/// `.gitignore` is never touched.
pub(crate) fn ensure_self_ignoring(crag_dir: &Path) {
    const CHECKS: &str = "!checks.json";
    let ignore = crag_dir.join(".gitignore");
    let current = std::fs::read_to_string(&ignore).unwrap_or_default();
    let newline = if current.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<&str> = current
        .lines()
        .filter(|l| !matches!(l.trim(), "*" | LANE_FILE | CHECKS))
        .collect();
    lines.push(LANE_FILE);
    lines.push(CHECKS);
    let next = lines.join(newline) + newline;
    if next != current {
        let _ = std::fs::write(ignore, next);
    }
}

/// A random, path-agnostic vantage token.
///
/// Hand-rolled rather than pulled from a uuid crate: this needs 128 bits that
/// no two checkouts share, not RFC-4122 conformance, and the value is opaque
/// to everything that reads it.
pub fn fresh_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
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
/// directory gets its OWN device id, so two throwaway daemons on two copies are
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

pub fn is_git_repo(repo: &Path) -> bool {
    crate::read::gitdir::discover(repo).is_some()
}

fn commit_reachable(repo: &Path, sha: &str) -> bool {
    crate::read::git::stdout(&["cat-file", "-e", &format!("{sha}^{{commit}}")], repo).is_some()
}

/// Paths from `git status --porcelain=v1 --untracked-files=all`.
///
/// Each line is `XY PATH`, or `XY PATH1 -> PATH2` for a rename, where PATH2 is
/// what exists NOW and is the one that matters. A path git had to quote arrives
/// wrapped in double quotes with C-style escapes inside; the wrapping is
/// stripped and the interior deliberately is not unescaped. Worst case an
/// exotic path fails to intersect anything and this feed reports one fewer
/// changed file — report less, never fabricate.
fn parse_porcelain_paths(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.len() >= 4)
        .map(|l| {
            // "XY " is always exactly three characters wide, and the third is
            // a significant space that must not be trimmed away before the
            // slice.
            let rest = &l[3..];
            let rest = rest
                .split_once(" -> ")
                .map_or(rest, |(_, after)| after)
                .trim();
            let bytes = rest.as_bytes();
            if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
                &rest[1..rest.len() - 1]
            } else {
                rest
            }
        })
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Files that moved in `repo` since `since_commit`, plus the current HEAD.
///
/// Paths are repo-relative and forward-slash, de-duplicated and sorted.
///
/// `since_commit` may be absent (first look) or a sha this clone no longer has
/// (a rebase or a GC since it was recorded). BOTH degrade to "no changed files,
/// just record where we are now" rather than diffing against something that
/// cannot be proven to have existed.
///
/// Two sources are unioned, because "what moved" means everything this checkout
/// can currently see differently, not only what got committed. Untracked files
/// are included on purpose: a check reading a not-yet-tracked file answers
/// `missing`, and the moment that file exists is exactly the moment the trigger
/// should notice. Working-tree state has no "since" of its own — `git status`
/// always reports the full current delta — so it is asked unconditionally on
/// every call, first look or not.
pub fn changed_since(repo: &Path, since_commit: Option<&str>) -> (Vec<String>, Option<String>) {
    if !is_git_repo(repo) {
        return (Vec::new(), None);
    }
    let Some(head) = head_commit(repo) else {
        return (Vec::new(), None);
    };

    let mut changed: std::collections::BTreeSet<String> = Default::default();

    if let Some(since) = since_commit {
        if commit_reachable(repo, since) {
            if let Some(out) =
                crate::read::git::stdout(&["diff", "--name-only", &format!("{since}..HEAD")], repo)
            {
                changed.extend(nonempty_lines(&out));
            }
        }
    }

    if let Some(out) =
        crate::read::git::stdout(&["status", "--porcelain=v1", "--untracked-files=all"], repo)
    {
        changed.extend(parse_porcelain_paths(&out));
    }

    (changed.into_iter().collect(), Some(head))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_keeps_the_destination_of_a_rename() {
        // PATH2 is what exists now; a check reading PATH1 will report it gone
        // on its own, which is the correct separate observation.
        let paths =
            parse_porcelain_paths("R  old/a.rs -> new/b.rs\n M src/x.rs\n?? untracked.txt\n");
        assert_eq!(paths, vec!["new/b.rs", "src/x.rs", "untracked.txt"]);
    }

    #[test]
    fn porcelain_does_not_eat_the_significant_leading_space() {
        // " M path" — the status field is two columns wide and the first is a
        // space here. Trimming the line before slicing would swallow one
        // character of the path.
        assert_eq!(parse_porcelain_paths(" M a.rs\n"), vec!["a.rs"]);
        assert_eq!(parse_porcelain_paths("?? b.rs\n"), vec!["b.rs"]);
        assert_eq!(parse_porcelain_paths("MM c.rs\n"), vec!["c.rs"]);
    }

    #[test]
    fn a_quoted_path_loses_its_wrapping_but_keeps_its_interior() {
        assert_eq!(
            parse_porcelain_paths("?? \"we\\303\\251ird.rs\"\n"),
            vec!["we\\303\\251ird.rs"]
        );
    }

    #[test]
    fn porcelain_ignores_lines_too_short_to_carry_a_path() {
        assert!(parse_porcelain_paths("\n M\nXY\n").is_empty());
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
    fn a_lane_persists_and_is_reused_verbatim() {
        let dir = std::env::temp_dir().join(format!("crag-lane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let first = lane_binding(Some(&dir));
        let second = lane_binding(Some(&dir));
        assert_eq!(first, second, "the persisted token IS the identity");

        // The token hides itself from the host repository; checks.json,
        // beside it, does not.
        let ignore = dir.join(LANE_DIR).join(".gitignore");
        assert_eq!(
            std::fs::read_to_string(ignore).unwrap(),
            "lane\n!checks.json\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_checks_file_is_never_ignored_whatever_the_rules_above_it() {
        let dir = std::env::temp_dir().join(format!("crag-lane-narrow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(LANE_DIR)).unwrap();
        let crag = dir.join(LANE_DIR);
        let ignore = crag.join(".gitignore");
        let read = || std::fs::read_to_string(&ignore).unwrap();

        std::fs::write(&ignore, "*\n").unwrap();
        ensure_self_ignoring(&crag);
        assert_eq!(read(), "lane\n!checks.json\n");

        std::fs::write(&ignore, "/*\n").unwrap();
        ensure_self_ignoring(&crag);
        assert_eq!(
            read(),
            "/*\nlane\n!checks.json\n",
            "the negation comes last"
        );

        std::fs::write(&ignore, "scratch/\r\n").unwrap();
        ensure_self_ignoring(&crag);
        assert_eq!(
            read(),
            "scratch/\r\nlane\r\n!checks.json\r\n",
            "line endings kept"
        );

        ensure_self_ignoring(&crag);
        assert_eq!(read(), "scratch/\r\nlane\r\n!checks.json\r\n", "idempotent");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_lane_file_is_not_a_vantage() {
        let dir = std::env::temp_dir().join(format!("crag-lane-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(LANE_DIR)).unwrap();
        std::fs::write(dir.join(LANE_DIR).join(LANE_FILE), "   \n").unwrap();

        let token = lane_binding(Some(&dir));
        assert!(
            !token.trim().is_empty(),
            "an empty file mints fresh rather than binding to nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
    fn head_short_names_this_repositorys_current_commit() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let Some(head) = head_short(here) else {
            return; // git absent: nothing to assert
        };
        assert_eq!(head.len(), 7);
        assert!(head.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn head_short_is_none_outside_any_repository() {
        assert_eq!(head_short(&std::env::temp_dir()), None);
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
