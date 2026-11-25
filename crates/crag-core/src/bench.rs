//! `crag bench`: how often instruction files go on stating what is no longer
//! so, and whether crag's reader sees it, replayed over real git history.
//!
//! The ground truth is not a label anyone wrote. It is what the repository's
//! own history records:
//!
//! * a claim an instruction file makes stops holding while the file still
//!   makes it (or the file comes to make a claim that once held and no longer
//!   does): a **drift** starts at that commit;
//! * it ends when a person edits the instruction files so they no longer make
//!   the claim (**fixed**), or the claim holds again (**restored**); otherwise
//!   it is still **open** at the last commit replayed.
//!
//! A drift that was fixed or restored is confirmed by what someone did. An
//! open one is not: it may be a line about something removed on purpose
//! ("`old.ts` was removed"), so it is counted apart and never as a catch.
//!
//! A claim is what crag would check: a path a statement names or a command
//! runs, an `npm run` script (a key of package.json), a `make` target (a
//! rule of the Makefile), and a name or a config key in the one file the same
//! statement names. Whether it held at each commit is decided by crag's own
//! reader and verdict over that commit's bytes, the functions a live check
//! answers with. A claim that never held up to a commit (an example, a plan)
//! is not a drift there.
//!
//! At each drift's first commit crag's past reader ([`crate::read::past`])
//! is asked the same question: the reading a session at that commit would
//! have been delivered.

use crate::instruction::statement::StatementKind;
use crate::instruction::INSTRUCTION_FILES;
use crate::onboard::Reference;
use crate::read::past::{objects, Object};
use crate::spec::{Kind, Spec};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// How a drift began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Began {
    /// What the claim names stopped being so while an instruction file
    /// stated it.
    Broke,
    /// An instruction file came to state something that had been so and no
    /// longer was.
    WrittenStale,
}

/// How a drift ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// The instruction files stopped stating the claim.
    Fixed,
    /// What it names came back.
    Restored,
    /// Neither, by the last commit replayed.
    Open,
}

/// What a claim is about, as the totals break drifts down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum About {
    /// A file or directory: `src/index.ts`, or `./scripts/dev.sh` in a
    /// command.
    Path,
    /// A package.json script: `npm run test:unit`.
    Script,
    /// A Makefile target: `make ship`.
    Target,
    /// A name in the file the same statement names: `loadConfig` in
    /// `src/config.ts`.
    Name,
    /// A key of the config file the same statement names.
    Key,
}

impl About {
    pub const ALL: [About; 5] = [
        About::Path,
        About::Script,
        About::Target,
        About::Name,
        About::Key,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            About::Path => "path",
            About::Script => "script",
            About::Target => "make target",
            About::Name => "name in a file",
            About::Key => "config key",
        }
    }
}

/// One claim a statement makes, as the check crag would read it.
#[derive(Debug, Clone)]
struct Claim {
    about: About,
    /// As a person reads it: `npm run build`, `loadConfig in src/config.ts`.
    text: String,
    kind: Kind,
    spec: Spec,
    /// The repo-relative file or directory the check reads.
    target: String,
}

/// One stretch of history in which an instruction file stated what was no
/// longer so.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Drift {
    pub claim: String,
    pub about: About,
    /// The file or directory the claim's check reads.
    pub target: String,
    /// The instruction file and the statement making it when the drift began.
    pub file: String,
    pub statement: String,
    pub began: Began,
    pub ended: Ended,
    /// The commit it began at, and the one it ended at (the last commit
    /// replayed, for an open drift).
    pub from: String,
    pub to: String,
    pub commits: usize,
    pub seconds: i64,
    /// Whether crag's reader, asked at `from`, finds the claim out of date.
    pub seen: bool,
}

/// One repository replayed.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Replay {
    pub repo: String,
    /// The last commit replayed.
    pub rev: String,
    pub commits: usize,
    /// Versions of instruction files read.
    pub versions: usize,
    /// Distinct claims the instruction files made at any commit, by what
    /// they are about.
    pub claims: BTreeMap<About, usize>,
    pub drifts: Vec<Drift>,
}

/// One commit of a first-parent walk, oldest first.
struct Commit {
    id: String,
    time: i64,
    /// `(status, path)`: `A`, `D` or `M`, renames shown as both.
    changes: Vec<(char, String)>,
    /// The blob each change left at its path, beside `changes`; empty for a
    /// deletion.
    blobs: Vec<String>,
}

