//! The first look: what a repository's instruction files name, checked with
//! no agent and no model.
//!
//! An instruction file names things a machine can look at: a path in
//! backticks, `npm run <script>`, `make <target>`. This module finds those
//! references and reads each one. It reports a reference as `CHANGED` only
//! with proof: the thing is not there now AND git shows the commit that took
//! it away. A reference that is missing and was never in the history (an
//! example, a plan, a typo) proves nothing and is not reported at all. So
//! everything this scan says is something it saw, with where and when.

use crate::fact::Fact;
use crate::instruction::statement::StatementKind;
use crate::read::whereabouts::{CommitRef, Whereabouts};
use crate::spec::{Kind, Spec};
use std::path::Path;

/// One reference an instruction file makes, and what was seen of it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Finding {
    /// The instruction file, repo-relative.
    pub file: String,
    /// The statement's first line.
    pub line: usize,
    /// The statement, as written.
    pub statement: String,
    /// What it names: `src/index.ts`, `npm run test:unit`, `make ship`.
    pub reference: String,
    #[serde(serialize_with = "fact_str")]
    pub fact: Fact,
    /// What was seen, in one sentence.
    pub observed: String,
}

fn fact_str<S: serde::Serializer>(f: &Fact, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(f.as_str())
}

/// Everything the scan of one repository found.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Scan {
    /// Each instruction file read, with how many statements it has.
    pub files: Vec<(String, usize)>,
    pub findings: Vec<Finding>,
}

impl Scan {
    pub fn count(&self, fact: Fact) -> usize {
        self.findings.iter().filter(|f| f.fact == fact).count()
    }
}

/// Scan the instruction files of the repository at `root`.
pub fn scan(root: &Path) -> Scan {
    let mut out = Scan::default();
    let scripts = Manifest::read(root, "package.json", script_names);
    let targets = Manifest::read(root, "Makefile", make_targets);
    for file in crate::instruction::scan(root) {
        let statements: Vec<_> = file
            .sections
            .iter()
            .flat_map(|s| s.statements.iter())
            .collect();
        out.files.push((file.path.clone(), statements.len()));
        let mut seen: Vec<String> = Vec::new();
        for st in statements {
            for r in references(&st.text, st.kind) {
                if seen.contains(&r.text()) {
                    continue;
                }
                let looked = match &r {
                    Reference::Path(p) => look_path(root, p),
                    Reference::Script(tool, name) => scripts
                        .as_ref()
                        .and_then(|m| m.look(root, name, &format!("{tool} run {name}"))),
                    Reference::Target(name) => targets
                        .as_ref()
                        .and_then(|m| m.look(root, name, &format!("make {name}"))),
                };
                if let Some((fact, observed)) = looked {
                    seen.push(r.text());
                    out.findings.push(Finding {
                        file: file.path.clone(),
                        line: st.first_line(),
                        statement: st.text.clone(),
                        reference: r.text(),
                        fact,
                        observed,
                    });
                }
            }
        }
    }
    out
}

/// What a statement can name that the scan reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reference {
    Path(String),
    /// `npm`/`pnpm`/`yarn`/`bun` and the script.
    Script(&'static str, String),
    Target(String),
}

impl Reference {
    fn text(&self) -> String {
        match self {
            Reference::Path(p) => p.clone(),
            Reference::Script(tool, s) => format!("{tool} run {s}"),
            Reference::Target(t) => format!("make {t}"),
        }
    }
}

/// The references in one statement: commands in a fenced block or in
/// backticks, and paths in backticks.
pub(crate) fn references(text: &str, kind: StatementKind) -> Vec<Reference> {
    let mut spans: Vec<&str> = if kind == StatementKind::Command {
        vec![text]
    } else {
        backticked(text)
    };
    spans.retain(|s| !s.trim().is_empty());
    let mut out = Vec::new();
    for span in spans {
        let span = span.trim();
        if let Some(r) = command(span) {
            out.push(r);
        } else if kind != StatementKind::Command && looks_like_path(span) {
            out.push(Reference::Path(
                span.trim_start_matches("./")
                    .trim_end_matches('/')
                    .to_string(),
            ));
        }
    }
    out
}

/// The repository paths one statement names, by the rule [`scan`] reads them
/// with; `crag bench` replays the same rule over history.
pub fn named_paths(text: &str, kind: StatementKind) -> Vec<String> {
    references(text, kind)
        .into_iter()
        .filter_map(|r| match r {
            Reference::Path(p) => Some(p),
            _ => None,
        })
        .collect()
}

