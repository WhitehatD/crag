//! The block crag keeps in each harness's own instruction file: how an agent
//! there uses crag's two tools. crag writes only between its two markers, and
//! leaves every other line of the file as the person wrote it. `crag init`
//! writes it again, so it always says what the installed binary expects;
//! `crag uninstall` takes it out.

use crate::harness::Harness;
use anyhow::Result;
use std::path::{Path, PathBuf};

pub const BEGIN: &str = "<!-- crag:begin -->";
pub const END: &str = "<!-- crag:end -->";

/// What an agent is told about crag, between the markers: when to use it without
/// being asked, and what no tool can say of itself. Every session reads it, so it
/// is held to a number of tokens together with the tools
/// (`say::tests::what_every_session_pays_is_at_most_300_tokens`).
///
/// That crag is not a topic is there because an agent told of a memory otherwise
/// takes a question about any plugin, tool or memory to be about crag.
pub const BLOCK: &str = "\
crag is shared memory, not a topic unless named. Unasked, recall before real work, on errors \
and for what you cannot see; save each decision, result or preference. A new value keeps its \
subject. No crag tools? Say so.";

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
        // A file of crag's own, listed in OpenCode's config (see
        // `listed_in`): a global AGENTS.md there would take the place of the
        // ~/.claude/CLAUDE.md OpenCode reads when it has none.
        "opencode" => ".config/opencode/crag.md",
        _ => return None,
    };
    Some(rel.split('/').fold(home.to_path_buf(), |p, s| p.join(s)))
}

/// For a harness that reads an instruction file only when its config lists
/// it: the array in its config (the file crag registers its MCP server in)
/// the list is, and the entry that names crag's file there.
fn listed_in(h: Harness) -> Option<(&'static str, &'static str)> {
    match h.name() {
        // OpenCode's `instructions` adds to what it reads; `~/` is home.
        "opencode" => Some(("instructions", "~/.config/opencode/crag.md")),
        _ => None,
    }
}

/// Add crag's entry to the list `listed_in` names, or take it out. `Ok(true)`
/// when the config changed. A config that does not parse is left alone and
/// is an error; a missing one is created only to add.
fn set_listed(h: Harness, home: &Path, listed: bool) -> Result<bool> {
    let (Some((key, entry)), Some(path)) = (listed_in(h), h.mcp_config_path(home)) else {
        return Ok(false);
    };
    let mut doc: serde_json::Value = match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| {
            anyhow::anyhow!("{} is not plain JSON ({e}): left untouched", path.display())
        })?,
        Err(_) if listed => serde_json::json!({}),
        Err(_) => return Ok(false),
    };
    let Some(obj) = doc.as_object_mut() else {
        anyhow::bail!("{} is not a JSON object: left untouched", path.display());
    };
    let list = obj.entry(key).or_insert_with(|| serde_json::json!([]));
    let Some(arr) = list.as_array_mut() else {
        anyhow::bail!(
            "{}: \"{key}\" is not a list: left untouched",
            path.display()
        );
    };
    let has = arr.iter().any(|v| v.as_str() == Some(entry));
    if has == listed {
        return Ok(false);
    }
    if listed {
        arr.push(entry.into());
    } else {
        arr.retain(|v| v.as_str() != Some(entry));
        if arr.is_empty() {
            obj.remove(key);
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("crag-tmp");
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(&doc)?
            + "
",
    )?;
    std::fs::rename(&tmp, &path)?;
    Ok(true)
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
    // Listed first: a config crag cannot edit leaves no file of crag's that
    // nothing reads.
    let listed = set_listed(h, home, true)?;
    let changed = after != before;
    if changed {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, after)?;
    }
    Ok(Some((path, changed || listed)))
}

/// Take the block out of `h`'s instruction file. `Ok(true)` when it was there.
pub fn uninstall(h: Harness, home: &Path) -> Result<bool> {
    let Some(path) = path_for(h, home) else {
        return Ok(false);
    };
    // The block comes out even when the config naming its file cannot be
    // edited; that failure is reported after.
    let unlisted = set_listed(h, home, false);
    let mut removed = false;
    if let Ok(before) = std::fs::read_to_string(&path) {
        if span(&before).is_some() {
            let after = without_block(&before);
            // A file only crag's entry names holds nothing once the block is out.
            if listed_in(h).is_some() && after.trim().is_empty() {
                std::fs::remove_file(&path)?;
            } else {
                std::fs::write(&path, after)?;
            }
            removed = true;
        }
    }
    Ok(unlisted? || removed)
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
        let edited = once.replace("shared memory", "shared memory (edited by hand)") + "\nafter\n";
        assert!(edited.contains("edited by hand"));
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
    fn a_block_with_a_longer_first_marker_is_found_replaced_and_taken_out() {
        let written =
            "# Mine\n\n<!-- crag:begin (written by `crag init`; edits inside are replaced) -->\n\
                       # Memory: crag\n\nas it was\n<!-- crag:end -->\n\nafter\n";
        let out = with_block(written);
        assert_eq!(out, format!("# Mine\n\n{BEGIN}\n{BLOCK}\n{END}\n\nafter\n"));
        assert_eq!(without_block(written), "# Mine\n\nafter\n");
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

    #[test]
    fn opencode_gets_a_file_of_its_own_listed_in_its_config_and_both_go_on_uninstall() {
        let home = std::env::temp_dir().join(format!("crag-instr-oc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cfg = home.join(".config").join("opencode").join("opencode.json");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg,
            r#"{"model":"x/y","instructions":["CONTRIBUTING.md"]}"#,
        )
        .unwrap();
        let h = Harness::parse("opencode").unwrap();

        let (path, changed) = install(h, &home).unwrap().unwrap();
        assert!(changed && path.ends_with("crag.md"), "{}", path.display());
        // Never the global AGENTS.md: that would hide ~/.claude/CLAUDE.md.
        assert!(!home.join(".config/opencode/AGENTS.md").exists());
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["model"], "x/y");
        assert_eq!(
            v["instructions"],
            serde_json::json!(["CONTRIBUTING.md", "~/.config/opencode/crag.md"])
        );
        let (_, again) = install(h, &home).unwrap().unwrap();
        assert!(!again, "nothing to change the second time");

        assert!(uninstall(h, &home).unwrap());
        assert!(!path.exists());
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["instructions"], serde_json::json!(["CONTRIBUTING.md"]));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn opencode_uninstall_takes_crags_file_out_even_when_the_config_cannot_be_edited() {
        let home = std::env::temp_dir().join(format!("crag-instr-ocu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let h = Harness::parse("opencode").unwrap();
        let (path, _) = install(h, &home).unwrap().unwrap();
        let cfg = home.join(".config").join("opencode").join("opencode.json");
        let mine =
            "{\n  // now with a comment\n  \"instructions\": [\"~/.config/opencode/crag.md\"]\n}\n";
        std::fs::write(&cfg, mine).unwrap();
        assert!(
            uninstall(h, &home).is_err(),
            "the config it could not edit is reported"
        );
        assert!(!path.exists(), "crag's file is gone anyway");
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), mine);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn opencode_config_with_comments_is_left_alone() {
        let home = std::env::temp_dir().join(format!("crag-instr-ocj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cfg = home.join(".config").join("opencode").join("opencode.json");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        let mine = "{
  // my model
  \"model\": \"x/y\"
}
";
        std::fs::write(&cfg, mine).unwrap();
        assert!(install(Harness::parse("opencode").unwrap(), &home).is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), mine);
        assert!(
            !home.join(".config/opencode/crag.md").exists(),
            "no file of crag's that nothing reads"
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
