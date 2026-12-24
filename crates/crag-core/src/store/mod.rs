//! Reading the ledger, and writing to it whole or not at all ([`together`]).

pub mod open;
pub mod pack;
pub mod schema;
pub mod stamp;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Writes the write-ahead log of `conn` into its file, and leaves the log empty.
///
/// Until then the log holds whole pages as they were, also where `secure_delete`
/// has overwritten them in the file. Says whether it is empty now: a read that
/// began before, or another process that writes, stands in the way, and is waited
/// for as long as `wait`. A file without such a log has nothing to empty.
pub fn empty_log(conn: &Connection, wait: Duration) -> Result<bool> {
    let was: u64 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
    conn.busy_timeout(wait)?;
    let is_blocked = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0));
    match was {
        // It has no time but a way of its own to wait ([`open::open`]).
        0 => open::wait_as_before(conn)?,
        was => conn.busy_timeout(Duration::from_millis(was))?,
    }
    let is_blocked: bool = is_blocked?;
    Ok(!is_blocked)
}

/// Do `f` whole or not at all: in the transaction the caller has open, or in
/// one that takes the writer's place at once, so it cannot fail half way for
/// want of it.
pub fn together<T>(conn: &Connection, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return f(conn);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let out = f(&tx)?;
    tx.commit()?;
    Ok(out)
}

pub struct Store {
    conn: Connection,
    path: PathBuf,
}

impl Store {
    /// Open the ledger read-only.
    pub fn open_readonly(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .with_context(|| format!("opening ledger at {}", path.display()))?;
        Ok(Self { conn, path })
    }

    /// [`Store::open_readonly`], also where nothing can be written, such as a
    /// read-only disk. To read a ledger with a write-ahead log SQLite keeps an
    /// index beside it, and it cannot make one there. A ledger with nothing in
    /// such a log is whole without it, and is then read as a file that does not
    /// change.
    pub fn open_anywhere(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let store = Self::open_readonly(path)?;
        let Err(why) = schema::user_version(&store.conn) else {
            return Ok(store);
        };
        let mut log = path.as_os_str().to_os_string();
        log.push("-wal");
        if std::fs::metadata(log).is_ok_and(|log| log.len() > 0) {
            return Err(why);
        }
        let name = crate::paths::slash(path)
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        // Without the slash a drive's letter would be read as part of a name.
        let root = match name.as_bytes().get(1) {
            Some(b':') => "/",
            _ => "",
        };
        let conn = Connection::open_with_flags(
            format!("file:{root}{name}?immutable=1"),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?;
        schema::user_version(&conn).map_err(|_| why)?;
        let path = path.to_path_buf();
        Ok(Self { conn, path })
    }

    /// A ledger that is open already, such as one in memory.
    pub fn over(conn: Connection) -> Self {
        let path = PathBuf::new();
        Self { conn, path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The read-only handle, for callers that need to run a query this type
    /// does not wrap. Read-only by construction — a caller that needs to write
    /// must open its own connection, which is what keeps the single-writer
    /// discipline visible at every call site rather than assumed.
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Every project slug the ledger has seen.
    pub fn projects(&self) -> Result<Vec<String>> {
        projects(&self.conn)
    }
}

/// Every project slug the ledger has seen.
pub fn projects(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT DISTINCT project FROM insights WHERE project IS NOT NULL AND project != ''
         UNION
         SELECT DISTINCT project FROM session_meta WHERE project IS NOT NULL AND project != ''",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Whether the ledger has seen project `name`.
pub fn is_known(conn: &Connection, name: &str) -> Result<bool> {
    let known = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM insights WHERE project = ?1)
                 OR EXISTS (SELECT 1 FROM session_meta WHERE project = ?1)",
        )?
        .query_row([name], |r| r.get(0))?;
    Ok(known)
}

/// The two ways a folder is spelled in the ledger, with no slash at its end.
fn spellings(dir: &Path) -> [String; 2] {
    let slash = crate::paths::slash(dir);
    let slash = slash.trim_end_matches('/').to_string();
    let back = slash.replace('/', "\\");
    [slash, back]
}

/// The most recently seen working directories for a project, newest first.
/// These are candidates, not answers: each still has to be a directory on
/// this device before it counts as a root.
fn recent_cwds(conn: &Connection, project: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT cwd FROM session_meta
          WHERE project = ?1 AND cwd IS NOT NULL AND cwd != ''
          ORDER BY last_seen_at DESC LIMIT 8",
    ) else {
        return Vec::new();
    };
    let seen = stmt.query_map([project], |r| r.get::<_, String>(0));
    let mut seen: Vec<String> = seen
        .map(|rows| rows.filter_map(std::result::Result::ok).collect())
        .unwrap_or_default();
    let sql = "SELECT folder FROM project_folders WHERE project = ?1";
    seen.extend(in_project_folders(conn, sql, &[&project]));
    seen
}

/// What `sql` finds in `project_folders`; nothing in a ledger that has none yet.
fn in_project_folders(conn: &Connection, sql: &str, with: &[&dyn rusqlite::ToSql]) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare_cached(sql) else {
        return Vec::new();
    };
    stmt.query_map(with, |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(std::result::Result::ok).collect())
        .unwrap_or_default()
}