/// The text between each pair of backticks.
pub(crate) fn backticked(text: &str) -> Vec<&str> {
    let parts: Vec<&str> = text.split('`').collect();
    parts.iter().skip(1).step_by(2).copied().collect()
}

/// `npm run x`, `pnpm x`, `yarn run x`, `bun run x`, `make x`, at the start
/// of a command line.
fn command(span: &str) -> Option<Reference> {
    let words: Vec<&str> = span.split_whitespace().collect();
    let name_ok = |n: &str| {
        !n.is_empty()
            && !n.starts_with('-')
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'))
    };
    match words.as_slice() {
        ["npm", "run", name, ..] if name_ok(name) => {
            Some(Reference::Script("npm", name.to_string()))
        }
        ["pnpm", "run", name, ..] if name_ok(name) => {
            Some(Reference::Script("pnpm", name.to_string()))
        }
        ["yarn", "run", name, ..] if name_ok(name) => {
            Some(Reference::Script("yarn", name.to_string()))
        }
        ["bun", "run", name, ..] if name_ok(name) => {
            Some(Reference::Script("bun", name.to_string()))
        }
        ["make", name, ..] if name_ok(name) && !name.contains('=') => {
            Some(Reference::Target(name.to_string()))
        }
        _ => None,
    }
}

/// File extensions a backticked word is read as a path for.
const PATH_EXTENSIONS: &[&str] = &[
    "md", "ts", "tsx", "js", "jsx", "mjs", "cjs", "rs", "py", "go", "java", "kt", "rb", "php",
    "cs", "c", "h", "cpp", "hpp", "swift", "toml", "json", "yaml", "yml", "lock", "sh", "sql",
    "css", "scss", "html", "vue", "svelte", "env", "ini", "cfg", "txt", "xml", "gradle",
];

/// Whether a backticked span names a path in the repository: one word,
/// relative, with a directory or a known extension, and no glob, variable,
/// placeholder or scheme in it.
pub(crate) fn looks_like_path(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 200
        || s.contains(char::is_whitespace)
        || s.contains("://")
        || s.starts_with('/')
        || s.starts_with('~')
        || s.starts_with('-')
        || s.as_bytes().get(1) == Some(&b':')
        || s.chars().any(|c| "*?{}[]<>$%|\"'(),;=@!#&\\".contains(c))
    {
        return false;
    }
    let last = s.trim_end_matches('/').rsplit('/').next().unwrap_or(s);
    let has_ext = last
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && PATH_EXTENSIONS.contains(&ext));
    let dotfile = last.starts_with('.') && last.len() > 1;
    (s.contains('/') || has_ext || dotfile) && !s.contains("..")
}

/// A path: there now (`HOLDS`), or gone with the commit that removed it
/// (`CHANGED`); `None` when it is missing and the history never had it.
fn look_path(root: &Path, rel: &str) -> Option<(Fact, String)> {
    if root.join(rel).exists() {
        return Some((Fact::Holds, format!("{rel} exists.")));
    }
    let spec = Spec(serde_json::json!({ "path": rel }));
    let w: Whereabouts = crate::read::whereabouts::find(root, rel, Kind::Path, &spec)?;
    if let Some(to) = &w.renamed_to {
        return Some((
            Fact::Changed,
            format!(
                "{rel} does not exist. {} renamed it to {}.",
                commit_phrase(&to.commit),
                to.path
            ),
        ));
    }
    w.deleted_in.as_ref().map(|c| {
        (
            Fact::Changed,
            format!("{rel} does not exist. {} deleted it.", commit_phrase(c)),
        )
    })
}

/// `Commit a41f2c9 (2026-06-18, "subject")`.
fn commit_phrase(c: &CommitRef) -> String {
    if c.date.is_empty() {
        format!(
            "Commit {} ({})",
            c.commit,
            crate::verdict::quote(&c.subject)
        )
    } else {
        format!(
            "Commit {} ({}, {})",
            c.commit,
            c.date,
            crate::verdict::quote(&c.subject)
        )
    }
}

/// A file that declares names (package.json's scripts, a Makefile's
/// targets), read now and at any commit.
struct Manifest {
    path: &'static str,
    names: fn(&str) -> Vec<String>,
    now: Vec<String>,
}

