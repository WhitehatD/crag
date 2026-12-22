//! `crag keep-out`, `crag pause` and `crag resume`: what a person tells crag to
//! leave alone, and what `crag status` says of it. The rules are
//! [`crag_core::keep`]'s.
//!
//! Each command makes its text before it prints any of it, so the texts are tested
//! as they are read.

use anyhow::{bail, ensure, Context, Result};
use crag_core::keep::{self, Folder, Why, EVERY_AGENT, MARKER};
use crag_core::paths::slash;
use crag_core::store::stamp;
use crag_core::words::plural;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
crag keep-out: folders crag leaves alone, with everything in them

USAGE:
    crag keep-out                    The folders crag leaves alone
    crag keep-out add [<folder>]     Leave a folder alone. Without a name, the one
                                     you are in
    crag keep-out add --repo         Write .crag/keep-out into this repository. Commit
                                     it, and crag leaves the repository alone on every
                                     computer that has it
    crag keep-out remove [<folder>]  Let crag into a folder again

In a folder crag leaves alone it does nothing. It records nothing, no agent gets
notes there, and saving and searching are refused. A session somewhere else that
opens a file in it leaves no trace of that, nor of the answer that follows.

crag finds a folder by its path. It cannot see one that a command only reaches
through a script or a variable. If you move the folder, add it again.
";

/// Where a command is given.
pub struct Here {
    pub folder: PathBuf,
    /// crag's own folder.
    pub crag_home: PathBuf,
    pub db: PathBuf,
}

impl Here {
    pub fn new(db: PathBuf) -> Result<Here> {
        Ok(Here {
            folder: std::env::current_dir().context("reading the current folder")?,
            crag_home: crate::crag_home(),
            db,
        })
    }

    /// The folder a person names, or the one they are in.
    fn named(&self, word: Option<&str>) -> PathBuf {
        word.map_or_else(|| self.folder.clone(), |word| self.folder.join(word))
    }

    fn why(&self, folder: &Path) -> Option<Why> {
        keep::load(&self.crag_home).keeps_out_of(folder)
    }
}

/// `crag keep-out ...`
pub fn keep_out(args: &[String], here: &Here) -> Result<String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        [] | ["list"] => list(here),
        ["add", "--repo"] => add_to_repository(here),
        ["add"] => add(here, None),
        ["add", folder] if !folder.starts_with('-') => add(here, Some(folder)),
        ["remove"] => remove(here, None),
        ["remove", folder] if !folder.starts_with('-') => remove(here, Some(folder)),
        _ => bail!(
            "crag keep-out does not know {:?}\n\n{USAGE}",
            words.join(" ")
        ),
    }
}

fn list(here: &Here) -> Result<String> {
    let rules = keep::load(&here.crag_home);
    let kept = rules.kept().map_err(|why| {
        let file = slash(here.crag_home.join("privacy.toml"));
        anyhow::anyhow!("{file} cannot be read: {why}. Until it is right, crag records nothing")
    })?;
    let mut out = String::new();
    if kept.folders().is_empty() {
        out += "No folder is on the list. crag records in every folder your agents work in.\n";
    } else {
        out += "crag leaves these folders alone, with everything in them:\n";
        for folder in kept.folders() {
            let gone = match Path::new(&folder.path).is_dir() {
                true => "",
                false => "   (it is not there now)",
            };
            out += &format!("  {}{gone}\n", folder.path);
            if let Some(link) = &folder.link {
                out += &format!("    also as {link}\n");
            }
        }
    }
    if let Some(Why::Marked(file)) = here.why(&here.folder) {
        out +=
            &format!("\ncrag leaves the folder you are in alone, because of the file\n  {file}\n");
    }
    out += "\nLeave one alone:      crag keep-out add <folder>\n\
            Let crag in again:    crag keep-out remove <folder>\n";
    Ok(out)
}

