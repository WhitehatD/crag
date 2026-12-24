//! Folders that are left alone, found by where a session stands and by what a
//! moment says.
//!
//! A folder has many names: either slash, any letter case, a link that leads to
//! it, `~`, the way Git Bash or Cursor writes a drive, `a/` before it in a
//! difference git shows. All of them are worked out here, once. Every path is
//! compared as its [`key`]. Letter case never tells two folders apart, also not on
//! Linux: that can leave one folder too many alone, and never one too few.
//!
//! What a command reads through a variable, a script or an alias cannot be seen
//! in its words. That is the limit of this, and `crag keep-out` says so.

use super::{hash, Rules, Said, Why, MARKER};
use crate::observe::TEXT_CAP;
use crate::paths::without_slash;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most folders and names one look asks the disk about. A hook runs after every
/// call, and what is kept of an output names fewer. A moment that needs more is
/// left alone ([`Why::TooMany`]): what was not looked at cannot be allowed.
const ASKED: usize = if cfg!(test) { 2000 } else { 8000 };

/// And the longest a hook goes on asking where no folder was named to crag. An agent
/// waits for it, and only a [`MARKER`] could still be found.
const ASKING: Duration = Duration::from_millis(500);

/// The longest word that is taken for a path.
const LONGEST_PATH: usize = 1024;

/// The most folders the words of one command are read from.
const MOST_BASES: usize = 16;

/// The most words one word with braces in it stands for. One with more is taken as
/// if anything could be there.
const MOST_BRACES: usize = 64;

/// How many words before a slash can belong to the name of a folder.
const WORDS_IN_A_NAME: usize = 5;

/// Commands and flags after which a folder is named that later words start from.
const GOES_TO: [&str; 11] = [
    "cd",
    "pushd",
    "chdir",
    "sl",
    "set-location",
    "-c",
    "--cwd",
    "--directory",
    "--prefix",
    "--git-dir",
    "--work-tree",
];

/// What git writes before a name in a difference, by which side it shows.
const SIDES: [&str; 6] = ["a/", "b/", "i/", "w/", "c/", "o/"];

/// A path as text, the way it is compared here.
pub(super) fn text_of(path: &Path) -> String {
    slashed(&path.to_string_lossy())
}

/// `text` with forward slashes, no two in a row. A share of another computer
/// keeps the two it begins with. What is written before a drive is gone: the `\\?\`
/// of Windows, and the slash of an address (`/c:/work`, which Cursor also sends).
fn slashed(text: &str) -> String {
    let whole = text
        .strip_prefix(r"\\?")
        .or_else(|| text.strip_prefix("//?"));
    if let Some(path) = whole.and_then(|rest| rest.strip_prefix(['\\', '/'])) {
        let is_share = |head: &str| head.replace('/', "").eq_ignore_ascii_case("unc");
        return match slashed(path).split_at_checked(4) {
            Some((head, share)) if head.ends_with('/') && is_share(head) => format!("//{share}"),
            _ => slashed(path),
        };
    }
    let is_share = text.starts_with(r"\\") || text.starts_with("//");
    let mut out = String::with_capacity(text.len() + 1);
    for c in text.chars() {
        let c = if c == '\\' { '/' } else { c };
        if c != '/' || !out.ends_with('/') {
            out.push(c);
        }
    }
    if is_share {
        out.insert(0, '/');
    }
    match without_slash(&out) {
        path if path.len() < out.len() => path.into(),
        _ => out,
    }
}

/// What two paths are compared by.
pub(crate) fn key(path: &str) -> String {
    let path = slashed(path);
    path.trim_end_matches('/').to_lowercase()
}

/// Whether `inner` is the folder `outer` or below it. Both are keys.
pub(crate) fn under(outer: &str, inner: &str) -> bool {
    let rest = inner.strip_prefix(outer);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn is_share(path: &str) -> bool {
    path.starts_with("//")
}

/// The part of a path that `..` does not leave: `d:/`, `/`, `//`.
fn root_of(path: &str) -> &str {
    match path.as_bytes() {
        [b'/', b'/', ..] => &path[..2],
        [b'/', ..] => &path[..1],
        [drive, b':', b'/', ..] if drive.is_ascii_alphabetic() => &path[..3],
        [drive, b':'] if drive.is_ascii_alphabetic() => path,
        _ => "",
    }
}

/// Where `path` leads from the folder `base`, with `.` and `..` worked out.
/// Nothing on the disk is asked.
pub(super) fn joined(base: &str, path: &str) -> String {
    let whole = match root_of(path) {
        // `//name` would be another computer.
        "" if base == "/" => format!("/{path}"),
        "" => format!("{base}/{path}"),
        _ => path.to_string(),
    };
    let root = root_of(&whole);
    let mut parts: Vec<&str> = Vec::new();
    for part in whole[root.len()..].split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    let slash = if root.ends_with(':') { "/" } else { "" };
    format!("{root}{slash}{}", parts.join("/"))
}

/// The ways a shell names the home folder.
const HOMES: [&str; 7] = [
    "~",
    "$home",
    "${home}",
    "$userprofile",
    "%userprofile%",
    "$env:userprofile",
    "$env:home",
];

/// The ways a shell on Windows that is not Windows' own names a drive, before the
/// letter.
const DRIVES: [&str; 3] = ["/mnt/", "/cygdrive/", "/"];

/// A folder in every way a text can name it from anywhere.
pub(super) struct Spelled {
    path: String,
    key: String,
    ways: Vec<String>,
}

impl Spelled {
    pub(super) fn new(path: &str, home: &str) -> Spelled {
        let key = key(path);
        let mut ways = vec![key.clone()];
        let home = self::key(home);
        if !home.is_empty() && under(&home, &key) {
            let rest = &key[home.len()..];
            ways.extend(HOMES.map(|home| format!("{home}{rest}")));
        }
        if let Some((drive, rest)) = key.split_once(':').filter(|(drive, _)| drive.len() == 1) {
            ways.extend(DRIVES.map(|before| format!("{before}{drive}{rest}")));
        }
        // In the middle of a text no two slashes are left in a row ([`slashed`]).
        if is_share(&key) {
            ways.push(key[1..].into());
        }
        Spelled {
            path: path.into(),
            key,
            ways,
        }
    }
}

/// How a name has to stand in a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// Anywhere a word can.
    Free,
    /// Before a slash: something below it is named.
    Before,
    /// Before a slash and in a difference git shows, after one of [`SIDES`].
    InDifference,
}