impl Manifest {
    fn read(root: &Path, path: &'static str, names: fn(&str) -> Vec<String>) -> Option<Manifest> {
        let text = std::fs::read_to_string(root.join(path)).ok()?;
        Some(Manifest {
            path,
            names,
            now: names(&text),
        })
    }

    /// `name` here now (`HOLDS`), or removed by a commit (`CHANGED`, with
    /// the names that same commit added); `None` when the history never had
    /// it.
    fn look(&self, root: &Path, name: &str, said: &str) -> Option<(Fact, String)> {
        if self.now.iter().any(|n| n == name) {
            return Some((Fact::Holds, format!("{} declares {name}.", self.path)));
        }
        let commits =
            crate::read::git::stdout(&["log", "--format=%h%x09%as%x09%s", "--", self.path], root)?;
        for line in commits.lines() {
            let mut parts = line.splitn(3, '\t');
            let commit = CommitRef {
                commit: parts.next()?.to_string(),
                date: parts.next().unwrap_or_default().to_string(),
                subject: parts.next().unwrap_or_default().to_string(),
            };
            let at = |rev: &str| -> Vec<String> {
                crate::read::git::stdout(&["show", &format!("{rev}:{}", self.path)], root)
                    .map(|t| (self.names)(&t))
                    .unwrap_or_default()
            };
            let after = at(&commit.commit);
            if after.iter().any(|n| n == name) {
                // The newest commit that still had it: nothing after it
                // removed it within this file's history, so stop.
                return None;
            }
            let before = at(&format!("{}^", commit.commit));
            if before.iter().any(|n| n == name) {
                let added: Vec<String> = after
                    .iter()
                    .filter(|n| !before.contains(n))
                    .cloned()
                    .collect();
                let with = match added.as_slice() {
                    [one] => format!(" and added {one}"),
                    _ => String::new(),
                };
                return Some((
                    Fact::Changed,
                    format!(
                        "{} has no {name} for `{said}`. {} removed it{with}.",
                        self.path,
                        commit_phrase(&commit)
                    ),
                ));
            }
        }
        None
    }
}

/// The script names of a package.json.
fn script_names(text: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| {
            v["scripts"]
                .as_object()
                .map(|m| m.keys().cloned().collect())
        })
        .unwrap_or_default()
}

/// The targets a Makefile declares: `name:` at the start of a line, not a
/// variable assignment (`:=`).
fn make_targets(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.starts_with(char::is_whitespace) && !l.starts_with('#'))
        .filter_map(|l| {
            let (head, rest) = l.split_once(':')?;
            if rest.starts_with('=') {
                return None;
            }
            Some(
                head.split_whitespace()
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            )
        })
        .flatten()
        .filter(|t| !t.starts_with('.') && !t.contains('$') && !t.contains('%'))
        .collect()
}

