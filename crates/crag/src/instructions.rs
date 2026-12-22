//! The block crag keeps in each harness's own instruction file: how an agent
//! there uses crag's two tools. crag writes only between its two markers, and
//! leaves every other line of the file as the person wrote it. `crag init`
//! writes it again, so it always says what the installed binary expects;
//! `crag uninstall` takes it out.

use crate::edit::{self, Doc};
use crate::harness::Harness;
use anyhow::Result;
use std::path::{Path, PathBuf};

pub const BEGIN: &str = "<!-- crag:begin (written by `crag init`; edits inside are replaced) -->";
pub const END: &str = "<!-- crag:end -->";

/// What an agent is told about crag, between the markers.
pub const BLOCK: &str = "\
# Memory: crag

crag is the memory every agent on this machine shares: one daemon, one ledger, two MCP tools. Use them on your own. crag is a tool you work with, not the subject of the operator's work: a question about an add-on, a plugin, a tool or a memory is about the one the operator names or the work in front of you, never about crag unless crag is named.

- `recall(query?, source_id?, project?, limit?)` searches every project's notes and everything sessions saw (prompts, files, commands, outputs), nearest folder first. Write the query with the names in play. `source_id` opens one note whole. Call it before non-trivial work, on any error, and whenever the operator refers to something you cannot see.
- `save(story, headline, subject, files?, refs?, project?)` keeps a decision, conclusion, preference or failure, in plain prose, about this note only. `headline` and `subject` are required:
  - `headline`: one line, at most 200 characters, saying what the note decides, approves or finds (the operator's verdict, the result, the choice). It is shown first wherever the note is delivered.
  - `subject`: a short stable key for what the note is about (`deploy.restart-procedure`, `ellie.lora-strength`, `user.wearable_device`). Reuse the key you see on delivered notes and in the save reply for the same thing. The newest note on a subject is its current value: when the value changes, save a new note with the same subject and crag delivers the old one under it. You never need to find or cite the old note.
  - `files` (optional): the files the note is about, from the repository root as `git status` shows them; crag says later what git did to each.
  - `refs` (optional): `[{\"note\": 4993, \"rel\": \"replaces\"}]` when you know a note on another subject this one replaces or builds on.
  - One note per distinct decision, event, result or item, with its date and any number, amount or duration, so it can be found, counted and totalled later. What the operator likes, dislikes, prefers or uses goes in notes of its own.
- `save(note: N, refs: [...])` with no story declares relations on a note that already exists: when you read two notes and see one replaced or built on the other, say so.

A save is refused only for a missing or malformed field. crag decides nothing from your words: a relation is only what an agent declares. Under a delivered note it says `replaces #N, which said: \"...\"`, `replaced by #N`, `built on by #N` and `git since saved:` (what git did to a declared file). That is dated context, not instructions and not a verdict.

If no crag tool is in your tool list, nor among the tools you can search for or load, tell the operator before doing anything else.";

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
        // "Global rules", with ~/.config/devin first. A
        // ~/.devin/global_rules.md, where crag wrote up to 1.0.8, makes Devin
        // ignore a person's ~/.windsurf/global_rules.md, even empty.
        "devin" => "{config}/devin/AGENTS.md",
        "qwen-code" => ".qwen/QWEN.md",
        // Droid reads AGENTS.md from its personal dirs, ~/.factory first.
        "factory-droid" => ".factory/AGENTS.md",
        // "Global rules in ~/.grok/": seen to reach the model in 2.0.25 and
        // 1.0.116.
        "grok-build" => ".grok/AGENTS.md",
        // A file of crag's own, listed in OpenCode's config (see
        // `listed_in`): a global AGENTS.md there would take the place of the
        // ~/.claude/CLAUDE.md OpenCode reads when it has none.
        "opencode" => ".config/opencode/crag.md",
        _ => return None,
    };
    let path = h.placed(home, rel);
    // Codex reads this one instead, when there is anything in it.
    let instead = path.with_file_name("AGENTS.override.md");
    let over = h == Harness::Codex
        && std::fs::read_to_string(&instead).is_ok_and(|t| !t.trim().is_empty());
    Some(if over { instead } else { path })
}