impl Commit {
    /// The blob this commit left at `path`, when it changed it.
    fn blob(&self, path: &str) -> Option<&str> {
        self.changes
            .iter()
            .position(|(_, p)| p == path)
            .map(|i| self.blobs[i].as_str())
            .filter(|b| !b.is_empty())
    }
}

/// Fetch `blobs` in one request when the repository is a partial clone
/// (`git clone --filter=blob:none`) missing them. Without it every blob a
/// replay reads would be fetched on its own, one round trip each; with it a
/// replay of a large repository needs its history's trees and only the file
/// versions it reads. Nothing happens in a complete clone.
fn prefetch(repo: &Path, blobs: &[&str]) {
    use std::io::Write;
    // The remote a partial clone fetches missing objects from: git marks it
    // `remote.<name>.promisor` (older clones, `extensions.partialclone`).
    let promisor =
        crate::read::git::stdout(&["config", "--get-regexp", r"^remote\..*\.promisor$"], repo)
            .and_then(|out| {
                out.lines()
                    .find(|l| l.ends_with(" true"))
                    .and_then(|l| l.split_whitespace().next())
                    .and_then(|k| k.strip_prefix("remote."))
                    .and_then(|k| k.strip_suffix(".promisor"))
                    .map(str::to_string)
            })
            .or_else(|| crate::read::git::stdout(&["config", "extensions.partialclone"], repo))
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
    let Some(remote) = promisor else {
        return;
    };
    let check = std::process::Command::new("git")
        .args(["cat-file", "--batch-check"])
        .current_dir(repo)
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = check else { return };
    let input: String = blobs.iter().map(|b| format!("{b}\n")).collect();
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    }
    let Ok(out) = child.wait_with_output() else {
        return;
    };
    let missing: Vec<&str> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.ends_with(" missing"))
        .filter_map(|l| l.split_whitespace().next())
        .map(|b| *blobs.iter().find(|x| **x == b).unwrap_or(&""))
        .filter(|b| !b.is_empty())
        .collect();
    if missing.is_empty() {
        return;
    }
    let fetch = std::process::Command::new("git")
        .args([
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            "--filter=blob:none",
            "--stdin",
            &remote,
        ])
        .current_dir(repo)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = fetch else { return };
    let input: String = missing.iter().map(|b| format!("{b}\n")).collect();
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    let _ = child.wait();
}

