//! Finding the instruction files in a repository, and what is in them.
//!
//! THE-LOOP §6's Sections: `propose` with no path lists every instruction
//! file, each section's heading, hash, and whether it needs extraction.
//! Finding and splitting are here;
//! deciding which need extraction is a comparison against hashes already
//! stored, which belongs to whoever holds them.
//!
//! The list of filenames is CLOSED and short on purpose. A glob for anything
//! markdown would pull in a README, a changelog and every design document in
//! the tree — files nobody writes as instructions to an agent, whose prose
//! would extract into hundreds of checks nobody asked for. These four are the
//! files the harnesses themselves load.

pub mod cause;
pub mod corroborate;
pub mod manifest;
pub mod propose;
pub mod section;
pub mod site;
pub mod statement;
pub mod status;

use crate::instruction::section::Section;
use std::path::{Path, PathBuf};

/// The files an agent is handed before it does anything, in the spelling each
/// harness uses. Repo-relative, forward-slash.
pub const INSTRUCTION_FILES: [&str; 4] = [
    "AGENTS.md",
    "CLAUDE.md",
    ".cursorrules",
    ".github/copilot-instructions.md",
];

/// One instruction file as `scan` reports it.
pub struct Scanned {
    /// Repo-relative, forward-slash — the same spelling
    /// [`crate::source::find_or_create_repo`] keys a file's source on, so
    /// a scan and a source agree about what one file is.
    pub path: String,
    pub sections: Vec<Section>,
}

impl Scanned {
    /// Every line in the file that a verdict is owed for, across all its
    /// sections. Status-block lines are already excluded by the split.
    pub fn lines(&self) -> usize {
        self.sections.iter().map(|s| s.lines.len()).sum()
    }
}

/// `name` under `root`, when it is an instruction file crag may read and
/// write: one of [`INSTRUCTION_FILES`], present, inside the project once
/// links are followed, and not the same file as one earlier in the list.
///
/// A link that leaves the project would have crag write its block into a
/// file nobody opened this repository to see. Two names for one file — a
/// `CLAUDE.md` linked to `AGENTS.md` — would give one file two notes writing
/// one block, each overwriting the other; the file is known by its first name.
pub fn instruction_file(root: &Path, name: &str) -> Result<PathBuf, String> {
    let name = crate::paths::slash(name);
    let Some(pos) = INSTRUCTION_FILES.iter().position(|f| *f == name) else {
        return Err(format!(
            "{name:?} is not an instruction file; crag reads {}",
            INSTRUCTION_FILES.join(", ")
        ));
    };
    let full = root.join(&name);
    let real = full
        .canonicalize()
        .map_err(|_| format!("{name} does not exist here"))?;
    let real_root = root
        .canonicalize()
        .map_err(|_| "the project root does not exist here".to_string())?;
    if !real.starts_with(&real_root) {
        return Err(format!("{name} resolves outside the project"));
    }
    if let Some(first) = INSTRUCTION_FILES[..pos]
        .iter()
        .find(|f| root.join(f).canonicalize().ok().as_ref() == Some(&real))
    {
        return Err(format!("{name} is the same file as {first}"));
    }
    if !real.is_file() {
        return Err(format!("{name} is not a file"));
    }
    Ok(full)
}

/// Which of the known instruction files exist in this repository.
///
/// Silent about the ones that do not: a repository with no `CLAUDE.md` is not
/// missing anything, it simply does not use that harness.
pub fn find(root: &Path) -> Vec<PathBuf> {
    INSTRUCTION_FILES
        .iter()
        .filter_map(|name| instruction_file(root, name).ok())
        .collect()
}

/// Find and split every instruction file in `root`.
///
/// A file that cannot be read is skipped rather than failing the scan — one
/// unreadable file must not cost the answer about every other file beside it.
pub fn scan(root: &Path) -> Vec<Scanned> {
    let mut out = Vec::new();
    for name in INSTRUCTION_FILES {
        let Ok(full) = instruction_file(root, name) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&full) else {
            continue;
        };
        let sections = section::split(&text);
        if sections.is_empty() {
            continue;
        }
        out.push(Scanned {
            path: name.to_string(),
            sections,
        });
    }
    out
}