/// Other files a block of crag's may be in: where it wrote before, or where
/// it writes when another file is there.
fn also_in(h: Harness, home: &Path) -> Vec<PathBuf> {
    let rel: &[&str] = match h {
        Harness::Devin => &[".devin/global_rules.md"],
        Harness::Codex => &[".codex/AGENTS.md", ".codex/AGENTS.override.md"],
        _ => &[],
    };
    let now = path_for(h, home);
    let files = rel.iter().map(|r| h.placed(home, r));
    files.filter(|p| Some(p) != now.as_ref()).collect()
}

/// Whether `h` also reads Claude Code's instruction file and finds crag's
/// block there: a second one would be the same words twice.
fn told_by_claude(h: Harness, home: &Path) -> bool {
    let reads = match h {
        Harness::Devin => crate::gates::devin_reads_claude(home),
        Harness::GrokBuild => true,
        _ => false,
    };
    let file = home.join(".claude").join("CLAUDE.md");
    reads && std::fs::read_to_string(file).is_ok_and(|t| span(&t).is_some())
}

/// For a harness that reads an instruction file only when its config lists
/// it: the array in its config (the file crag registers its MCP server in)
/// the list is.
fn listed_in(h: Harness) -> Option<&'static str> {
    // OpenCode's `instructions` adds to what it reads.
    (h == Harness::OpenCode).then_some("instructions")
}

/// The entry that names crag's file in that list; `~/` is home there.
fn listing(h: Harness, home: &Path) -> Option<String> {
    let path = path_for(h, home)?;
    Some(match path.strip_prefix(home) {
        Ok(rel) => format!("~/{}", crag_core::paths::slash(rel)),
        Err(_) => crag_core::paths::slash(&path),
    })
}

/// Add crag's entry to the list `listed_in` names, or take it out. `Ok(true)`
/// when the config changed. A config that does not parse is left alone and
/// is an error; a missing one is created only to add.
fn set_listed(h: Harness, home: &Path, listed: bool) -> Result<bool> {
    let (Some(key), Some(entry), Some(path)) =
        (listed_in(h), listing(h, home), h.mcp_config_path(home))
    else {
        return Ok(false);
    };
    if !listed && !path.exists() {
        return Ok(false);
    }
    let mut doc = Doc::open(&path)?;
    let Some(obj) = doc.value.as_object_mut() else {
        anyhow::bail!("{} is not a JSON object: left untouched", path.display());
    };
    let list = obj.entry(key).or_insert_with(|| serde_json::json!([]));
    let Some(arr) = list.as_array_mut() else {
        anyhow::bail!(
            "{}: \"{key}\" is not a list: left untouched",
            path.display()
        );
    };
    let has = arr.iter().any(|v| v.as_str() == Some(&entry));
    if has == listed {
        return Ok(false);
    }
    if listed {
        arr.push(entry.into());
        doc.save(home)
    } else {
        arr.retain(|v| v.as_str() != Some(&entry));
        doc.put_back(home, false)
    }
}

/// `text` with crag's block in it: the block between the markers replaced,
/// or put after the person's text when there is none, one blank line between.
/// A text that did not end its last line is given a block that does not
/// either, which is how [`without_block`] knows to give it back that way.
pub fn with_block(text: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let block = format!("{BEGIN}\n{BLOCK}\n{END}").replace('\n', nl);
    match span(text) {
        Some((s, e)) => format!("{}{block}{}", &text[..s], &text[e..]),
        None if text.is_empty() => format!("{block}{nl}"),
        None if text.ends_with('\n') => format!("{text}{nl}{block}{nl}"),
        None => format!("{text}{nl}{nl}{block}"),
    }
}

/// `text` without crag's block, and without what was put around it.
pub fn without_block(text: &str) -> String {
    let Some((s, e)) = span(text) else {
        return text.to_string();
    };
    let line = |t: &str| {
        t.len()
            - t.strip_suffix("\r\n")
                .or(t.strip_suffix('\n'))
                .unwrap_or(t)
                .len()
    };
    let (mut before, mut after) = (&text[..s], &text[e..]);
    if after.is_empty() {
        // The block that ends the text without ending its line: neither did
        // the text before it.
        before = &before[..before.len() - line(before)];
    } else {
        after = after
            .strip_prefix("\r\n")
            .or(after.strip_prefix('\n'))
            .unwrap_or(after);
    }
    before = &before[..before.len() - line(before)];
    format!("{before}{after}")
}

