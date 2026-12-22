//! Folders that are left alone, found by where a session stands and by what a
//! moment says.
//!
//! A folder has many names: either slash, any letter case, a link that leads to
//! it, `~`, the way Git Bash writes a drive. All of them are worked out here, once.
//! Every path is compared as its [`key`]. Letter case never tells two folders
//! apart, also not on Linux: that can leave one folder too many alone, and never
//! one too few.
//!
//! What a command reads through a variable, a script or an alias cannot be seen
//! in its words. That is the limit of this, and `crag keep-out` says so.

use super::{hash, Rules, Said, Why, MARKER};
use crate::observe::TEXT_CAP;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The most folders one look asks the disk about. A hook runs after every call.
const FOLDERS_ASKED: usize = 200;

/// The longest word that is taken for a path.
const LONGEST_PATH: usize = 1024;

/// The most folders the words of one command are read from.
const MOST_BASES: usize = 16;

/// Commands and flags after which a folder is named that later words start from.
const GOES_TO: [&str; 9] = [
    "cd",
    "pushd",
    "chdir",
    "sl",
    "set-location",
    "-c",
    "--cwd",
    "--directory",
    "--prefix",
];

/// A path as text, the way it is compared here.
pub(super) fn text_of(path: &Path) -> String {
    slashed(&path.to_string_lossy())
}

/// `text` with forward slashes, no two in a row. A share of another computer
/// keeps the two it begins with, and the `\\?\` Windows puts before a path is gone.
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
    out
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
        Spelled {
            path: path.into(),
            key,
            ways,
        }
    }
}

