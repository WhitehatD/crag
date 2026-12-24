//! Which files of a project are its pages: the Markdown that people and agents keep
//! there, whatever tool wrote it, and what an agent keeps for the project elsewhere.
//!
//! What a tool puts in front of its agent by itself (`AGENTS.md`, `CLAUDE.md`) is no
//! page: the agent has read it. Neither is what only points to pages, what a program or
//! somebody else wrote, and what nobody would look anything up in.

use super::ignored::Ignored;
use crate::keep;
use crate::read::git;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// A file that may be a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct File {
    pub(super) at: PathBuf,
    /// Under the top of the project, or whole where it lies elsewhere.
    pub(super) path: String,
    /// What it is called for the finder: its path under the folder its tool keeps pages in.
    pub(super) name: String,
    pub(super) size: u64,
    /// When the file was last written, in microseconds.
    pub(super) written: u64,
}

/// A page is no larger than this many bytes. Reading one takes a quarter of a second of
/// a processor for each thousand.
pub const LARGEST: u64 = 100 << 10;

/// More files than this are not looked at in one project.
const MOST_FILES: usize = 20_000;

/// A folder without git is searched so many folders deep, and has no pages when there is
/// more in it than so many files and folders: that is no project, but where a computer
/// puts things. A folder for temporary files can have a hundred thousand.
const DEEPEST: usize = 12;
const MOST_ENTRIES: usize = if cfg!(test) { 300 } else { 20_000 };

/// How the files end that hold Markdown.
const ENDINGS: [&str; 4] = ["md", "mdc", "mdx", "markdown"];

/// Files that are no pages when their name is written in capitals, as `docs/agents.md` is
/// not: what an agent is given anyway, what only points to pages, and what most projects
/// have and nobody looks anything up in.
const IN_CAPITALS: [&str; 15] = [
    "AGENTS", "CLAUDE", "GEMINI", "QWEN", "WARP", "MEMORY", "SUMMARY", "TOC", "COPYING", "NOTICE",
    "NOTICES", "PATENTS", "CHANGES", "HISTORY", "RELEASES",
];

/// The same however they are written, in small letters and with `_` for a hyphen.
const NO_PAGES: [&str; 11] = [
    "copilot_instructions",
    "memory_summary",
    "raw_memories",
    "third_party_notices",
    "thirdpartynotices",
    "code_of_conduct",
    "changelog",
    "release_notes",
    "pull_request_template",
    "issue_template",
    "bug_report",
];

/// Folders with what others wrote, or a program did.
const NOT_OURS: [&str; 18] = [
    "node_modules",
    "bower_components",
    "vendor",
    "vendored",
    "third_party",
    "third-party",
    "thirdparty",
    "site-packages",
    "venv",
    ".venv",
    "pods",
    "carthage",
    "__pycache__",
    "testdata",
    "fixtures",
    "__fixtures__",
    "__snapshots__",
    "issue_template",
];

/// Where a program puts what it makes. git knows of it, so this is for a folder without.
const MADE: [&str; 5] = ["target", "dist", "build", "out", "coverage"];

/// What a tool's own folder holds beside pages: things it offers its agent by itself, and
/// what it writes down of its work.
const OFFERED: [&str; 12] = [
    "skills",
    "agents",
    "commands",
    "prompts",
    "plugins",
    "hooks",
    "workflows",
    "worktrees",
    "sessions",
    "chats",
    "cache",
    "tmp",
];

/// In the folder an agent keeps for a project: what it has put away, or has not sorted
/// yet.
const PUT_AWAY: [&str; 5] = ["sessions", "archive", "skills", "_inbox", ".inbox"];

/// Whether what lies at `path`, with slashes and under the top of its project, can be a
/// page by its name.
pub(super) fn is_page(path: &str) -> bool {
    let (above, file) = path.rsplit_once('/').unwrap_or(("", path));
    let Some((name, end)) = file.rsplit_once('.') else {
        return false;
    };
    // `AGENTS.override.md` is one as well.
    let first = name.split('.').next().unwrap_or(name);
    let small = name.to_lowercase().replace('-', "_");
    if !ENDINGS.contains(&end.to_lowercase().as_str())
        || IN_CAPITALS.contains(&first)
        || NO_PAGES.contains(&small.as_str())
        || small.starts_with("license")
        || small.starts_with("licence")
    {
        return false;
    }
    let above = above.to_lowercase();
    let folders: Vec<&str> = above.split('/').collect();
    let of_a_tool = folders.iter().position(|folder| folder.starts_with('.'));
    let inside = of_a_tool.map_or(&[][..], |at| &folders[at..]);
    !folders.iter().any(|folder| NOT_OURS.contains(folder))
        && !inside.iter().any(|folder| OFFERED.contains(folder))
}

