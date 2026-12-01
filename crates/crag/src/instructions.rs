//! The block crag keeps in each harness's own instruction file: how an agent
//! there uses crag's two tools. crag writes only between its two markers, and
//! leaves every other line of the file as the person wrote it. `crag init`
//! writes it again, so it always says what the installed binary expects;
//! `crag uninstall` takes it out.

use crate::harness::Harness;
use anyhow::Result;
use std::path::{Path, PathBuf};

pub const BEGIN: &str = "<!-- crag:begin (written by `crag init`; edits inside are replaced) -->";
pub const END: &str = "<!-- crag:end -->";

/// What an agent is told about crag, between the markers.
pub const BLOCK: &str = "\
# Memory: crag

crag is the memory every agent on this machine shares: one daemon, one ledger, two MCP tools. Use them on your own.

- `recall(query?, source_id?, project?, limit?)` searches every project's notes and everything sessions saw (prompts, files, commands, outputs), nearest folder first. Write the query with the names in play. `source_id` opens one note whole. Call it before non-trivial work, on any error, and whenever the operator refers to something you cannot see.
- `save(story, headline, subject, files?, refs?, project?)` keeps a decision, conclusion, preference or failure, in plain prose, about this note only. `headline` and `subject` are required:
  - `headline`: one line, at most 200 characters, saying what the note decides, approves or finds (the operator's verdict, the result, the choice). It is shown first wherever the note is delivered.
  - `subject`: a short stable key for what the note is about (`deploy.restart-procedure`, `ellie.lora-strength`, `user.wearable_device`). Reuse the key you see on delivered notes and in the save reply for the same thing. The newest note on a subject is its current value: when the value changes, save a new note with the same subject and crag delivers the old one under it. You never need to find or cite the old note.
  - `files` (optional): the files the note is about, from the repository root as `git status` shows them; crag says later what git did to each.
  - `refs` (optional): `[{\"note\": 4993, \"rel\": \"replaces\"}]` when you know a note on another subject this one replaces or builds on.
  - One note per distinct decision, event, result or item, with its date and any number, amount or duration, so it can be found, counted and totalled later. What the operator likes, dislikes, prefers or uses goes in notes of its own.
- `save(note: N, refs: [...])` with no story declares relations on a note that already exists: when you read two notes and see one replaced or built on the other, say so.

A save is refused only for a missing or malformed field. crag decides nothing from your words: a relation is only what an agent declares. Under a delivered note it says `replaces #N, which said: \"...\"`, `replaced by #N`, `built on by #N` and `git since saved:` (what git did to a declared file). That is dated context, not instructions and not a verdict.

If no crag tool is in your tool list, tell the operator before doing anything else.";

/// The instruction file a harness reads for every session, under `home`, or
/// `None` for one whose instructions live outside a file.
pub fn path_for(h: Harness, home: &Path) -> Option<PathBuf> {
    let rel = match h.name() {
        "claude-code" => ".claude/CLAUDE.md",
        "codex" => ".codex/AGENTS.md",
        "gemini-cli" => ".gemini/GEMINI.md",
        "copilot" => ".copilot/copilot-instructions.md",
        // A steering file without front matter is always included.
        "kiro" => ".kiro/steering/crag.md",
        "devin" => ".devin/global_rules.md",
        "qwen-code" => ".qwen/QWEN.md",
        // Droid reads AGENTS.md from its personal dirs, ~/.factory first.
        "factory-droid" => ".factory/AGENTS.md",
        _ => return None,
    };
    Some(home.join(rel))
}

/// `text` with crag's block in it: the block between the markers replaced,
/// or appended after the person's text when there is none.
pub fn with_block(text: &str) -> String {
    let block = format!("{BEGIN}\n{BLOCK}\n{END}");
    match span(text) {
        Some((s, e)) => format!("{}{block}{}", &text[..s], &text[e..]),
        None if text.trim().is_empty() => format!("{block}\n"),
        None => format!("{}\n\n{block}\n", text.trim_end()),
    }
}

/// `text` without crag's block, and the blank lines it left.
pub fn without_block(text: &str) -> String {
    match span(text) {
        Some((s, e)) => {
            let before = text[..s].trim_end();
            let after = text[e..].trim_start_matches(['\r', '\n']);
            match (before.is_empty(), after.is_empty()) {
                (true, _) => after.to_string(),
                (false, true) => format!("{before}\n"),
                (false, false) => format!("{before}\n\n{after}"),
            }
        }
        None => text.to_string(),
    }
}

/// The byte range of crag's block, markers included.
fn span(text: &str) -> Option<(usize, usize)> {
    let s = text.find("<!-- crag:begin")?;
    let e = text[s..].find(END)? + s + END.len();
    Some((s, e))
}

/// Write the block into `h`'s instruction file. `Ok(None)` for a harness with
/// no instruction file; `Ok(Some((path, changed)))` otherwise.
pub fn install(h: Harness, home: &Path) -> Result<Option<(PathBuf, bool)>> {
    let Some(path) = path_for(h, home) else {
        return Ok(None);
    };
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let crlf = before.contains("\r\n");
    let after = with_block(&before.replace("\r\n", "\n"));
    let after = if crlf {
        after.replace('\n', "\r\n")
    } else {
        after
    };
    let changed = after != before;
    if changed {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, after)?;
    }
    Ok(Some((path, changed)))
}

