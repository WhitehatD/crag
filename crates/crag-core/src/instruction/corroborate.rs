//! Whether a rule held when it was written.
//!
//! THE-LOOP §5: "A rule was probably true when written. For any check whose
//! reader can read the past, crag finds when the line's text entered the file
//! and runs the check at that commit." The finding is kept in
//! `corroborations` — held then, did not hold then, no evidence — and a check
//! that held then is trusted by the same rule as any measured reading that
//! holds ([`crate::store::record::raise_trust_if_held`]). [`accept`], reached
//! only through the operator's `crag accept`, writes an acceptance into the
//! same table.
//!
//! Two searches, kept apart. The commit comes from the INSTRUCTION file's own
//! history (when did this rule's line appear in `AGENTS.md`), and the check
//! then runs against its TARGET at that commit (did `bin/crag.js` exist, back
//! then). Dating the rule by its target would date it by something that moves
//! for its own reasons.
//!
//! The line is found by its text, never its number: line numbers drift with
//! every edit above them, and the text is what the author actually wrote.

use crate::read::past::{read_at, short};
use crate::reply::{verdict, PreviousResult, Verdict};
use crate::spec::{Kind, Spec};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Corroboration {
    /// The check held at the commit its rule was written in.
    HeldThen { commit: String },
    /// The rule's line is datable and the check did NOT hold then. Stays
    /// unproven and is reported with what was found — a misread, an
    /// aspirational rule, a copied file and a line that was always false all
    /// look like this, and crag does not choose between them.
    DidNotHoldThen { commit: String, found: String },
    /// Nothing to corroborate against: an untracked file, a line no commit
    /// introduced, a target outside the repository, or a reader that cannot
    /// read the past. Stays unproven and is not a fault.
    NoEvidence { why: &'static str },
    /// A person accepted the check, at `at` — THE-LOOP §3's other way trust
    /// is raised, and the only one open to a `session` or `judged` check.
    /// Written by `crag accept`, never by anything an agent can call.
    Accepted { at: String },
}

impl Corroboration {
    pub fn outcome(&self) -> &'static str {
        match self {
            Corroboration::HeldThen { .. } => "held_then",
            Corroboration::DidNotHoldThen { .. } => "did_not_hold_then",
            Corroboration::NoEvidence { .. } => "no_evidence",
            Corroboration::Accepted { .. } => "accepted",
        }
    }

    pub fn commit(&self) -> Option<&str> {
        match self {
            Corroboration::HeldThen { commit } | Corroboration::DidNotHoldThen { commit, .. } => {
                Some(commit)
            }
            Corroboration::NoEvidence { .. } | Corroboration::Accepted { .. } => None,
        }
    }

    pub fn found(&self) -> Option<&str> {
        match self {
            Corroboration::DidNotHoldThen { found, .. } => Some(found),
            Corroboration::NoEvidence { why } => Some(why),
            Corroboration::HeldThen { .. } | Corroboration::Accepted { .. } => None,
        }
    }

    /// One line for a person: why the check is trusted, or why it is not.
    pub fn describe(&self) -> String {
        match self {
            Corroboration::HeldThen { commit } => {
                format!("held when the line was written, at {}", short(commit))
            }
            Corroboration::DidNotHoldThen { found, .. } => {
                format!("did not hold when the line was written: {found}")
            }
            Corroboration::NoEvidence { why } => (*why).to_string(),
            Corroboration::Accepted { at } => {
                format!("trusted by acceptance on {}", &at[..at.len().min(10)])
            }
        }
    }
}

/// What `accept` did with one check id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acceptance {
    /// Now trusted, with the acceptance dated `at`.
    Accepted { at: String },
    /// No check has this id. Nothing was written.
    NoSuchCheck,
    /// The check was retired at `at` and is no longer asked, so there is
    /// nothing to trust. Nothing was written.
    Retired { at: String },
}

