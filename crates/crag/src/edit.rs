//! Changing a file that is somebody else's.
//!
//! An agent's settings belong to the person who uses it: written by hand,
//! sometimes with comments in them, sometimes a link into a dotfiles folder,
//! sometimes holding keys. crag adds its entries to such a file and takes
//! them out again, and everything here is about leaving the rest alone:
//!
//! * [`write`] replaces a file whole or not at all, follows a link to the
//!   file it stands for, and keeps who may read it.
//! * [`rewrite`] turns the text of a JSON file into the text of another
//!   value by changing only what differs, so comments, order and indentation
//!   stay. Taking an entry out undoes, byte for byte, what putting it in did.
//! * The journal (`~/.crag/installed.json`) remembers what the file was
//!   before crag: whether it was there at all, and the few things about its
//!   form an edit cannot give back. Uninstall reads it.

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ── the file ───────────────────────────────────────────────────

/// Who may read a file crag makes where there was none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum New {
    /// Its owner alone: a settings file, which can come to hold keys.
    Private,
    /// Whatever this account's files usually are.
    Usual,
}

/// The file `path` stands for: where a link leads, else itself.
fn real(path: &Path) -> PathBuf {
    let Ok(to) = std::fs::read_link(path) else {
        return path.to_path_buf();
    };
    // A link to a file that is not there yet has no canonical path.
    std::fs::canonicalize(path).unwrap_or_else(|_| match path.parent() {
        Some(dir) => dir.join(to),
        None => to,
    })
}

/// Replace what `path` holds with `text`, or make it. Written beside the file
/// and renamed over it, so a crash never leaves half of one; a link stays a
/// link, and the file keeps its permissions.
pub fn write(path: &Path, text: &str, new: New) -> Result<()> {
    let path = real(path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let was = std::fs::metadata(&path).ok().map(|m| m.permissions());
    let tmp = path.with_extension("crag-tmp");
    // One left by a crash would keep its own permissions.
    let _ = std::fs::remove_file(&tmp);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    if was.is_some() || new == New::Private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    }
    #[cfg(not(unix))]
    let _ = new;
    let mut file = open
        .open(&tmp)
        .with_context(|| format!("cannot write in the folder of {}", path.display()))?;
    std::io::Write::write_all(&mut file, text.as_bytes())?;
    drop(file);
    if let Some(was) = was {
        std::fs::set_permissions(&tmp, was)?;
    }
    if std::fs::rename(&tmp, &path).is_err() {
        // A file that is a mount of its own (a container's bind mount) cannot
        // be renamed over, only written.
        let written = std::fs::write(&path, text);
        let _ = std::fs::remove_file(&tmp);
        written.with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

/// What `path` holds, `None` when it is not there.
fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

// ── the journal ────────────────────────────────────────────────

/// What crag remembers of one file it has edited, from before it did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    /// crag made the file: it goes when nothing else is in it.
    #[serde(default)]
    pub made: bool,
    /// The blank space the file ended with.
    #[serde(default)]
    pub tail: String,
    /// The lists and tables that were there with nothing in them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub empty: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Journal {
    #[serde(default)]
    files: BTreeMap<String, Before>,
    /// The folders crag made to put a file in.
    #[serde(default)]
    folders: Vec<String>,
    /// The agents crag is connected to, by its names for them.
    #[serde(default)]
    agents: Vec<String>,
    /// The folders agents were told to keep their configuration in, by the
    /// variable that said so.
    #[serde(default)]
    moved: BTreeMap<String, Vec<String>>,
}

fn journal_file(home: &Path) -> PathBuf {
    home.join(".crag").join("installed.json")
}

fn journal(home: &Path) -> Journal {
    std::fs::read_to_string(journal_file(home))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn change_journal(home: &Path, change: impl FnOnce(&mut Journal)) -> Result<()> {
    let mut j = journal(home);
    change(&mut j);
    write(
        &journal_file(home),
        &(serde_json::to_string_pretty(&j)? + "\n"),
        New::Private,
    )
}

fn key(path: &Path) -> String {
    crag_core::paths::slash(path)
}

/// What `path` was before crag, when crag knows.
pub fn before(home: &Path, path: &Path) -> Option<Before> {
    journal(home).files.remove(&key(path))
}

/// Remember what `path` is before crag first edits it. A file already
/// remembered keeps what was said of it then.
fn remember(home: &Path, path: &Path, raw: Option<&str>, empty: Vec<String>) -> Result<()> {
    if before(home, path).is_some() {
        return Ok(());
    }
    let mut folders = Vec::new();
    let mut dir = path.parent();
    while let Some(d) = dir.filter(|d| raw.is_none() && *d != home && !d.exists()) {
        folders.push(key(d));
        dir = d.parent();
    }
    let was = Before {
        made: raw.is_none(),
        tail: raw.map_or(String::new(), |t| t[t.trim_end().len()..].to_string()),
        empty,
    };
    change_journal(home, |j| {
        j.files.insert(key(path), was);
        j.folders.extend(folders);
    })
}

/// Remove a file of crag's, the folders crag made that nothing is left in,
/// and what the journal says of them.
pub fn remove(home: &Path, path: &Path) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    forget(home, path)?;
    let mut made = journal(home).folders;
    // The innermost first.
    made.sort_by_key(|dir| std::cmp::Reverse(dir.len()));
    let had = made.len();
    // Refused, and rightly, for a folder with anything in it.
    made.retain(|dir| std::fs::remove_dir(dir).is_err() && Path::new(dir).exists());
    if made.len() == had {
        return Ok(());
    }
    change_journal(home, |j| j.folders = made)
}

/// Forget the files nothing of crag's is left in, once everything that takes
/// crag out of one has run: what they were before is what they are.
pub fn forget_clean(home: &Path) -> Result<()> {
    let clean = |path: &String| !std::fs::read_to_string(path).is_ok_and(|t| t.contains("crag"));
    if journal(home).files.keys().any(clean) {
        change_journal(home, |j| j.files.retain(|path, _| !clean(path)))?;
    }
    Ok(())
}

/// Drop what the journal says of `path`.
fn forget(home: &Path, path: &Path) -> Result<()> {
    if before(home, path).is_none() {
        return Ok(());
    }
    change_journal(home, |j| {
        j.files.remove(&key(path));
    })
}

/// Whose what is in an agent's folder is: what the folder says of whether the
/// agent is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    /// There is no such folder.
    Nobodys,
    /// Every file in it is one crag made.
    Crags,
    /// What another program leaves there, and nothing else but crag's.
    Another,
    /// The agent's, or the person's: also a folder with nothing in it.
    Theirs,
}

