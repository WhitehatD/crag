//! The files a note declares it is about, and what git says of each since.
//!
//! A note's refs line may name files (`refs: builds on #12 · files
//! crates/crag/src/hook.rs`). At save crag records, for each, exactly what
//! was there: the bytes' hash and the repository's commit. At delivery it
//! computes, from git and the disk, what happened to the file since, and
//! says it as a dated fact: changed in N commits (the latest named),
//! renamed, deleted, or changed in the working tree. Nothing about the file
//! is stored but the past, so nothing stored can go stale; and nothing is
//! read from the note's words but the paths it declared.

use anyhow::Result;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};

/// One declared file as recorded at save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    /// As written in the refs line.
    pub path: String,
    /// The main checkout of its repository, and the path inside it; `None`
    /// for a file in no repository.
    pub repo: Option<PathBuf>,
    pub rel: Option<String>,
    /// The bytes' hash at save; `None` when it did not exist then.
    pub sha256: Option<String>,
    /// The repository's HEAD at save.
    pub commit_at: Option<String>,
}

/// Where a declared path is on disk: absolute as written, else under the
/// folder the note was saved from.
pub fn resolve(path: &str, folder: Option<&str>) -> PathBuf {
    let p = Path::new(path);
    if p.is_absolute() || path.as_bytes().get(1) == Some(&b':') {
        return p.to_path_buf();
    }
    match folder {
        Some(f) => Path::new(f).join(path),
        None => p.to_path_buf(),
    }
}

/// What `path` (as declared, from `folder`) is now: its repository and path
/// in it, its hash and the HEAD. Read off the disk and git, nothing else.
pub fn snapshot(path: &str, folder: Option<&str>) -> Declared {
    let abs = resolve(path, folder);
    let sha256 = std::fs::read(&abs)
        .ok()
        .map(|b| crate::identity::author::hex(&crate::identity::author::sha256(&b)));
    let anchored = crate::observe::anchored(&crate::paths::slash(&abs));
    let (repo, rel) = match &anchored {
        Some(a) => (Some(a.root.clone()), Some(a.rel.clone())),
        None => (None, None),
    };
    let commit_at = repo.as_deref().and_then(crate::identity::head_commit);
    Declared {
        path: path.to_string(),
        repo,
        rel,
        sha256,
        commit_at,
    }
}

/// A file `save` was given in its `files` field, the way git names it: the
/// path from the root of the repository the agent stands in, or absolute.
/// `Err` with the reason when it is no file of a git repository, now or in
/// its history: a path git cannot follow is a declaration nothing can ever
/// be said of, so it is refused rather than kept dead.
pub fn declare(path: &str, folder: Option<&str>) -> std::result::Result<Declared, String> {
    let given = path.trim().replace('\\', "/");
    if given.is_empty() || given.ends_with('/') {
        return Err(format!(
            "{path:?} in files is not a file: name files, not folders"
        ));
    }
    let p = Path::new(&given);
    let abs = if p.is_absolute() || given.as_bytes().get(1) == Some(&b':') {
        p.to_path_buf()
    } else {
        let Some(here) = folder else {
            return Err(format!(
                "{given:?} in files is relative and the call says no folder: give it absolute"
            ));
        };
        let top = crate::read::git::stdout(&["rev-parse", "--show-toplevel"], Path::new(here))
            .map(|s| PathBuf::from(s.trim()))
            .ok_or_else(|| {
                format!(
                    "{given:?} in files: {here} is in no git repository; give the path absolute"
                )
            })?;
        top.join(&given)
    };
    if abs.is_dir() {
        return Err(format!(
            "{given:?} in files is a folder: name the files in it"
        ));
    }
    let d = snapshot(&crate::paths::slash(&abs), None);
    if d.repo.is_none() {
        return Err(format!(
            "{given:?} in files is no file of a git repository, now or in its history: give the path from the repository root, as `git status` shows it"
        ));
    }
    Ok(Declared { path: given, ..d })
}

/// Record note `id`'s declared files as they are now.
pub fn record(conn: &Connection, id: i64, files: &[Declared]) -> Result<()> {
    let mut stmt = conn.prepare(
        "INSERT OR REPLACE INTO note_files (note_id, path, repo, rel, sha256, commit_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for f in files {
        stmt.execute(params![
            id,
            f.path,
            f.repo.as_deref().map(crate::paths::slash),
            f.rel,
            f.sha256,
            f.commit_at
        ])?;
    }
    Ok(())
}

