//! The checks an instruction file yielded, committed beside it.
//!
//! The ledger lives on one machine. CI does not have it, and a pull request
//! is exactly where a rule breaks — a PR can delete a path an instruction file
//! names. So every file crag verifies also gets `.crag/checks.json`: the
//! `repo` checks its statements yielded, each with the claim, the spec, the
//! polarity, the statement it is stated in (its text and first line), how
//! much of that statement it reads, and whether it earned trust. `crag
//! check` reads that file anywhere the repository is — no ledger, no daemon —
//! and answers every entry (THE-LOOP §8: CI answers only `repo` checks).
//!
//! The file is committed, so it holds only what a checkout can answer:
//! repository-relative paths and the patterns, keys and polarity read in
//! them. A machine check (an absolute path, a port, a URL, another
//! repository), a session check and a judged check are left out — no device
//! path, project name, lane or reading ever reaches it.
//!
//! The file is a projection of the ledger, rewritten whenever the status
//! block is, and deterministic: identical checks produce identical bytes, so
//! it only shows up in a diff when what crag verifies actually changed.

use crate::spec::{Kind, Spec};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const PATH: &str = ".crag/checks.json";

/// 2: entries carry the statement (and `covers`/`gap`) where 1 carried the
/// line's text under `text`; a version-1 manifest still reads.
pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub version: u32,
    /// Instruction file (repo-relative) → the checks its lines yielded.
    pub files: BTreeMap<String, Vec<Entry>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    /// The statement's first line when the manifest was written.
    pub line: usize,
    /// The statement the rule is stated in, normalised
    /// ([`crate::instruction::statement`]). CI finds the rule by it, so a
    /// rule rewritten or deleted since is no longer gated on. A manifest
    /// written before statements carries the line's text under `text`.
    #[serde(alias = "text")]
    pub statement: String,
    pub claim: String,
    pub kind: String,
    /// The spec as the reader takes it, without the ledger-only `project`
    /// key: in CI every relative path is relative to the repository root.
    pub spec: serde_json::Value,
    pub trusted: bool,
    /// How much of its statement the check reads: `full`, `partial` or
    /// `existence`; absent for a check born before verdicts said it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covers: Option<String>,
    /// With `covers: partial`, what the check does not read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<String>,
}

impl Entry {
    pub fn kind(&self) -> Option<Kind> {
        Kind::parse(&self.kind)
    }

    pub fn spec(&self) -> Spec {
        Spec(self.spec.clone())
    }

    /// THE-LOOP §8's `repo` check, derived: a check reading a path inside the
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

/// One repo check answered against a checkout.
#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub file: String,
    pub line: usize,
    pub claim: String,
    pub kind: String,
    pub verdict: &'static str,
    pub trusted: bool,
    /// Whether this finding fails the gate: a trusted check that is stale
    /// or violated. An unproven check is never a finding (THE-LOOP §3), and
    /// `not_here` is a statement about the vantage, not the repository.
    pub fails: bool,
    /// What was read and what came back, in one line
    /// ([`crate::reply::CheckResult::gist`]).
    pub found: Option<String>,
}

/// Answer every `repo` check in `manifest` against the checkout at `root`.
///
/// A check is answered only while its instruction file still states it: the
/// file is split into statements and the rule's statement found by its text,
/// wherever it has moved to. A rule rewritten or removed, or an
/// instruction file that no longer exists, is not gated — fixing the file is
/// the remedy the gate names, and it must clear the gate. Relative paths in
/// specs resolve against `root`.
pub fn evaluate(root: &Path, manifest: &Manifest) -> Vec<Finding> {
    use crate::read::{read, ExecContext};
    use crate::reply::{verdict, PreviousResult, Verdict};

    const PROJECT: &str = "checkout";
    let resolve = |_: &str| Some(root.to_path_buf());
    let ctx = ExecContext {
        resolve_root: &resolve,
    };
    let mut out = Vec::new();
    for (file, entries) in &manifest.files {
        let Ok(stated) = std::fs::read_to_string(root.join(file)) else {
            continue;
        };
        let statements: Vec<crate::instruction::section::Statement> =
            crate::instruction::section::split(&stated)
                .into_iter()
                .flat_map(|s| s.statements)
                .collect();
        for e in entries.iter().filter(|e| e.is_repo()) {
            let Some(at) = stated_at(&statements, e) else {
                continue;
            };
            let Some(kind) = e.kind() else { continue };
            let mut spec = e.spec();
            if let Some(obj) = spec.0.as_object_mut() {
                obj.insert("project".into(), PROJECT.into());
            }
            let Some(result) = read(kind, &spec, &ctx) else {
                continue;
            };
            let reading = PreviousResult {
                outcome: result.outcome,
                reply: result.reply.clone(),
                holds: None,
            };
            let v = verdict(kind, &spec, Some(&reading), None);
            let fails = e.trusted && matches!(v, Verdict::Stale | Verdict::Violated);
            out.push(Finding {
                file: file.clone(),
                line: at,
                claim: e.claim.clone(),
                kind: e.kind.clone(),
                verdict: crate::fact::Fact::of(
                    false,
                    crate::anchor::is_named(kind, &spec, &[&e.claim]),
                    e.trusted,
                    v,
                    false,
                )
                .as_str(),
                trusted: e.trusted,
                fails,
                found: Some(result.gist(kind, &spec)),
            });
        }
    }
    out
}