/// Whether a file says something of its own: more than a line or two, not only where
/// other pages are, and not written by a program.
pub(super) fn says_something(text: &str) -> bool {
    const LEAST: usize = 40;
    let head: String = text.chars().take(1000).collect::<String>().to_lowercase();
    let by_a_program = [
        "@generated",
        "auto-generated",
        "autogenerated",
        "automatically generated",
    ];
    if by_a_program.iter().any(|said| head.contains(said))
        || (head.contains("generated") && head.contains("do not edit"))
    {
        return false;
    }
    let body = crag_find::pages::Text::of(text).body;
    let (mut lines, mut links, mut said) = (0, 0, 0);
    for line in body.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        lines += 1;
        said += line.chars().filter(|c| c.is_alphanumeric()).count();
        let point = line.starts_with(['-', '*', '+', '|']) || line.starts_with(char::is_numeric);
        links += usize::from(point && line.contains("]("));
    }
    said >= LEAST && !(links >= 3 && links * 3 > lines * 2)
}

/// The day a page itself says it was last changed, in seconds.
pub(super) fn own_date(text: &str) -> Option<u64> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let head = lines.take(60).take_while(|line| line.trim_end() != "---");
    let said = head.filter_map(|line| {
        let (name, value) = line.split_once(':')?;
        let is_date = matches!(
            name.trim().to_lowercase().as_str(),
            "modified" | "updated" | "updated_at" | "last_updated" | "last-updated" | "lastmod"
        );
        let value = value.trim().trim_matches(['"', '\'']);
        is_date.then(|| seconds(value)).flatten()
    });
    said.max()
}

/// `2026-10-02`, or the same with a time behind it, in seconds. Another form is none.
fn seconds(date: &str) -> Option<u64> {
    let day = date.get(..10)?;
    let time = date.get(11..19).filter(|t| {
        t.bytes().enumerate().all(|(i, b)| match i {
            2 | 5 => b == b':',
            _ => b.is_ascii_digit(),
        })
    });
    let is_day = day.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    let whole = format!("{day}T{}", time.unwrap_or("00:00:00"));
    let at = crate::clock::unix_seconds(&whole).filter(|_| is_day)?;
    u64::try_from(at).ok()
}

/// Where a project's pages are looked for.
pub(super) struct Where<'a> {
    pub(super) top: &'a Path,
    /// The folders agents keep for this project outside it.
    pub(super) outside: &'a [PathBuf],
    /// The folders in a project that tools keep pages in, with slashes.
    pub(super) rules: &'a [&'a str],
}

/// The files of a project that may be pages, each once, in order of path. git says which
/// they are where it can, so that what it ignores is left out.
pub(super) fn files(at: &Where, may: &keep::Places) -> Vec<File> {
    let mut paths = listed(at.top).unwrap_or_else(|| walked(at.top, at.rules, false));
    paths.sort_unstable();
    paths.dedup();
    paths.truncate(MOST_FILES);
    let mut out = Vec::new();
    for path in paths.into_iter().filter(|path| is_page(path)) {
        let name = name_of(&path, at.rules).to_string();
        out.extend(file(at.top.join(&path), path, name));
    }
    for folder in at.outside {
        // It can be in the project itself.
        if folder.starts_with(at.top) || crate::pages::is_far(folder) {
            continue;
        }
        let mut paths = walked(folder, &[], true);
        paths.sort_unstable();
        for name in paths.into_iter().filter(|path| is_page(path)) {
            let whole = folder.join(&name);
            out.extend(file(whole.clone(), crate::paths::slash(&whole), name));
        }
    }
    out.retain(|f| f.at.parent().is_some_and(|folder| may.may(folder)));
    out
}