/// Whose what is in `dir` is. `another` are the names of what another program
/// leaves there, and `only_crag` says whether a file no journal knows has
/// nothing in it but what crag wrote.
pub fn whose(
    home: &Path,
    dir: &Path,
    another: &[&str],
    only_crag: &dyn Fn(&Path) -> bool,
) -> Whose {
    if !dir.exists() {
        return Whose::Nobodys;
    }
    let made = journal(home).files;
    let ours = |p: &Path| made.get(&key(p)).is_some_and(|w| w.made) || only_crag(p);
    let mut whose = Whose::Theirs;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name();
        if another.iter().any(|a| name == *a) {
            whose = Whose::Another;
        } else if !ours(&e.path()) {
            return Whose::Theirs;
        } else if whose != Whose::Another {
            whose = Whose::Crags;
        }
    }
    whose
}

/// The agents crag was connected to here.
pub fn connected(home: &Path) -> Vec<String> {
    journal(home).agents
}

/// Note that `agent` is connected, or no longer is.
pub fn set_connected(home: &Path, agent: &str, yes: bool) -> Result<()> {
    if connected(home).iter().any(|a| a == agent) == yes {
        return Ok(());
    }
    change_journal(home, |j| {
        j.agents.retain(|a| a != agent);
        if yes {
            j.agents.push(agent.to_string());
        }
    })
}

/// The folders `var` was seen to name, oldest first.
pub fn moved(home: &Path) -> BTreeMap<String, Vec<String>> {
    journal(home).moved
}

/// Remember that `var` named `folder`, so a later command run without the
/// variable still finds what this one wrote.
pub fn remember_moved(home: &Path, var: &str, folder: &Path) -> Result<()> {
    let folder = key(folder);
    if moved(home).get(var).and_then(|l| l.last()) == Some(&folder) {
        return Ok(());
    }
    change_journal(home, |j| {
        let list = j.moved.entry(var.to_string()).or_default();
        list.retain(|f| *f != folder);
        list.push(folder);
    })
}

/// Forget every folder a variable named: nothing of crag's is left in them.
pub fn forget_moved(home: &Path) -> Result<()> {
    if moved(home).is_empty() {
        return Ok(());
    }
    change_journal(home, |j| j.moved.clear())
}

// ── a JSON file ────────────────────────────────────────────────

/// A JSON settings file, open for a change: read whole, comments and trailing
/// commas allowed, changed as a value, written back in place.
#[derive(Debug)]
pub struct Doc {
    path: PathBuf,
    raw: Option<String>,
    pub value: Value,
}

impl Doc {
    /// The file at `path`; `{}` when it is not there or blank. A file that is
    /// not JSON is an error that says where, and is left as it is.
    pub fn open(path: &Path) -> Result<Self> {
        let raw = read(path)?;
        let value = match raw.as_deref().filter(|t| !t.trim().is_empty()) {
            None => json!({}),
            Some(text) => parse(text).map_err(|e| {
                anyhow!("{} is not valid JSON ({e}): left untouched", path.display())
            })?,
        };
        if !value.is_object() {
            bail!("{} is valid JSON but not an object", path.display());
        }
        Ok(Self {
            path: path.to_path_buf(),
            raw,
            value,
        })
    }

    /// Whether the file was there.
    pub fn existed(&self) -> bool {
        self.raw.is_some()
    }