/// The first line of the statement `e` is stated in: the statement whose
/// text is `e`'s, nearest the line recorded; else, for an entry written
/// before statements, the statement holding its line's text.
fn stated_at(statements: &[crate::instruction::section::Statement], e: &Entry) -> Option<usize> {
    let nearest = |found: Vec<&crate::instruction::section::Statement>| {
        found
            .into_iter()
            .min_by_key(|s| s.first_line().abs_diff(e.line))
            .map(|s| s.first_line())
    };
    let want = e.statement.trim();
    if want.is_empty() {
        return None;
    }
    let exact: Vec<_> = statements.iter().filter(|s| s.text == want).collect();
    if !exact.is_empty() {
        return nearest(exact);
    }
    let line = crate::instruction::statement::normalise_line(want);
    nearest(
        statements
            .iter()
            .filter(|s| !line.is_empty() && s.text.contains(&line))
            .collect(),
    )
}

pub fn read(root: &Path) -> Result<Manifest> {
    let text = std::fs::read_to_string(root.join(PATH))?;
    Ok(serde_json::from_str(&text)?)
}

/// Rewrite `instruction_path`'s entry in the repository's manifest from what
/// the ledger said ([`crate::instruction::status::Snapshot`]): its `repo`
/// checks ([`Entry::is_repo`]), each spec without its `project` key. Other
/// files' entries are kept as they are. The file is written only when its bytes
/// change, and whole ([`crate::instruction::status::write_atomic`]).
pub fn write(
    root: &Path,
    snapshot: &crate::instruction::status::Snapshot,
    instruction_path: &str,
    text: &str,
) -> Result<()> {
    let placed = snapshot.current_statements(text);
    let mut entries: Vec<Entry> = snapshot
        .checks
        .iter()
        .map(|r| &r.check)
        .flat_map(|c| {
            let mut spec = c.spec.0.clone();
            if let Some(obj) = spec.as_object_mut() {
                obj.remove("project");
            }
            placed
                .get(&c.id)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(move |p| Entry {
                    line: p.first_line(),
                    statement: p.text,
                    covers: c.covers.clone(),
                    gap: c
                        .gap
                        .clone()
                        .filter(|_| c.covers.as_deref() == Some("partial")),
                    claim: c.asks.clone(),
                    kind: c.kind.as_str().to_string(),
                    spec: spec.clone(),
                    trusted: crate::instruction::status::Trust::parse(&c.trust)
                        == crate::instruction::status::Trust::Trusted,
                })
        })
        .filter(Entry::is_repo)
        .collect();
    entries.sort_by(|a, b| (a.line, &a.claim).cmp(&(b.line, &b.claim)));

    let mut manifest = read(root).unwrap_or(Manifest {
        version: VERSION,
        files: BTreeMap::new(),
    });
    manifest.version = VERSION;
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
    let dir = full.parent().expect("PATH has a parent");
    std::fs::create_dir_all(dir)?;
    crate::identity::ensure_self_ignoring(dir);
    crate::instruction::status::write_atomic(&full, &next)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: &str, spec: serde_json::Value) -> Entry {
        Entry {
            line: 0,
            statement: format!("rule about {spec}"),
            claim: format!("rule about {spec}"),
            kind: kind.into(),
            spec,
            trusted: true,
            covers: None,
            gap: None,
        }
    }

    fn checkout(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-manifest-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/app.js"), "export const x = 1;\n").unwrap();
        dir
    }

    /// A manifest of `entries`, numbered in order, and an AGENTS.md in `root`
    /// stating each of them on its line.
    fn manifest(root: &Path, entries: Vec<Entry>) -> Manifest {
        let entries: Vec<Entry> = entries
            .into_iter()
            .enumerate()
            .map(|(i, e)| Entry { line: i + 1, ..e })
            .collect();
        let text: Vec<String> = entries
            .iter()
            .map(|e| format!("- {}", e.statement))
            .collect();
        std::fs::write(root.join("AGENTS.md"), text.join("\n") + "\n").unwrap();
        let mut files = BTreeMap::new();
        files.insert("AGENTS.md".to_string(), entries);
        Manifest { version: 1, files }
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
    fn a_trusted_check_whose_target_is_gone_fails_the_gate() {
        let root = checkout("gone");
        let m = manifest(
            &root,
            vec![
                entry("path", serde_json::json!({"path": "src/"})),
                entry("path", serde_json::json!({"path": "bin/crag.js"})),
            ],
        );
        let found = evaluate(&root, &m);
        assert_eq!(found.len(), 2);
        assert!(!found[0].fails, "src/ holds");
        assert_eq!(found[1].verdict, "changed");
        assert!(found[1].fails);
        assert!(
            found[1]
                .found
                .as_deref()
                .unwrap()
                .ends_with(" does not exist"),
            "{:?}",
            found[1].found
        );
    }

    #[test]
    fn fixing_the_file_clears_the_gate() {
        let root = checkout("fixed");
        let m = manifest(
            &root,
            vec![entry("path", serde_json::json!({"path": "bin/crag.js"}))],
        );
        assert!(evaluate(&root, &m)[0].fails);
        // The rule is rewritten: nothing states the dead path any more.
        std::fs::write(root.join("AGENTS.md"), "- the entry is the crag binary\n").unwrap();
        assert!(evaluate(&root, &m).is_empty());
        // The whole instruction file is removed.
        std::fs::remove_file(root.join("AGENTS.md")).unwrap();
        assert!(evaluate(&root, &m).is_empty());
    }

    #[test]
    fn a_rule_that_moved_is_reported_where_it_now_is() {
        let root = checkout("moved");
        let e = entry("path", serde_json::json!({"path": "bin/crag.js"}));
        let text = e.statement.clone();
        let m = manifest(&root, vec![e]);
        std::fs::write(
            root.join("AGENTS.md"),
            format!("# Heading\n\n- {text}\n  wrapped onto a second line\n"),
        )
        .unwrap();
        let found = evaluate(&root, &m);
        assert_eq!(found[0].line, 3);
        assert!(found[0].fails);
    }

    #[test]
    fn a_version_one_manifest_still_finds_its_rules_by_their_line_text() {
        let root = checkout("v1");
        std::fs::write(
            root.join("AGENTS.md"),
            "# Rules\n- the entry is bin/crag.js\n",
        )
        .unwrap();
        let v1 = r#"{"version": 1, "files": {"AGENTS.md": [{
            "line": 2, "text": "- the entry is bin/crag.js", "claim": "c",
            "kind": "path", "spec": {"path": "bin/crag.js"}, "trusted": true }]}}"#;
        let m: Manifest = serde_json::from_str(v1).unwrap();
        let found = evaluate(&root, &m);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, 2);
        assert!(found[0].fails);
    }

    #[test]
    fn an_unproven_check_never_fails_the_gate() {
        let root = checkout("unproven");
        let mut e = entry("path", serde_json::json!({"path": "bin/crag.js"}));
        e.trusted = false;
        let found = evaluate(&root, &manifest(&root, vec![e]));
        assert_eq!(found[0].verdict, "unknown", "the word every view shows");
        assert!(!found[0].fails);
    }

    #[test]
    fn a_violated_prohibition_fails_and_a_kept_one_passes() {
        let root = checkout("prohibition");
        let m = manifest(
            &root,
            vec![
                entry(
                    "file_contains",
                    serde_json::json!({"path": "src/app.js", "pattern": "console.log", "expect": "absent"}),
                ),
                entry(
                    "file_contains",
                    serde_json::json!({"path": "src/app.js", "pattern": "export", "expect": "absent"}),
                ),
            ],
        );
        let found = evaluate(&root, &m);
        assert_eq!(found[0].verdict, "holds");
        assert!(!found[0].fails);
        assert_eq!(found[1].verdict, "violated");
        assert!(found[1].fails);
    }

    #[test]
    fn a_machine_check_is_not_answered_in_ci() {
        let root = checkout("machine");
        let m = manifest(
            &root,
            vec![entry(
                "port",
                serde_json::json!({"host": "127.0.0.1", "port": 1}),
            )],
        );
        assert!(evaluate(&root, &m).is_empty());
    }

    #[test]
    fn a_manifest_round_trips() {
        let root = checkout("roundtrip");
        let m = manifest(
            &root,
            vec![entry("path", serde_json::json!({"path": "src/"}))],
        );
        let text = serde_json::to_string_pretty(&m).unwrap();
        assert_eq!(serde_json::from_str::<Manifest>(&text).unwrap(), m);
    }

    /// The manifest is committed: one ledger holding a repository check
    /// beside machine, session and judged checks writes only the first, and
    /// nothing in the file names this machine.
    #[test]
    fn a_manifest_written_from_a_ledger_carries_no_device_path() {
        use crate::recall::{attach, CheckDraft};
        use crate::spec::Spec;
        let dir = std::env::temp_dir().join(format!("crag-manifest-ledger-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let device_file = crate::paths::slash(dir.join("notes.txt"));
        let device_dir = crate::paths::slash(&dir);
        let drafts = [
            (Kind::Path, serde_json::json!({ "path": "src/" })),
            (Kind::Path, serde_json::json!({ "path": device_dir })),
            (
                Kind::FileContains,
                serde_json::json!({ "path": device_file, "pattern": "x" }),
            ),
            (
                Kind::ConfigKey,
                serde_json::json!({ "path": "../elsewhere/Cargo.toml", "key": "package.name" }),
            ),
            (
                Kind::Port,
                serde_json::json!({ "host": "127.0.0.1", "port": 8786 }),
            ),
            (
                Kind::Http,
                serde_json::json!({ "url": "http://127.0.0.1:8786/health" }),
            ),
            (
                Kind::Session,
                serde_json::json!({ "rule": "never", "call": { "tool": "Bash", "matches": "rm -rf" } }),
            ),
            (Kind::Judged, serde_json::json!({ "every_days": 30 })),
        ];
        let text = format!(
            "# One\n{}",
            (0..drafts.len())
                .map(|i| format!("- rule {i}\n"))
                .collect::<String>()
        );

        let db = dir.join("engine.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let note = crate::source::find_or_create_repo(&conn, "widget", "AGENTS.md").unwrap();
        let stated: Vec<(i64, usize)> = drafts
            .iter()
            .enumerate()
            .map(|(i, (kind, spec))| {
                let draft = CheckDraft {
                    claim: format!("rule {i}"),
                    kind: *kind,
                    spec: Spec(spec.clone()),
                    label: None,
                    reads: vec!["the rule's own subject".into()],
                };
                (attach(&conn, note, &draft, &|_| None, None).unwrap(), i)
            })
            .collect();
        let section = &crate::instruction::section::split(&text)[0];
        crate::instruction::site::restate(&conn, note, section, &stated).unwrap();

        let store = crate::store::Store::open_readonly(&db).unwrap();
        let snapshot = crate::instruction::status::snapshot(&store, note, "dev").unwrap();
        write(&dir, &snapshot, "AGENTS.md", &text).unwrap();

        let written = std::fs::read_to_string(dir.join(PATH)).unwrap();
        let m: Manifest = serde_json::from_str(&written).unwrap();
        let kept = &m.files["AGENTS.md"];
        assert_eq!(kept.len(), 1, "{written}");
        assert_eq!(kept[0].spec, serde_json::json!({ "path": "src/" }));
        assert!(
            !written.contains(&device_dir) && !written.contains("widget"),
            "{written}"
        );
        // No string anywhere in the file is an absolute path.
        fn strings(v: &serde_json::Value, out: &mut Vec<String>) {
            match v {
                serde_json::Value::String(s) => out.push(s.clone()),
                serde_json::Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
                serde_json::Value::Object(o) => o.values().for_each(|v| strings(v, out)),
                _ => {}
            }
        }
        let mut all = Vec::new();
        strings(&serde_json::from_str(&written).unwrap(), &mut all);
        for s in &all {
            let b = s.as_bytes();
            let drive = b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
            assert!(!s.starts_with('/') && !drive, "{s:?} in {written}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