/// Replay the history of the repository at `repo` up to `rev`.
pub fn replay(repo: &Path, rev: &str) -> anyhow::Result<Replay> {
    if crate::read::gitdir::discover(repo).is_some_and(|r| r.common.join("shallow").exists()) {
        anyhow::bail!(
            "{} is a shallow clone: a drift is read from the whole history",
            repo.display()
        );
    }
    let history = walk(repo, rev)?;
    let Some(last) = history.last() else {
        anyhow::bail!("{rev} has no commits in {}", repo.display());
    };

    // Every version of every instruction file, read in one batch.
    let wanted: Vec<(usize, String)> = history
        .iter()
        .enumerate()
        .flat_map(|(i, c)| {
            c.changes
                .iter()
                .filter(|(s, p)| *s != 'D' && INSTRUCTION_FILES.contains(&p.as_str()))
                .map(move |(_, p)| (i, p.clone()))
        })
        .collect();
    let names: Vec<String> = wanted
        .iter()
        .map(|(i, p)| format!("{}:{p}", history[*i].id))
        .collect();
    let blobs: Vec<&str> = wanted
        .iter()
        .filter_map(|(i, p)| history[*i].blob(p))
        .collect();
    prefetch(repo, &blobs);
    let read = objects(repo, &names, true)
        .ok_or_else(|| anyhow::anyhow!("git cat-file could not read {}", repo.display()))?;
    let mut defs: BTreeMap<String, Claim> = BTreeMap::new();
    let mut versions: HashMap<(usize, String), BTreeMap<String, String>> = HashMap::new();
    for ((i, p), obj) in wanted.into_iter().zip(read) {
        let text = match obj {
            Object::Blob(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            _ => String::new(),
        };
        let mut stated = BTreeMap::new();
        for (key, (claim, statement)) in stated_claims(&text) {
            defs.entry(key.clone()).or_insert(claim);
            stated.insert(key, statement);
        }
        versions.insert((i, p), stated);
    }

    let mut out = Replay {
        repo: crate::paths::slash(repo),
        rev: last.id.clone(),
        commits: history.len(),
        versions: versions.len(),
        claims: BTreeMap::new(),
        drifts: Vec::new(),
    };
    for c in defs.values() {
        *out.claims.entry(c.about).or_default() += 1;
    }

    // Whether each claim held, at each commit it changed.
    let mut events: BTreeMap<usize, Vec<(String, bool)>> = BTreeMap::new();
    for (key, points) in timelines(repo, &history, &defs)? {
        for (i, h) in points {
            events.entry(i).or_default().push((key.clone(), h));
        }
    }

    let mut holds: HashMap<String, bool> = HashMap::new();
    let mut ever: HashSet<String> = HashSet::new();
    // What each instruction file states now: claim → statement.
    let mut docs: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    // Claims stated while they held, since the files began stating them.
    let mut held: HashSet<String> = HashSet::new();
    // Open drifts by claim, with the commit index they began at.
    let mut open: BTreeMap<String, (usize, Drift)> = BTreeMap::new();

    for (i, c) in history.iter().enumerate() {
        for (key, h) in events.remove(&i).unwrap_or_default() {
            if h {
                ever.insert(key.clone());
            }
            holds.insert(key, h);
        }
        for (status, path) in &c.changes {
            if INSTRUCTION_FILES.contains(&path.as_str()) {
                match versions.remove(&(i, path.clone())) {
                    Some(stated) if *status != 'D' => {
                        docs.insert(path.clone(), stated);
                    }
                    _ => {
                        docs.remove(path);
                    }
                }
            }
        }

        let stated: BTreeMap<&str, (&str, &str)> = docs
            .iter()
            .flat_map(|(file, m)| {
                m.iter()
                    .map(move |(k, st)| (k.as_str(), (file.as_str(), st.as_str())))
            })
            .collect();
        let now = |k: &str| holds.get(k).copied().unwrap_or(false);
        let end = |(start, mut d): (usize, Drift), how: Ended, out: &mut Replay| {
            d.ended = how;
            d.to = c.id.clone();
            d.commits = i - start;
            d.seconds = c.time - history[start].time;
            out.drifts.push(d);
        };
        for key in open.keys().cloned().collect::<Vec<_>>() {
            if !stated.contains_key(key.as_str()) {
                end(open.remove(&key).unwrap(), Ended::Fixed, &mut out);
            } else if now(&key) {
                end(open.remove(&key).unwrap(), Ended::Restored, &mut out);
            }
        }
        held.retain(|k| stated.contains_key(k.as_str()));
        for (key, (file, statement)) in stated {
            if now(key) {
                held.insert(key.to_string());
            } else if ever.contains(key) && !open.contains_key(key) {
                let began = if held.remove(key) {
                    Began::Broke
                } else {
                    Began::WrittenStale
                };
                let claim = &defs[key];
                open.insert(
                    key.to_string(),
                    (
                        i,
                        Drift {
                            claim: claim.text.clone(),
                            about: claim.about,
                            target: claim.target.clone(),
                            file: file.to_string(),
                            statement: statement.to_string(),
                            began,
                            ended: Ended::Open,
                            from: c.id.clone(),
                            to: String::new(),
                            commits: 0,
                            seconds: 0,
                            seen: false,
                        },
                    ),
                );
            }
        }
    }
    let last_i = history.len() - 1;
    for (_, (start, mut d)) in std::mem::take(&mut open) {
        d.to = last.id.clone();
        d.commits = last_i - start;
        d.seconds = last.time - history[start].time;
        out.drifts.push(d);
    }

    // What crag's reader says of each claim at the commit its drift began:
    // the reading a session there would have been delivered.
    let by_text: HashMap<(&str, &str), &Claim> = defs
        .values()
        .map(|c| ((c.text.as_str(), c.target.as_str()), c))
        .collect();
    let seen: Vec<bool> = out
        .drifts
        .iter()
        .map(|d| {
            let c = by_text[&(d.claim.as_str(), d.target.as_str())];
            crate::read::past::read_at(repo, &d.from, c.kind, &c.spec)
                .is_some_and(|r| holds_by(c, &r) == Some(false))
        })
        .collect();
    for (d, s) in out.drifts.iter_mut().zip(seen) {
        d.seen = s;
    }
    out.drifts
        .sort_by(|a, b| (&a.from, &a.claim).cmp(&(&b.from, &b.claim)));
    Ok(out)
}

/// Whether a reading says the claim holds (`Some(true)`), no longer holds
/// (`Some(false)`), or cannot say (`None`: a file too large, a document that
/// does not parse), by crag's own verdict.
fn holds_by(c: &Claim, r: &crate::reply::CheckResult) -> Option<bool> {
    use crate::verdict::Verdict;
    let previous = crate::reply::PreviousResult {
        outcome: r.outcome,
        reply: r.reply.clone(),
        holds: None,
    };
    match crate::verdict::verdict(c.kind, &c.spec, Some(&previous), None) {
        Verdict::Holds => Some(true),
        Verdict::Stale => Some(false),
        _ => None,
    }
}

/// Each claim's timeline: the commits at which whether it held changed.
///
/// A path holds while any file exists at or under it, counted from the
/// walk's added and deleted files. A claim about a file's content is read by
/// crag's own reader ([`crate::read::file::answer`]) on every version of that
/// file, one `git cat-file` process per file.
fn timelines(
    repo: &Path,
    history: &[Commit],
    defs: &BTreeMap<String, Claim>,
) -> anyhow::Result<BTreeMap<String, Vec<(usize, bool)>>> {
    let mut out: BTreeMap<String, Vec<(usize, bool)>> = BTreeMap::new();
    let mut push = |key: &str, i: usize, h: bool| {
        let line = out.entry(key.to_string()).or_default();
        if line.last().map(|(_, l)| *l) != Some(h) {
            line.push((i, h));
        }
    };

    // Paths: how many files exist at or under each.
    let mut paths: HashMap<&str, Vec<&str>> = HashMap::new();
    for (k, c) in defs.iter().filter(|(_, c)| c.kind == Kind::Path) {
        paths.entry(c.target.as_str()).or_default().push(k.as_str());
    }
    let mut files: HashMap<&str, i64> = paths.keys().map(|p| (*p, 0)).collect();
    for (i, c) in history.iter().enumerate() {
        for (status, path) in &c.changes {
            let step = match status {
                'A' => 1,
                'D' => -1,
                _ => continue,
            };
            for at in ancestors(path) {
                if let Some(n) = files.get_mut(at) {
                    *n += step;
                    for key in &paths[at] {
                        push(key, i, *n > 0);
                    }
                }
            }
        }
    }

    // Content: every version of each file a claim reads.
    let mut by_file: BTreeMap<&str, Vec<(&str, &Claim)>> = BTreeMap::new();
    for (k, c) in defs.iter().filter(|(_, c)| c.kind != Kind::Path) {
        by_file
            .entry(c.target.as_str())
            .or_default()
            .push((k.as_str(), c));
    }
    let blobs: Vec<&str> = history
        .iter()
        .flat_map(|c| by_file.keys().filter_map(|f| c.blob(f)))
        .collect();
    prefetch(repo, &blobs);
    for (file, claims) in by_file {
        let Some(target) = crate::read::file::target(file) else {
            continue;
        };
        let changed: Vec<(usize, char)> = history
            .iter()
            .enumerate()
            .flat_map(|(i, c)| {
                c.changes
                    .iter()
                    .filter(|(_, p)| p == file)
                    .map(move |(s, _)| (i, *s))
            })
            .collect();
        let names: Vec<String> = changed
            .iter()
            .filter(|(_, s)| *s != 'D')
            .map(|(i, _)| format!("{}:{file}", history[*i].id))
            .collect();
        let mut read = objects(repo, &names, true)
            .ok_or_else(|| anyhow::anyhow!("git cat-file could not read {file}"))?
            .into_iter();
        for (i, status) in changed {
            let found = if status == 'D' {
                crate::read::file::Found::Missing
            } else {
                match read.next() {
                    Some(Object::Blob(Some(bytes))) => crate::read::file::Found::File(bytes),
                    Some(Object::Tree) => crate::read::file::Found::Directory,
                    _ => crate::read::file::Found::Missing,
                }
            };
            for (key, c) in &claims {
                let receipt = crate::read::file::receipt(c.kind, &c.spec, file);
                let r = crate::read::file::answer(c.kind, &c.spec, &target, found.clone(), receipt);
                if let Some(h) = holds_by(c, &r) {
                    push(key, i, h);
                }
            }
        }
    }
    Ok(out)
}

/// The first-parent history up to `rev`, oldest first, with what each commit
/// added, deleted and modified. One git process.
fn walk(repo: &Path, rev: &str) -> anyhow::Result<Vec<Commit>> {
    let out = crate::read::git::run(
        &[
            "-c",
            "core.quotePath=false",
            "log",
            "--first-parent",
            "--diff-merges=first-parent",
            "--reverse",
            "--no-renames",
            "--raw",
            "--no-abbrev",
            "--format=%x00%H%x09%ct",
            rev,
            "--",
        ],
        repo,
    )?;
    if !out.status.success() {
        anyhow::bail!(
            "git log {rev} failed in {}: {}",
            repo.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .split('\0')
        .filter(|b| !b.trim().is_empty())
        .filter_map(|block| {
            let mut lines = block.lines();
            let (id, time) = lines.next()?.split_once('\t')?;
            // `:100644 100644 <old> <new> M\tpath`
            let (changes, blobs) = lines
                .filter_map(|l| {
                    let (meta, path) = l.split_once('\t')?;
                    let fields: Vec<&str> = meta.split_whitespace().collect();
                    let s = fields.get(4)?.chars().next()?;
                    let blob = if s == 'D' { "" } else { fields.get(3)? };
                    matches!(s, 'A' | 'D' | 'M').then(|| ((s, path.to_string()), blob.to_string()))
                })
                .unzip();
            Some(Commit {
                id: id.to_string(),
                time: time.trim().parse().unwrap_or(0),
                changes,
                blobs,
            })
        })
        .collect())
}

/// Every claim an instruction file's statements make, keyed by the check
/// that reads it, each with the first statement making it.
fn stated_claims(text: &str) -> BTreeMap<String, (Claim, String)> {
    let mut out = BTreeMap::new();
    for section in crate::instruction::section::split(text) {
        for st in &section.statements {
            for c in claims(&st.text, st.kind) {
                let key = format!("{} {}", c.kind.as_str(), c.spec.0);
                out.entry(key).or_insert_with(|| (c, st.text.clone()));
            }
        }
    }
    out
}

/// The claims one statement makes that history can answer: what the first
/// look reads (a path, a script, a make target), a path a command runs, and
/// a name or key in the one file the statement names.
fn claims(text: &str, kind: StatementKind) -> Vec<Claim> {
    let mut out = Vec::new();
    let mut files: Vec<String> = Vec::new();
    for r in crate::onboard::references(text, kind) {
        match r {
            Reference::Path(p) => {
                if has_extension(&p) {
                    files.push(p.clone());
                }
                out.push(path_claim(p));
            }
            // A script name with a dot is a key no dotted lookup can reach.
            Reference::Script(_, name) if name.contains('.') => {}
            Reference::Script(tool, name) => out.push(Claim {
                about: About::Script,
                text: format!("{tool} run {name}"),
                kind: Kind::ConfigKey,
                spec: Spec(serde_json::json!({
                    "path": "package.json",
                    "key": format!("scripts.{name}"),
                })),
                target: "package.json".into(),
            }),
            Reference::Target(name) => out.push(Claim {
                about: About::Target,
                text: format!("make {name}"),
                kind: Kind::FileContains,
                spec: Spec(serde_json::json!({
                    "path": "Makefile",
                    "pattern": format!(r"^([^\s#][^:=]*\s)?{}(\s[^:=]*)?:([^=]|$)", regex::escape(&name)),
                    "mode": "regex",
                })),
                target: "Makefile".into(),
            }),
        }
    }
    // What a command runs: `./scripts/dev.sh`, `python tools/gen.py`.
    let commands: Vec<&str> = if kind == StatementKind::Command {
        vec![text]
    } else {
        crate::onboard::backticked(text)
            .into_iter()
            .filter(|s| s.trim().contains(' '))
            .collect()
    };
    for cmd in commands {
        for (n, word) in cmd.split_whitespace().enumerate() {
            let word = word.trim_end_matches([';', ',']);
            let runs = n > 0 || word.starts_with("./");
            if runs && word.contains('/') && crate::onboard::looks_like_path(word) {
                let p = word
                    .trim_start_matches("./")
                    .trim_end_matches('/')
                    .to_string();
                if !out.iter().any(|c| c.kind == Kind::Path && c.target == p) {
                    out.push(path_claim(p));
                }
            }
        }
    }
    // A name or key in the one file the statement names.
    files.sort();
    files.dedup();
    if let [file] = files.as_slice() {
        let config = matches!(
            file.rsplit('.').next(),
            Some("json" | "toml" | "yaml" | "yml")
        );
        for span in crate::onboard::backticked(text) {
            let span = span.trim().trim_end_matches("()");
            if config && is_key_path(span) {
                out.push(Claim {
                    about: About::Key,
                    text: format!("{span} in {file}"),
                    kind: Kind::ConfigKey,
                    spec: Spec(serde_json::json!({ "path": file, "key": span })),
                    target: file.clone(),
                });
            } else if is_identifier(span) {
                out.push(Claim {
                    about: About::Name,
                    text: format!("{span} in {file}"),
                    kind: Kind::FileContains,
                    spec: Spec(serde_json::json!({ "path": file, "pattern": span })),
                    target: file.clone(),
                });
            }
        }
    }
    out
}

fn path_claim(p: String) -> Claim {
    Claim {
        about: About::Path,
        text: p.clone(),
        kind: Kind::Path,
        spec: Spec(serde_json::json!({ "path": p })),
        target: p,
    }
}

/// `src/config.ts`, not `src/` or `.github`: a path naming one file.
fn has_extension(p: &str) -> bool {
    p.rsplit('/')
        .next()
        .and_then(|last| last.rsplit_once('.'))
        .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
}

/// A name a reader can find in a file and a person would not write as a
/// plain word: four or more characters of letters, digits and `_`, with an
/// `_` or a lower-to-upper step (`loadConfig`, `user_id`, `DATABASE_URL`,
/// `UserService`).
fn is_identifier(s: &str) -> bool {
    let ok = s.len() >= 4
        && s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let step = s
        .as_bytes()
        .windows(2)
        .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
    ok && (s.contains('_') || step)
}

/// `compilerOptions.strict`: two or more name parts joined by `.`.
fn is_key_path(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

/// `a/b/c.rs`, then `a/b`, then `a`: the path and every directory above it.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |p| p.rsplit_once('/').map(|(head, _)| head))
}

/// Every replay together.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Totals {
    pub repos: usize,
    pub commits: usize,
    pub versions: usize,
    pub claims: usize,
    pub drifts: usize,
    /// Drifts and confirmed drifts by what the claim is about.
    pub by_about: BTreeMap<About, (usize, usize)>,
    /// The commits drifts began at: one deletion that leaves five named
    /// paths behind is five drifts and one event.
    pub events: usize,
    pub broke: usize,
    pub written_stale: usize,
    pub fixed: usize,
    pub restored: usize,
    pub open: usize,
    /// Confirmed drifts (fixed or restored) crag's past reader saw at their
    /// first commit.
    pub confirmed_seen: usize,
    /// How long a fixed drift stayed in the files: median and 90th
    /// percentile, in days and in commits.
    pub fixed_days_median: Option<f64>,
    pub fixed_days_p90: Option<f64>,
    pub fixed_commits_median: Option<usize>,
}

pub fn totals(replays: &[Replay]) -> Totals {
    let drifts: Vec<&Drift> = replays.iter().flat_map(|r| &r.drifts).collect();
    let count = |f: &dyn Fn(&Drift) -> bool| drifts.iter().filter(|d| f(d)).count();
    let mut days: Vec<f64> = drifts
        .iter()
        .filter(|d| d.ended == Ended::Fixed)
        .map(|d| d.seconds as f64 / 86_400.0)
        .collect();
    days.sort_by(f64::total_cmp);
    let mut commits: Vec<usize> = drifts
        .iter()
        .filter(|d| d.ended == Ended::Fixed)
        .map(|d| d.commits)
        .collect();
    commits.sort_unstable();
    let at = |q: f64, n: usize| ((n as f64 - 1.0) * q).round() as usize;
    Totals {
        repos: replays.len(),
        commits: replays.iter().map(|r| r.commits).sum(),
        versions: replays.iter().map(|r| r.versions).sum(),
        claims: replays.iter().flat_map(|r| r.claims.values()).sum(),
        drifts: drifts.len(),
        by_about: {
            let mut m: BTreeMap<About, (usize, usize)> = BTreeMap::new();
            for d in &drifts {
                let e = m.entry(d.about).or_default();
                e.0 += 1;
                if d.ended != Ended::Open {
                    e.1 += 1;
                }
            }
            m
        },
        events: replays
            .iter()
            .flat_map(|r| r.drifts.iter().map(move |d| (&r.repo, &d.from)))
            .collect::<HashSet<_>>()
            .len(),
        broke: count(&|d| d.began == Began::Broke),
        written_stale: count(&|d| d.began == Began::WrittenStale),
        fixed: count(&|d| d.ended == Ended::Fixed),
        restored: count(&|d| d.ended == Ended::Restored),
        open: count(&|d| d.ended == Ended::Open),
        confirmed_seen: count(&|d| d.ended != Ended::Open && d.seen),
        fixed_days_median: (!days.is_empty()).then(|| days[at(0.5, days.len())]),
        fixed_days_p90: (!days.is_empty()).then(|| days[at(0.9, days.len())]),
        fixed_commits_median: (!commits.is_empty()).then(|| commits[at(0.5, commits.len())]),
    }
}

/// The replays as a person reads them.
pub fn render(replays: &[Replay], t: &Totals) -> String {
    use crate::verdict::plural;
    let mut out = format!(
        "crag bench: {}, {}, {} of instruction files, {} they made\n\n",
        plural(t.repos, "repository"),
        plural(t.commits, "commit"),
        plural(t.versions, "version"),
        plural(t.claims, "claim"),
    );
    let confirmed = t.fixed + t.restored;
    out.push_str(&format!(
        "drift      {} stated while no longer so, begun in {}\n\
         \x20          {} broke under the line · {} written about something already gone\n",
        plural(t.drifts, "claim"),
        plural(t.events, "commit"),
        t.broke,
        t.written_stale
    ));
    let kinds: Vec<String> = About::ALL
        .iter()
        .filter_map(|a| {
            t.by_about
                .get(a)
                .map(|(n, c)| format!("{n} {} ({c} confirmed)", a.as_str()))
        })
        .collect();
    if !kinds.is_empty() {
        out.push_str(&format!("about      {}\n", kinds.join(" · ")));
    }
    out.push_str(&format!(
        "confirmed  {confirmed} by what a person did next: {} fixed the line · {} made it so again\n\
         \x20          {} still open at the last commit, not counted as confirmed\n",
        t.fixed, t.restored, t.open
    ));
    if let (Some(m), Some(p), Some(c)) = (
        t.fixed_days_median,
        t.fixed_days_p90,
        t.fixed_commits_median,
    ) {
        out.push_str(&format!(
            "unseen     a fixed one stayed in the files a median {} ({} commits), 90th percentile {}\n",
            days(m),
            c,
            days(p)
        ));
    }
    out.push_str(&format!(
        "crag       names {} of {confirmed} at the commit it began: its reader, run there, finds it no longer so\n",
        t.confirmed_seen
    ));
    for r in replays {
        let fixed = r.drifts.iter().filter(|d| d.ended == Ended::Fixed).count();
        out.push_str(&format!(
            "\n  {}  {} · {} · {} drifts, {fixed} fixed",
            r.repo.rsplit('/').next().unwrap_or(&r.repo),
            plural(r.commits, "commit"),
            plural(r.claims.values().sum(), "claim"),
            r.drifts.len()
        ));
    }
    out.push('\n');
    out
}

/// `3 days`, `5 hours`, `40 minutes`.
fn days(d: f64) -> String {
    if d >= 1.0 {
        crate::verdict::plural(d.round() as usize, "day")
    } else if d * 24.0 >= 1.0 {
        crate::verdict::plural((d * 24.0).round() as usize, "hour")
    } else {
        crate::verdict::plural((d * 1440.0).round().max(1.0) as usize, "minute")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn a_drift_is_fixed_restored_or_open_and_an_example_is_none() {
        let root = std::env::temp_dir().join(format!("crag-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        write(&root, "src/a.ts", "a\n");
        write(&root, "src/b.ts", "b\n");
        write(&root, "lib/c/x.ts", "c\n");
        write(
            &root,
            "AGENTS.md",
            "- Entry is `src/a.ts`.\n- Helpers in `src/b.ts`.\n- Core under `lib/c/`.\n\
             - An example: `src/never.ts`.\n",
        );
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "one"]);
        // Each path the file names is removed while it still names it.
        git(&root, &["rm", "-q", "src/a.ts", "src/b.ts", "lib/c/x.ts"]);
        git(&root, &["commit", "-qm", "two"]);
        // A person fixes the line about src/a.ts; src/b.ts comes back.
        write(
            &root,
            "AGENTS.md",
            "- Entry is `src/main.ts`.\n- Helpers in `src/b.ts`.\n- Core under `lib/c/`.\n\
             - An example: `src/never.ts`.\n",
        );
        write(&root, "src/b.ts", "b\n");
        write(&root, "src/main.ts", "m\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "three"]);

        let r = replay(&root, "HEAD").unwrap();
        assert_eq!((r.commits, r.versions), (3, 2));
        let by = |p: &str| r.drifts.iter().find(|d| d.claim == p).cloned();
        let a = by("src/a.ts").unwrap();
        assert_eq!(
            (a.began, a.ended, a.commits, a.seen),
            (Began::Broke, Ended::Fixed, 1, true)
        );
        assert_eq!(a.statement, "Entry is `src/a.ts`.");
        assert_eq!(by("src/b.ts").unwrap().ended, Ended::Restored);
        let c = by("lib/c").unwrap();
        assert_eq!((c.ended, c.commits), (Ended::Open, 1));
        // Never in the history: an example, not a drift.
        assert!(by("src/never.ts").is_none());
        assert!(by("src/main.ts").is_none());
        assert_eq!(r.drifts.len(), 3);

        let t = totals(std::slice::from_ref(&r));
        assert_eq!(
            (
                t.drifts,
                t.events,
                t.broke,
                t.fixed,
                t.restored,
                t.open,
                t.confirmed_seen
            ),
            (3, 1, 3, 1, 1, 1, 2)
        );
        let shown = render(&[r], &t);
        assert!(
            shown.contains(
                "confirmed  2 by what a person did next: 1 fixed the line · 1 made it so again"
            ),
            "{shown}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_line_written_about_a_path_already_gone_is_written_stale() {
        let root = std::env::temp_dir().join(format!("crag-bench-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        write(&root, "old/x.rs", "x\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "one"]);
        git(&root, &["rm", "-q", "old/x.rs"]);
        write(&root, "keep.txt", "k\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "two"]);
        write(&root, "CLAUDE.md", "Read `old/x.rs` first.\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "three"]);
        let r = replay(&root, "HEAD").unwrap();
        assert_eq!(r.drifts.len(), 1);
        assert_eq!(
            (r.drifts[0].began, r.drifts[0].ended),
            (Began::WrittenStale, Ended::Open)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_script_a_target_a_name_a_key_and_a_command_path_each_drift() {
        let root = std::env::temp_dir().join(format!("crag-bench-kinds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        write(
            &root,
            "package.json",
            r#"{"scripts":{"test:unit":"x","dev":"y"}}"#,
        );
        write(&root, "Makefile", "ship: build\n\tdo\nVAR := 1\n");
        write(&root, "src/config.ts", "export function loadConfig() {}\n");
        write(
            &root,
            "tsconfig.json",
            r#"{"compilerOptions":{"strict":true}}"#,
        );
        write(&root, "scripts/dev.sh", "echo\n");
        write(
            &root,
            "AGENTS.md",
            "- Test with `npm run test:unit`.\n- Release with `make ship`.\n\
             - Config is read by `loadConfig` in `src/config.ts`.\n\
             - `compilerOptions.strict` is on in `tsconfig.json`.\n\
             - Start with `sh scripts/dev.sh`.\n- Not a target: `make VAR`.\n",
        );
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "one"]);
        write(
            &root,
            "package.json",
            r#"{"scripts":{"test":"x","dev":"y"}}"#,
        );
        write(&root, "Makefile", "release: build\n\tdo\nVAR := 1\n");
        write(
            &root,
            "src/config.ts",
            "export function readSettings() {}\n",
        );
        write(&root, "tsconfig.json", r#"{"compilerOptions":{}}"#);
        git(&root, &["rm", "-q", "scripts/dev.sh"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "two"]);

        let r = replay(&root, "HEAD").unwrap();
        let got: Vec<(&str, About, bool)> = r
            .drifts
            .iter()
            .map(|d| (d.claim.as_str(), d.about, d.seen))
            .collect();
        for want in [
            ("npm run test:unit", About::Script),
            ("make ship", About::Target),
            ("loadConfig in src/config.ts", About::Name),
            ("compilerOptions.strict in tsconfig.json", About::Key),
            ("scripts/dev.sh", About::Path),
        ] {
            assert!(
                got.contains(&(want.0, want.1, true)),
                "{want:?} not seen in {got:?}"
            );
        }
        assert_eq!(r.drifts.len(), 5, "{got:?}");
        assert!(r.drifts.iter().all(|d| d.began == Began::Broke));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ancestors_walk_up_to_the_top() {
        assert_eq!(
            ancestors("a/b/c.rs").collect::<Vec<_>>(),
            vec!["a/b/c.rs", "a/b", "a"]
        );
        assert_eq!(ancestors("x").collect::<Vec<_>>(), vec!["x"]);
    }
}