fn add(here: &Here, word: Option<&str>) -> Result<String> {
    let named = here.named(word);
    let folder = Folder::at(&named)
        .ok()
        .filter(|_| named.is_dir())
        .with_context(|| format!("there is no folder {}", slash(&named)))?;
    let path = folder.path.clone();
    if !keep::change(&here.crag_home, |kept| kept.add_folder(folder.clone()))? {
        return Ok(format!("crag leaves {path} alone already.\n"));
    }
    let mut out = format!(
        "From now on crag leaves this folder alone, with everything in it:\n  {path}\n\
         It records nothing there, and no agent gets notes there. That holds at once, also for\n\
         sessions that are open.\n"
    );
    let held = held(here, &folder)?;
    if held > 0 {
        out += &format!(
            "\ncrag has {} from there on record. This erases that:\n  \
             crag forget folder \"{path}\"\n",
            plural(held, "thing")
        );
    }
    Ok(out)
}

/// How much the ledger has from a folder. One that is not there has nothing.
fn held(here: &Here, folder: &Folder) -> Result<usize> {
    if !here.db.exists() {
        return Ok(0);
    }
    let store = crag_core::store::Store::open_readonly(&here.db)?;
    crag_core::forget::held(store.conn(), &here.crag_home, folder)
}

fn add_to_repository(here: &Here) -> Result<String> {
    let Some(top) = crag_core::identity::git_toplevel(&here.folder) else {
        bail!(
            "{} is in no repository. `crag keep-out add` leaves it alone on this computer",
            slash(&here.folder)
        );
    };
    let file = top.join(MARKER);
    if file.symlink_metadata().is_ok() {
        return Ok(format!(
            "crag leaves this repository alone already: {} is there.\n",
            slash(&file)
        ));
    }
    let folder = file.parent().expect("the marker is in a folder");
    std::fs::create_dir_all(folder).with_context(|| format!("making {}", slash(folder)))?;
    let text =
        "This file tells crag (https://crag.sh) to leave this folder alone, with everything\n\
                in it. crag records nothing here and hands no notes over. Delete the file to let\n\
                crag in again.\n";
    std::fs::write(&file, text).with_context(|| format!("writing {}", slash(&file)))?;
    let mut out = format!(
        "Wrote {}. crag leaves this repository alone from now on.\n\
         Commit the file, and crag does so on every computer that has the repository.\n",
        slash(&file)
    );
    let ignored = ["check-ignore", "--no-index", "-q", MARKER];
    let is_ignored = crag_core::read::git::run(&ignored, &top).is_ok_and(|o| o.status.success());
    if is_ignored {
        out += &format!(
            "\ngit is told to ignore this file. Add it all the same with\n  git add -f {MARKER}\n"
        );
    }
    Ok(out)
}

fn remove(here: &Here, word: Option<&str>) -> Result<String> {
    let named = here.named(word);
    // A folder that is gone can still be on the list.
    let path = Folder::at(&named).map_or_else(|_| slash(&named), |folder| folder.path);
    let is_off = keep::change(&here.crag_home, |kept| {
        kept.remove_folder(&path) || kept.remove_folder(&slash(&named))
    })?;
    if is_off {
        keep::start_over(&here.crag_home);
    }
    match (here.why(&named), is_off) {
        (Some(Why::Marked(file)), _) => bail!(
            "the file {file} keeps crag out of {path}. It belongs to the repository, so delete it \
             there"
        ),
        (Some(Why::Folder(above)), _) => bail!(
            "{path} is in {above}, which is on the list as a whole: crag keep-out remove \"{above}\""
        ),
        (_, true) => Ok(format!(
            "crag is in {path} again, from the next thing that is typed there.\n"
        )),
        (_, false) => Ok(format!("{path} is not on the list. Nothing was changed.\n")),
    }
}

// --- Pause

