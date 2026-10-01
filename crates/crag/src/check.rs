//! `crag check` — answer a repository's committed checks, for CI.
//!
//! Reads `.crag/checks.json`, answers every `repo` check against the checkout
//! and exits non-zero when a trusted one is stale or violated. Needs no ledger
//! and no daemon: CI has neither. THE-LOOP §8: "CI gates on `repo` checks
//! only" — a pull request can delete a path in the repository; it cannot
//! delete one on a laptop.

use anyhow::{Context, Result};
use crag_core::instruction::manifest::{self, Finding};
use std::path::{Path, PathBuf};

pub fn run(argv: &[String]) -> Result<i32> {
    let root = match crate::flag(argv, "--root") {
        Some(r) => PathBuf::from(r),
        None => {
            let here = std::env::current_dir()?;
            crag_core::identity::git_toplevel(&here).unwrap_or(here)
        }
    };
    let json = argv.iter().any(|a| a == "--json");
    let github = std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true");

    let m = manifest::read(&root).with_context(|| {
        format!(
            "no readable {} under {} — a repository crag has verified carries one",
            manifest::PATH,
            root.display()
        )
    })?;
    let findings = manifest::evaluate(&root, &m);
    let failing = findings.iter().filter(|f| f.fails).count();

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "checked": findings.len(),
                "failing": failing,
                "findings": findings,
            }))?
        );
    } else {
        print!("{}", report(&root, &findings, github));
    }
    Ok(i32::from(failing > 0))
}

fn report(root: &Path, findings: &[Finding], github: bool) -> String {
    let failing: Vec<&Finding> = findings.iter().filter(|f| f.fails).collect();
    let unproven = findings.iter().filter(|f| !f.trusted).count();
    let mut out = format!(
        "crag check · {} repo checks · {} failing · {} unproven (never gated) · {}\n",
        findings.len(),
        failing.len(),
        unproven,
        root.display()
    );
    for f in &failing {
        let found = f.found.as_deref().unwrap_or("nothing read");
        let what = match f.verdict {
            "violated" => format!("violated: {found} — the rule stands; the repository breaks it"),
            _ => format!("stale: {found} — fix the file"),
        };
        out.push_str(&format!(
            "  {}:{}  {}\n      {what}\n",
            f.file, f.line, f.claim
        ));
        if github {
            // GitHub Actions workflow command: annotates the line in the PR.
            out.push_str(&format!(
                "::error file={},line={},title=crag {}::{}\n",
                f.file,
                f.line,
                f.verdict,
                f.claim.replace(['\n', '\r'], " ")
            ));
        }
    }
    out
}