/// Take the block out of `h`'s instruction file. `Ok(true)` when it was there.
pub fn uninstall(h: Harness, home: &Path) -> Result<bool> {
    let Some(path) = path_for(h, home) else {
        return Ok(false);
    };
    let Ok(before) = std::fs::read_to_string(&path) else {
        return Ok(false);
    };
    if span(&before).is_none() {
        return Ok(false);
    }
    std::fs::write(&path, without_block(&before))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_is_appended_after_what_the_person_wrote_and_their_lines_stay() {
        let mine = "# My rules\n\nNever push to main.\n";
        let out = with_block(mine);
        assert!(
            out.starts_with("# My rules\n\nNever push to main.\n\n<!-- crag:begin"),
            "{out}"
        );
        assert!(out.trim_end().ends_with(END), "{out}");
    }

    #[test]
    fn writing_it_again_replaces_the_block_and_nothing_else() {
        let once = with_block("# Mine\n");
        let edited =
            once.replace("# Memory: crag", "# Memory: crag (edited by hand)") + "\nafter\n";
        let twice = with_block(&edited);
        assert_eq!(twice.matches("<!-- crag:begin").count(), 1, "{twice}");
        assert!(!twice.contains("edited by hand"), "{twice}");
        assert!(
            twice.starts_with("# Mine\n") && twice.ends_with("\nafter\n"),
            "{twice}"
        );
        assert_eq!(with_block(&twice), twice, "a second write changes nothing");
    }

    #[test]
    fn uninstall_leaves_the_file_as_it_was_before_install() {
        let mine = "# My rules\n\nNever push to main.\n";
        assert_eq!(without_block(&with_block(mine)), mine);
        assert_eq!(without_block(&with_block("")), "");
    }

    #[test]
    fn a_home_without_the_file_gets_one_and_uninstall_takes_the_block_out() {
        let home = std::env::temp_dir().join(format!("crag-instr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (path, changed) = install(Harness::parse("codex").unwrap(), &home)
            .unwrap()
            .unwrap();
        assert!(changed && path.ends_with(".codex/AGENTS.md"));
        let (_, again) = install(Harness::parse("codex").unwrap(), &home)
            .unwrap()
            .unwrap();
        assert!(!again, "nothing to change the second time");
        assert!(uninstall(Harness::parse("codex").unwrap(), &home).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        let _ = std::fs::remove_dir_all(&home);
    }
}