/// `crag pause [30m|2h|1d]`
pub fn pause(args: &[String], here: &Here, now: u64) -> Result<String> {
    let until = match args {
        [] => None,
        [time] => Some(now + micros(time)?),
        _ => bail!("crag pause [30m|2h|1d]"),
    };
    keep::change(&here.crag_home, |kept| kept.begin_pause(now, until))?;
    let ends = match until {
        Some(until) => format!(
            "crag is paused until {}. Then it goes on by itself.\nSooner: crag resume\n",
            minute(until)
        ),
        None => "crag is paused until you run `crag resume`.\n".into(),
    };
    Ok(format!(
        "{ends}Until then it records nothing, and no agent gets notes. That holds at once, also\n\
         for sessions that are open.\n"
    ))
}

/// A time like `30m`, in microseconds.
fn micros(time: &str) -> Result<u64> {
    let how = || format!("{time:?} is not a time crag knows: say 30m, 2h or 1d");
    let (number, unit) = time
        .split_at_checked(time.len().saturating_sub(1))
        .with_context(how)?;
    let seconds: u64 = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => bail!(how()),
    };
    let number: u64 = number.parse().with_context(how)?;
    ensure!(number > 0, how());
    // A year is as good as no end, and no sum of it runs over.
    let seconds = number.saturating_mul(seconds).min(366 * 86_400);
    Ok(seconds * 1_000_000)
}

/// `crag resume`
pub fn resume(args: &[String], here: &Here, now: u64) -> Result<String> {
    ensure!(args.is_empty(), "crag resume takes nothing more");
    Ok(
        match keep::change(&here.crag_home, |kept| kept.end_pause(now))? {
            Some(since) => format!(
                "crag is running again. It was paused since {}, and nothing from that time is on \
             record.\n",
                minute(since)
            ),
            None => "crag was not paused.\n".into(),
        },
    )
}

fn minute(micros: u64) -> String {
    crag_core::clock::local_minute(&stamp::iso_of_micros(micros))
}

// --- What `crag status` says

