//! Where an agent keeps what it learnt of a project outside that project: a folder for
//! each, under its own in the home folder. Each names it in its own way, read in its
//! documentation and its source on 23 December 2026. crag takes a folder only where the
//! name says for certain whose it is.

use super::Harness;
use crag_core::identity::{main_worktree, sha256_hex};
use std::path::{Path, PathBuf};

/// How an agent names that folder. `at` is under the home folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Memory {
    /// It keeps none, or one for all projects together, which is about no project more
    /// than another (Codex), or keeps it where no file is (Copilot).
    None,
    /// `<at>/<the path, with a hyphen for all but letters and digits>/memory`, of the main
    /// checkout for all its worktrees.
    Spelled { at: &'static str },
    /// The same with a hyphen and the start of the path's SHA-256 behind it, or without in
    /// earlier versions. A worktree has its own, unless the agent made it.
    SpelledAndHashed { at: &'static str },
    /// `<at>/<any name>/memory`, where the file `.project_root` beside it holds the path.
    Told { at: &'static str },
    /// `<at>/<name of the repository>-<hash>`, the hash of what its `origin` is called
    /// there (`org/repo`), or of the path.
    OfRepository { at: &'static str },
}

/// More folders than this are not looked through for the one of a project.
const MOST_PROJECTS: usize = 2_000;

/// Every folder an agent keeps for the project whose checkout is `top`, of those that are
/// there.
pub fn folders(home: &Path, top: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for h in Harness::ALL {
        for folder in of(h, home, top) {
            if folder.is_dir() && !out.contains(&folder) {
                out.push(folder);
            }
        }
    }
    out
}

fn of(h: Harness, home: &Path, top: &Path) -> Vec<PathBuf> {
    let main = main_worktree(top).unwrap_or_else(|| top.to_path_buf());
    let paths = || [top, main.as_path()].map(native);
    let under = |at: &str, name: String| h.placed(home, &format!("{at}/{name}"));
    match h.dialect().memory {
        Memory::None => Vec::new(),
        Memory::Spelled { at } => {
            vec![under(at, spelled(&native(&main))).join("memory")]
        }
        Memory::SpelledAndHashed { at } => {
            let names = paths().into_iter().flat_map(|path| {
                let path = match cfg!(windows) {
                    true => path.to_lowercase(),
                    false => path,
                };
                let plain = spelled(&path);
                let begins: String = plain.chars().take(120).collect();
                let hash = sha256_hex(path.as_bytes());
                [format!("{begins}-{}", &hash[..16]), plain]
            });
            names.map(|name| under(at, name).join("memory")).collect()
        }
        Memory::Told { at } => {
            let is_ours = |folder: &PathBuf| {
                let told = std::fs::read_to_string(folder.join(".project_root"));
                told.is_ok_and(|told| {
                    let told = Path::new(told.trim());
                    if crag_core::pages::is_far(told) {
                        return false;
                    }
                    [top, &main]
                        .iter()
                        .any(|p| crate::standing::same_dir(p, told))
                })
            };
            let all = std::fs::read_dir(h.placed(home, at)).into_iter().flatten();
            let all = all.take(MOST_PROJECTS).flatten().map(|entry| entry.path());
            all.filter(is_ours).map(|f| f.join("memory")).collect()
        }
        Memory::OfRepository { at } => {
            let there = h.placed(home, at);
            // git is only asked where the agent has any.
            if !there.is_dir() {
                return Vec::new();
            }
            let url = ["config", "--get", "remote.origin.url"];
            let url = crag_core::read::git::stdout(&url, top);
            let known = url.as_deref().and_then(|url| repository(url.trim()));
            let name = match &known {
                Some(known) => known.rsplit('/').next().unwrap_or(known).to_string(),
                None => top.file_name().unwrap_or_default().to_string_lossy().into(),
            };
            let of = known.unwrap_or_else(|| native(top));
            let name = match slug(&name) {
                name if name.is_empty() => "workspace".to_string(),
                name => name,
            };
            let hash = blake3_begins(of.as_bytes());
            hash.map(|hash| there.join(format!("{name}-{hash:08x}")))
                .into_iter()
                .collect()
        }
    }
}

/// A path as its system writes it.
fn native(path: &Path) -> String {
    let path = path.to_string_lossy();
    match cfg!(windows) {
        true => path.replace('/', "\\"),
        false => path.into_owned(),
    }
}

/// A path with a hyphen for every sign that is no letter or digit of ASCII. One outside
/// the first 65,536 counts for two, as JavaScript counts.
fn spelled(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c.is_ascii_alphanumeric() {
            true => out.push(c),
            false => out.extend(std::iter::repeat_n('-', c.len_utf16())),
        }
    }
    out
}

/// `org/repo` out of the address of a remote.
fn repository(url: &str) -> Option<String> {
    let path = match url.split_once(':')? {
        (host, path) if host.contains('@') && !host.contains('/') => path,
        _ => url.split("//").nth(1)?.split_once('/')?.1,
    };
    let path = path.trim_end_matches(".git").trim_matches('/');
    path.contains('/').then(|| path.to_string())
}

/// Small letters and digits, and one hyphen for whatever is between them, at most 40.
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        match c.is_ascii_alphanumeric() {
            true => out.push(c),
            false if !out.ends_with('-') => out.push('-'),
            false => {}
        }
    }
    let begins: String = out.chars().take(40).collect();
    begins.trim_matches('-').to_string()
}

