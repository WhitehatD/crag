//! `crag keep-out`, `crag pause` and `crag resume`: what a person tells crag to
//! leave alone, and what `crag status` says of it. The rules are
//! [`crag_core::keep`]'s.
//!
//! Each command makes its text before it prints any of it, so the texts are tested
//! as they are read.

use anyhow::{bail, ensure, Context, Result};
use crag_core::forget::{self, Note};
use crag_core::keep::{self, Folder, Why, EVERY_AGENT, MARKER};
use crag_core::paths::slash;
use crag_core::store::stamp;
use crag_core::words::{plural, printable};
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
    crag keep-out reset              Start over without any rule, when crag cannot read
                                     its list any more

In a folder crag leaves alone it records nothing, and no agent gets notes there. A
session somewhere else that opens a file in it leaves no trace of that, nor of the
answer that follows. A session that was used in it is left alone everywhere, until you
let crag into the folder again.

An agent that saves a note there by itself is refused, or the note is erased again right
away.

crag finds a folder by its path, and also where you move it on the same disk. If you
move it to another one, add it again. crag cannot see a folder that a command only
reaches through a script or a variable.
";

pub const PAUSE_USAGE: &str = "\
crag pause: record nothing for a while

USAGE:
    crag pause          Until you run `crag resume`
    crag pause 30m      For 30 minutes. 2h and 1d work too
    crag resume         Go on now
    crag pause pages    Hand over no pages of your projects, only notes, until
                        `crag resume pages`

In a pause crag records nothing, no agent gets notes, and nothing is sent. That holds at
once, also for sessions that are open. The answer to something you asked in the pause is
not recorded either, however late it comes.

`crag pause pages` turns off one part alone: with a prompt your agents get the page of
your project that it is about (docs, rules, notes in Markdown). What crag read of these
pages is erased. The pages themselves are your files, and stay.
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
        ["reset"] => reset(here, false),
        ["reset", "--yes"] => reset(here, true),
        _ => bail!(
            "crag keep-out does not know {:?}\n\n{USAGE}",
            words.join(" ")
        ),
    }
}

/// The file with the rules, as a person is told of it.
fn file(crag_home: &Path) -> String {
    slash(crag_home.join("privacy.toml"))
}

/// Why crag does nothing anywhere, when that is so.
fn stops(why: &Why) -> String {
    match why {
        Why::Paused(Some(until)) => format!("crag is paused until {}", minute(*until)),
        Why::Paused(None) => "crag is paused until `crag resume`".into(),
        _ => "crag was removed from every agent. `crag init` connects them again".into(),
    }
}

fn list(here: &Here) -> Result<String> {
    let rules = keep::load(&here.crag_home);
    let kept = rules.kept().map_err(|why| {
        let file = file(&here.crag_home);
        anyhow::anyhow!(
            "{file} cannot be read: {why}. crag records nothing. {}",
            keep::REPAIR
        )
    })?;
    let mut out = String::new();
    if let Err(why) = rules.runs() {
        out += &format!("Nothing is recorded anywhere now: {}.\n\n", stops(&why));
    }
    if kept.folders().is_empty() {
        out += "No folder is on the list, so crag records in every folder your agents work in.\n";
    } else {
        out += "crag leaves these folders alone, with everything in them:\n";
        for folder in kept.folders() {
            out += &format!("  {}{}\n", folder.path, not_there(folder));
            if let Some(link) = &folder.link {
                out += &format!("    also as {link}\n");
            }
        }
    }
    out += "A repository with the file .crag/keep-out is left alone too. This command shows it\n\
            only when you are in it.\n";
    if let Some(Why::Marked(file)) = here.why(&here.folder) {
        out +=
            &format!("\ncrag leaves the folder you are in alone, because of the file\n  {file}\n");
    }
    out += "\nLeave one alone:      crag keep-out add <folder>\n\
            Let crag in again:    crag keep-out remove <folder>\n";
    Ok(out)
}