    fn text(&self) -> Result<String> {
        match self.raw.as_deref().filter(|t| !t.trim().is_empty()) {
            None => Ok(serde_json::to_string_pretty(&self.value)? + "\n"),
            Some(raw) => {
                rewrite(raw, &self.value).with_context(|| format!("{}", self.path.display()))
            }
        }
    }

    /// Write what was added. `Ok(false)` when nothing was.
    pub fn save(&self, home: &Path) -> Result<bool> {
        let text = self.text()?;
        if self.raw.as_deref() == Some(text.as_str()) {
            return Ok(false);
        }
        let empty = self.raw.as_deref().and_then(|t| parse(t).ok());
        let empty = empty.map_or(Vec::new(), |v| empties(&v));
        remember(home, &self.path, self.raw.as_deref(), empty)?;
        write(&self.path, &text, New::Private)?;
        Ok(true)
    }

    /// Write what is left once crag's part is out: without the lists and
    /// tables that left empty, and without the file itself when crag made it
    /// and nothing else is in it. `owned` is a file only crag ever writes,
    /// which goes even when no journal says who made it. `Ok(false)` when
    /// nothing changed.
    pub fn put_back(mut self, home: &Path, owned: bool) -> Result<bool> {
        let Some(raw) = self.raw.as_deref() else {
            return Ok(false);
        };
        let was = parse(raw).unwrap_or(Value::Null);
        if was == self.value {
            return Ok(false);
        }
        let known = before(home, &self.path);
        let kept = known.as_ref().map_or(&[][..], |k| &k.empty);
        prune(&mut self.value, &was, "", kept);
        // The version is what crag wrote above its hooks in a new file.
        let nothing = self
            .value
            .as_object()
            .is_some_and(|o| o.keys().all(|k| k == "version"));
        if nothing && (owned || known.is_some_and(|k| k.made)) {
            remove(home, &self.path)?;
            return Ok(true);
        }
        write(&self.path, &self.text()?, New::Private)?;
        Ok(true)
    }
}