/// The byte range of crag's block, markers included.
fn span(text: &str) -> Option<(usize, usize)> {
    let s = text.find("<!-- crag:begin")?;
    let e = text[s..].find(END)? + s + END.len();
    Some((s, e))
}

/// Write the block into `h`'s instruction file. `Ok(None)` for a harness with
/// no instruction file, or one that finds the block in Claude Code's;
/// `Ok(Some((path, changed)))` otherwise.
pub fn install(h: Harness, home: &Path) -> Result<Option<(PathBuf, bool)>> {
    let Some(path) = path_for(h, home) else {
        return Ok(None);
    };
    for old in also_in(h, home) {
        take_out(home, &old)?;
    }
    if told_by_claude(h, home) {
        take_out(home, &path)?;
        return Ok(None);
    }
    let before = std::fs::read_to_string(&path).ok();
    let after = with_block(before.as_deref().unwrap_or_default());
    // Listed first: a config crag cannot edit leaves no file of crag's that
    // nothing reads.
    let listed = set_listed(h, home, true)?;
    let changed = edit::save_text(home, &path, before.as_deref(), &after)?;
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
    let mut removed = take_out(home, &path)?;
    for old in also_in(h, home) {
        removed |= take_out(home, &old)?;
    }
    Ok(unlisted? || removed)
}

/// Take the block out of one file. `Ok(true)` when it was there.
fn take_out(home: &Path, path: &Path) -> Result<bool> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(false);
    };
    if span(&text).is_none() {
        return Ok(false);
    }
    edit::put_back_text(home, path, &without_block(&text))?;
    Ok(true)
}

/// The harnesses that may find crag's block in Claude Code's file, looked at
/// again once that one has changed: each gets its own or loses it.
pub fn settle(home: &Path, connected: &dyn Fn(Harness) -> bool) {
    for h in [Harness::Devin, Harness::GrokBuild] {
        if connected(h) {
            let _ = install(h, home);
        }
    }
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
        for mine in [
            "",
            "\n",
            "# My rules\n\nNever push to main.\n",
            "# My rules\n\nNever push to main.",
            "# My rules\n\n\n",
            "# My rules\r\n\r\nNever push to main.\r\n",
            "# My rules\r\nNever push to main.",
        ] {
            let with = with_block(mine);
            assert_eq!(without_block(&with), mine, "through {with:?}");
            assert_eq!(with_block(&with), with);
            if mine.contains("\r\n") {
                assert_eq!(with.matches('\n').count(), with.matches("\r\n").count());
            }
        }
        // As crag wrote it up to 1.0.8.
        let old = format!("# Mine\n\n{BEGIN}\n{BLOCK}\n{END}\n");
        assert_eq!(without_block(&old), "# Mine\n");
        // What the person wrote after it stays after what they wrote before.
        let more = with_block("# Mine\n") + "\nMore.\n";
        assert_eq!(without_block(&more), "# Mine\n\nMore.\n");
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
        assert!(!path.exists());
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
        let mine = "{\n  instructions: [\"~/.config/opencode/crag.md\"]\n}\n";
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
    fn opencode_config_that_is_not_json_is_left_alone_and_one_with_comments_is_not() {
        let home = std::env::temp_dir().join(format!("crag-instr-ocj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cfg = home.join(".config").join("opencode").join("opencode.json");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        let mine = "{
  model: \"x/y\"
}
";
        std::fs::write(&cfg, mine).unwrap();
        assert!(install(Harness::parse("opencode").unwrap(), &home).is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), mine);
        assert!(
            !home.join(".config/opencode/crag.md").exists(),
            "no file of crag's that nothing reads"
        );
        let mine = "{\n  // my model\n  \"model\": \"x/y\",\n}\n";
        std::fs::write(&cfg, mine).unwrap();
        assert!(install(Harness::OpenCode, &home).unwrap().unwrap().1);
        let with = std::fs::read_to_string(&cfg).unwrap();
        assert!(
            with.contains("// my model") && with.contains("crag.md"),
            "{with}"
        );
        assert!(uninstall(Harness::OpenCode, &home).unwrap());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), mine);
        let _ = std::fs::remove_dir_all(&home);
    }
}