/// Whether crag records, and what it leaves alone.
pub fn status(crag_home: &Path, folder: &Path) -> String {
    let rules = keep::load(crag_home);
    let kept = match rules.kept() {
        Ok(kept) => kept,
        Err(why) => {
            return format!(
                "recording nothing: {} cannot be read: {why}\n          \
                 crag cannot know what to leave alone until it is right. Correct it or delete it\n",
                slash(crag_home.join("privacy.toml"))
            )
        }
    };
    let is_removed = |name: &str| kept.uninstalled().iter().any(|a| a == name);
    let mut out = match rules.runs() {
        Ok(()) => "recording on\n".into(),
        Err(Why::Paused(Some(until))) => format!(
            "recording paused until {}. `crag resume` starts it now\n",
            minute(until)
        ),
        Err(Why::Paused(None)) => "recording paused until `crag resume`\n".into(),
        Err(_) => "recording nothing: crag was removed from every agent. `crag init` connects \
                   them again\n"
            .into(),
    };
    let removed: Vec<&str> = crate::harness::Harness::ALL
        .into_iter()
        .map(crate::harness::Harness::name)
        .filter(|name| is_removed(name) && !is_removed(EVERY_AGENT))
        .collect();
    if !removed.is_empty() {
        out += &format!(
            "          not from {}, which crag was removed from\n",
            removed.join(", ")
        );
    }
    let mut lines: Vec<String> = kept.folders().iter().map(|f| f.path.clone()).collect();
    if lines.is_empty() {
        lines.push("no folder of this computer".into());
    }
    match rules.keeps_out_of(folder) {
        Some(Why::Marked(file)) => lines.push(format!("the folder you are in, by {file}")),
        Some(_) => lines.push("the folder you are in is in one of them".into()),
        None => {}
    }
    for (n, line) in lines.iter().enumerate() {
        out += &format!("{:<10}{line}\n", if n == 0 { "kept out" } else { "" });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here(name: &str) -> Here {
        let dir = std::env::temp_dir().join(format!("crag-keep-cmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["work", "clients/acme/src", ".crag"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let dir = dir.canonicalize().unwrap();
        let dir = PathBuf::from(crag_core::identity::strip_verbatim(&dir.to_string_lossy()));
        Here {
            folder: dir.join("work"),
            crag_home: dir.join(".crag"),
            db: dir.join(".crag/engine.db"),
        }
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = crag_core::read::git::run(args, dir).unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn a_folder_is_kept_out_and_let_in_by_any_name_it_has() {
        let here = here("folder");
        let acme = slash(here.folder.join("../clients/acme").canonicalize().unwrap());
        let acme = acme.trim_start_matches("//?/").to_string();
        let run = |words: &[&str]| keep_out(&args(words), &here);
        assert!(run(&[]).unwrap().starts_with("No folder is on the list."));

        // What the ledger has from there already is said, and how to erase it.
        let conn = rusqlite::Connection::open(&here.db).unwrap();
        crag_core::store::schema::ensure(&conn).unwrap();
        for folder in [format!("{acme}/src"), acme.clone(), format!("{acme}-2")] {
            let o = crag_core::observe::Observation {
                folder,
                project: None,
                harness: None,
                session_id: Some("s".into()),
                seen: crag_core::observe::Seen::Message,
                tool: None,
                subject: None,
                text: "hello".into(),
                said_by: None,
            };
            crag_core::observe::record(&conn, &o).unwrap();
        }
        let said = run(&["add", "../clients/acme"]).unwrap();
        assert!(
            said.starts_with(&format!(
                "From now on crag leaves this folder alone, with everything in it:\n  {acme}\n"
            )),
            "{said}"
        );
        let erase = format!(
            "crag has 2 things from there on record. This erases that:\n  \
                             crag forget folder \"{acme}\"\n"
        );
        assert!(said.ends_with(&erase), "{said}");
        let again = run(&["add", &format!("{acme}/")]).unwrap();
        assert_eq!(again, format!("crag leaves {acme} alone already.\n"));
        assert!(run(&[]).unwrap().contains(&format!("\n  {acme}\n")));
        assert!(here.why(&here.folder.join("../clients/acme/src")).is_some());

        // One inside it cannot be let in alone.
        let inside = run(&["remove", "../clients/acme/src"])
            .unwrap_err()
            .to_string();
        assert!(
            inside.contains(&format!("is in {acme}, which is on the list")),
            "{inside}"
        );
        let said = run(&["remove", "../clients/acme"]).unwrap();
        assert!(
            said.starts_with(&format!("crag is in {acme} again")),
            "{said}"
        );
        assert!(here.why(&here.folder.join("../clients/acme/src")).is_none());
        assert!(run(&["remove", "../clients/acme"])
            .unwrap()
            .contains("Nothing was changed"));

        // The folder a person is in, when none is named. And one that is gone can
        // be taken off the list.
        run(&["add"]).unwrap();
        assert!(here.why(&here.folder).is_some());
        std::fs::remove_dir(&here.folder).unwrap();
        assert!(run(&[]).unwrap().contains("(it is not there now)"));
        run(&["remove"]).unwrap();
        assert!(run(&[]).unwrap().starts_with("No folder"));

        let missing = run(&["add", "no such folder"]).unwrap_err().to_string();
        assert!(missing.starts_with("there is no folder "), "{missing}");
        for wrong in [
            &["ad"][..],
            &["add", "a", "b"],
            &["add", "--rep"],
            &["remove", "--all"],
        ] {
            let why = run(wrong).unwrap_err().to_string();
            assert!(why.contains("USAGE"), "{why}");
        }
    }

    #[test]
    fn a_repository_gets_the_file_and_only_deleting_it_lets_crag_in() {
        let mut here = here("repo");
        let run = |here: &Here, words: &[&str]| keep_out(&args(words), here);
        let why = run(&here, &["add", "--repo"]).unwrap_err().to_string();
        assert!(why.contains("is in no repository"), "{why}");
        let top = here.folder.clone();
        git(&top, &["init", "-q"]);
        std::fs::create_dir_all(top.join("src")).unwrap();
        here.folder = top.join("src");
        let said = run(&here, &["add", "--repo"]).unwrap();
        assert!(said.contains("work/.crag/keep-out. crag leaves"), "{said}");
        assert!(!said.contains("git add -f"), "{said}");
        assert!(top.join(MARKER).is_file());
        assert!(here.why(&here.folder).is_some());
        assert!(run(&here, &["add", "--repo"]).unwrap().contains("already"));
        assert!(run(&here, &[]).unwrap().contains("because of the file"));
        let why = run(&here, &["remove"]).unwrap_err().to_string();
        assert!(why.contains("so delete it there"), "{why}");
        std::fs::remove_file(top.join(MARKER)).unwrap();
        assert!(here.why(&here.folder).is_none());

        std::fs::write(top.join(".gitignore"), ".crag/\n").unwrap();
        let said = run(&here, &["add", "--repo"]).unwrap();
        assert!(said.ends_with("git add -f .crag/keep-out\n"), "{said}");
        git(&top, &["add", "-f", MARKER]);
    }

    #[test]
    fn a_pause_has_an_end_or_waits_for_resume() {
        let here = here("pause");
        let now = stamp::now_micros();
        let said = pause(&args(&["2h"]), &here, now).unwrap();
        let until = minute(now + 7_200_000_000);
        assert!(
            said.starts_with(&format!("crag is paused until {until}. ")),
            "{said}"
        );
        let shown = status(&here.crag_home, &here.folder);
        assert!(
            shown.starts_with(&format!("recording paused until {until}. ")),
            "{shown}"
        );
        let said = pause(&[], &here, now).unwrap();
        assert!(
            said.starts_with("crag is paused until you run `crag resume`."),
            "{said}"
        );
        let said = resume(&[], &here, now + 1).unwrap();
        assert!(said.contains(&minute(now)), "{said}");
        assert_eq!(
            resume(&[], &here, now + 1).unwrap(),
            "crag was not paused.\n"
        );
        for wrong in ["", "2", "h", "0m", "2 hours", "-1h", "1.5h", "\u{e9}"] {
            let why = pause(&args(&[wrong]), &here, now).unwrap_err().to_string();
            assert!(why.contains("say 30m, 2h or 1d"), "{wrong}: {why}");
        }
        assert_eq!(micros("30m").unwrap(), 1_800_000_000);
        assert_eq!(micros("99999999999999999d").unwrap(), 366 * 86_400_000_000);
        assert_eq!(
            resume(&[], &here, now + 1).unwrap(),
            "crag was not paused.\n"
        );
    }

    #[test]
    fn status_says_what_is_recorded_and_what_is_left_alone() {
        let here = here("status");
        let said = || status(&here.crag_home, &here.folder);
        assert_eq!(
            said(),
            "recording on\nkept out  no folder of this computer\n"
        );
        keep_out(&args(&["add", "../clients/acme"]), &here).unwrap();
        keep_out(&args(&["add"]), &here).unwrap();
        let lines: Vec<String> = said().lines().map(String::from).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[1].starts_with("kept out  ") && lines[1].ends_with("/clients/acme"));
        assert!(lines[2].starts_with("          ") && lines[2].ends_with("/work"));
        assert_eq!(lines[3].trim(), "the folder you are in is in one of them");

        keep::change(&here.crag_home, |kept| {
            kept.remove_agents(["cursor", "kiro"])
        })
        .unwrap();
        let some = said();
        assert!(some.contains("\n          not from cursor, kiro, which crag was removed from\n"));
        keep::change(&here.crag_home, |kept| kept.remove_agents([EVERY_AGENT])).unwrap();
        assert!(said().starts_with("recording nothing: crag was removed from every agent."));

        std::fs::write(here.crag_home.join("privacy.toml"), "folder = [").unwrap();
        let broken = said();
        assert!(broken.starts_with("recording nothing: "), "{broken}");
        assert!(broken.contains("privacy.toml cannot be read"), "{broken}");
        assert!(keep_out(&[], &here).is_err());
    }
}