fn not_there(folder: &Folder) -> &'static str {
    match Path::new(&folder.path).is_dir() {
        true => "",
        false => "   (it is not there now. If you moved it to another disk, add it again)",
    }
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
    Ok(format!(
        "From now on crag leaves this folder alone, with everything in it:\n  {path}\n\
         It records nothing there, and no agent gets notes there. That holds at once, also for\n\
         sessions that are open.\n{}",
        left(here, &folder)
    ))
}

/// Has the sessions left alone that know something of a folder already, and says what
/// the ledger still has from there and what becomes of it.
fn left(here: &Here, folder: &Folder) -> String {
    match look(here, folder) {
        Ok((things, notes)) => left_text(&folder.path, things, &notes),
        // The rule itself is made.
        Err(e) => format!("\ncrag could not look for what it has from there already: {e:#}\n"),
    }
}

fn look(here: &Here, folder: &Folder) -> Result<(usize, Vec<Note>)> {
    let Some(conn) = ledger(here)? else {
        return Ok((0, Vec::new()));
    };
    forget::leave_alone(&conn, &here.crag_home, folder, true)?;
    // What was read of its pages can be read again any time, so nobody is asked.
    let rules = keep::load(&here.crag_home);
    let may = rules.places();
    crag_core::pages::take_out(&conn, &|folder| !may.may(Path::new(folder)))?;
    forget::held(&conn, &here.crag_home, folder)
}

fn left_text(path: &str, things: usize, notes: &[Note]) -> String {
    let n = notes.len();
    let (them, it) = if n == 1 {
        ("the note", "it")
    } else {
        ("the notes", "them")
    };
    let mut out = match (things, n) {
        (0, 0) => return String::new(),
        (_, 0) => format!(
            "\ncrag has {} from there on record. This erases that:\n",
            plural(things, "thing")
        ),
        (0, _) => format!(
            "\ncrag has {} from there. Agents in other folders still get {it}. This erases {it}:\n",
            plural(n, "note")
        ),
        _ => format!(
            "\ncrag has {} and {} from there on record. Agents in other folders still get\n{them}. \
             This erases all of it:\n",
            plural(things, "thing"),
            plural(n, "note")
        ),
    };
    let with_notes = if n > 0 { " --notes" } else { "" };
    out += &format!("  crag forget folder \"{path}\"{with_notes}\n");
    let mut shared: Vec<&str> = notes.iter().filter_map(|n| n.shared.as_deref()).collect();
    shared.sort_unstable();
    shared.dedup();
    if !shared.is_empty() {
        out +=
            &format!(
            "Some of these notes are in {}, which others have. What was not sent there yet stays\n\
             on this computer for as long as crag is kept out.\n",
            shared.iter().map(|name| printable(name)).collect::<Vec<_>>().join(", ")
        );
    }
    out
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
    if let Ok(folder) = Folder::at(&top) {
        out += &left(here, &folder);
    }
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
    let folder = Folder::at(&named).unwrap_or_else(|_| Folder::named(slash(&named)));
    let path = folder.path.clone();
    let gone = keep::change(&here.crag_home, |kept| {
        let gone = kept.remove_folder(&path);
        gone.or_else(|| kept.remove_folder(&slash(&named)))
    })?;
    match here.why(&named) {
        Some(Why::Marked(file)) => bail!(
            "the file {file} keeps crag out of {path}. It belongs to the repository, so delete it \
             there"
        ),
        Some(Why::Folder(above)) => bail!(
            "{path} is in {above}, which is on the list as a whole: crag keep-out remove \"{above}\""
        ),
        _ => {}
    }
    // Also for one with a file that somebody deleted.
    keep::let_in(&here.crag_home, gone.as_ref().unwrap_or(&folder));
    if gone.is_none() {
        return Ok(format!("{path} is not on the list. Nothing was changed.\n"));
    }
    Ok(match keep::load(&here.crag_home).runs() {
        Ok(()) => format!("crag is in {path} again, from the next thing that is typed there.\n"),
        Err(why) => format!(
            "{path} is off the list. Nothing is recorded there yet: {}.\n",
            stops(&why)
        ),
    })
}