/// The scan as a person reads it at the end of `crag init`.
pub fn render(scan: &Scan, elapsed_ms: u128) -> String {
    let files: Vec<String> = scan
        .files
        .iter()
        .map(|(f, n)| format!("{f} ({})", crate::verdict::plural(*n, "statement")))
        .collect();
    if files.is_empty() {
        return "No instruction file here (AGENTS.md, CLAUDE.md, .cursorrules, \
                .github/copilot-instructions.md): nothing to check yet.\n"
            .to_string();
    }
    let mut out = format!("Found {}\n", files.join(", "));
    let total = scan.findings.len();
    if total == 0 {
        out.push_str("They name no path, script or make target crag can check by itself.\n");
        return out;
    }
    let changed = scan.count(Fact::Changed);
    out.push_str(&format!(
        "Checked {} they name in {:.1} s: {} hold, {changed} changed\n",
        crate::verdict::plural(total, "reference"),
        elapsed_ms as f64 / 1000.0,
        scan.count(Fact::Holds),
    ));
    for f in scan.findings.iter().filter(|f| f.fact == Fact::Changed) {
        out.push_str(&format!(
            "\n  {}  {}:{}  {}\n           {}\n",
            f.fact.heading(),
            f.file,
            f.line,
            crate::verdict::quote(&crate::verdict::clip(&f.statement, 90)),
            f.observed
        ));
    }
    if changed > 0 {
        out.push_str("\nYour agent hears each of these before it acts, and can fix the line.\n");
    }
    out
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
    fn the_first_look_reports_only_what_it_saw_change() {
        let root = std::env::temp_dir().join(format!("crag-onboard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        write(&root, "src/index.ts", "export {}\n");
        write(&root, "src/main.ts", "export {}\n");
        write(&root, "config/settings.yml", "a: 1\n");
        write(
            &root,
            "package.json",
            r#"{"scripts":{"test:unit":"jest","lint":"eslint ."}}"#,
        );
        write(&root, "Makefile", "ship:\n\techo ship\nVAR := 1\n");
        write(
            &root,
            "AGENTS.md",
            "# Rules\n\n- The entry is `src/index.ts`.\n- Helpers live in `src/main.ts`.\n\
             - Config lives in `config/settings.yml`.\n- A plan for `docs/never-written.md`.\n\
             - Run tests with `npm run test:unit` and `npm run lint`.\n- Deploy with `make ship`.\n\
             - An example: `src/foo.ts`.\n\n```\nnpm run lint\n```\n",
        );
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "first"]);
        git(&root, &["mv", "src/index.ts", "src/entry.ts"]);
        git(&root, &["rm", "-q", "config/settings.yml"]);
        write(
            &root,
            "package.json",
            r#"{"scripts":{"test":"jest","lint":"eslint ."}}"#,
        );
        git(
            &root,
            &[
                "commit",
                "-qam",
                "rename the entry, drop yaml, one test script",
            ],
        );

        let s = scan(&root);
        assert_eq!(s.files, vec![("AGENTS.md".to_string(), 8)]);
        let by = |r: &str| {
            s.findings
                .iter()
                .find(|f| f.reference == r)
                .map(|f| (f.fact, f.observed.clone()))
        };
        let (fact, said) = by("src/index.ts").unwrap();
        assert_eq!(fact, Fact::Changed);
        assert!(said.contains("renamed it to src/entry.ts"), "{said}");
        let (fact, said) = by("config/settings.yml").unwrap();
        assert_eq!(fact, Fact::Changed);
        assert!(said.contains("deleted it"), "{said}");
        let (fact, said) = by("npm run test:unit").unwrap();
        assert_eq!(fact, Fact::Changed);
        assert!(said.contains("removed it and added test"), "{said}");
        assert_eq!(by("src/main.ts").unwrap().0, Fact::Holds);
        assert_eq!(by("npm run lint").unwrap().0, Fact::Holds);
        assert_eq!(by("make ship").unwrap().0, Fact::Holds);
        // Missing, never in the history: an example or a plan, not a change.
        assert!(by("docs/never-written.md").is_none());
        assert!(by("src/foo.ts").is_none());
        assert_eq!(s.count(Fact::Changed), 3);
        let shown = render(&s, 1900);
        assert!(
            shown.contains("Checked 6 references they name in 1.9 s: 3 hold, 3 changed"),
            "{shown}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_backticked_word_is_a_path_only_when_it_names_one() {
        for yes in [
            "src/index.ts",
            "AGENTS.md",
            ".cursorrules",
            "crates/crag/",
            "a/b",
        ] {
            assert!(looks_like_path(yes), "{yes}");
        }
        for no in [
            "cargo test",
            "https://x.dev/a",
            "/etc/hosts",
            "~/.claude",
            "src/*.ts",
            "$HOME/x",
            "<path>",
            "foo",
            "v1.2",
            "0.0.0.0",
            "--db",
            "C:/x",
            "../up.rs",
            "e.g.",
        ] {
            assert!(!looks_like_path(no), "{no}");
        }
    }

    #[test]
    fn commands_are_read_from_backticks_and_fenced_lines() {
        assert_eq!(
            references(
                "run `npm run build` then `make ship VERSION=1`",
                StatementKind::Sentence
            ),
            vec![
                Reference::Script("npm", "build".into()),
                Reference::Target("ship".into())
            ]
        );
        assert_eq!(
            references("pnpm run dev --port 3000", StatementKind::Command),
            vec![Reference::Script("pnpm", "dev".into())]
        );
        assert!(references("make -j4", StatementKind::Command).is_empty());
        assert!(references("make PREFIX=/usr", StatementKind::Command).is_empty());
        assert_eq!(
            make_targets("a b: c\nX := 1\n.PHONY: a\n\tnot: this\n%.o: %.c\n"),
            ["a", "b"]
        );
    }
}
