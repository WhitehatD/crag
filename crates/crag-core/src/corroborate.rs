//! Whether a rule held when it was written.
//!
//! THE-LOOP §5: "A rule was probably true when written. For any check whose
//! reader can read the past, crag finds when the line's text entered the file
//! and runs the check at that commit." This is the only thing that turns a
//! check `trusted` — nothing else in the ledger grants it — and the whole
//! status block depends on it, because §6 reads trust before state and an
//! unproven check can never be reported as stale or violated however
//! certainly its reader answered.
//!
//! Two searches, not one. The commit comes from the INSTRUCTION file's own
//! history (when did this rule's line appear in `AGENTS.md`), and the check
//! then runs against its TARGET at that commit (did `bin/crag.js` contain
//! what the rule says, back then). Conflating them would date the rule by
//! the thing it talks about, which moves for its own reasons.
//!
//! The line is found by its TEXT, never by its number: a line number is the
//! one field an extraction estimates rather than reads, and a rule that has
//! shifted down twenty lines since it was written is the ordinary case, not
//! the exception.

use crate::identity::git;
use crate::spec::{Expect, MatchMode, Spec};
use regex::Regex;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Corroboration {
    /// The check held at the commit its rule was written in. This is the one
    /// outcome that earns `trusted`.
    HeldThen { commit: String },
    /// The rule's line is datable and the check did NOT hold then. Stays
    /// unproven and is reported with what was found — THE-LOOP names several
    /// causes (a misread, an aspirational rule, a copied file, a line that
    /// was always false) and crag does not choose between them.
    DidNotHoldThen { commit: String, found: String },
    /// Nothing to corroborate against: an untracked file, a bulk import, a
    /// reformat that rewrote every line, or a reader that cannot read the
    /// past. Stays unproven and is NOT reported as a fault — none of these
    /// says the claim is false.
    NoEvidence { why: &'static str },
}

/// The oldest commit whose diff changed the number of occurrences of
/// `needle` in `path` — git's pickaxe, asked for the beginning of the
/// history rather than the end.
fn first_commit_introducing(repo: &Path, path: &str, needle: &str) -> Option<String> {
    let out = git(
        repo,
        &[
            "log",
            "--format=%H",
            "--reverse",
            &format!("-S{needle}"),
            "--",
            path,
        ],
    )?;
    out.lines()
        .next()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

/// A file's contents at one commit, or `None` when the path did not exist
/// there. Absence is a real answer here, not a failure to look.
fn content_at(repo: &Path, commit: &str, path: &str) -> Option<String> {
    git(repo, &["show", &format!("{commit}:{path}")])
}

fn matches(pattern: &str, mode: MatchMode, text: &str) -> bool {
    match mode {
        MatchMode::Substring => text.contains(pattern),
        MatchMode::Regex => Regex::new(pattern).is_ok_and(|rx| rx.is_match(text)),
    }
}

/// Corroborate one `file_contains` check.
///
/// `rule_line` is the current text of the line the check was extracted from,
/// and `instruction_path` the file it sits in, both repo-relative. `spec` is
/// the check's own — its `path` names the target, which may be a different
/// file entirely.
pub fn corroborate(
    repo: &Path,
    instruction_path: &str,
    rule_line: &str,
    spec: &Spec,
) -> Corroboration {
    if rule_line.trim().is_empty() {
        return Corroboration::NoEvidence {
            why: "the rule's line is blank, so nothing dates it",
        };
    }
    let Some(target) = spec.str("path") else {
        return Corroboration::NoEvidence {
            why: "the check names no path to read at that commit",
        };
    };
    let Some(commit) = first_commit_introducing(repo, instruction_path, rule_line) else {
        return Corroboration::NoEvidence {
            why: "no commit in this file's history introduced that line",
        };
    };

    let target_rel = target.trim_start_matches("./");
    let pattern = spec.str("pattern").unwrap_or_default();
    let expect = spec.expect();

    let (held, found) = match content_at(repo, &commit, target_rel) {
        None => (
            expect == Expect::Absent,
            format!("{target_rel} did not exist at {}", short(&commit)),
        ),
        Some(text) => {
            let hit = pattern.is_empty() || matches(pattern, spec.match_mode(), &text);
            (
                hit == (expect == Expect::Present),
                if hit {
                    format!("{target_rel} contained it at {}", short(&commit))
                } else {
                    format!("{target_rel} did not contain it at {}", short(&commit))
                },
            )
        }
    };

    if held {
        Corroboration::HeldThen { commit }
    } else {
        Corroboration::DidNotHoldThen { commit, found }
    }
}

fn short(commit: &str) -> String {
    commit.chars().take(7).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    fn run(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs")
            .status
            .success();
        assert!(ok, "git {args:?} failed");
    }

    fn commit_all(dir: &Path, message: &str) {
        run(dir, &["add", "-A"]);
        run(
            dir,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-m",
                message,
            ],
        );
    }

    /// A repository whose history has two commits: one where `bin/tool.js`
    /// exists and AGENTS.md says so, and a later one deleting the tool and
    /// leaving the rule behind — the exact shape of real instruction rot.
    fn rotted_repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-corr-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        run(&dir, &["init", "-q"]);

        std::fs::write(dir.join("bin/tool.js"), "console.log('hi');\n").unwrap();
        std::fs::write(
            dir.join("AGENTS.md"),
            "# Rules\nthe entry point is bin/tool.js\n",
        )
        .unwrap();
        commit_all(&dir, "the rule and the thing it describes");

        std::fs::remove_file(dir.join("bin/tool.js")).unwrap();
        commit_all(&dir, "delete the tool, leave the rule");
        dir
    }

    fn spec_for(path: &str, pattern: &str) -> Spec {
        Spec(serde_json::json!({ "path": path, "pattern": pattern }))
    }

    #[test]
    fn a_rule_true_when_written_is_corroborated() {
        let dir = rotted_repo("held");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            "the entry point is bin/tool.js",
            &spec_for("bin/tool.js", "console.log"),
        );
        assert!(
            matches!(out, Corroboration::HeldThen { .. }),
            "the file existed and contained it when the rule was written: {out:?}"
        );
    }

    #[test]
    fn corroboration_dates_the_rule_by_its_own_line_not_by_the_target() {
        // The target was deleted in a LATER commit. Corroboration must read
        // the state at the commit the RULE entered, not the state now, or
        // every rotted rule would look like it was never true.
        let dir = rotted_repo("dating");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            "the entry point is bin/tool.js",
            &spec_for("bin/tool.js", "console.log"),
        );
        assert!(matches!(out, Corroboration::HeldThen { .. }));
        // And the thing really is gone today, which is what makes this rot.
        assert!(!dir.join("bin/tool.js").exists());
    }

    #[test]
    fn a_rule_that_was_never_true_stays_unproven_and_says_what_it_found() {
        let dir = rotted_repo("never");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            "the entry point is bin/tool.js",
            &spec_for("bin/nonexistent.js", "anything"),
        );
        match out {
            Corroboration::DidNotHoldThen { found, .. } => {
                assert!(found.contains("bin/nonexistent.js"));
                assert!(found.contains("did not exist"));
            }
            other => panic!("expected DidNotHoldThen, got {other:?}"),
        }
    }

    #[test]
    fn a_line_no_commit_ever_introduced_is_no_evidence_not_a_fault() {
        let dir = rotted_repo("undatable");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            "a line nobody ever wrote into this file",
            &spec_for("bin/tool.js", "console.log"),
        );
        assert!(matches!(out, Corroboration::NoEvidence { .. }), "{out:?}");
    }

    #[test]
    fn a_prohibition_holds_when_the_forbidden_thing_was_absent_then() {
        let dir = rotted_repo("prohibition");
        let mut spec = spec_for("bin/forbidden.js", "anything");
        spec.0
            .as_object_mut()
            .unwrap()
            .insert("expect".into(), serde_json::Value::String("absent".into()));
        let out = corroborate(&dir, "AGENTS.md", "the entry point is bin/tool.js", &spec);
        assert!(
            matches!(out, Corroboration::HeldThen { .. }),
            "a forbidden file that was absent then is a prohibition that held: {out:?}"
        );
    }

    #[test]
    fn an_untracked_directory_is_no_evidence_rather_than_an_error() {
        let dir = std::env::temp_dir().join(format!("crag-corr-nogit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = corroborate(
            &dir,
            "AGENTS.md",
            "some rule",
            &spec_for("whatever", "thing"),
        );
        assert!(matches!(out, Corroboration::NoEvidence { .. }));
    }
}