/// The hashes of `file`'s sections that need extraction: those whose current
/// text has not been proposed, as the file's source in `project` records it.
/// The one computation the `propose` listing's `needs_extraction` and the
/// session start's "not read yet" line share. Every section of a file that
/// has no source yet needs it.
pub fn unread_sections(
    conn: &rusqlite::Connection,
    project: &str,
    file: &Scanned,
) -> std::collections::HashSet<String> {
    let extracted = crate::source::find_repo(conn, project, &file.path)
        .and_then(|source| site::extracted(conn, source).ok())
        .unwrap_or_default();
    file.sections
        .iter()
        .filter(|s| !extracted.contains(&s.hash))
        .map(|s| s.hash.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-scan-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_repository_with_none_of_them_scans_to_nothing() {
        let dir = repo("empty");
        assert!(find(&dir).is_empty());
        assert!(scan(&dir).is_empty());
    }

    #[test]
    fn every_known_instruction_file_is_found_including_the_nested_one() {
        let dir = repo("all");
        std::fs::write(dir.join("AGENTS.md"), "# A\nbody").unwrap();
        std::fs::write(dir.join("CLAUDE.md"), "# C\nbody").unwrap();
        std::fs::write(dir.join(".cursorrules"), "# R\nbody").unwrap();
        std::fs::create_dir_all(dir.join(".github")).unwrap();
        std::fs::write(dir.join(".github/copilot-instructions.md"), "# G\nbody").unwrap();

        let scanned = scan(&dir);
        let paths: Vec<&str> = scanned.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "AGENTS.md",
                "CLAUDE.md",
                ".cursorrules",
                ".github/copilot-instructions.md"
            ]
        );
    }

    #[test]
    fn a_readme_is_never_an_instruction_file() {
        // The closed list is the point: prose nobody wrote as instructions
        // must not become hundreds of checks.
        let dir = repo("readme");
        std::fs::write(dir.join("README.md"), "# Readme\nlots of prose").unwrap();
        std::fs::write(dir.join("CHANGELOG.md"), "# Changelog").unwrap();
        assert!(scan(&dir).is_empty());
    }

    #[test]
    fn a_scanned_file_carries_its_sections_and_line_count() {
        let dir = repo("sections");
        std::fs::write(dir.join("AGENTS.md"), "# One\nbody\n\n## Two\nmore").unwrap();
        let scanned = scan(&dir);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].sections.len(), 2);
        assert_eq!(scanned[0].lines(), 5);
    }

    #[test]
    fn a_file_linked_outside_the_project_or_to_another_name_is_not_scanned() {
        let dir = repo("links");
        let outside =
            std::env::temp_dir().join(format!("crag-scan-outside-{}", std::process::id()));
        std::fs::write(&outside, "# Elsewhere\nbody").unwrap();
        std::fs::write(dir.join("AGENTS.md"), "# A\nbody").unwrap();
        let linked = |target: &Path, link: &Path| -> bool {
            #[cfg(unix)]
            return std::os::unix::fs::symlink(target, link).is_ok();
            #[cfg(windows)]
            return std::os::windows::fs::symlink_file(target, link).is_ok();
        };
        // Creating a link needs a privilege some Windows accounts lack;
        // without it there is nothing to test.
        if !linked(&dir.join("AGENTS.md"), &dir.join("CLAUDE.md"))
            || !linked(&outside, &dir.join(".cursorrules"))
        {
            return;
        }
        let paths: Vec<String> = scan(&dir).into_iter().map(|s| s.path).collect();
        assert_eq!(paths, vec!["AGENTS.md"]);
        assert!(instruction_file(&dir, "CLAUDE.md")
            .unwrap_err()
            .contains("same file as AGENTS.md"));
        assert!(instruction_file(&dir, ".cursorrules")
            .unwrap_err()
            .contains("outside the project"));
    }

    #[test]
    fn only_the_known_names_are_instruction_files() {
        let dir = repo("names");
        std::fs::write(dir.join("AGENTS.md"), "# A\nbody").unwrap();
        assert!(instruction_file(&dir, "AGENTS.md").is_ok());
        for bad in ["../AGENTS.md", "README.md", "./AGENTS.md", "agents.md", ""] {
            assert!(instruction_file(&dir, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_status_block_does_not_count_as_a_line_owed_a_verdict() {
        let dir = repo("status");
        std::fs::write(
            dir.join("AGENTS.md"),
            "# One\nreal line\n<!-- crag:status -->\ncrag: 0 rules\n<!-- crag:end -->",
        )
        .unwrap();
        let scanned = scan(&dir);
        assert_eq!(
            scanned[0].lines(),
            2,
            "only the heading and the real line are owed verdicts"
        );
    }
}
