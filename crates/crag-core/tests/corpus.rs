//! The accuracy corpus: scripted changes to a real repository, each labelled
//! with the fact that is true afterwards, read through the same path every
//! surface reads through (reader, verdict, [`Fact::of`]). One disagreement
//! fails the build.
//!
//! What "true" means is fixed by the design (docs/DESIGN-1.0.md §2): a fact
//! is about the thing the statement names, as the statement says it. So a
//! function renamed to a name that still contains the old one HOLDS (the
//! named text is there), a key moved to another file is CHANGED in the file
//! the statement names, and a check whose claim names none of what it reads
//! is UNKNOWN whatever happened.

use crag_core::fact::Fact;
use crag_core::read::{read, ExecContext};
use crag_core::spec::{Kind, Spec};
use crag_core::verdict::Verdict;
use crag_core::PreviousResult;
use std::path::{Path, PathBuf};

/// One case: the files before, the change, the check, and the true fact.
struct Case {
    name: &'static str,
    before: &'static [(&'static str, &'static str)],
    change: fn(&Path),
    claim: &'static str,
    kind: Kind,
    spec: serde_json::Value,
    truth: Fact,
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn nothing(_: &Path) {}

fn fact_of(root: &Path, c: &Case) -> Fact {
    let mut spec = c.spec.clone();
    spec["project"] = "p".into();
    let spec = Spec(spec);
    crag_core::spec::validate(c.kind, &spec).unwrap();
    let r = root.to_path_buf();
    let resolve = move |_: &str| Some(r.clone());
    let ctx = ExecContext {
        resolve_root: &resolve,
    };
    let result = read(c.kind, &spec, &ctx).expect("a readable kind");
    let latest = PreviousResult {
        outcome: result.outcome,
        reply: result.reply,
        holds: None,
    };
    let verdict: Verdict = crag_core::verdict::verdict(c.kind, &spec, Some(&latest), None);
    Fact::of(
        false,
        crag_core::anchor::is_named(c.kind, &spec, &[c.claim]),
        // Every case's check held before its change: trust is earned.
        true,
        verdict,
        false,
    )
}

fn cases() -> Vec<Case> {
    const DAEMON: &[(&str, &str)] = &[(
        "src/daemon.rs",
        "fn recall() {\n    crag_core::deliver_checks(store);\n}\n",
    )];
    const CONFIG: &[(&str, &str)] = &[("settings.toml", "[server]\nport = 8786\n")];
    const ENTRY: &[(&str, &str)] = &[("src/index.ts", "export {}\n")];
    vec![
        Case {
            name: "unchanged text holds",
            before: DAEMON,
            change: nothing,
            claim: "recall calls crag_core::deliver_checks",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Holds,
        },
        Case {
            name: "a rename that keeps the named text holds",
            before: DAEMON,
            change: |r| {
                write(
                    r,
                    "src/daemon.rs",
                    "fn recall() {\n    crag_core::deliver_checks_until(store);\n}\n",
                )
            },
            claim: "recall calls crag_core::deliver_checks",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Holds,
        },
        Case {
            name: "a rename that drops the named text is changed",
            before: DAEMON,
            change: |r| {
                write(
                    r,
                    "src/daemon.rs",
                    "fn recall() {\n    crag_core::refresh(store);\n}\n",
                )
            },
            claim: "recall calls crag_core::deliver_checks",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Changed,
        },
        Case {
            name: "an edit elsewhere in the file holds",
            before: DAEMON,
            change: |r| {
                write(r, "src/daemon.rs", "// a comment\nfn recall() {\n    crag_core::deliver_checks(store);\n}\nfn other() {}\n")
            },
            claim: "recall calls crag_core::deliver_checks",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Holds,
        },
        Case {
            name: "the file deleted is changed",
            before: DAEMON,
            change: |r| std::fs::remove_file(r.join("src/daemon.rs")).unwrap(),
            claim: "recall calls crag_core::deliver_checks",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Changed,
        },
        Case {
            name: "an unanchored check says nothing, whatever changed",
            before: DAEMON,
            change: |r| write(r, "src/daemon.rs", "fn recall() {}\n"),
            claim: "refresh-on-delivery is wired",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Unknown,
        },
        Case {
            name: "an unanchored check says nothing when it holds either",
            before: DAEMON,
            change: nothing,
            claim: "refresh-on-delivery is wired",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Unknown,
        },
        Case {
            name: "a key at its value holds",
            before: CONFIG,
            change: nothing,
            claim: "server.port is 8786",
            kind: Kind::ConfigKey,
            spec: serde_json::json!({ "path": "settings.toml", "key": "server.port", "equals": "8786" }),
            truth: Fact::Holds,
        },
        Case {
            name: "a key reformatted holds",
            before: CONFIG,
            change: |r| {
                write(
                    r,
                    "settings.toml",
                    "# config\n[server]\nport    =   8786\n\n",
                )
            },
            claim: "server.port is 8786",
            kind: Kind::ConfigKey,
            spec: serde_json::json!({ "path": "settings.toml", "key": "server.port", "equals": "8786" }),
            truth: Fact::Holds,
        },
        Case {
            name: "a key with a new value is changed",
            before: CONFIG,
            change: |r| write(r, "settings.toml", "[server]\nport = 8787\n"),
            claim: "server.port is 8786",
            kind: Kind::ConfigKey,
            spec: serde_json::json!({ "path": "settings.toml", "key": "server.port", "equals": "8786" }),
            truth: Fact::Changed,
        },
        Case {
            name: "a key moved to another file is changed in the file named",
            before: CONFIG,
            change: |r| {
                write(r, "settings.toml", "[server]\n");
                write(r, "config.toml", "[server]\nport = 8786\n");
            },
            claim: "server.port is 8786",
            kind: Kind::ConfigKey,
            spec: serde_json::json!({ "path": "settings.toml", "key": "server.port", "equals": "8786" }),
            truth: Fact::Changed,
        },
        Case {
            name: "a path that exists holds",
            before: ENTRY,
            change: nothing,
            claim: "the entry is src/index.ts",
            kind: Kind::Path,
            spec: serde_json::json!({ "path": "src/index.ts" }),
            truth: Fact::Holds,
        },
        Case {
            name: "a path renamed is changed",
            before: ENTRY,
            change: |r| std::fs::rename(r.join("src/index.ts"), r.join("src/main.ts")).unwrap(),
            claim: "the entry is src/index.ts",
            kind: Kind::Path,
            spec: serde_json::json!({ "path": "src/index.ts" }),
            truth: Fact::Changed,
        },
        Case {
            name: "a forbidden directory absent holds",
            before: ENTRY,
            change: nothing,
            claim: "never create pages/api",
            kind: Kind::Path,
            spec: serde_json::json!({ "path": "pages/api", "expect": "absent" }),
            truth: Fact::Holds,
        },
        Case {
            name: "a forbidden directory created is violated",
            before: ENTRY,
            change: |r| write(r, "pages/api/x.ts", "export {}\n"),
            claim: "never create pages/api",
            kind: Kind::Path,
            spec: serde_json::json!({ "path": "pages/api", "expect": "absent" }),
            truth: Fact::Violated,
        },
        Case {
            name: "a forbidden import added is violated",
            before: ENTRY,
            change: |r| write(r, "src/index.ts", "import x from './legacy'\nexport {}\n"),
            claim: "never import from ./legacy",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/index.ts", "pattern": "./legacy", "expect": "absent" }),
            truth: Fact::Violated,
        },
        Case {
            name: "a case change to text matched exactly is changed",
            before: DAEMON,
            change: |r| {
                write(
                    r,
                    "src/daemon.rs",
                    "fn recall() {\n    CRAG_CORE::DELIVER_CHECKS(store);\n}\n",
                )
            },
            claim: "recall calls crag_core::deliver_checks",
            kind: Kind::FileContains,
            spec: serde_json::json!({ "path": "src/daemon.rs", "pattern": "crag_core::deliver_checks" }),
            truth: Fact::Changed,
        },
    ]
}

fn scratch(i: usize) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crag-corpus-{}-{i}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn every_fact_crag_states_agrees_with_what_is_true() {
    let mut wrong = Vec::new();
    let all = cases();
    for (i, c) in all.iter().enumerate() {
        let root = scratch(i);
        for (rel, text) in c.before {
            write(&root, rel, text);
        }
        (c.change)(&root);
        let got = fact_of(&root, c);
        if got != c.truth {
            wrong.push(format!(
                "{}: crag said {:?}, true is {:?}",
                c.name, got, c.truth
            ));
        }
        let _ = std::fs::remove_dir_all(&root);
    }
    assert!(
        wrong.is_empty(),
        "{} of {} facts disagree with what is true:\n{}",
        wrong.len(),
        all.len(),
        wrong.join("\n")
    );
}

#[test]
fn every_fact_is_covered_by_the_corpus() {
    let covered: std::collections::HashSet<Fact> = cases().iter().map(|c| c.truth).collect();
    for f in [Fact::Violated, Fact::Changed, Fact::Holds, Fact::Unknown] {
        assert!(covered.contains(&f), "no case whose truth is {f:?}");
    }
}