/// Whether `text` has `name` in it as a whole: `acme` is not in `acme-2` or in
/// `big/acme`.
fn names(text: &str, name: &str, stands: Stands) -> bool {
    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    // `file:///d:/acme` has a slash before the drive.
    let has_drive = root_of(name).contains(':');
    let is_free =
        |before: &str| !before.ends_with(|c| is_part(c) || c == '.' || (c == '/' && !has_drive));
    let is_relative = !name.starts_with(['/', '~', '$', '%']) && !has_drive;
    let inside = stands != Stands::Free;
    text.match_indices(name).any(|(at, _)| {
        let mut before = &text[..at];
        while let Some(rest) = before.strip_suffix("./") {
            if rest.ends_with('.') {
                break;
            }
            before = rest;
        }
        let side = SIDES.iter().find_map(|side| before.strip_suffix(side));
        let in_difference = is_relative && side.is_some_and(is_free);
        let begins = in_difference || (stands != Stands::InDifference && is_free(before));
        let mut after = text[at + name.len()..].chars();
        let ends = match after.next() {
            Some('/') => true,
            _ if inside => false,
            Some('.') => !after.next().is_some_and(is_part),
            Some(c) => !is_part(c),
            None => true,
        };
        begins && ends
    })
}

/// Whether the folder with the parts `folder` is one a pattern with the parts
/// `pattern` leads into.
fn leads_into(pattern: &[&str], folder: &[&str]) -> bool {
    match (pattern, folder) {
        (["**", ..], _) | (_, []) => true,
        ([], _) => false,
        ([p, pattern @ ..], [f, folder @ ..]) => fits(p, f) && leads_into(pattern, folder),
    }
}

/// Whether a word can stand for other names than its own.
fn is_pattern(word: &str) -> bool {
    word.contains(['*', '?', '['])
}

/// One place of a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    /// `*`: any number of characters.
    Many,
    One(Which),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Which {
    Any,
    Is(char),
    /// `[a-c]`, or `[!a-c]` for every other one.
    In {
        spans: Vec<(char, char)>,
        but: bool,
    },
}

impl Which {
    fn is(&self, c: char) -> bool {
        match self {
            Which::Any => true,
            Which::Is(it) => *it == c,
            Which::In { spans, but } => {
                spans.iter().any(|(from, to)| (*from..=*to).contains(&c)) != *but
            }
        }
    }
}

fn pieces(pattern: &str) -> Vec<Piece> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(c) = chars.get(at) {
        at += 1;
        out.push(match c {
            '*' => Piece::Many,
            '?' => Piece::One(Which::Any),
            '[' => {
                let but = matches!(chars.get(at), Some('!' | '^'));
                let from = at + usize::from(but);
                // A `]` that comes first is one of the characters, and `[:alpha:]` is a
                // class with a name.
                let ends = |at: &usize| chars[*at] == ']' && chars[at - 1] != ':';
                let Some(to) = (from + 1..chars.len()).find(ends) else {
                    out.push(Piece::One(Which::Is('[')));
                    continue;
                };
                at = to + 1;
                Piece::One(class(&chars[from..to], but))
            }
            c => Piece::One(Which::Is(*c)),
        });
    }
    out
}

/// What is between the brackets of a pattern. A class with a name, like
/// `[:alpha:]`, is taken for any character.
fn class(inside: &[char], but: bool) -> Which {
    if inside.contains(&':') {
        return Which::Any;
    }
    let mut spans = Vec::new();
    let mut at = 0;
    while at < inside.len() {
        match inside.get(at..at + 3) {
            Some([from, '-', to]) => {
                spans.push((*from, *to));
                at += 3;
            }
            _ => {
                spans.push((inside[at], inside[at]));
                at += 1;
            }
        }
    }
    Which::In { spans, but }
}

/// Whether a name fits a pattern. Only the last `*` is tried again, so a long
/// pattern out of some file cannot hold a hook up.
fn fits(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pieces(pattern), name.chars().collect::<Vec<char>>());
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(Piece::Many) => {
                star = Some((p, n));
                p += 1;
            }
            Some(Piece::One(which)) if which.is(name[n]) => (p, n) = (p + 1, n + 1),
            _ => match star {
                Some((at, from)) => {
                    star = Some((at, from + 1));
                    (p, n) = (at + 1, from + 1);
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|piece| *piece == Piece::Many)
}

/// The words of a text, without the marks around them. What follows a path after
/// a colon, like the line `grep` found something on, is cut off, and is a word of
/// its own when it has a slash in it: `git show HEAD:docs/a.md`. Agents write `@`
/// before a file that a person points them to.
fn words(text: &str) -> impl Iterator<Item = &str> {
    let ends = |c: char| c.is_whitespace() || "\"'`<>|;&(),[]{}=@".contains(c);
    text.split(ends).flat_map(|word| {
        let mut parts = Vec::new();
        let mut rest = Some(word);
        while let Some(word) = rest.take() {
            let word = without_slash(word);
            let from = root_of(word).len();
            let colon = word[from..].find(':').map(|at| from + at);
            let first = colon.map_or(word, |at| &word[..at]);
            let first = match first.ends_with("..") {
                true => first,
                false => first.trim_end_matches(['.', '!', '?']),
            };
            // What comes after these is an address of the web.
            let is_web = ["http", "https"]
                .iter()
                .any(|web| first.eq_ignore_ascii_case(web));
            rest = colon.map(|at| &word[at + 1..]);
            rest = rest.filter(|rest| !is_web && rest.contains('/') && parts.len() < 8);
            if !first.is_empty() && first.len() <= LONGEST_PATH {
                parts.push(first);
            }
        }
        parts
    })
}

/// The words of a command the way a shell reads them, each with whether a part of
/// it was in quotes: `~/"My Taxes"/a.csv`, `../My\ Site/a.txt`. A backslash before
/// anything else stays, since on Windows it is a part of a path.
fn shell_words(command: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let (mut word, mut was_quoted) = (String::new(), false);
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                was_quoted = true;
            }
            (Some('"'), '\\') if next == Some('"') => word.extend(chars.next()),
            (None, '\\') if next.is_some_and(|n| " \t'\"()&;|<>$*?[]{}`!#".contains(n)) => {
                word.extend(chars.next());
                was_quoted = true;
            }
            (Some(_), c) => word.push(c),
            (None, c) if c.is_whitespace() || ";|&()<>=,`".contains(c) && !in_braces(&word) => {
                out.push((std::mem::take(&mut word), std::mem::take(&mut was_quoted)));
            }
            (None, c) => word.push(c),
        }
    }
    out.push((word, was_quoted));
    out.retain(|(word, _)| !word.is_empty() && word.len() <= LONGEST_PATH);
    out
}