/// None for what is no file of its own, as a link is, and for a very large one.
fn file(at: PathBuf, path: String, name: String) -> Option<File> {
    let meta = std::fs::symlink_metadata(&at).ok()?;
    let is_one = meta.is_file() && meta.len() <= LARGEST;
    is_one.then(|| File {
        size: meta.len(),
        written: written(&meta),
        at,
        path,
        name,
    })
}

/// When a file was last written, in microseconds; 0 where nobody knows.
pub(super) fn written(meta: &std::fs::Metadata) -> u64 {
    let at = meta.modified().ok();
    let at = at.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    at.map_or(0, |at| at.as_micros() as u64)
}

/// `path` under the folder its tool keeps pages in, or as it is.
fn name_of<'a>(path: &'a str, rules: &[&str]) -> &'a str {
    let under = |folder: &str| path.strip_prefix(folder)?.strip_prefix('/');
    let of_a_tool = rules.iter().find_map(|folder| under(folder));
    let name = of_a_tool.or_else(|| ["docs", "doc"].into_iter().find_map(under));
    name.filter(|name| !name.is_empty()).unwrap_or(path)
}

/// What git is asked for: every file that ends so, in small letters or large.
fn ending_so() -> impl Iterator<Item = String> {
    ENDINGS.iter().map(|end| format!(":(icase)*.{end}"))
}

/// Asks git something about the Markdown in `top`: what it prints, or None where it
/// cannot say.
fn asked(top: &Path, args: &[&str]) -> Option<String> {
    let of: Vec<String> = ending_so().collect();
    let mut all = vec!["-c", "core.quotepath=off"];
    all.extend(args);
    all.push("--");
    all.extend(of.iter().map(String::as_str));
    git::stdout(&all, top)
}

/// The Markdown git keeps in `top` and what it does not keep yet and does not ignore.
fn listed(top: &Path) -> Option<Vec<String>> {
    crate::read::gitdir::discover(top)?;
    // What is new is looked for in every folder, which can take longer than git is given.
    let all = asked(top, &["ls-files", "-z", "-co", "--exclude-standard"])
        .or_else(|| asked(top, &["ls-files", "-z"]))?;
    let some = all.split('\0').filter(|path| !path.is_empty());
    Some(some.map(str::to_string).collect())
}

/// The Markdown below `top` as the disk has it, without what a `.gitignore` leaves out,
/// other repositories, links, and what a program makes. A folder whose name begins with a
/// dot is gone into only on the way to one of `rules`, or `whole` in a folder that holds
/// nothing but pages.
fn walked(top: &Path, rules: &[&str], whole: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut left = MOST_ENTRIES;
    let mut folders = vec![(String::new(), Ignored::default(), 0)];
    while let Some((base, ignored, deep)) = folders.pop() {
        let here = top.join(&base);
        let ignored = match crate::files::small_text(&here.join(".gitignore")) {
            Some(text) => ignored.with(&base, &text),
            None => ignored,
        };
        for entry in std::fs::read_dir(&here).into_iter().flatten().flatten() {
            let Some(rest) = left.checked_sub(1) else {
                return Vec::new();
            };
            left = rest;
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            let path = format!("{base}{name}");
            if kind.is_file() {
                if !ignored.has(&path, false) {
                    out.push(path);
                }
                continue;
            }
            let small = name.to_lowercase();
            let small = small.as_str();
            let leads = |rule: &&str| {
                let below = rule.strip_prefix(path.as_str());
                let above = path.strip_prefix(*rule);
                let ends = |rest: &str| rest.is_empty() || rest.starts_with('/');
                below.is_some_and(ends) || above.is_some_and(ends)
            };
            let is_out = match whole {
                true => PUT_AWAY.contains(&small),
                false => {
                    (small.starts_with('.') && !rules.iter().any(leads))
                        || NOT_OURS.contains(&small)
                        || MADE.contains(&small)
                }
            };
            if !kind.is_dir()
                || is_out
                || deep == DEEPEST
                || ignored.has(&path, true)
                || entry.path().join(".git").exists()
            {
                continue;
            }
            folders.push((format!("{path}/"), ignored.clone(), deep + 1));
        }
    }
    out
}