/// Note `id`'s declared files as recorded.
pub fn of_note(conn: &Connection, id: i64) -> Result<Vec<Declared>> {
    let mut stmt = conn.prepare(
        "SELECT path, repo, rel, sha256, commit_at FROM note_files WHERE note_id = ?1
          ORDER BY rowid",
    )?;
    let rows = stmt.query_map([id], |r| {
        Ok(Declared {
            path: r.get(0)?,
            repo: r.get::<_, Option<String>>(1)?.map(PathBuf::from),
            rel: r.get(2)?,
            sha256: r.get(3)?,
            commit_at: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The live notes that declared the file at `abs` (any spelling of the
/// same repository path), newest first, at most `limit`.
pub fn notes_declaring(conn: &Connection, abs: &Path, limit: usize) -> Result<Vec<i64>> {
    let Some(a) = crate::observe::anchored(&crate::paths::slash(abs)) else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(
        "SELECT f.note_id FROM note_files f JOIN insights i ON i.id = f.note_id
          WHERE f.repo = ?1 AND f.rel = ?2
            AND i.status = 'active' AND i.superseded_by IS NULL
          ORDER BY f.note_id DESC LIMIT ?3",
    )?;
    let rows = stmt.query_map(
        params![crate::paths::slash(&a.root), a.rel, limit as i64],
        |r| r.get(0),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// What happened to a declared file since its note was saved, as one dated
/// sentence, or `None` when it is byte for byte what it was.
pub fn since(f: &Declared) -> Option<String> {
    let (Some(repo), Some(rel)) = (&f.repo, &f.rel) else {
        return None;
    };
    let abs = repo.join(rel);
    let now = std::fs::read(&abs)
        .ok()
        .map(|b| crate::identity::author::hex(&crate::identity::author::sha256(&b)));
    if now.is_some() && now == f.sha256 {
        return None;
    }
    let base = f.commit_at.as_deref()?;
    let git = |args: &[&str]| crate::read::git::stdout(args, repo);
    let range = format!("{base}..HEAD");
    if now.is_none() {
        // Gone: the commit that took it away, then that whole commit's
        // changes with renames found, since a log limited to the old path
        // sees only its deletion.
        let took = git(&[
            "log",
            "-1",
            "--no-renames",
            "--diff-filter=D",
            "--format=%h",
            &range,
            "--",
            rel,
        ])
        .unwrap_or_default();
        let took = took.trim();
        let show = if took.is_empty() {
            String::new()
        } else {
            git(&[
                "show",
                "-M",
                "--name-status",
                "--format=%h%x09%as%x09%s",
                took,
            ])
            .unwrap_or_default()
        };
        let mut lines = show.lines().filter(|l| !l.trim().is_empty());
        if let Some(head) = lines.next() {
            let commit = phrase(head);
            for l in lines {
                let cols: Vec<&str> = l.split('\t').collect();
                if let [st, old, new] = cols.as_slice() {
                    if st.starts_with('R') && *old == rel.as_str() {
                        return Some(format!("{rel} was renamed to {new} by {commit}."));
                    }
                }
            }
            return Some(format!("{rel} was deleted by {commit}."));
        }
        return Some(format!("{rel} no longer exists (not committed)."));
    }
    let log = git(&["log", "--format=%h%x09%as%x09%s", &range, "--", rel]).unwrap_or_default();
    let commits: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    match commits.as_slice() {
        [] => Some(format!("{rel} changed in the working tree, not committed.")),
        [one] => Some(format!("{rel} changed since, in {}.", phrase(one))),
        [latest, ..] => Some(format!(
            "{rel} changed since, in {} commits, the latest {}.",
            commits.len(),
            phrase(latest)
        )),
    }
}

/// `abc1234 (2026-11-26, "subject")` from a `%h\t%as\t%s` line.
fn phrase(line: &str) -> String {
    let mut p = line.splitn(3, '\t');
    let (h, d, s) = (
        p.next().unwrap_or_default(),
        p.next().unwrap_or_default(),
        p.next().unwrap_or_default(),
    );
    format!("{h} ({d}, {})", crate::verdict::quote(s))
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
        assert!(out.status.success(), "git {args:?}");
    }

    fn repo(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crag-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("src/a.rs"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "first"]);
        dir
    }

    #[test]
    fn a_declared_file_says_what_git_did_to_it_since() {
        let dir = repo("since");
        let folder = crate::paths::slash(&dir);
        let f = snapshot("src/a.rs", Some(&folder));
        assert_eq!(f.rel.as_deref(), Some("src/a.rs"));
        assert_eq!(since(&f), None, "unchanged");
        std::fs::write(dir.join("src/a.rs"), "two\n").unwrap();
        assert_eq!(
            since(&f).unwrap(),
            "src/a.rs changed in the working tree, not committed."
        );
        git(&dir, &["commit", "-q", "-am", "second"]);
        let said = since(&f).unwrap();
        assert!(said.starts_with("src/a.rs changed since, in "), "{said}");
        assert!(said.contains("\"second\""), "{said}");
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        git(&dir, &["mv", "src/a.rs", "lib/a.rs"]);
        git(&dir, &["commit", "-q", "-m", "move it"]);
        let said = since(&f).unwrap();
        assert!(
            said.starts_with("src/a.rs was renamed to lib/a.rs by "),
            "{said}"
        );
        // Once the declaration names a file the edges and ids are exact.
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        record(&conn, 7, std::slice::from_ref(&f)).unwrap();
        assert_eq!(of_note(&conn, 7).unwrap(), vec![f]);
    }
}
