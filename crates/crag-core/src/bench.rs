//! `crag bench`: how often instruction files go on naming what is gone, and
//! whether crag's reader sees it, replayed over real git history.
//!
//! The ground truth is not a label anyone wrote. It is what the repository's
//! own history records:
//!
//! * a path an instruction file names is removed while the file still names
//!   it (or the file comes to name a path that was removed before): a
//!   **drift** starts at that commit;
//! * it ends when a person edits the instruction files so they no longer name
//!   the path (**fixed**), or the path comes back (**restored**); otherwise it
//!   is still **open** at the last commit replayed.
//!
//! A drift that was fixed or restored is confirmed by what someone did. An
//! open one is not: it may be a line that names a removed path on purpose
//! ("`old.ts` was removed"), so it is counted apart and never as a catch.
//!
//! At each drift's first commit crag's own reader ([`crate::read::past`])
//! is asked whether the path is there: the reading a session at that commit
//! would have been delivered. The replay and the reader decide "gone" from
//! different evidence (the walk's added and deleted files, the commit's
//! tree), so `seen` is the reader agreeing with history, and the stretch a
//! drift stayed in the files is what crag would have cut to one commit.
//!
//! The paths come from the statements crag splits an instruction file into
//! ([`crate::instruction::section::split`]) by the same rule as the first
//! look ([`crate::onboard`]): backticked, relative, with a directory or a
//! known extension. A path never in the history up to a commit (an example,
//! a plan) is not a drift there, as the first look does not report it.

use crate::instruction::INSTRUCTION_FILES;
use crate::read::past::{objects, Object};
use crate::spec::{Kind, Spec};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// How a drift began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Began {
    /// The path was removed while an instruction file named it.
    Broke,
    /// An instruction file came to name a path already removed.
    WrittenStale,
}

/// How a drift ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// The instruction files stopped naming the path.
    Fixed,
    /// The path came back.
    Restored,
    /// Neither, by the last commit replayed.
    Open,
}

/// One stretch of history in which an instruction file named a gone path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Drift {
    pub path: String,
    /// The instruction file and the statement naming it when the drift began.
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
    /// Whether crag's reader, at `from`, found the path missing.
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
    /// Distinct paths the instruction files named, at any commit.
    pub paths: usize,
    pub drifts: Vec<Drift>,
}