/// When what each of these files says last changed, in seconds, as far as git knows: the
/// time of the last commit that touched it. A file that is not as it was committed is not
/// among them.
pub(super) fn committed(top: &Path, paths: &HashSet<&str>) -> HashMap<String, u64> {
    let mut out = HashMap::new();
    if paths.is_empty() || crate::read::gitdir::discover(top).is_none() {
        return out;
    }
    let differ = [
        "diff",
        "--name-only",
        "--relative",
        "--ignore-submodules=dirty",
        "-z",
        "HEAD",
    ];
    let Some(differ) = asked(top, &differ) else {
        return out;
    };
    let differ: HashSet<&str> = differ.split('\0').collect();
    let log = [
        "log",
        "--format=%x01%ct",
        "--name-only",
        "--no-renames",
        "--relative",
    ];
    let Some(log) = asked(top, &log) else {
        return out;
    };
    let mut at = 0;
    for line in log.lines() {
        if let Some(time) = line.strip_prefix('\u{1}') {
            at = time.trim().parse().unwrap_or(0);
        } else if at > 0
            && paths.contains(line)
            && !differ.contains(line)
            && !out.contains_key(line)
        {
            out.insert(line.to_string(), at);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_told_by_its_name() {
        for page in [
            "docs/ports.md",
            "README.md",
            "crates/x/README.md",
            "notes/a b.MD",
            ".cursor/rules/ops/hold.mdc",
            ".kiro/steering/tech.md",
            ".claude/rules/api.md",
            ".github/instructions/api.instructions.md",
            "docs/agents/how.md",
            "docs/history.md",
            "docs/agents.md",
        ] {
            assert!(is_page(page), "{page}");
        }
        for none in [
            "docs/ports.txt",
            "AGENTS.md",
            "sub/CLAUDE.md",
            "CLAUDE.local.md",
            ".github/copilot-instructions.md",
            "MEMORY.md",
            "LICENSE.md",
            "licence-apache.md",
            "CHANGELOG.md",
            "node_modules/x/README.md",
            "web/vendor/x/guide.md",
            ".claude/skills/deploy/SKILL.md",
            ".claude/agents/reviewer.md",
            ".github/ISSUE_TEMPLATE/bug.md",
            "md",
            "",
        ] {
            assert!(!is_page(none), "{none}");
        }
    }

    #[test]
    fn a_page_says_something_of_its_own() {
        assert!(says_something(
            "# Hold\n\nA seat is held for ten minutes while the passenger pays with a card.\n"
        ));
        for none in [
            "",
            "# Only a title\n",
            "# tidegate\n\nSee AGENTS.md.\n",
            "# Index\n\n- [Hold](hold.md): how long a seat is held\n- [Pay](pay.md): cards\n- [Gate](g.md): who opens it\n",
            "<!-- @generated by a tool -->\n# API\n\nEverything the server answers, and with what, in a list.\n",
            "# API\n\nThis file is generated. Do not edit it by hand: the next build writes it anew.\n",
        ] {
            assert!(!says_something(none), "{none:?}");
        }
    }

    #[test]
    fn a_page_can_say_when_it_changed() {
        let day = |s: &str| own_date(&format!("---\nname: x\n{s}\n---\ntext\n"));
        assert_eq!(day("modified: 1970-01-02"), Some(86_400));
        assert_eq!(day("updated: \"1970-01-02T00:01:00Z\""), Some(86_460));
        assert_eq!(day("date: 1970-01-02"), None, "that is when it was written");
        assert_eq!(day("modified: yesterday"), None);
        assert_eq!(day("modified: 1970-01-0é"), None);
        assert_eq!(own_date("modified: 1970-01-02\n"), None);
    }

    #[test]
    fn a_name_is_what_stands_under_the_folder_of_the_tool() {
        let rules = [".cursor/rules", ".kiro/steering"];
        assert_eq!(
            name_of(".cursor/rules/ops/hold.mdc", &rules),
            "ops/hold.mdc"
        );
        assert_eq!(name_of("docs/ops/hold.md", &rules), "ops/hold.md");
        assert_eq!(name_of("docsy/hold.md", &rules), "docsy/hold.md");
        assert_eq!(name_of("README.md", &rules), "README.md");
    }
}