/// A person accepts a check: trust it from now on, and record that the trust
/// came from a person rather than from the commit its line was written in.
///
/// Idempotent — accepting twice re-dates the acceptance and nothing else. A
/// check already trusted by corroboration keeps its trust and gains the
/// acceptance row in its place; the person's word is the later fact.
pub fn accept(conn: &Connection, check_id: i64) -> anyhow::Result<Acceptance> {
    let retired: Option<Option<String>> = conn
        .query_row(
            "SELECT retired_at FROM checks WHERE id = ?1",
            [check_id],
            |r| r.get(0),
        )
        .optional()?;
    match retired {
        None => Ok(Acceptance::NoSuchCheck),
        Some(Some(at)) => Ok(Acceptance::Retired { at }),
        Some(None) => {
            let at = crate::store::record::utcnow_iso();
            record(conn, check_id, &Corroboration::Accepted { at: at.clone() })?;
            Ok(Acceptance::Accepted { at })
        }
    }
}

/// The oldest commit whose diff changed the number of occurrences of
/// `needle` in `path` — git's pickaxe, asked for the beginning of history.
fn first_commit_introducing(repo: &Path, path: &str, needle: &str) -> Option<String> {
    let out = crate::read::git::stdout(
        &[
            "log",
            "--format=%H",
            "--reverse",
            &format!("-S{needle}"),
            "--",
            path,
        ],
        repo,
    )?;
    out.lines()
        .next()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

/// Corroborate one check.
///
/// `rule_line` is the current text of the line the check was extracted from,
/// and `instruction_path` the file it sits in, repo-relative. `spec` names the
/// target, which may be any file in the repository.
pub fn corroborate(
    repo: &Path,
    instruction_path: &str,
    rule_line: &str,
    kind: Kind,
    spec: &Spec,
) -> Corroboration {
    if !kind.reads_the_past() {
        return Corroboration::NoEvidence {
            why: "this kind of check cannot read the past",
        };
    }
    let needle = rule_line.trim();
    if needle.is_empty() {
        return Corroboration::NoEvidence {
            why: "the rule's line is blank, so nothing dates it",
        };
    }
    let Some(commit) = first_commit_introducing(repo, instruction_path, needle) else {
        return Corroboration::NoEvidence {
            why: "no commit in this file's history introduced that line",
        };
    };
    let Some(then) = read_at(repo, &commit, kind, spec) else {
        return Corroboration::NoEvidence {
            why: "the target cannot be read at that commit",
        };
    };
    let reading = PreviousResult {
        outcome: then.outcome,
        reply: then.reply.clone(),
        holds: None,
    };
    match verdict(kind, spec, Some(&reading), None) {
        Verdict::Holds => Corroboration::HeldThen { commit },
        Verdict::NotHere | Verdict::Unproven => Corroboration::NoEvidence {
            why: "the target cannot be read at that commit",
        },
        other => {
            let at = short(&commit);
            // The reading says which was missing: the file, or only the key
            // in a file that was there.
            let key_missing = then.reason == "key not present";
            let missing = then.outcome == crate::reply::Outcome::Missing;
            let found = match (other, kind) {
                (Verdict::Stale, Kind::ConfigKey) if missing && key_missing => format!(
                    "{} had no key {} at {at}",
                    target(spec),
                    spec.str("key").unwrap_or_default()
                ),
                (Verdict::Stale, _) if missing => {
                    format!("{} did not exist at {at}", target(spec))
                }
                (Verdict::Violated, _) => format!("{} already broke it at {at}", target(spec)),
                _ => format!("{} did not match at {at}", target(spec)),
            };
            Corroboration::DidNotHoldThen { commit, found }
        }
    }
}

fn target(spec: &Spec) -> &str {
    crate::read::file::spec_path(spec).unwrap_or("the target")
}

/// Store what Corroborate found for `check_id`. A finding that held is a
/// measured reading that holds, so it goes through the one trust rule
/// ([`crate::store::record::raise_trust_if_held`]); an acceptance writes trust
/// directly. A later corroboration replaces the earlier row; trust once
/// granted is never lowered by a re-run that finds less evidence.
pub fn record(conn: &Connection, check_id: i64, c: &Corroboration) -> anyhow::Result<()> {
    let at = match c {
        Corroboration::Accepted { at } => at.clone(),
        _ => crate::store::record::utcnow_iso(),
    };
    conn.execute(
        "INSERT INTO corroborations (check_id, outcome, commit_sha, found, at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(check_id) DO UPDATE SET
           outcome = excluded.outcome, commit_sha = excluded.commit_sha,
           found = excluded.found, at = excluded.at",
        params![check_id, c.outcome(), c.commit(), c.found(), at],
    )?;
    match c {
        Corroboration::HeldThen { .. } => {
            crate::store::record::raise_trust_if_held(
                conn,
                check_id,
                Verdict::Holds,
                crate::store::record::Grade::Measured,
            )?;
        }
        Corroboration::Accepted { .. } => crate::store::record::mark_trusted(conn, check_id)?,
        Corroboration::DidNotHoldThen { .. } | Corroboration::NoEvidence { .. } => {}
    }
    Ok(())
}

/// The stored corroboration for a check, if one ran or a person accepted it.
pub fn stored(conn: &Connection, check_id: i64) -> Option<Corroboration> {
    conn.query_row(
        "SELECT outcome, commit_sha, found, at FROM corroborations WHERE check_id = ?1",
        [check_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    )
    .ok()
    .map(
        |(outcome, commit, found, at)| match (outcome.as_str(), commit) {
            ("accepted", _) => Corroboration::Accepted { at },
            ("held_then", Some(commit)) => Corroboration::HeldThen { commit },
            ("did_not_hold_then", Some(commit)) => Corroboration::DidNotHoldThen {
                commit,
                found: found.unwrap_or_default(),
            },
            _ => Corroboration::NoEvidence {
                why: "no evidence was found when this check was corroborated",
            },
        },
    )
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
                "-q",
                "-m",
                message,
            ],
        );
    }

    /// Two commits: one where `bin/tool.js` exists and AGENTS.md says so, and
    /// a later one deleting the tool and leaving the rule behind.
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

    fn contains(path: &str, pattern: &str) -> Spec {
        Spec(serde_json::json!({ "path": path, "pattern": pattern }))
    }

    const RULE: &str = "the entry point is bin/tool.js";

    #[test]
    fn a_rule_true_when_written_is_corroborated_by_its_own_date_not_the_targets() {
        let dir = rotted_repo("held");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            RULE,
            Kind::FileContains,
            &contains("bin/tool.js", "console.log"),
        );
        assert!(matches!(out, Corroboration::HeldThen { .. }), "{out:?}");
        assert!(!dir.join("bin/tool.js").exists(), "and it is gone today");
    }

    #[test]
    fn a_path_claim_is_corroborated() {
        let dir = rotted_repo("path");
        let spec = Spec(serde_json::json!({"path": "bin/tool.js"}));
        let out = corroborate(&dir, "AGENTS.md", RULE, Kind::Path, &spec);
        assert!(matches!(out, Corroboration::HeldThen { .. }), "{out:?}");
    }

    #[test]
    fn a_rule_that_was_never_true_stays_unproven_and_says_what_it_found() {
        let dir = rotted_repo("never");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            RULE,
            Kind::Path,
            &Spec(serde_json::json!({"path": "bin/nonexistent.js"})),
        );
        match out {
            Corroboration::DidNotHoldThen { found, .. } => {
                assert!(
                    found.contains("bin/nonexistent.js did not exist"),
                    "{found}"
                );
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
            Kind::FileContains,
            &contains("bin/tool.js", "console.log"),
        );
        assert!(matches!(out, Corroboration::NoEvidence { .. }), "{out:?}");
    }

    #[test]
    fn a_prohibition_holds_when_the_forbidden_thing_was_absent_then() {
        let dir = rotted_repo("prohibition");
        let spec = Spec(serde_json::json!({"path": "bin/forbidden.js", "expect": "absent"}));
        let out = corroborate(&dir, "AGENTS.md", RULE, Kind::Path, &spec);
        assert!(matches!(out, Corroboration::HeldThen { .. }), "{out:?}");
    }

    #[test]
    fn a_config_key_missing_when_its_rule_was_written_is_named_as_a_missing_key() {
        let dir = rotted_repo("config-missing");
        std::fs::write(dir.join("package.json"), r#"{"name":"x"}"#).unwrap();
        std::fs::write(
            dir.join("AGENTS.md"),
            "# Rules\nthe entry point is bin/tool.js\nmodules are CommonJS\n",
        )
        .unwrap();
        commit_all(&dir, "config rule");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            "modules are CommonJS",
            Kind::ConfigKey,
            &Spec(serde_json::json!({"path": "package.json", "key": "type"})),
        );
        match out {
            Corroboration::DidNotHoldThen { found, .. } => {
                assert!(
                    found.starts_with("package.json had no key type at"),
                    "{found}"
                )
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_config_file_missing_when_its_rule_was_written_is_named_as_a_missing_file() {
        let dir = rotted_repo("config-file-missing");
        std::fs::write(
            dir.join("AGENTS.md"),
            "# Rules\nthe entry point is bin/tool.js\nnode is pinned\n",
        )
        .unwrap();
        commit_all(&dir, "config rule, no config file yet");
        let out = corroborate(
            &dir,
            "AGENTS.md",
            "node is pinned",
            Kind::ConfigKey,
            &Spec(serde_json::json!({"path": "engines.toml", "key": "node"})),
        );
        match out {
            Corroboration::DidNotHoldThen { found, .. } => {
                assert!(
                    found.starts_with("engines.toml did not exist at"),
                    "{found}"
                )
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_config_key_without_an_expected_value_holds_when_the_key_existed() {
        let dir = rotted_repo("config");
        std::fs::write(dir.join("package.json"), r#"{"type":"commonjs"}"#).unwrap();
        std::fs::write(
            dir.join("AGENTS.md"),
            "# Rules\nthe entry point is bin/tool.js\nmodules are CommonJS\n",
        )
        .unwrap();
        commit_all(&dir, "config rule");
        let held = corroborate(
            &dir,
            "AGENTS.md",
            "modules are CommonJS",
            Kind::ConfigKey,
            &Spec(serde_json::json!({"path": "package.json", "key": "type", "equals": "commonjs"})),
        );
        assert!(matches!(held, Corroboration::HeldThen { .. }), "{held:?}");
        let wrong = corroborate(
            &dir,
            "AGENTS.md",
            "modules are CommonJS",
            Kind::ConfigKey,
            &Spec(serde_json::json!({"path": "package.json", "key": "type", "equals": "module"})),
        );
        assert!(
            matches!(wrong, Corroboration::DidNotHoldThen { .. }),
            "{wrong:?}"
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
            Kind::Path,
            &contains("x", ""),
        );
        assert!(matches!(out, Corroboration::NoEvidence { .. }));
    }

    #[test]
    fn a_kind_without_a_past_is_no_evidence() {
        let dir = rotted_repo("port");
        let spec = Spec(serde_json::json!({"host": "127.0.0.1", "port": 1}));
        let out = corroborate(&dir, "AGENTS.md", RULE, Kind::Port, &spec);
        assert!(matches!(out, Corroboration::NoEvidence { .. }));
    }

    #[test]
    fn a_stored_corroboration_reads_back_and_grants_trust_only_when_it_held() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn.execute(
            "INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, created_at, updated_at)
             VALUES (1, 1, 'l', 'a', 'fp', 'path', '{}', '[]', 'now', 'now'),
                    (2, 1, 'l', 'b', 'fp2', 'path', '{}', '[]', 'now', 'now')",
            [],
        )
        .unwrap();
        record(
            &conn,
            1,
            &Corroboration::HeldThen {
                commit: "abc".into(),
            },
        )
        .unwrap();
        record(
            &conn,
            2,
            &Corroboration::DidNotHoldThen {
                commit: "def".into(),
                found: "x".into(),
            },
        )
        .unwrap();
        let trust = |id: i64| -> String {
            conn.query_row("SELECT trust FROM checks WHERE id = ?1", [id], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(trust(1), "trusted");
        assert_ne!(trust(2), "trusted");
        assert_eq!(
            stored(&conn, 1),
            Some(Corroboration::HeldThen {
                commit: "abc".into()
            })
        );
        assert!(matches!(
            stored(&conn, 2),
            Some(Corroboration::DidNotHoldThen { .. })
        ));
    }

    /// A ledger with three checks: a live judged one, a live one already
    /// corroborated as not holding, and a retired one.
    fn ledger_for_accepting() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn.execute(
            "INSERT INTO checks (id, insight_id, label, asks, proposition_fp, kind, spec_json,
                                 reads_json, retired_at, created_at, updated_at)
             VALUES (1, 1, 'l', 'is the work reviewed', 'fp', 'judged', '{}', '[]', NULL, 'now', 'now'),
                    (2, 1, 'l', 'b', 'fp2', 'path', '{}', '[]', NULL, 'now', 'now'),
                    (3, 1, 'l', 'c', 'fp3', 'path', '{}', '[]', '2026-09-01T00:00:00+00:00', 'now', 'now')",
            [],
        )
        .unwrap();
        conn
    }

    fn trust_of(conn: &Connection, id: i64) -> String {
        conn.query_row("SELECT trust FROM checks WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_person_accepting_is_the_only_way_a_judged_check_is_trusted() {
        // THE-LOOP §5: `session` and `judged` cannot be corroborated. Without
        // acceptance their trust is whatever they were admitted with, forever.
        let conn = ledger_for_accepting();
        assert_ne!(trust_of(&conn, 1), "trusted");
        let out = accept(&conn, 1).unwrap();
        let Acceptance::Accepted { at } = &out else {
            panic!("{out:?}");
        };
        assert_eq!(trust_of(&conn, 1), "trusted");
        let stored = stored(&conn, 1).unwrap();
        assert_eq!(stored, Corroboration::Accepted { at: at.clone() });
        assert_eq!(stored.outcome(), "accepted");
        assert_eq!(stored.commit(), None, "no commit: a person, not history");
        assert_eq!(stored.found(), None);
        assert_eq!(
            stored.describe(),
            format!("trusted by acceptance on {}", &at[..10])
        );
        let (sha, found): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT commit_sha, found FROM corroborations WHERE check_id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((sha, found), (None, None));
    }

    #[test]
    fn accepting_replaces_a_did_not_hold_then_with_the_persons_word() {
        // "The agent is shown what was found and answers; the person
        // accepts." The person's acceptance is the later fact and the one
        // the ledger keeps.
        let conn = ledger_for_accepting();
        record(
            &conn,
            2,
            &Corroboration::DidNotHoldThen {
                commit: "def".into(),
                found: "x did not exist".into(),
            },
        )
        .unwrap();
        assert_ne!(trust_of(&conn, 2), "trusted");
        assert!(matches!(
            accept(&conn, 2).unwrap(),
            Acceptance::Accepted { .. }
        ));
        assert_eq!(trust_of(&conn, 2), "trusted");
        assert!(matches!(
            stored(&conn, 2),
            Some(Corroboration::Accepted { .. })
        ));
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM corroborations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "one row per check, replaced");
    }

    #[test]
    fn a_retired_or_unknown_check_is_refused_and_nothing_is_written() {
        let conn = ledger_for_accepting();
        assert_eq!(accept(&conn, 99).unwrap(), Acceptance::NoSuchCheck);
        assert_eq!(
            accept(&conn, 3).unwrap(),
            Acceptance::Retired {
                at: "2026-09-01T00:00:00+00:00".into()
            }
        );
        assert_ne!(trust_of(&conn, 3), "trusted");
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM corroborations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }
}