fn reset(here: &Here, yes: bool) -> Result<String> {
    let rules = keep::load(&here.crag_home);
    let file = file(&here.crag_home);
    let Err(why) = rules.kept() else {
        return Ok(format!(
            "crag can read {file}. Nothing was changed.\n\
             Let crag into a folder again:    crag keep-out remove <folder>\n"
        ));
    };
    if !yes {
        bail!(
            "{file} cannot be read: {why}. crag records nothing because of that.\n\n\
             Starting over takes every rule away. crag then records in every folder again, also\n\
             in those it was kept out of, and a pause is over. This does it:\n  \
             crag keep-out reset --yes\n\
             An agent asks the person first"
        );
    }
    let Some(old) = keep::reset(&here.crag_home)? else {
        return Ok("crag can read the file again. Nothing was changed.\n".into());
    };
    let mut out =
        String::from("crag starts over without any rule. It records in every folder again.\n");
    if old.exists() {
        out += &format!("What was left of the old rules is in\n  {}\n", slash(&old));
    }
    out += "Keep crag out of a folder:    crag keep-out add <folder>\n";
    Ok(out)
}

// --- Pause

/// `crag pause [30m|2h|1d]`
pub fn pause(args: &[String], here: &Here, now: u64) -> Result<String> {
    if let [word] = args {
        if word == "pages" {
            return no_pages(here);
        }
    }
    let until = match args {
        [] => None,
        time => Some(now + micros(&time.join(" "))?),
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

/// `crag pause pages`
fn no_pages(here: &Here) -> Result<String> {
    let is_new = crag_core::pages::turn(&here.crag_home, false)?;
    // `crag tidy` does this as well, should somebody hold the ledger now.
    let erased = ledger(here).and_then(|conn| match conn {
        Some(conn) => crag_core::pages::clear(&conn),
        None => Ok(()),
    });
    let mut out = String::from(match is_new {
        true => {
            "Your agents get no pages with a prompt any more, only notes. That holds at once.\n"
        }
        false => "Pages were turned off already.\n",
    });
    if let Err(e) = erased {
        out += &format!("What crag read of them is erased later: {e:#}\n");
    }
    out += "On again: crag resume pages\n";
    Ok(out)
}

/// The ledger, when there is one.
fn ledger(here: &Here) -> Result<Option<rusqlite::Connection>> {
    if !here.db.exists() {
        return Ok(None);
    }
    let conn = rusqlite::Connection::open(&here.db)?;
    conn.busy_timeout(std::time::Duration::from_secs(60))?;
    crag_core::store::schema::ensure(&conn)?;
    Ok(Some(conn))
}

/// A time like `30m` or `2 hours`, in microseconds.
fn micros(time: &str) -> Result<u64> {
    let time = time.trim();
    let ends = time
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(time.len());
    let (number, unit) = time.split_at(ends);
    let seconds: u64 = match unit.trim().to_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        _ => 0,
    };
    // More digits than fit are as good as no end.
    let number: u64 = match number {
        "" => 0,
        digits => digits.parse().unwrap_or(u64::MAX),
    };
    ensure!(
        number > 0 && seconds > 0,
        "crag does not know how long {time:?} is. Say 30m, 2h or 1d. Without a time the pause \
         lasts until `crag resume`"
    );
    // A year is as good as no end, and no sum of it runs over.
    let seconds = number.saturating_mul(seconds).min(366 * 86_400);
    Ok(seconds * 1_000_000)
}

/// `crag resume`
pub fn resume(args: &[String], here: &Here, now: u64) -> Result<String> {
    if let [word] = args {
        if word == "pages" {
            return Ok(match crag_core::pages::turn(&here.crag_home, true)? {
                true => "Your agents get the pages a prompt is about again. Those of a project are read\n\
                         after the next prompt there, which takes a minute or more.\n"
                    .into(),
                false => "Pages were not turned off.\n".into(),
            });
        }
    }
    ensure!(args.is_empty(), "crag resume takes nothing more");
    let since = keep::change(&here.crag_home, |kept| kept.end_pause(now))?;
    let runs = keep::load(&here.crag_home).runs();
    Ok(match (since, runs) {
        (Some(since), Ok(())) => format!(
            "crag is running again. It was paused since {}, and nothing from that time is on \
             record.\n",
            minute(since)
        ),
        (Some(_), Err(why)) => format!(
            "The pause is over, but nothing is recorded yet: {}.\n",
            stops(&why)
        ),
        (None, _) => "crag was not paused.\n".into(),
    })
}

fn minute(micros: u64) -> String {
    crag_core::clock::local_minute(&stamp::iso_of_micros(micros))
}

// --- What `crag status` says

/// Whether crag records here and now, and what it leaves alone. `broken` says why
/// nothing can be recorded whatever the rules say.
pub fn status(crag_home: &Path, folder: &Path, broken: Option<&str>) -> String {
    let rules = keep::load(crag_home);
    let kept = match rules.kept() {
        Ok(kept) => kept,
        Err(why) => {
            return format!(
                "recording nothing: {} cannot be read: {why}.\n          \
                 crag cannot know what to leave alone until it is right. Put it right, or run\n          \
                 `crag keep-out reset`: that takes every rule away\n",
                file(crag_home)
            )
        }
    };
    let here = rules.keeps_out_of(folder);
    let is_removed = |name: &str| kept.uninstalled().iter().any(|a| a == name);
    let mut out = match (rules.runs(), broken) {
        (Err(Why::Paused(Some(until))), _) => format!(
            "recording paused until {}. `crag resume` starts it now\n",
            minute(until)
        ),
        (Err(Why::Paused(None)), _) => "recording paused until `crag resume`\n".into(),
        (Err(why), _) => format!("recording nothing: {}\n", stops(&why)),
        (Ok(()), Some(broken)) => format!("recording nothing: {broken}\n"),
        (Ok(()), None) if here.is_some() => {
            "recording on, but not in the folder you are in\n".into()
        }
        (Ok(()), None) => "recording on\n".into(),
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
    let folders = kept.folders().iter();
    let mut lines: Vec<String> = folders
        .map(|f| format!("{}{}", f.path, not_there(f)))
        .collect();
    if lines.is_empty() {
        lines.push("no folder on the list".into());
    }
    lines.push(match here {
        Some(Why::Marked(file)) => format!("the folder you are in, by {file}"),
        Some(_) => "the folder you are in is in one of them".into(),
        None => "a repository with .crag/keep-out is shown here when you are in it".into(),
    });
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
        assert!(run(&[])
            .unwrap()
            .starts_with("No folder is on the list, so"));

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

        // Notes stay with agents elsewhere until somebody erases them, and that is said.
        let note = crag_core::save_note(
            &conn,
            &crag_core::record::NewNote {
                story: "Acme pays 4711 a month",
                note_type: "decision",
                ..Default::default()
            },
        )
        .unwrap();
        crag_core::origin::record_session(&conn, note, "s").unwrap();
        let said = run(&["add", "../clients/acme"]).unwrap();
        let erase = format!(
            "crag has 2 things and 1 note from there on record. Agents in other folders still get\n\
             the note. This erases all of it:\n  crag forget folder \"{acme}\" --notes\n"
        );
        assert!(said.ends_with(&erase), "{said}");
        run(&["remove", "../clients/acme"]).unwrap();
        conn.execute("DELETE FROM observations", []).unwrap();
        let logged = crag_core::refs::Logged {
            folder: Some(&acme),
            note_id: Some(note),
            ..Default::default()
        };
        crag_core::refs::log_attempt(&conn, crag_core::refs::Attempt::Refs, &logged).unwrap();
        let said = run(&["add", "../clients/acme"]).unwrap();
        assert!(
            said.contains("crag has 1 note from there. Agents in other folders still get it."),
            "{said}"
        );
        run(&["remove", "../clients/acme"]).unwrap();

        // The folder a person is in, when none is named. And one that is gone can
        // be taken off the list.
        run(&["add"]).unwrap();
        assert!(here.why(&here.folder).is_some());
        std::fs::remove_dir(&here.folder).unwrap();
        let moved = "(it is not there now. If you moved it to another disk, add it again)";
        assert!(run(&[]).unwrap().contains(moved));
        assert!(status(&here.crag_home, Path::new("/"), None).contains(moved));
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
        let shown = status(&here.crag_home, &here.folder, None);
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
        for wrong in ["", "2", "h", "0m", "a while", "-1h", "1.5h", "\u{e9}"] {
            let why = pause(&args(&[wrong]), &here, now).unwrap_err();
            assert_eq!(why.chain().count(), 1, "{why:#}");
            assert!(
                why.to_string().contains("Say 30m, 2h or 1d."),
                "{wrong}: {why}"
            );
        }
        let hour = minute(now + 3_600_000_000);
        for given in [
            &["1", "hour"][..],
            &["1 h"],
            &["1hr"],
            &["60", "min"],
            &["60 minutes"],
        ] {
            let said = pause(&args(given), &here, now).unwrap();
            assert!(
                said.starts_with(&format!("crag is paused until {hour}. ")),
                "{said}"
            );
        }
        resume(&[], &here, now + 1).unwrap();
        assert_eq!(micros("30m").unwrap(), 1_800_000_000);
        assert_eq!(micros("99999999999999999d").unwrap(), 366 * 86_400_000_000);
        assert_eq!(
            resume(&[], &here, now + 1).unwrap(),
            "crag was not paused.\n"
        );
    }

    #[test]
    fn nothing_is_said_to_run_that_does_not() {
        let here = here("stopped");
        let now = stamp::now_micros();
        keep_out(&args(&["add", "../clients/acme"]), &here).unwrap();
        pause(&[], &here, now).unwrap();
        let listed = || keep_out(&[], &here).unwrap();
        let first = listed().lines().next().unwrap().to_string();
        assert_eq!(
            first,
            "Nothing is recorded anywhere now: crag is paused until `crag resume`."
        );
        let said = keep_out(&args(&["remove", "../clients/acme"]), &here).unwrap();
        assert!(
            said.ends_with("Nothing is recorded there yet: crag is paused until `crag resume`.\n"),
            "{said}"
        );
        keep::change(&here.crag_home, |kept| kept.remove_agents([EVERY_AGENT])).unwrap();
        let said = resume(&[], &here, now + 1).unwrap();
        assert!(
            said.starts_with("The pause is over, but nothing is recorded yet: "),
            "{said}"
        );
        assert!(listed().starts_with("Nothing is recorded anywhere now: crag was removed"));
    }

    #[test]
    fn a_list_that_cannot_be_read_is_given_up_only_on_purpose() {
        let here = here("reset");
        let run = |words: &[&str]| keep_out(&args(words), &here);
        run(&["add", "../clients/acme"]).unwrap();
        let said = run(&["reset"]).unwrap();
        assert!(said.contains("Nothing was changed"), "{said}");
        std::fs::write(here.crag_home.join("privacy.toml"), "").unwrap();
        for words in [&[][..], &["add"], &["reset"]] {
            let why = run(words).unwrap_err().to_string();
            assert!(why.contains("its last line is missing"), "{why}");
            assert!(why.contains("crag keep-out reset"), "{why}");
        }
        assert!(here.why(&here.folder).is_none() && keep::load(&here.crag_home).runs().is_err());
        let said = run(&["reset", "--yes"]).unwrap();
        assert!(
            said.starts_with("crag starts over without any rule."),
            "{said}"
        );
        assert!(run(&[]).unwrap().starts_with("No folder"));
    }

    #[test]
    fn status_says_what_is_recorded_and_what_is_left_alone() {
        let here = here("status");
        let said = || status(&here.crag_home, &here.folder, None);
        assert_eq!(
            said(),
            "recording on\nkept out  no folder on the list\n          a repository with \
             .crag/keep-out is shown here when you are in it\n"
        );
        let broken = status(&here.crag_home, &here.folder, Some("nobody is at home"));
        assert!(
            broken.starts_with("recording nothing: nobody is at home\n"),
            "{broken}"
        );
        keep_out(&args(&["add", "../clients/acme"]), &here).unwrap();
        assert!(said().starts_with("recording on\n"), "{}", said());
        keep_out(&args(&["add"]), &here).unwrap();
        let lines: Vec<String> = said().lines().map(String::from).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], "recording on, but not in the folder you are in");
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
        assert!(
            broken.contains("privacy.toml cannot be read: line 1 "),
            "{broken}"
        );
        assert!(keep_out(&[], &here).is_err());
    }
}