/// The empty lists and tables of `v`, as dotted paths.
fn empties(v: &Value) -> Vec<String> {
    fn walk(v: &Value, at: &str, out: &mut Vec<String>) {
        for (k, inner) in v.as_object().into_iter().flatten() {
            let at = join(at, k);
            if is_empty(inner) {
                out.push(at);
            } else {
                walk(inner, &at, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(v, "", &mut out);
    out
}

fn join(at: &str, key: &str) -> String {
    if at.is_empty() {
        key.to_string()
    } else {
        format!("{at}.{key}")
    }
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// Take out of `now` each list and table that `was` had something in and that
/// is empty now, unless it is one of `kept`.
fn prune(now: &mut Value, was: &Value, at: &str, kept: &[String]) {
    let Some(map) = now.as_object_mut() else {
        return;
    };
    let keys: Vec<String> = map.keys().cloned().collect();
    for k in keys {
        let path = join(at, &k);
        let (Some(inner), old) = (map.get_mut(&k), &was[&k]) else {
            continue;
        };
        prune(inner, old, &path, kept);
        if is_empty(inner) && !is_empty(old) && !kept.contains(&path) {
            map.shift_remove(&k);
        }
    }
}

// ── a TOML file ────────────────────────────────────────────────

/// A TOML settings file, open for a change in place: `toml_edit` keeps every
/// comment, and this the file's line endings and its end.
pub struct Toml {
    path: PathBuf,
    raw: Option<String>,
    pub doc: toml_edit::DocumentMut,
}

impl Toml {
    pub fn open(path: &Path) -> Result<Self> {
        let raw = read(path)?;
        let doc = raw
            .as_deref()
            .unwrap_or_default()
            .parse()
            .with_context(|| format!("{} is not valid TOML", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            raw,
            doc,
        })
    }

    fn text(&self) -> String {
        let text = self.doc.to_string();
        if self.raw.as_deref().is_some_and(|r| r.contains("\r\n")) {
            text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            text
        }
    }

    /// Write what was added. `Ok(false)` when nothing was.
    pub fn save(&self, home: &Path) -> Result<bool> {
        let text = self.text();
        if self.raw.as_deref().unwrap_or_default() == text {
            return Ok(false);
        }
        let was = self.raw.as_deref().unwrap_or_default();
        let was: toml_edit::DocumentMut = was.parse().unwrap_or_default();
        let empty = was
            .iter()
            .filter(|(_, v)| v.as_table_like().is_some_and(|t| t.is_empty()))
            .map(|(k, _)| k.to_string())
            .collect();
        remember(home, &self.path, self.raw.as_deref(), empty)?;
        write(&self.path, &text, New::Private)?;
        Ok(true)
    }

    /// Write what is left once crag's part is out: with the end the file had,
    /// and without the file when crag made it and nothing else is in it.
    pub fn put_back(self, home: &Path) -> Result<bool> {
        let mut text = self.text();
        if self.raw.as_deref().unwrap_or_default() == text {
            return Ok(false);
        }
        let known = before(home, &self.path);
        if text.trim().is_empty() && known.as_ref().is_some_and(|k| k.made) {
            remove(home, &self.path)?;
            return Ok(true);
        }
        if let Some(k) = &known {
            text = text.trim_end().to_string() + &k.tail;
        }
        write(&self.path, &text, New::Private)?;
        Ok(true)
    }

    /// Whether the table `name` was there, with nothing in it, before crag.
    pub fn was_empty(&self, home: &Path, name: &str) -> bool {
        before(home, &self.path).is_some_and(|k| k.empty.iter().any(|e| e == name))
    }
}

// ── a text file ────────────────────────────────────────────────

/// Write `text` over the plain-text file at `path`, which held `was`.
pub fn save_text(home: &Path, path: &Path, was: Option<&str>, text: &str) -> Result<bool> {
    if was == Some(text) {
        return Ok(false);
    }
    remember(home, path, was, Vec::new())?;
    write(path, text, New::Usual)?;
    Ok(true)
}

/// Write what is left of the plain-text file at `path` once crag's part is
/// out. Nothing left is no file: an agent may go on reading an empty one in
/// place of another (Devin does). A file the journal says was there, blank,
/// before crag stays.
pub fn put_back_text(home: &Path, path: &Path, text: &str) -> Result<()> {
    let was_there = before(home, path).is_some_and(|k| !k.made);
    if text.trim().is_empty() && !was_there {
        return remove(home, path);
    }
    write(path, text, New::Usual)
}

// ── JSON as text ───────────────────────────────────────────────

/// One value and where it stands in the text.
struct Node {
    start: usize,
    end: usize,
    value: Value,
    kind: Kind,
}

enum Kind {
    Object(Vec<Member>),
    Array(Vec<Node>),
    Plain,
}

struct Member {
    key: String,
    start: usize,
    node: Node,
}

/// The value of a JSON text that may hold comments and trailing commas, as
/// the agents that write such files read them.
pub fn parse(text: &str) -> Result<Value> {
    Ok(tree(text)?.value)
}

fn tree(text: &str) -> Result<Node> {
    let mut r = Reader {
        text,
        at: if text.starts_with('\u{feff}') { 3 } else { 0 },
        deep: 0,
    };
    r.skip()?;
    let node = r.node()?;
    r.skip()?;
    if r.at < text.len() {
        return Err(r.wrong("something follows the end of the value"));
    }
    Ok(node)
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    deep: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn wrong(&self, what: &str) -> anyhow::Error {
        let mut at = self.at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        let head = &self.text[..at];
        let line = head.matches('\n').count() + 1;
        let column = head.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        anyhow!("{what} at line {line} column {column}")
    }

    /// Past blank space and comments.
    fn skip(&mut self) -> Result<()> {
        loop {
            let rest = &self.text[self.at..];
            self.at += rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
            let rest = &self.text[self.at..];
            if rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with("/*") {
                let end = rest
                    .find("*/")
                    .ok_or_else(|| self.wrong("a comment is not closed"))?;
                self.at += end + 2;
            } else {
                return Ok(());
            }
        }
    }

    fn string(&mut self) -> Result<String> {
        let start = self.at;
        let bytes = self.text.as_bytes();
        let mut i = self.at + 1;
        while let Some(b) = bytes.get(i) {
            match b {
                b'\\' => i += 2,
                b'"' => {
                    self.at = i + 1;
                    return serde_json::from_str(&self.text[start..self.at]).map_err(|_| {
                        self.at = start;
                        self.wrong("a string is not valid")
                    });
                }
                _ => i += 1,
            }
        }
        Err(self.wrong("a string is not closed"))
    }

    fn node(&mut self) -> Result<Node> {
        self.deep += 1;
        if self.deep > 128 {
            return Err(self.wrong("too many levels"));
        }
        let start = self.at;
        let (value, kind) = match self.peek() {
            Some(b'{') => self.object()?,
            Some(b'[') => self.array()?,
            Some(b'"') => (Value::String(self.string()?), Kind::Plain),
            _ => {
                let rest = &self.text[start..];
                let len = rest
                    .find(|c: char| c.is_whitespace() || ",]}/".contains(c))
                    .unwrap_or(rest.len());
                let value = serde_json::from_str(&rest[..len])
                    .map_err(|_| self.wrong("a value was expected"))?;
                self.at += len;
                (value, Kind::Plain)
            }
        };
        self.deep -= 1;
        Ok(Node {
            start,
            end: self.at,
            value,
            kind,
        })
    }

    fn object(&mut self) -> Result<(Value, Kind)> {
        let (mut map, mut members) = (serde_json::Map::new(), Vec::new());
        self.at += 1;
        loop {
            self.skip()?;
            match self.peek() {
                Some(b'}') => break,
                Some(b'"') => {}
                _ => return Err(self.wrong("key must be a string")),
            }
            let start = self.at;
            let key = self.string()?;
            self.skip()?;
            if self.peek() != Some(b':') {
                return Err(self.wrong("a colon was expected"));
            }
            self.at += 1;
            self.skip()?;
            let node = self.node()?;
            map.insert(key.clone(), node.value.clone());
            members.push(Member { key, start, node });
            if !self.more(b'}')? {
                break;
            }
        }
        self.at += 1;
        Ok((Value::Object(map), Kind::Object(members)))
    }

    fn array(&mut self) -> Result<(Value, Kind)> {
        let mut items: Vec<Node> = Vec::new();
        self.at += 1;
        loop {
            self.skip()?;
            if self.peek() == Some(b']') {
                break;
            }
            items.push(self.node()?);
            if !self.more(b']')? {
                break;
            }
        }
        self.at += 1;
        let value = Value::Array(items.iter().map(|n| n.value.clone()).collect());
        Ok((value, Kind::Array(items)))
    }

    /// Past the comma after an item; false at the closing `end`.
    fn more(&mut self, end: u8) -> Result<bool> {
        self.skip()?;
        match self.peek() {
            Some(b',') => {
                self.at += 1;
                Ok(true)
            }
            Some(b) if b == end => Ok(false),
            _ => Err(self.wrong("a comma was expected")),
        }
    }
}

/// `text` changed to hold `want`: only what differs from what it holds is
/// written, in the file's own indentation and line endings, so every comment
/// and every other byte stays.
pub fn rewrite(text: &str, want: &Value) -> Result<String> {
    let mut text = text.to_string();
    // One change at a time, each found in the text the last one left. Every
    // step settles one member or item, so this ends.
    for _ in 0..10_000 {
        let root = tree(&text)?;
        let form = Form::of(&text, &root);
        match form.step(&root, want, false) {
            Some(next) => text = next,
            None => return Ok(text),
        }
    }
    bail!("could not be edited in place")
}

/// How a file is laid out.
struct Form<'a> {
    text: &'a str,
    /// One level of indentation.
    unit: String,
    newline: &'static str,
}

impl<'a> Form<'a> {
    fn of(text: &'a str, root: &Node) -> Self {
        let mut form = Form {
            text,
            unit: "  ".into(),
            newline: if text.contains("\r\n") { "\r\n" } else { "\n" },
        };
        let first = match &root.kind {
            Kind::Object(m) => m.first().map(|m| m.start),
            Kind::Array(a) => a.first().map(|n| n.start),
            Kind::Plain => None,
        };
        if let Some(own) = first.and_then(|at| form.own_indent(at)) {
            let outer = form.indent(root.start);
            if let Some(unit) = own.strip_prefix(outer).filter(|u| !u.is_empty()) {
                form.unit = unit.to_string();
            }
        }
        form
    }

    /// The indentation of the line `at` is on.
    fn indent(&self, at: usize) -> &'a str {
        let line = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let rest = &self.text[line..];
        &rest[..rest.len() - rest.trim_start_matches([' ', '\t']).len()]
    }

    /// The same, when nothing but it is before `at` on that line.
    fn own_indent(&self, at: usize) -> Option<&'a str> {
        let line = self.text[..at].rfind('\n')? + 1;
        let head = &self.text[line..at];
        head.trim_matches([' ', '\t']).is_empty().then_some(head)
    }

    /// `v` as this file would hold it at `indent`, or on one line.
    fn piece(&self, v: &Value, indent: &str, inline: bool) -> String {
        if inline {
            return on_one_line(v);
        }
        let mut out = Vec::new();
        let format = serde_json::ser::PrettyFormatter::with_indent(self.unit.as_bytes());
        let mut to = serde_json::Serializer::with_formatter(&mut out, format);
        if v.serialize(&mut to).is_err() {
            return v.to_string();
        }
        String::from_utf8(out)
            .unwrap_or_else(|_| v.to_string())
            .replace('\n', &format!("{}{indent}", self.newline))
    }

    /// The text with the first difference between `node` and `want` settled,
    /// `None` when there is none.
    fn step(&self, node: &Node, want: &Value, inline: bool) -> Option<String> {
        if node.value == *want {
            return None;
        }
        let inside = &self.text[node.start..node.end];
        let flat = inline || !inside.contains('\n');
        match (&node.kind, want) {
            (Kind::Object(members), Value::Object(w)) => {
                let spans: Vec<_> = members.iter().map(|m| (m.start, m.node.end)).collect();
                // A key written twice counts once, the last time.
                let gone = |i: usize| {
                    let key = &members[i].key;
                    !w.contains_key(key) || members[i + 1..].iter().any(|m| m.key == *key)
                };
                if let Some(i) = (0..members.len()).find(|i| gone(*i)) {
                    return Some(self.without(node, &spans, i));
                }
                for m in members {
                    if let Some(next) = self.step(&m.node, &w[&m.key], flat) {
                        return Some(next);
                    }
                }
                let (k, v) = w
                    .iter()
                    .find(|(k, _)| !members.iter().any(|m| m.key == **k))?;
                Some(
                    self.with(node, &spans, spans.len(), flat, &|indent, inline| {
                        format!(
                            "{}: {}",
                            Value::from(k.as_str()),
                            self.piece(v, indent, inline)
                        )
                    }),
                )
            }
            (Kind::Array(items), Value::Array(w)) => {
                let spans: Vec<_> = items.iter().map(|n| (n.start, n.end)).collect();
                let have: Vec<&Value> = items.iter().map(|n| &n.value).collect();
                let i = have.iter().zip(w).take_while(|(h, w)| **h == *w).count();
                let (rest, more) = (&have[i..], &w[i..]);
                // An item that comes later in the other list was not changed:
                // something was put before it, or taken from before it.
                let put = !more.is_empty() && (rest.is_empty() || more[1..].contains(rest[0]));
                let taken = !rest.is_empty()
                    && (more.is_empty() || rest[1..].iter().any(|h| **h == more[0]));
                if put {
                    Some(self.with(node, &spans, i, flat, &|indent, inline| {
                        self.piece(&more[0], indent, inline)
                    }))
                } else if taken {
                    Some(self.without(node, &spans, i))
                } else {
                    self.step(&items[i], &more[0], flat)
                }
            }
            _ => Some(format!(
                "{}{}{}",
                &self.text[..node.start],
                self.piece(want, self.indent(node.start), inline),
                &self.text[node.end..]
            )),
        }
    }

    /// The text with one more item in `node`, before its `i`-th.
    fn with(
        &self,
        node: &Node,
        items: &[(usize, usize)],
        i: usize,
        flat: bool,
        piece: &dyn Fn(&str, bool) -> String,
    ) -> String {
        let (t, nl) = (self.text, self.newline);
        let close = node.end - 1;
        if items.is_empty() {
            let outer = self.indent(node.start);
            let indent = format!("{outer}{}", self.unit);
            let said = t[node.start + 1..close].trim_end().len();
            let at = node.start + 1 + said;
            // What follows a comment already ends its line.
            let end = if said == 0 {
                format!("{nl}{outer}")
            } else {
                t[at..close].to_string()
            };
            return format!(
                "{}{nl}{indent}{}{end}{}",
                &t[..at],
                piece(&indent, false),
                &t[close..]
            );
        }
        if let Some((start, _)) = items.get(i) {
            let indent = self.own_indent(*start).filter(|_| !flat);
            let gap = indent.map_or(" ".to_string(), |indent| format!("{nl}{indent}"));
            let piece = piece(indent.unwrap_or(""), indent.is_none());
            return format!("{}{piece},{gap}{}", &t[..*start], &t[*start..]);
        }
        let (start, end) = items[items.len() - 1];
        let comma = self.comma(end, close);
        if flat {
            let at = comma.map_or(end, |c| c + 1);
            let sep = if comma.is_some() { " " } else { ", " };
            return format!("{}{sep}{}{}", &t[..at], piece("", true), &t[at..]);
        }
        let indent = self.indent(start);
        let at = t[..close].trim_end().len();
        let piece = piece(indent, false);
        match comma {
            Some(_) => format!("{}{nl}{indent}{piece},{}", &t[..at], &t[at..]),
            None => format!(
                "{},{}{nl}{indent}{piece}{}",
                &t[..end],
                &t[end..at],
                &t[at..]
            ),
        }
    }

    /// The text without the `i`-th item of `node`.
    fn without(&self, node: &Node, items: &[(usize, usize)], i: usize) -> String {
        let t = self.text;
        let close = node.end - 1;
        let (start, end) = items[i];
        if i + 1 < items.len() {
            // Up to what stands next, a comment on it included.
            let comma = self.comma(end, close).map_or(end, |c| c + 1);
            let next = comma + (t[comma..].len() - t[comma..].trim_start().len());
            return format!("{}{}", &t[..start], &t[next..]);
        }
        let after = self.comma(end, close);
        let from = t[..start].trim_end().len();
        if i == 0 {
            let to = after.map_or(end, |c| c + 1);
            let left = format!("{}{}", &t[node.start + 1..from], &t[to..close]);
            let left = if left.trim().is_empty() { "" } else { &left };
            return format!("{}{left}{}", &t[..node.start + 1], &t[close..]);
        }
        match after {
            Some(c) => format!("{}{}", &t[..from], &t[c + 1..]),
            None => {
                let c = self.comma(items[i - 1].1, start).unwrap_or(from);
                format!("{}{}{}", &t[..c], &t[(c + 1).min(from)..from], &t[end..])
            }
        }
    }

    /// Where the comma after an item that ends at `from` is, before `to`.
    fn comma(&self, from: usize, to: usize) -> Option<usize> {
        let mut r = Reader {
            text: &self.text[..to],
            at: from,
            deep: 0,
        };
        r.skip().ok()?;
        (r.peek() == Some(b',')).then_some(r.at)
    }
}

/// A value on one line, spaced as people write one: `{"a": 1, "b": [2, 3]}`.
fn on_one_line(v: &Value) -> String {
    match v {
        Value::Object(o) => {
            let inner: Vec<String> = o
                .iter()
                .map(|(k, v)| format!("{}: {}", Value::from(k.as_str()), on_one_line(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Array(a) => {
            let inner: Vec<String> = a.iter().map(on_one_line).collect();
            format!("[{}]", inner.join(", "))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("crag-edit-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// `text` changed by `change`, checked to hold what was asked for.
    fn changed(text: &str, change: impl FnOnce(&mut Value)) -> String {
        let mut want = parse(text).unwrap();
        change(&mut want);
        let out = rewrite(text, &want).unwrap();
        assert_eq!(parse(&out).unwrap(), want, "{out}");
        out
    }

    const HAND: &str = "{
    // easier at night
    \"theme\": \"dark\", /* or light */
    \"servers\": {
        \"docs\": { \"command\": \"npx\", \"args\": [\"-y\", \"docs\"] } // company docs
    },
    \"allow\": [\"ls\"],
    \"hooks\": {
        \"Stop\": [
            { \"command\": \"notify\" }
        ]
    }
}";

    #[test]
    fn an_entry_goes_in_and_comes_out_and_every_other_byte_stays() {
        let with = changed(HAND, |v| {
            v["servers"]["crag"] = json!({"command": "/x/crag", "args": ["mcp"]});
            v["allow"].as_array_mut().unwrap().push("crag".into());
            v["hooks"]["Stop"]
                .as_array_mut()
                .unwrap()
                .push(json!({"command": "crag hook reply"}));
            v["hooks"]["Prompt"] = json!([{"command": "crag hook prompt"}]);
        });
        assert!(
            with.contains(
                "\"args\": [\"-y\", \"docs\"] }, // company docs\n        \"crag\": {\n            \"command\": \"/x/crag\","
            ),
            "{with}"
        );
        assert!(with.contains("\"allow\": [\"ls\", \"crag\"],"), "{with}");
        assert!(with.contains("// easier at night"), "{with}");
        let without = changed(&with, |v| {
            v["servers"].as_object_mut().unwrap().remove("crag");
            v["allow"].as_array_mut().unwrap().pop();
            v["hooks"]["Stop"].as_array_mut().unwrap().pop();
            v["hooks"].as_object_mut().unwrap().remove("Prompt");
        });
        assert_eq!(without, HAND);
    }

    #[test]
    fn every_place_an_item_can_go_is_undone_exactly() {
        for text in [
            "{}",
            "{}\n",
            "{ \"a\": 1 }",
            "{\"a\":1}\n",
            "{\n  \"a\": 1\n}\n",
            "{\n\t\"a\": 1,\n}\n",
            "{\r\n    \"a\": 1\r\n}\r\n",
            "{\n  \"a\": 1 // one\n}",
            "{\n  \"a\": 1, // one\n}",
            "{\n  // nothing yet\n}\n",
            "\u{feff}{\n  \"a\": 1\n}\n",
        ] {
            let with = changed(text, |v| v["crag"] = json!({"on": [1, {"deep": true}]}));
            let back = changed(&with, |v| {
                v.as_object_mut().unwrap().remove("crag");
            });
            assert_eq!(back, text, "through {with:?}");
            if text.contains("\r\n") {
                assert_eq!(with.matches('\n').count(), with.matches("\r\n").count());
            }
        }
        for text in ["[1, 2]", "[\n  1,\n  2\n]", "[\n  1,\n  2, // two\n]"] {
            for at in 0..3 {
                let with = changed(text, |v| v.as_array_mut().unwrap().insert(at, json!("c")));
                let back = changed(&with, |v| {
                    v.as_array_mut().unwrap().remove(at);
                });
                assert_eq!(back, text, "at {at}, through {with:?}");
            }
        }
    }

    #[test]
    fn an_item_changed_where_it_stands_moves_nothing() {
        let text = "{\n  \"hooks\": [\n    {\"c\": \"crag old\", \"t\": 1}, // mine\n    {\"c\": \"b\"}\n  ]\n}\n";
        let out = changed(text, |v| v["hooks"][0]["c"] = "crag new".into());
        assert_eq!(out, text.replace("crag old", "crag new"));
        assert_eq!(rewrite(text, &parse(text).unwrap()).unwrap(), text);
    }

    #[test]
    fn a_key_written_twice_is_read_as_its_last() {
        assert_eq!(parse("{\"a\": 1, \"a\": 2}").unwrap(), json!({"a": 2}));
        let out = changed("{\"a\": 1, \"a\": 2}", |v| v["b"] = json!(3));
        assert_eq!(out, "{\"a\": 2, \"b\": 3}");
    }

    #[test]
    fn what_is_not_json_says_where() {
        for (text, at) in [
            (
                "{\n  model: 1\n}",
                "key must be a string at line 2 column 3",
            ),
            ("{\"a\": }", "a value was expected at line 1 column 7"),
            (
                "{\"a\": 1 \"b\": 2}",
                "a comma was expected at line 1 column 9",
            ),
            (
                "{} x",
                "something follows the end of the value at line 1 column 4",
            ),
            ("{\"a\": \"é", "a string is not closed at line 1 column 7"),
            ("/* {}", "a comment is not closed at line 1 column 1"),
        ] {
            assert_eq!(parse(text).unwrap_err().to_string(), at, "{text}");
        }
        assert!(parse(&"[".repeat(100_000)).is_err());
    }

    #[test]
    fn a_file_crag_made_goes_with_its_folders_and_one_that_was_there_stays() {
        let home = scratch("made");
        let theirs = home.join("theirs.json");
        std::fs::write(&theirs, "{\n    \"servers\": {}\n}").unwrap();
        let ours = home.join("agent/hooks/x.json");
        for path in [&theirs, &ours] {
            let mut doc = Doc::open(path).unwrap();
            doc.value["servers"]["crag"] = json!(1);
            assert!(doc.save(&home).unwrap());
            assert!(!Doc::open(path).unwrap().save(&home).unwrap());
        }
        let of = |dir: &str| whose(&home, &home.join(dir), &["cache"], &|_| false);
        assert_eq!(of("agent/hooks"), Whose::Crags);
        assert_eq!(of("nowhere"), Whose::Nobodys);
        assert_eq!(of("agent"), Whose::Theirs, "a folder in it");
        std::fs::create_dir(home.join("agent/hooks/cache")).unwrap();
        assert_eq!(of("agent/hooks"), Whose::Another);
        std::fs::remove_dir(home.join("agent/hooks/cache")).unwrap();
        for path in [&theirs, &ours] {
            let mut doc = Doc::open(path).unwrap();
            doc.value["servers"].as_object_mut().unwrap().remove("crag");
            assert!(doc.put_back(&home, false).unwrap());
        }
        assert_eq!(
            std::fs::read_to_string(&theirs).unwrap(),
            "{\n    \"servers\": {}\n}",
            "a table that was there, empty, is there"
        );
        assert!(!home.join("agent").exists());
        forget_clean(&home).unwrap();
        assert!(journal(&home).files.is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn without_a_journal_an_emptied_file_stays_unless_it_is_only_ever_crags() {
        let home = scratch("unknown");
        for (owned, stays) in [(false, true), (true, false)] {
            let path = home.join("s.json");
            std::fs::write(&path, "{\"version\": 1, \"hooks\": {\"a\": [\"crag\"]}}").unwrap();
            let mut doc = Doc::open(&path).unwrap();
            doc.value["hooks"]["a"] = json!([]);
            doc.put_back(&home, owned).unwrap();
            assert_eq!(path.exists(), stays);
        }
        assert_eq!(
            std::fs::read_to_string(home.join("s.json")).ok(),
            None::<String>
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_toml_file_keeps_its_comments_its_line_endings_and_its_end() {
        let home = scratch("toml");
        for text in [
            "# mine\n[ui]\ntheme = \"dark\"   # at night",
            "# mine\r\n[ui]\r\ntheme = \"dark\"\r\n",
        ] {
            let path = home.join("c.toml");
            std::fs::write(&path, text).unwrap();
            let mut t = Toml::open(&path).unwrap();
            t.doc["servers"] = toml_edit::table();
            t.doc["servers"]["crag"] = toml_edit::value("x");
            assert!(t.save(&home).unwrap());
            let with = std::fs::read_to_string(&path).unwrap();
            assert!(
                with.contains("crag = \"x\"") && with.contains("# mine"),
                "{with}"
            );
            if text.contains('\r') {
                assert_eq!(with.matches('\n').count(), with.matches("\r\n").count());
            }
            let mut t = Toml::open(&path).unwrap();
            t.doc.remove("servers");
            assert!(t.put_back(&home).unwrap());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            forget_clean(&home).unwrap();
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_stays_private_and_a_link_stays_a_link() {
        use std::os::unix::fs::PermissionsExt;
        let home = scratch("modes");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let kept = home.join("dotfiles-settings.json");
        let link = home.join("settings.json");
        std::fs::write(&kept, "{}").unwrap();
        std::os::unix::fs::symlink("dotfiles-settings.json", &link).unwrap();
        for m in [0o600, 0o640] {
            std::fs::set_permissions(&kept, PermissionsExt::from_mode(m)).unwrap();
            write(&link, "{\"a\": 1}", New::Private).unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{\"a\": 1}");
            assert_eq!(mode(&kept), m);
        }
        // Made new, a settings file is its owner's; other text is as usual.
        write(&home.join("new.json"), "{}", New::Private).unwrap();
        assert_eq!(mode(&home.join("new.json")), 0o600);
        // A link to a file that is not there yet makes that file.
        let ahead = home.join("ahead.json");
        std::os::unix::fs::symlink("later.json", &ahead).unwrap();
        write(&ahead, "{}", New::Private).unwrap();
        assert!(std::fs::symlink_metadata(&ahead).unwrap().is_symlink());
        assert!(home.join("later.json").is_file());
        let _ = std::fs::remove_dir_all(&home);
    }
}