/// Writes down that `project` is at `folder` on this device, for as long as no
/// session says where it is.
pub fn remember_folder(conn: &Connection, project: &str, folder: &Path) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO project_folders (project, folder) VALUES (?1, ?2)",
        [project, spellings(folder)[0].as_str()],
    )?;
    Ok(())
}

/// Where one checkout last looked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watermark {
    pub commit: String,
    pub at: String,
    pub repo_path: Option<String>,
}

impl Store {
    /// The last-recorded watermark for a lane, or `None` if this checkout has
    /// never been reconciled: the ordinary shape of a first-ever arrival.
    ///
    /// KEYED BY LANE, NEVER BY PROJECT OR PATH. Two worktrees of one project
    /// are different vantages that can be checked out at different revisions
    /// entirely, so "since when" is inherently a fact about ONE checkout. A
    /// renamed directory keeps its watermark, exactly as it keeps its lane.
    /// Record where this checkout has now been looked at, so the same commit
    /// range is never reported twice.
    ///
    /// Takes its OWN connection rather than the read-only one this type holds,
    /// which keeps every write in crag visible at its call site instead of
    /// hidden behind a reader. Idempotent: one row per lane, replaced.
    ///
    /// Advancing is the half of the trigger that makes it a trigger. Without
    /// it, "what moved since we last looked" is answered against a watermark
    /// that never moves, so every session re-reports the same files forever
    /// and the report stops meaning anything.
    pub fn set_watermark(
        conn: &Connection,
        lane_id: &str,
        repo_path: &Path,
        commit: &str,
    ) -> Result<()> {
        if lane_id.is_empty() || commit.is_empty() {
            return Ok(());
        }
        conn.execute(
            "INSERT INTO git_watermarks (lane_id, repo_path, commit_sha, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(lane_id) DO UPDATE SET
                 repo_path  = excluded.repo_path,
                 commit_sha = excluded.commit_sha,
                 updated_at = excluded.updated_at",
            rusqlite::params![
                lane_id,
                crate::paths::slash(repo_path),
                commit,
                crate::store::stamp::utcnow_iso(),
            ],
        )?;
        Ok(())
    }

    pub fn watermark(&self, lane_id: &str) -> Result<Option<Watermark>> {
        if lane_id.is_empty() {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare(
            "SELECT commit_sha, updated_at, repo_path FROM git_watermarks WHERE lane_id = ?1",
        )?;
        let mut rows = stmt.query([lane_id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(Watermark {
            commit: row.get(0)?,
            at: row.get(1)?,
            repo_path: row.get(2)?,
        }))
    }
}

/// Map a stored cwd string to a real directory on THIS filesystem, or `None`.
///
/// The device check is the whole point: a path that does not resolve here means
/// `unreachable`, and a check bound to it must stay silent rather than report an
/// absence it has no standing to report.
pub fn normalize_root(raw: &str) -> Option<PathBuf> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let p = PathBuf::from(msys_to_native(s));
    p.is_dir().then_some(p)
}

/// git-bash writes `/d/workspaces/crag` for `D:/workspaces/crag`. A cwd
/// recorded from a bash session has to resolve on the same machine's native
/// filesystem, so the rewrite happens here rather than at every call site.
#[cfg(windows)]
fn msys_to_native(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
        format!("{}:/{}", (b[1] as char).to_ascii_uppercase(), &s[3..])
    } else {
        s.to_string()
    }
}