/// One commit of a first-parent walk, oldest first.
struct Commit {
    id: String,
    time: i64,
    /// `(status, path)`: `A`, `D` or `M`, renames shown as both.
    changes: Vec<(char, String)>,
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
    let read = objects(repo, &names, true)
        .ok_or_else(|| anyhow::anyhow!("git cat-file could not read {}", repo.display()))?;
    let mut versions: HashMap<(usize, String), BTreeMap<String, String>> = HashMap::new();
    for ((i, p), obj) in wanted.into_iter().zip(read) {
        let text = match obj {
            Object::Blob(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            _ => String::new(),
        };
        versions.insert((i, p), named_paths(&text));
    }
    let all: HashSet<String> = versions.values().flat_map(|m| m.keys().cloned()).collect();

    let mut out = Replay {
        repo: crate::paths::slash(repo),
        rev: last.id.clone(),
        commits: history.len(),
        versions: versions.len(),
        paths: all.len(),
        drifts: Vec::new(),
    };

    // How many files exist at or under each named path, and which have ever.
    let mut files: HashMap<&str, i64> = all.iter().map(|p| (p.as_str(), 0)).collect();
    let mut ever: HashSet<String> = HashSet::new();
    // What each instruction file names now: path → statement.
    let mut docs: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    // Paths named while they existed, since the files began naming them.
    let mut held: HashSet<String> = HashSet::new();
    // Open drifts by path, with the commit index they began at.
    let mut open: BTreeMap<String, (usize, Drift)> = BTreeMap::new();

    for (i, c) in history.iter().enumerate() {
        for (status, path) in &c.changes {
            let step = match status {
                'A' => 1,
                'D' => -1,
                _ => 0,
            };
            if step != 0 {
                for at in ancestors(path) {
                    if let Some(n) = files.get_mut(at) {
                        *n += step;
                        if *n > 0 {
                            ever.insert(at.to_string());
                        }
                    }
                }
            }
            if INSTRUCTION_FILES.contains(&path.as_str()) {
                match versions.remove(&(i, path.clone())) {
                    Some(named) if *status != 'D' => {
                        docs.insert(path.clone(), named);
                    }
                    _ => {
                        docs.remove(path);
                    }
                }
            }
        }

        let named: BTreeMap<&str, (&str, &str)> = docs
            .iter()
            .flat_map(|(file, m)| {
                m.iter()
                    .map(move |(p, st)| (p.as_str(), (file.as_str(), st.as_str())))
            })
            .collect();
        let end = |(start, mut d): (usize, Drift), how: Ended, out: &mut Replay| {
            d.ended = how;
            d.to = c.id.clone();
            d.commits = i - start;
            d.seconds = c.time - history[start].time;
            out.drifts.push(d);
        };
        for path in open.keys().cloned().collect::<Vec<_>>() {
            if !named.contains_key(path.as_str()) {
                end(open.remove(&path).unwrap(), Ended::Fixed, &mut out);
            } else if files[path.as_str()] > 0 {
                end(open.remove(&path).unwrap(), Ended::Restored, &mut out);
            }
        }
        held.retain(|p| named.contains_key(p.as_str()));
        for (path, (file, statement)) in named {
            if files[path] > 0 {
                held.insert(path.to_string());
            } else if ever.contains(path) && !open.contains_key(path) {
                let began = if held.remove(path) {
                    Began::Broke
                } else {
                    Began::WrittenStale
                };
                open.insert(
                    path.to_string(),
                    (
                        i,
                        Drift {
                            path: path.to_string(),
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
    for (start, mut d) in std::mem::take(&mut open).into_values() {
        d.to = last.id.clone();
        d.commits = last_i - start;
        d.seconds = last.time - history[start].time;
        out.drifts.push(d);
    }

    // What crag's reader says of each path at the commit its drift began.
    for d in &mut out.drifts {
        let spec = Spec(serde_json::json!({ "path": d.path }));
        d.seen = crate::read::past::read_at(repo, &d.from, Kind::Path, &spec)
            .is_some_and(|r| r.outcome == crate::reply::Outcome::Missing);
    }
    out.drifts
        .sort_by(|a, b| (&a.from, &a.path).cmp(&(&b.from, &b.path)));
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
            "--name-status",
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
            let changes = lines
                .filter_map(|l| {
                    let (status, path) = l.split_once('\t')?;
                    let s = status.chars().next()?;
                    matches!(s, 'A' | 'D' | 'M').then(|| (s, path.to_string()))
                })
                .collect();
            Some(Commit {
                id: id.to_string(),
                time: time.trim().parse().unwrap_or(0),
                changes,
            })
        })
        .collect())
}

/// The paths an instruction file's statements name, each with the first
/// statement naming it.
fn named_paths(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for section in crate::instruction::section::split(text) {
        for st in &section.statements {
            for path in crate::onboard::named_paths(&st.text, st.kind) {
                out.entry(path).or_insert_with(|| st.text.clone());
            }
        }
    }
    out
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
    pub paths: usize,
    pub drifts: usize,
    /// The commits drifts began at: one deletion that leaves five named
    /// paths behind is five drifts and one event.
    pub events: usize,
    pub broke: usize,
    pub written_stale: usize,
    pub fixed: usize,
    pub restored: usize,
    pub open: usize,
    /// Confirmed drifts (fixed or restored) crag's reader saw at their first
    /// commit.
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
        paths: replays.iter().map(|r| r.paths).sum(),
        drifts: drifts.len(),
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
        "crag bench: {}, {}, {} of instruction files, {} named\n\n",
        plural(t.repos, "repository"),
        plural(t.commits, "commit"),
        plural(t.versions, "version"),
        plural(t.paths, "path"),
    );
    let confirmed = t.fixed + t.restored;
    out.push_str(&format!(
        "drift      {} named while gone, begun in {}\n\
         \x20          {} broke under the line · {} written about a path already gone\n",
        plural(t.drifts, "path"),
        plural(t.events, "commit"),
        t.broke,
        t.written_stale
    ));
    out.push_str(&format!(
        "confirmed  {confirmed} by what a person did next: {} fixed the line · {} restored the path\n\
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
        "crag       names {} of {confirmed} at the commit it began: its reader, run there, finds the path missing\n",
        t.confirmed_seen
    ));
    for r in replays {
        let fixed = r.drifts.iter().filter(|d| d.ended == Ended::Fixed).count();
        out.push_str(&format!(
            "\n  {}  {} · {} · {} drifts, {fixed} fixed",
            r.repo.rsplit('/').next().unwrap_or(&r.repo),
            plural(r.commits, "commit"),
            plural(r.paths, "path"),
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
        let by = |p: &str| r.drifts.iter().find(|d| d.path == p).cloned();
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
                "confirmed  2 by what a person did next: 1 fixed the line · 1 restored the path"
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
    fn ancestors_walk_up_to_the_top() {
        assert_eq!(
            ancestors("a/b/c.rs").collect::<Vec<_>>(),
            vec!["a/b/c.rs", "a/b", "a"]
        );
        assert_eq!(ancestors("x").collect::<Vec<_>>(), vec!["x"]);
    }
}