/// A command in two parts: what the shell reads, and the lines it only hands on, a
/// here-document or a here-string of PowerShell. No shell puts names in the place of a
/// pattern there, and in the lines of a program `/**` begins a comment. `is_cut` says
/// that the end of the command is missing, so the end of the lines can be too.
fn handed_on(command: &str, is_cut: bool) -> (String, String) {
    let (mut read, mut handed) = (String::new(), String::new());
    let mut lines = command.split_inclusive('\n');
    while let Some(line) = lines.next() {
        read += line;
        for end in ends_after(line) {
            let there = lines.clone().position(|line| end.is(line));
            // `a << b` is no here-document, and has no such line.
            let Some(n) = there.or(is_cut.then_some(usize::MAX)) else {
                continue;
            };
            handed.extend(lines.by_ref().take(n));
            read.extend(lines.next());
        }
    }
    (read, handed)
}

/// The line that ends what a command hands on.
enum End {
    /// `EOF` alone, and after `<<-` with tabs before it.
    Word { word: String, tabs: bool },
    /// `'@` or `"@`, which more of the command can follow.
    Mark(&'static str),
}

impl End {
    fn is(&self, line: &str) -> bool {
        match self {
            End::Word { word, tabs } => {
                let line = line.trim_end_matches(['\n', '\r']);
                match tabs {
                    true => line.trim_start_matches('\t') == word,
                    false => line == word,
                }
            }
            End::Mark(mark) => line.starts_with(mark),
        }
    }
}

/// How the lines end that begin after this one, in the order they come.
fn ends_after(line: &str) -> Vec<End> {
    let mut ends = Vec::new();
    // `<<<` hands on a word of the same line.
    let line = line.replace("<<<", " ");
    for part in line.split("<<").skip(1) {
        let tabs = part.starts_with('-');
        let word = part[usize::from(tabs)..].trim_start_matches([' ', '\t']);
        let word = word.trim_start_matches(['\'', '"', '\\']);
        let in_it = |c: &char| c.is_alphanumeric() || "_-.".contains(*c);
        let word: String = word.chars().take_while(in_it).collect();
        if !word.is_empty() {
            ends.push(End::Word { word, tabs });
        }
    }
    let line = line.trim_end();
    ends.extend(line.ends_with("@'").then_some(End::Mark("'@")));
    ends.extend(line.ends_with("@\"").then_some(End::Mark("\"@")));
    ends
}

/// Whether a word that is being read has a brace open.
fn in_braces(word: &str) -> bool {
    word.matches('{').count() > word.matches('}').count()
}

/// The words that a word with braces stands for: `{beta,acme}/x` for two.
/// `{1..9}` is taken as if anything could be there.
fn braces(word: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut left = vec![word.to_string()];
    while let Some(word) = left.pop() {
        let Some((from, to, parts)) = first_braces(&word) else {
            out.push(word);
            continue;
        };
        let (before, after) = (&word[..from], &word[to + 1..]);
        if parts.is_empty() || out.len() + left.len() + parts.len() > MOST_BRACES {
            left.push(format!("{before}*{after}"));
        } else {
            left.extend(parts.iter().map(|part| format!("{before}{part}{after}")));
        }
    }
    out
}

/// The first braces of a word that stand for something, from where to where, and
/// what is between their commas. Nothing between them for `{1..9}`.
fn first_braces(word: &str) -> Option<(usize, usize, Vec<String>)> {
    for (from, _) in word.match_indices('{') {
        // `${HOME}` is a variable.
        if word[..from].ends_with('$') {
            continue;
        }
        let (mut depth, mut commas) = (0usize, Vec::new());
        for (at, c) in word[from..].char_indices().map(|(at, c)| (from + at, c)) {
            match c {
                '{' => depth += 1,
                ',' if depth == 1 => commas.push(at),
                '}' if depth == 1 => {
                    let inside = &word[from + 1..at];
                    if commas.is_empty() && !inside.contains("..") {
                        break;
                    }
                    if commas.is_empty() {
                        return Some((from, at, Vec::new()));
                    }
                    let starts = std::iter::once(from).chain(commas.iter().copied());
                    let ends = commas.iter().copied().chain([at]);
                    let parts = starts.zip(ends).map(|(a, b)| word[a + 1..b].to_string());
                    return Some((from, at, parts.collect()));
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
    }
    None
}

/// What is between quotes in a command. A path with a space in it is.
fn quoted(command: &str) -> impl Iterator<Item = &str> {
    ['"', '\'']
        .into_iter()
        .flat_map(|quote| command.split(quote).skip(1).step_by(2))
        .filter(|part| part.contains(' ') && part.len() <= LONGEST_PATH)
}

/// `text` without what colours it in a terminal. `grep` puts that right before the
/// name of a file.
fn uncoloured(text: &str) -> String {
    let mut parts = text.split('\u{1b}');
    let mut out = String::from(parts.next().unwrap_or_default());
    for part in parts {
        let ends = part.find(|c: char| c.is_ascii_alphabetic());
        let rest = ends.filter(|_| part.starts_with('['));
        out += rest.map_or(part, |at| &part[at + 1..]);
    }
    out
}

/// `text` as it is looked through: without what colours it, and behind it the paths
/// in it that are not written as they are. Those are addresses of files, with `%20`
/// for a space, and names in which git writes the bytes of a letter as numbers
/// (`"a/caf\303\251/x"`).
fn readable(text: &str) -> String {
    let mut out = uncoloured(text);
    let mut more = Vec::new();
    let ends = |c: char| c.is_whitespace() || "\"'`<>|)]}".contains(c);
    for (at, _) in out.match_indices("://") {
        let scheme = at.checked_sub(4).and_then(|from| out.get(from..at));
        if !scheme.is_some_and(|scheme| scheme.eq_ignore_ascii_case("file")) {
            continue;
        }
        let uri = &out[at - 4..];
        more.extend(path_of_uri(&uri[..uri.find(ends).unwrap_or(uri.len())]));
    }
    for line in out.lines().filter(|line| line.contains('\\')) {
        more.extend(unescaped(line));
    }
    for more in more {
        out.push('\n');
        out += &more;
    }
    out
}

/// The path a `file://` address names. One with the name of a computer in it names
/// a share.
fn path_of_uri(uri: &str) -> Option<String> {
    let (scheme, rest) = uri.split_at_checked(7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let path = decoded(rest);
    let host = path.split(['/', '\\']).next().unwrap_or_default();
    // `file://D:/work` is wrong, and means the drive.
    let is_here = host.is_empty() || host.eq_ignore_ascii_case("localhost") || host.contains(':');
    let path = match is_here {
        true if host.contains(':') => path,
        true => path[host.len()..].to_string(),
        false => format!("//{path}"),
    };
    let path = slashed(&path);
    (!path.is_empty()).then_some(path)
}

/// The folder a `file://` address names, as an agent gives it for where it works.
pub fn folder_of_uri(uri: &str) -> Option<PathBuf> {
    path_of_uri(uri).map(PathBuf::from)
}

/// `text` with the character for each `%20`.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, more @ ..] = rest {
        let hex = |b: &[u8]| u8::from_str_radix(std::str::from_utf8(b).ok()?, 16).ok();
        match (first, more.get(..2).and_then(hex)) {
            (b'%', Some(byte)) => {
                bytes.push(byte);
                rest = &more[2..];
            }
            _ => {
                bytes.push(*first);
                rest = more;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A line with the letters git wrote as numbers, `\303\251` for one. `None` when it
/// has none.
fn unescaped(line: &str) -> Option<String> {
    let bytes = line.as_bytes();
    let number = |at: usize| match bytes.get(at..at + 4) {
        Some([b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7']) => {
            Some((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'))
        }
        _ => None,
    };
    let (mut out, mut at, mut found) = (Vec::with_capacity(bytes.len()), 0, false);
    while at < bytes.len() {
        match number(at) {
            Some(byte) => {
                found |= byte >= 0x80;
                out.push(byte);
                at += 4;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    found.then(|| String::from_utf8(out).ok()).flatten()
}

/// The first `n` characters.
fn head(text: &str, n: usize) -> &str {
    text.char_indices()
        .nth(n)
        .map_or(text, |(at, _)| &text[..at])
}

/// How far a [`Look`] goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// Everything: the list, links, markers and worktrees.
    Whole,
    /// The list alone, for the record of what is over. A path in it says nothing
    /// about what is on the disk today; only where a session stood is asked.
    List,
}

/// How a word came to be in a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// A tool was asked for it, so it can be a path without a slash in it.
    Of,
    /// The same, by a shell that puts names in the place of its `**`.
    OfShell,
    /// The same, in lines that a command only hands on to a program.
    OfScript,
    /// It was printed, typed or answered.
    Said,
}

/// Where the relative names of a moment start from.
struct Bases {
    /// Where the session stands and where a command goes to, the last one last.
    here: Vec<String>,
    /// The top of the repository each of those is in. git names files from there.
    tops: Vec<String>,
    /// Every folder above, for a repository that is no more.
    above: Vec<String>,
}

impl Bases {
    fn all(&self) -> impl Iterator<Item = &String> {
        self.here.iter().chain(&self.tops)
    }
}

/// Where moments are, for one moment or for many. A folder on the disk is asked
/// about once.
pub(super) struct Look<'r> {
    rules: &'r Rules,
    reach: Reach,
    /// When the moment was ([`super::Moment::at`]).
    at: Cell<Option<u64>>,
    /// What the folders that were asked about came to, themselves and by what is
    /// above them.
    asked: RefCell<HashMap<PathBuf, Option<Why>>>,
    /// The same by where a path really leads.
    led: RefCell<HashMap<String, Option<Why>>>,
    /// Whether these are folders.
    folders: RefCell<HashMap<String, bool>>,
    /// Where a session's folder really is, when that is elsewhere.
    reals: RefCell<HashMap<String, Option<String>>>,
    /// The top of the repository a folder is in.
    tops: RefCell<HashMap<String, Option<String>>>,
    /// Whether what is asked about is first looked for among the names in its folder.
    lists: bool,
    /// Those names. None of a folder that cannot be listed.
    names: RefCell<HashMap<String, Option<HashSet<String>>>>,
    /// Where the last folder of a path that is there leads ([`Look::real`]).
    ends: RefCell<HashMap<PathBuf, PathBuf>>,
    left: Cell<usize>,
    /// Until when the disk is asked. `None` for as long as it takes.
    until: Cell<Option<Instant>>,
}

impl<'r> Look<'r> {
    pub(super) fn new(rules: &'r Rules, reach: Reach) -> Look<'r> {
        Look {
            rules,
            reach,
            at: Cell::new(None),
            asked: RefCell::default(),
            led: RefCell::default(),
            folders: RefCell::default(),
            reals: RefCell::default(),
            tops: RefCell::default(),
            lists: false,
            names: RefCell::default(),
            ends: RefCell::default(),
            left: Cell::new(ASKED),
            until: Cell::new(None),
        }
    }

    /// The same for the moments of whole sessions. Windows takes long over each question,
    /// and nearly all of them are about names that are not there: every word of a command
    /// can be that of a folder. So each folder is listed once. Elsewhere asking costs less.
    pub(super) fn of_many(rules: &'r Rules, reach: Reach) -> Look<'r> {
        Look {
            lists: cfg!(any(windows, test)),
            ..Look::new(rules, reach)
        }
    }

    /// Whether `path` is known not to be there, by the names in the folder it would be in
    /// or in one above. Where this says nothing the disk has to be asked.
    fn is_gone(&self, path: &str) -> bool {
        if !self.lists || is_share(path) || root_of(path).is_empty() {
            return false;
        }
        let Some((folder, name)) = path[root_of(path).len()..].rsplit_once('/') else {
            let (root, name) = path.split_at(root_of(path).len());
            return !name.is_empty() && self.is_missing(root, name);
        };
        let folder = &path[..root_of(path).len() + folder.len()];
        self.is_gone(folder) || self.is_missing(folder, name)
    }

    /// Whether no name in `folder` can be `name`.
    fn is_missing(&self, folder: &str, name: &str) -> bool {
        // A system can take each of these for a name that is written in another way.
        let is_plain = name.is_ascii()
            && !name.contains(['~', ':'])
            && !name.ends_with(['.', ' '])
            && !name.is_empty();
        if !is_plain {
            return false;
        }
        let mut names = self.names.borrow_mut();
        let there = match names.get(folder) {
            Some(there) => there,
            None => names
                .entry(folder.into())
                .or_insert_with(|| names_in(Path::new(folder))),
        };
        let name = name.to_ascii_lowercase();
        there.as_ref().is_some_and(|there| !there.contains(&name))
    }

    /// Where `path` really is ([`real`]).
    fn real(&self, path: &Path) -> PathBuf {
        let is_there = |folder: &&Path| !self.is_gone(&text_of(folder));
        let there = path.ancestors().find(is_there).unwrap_or(path);
        let missing = path.strip_prefix(there).unwrap_or(Path::new(""));
        if missing.as_os_str().is_empty() {
            return real(path);
        }
        // Many paths end in the same folder.
        let mut ends = self.ends.borrow_mut();
        let end = match ends.get(there) {
            Some(end) => end,
            None => ends.entry(there.into()).or_insert_with(|| real(there)),
        };
        end.join(missing)
    }

    /// Goes on to a moment at `at`.
    pub(super) fn is_at(&self, at: Option<u64>) {
        self.at.set(at);
        self.left.set(ASKED);
        let is_hurried = at.is_none() && !self.rules.name_a_folder();
        self.until.set(is_hurried.then(|| Instant::now() + ASKING));
    }

    /// One more question to the disk. An error once there were too many.
    fn asks(&self) -> Result<(), Why> {
        let left = self.left.get().checked_sub(1).ok_or(Why::TooMany)?;
        self.left.set(left);
        if left % 16 == 0 && self.until.get().is_some_and(|until| until < Instant::now()) {
            self.left.set(0);
        }
        Ok(())
    }

    /// Whether the folder `place`, where a session stands, is left alone.
    pub(super) fn place(&self, place: &Path) -> Result<(), Why> {
        let text = joined("", &self.at_home(&text_of(place)));
        self.on_list(&key(&text))?;
        self.on_disk(&text)
    }

    /// The same for a path that is listed, or was forgotten.
    fn on_list(&self, path: &str) -> Result<(), Why> {
        for folder in &self.rules.spelled {
            if under(&folder.key, path) {
                return Err(Why::Folder(folder.path.clone()));
            }
        }
        let Some(at) = self.at.get().filter(|_| self.rules.has_forgotten()) else {
            return Ok(());
        };
        let mut folder = Some(path);
        while let Some(here) = folder {
            if self.rules.is_forgotten(&hash(here), at) {
                return Err(Why::Forgotten);
            }
            folder = here.rsplit_once('/').map(|(above, _)| above);
        }
        Ok(())
    }

    /// The same by what the disk says: where a link leads, a [`MARKER`] in the
    /// folder or above it, a folder of the list that was moved there, and for a worktree
    /// of git what is true of the checkout it belongs to.
    fn on_disk(&self, path: &str) -> Result<(), Why> {
        if let Some(known) = self.led.borrow().get(path) {
            return known.clone().map_or(Ok(()), Err);
        }
        self.asks()?;
        let found = self.leads(Path::new(path));
        if found != Err(Why::TooMany) {
            let known = found.clone().err();
            self.led.borrow_mut().insert(path.into(), known);
        }
        found
    }

    fn leads(&self, path: &Path) -> Result<(), Why> {
        let real = text_of(&self.real(path));
        if key(&real) != key(&text_of(path)) {
            self.on_list(&key(&real))?;
            self.above(Path::new(&real))?;
        }
        self.above(path)
    }

    fn above(&self, path: &Path) -> Result<(), Why> {
        let mut found = Ok(());
        let mut new = Vec::new();
        for folder in path.ancestors().filter(|f| !f.as_os_str().is_empty()) {
            if let Some(known) = self.asked.borrow().get(folder) {
                found = known.clone().map_or(Ok(()), Err);
                break;
            }
            self.asks()?;
            new.push(folder);
            found = self.at_folder(folder);
            if found.is_err() {
                break;
            }
        }
        if found == Err(Why::TooMany) {
            return found;
        }
        // What is true of a folder is true of those below it.
        let mut asked = self.asked.borrow_mut();
        for folder in new {
            asked.insert(folder.into(), found.clone().err());
        }
        found
    }

    /// What the disk says at one folder, without what is above it.
    fn at_folder(&self, folder: &Path) -> Result<(), Why> {
        if self.is_gone(&text_of(folder)) {
            return Ok(());
        }
        let marker = folder.join(MARKER);
        let is_theirs = || folder.parent().is_none() && !crate::private_file::is_ours(&marker);
        if self.reach == Reach::Whole && marker.symlink_metadata().is_ok() && !is_theirs() {
            return Err(Why::Marked(text_of(&marker)));
        }
        if !self.rules.moved.is_empty() {
            let id = super::id_of(folder);
            if let Some(was) = id.and_then(|id| self.rules.moved.get(&id)) {
                return Err(Why::Folder(was.clone()));
            }
        }
        if !folder.join(".git").is_file() {
            return Ok(());
        }
        let Some(main) = crate::identity::main_worktree(folder) else {
            return Ok(());
        };
        let main = text_of(&main);
        self.on_list(&key(&main))?;
        self.above(Path::new(&main))
    }

    /// Where `place` really is, when it is a link: a folder beside it has another name
    /// from there.
    fn elsewhere(&self, place: &str) -> Option<String> {
        if is_share(place) {
            return None;
        }
        let mut reals = self.reals.borrow_mut();
        let there = reals.entry(place.into()).or_insert_with(|| {
            let there = text_of(&real(Path::new(place)));
            (key(&there) != key(place)).then_some(there)
        });
        there.clone()
    }

    fn is_folder(&self, path: &str) -> Result<bool, Why> {
        if is_share(path) {
            return Ok(false);
        }
        if let Some(known) = self.folders.borrow().get(path) {
            return Ok(*known);
        }
        if self.is_gone(path) {
            return Ok(false);
        }
        self.asks()?;
        let is = Path::new(path).is_dir();
        self.folders.borrow_mut().insert(path.into(), is);
        Ok(is)
    }

    /// The top of the repository `folder` is in.
    fn top_of(&self, folder: &str) -> Option<String> {
        if is_share(folder) {
            return None;
        }
        let mut tops = self.tops.borrow_mut();
        let top = tops.entry(folder.into()).or_insert_with(|| {
            let mut folder = Path::new(folder);
            // `--git-dir` names a folder in it.
            if folder.file_name().is_some_and(|name| name == ".git") {
                folder = folder.parent()?;
            }
            crate::identity::git_toplevel(folder).map(|top| text_of(&top))
        });
        top.clone()
    }

    /// Whether what is said can name a folder of the list at all: the last part of
    /// its name is in it, or something that can stand for it. Most of a record can be
    /// passed over by this.
    fn can_name_one(&self, command: &str, values: &[String], text: &str) -> bool {
        let stands_for_more = |word: &str| is_pattern(word) || word.contains('{');
        let short = |v: &&String| v.len() <= LONGEST_PATH;
        if stands_for_more(command) || values.iter().filter(short).any(|v| stands_for_more(v)) {
            return true;
        }
        let command = command.to_lowercase();
        let text = text.to_lowercase();
        let values: Vec<String> = values.iter().map(|v| v.to_lowercase()).collect();
        self.rules.spelled.iter().any(|folder| {
            let last = folder.key.rsplit('/').next().unwrap_or_default();
            command.contains(last)
                || text.contains(last)
                || values.iter().any(|value| value.contains(last))
        })
    }

    /// Whether what is said names something in a folder that is left alone.
    pub(super) fn words(&self, places: &[PathBuf], said: &Said) -> Result<(), Why> {
        // What is recorded of a text is its head. Behind it only the folders of the
        // list are looked for, since that costs little.
        let is_listing = !self.rules.spelled.is_empty();
        let shown = |text: &str| match is_listing {
            true => slashed(&readable(text.trim_start())),
            false => slashed(&readable(head(text.trim_start(), TEXT_CAP))),
        };
        let raw = head(said.command, 8 * TEXT_CAP);
        let command = slashed(&readable(&raw.replace("\\ ", " ")));
        let values: Vec<String> = said.values.iter().map(|v| shown(v)).collect();
        let text = shown(said.text);
        if self.reach == Reach::List && !self.can_name_one(&command, &values, &text) {
            return Ok(());
        }
        let (read, handed) = handed_on(raw, raw.len() < said.command.len());
        let shell = shell_words(&read);
        let plain = |text: &str| slashed(&readable(&text.replace("\\ ", " ")));
        let (read, handed) = (plain(&read), plain(&handed));

        let bases = self.bases(places, &command, &values)?;

        // The folders of the list, by every name they have. That finds them also
        // in the middle of a script.
        if is_listing {
            // Quotes can be around a part of a path.
            let bare = command.replace(['"', '\''], "");
            self.listed(&bases, &bare.to_lowercase(), Stands::Free)?;
            for value in &values {
                self.listed(&bases, &value.to_lowercase(), Stands::Before)?;
            }
            self.listed(&bases, &text.to_lowercase(), Stands::Before)?;
        }

        // And each word by itself, for a path with `..` in it, a pattern, a link
        // and a marker.
        let mut known: HashSet<String> = HashSet::new();
        for (word, is_quoted) in shell {
            let asked = if is_quoted { Asked::Of } else { Asked::OfShell };
            for word in braces(&slashed(&word)) {
                // `git show "HEAD:My Site/a.txt"`
                let after = word.split_once(':').map(|(_, after)| after.to_string());
                let after = after.filter(|after| root_of(&word).is_empty() && after.contains('/'));
                for word in std::iter::once(word).chain(after) {
                    if known.insert(word.clone()) {
                        self.word(&bases, &word, asked)?;
                    }
                }
            }
        }
        for (text, asked) in [(&read, Asked::Of), (&handed, Asked::OfScript)] {
            for word in words(text).chain(quoted(text)) {
                if known.insert(word.to_string()) {
                    self.word(&bases, word, asked)?;
                }
            }
        }
        for value in &values {
            if value.len() <= LONGEST_PATH {
                let whole = value.split('\n').next().unwrap_or_default();
                if whole.len() == value.len() || value.contains("file:/") {
                    for word in value.lines().flat_map(braces) {
                        self.word(&bases, &word, Asked::Of)?;
                    }
                }
            }
            self.said(&bases, value)?;
        }
        self.said(&bases, &text)
    }

    /// [`Look::words`] for something that is not only a path.
    fn said(&self, bases: &Bases, text: &str) -> Result<(), Why> {
        let text = head(text, TEXT_CAP);
        for word in words(text) {
            self.word(bases, word, Asked::Said)?;
        }
        self.spaced(bases, text)
    }

    /// Where later words start from: where the session is, a folder the command goes
    /// to, or one that an argument names.
    fn bases(&self, places: &[PathBuf], command: &str, values: &[String]) -> Result<Bases, Why> {
        let mut here: Vec<String> = Vec::new();
        for place in places {
            let place = self.at_home(&text_of(place));
            let there = self.elsewhere(&place);
            here.push(place);
            here.extend(there);
        }
        let mut goes = false;
        for word in words(command) {
            // Windows' own `cd /d` also changes the drive.
            if goes && word.eq_ignore_ascii_case("/d") {
                continue;
            }
            if goes {
                self.start_from(&mut here, word);
            }
            goes = GOES_TO.contains(&word.to_lowercase().as_str());
        }
        for part in quoted(command).filter(|part| !is_share(part)) {
            let from = here.last().cloned().unwrap_or_default();
            if self.is_folder(&joined(&from, part))? {
                self.start_from(&mut here, part);
            }
        }
        for value in values.iter().filter(|v| v.len() <= LONGEST_PATH) {
            let value = self.at_home(value);
            let is_whole = !root_of(&value).is_empty() && !is_share(&value);
            if is_whole && self.is_folder(&value)? {
                here.push(joined("", &value));
            }
        }
        let mut tops: Vec<String> = Vec::new();
        for base in &here {
            let top = self.top_of(base);
            tops.extend(top.filter(|top| !here.contains(top) && !tops.contains(top)));
        }
        let mut above: Vec<String> = Vec::new();
        if self.reach == Reach::List {
            for place in places {
                let text = text_of(place);
                let folders = Path::new(&text).ancestors().skip(1).map(text_of);
                above.extend(folders.filter(|folder| !folder.is_empty()));
            }
        }
        Ok(Bases { here, tops, above })
    }

    fn start_from(&self, bases: &mut Vec<String>, word: &str) {
        let from = bases.last().cloned().unwrap_or_default();
        if bases.len() < MOST_BASES {
            bases.push(joined(&from, &self.at_home(word)));
        }
    }

    /// Whether `text`, in small letters, has the name of a folder of the list in
    /// it, from anywhere or from one of `bases`.
    fn listed(&self, bases: &Bases, text: &str, stands: Stands) -> Result<(), Why> {
        let here = bases.here.iter().map(|base| (base, stands));
        let tops = bases.tops.iter().map(|base| (base, Stands::Before));
        let above = bases.above.iter();
        let above = above.map(|base| (base, Stands::InDifference));
        let bases: Vec<(String, Stands)> = here
            .chain(tops)
            .chain(above)
            .map(|(base, stands)| (key(base), stands))
            .collect();
        for folder in &self.rules.spelled {
            let mut found = folder.ways.iter().any(|way| names(text, way, Stands::Free));
            for (base, stands) in &bases {
                let rest = folder.key.strip_prefix(base.as_str());
                let rest = rest.and_then(|rest| rest.strip_prefix('/'));
                found |= rest.is_some_and(|rest| names(text, rest, *stands));
            }
            if found {
                return Err(Why::Folder(folder.path.clone()));
            }
        }
        Ok(())
    }

    /// Whether one word leads into a folder that is left alone.
    fn word(&self, bases: &Bases, word: &str, asked: Asked) -> Result<(), Why> {
        let has_slash = word.contains('/');
        // The second is an address of the web.
        if !(has_slash || asked != Asked::Said) || (word.contains(":/") && root_of(word).is_empty())
        {
            return Ok(());
        }
        let word = self.at_home(word);
        if !root_of(&word).is_empty() {
            let base = bases.here.first().map_or("", String::as_str);
            return self.path(base, &word, has_slash, asked);
        }
        for base in &bases.here {
            self.path(base, &word, has_slash, asked)?;
        }
        if !has_slash {
            return Ok(());
        }
        for base in &bases.tops {
            self.path(base, &word, true, Asked::Said)?;
        }
        if let Some(word) = SIDES.iter().find_map(|side| word.strip_prefix(side)) {
            for base in bases.all() {
                self.path(base, word, true, Asked::Said)?;
            }
        }
        Ok(())
    }

    fn path(&self, base: &str, word: &str, has_slash: bool, asked: Asked) -> Result<(), Why> {
        let path = joined(base, word);
        self.on_list(&key(&path))?;
        let is_pattern = is_pattern(word);
        if is_pattern {
            self.pattern(&path)?;
        }
        // Asking about a share would call another computer, whose name was only
        // read somewhere. The same goes for a drive nobody works on.
        let is_near = |of: &str| root_of(of).eq_ignore_ascii_case(root_of(&path));
        let is_far = !(asked != Asked::Said || is_near(base) || is_near(&self.rules.home));
        if self.reach == Reach::List || is_share(&path) || is_far {
            return Ok(());
        }
        if asked == Asked::Said {
            // What is printed names files. The folder they are in is what counts, and
            // for a link where it leads.
            let Some((folder, _)) = path.rsplit_once('/') else {
                return Ok(());
            };
            if folder.is_empty() || !has_slash {
                return Ok(());
            }
            self.on_disk(folder)?;
            return match self.is_folder(folder)? && self.is_link(&path)? {
                true => self.on_disk(&path),
                false => Ok(()),
            };
        }
        if !has_slash && !is_pattern && (self.is_gone(&path) || !Path::new(&path).exists()) {
            return Ok(());
        }
        // For a pattern this asks about the folder before it.
        self.on_disk(&path)?;
        // A tool that takes a pattern prints what it finds, and what is printed is
        // looked at. One of stars alone, or without a slash, says nothing about where,
        // and in a line of code it is no pattern at all: `import *`, `a */ b`.
        let is_code = word.contains('\n') || !word.contains(char::is_alphanumeric);
        let says_where = has_slash && !is_code;
        let is_put_in = match asked {
            Asked::OfShell => true,
            Asked::Of => says_where,
            Asked::OfScript | Asked::Said => false,
        };
        match is_pattern && is_put_in {
            true => self.each_that_fits(&path, asked),
            false => Ok(()),
        }
    }

    fn is_link(&self, path: &str) -> Result<bool, Why> {
        if self.is_gone(path) {
            return Ok(false);
        }
        self.asks()?;
        let link = Path::new(path).symlink_metadata();
        Ok(link.is_ok_and(|m| m.is_symlink()))
    }

    /// Whether a pattern leads into a folder of the list.
    fn pattern(&self, path: &str) -> Result<(), Why> {
        let path = key(path);
        let pattern: Vec<&str> = path.split('/').collect();
        for folder in &self.rules.spelled {
            let parts: Vec<&str> = folder.key.split('/').collect();
            if leads_into(&pattern, &parts) {
                return Err(Why::Folder(folder.path.clone()));
            }
        }
        Ok(())
    }

    /// Whether a folder on the disk that a pattern stands for is left alone. A tool
    /// that searches with `**` prints the names of what it finds. A shell puts them
    /// into the command, and then only the disk can say which they are.
    fn each_that_fits(&self, path: &str, asked: Asked) -> Result<(), Why> {
        let root = root_of(path);
        let mut here = vec![PathBuf::from(root)];
        for part in path[root.len()..].split('/').filter(|p| !p.is_empty()) {
            if !is_pattern(part) {
                here.iter_mut().for_each(|folder| folder.push(part));
                continue;
            }
            let is_deep = part == "**";
            if is_deep && asked != Asked::OfShell {
                return Ok(());
            }
            let part = part.to_lowercase();
            let mut found = Vec::new();
            let mut left = here.clone();
            while let Some(folder) = left.pop() {
                let all = std::fs::read_dir(&folder).into_iter().flatten().flatten();
                for (n, entry) in all.enumerate() {
                    if n % 64 == 0 {
                        self.asks()?;
                    }
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    let kind = entry.file_type();
                    let is_link = kind.as_ref().is_ok_and(|kind| kind.is_symlink());
                    if !fits(&part, &name) || !(is_link || kind.is_ok_and(|kind| kind.is_dir())) {
                        continue;
                    }
                    let inside = entry.path();
                    self.on_disk(&text_of(&inside))?;
                    if is_deep && !is_link {
                        left.push(inside.clone());
                    }
                    found.push(inside);
                }
            }
            // Every folder below was asked about by now.
            if is_deep {
                return Ok(());
            }
            here = found;
        }
        Ok(())
    }

    /// Whether a text names a folder that is left alone and has a space in its name.
    /// Only the disk can say where such a name begins, so nothing is asked but for a
    /// space before a slash.
    fn spaced(&self, bases: &Bases, text: &str) -> Result<(), Why> {
        if self.reach == Reach::List {
            return Ok(());
        }
        for line in text.lines() {
            // Where the part before a slash begins, and the folder that the line
            // names up to there, once it had a space in it.
            let (mut from, mut before) = (0, None);
            for (at, _) in line.match_indices('/') {
                let part = &line[from..at];
                let folder: Option<String> = match before.take() {
                    Some(folder) if !part.contains(' ') => Some(format!("{folder}/{part}")),
                    before if part.contains(' ') => {
                        self.with_space(bases, &line[..from], part, before)?
                    }
                    _ => None,
                };
                if let Some(folder) = &folder {
                    self.on_list(&key(folder))?;
                    self.on_disk(folder)?;
                }
                before = folder;
                from = at + 1;
            }
        }
        Ok(())
    }

    /// The folder on the disk that `part` is the name of, or the end of `part`: a name
    /// goes on from the slash before it, or begins with one of its words. `line` is what
    /// comes before, and `before` the folder it names when that is known.
    fn with_space(
        &self,
        bases: &Bases,
        line: &str,
        part: &str,
        before: Option<String>,
    ) -> Result<Option<String>, Why> {
        const NOT_IN_A_NAME: [char; 9] = [':', '"', '\'', '`', '<', '>', '|', '\t', '='];
        let cut = part.rfind(NOT_IN_A_NAME).map_or(0, |at| at + 1);
        let name = &part[cut..];
        // `one / two` names nothing.
        if name.ends_with(' ') {
            return Ok(None);
        }
        let mut folders = Vec::new();
        let goes_on = cut == 0 && !name.starts_with(' ');
        if let (true, Some(path)) = (goes_on, line.strip_suffix('/')) {
            let ends = |c: char| c.is_whitespace() || NOT_IN_A_NAME[1..].contains(&c);
            let word = path.rsplit(ends).next().unwrap_or(path);
            let is_side = SIDES
                .iter()
                .any(|side| side.strip_suffix('/') == Some(word));
            folders.extend(match before {
                Some(folder) => vec![folder],
                None if word.is_empty() => vec![String::new()],
                None => self.each_base(bases, word),
            });
            if is_side {
                folders.extend(bases.all().filter(|base| !is_share(base)).cloned());
            }
            for folder in &mut folders {
                *folder = format!("{}/{name}", folder.trim_end_matches('/'));
            }
        }
        let starts = name.match_indices(' ').map(|(at, _)| at + 1);
        let starts: Vec<usize> = std::iter::once(0).chain(starts).collect();
        // The last word alone has no space in it.
        let starts = &starts[..starts.len() - 1];
        for start in &starts[starts.len().saturating_sub(WORDS_IN_A_NAME)..] {
            folders.extend(self.each_base(bases, name[*start..].trim_start()));
        }
        for folder in folders {
            if self.is_folder(&folder)? {
                return Ok(Some(folder));
            }
        }
        Ok(None)
    }

    /// Where a name leads from each of the bases. Nothing for a share.
    fn each_base(&self, bases: &Bases, name: &str) -> Vec<String> {
        let name = self.at_home(name);
        if is_share(&name) {
            return Vec::new();
        }
        if !root_of(&name).is_empty() {
            return vec![joined("", &name)];
        }
        let side = SIDES.iter().find_map(|side| name.strip_prefix(side));
        let names = std::iter::once(name.as_str()).chain(side);
        let all: Vec<&String> = bases.all().filter(|base| !is_share(base)).collect();
        let each = names.flat_map(|name| all.iter().map(move |base| joined(base, name)));
        each.collect()
    }

    /// `word` with the home folder in place of what a shell writes for it, and on
    /// Windows a drive in place of what other shells do.
    fn at_home(&self, word: &str) -> String {
        for home in HOMES {
            let Some((start, rest)) = word.split_at_checked(home.len()) else {
                continue;
            };
            if start.eq_ignore_ascii_case(home) && (rest.is_empty() || rest.starts_with('/')) {
                return format!("{}{rest}", self.rules.home);
            }
        }
        // Only Windows has a home on a drive.
        let has_drives = root_of(&self.rules.home).contains(':');
        for before in DRIVES.iter().filter(|_| has_drives) {
            let mut rest = word.strip_prefix(before).unwrap_or_default().chars();
            if let (Some(drive), None | Some('/')) = (rest.next(), rest.next()) {
                if drive.is_ascii_alphabetic() {
                    return format!("{drive}:/{}", rest.as_str());
                }
            }
        }
        word.into()
    }
}

/// The most names of a folder that are kept. One with more is asked about each time.
const NAMES: usize = 20_000;

/// The names in `folder`, each in the one form in which letters are compared. None where
/// they cannot be known. A file has none in it.
fn names_in(folder: &Path) -> Option<HashSet<String>> {
    let all = match std::fs::read_dir(folder) {
        Ok(all) => all,
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Some(HashSet::new()),
        Err(_) => return None,
    };
    let mut names = HashSet::new();
    for entry in all {
        let name = entry.ok()?.file_name();
        // Some letters have one capital in common: it is that one that is compared.
        names.insert(name.to_string_lossy().to_uppercase().to_lowercase());
        if names.len() > NAMES {
            return None;
        }
    }
    Some(names)
}

/// Where `path` really is: every link followed, as far as it exists.
fn real(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    for folder in path.ancestors() {
        if let Ok(there) = folder.canonicalize() {
            let mut there = PathBuf::from(text_of(&there));
            there.extend(missing.iter().rev());
            return there;
        }
        missing.extend(folder.file_name());
    }
    path.into()
}