#[cfg(not(windows))]
fn msys_to_native(s: &str) -> String {
    s.to_string()
}

/// Resolves a project slug to a directory on this device.
///
/// Precedence: an explicit device-local override file, then the most recent
/// working directory the engine actually saw for that project. Both are
/// device-local by construction — a root is never stored in the shared ledger,
/// because "where this project lives" is true of one machine and nowhere else.
#[derive(Clone)]
pub struct DeviceRoots {
    overrides: std::collections::HashMap<String, String>,
    /// Projects pinned to the checkout a request stands in. Checked before
    /// everything else: a check asked on behalf of an agent editing a linked
    /// worktree answers about that worktree, not about whichever checkout of
    /// the project was seen last.
    pins: std::collections::HashMap<String, PathBuf>,
}

impl DeviceRoots {
    /// Load `[roots]` from the override TOML, if there is one. A missing or
    /// malformed file is not an error — it means no overrides, and resolution
    /// falls through to observed working directories.
    pub fn load(override_file: Option<&Path>) -> Self {
        let mut overrides = std::collections::HashMap::new();
        if let Some(text) = override_file.and_then(|p| std::fs::read_to_string(p).ok()) {
            // Deliberately a 12-line scanner rather than a TOML dependency:
            // the shape is `slug = "path"` under a `[roots]` header and nothing
            // else is read from this file, ever.
            let mut in_roots = false;
            for line in text.lines() {
                let line = line.trim();
                if line.starts_with('[') {
                    in_roots = line == "[roots]";
                    continue;
                }
                if !in_roots || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    let k = k.trim().trim_matches(['"', '\'']);
                    let v = v.trim().trim_matches(['"', '\'']);
                    if !k.is_empty() && !v.is_empty() {
                        overrides.insert(k.to_string(), v.to_string());
                    }
                }
            }
        }
        Self {
            overrides,
            pins: Default::default(),
        }
    }

    /// Pin `project` to `root` for every resolution through this value: the
    /// checkout the caller stands in.
    pub fn pin(mut self, project: &str, root: PathBuf) -> Self {
        if !project.trim().is_empty() && root.is_dir() {
            self.pins.insert(project.trim().to_string(), root);
        }
        self
    }

    pub fn resolve(&self, store: &Store, project: &str) -> Option<PathBuf> {
        self.resolve_on(store.conn(), project)
    }

    /// The projects this device, or a session that stood there, says are at
    /// `dir`, in order of name. Whether one still is, is for
    /// [`DeviceRoots::resolve_on`] to say: this only spares it the others.
    pub fn said_to_be_at(&self, conn: &Connection, dir: &Path) -> Result<Vec<String>> {
        let [slash, back] = spellings(dir);
        let mut named = self.overridden(|root| root.eq_ignore_ascii_case(&slash));
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT project FROM session_meta
              WHERE cwd COLLATE NOCASE IN (?1, ?2) AND project != ''",
        )?;
        let rows = stmt.query_map([&slash, &back], |r| r.get(0))?;
        named.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        let sql = "SELECT project FROM project_folders WHERE folder = ?1 COLLATE NOCASE";
        named.extend(in_project_folders(conn, sql, &[&slash]));
        named.sort();
        named.dedup();
        Ok(named)
    }

    /// The same for the folders below `dir`.
    pub fn said_to_be_below(&self, conn: &Connection, dir: &Path) -> Result<Vec<String>> {
        let mut named = Vec::new();
        for (above, end) in spellings(dir).into_iter().zip([('/', '0'), ('\\', ']')]) {
            // All that is below sorts between the slash and the next character.
            let (from, to) = (format!("{above}{}", end.0), format!("{above}{}", end.1));
            let below = |root: &str| {
                root.get(..from.len())
                    .map(|r| r.eq_ignore_ascii_case(&from))
            };
            named.extend(self.overridden(|root| below(root) == Some(true)));
            let mut stmt = conn.prepare_cached(
                "SELECT DISTINCT project FROM session_meta
                  WHERE cwd COLLATE NOCASE > ?1 AND cwd COLLATE NOCASE < ?2 AND project != ''",
            )?;
            let rows = stmt.query_map([&from, &to], |r| r.get(0))?;
            named.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
            let sql = "SELECT project FROM project_folders
                        WHERE folder COLLATE NOCASE > ?1 AND folder COLLATE NOCASE < ?2";
            named.extend(in_project_folders(conn, sql, &[&from, &to]));
        }
        named.sort();
        named.dedup();
        Ok(named)
    }

    /// The projects notes are filed under that nobody knows a folder for: this device
    /// names none, and no session ever stood in one.
    pub fn nowhere(&self, conn: &Connection) -> Result<Vec<String>> {
        let mut stmt = conn.prepare_cached(
            "SELECT name FROM note_project p
              WHERE NOT EXISTS (SELECT 1 FROM session_meta
                                 WHERE project = p.name AND COALESCE(cwd, '') != '')
                AND NOT EXISTS (SELECT 1 FROM project_folders WHERE project = p.name)",
        )?;
        let names = stmt.query_map([], |r| r.get(0))?;
        let mut names = names.collect::<rusqlite::Result<Vec<String>>>()?;
        names.retain(|p| !self.overrides.contains_key(p) && !self.pins.contains_key(p));
        Ok(names)
    }

    /// The projects the override file or a pin puts at a root that is `it`.
    fn overridden(&self, it: impl Fn(&str) -> bool) -> Vec<String> {
        let said = self.overrides.iter().map(|(p, r)| (p, PathBuf::from(r)));
        let pinned = self.pins.iter().map(|(p, r)| (p, r.clone()));
        said.chain(pinned)
            .filter(|(_, root)| it(&spellings(root)[0]))
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// [`DeviceRoots::resolve`] over any connection to the ledger, for a
    /// caller holding no [`Store`] (a migration).
    pub fn resolve_on(&self, conn: &Connection, project: &str) -> Option<PathBuf> {
        let project = project.trim();
        if project.is_empty() {
            return None;
        }
        if let Some(root) = self.pins.get(project) {
            return Some(root.clone());
        }
        if let Some(root) = self.overrides.get(project).and_then(|r| normalize_root(r)) {
            return Some(root);
        }
        recent_cwds(conn, project)
            .iter()
            .find_map(|c| normalize_root(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_looked_up_by_its_folder_and_not_by_asking_every_project() {
        let conn = Connection::open_in_memory().unwrap();
        schema::ensure(&conn).unwrap();
        for (i, (project, cwd)) in [
            ("shop", "D:/work/Shop"),
            ("shop", "D:/work/shop"),
            ("api", "D:\\work\\shop\\api"),
            ("other", "D:/work/shop-old"),
            ("", "D:/work/shop"),
        ]
        .into_iter()
        .enumerate()
        {
            conn.execute(
                "INSERT INTO session_meta (session_uuid, project, cwd, started_at, last_seen_at)
                 VALUES (?1, ?2, ?3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                rusqlite::params![i.to_string(), project, cwd],
            )
            .unwrap();
        }
        let mut roots = DeviceRoots::load(None);
        let named = |r: &DeviceRoots, dir: &str| r.said_to_be_at(&conn, Path::new(dir)).unwrap();
        assert_eq!(named(&roots, "d:/work/shop/"), ["shop"]);
        assert_eq!(named(&roots, "D:/work"), Vec::<String>::new());
        let below = |r: &DeviceRoots, dir: &str| r.said_to_be_below(&conn, Path::new(dir)).unwrap();
        assert_eq!(below(&roots, "D:/work"), ["api", "other", "shop"]);
        assert_eq!(below(&roots, "D:/work/shop"), ["api"]);
        roots
            .overrides
            .insert("mapped".into(), "D:\\work\\shop".into());
        assert_eq!(named(&roots, "D:/work/shop"), ["mapped", "shop"]);
        assert_eq!(below(&roots, "D:/work"), ["api", "mapped", "other", "shop"]);
        assert!(is_known(&conn, "shop").unwrap() && !is_known(&conn, "mapped").unwrap());

        for sql in [
            "SELECT DISTINCT project FROM session_meta WHERE cwd COLLATE NOCASE IN ('a', 'b')",
            "SELECT DISTINCT project FROM session_meta
              WHERE cwd COLLATE NOCASE > 'a' AND cwd COLLATE NOCASE < 'b'",
        ] {
            let plan: String = conn
                .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [], |r| r.get(3))
                .unwrap();
            assert!(plan.contains("idx_session_meta_cwd"), "{plan}");
        }
    }
}