/// Whether `text` has `name` in it as a whole: `acme` is not in `acme-2` or in
/// `big/acme`. `inside` asks for something below it: `acme/`.
fn names(text: &str, name: &str, inside: bool) -> bool {
    let is_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    // `file:///d:/acme` has a slash before the drive.
    let has_drive = root_of(name).contains(':');
    text.match_indices(name).any(|(at, _)| {
        let mut before = &text[..at];
        while let Some(rest) = before.strip_suffix("./") {
            if rest.ends_with('.') {
                break;
            }
            before = rest;
        }
        let begins = !before.ends_with(|c| is_part(c) || c == '.' || (c == '/' && !has_drive));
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

/// Whether a name fits a pattern of `*` and `?`. Only the last `*` is tried again,
/// so a long pattern out of some file cannot hold a hook up.
fn fits(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), name.chars().collect());
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p).is_some_and(|c| *c == '?' || *c == name[n]) {
            (p, n) = (p + 1, n + 1);
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            (p, n) = (at + 1, from + 1);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// The words of a text, without the marks around them. What follows a path after
/// a colon, like the line `grep` found something on, is cut off. Agents write `@`
/// before a file that a person points them to.
fn words(text: &str) -> impl Iterator<Item = &str> {
    let ends = |c: char| c.is_whitespace() || "\"'`<>|;&(),[]{}=@".contains(c);
    text.split(ends).filter_map(|word| {
        let from = root_of(word).len();
        let colon = word[from..].find(':');
        let word = colon.map_or(word, |at| &word[..from + at]);
        let word = match word.ends_with("..") {
            true => word,
            false => word.trim_end_matches(['.', '!', '?']),
        };
        (!word.is_empty() && word.len() <= LONGEST_PATH).then_some(word)
    })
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
    /// The same for where sessions stand.
    places: RefCell<HashMap<PathBuf, Option<Why>>>,
    left: Cell<usize>,
}

impl<'r> Look<'r> {
    pub(super) fn new(rules: &'r Rules, reach: Reach) -> Look<'r> {
        Look {
            rules,
            reach,
            at: Cell::new(None),
            asked: RefCell::default(),
            places: RefCell::default(),
            left: Cell::new(FOLDERS_ASKED),
        }
    }

    /// Goes on to a moment at `at`.
    pub(super) fn is_at(&self, at: Option<u64>) {
        self.at.set(at);
        self.left.set(FOLDERS_ASKED);
    }

    /// Whether the folder `place`, where a session stands, is left alone.
    pub(super) fn place(&self, place: &Path) -> Result<(), Why> {
        let text = joined("", &text_of(place));
        self.on_list(&key(&text))?;
        if let Some(known) = self.places.borrow().get(place) {
            return known.clone().map_or(Ok(()), Err);
        }
        let found = self.on_disk(&text, true);
        let found_here = found.clone().err();
        self.places.borrow_mut().insert(place.into(), found_here);
        found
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

    /// The same by what the disk says: where a link leads (`follows`), a
    /// [`MARKER`] in the folder or above it, and for a worktree of git what is
    /// true of the checkout it belongs to.
    fn on_disk(&self, path: &str, follows: bool) -> Result<(), Why> {
        let path = PathBuf::from(path);
        if follows {
            let real = text_of(&real(&path));
            if key(&real) != key(&text_of(&path)) {
                self.on_list(&key(&real))?;
                self.above(Path::new(&real))?;
            }
        }
        self.above(&path)
    }

    fn above(&self, path: &Path) -> Result<(), Why> {
        let mut found = Ok(());
        let mut new = Vec::new();
        for folder in path.ancestors().filter(|f| !f.as_os_str().is_empty()) {
            if let Some(known) = self.asked.borrow().get(folder) {
                found = known.clone().map_or(Ok(()), Err);
                break;
            }
            if self.left.get() == 0 {
                return Ok(());
            }
            self.left.set(self.left.get() - 1);
            new.push(folder);
            found = self.at_folder(folder);
            if found.is_err() {
                break;
            }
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
        let marker = folder.join(MARKER);
        if self.reach == Reach::Whole && marker.symlink_metadata().is_ok() {
            return Err(Why::Marked(text_of(&marker)));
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

    /// Whether what is said can name a folder of the list at all: the last part of
    /// its name is in it, or a pattern is. Most of a record can be passed over by
    /// this.
    fn can_name_one(&self, said: &Said) -> bool {
        let command = said.command.to_lowercase();
        let text = said.text.to_lowercase();
        let values: Vec<String> = said.values.iter().map(|v| v.to_lowercase()).collect();
        let has = |part: &str| {
            command.contains(part)
                || text.contains(part)
                || values.iter().any(|value| value.contains(part))
        };
        let ends = |folder: &Spelled| {
            let last = folder.key.rsplit('/').next();
            has(last.unwrap_or_default())
        };
        command.contains(['*', '?']) || self.rules.spelled.iter().any(ends)
    }

    /// Whether what is said names something in a folder that is left alone.
    pub(super) fn words(&self, places: &[PathBuf], said: &Said) -> Result<(), Why> {
        if self.reach == Reach::List && !self.can_name_one(said) {
            return Ok(());
        }
        let mut bases: Vec<String> = places.iter().map(|p| text_of(p)).collect();
        let command = said.command.replace("\\ ", " ");
        let command = slashed(head(&command, 8 * TEXT_CAP));
        // What is recorded of a text is its head. Behind it only the folders of the
        // list are looked for, since that costs little.
        let is_listing = !self.rules.spelled.is_empty();
        let shown = |text: &str| match is_listing {
            true => slashed(&uncoloured(text)),
            false => slashed(&uncoloured(head(text, TEXT_CAP))),
        };
        let values: Vec<String> = said.values.iter().map(|v| shown(v)).collect();
        let text = shown(said.text);

        // Where later words start from: a folder the command goes to, or one that
        // an argument names.
        let mut goes = false;
        for word in words(&command) {
            // Windows' own `cd /d` also changes the drive.
            if goes && word.eq_ignore_ascii_case("/d") {
                continue;
            }
            if goes {
                self.start_from(&mut bases, word);
            }
            goes = GOES_TO.contains(&word.to_lowercase().as_str());
        }
        for part in quoted(&command).filter(|part| !is_share(part)) {
            let from = bases.last().cloned().unwrap_or_default();
            if Path::new(&joined(&from, part)).is_dir() {
                self.start_from(&mut bases, part);
            }
        }
        for value in values.iter().filter(|v| v.len() <= LONGEST_PATH) {
            let value = self.at_home(value);
            let is_whole = !root_of(&value).is_empty() && !is_share(&value);
            if is_whole && Path::new(&value).is_dir() {
                bases.push(joined("", &value));
            }
        }

        // The folders of the list, by every name they have. That finds them also
        // in the middle of a script.
        if is_listing {
            // Quotes can be around a part of a path.
            let bare = command.replace(['"', '\''], "");
            self.listed(&bases, &bare.to_lowercase(), false)?;
            for value in &values {
                self.listed(&bases, &value.to_lowercase(), true)?;
            }
            self.listed(&bases, &text.to_lowercase(), true)?;
        }

        // And each word by itself, for a path with `..` in it, a pattern, a link
        // and a marker.
        for word in words(&command).chain(quoted(&command)) {
            self.word(&bases, word, true)?;
        }
        for value in &values {
            if value.len() <= LONGEST_PATH && !value.contains('\n') {
                self.word(&bases, value, true)?;
            }
            for word in words(head(value, TEXT_CAP)) {
                self.word(&bases, word, false)?;
            }
        }
        for word in words(head(&text, TEXT_CAP)) {
            self.word(&bases, word, false)?;
        }
        Ok(())
    }

    fn start_from(&self, bases: &mut Vec<String>, word: &str) {
        let from = bases.last().cloned().unwrap_or_default();
        if bases.len() < MOST_BASES {
            bases.push(joined(&from, &self.at_home(word)));
        }
    }

    /// Whether `text`, in small letters, has the name of a folder of the list in
    /// it, from anywhere or from one of `bases`.
    fn listed(&self, bases: &[String], text: &str, inside: bool) -> Result<(), Why> {
        for folder in &self.rules.spelled {
            let mut found = folder.ways.iter().any(|way| names(text, way, false));
            for base in bases.iter().map(|base| key(base)) {
                let rest = folder.key.strip_prefix(&base);
                let rest = rest.and_then(|rest| rest.strip_prefix('/'));
                found |= rest.is_some_and(|rest| names(text, rest, inside));
            }
            if found {
                return Err(Why::Folder(folder.path.clone()));
            }
        }
        Ok(())
    }

    /// Whether one word leads into a folder that is left alone. `asked` is a word
    /// of what a tool was asked, which can be a path without a slash in it.
    fn word(&self, bases: &[String], word: &str, asked: bool) -> Result<(), Why> {
        let has_slash = word.contains('/');
        // The second is an address of the web.
        if !(has_slash || asked) || (word.contains(":/") && root_of(word).is_empty()) {
            return Ok(());
        }
        let word = self.at_home(word);
        let from_bases = root_of(&word).is_empty();
        for base in bases.iter().take(if from_bases { bases.len() } else { 1 }) {
            self.path(base, &word, has_slash, asked)?;
        }
        if bases.is_empty() && !from_bases {
            self.path("", &word, has_slash, asked)?;
        }
        Ok(())
    }

    fn path(&self, base: &str, word: &str, has_slash: bool, asked: bool) -> Result<(), Why> {
        let path = joined(base, word);
        self.on_list(&key(&path))?;
        if word.contains(['*', '?']) {
            return self.pattern(&path);
        }
        // Asking about a share would call another computer, whose name was only
        // read somewhere. The same goes for a drive nobody works on.
        let is_near = |of: &str| root_of(of).eq_ignore_ascii_case(root_of(&path));
        let is_far = !(asked || is_near(base) || is_near(&self.rules.home));
        if self.reach == Reach::List || is_share(&path) || is_far {
            return Ok(());
        }
        match (asked, has_slash) {
            (true, false) if !Path::new(&path).exists() => Ok(()),
            (true, _) => self.on_disk(&path, true),
            // What is printed names files. The folder they are in is what counts.
            (false, _) => match path.rsplit_once('/') {
                Some((folder, _)) => self.on_disk(folder, false),
                None => Ok(()),
            },
        }
    }

    /// Whether a path with `*` or `?` in it leads into a folder of the list.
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
