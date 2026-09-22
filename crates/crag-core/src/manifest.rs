//! The checks an instruction file yielded, committed beside it.
//!
//! The ledger lives on one machine. CI does not have it, and a pull request
//! is exactly where a rule breaks — a PR can delete a path an instruction file
//! names. So every file crag verifies also gets `.crag/checks.json`: the
//! checks its lines yielded, each with the claim, the spec, the polarity, the
//! line it is stated on and whether it earned trust. `crag check` reads that
//! file anywhere the repository is — no ledger, no daemon — and answers every
//! `repo` check (THE-LOOP §8: CI gates on `repo` checks only).
//!
//! The file is a projection of the ledger, rewritten whenever the status
//! block is, and deterministic: identical checks produce identical bytes, so
//! it only shows up in a diff when what crag verifies actually changed.

use crate::spec::{Kind, Spec};
use crate::store::Store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const PATH: &str = ".crag/checks.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub version: u32,
    /// Instruction file (repo-relative) → the checks its lines yielded.
    pub files: BTreeMap<String, Vec<Entry>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub line: usize,
    pub claim: String,
    pub kind: String,
    /// The spec as the reader takes it, without the ledger-only `project`
    /// key: in CI every relative path is relative to the repository root.
    pub spec: serde_json::Value,
    pub trusted: bool,
}

impl Entry {
    pub fn kind(&self) -> Option<Kind> {
        Kind::parse(&self.kind)
    }

    pub fn spec(&self) -> Spec {
        Spec(self.spec.clone())
    }

    /// THE-LOOP §2's `about`, derived: a check reading a path inside the
    /// repository is about the repository and answerable anywhere it is
    /// checked out. Absolute paths, parent escapes, and every network read
    /// are about a machine.
    pub fn is_repo(&self) -> bool {
        let Some(kind) = self.kind() else {
            return false;
        };
        if !kind.reads_a_path() && kind != Kind::GitHistory {
            return false;
        }
        match self.spec.get("path").and_then(|p| p.as_str()) {
            Some(p) => is_repo_relative(p),
            None => kind == Kind::GitHistory && self.spec.get("repo").is_none(),
        }
    }
}

fn is_repo_relative(p: &str) -> bool {
    let b = p.as_bytes();
    let absolute = p.starts_with('/')
        || p.starts_with('\\')
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':');
    !absolute && !p.split(['/', '\\']).any(|c| c == "..") && !p.trim().is_empty()
}

pub fn read(root: &Path) -> Result<Manifest> {
    let text = std::fs::read_to_string(root.join(PATH))?;
    Ok(serde_json::from_str(&text)?)
}

/// Rewrite `instruction_path`'s entry in the repository's manifest from the
/// ledger. Other files' entries are kept as they are. The file is written only
/// when its bytes change.
pub fn write(
    store: &Store,
    root: &Path,
    note_id: i64,
    instruction_path: &str,
    text: &str,
) -> Result<()> {
    let lines = crate::status::current_lines(store, note_id, text)?;
    let mut entries: Vec<Entry> = store
        .live_checks_for(note_id)?
        .into_iter()
        .filter_map(|c| {
            let line = *lines.get(&c.id)?;
            let mut spec = c.spec.0.clone();
            if let Some(obj) = spec.as_object_mut() {
                obj.remove("project");
            }
            Some(Entry {
                line,
                claim: c.asks,
                kind: c.kind.as_str().to_string(),
                spec,
                trusted: c.trust == "trusted",
            })
        })
        .collect();
    entries.sort_by(|a, b| (a.line, &a.claim).cmp(&(b.line, &b.claim)));

    let mut manifest = read(root).unwrap_or(Manifest {
        version: 1,
        files: BTreeMap::new(),
    });
    if entries.is_empty() {
        manifest.files.remove(instruction_path);
    } else {
        manifest.files.insert(instruction_path.to_string(), entries);
    }

    let full = root.join(PATH);
    let next = serde_json::to_string_pretty(&manifest)? + "\n";
    if std::fs::read_to_string(&full).ok().as_deref() == Some(next.as_str()) {
        return Ok(());
    }
    if manifest.files.is_empty() && !full.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(full.parent().expect("PATH has a parent"))?;
    std::fs::write(full, next)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: &str, spec: serde_json::Value) -> Entry {
        Entry {
            line: 1,
            claim: "c".into(),
            kind: kind.into(),
            spec,
            trusted: true,
        }
    }

    #[test]
    fn a_repository_path_is_a_repo_check_and_a_machine_path_is_not() {
        assert!(entry("path", serde_json::json!({"path": "src/"})).is_repo());
        assert!(entry(
            "file_contains",
            serde_json::json!({"path": "a.md", "pattern": "x"})
        )
        .is_repo());
        assert!(!entry("path", serde_json::json!({"path": "C:/Users/x"})).is_repo());
        assert!(!entry("path", serde_json::json!({"path": "/etc/hosts"})).is_repo());
        assert!(!entry("path", serde_json::json!({"path": "../sibling"})).is_repo());
        assert!(!entry("port", serde_json::json!({"host": "127.0.0.1", "port": 1})).is_repo());
        assert!(!entry("http", serde_json::json!({"url": "https://x"})).is_repo());
        assert!(!entry("judged", serde_json::json!({})).is_repo());
    }

    #[test]
    fn a_manifest_round_trips() {
        let mut files = BTreeMap::new();
        files.insert(
            "AGENTS.md".to_string(),
            vec![entry("path", serde_json::json!({"path": "src/"}))],
        );
        let m = Manifest { version: 1, files };
        let text = serde_json::to_string_pretty(&m).unwrap();
        assert_eq!(serde_json::from_str::<Manifest>(&text).unwrap(), m);
    }
}