/// The first four bytes of the BLAKE3 hash of at most 1,024 bytes, which is one chunk.
/// It is how another program names a folder, and proves nothing.
fn blake3_begins(bytes: &[u8]) -> Option<u32> {
    const START: [u32; 8] = [
        0x6A09_E667,
        0xBB67_AE85,
        0x3C6E_F372,
        0xA54F_F53A,
        0x510E_527F,
        0x9B05_688C,
        0x1F83_D9AB,
        0x5BE0_CD19,
    ];
    const NEXT: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];
    const MIXED: [[usize; 4]; 8] = [
        [0, 4, 8, 12],
        [1, 5, 9, 13],
        [2, 6, 10, 14],
        [3, 7, 11, 15],
        [0, 5, 10, 15],
        [1, 6, 11, 12],
        [2, 7, 8, 13],
        [3, 4, 9, 14],
    ];
    if bytes.len() > 1024 {
        return None;
    }
    let blocks: Vec<&[u8]> = match bytes {
        [] => vec![&[]],
        _ => bytes.chunks(64).collect(),
    };
    let mut value = START;
    for (n, block) in blocks.iter().enumerate() {
        let mut words = [0u32; 16];
        for (i, b) in block.iter().enumerate() {
            words[i / 4] |= u32::from(*b) << (8 * (i % 4));
        }
        // The first block of a chunk, its last one, and that it is the root.
        let first = u32::from(n == 0);
        let last = if n + 1 == blocks.len() { 2 | 8 } else { 0 };
        let mut s = [0u32; 16];
        s[..8].copy_from_slice(&value);
        s[8..12].copy_from_slice(&START[..4]);
        s[14] = block.len() as u32;
        s[15] = first | last;
        for _ in 0..7 {
            for (k, [a, b, c, d]) in MIXED.into_iter().enumerate() {
                for (word, turns) in [(words[2 * k], [16, 12]), (words[2 * k + 1], [8, 7])] {
                    s[a] = s[a].wrapping_add(s[b]).wrapping_add(word);
                    s[d] = (s[d] ^ s[a]).rotate_right(turns[0]);
                    s[c] = s[c].wrapping_add(s[d]);
                    s[b] = (s[b] ^ s[c]).rotate_right(turns[1]);
                }
            }
            words = NEXT.map(|i| words[i]);
        }
        for i in 0..8 {
            value[i] = s[i] ^ s[i + 8];
        }
    }
    Some(value[0].swap_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_made_as_each_agent_makes_it() {
        assert_eq!(spelled("D:\\w\\my shop"), "D--w-my-shop");
        assert_eq!(spelled("/w/é/😀"), "-w-----");
        for (url, name) in [
            ("git@example.com:org/repo.git", Some("org/repo")),
            ("https://example.com/org/repo.git", Some("org/repo")),
            (
                "ssh://git@example.com/group/sub/repo",
                Some("group/sub/repo"),
            ),
            ("/srv/git/repo.git", None),
            ("https://example.com/repo", None),
        ] {
            assert_eq!(repository(url).as_deref(), name, "{url}");
        }
        assert_eq!(slug("My  Shop.é2"), "my-shop-2");
        // From the published test values of BLAKE3.
        assert_eq!(blake3_begins(b""), Some(0xaf13_49b9));
        assert_eq!(blake3_begins(b"abc"), Some(0x6437_b3ac));
        assert_eq!(blake3_begins(&[0; 1025]), None);
    }

    #[test]
    fn the_folder_of_a_project_is_found_and_no_other() {
        let dir = std::env::temp_dir().join(format!("crag-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (home, top) = (dir.join("home"), dir.join("work").join("shop"));
        std::fs::create_dir_all(&top).unwrap();
        let top = top.canonicalize().unwrap();
        let top = PathBuf::from(crag_core::identity::strip_verbatim(&top.to_string_lossy()));
        let path = top.to_string_lossy().into_owned();
        assert_eq!(folders(&home, &top), Vec::<PathBuf>::new());
        let low = match cfg!(windows) {
            true => path.to_lowercase(),
            false => path.clone(),
        };
        let of_qwen = format!("{}-{}", spelled(&low), &sha256_hex(low.as_bytes())[..16]);
        let hash = blake3_begins(path.as_bytes()).unwrap();
        let ours = [
            home.join(".claude/projects")
                .join(spelled(&path))
                .join("memory"),
            home.join(".grok/memory-v2/workspaces")
                .join(format!("shop-{hash:08x}")),
            home.join(".gemini/tmp/shop-1/memory"),
            home.join(".qwen/projects").join(of_qwen).join("memory"),
        ];
        let others = [
            home.join(".claude/projects/-w-other/memory"),
            home.join(".grok/memory-v2/workspaces/shop-00000000"),
            home.join(".gemini/tmp/shop/memory"),
        ];
        for folder in ours.iter().chain(&others) {
            std::fs::create_dir_all(folder).unwrap();
        }
        let tmp = home.join(".gemini/tmp");
        std::fs::write(tmp.join("shop-1/.project_root"), &path).unwrap();
        std::fs::write(tmp.join("shop/.project_root"), "/w/other/shop").unwrap();
        let mut found = folders(&home, &top);
        let mut ours = ours.to_vec();
        found.sort();
        ours.sort();
        assert_eq!(found, ours);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
