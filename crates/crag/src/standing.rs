//! Where a call is made from: the repositories a folder is in, innermost
//! first, and the project each is on this device. Reads the ledger, the folders
//! and git's files; writes nothing.

use crate::harness::Incoming;
use anyhow::Result;
use crag_core::store::DeviceRoots;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// One repository, and which project it is on this device.
#[derive(Debug, Clone)]
pub(crate) struct RepoContext {
    pub root: PathBuf,
    pub project: Option<String>,
}

/// Everything one hook invocation needs to know about where it is.
///
/// Standing in a directory does not put you in A repository. It puts you in a
/// CHAIN of them, and every link is simultaneously true: from
/// `outer/vendor/inner/src` you are inside `inner` AND inside `outer`, and work
/// there is work in both.
///
/// The two questions come apart, and answering them the same way is the
/// mistake:
///
/// * WHICH REPOSITORY DOES THIS PATH BELONG TO — exactly one, the innermost.
///   A path is not an opinion, and a file in a submodule is that submodule's
///   file. That is what the anchor names.
/// * WHERE IS THE AGENT STANDING — the whole chain. Its memory, its
///   reconciliation and its recall span every link, because a fact about the
///   outer repository is just as relevant to someone editing the inner one.
pub(crate) struct Standing {
    /// Innermost first, outermost last. Never empty.
    pub chain: Vec<RepoContext>,
    /// The harness's id for this conversation, or [`UNKNOWN_SESSION`] when
    /// the payload carried none.
    pub session_id: String,
}

/// The session id of a payload that carried none. Shared by every such
/// payload on the machine, so nothing is ever recorded or recalled under it.
pub(crate) const UNKNOWN_SESSION: &str = "unknown";

impl Standing {
    /// Whether the harness named this conversation. An unnamed one has no
    /// working set of its own to speak of.
    pub(crate) fn identified(&self) -> bool {
        self.session_id != UNKNOWN_SESSION
    }

    /// The repository a path here belongs to by default: the innermost.
    pub fn root(&self) -> &Path {
        &self.chain[0].root
    }

    /// Every project in the chain, innermost first, deduplicated.
    pub fn projects(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for c in &self.chain {
            if let Some(p) = c.project.as_deref() {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }
}

/// The project of the innermost known repository at `cwd`, if any.
pub(crate) fn project_at(cwd: &Path, conn: &Connection, roots: &DeviceRoots) -> Option<String> {
    let incoming = Incoming {
        cwd: Some(cwd.to_path_buf()),
        ..Incoming::default()
    };
    standing(&incoming, conn, roots)?
        .chain
        .into_iter()
        .find_map(|c| c.project)
}

/// Where the agent is standing, resolved to a chain of repositories.
///
/// `None` when the answer is "nowhere crag knows about" — no working directory,
/// or a directory outside any git repository. crag depends on git: a repository
/// is the only thing that gives a path an identity two machines can agree on,
/// so without one there is no project and nothing to say.
pub(crate) fn standing(
    incoming: &Incoming,
    conn: &Connection,
    roots: &DeviceRoots,
) -> Option<Standing> {
    try_standing(incoming, conn, roots).ok().flatten()
}

/// [`standing`], telling "nowhere crag knows about" (`Ok(None)`) apart from a
/// ledger that could not say which projects it knows (`Err`).
pub(crate) fn try_standing(
    incoming: &Incoming,
    conn: &Connection,
    roots: &DeviceRoots,
) -> Result<Option<Standing>> {
    let Some(cwd) = incoming.cwd.as_deref() else {
        return Ok(None);
    };
    let known = crag_core::store::projects(conn)?;

    let mut chain: Vec<RepoContext> = Vec::new();
    let Some(mut probe) = crag_core::identity::git_toplevel(cwd) else {
        // cwd is not itself a repository — but may be the parent of several
        // real, registered ones: a workspace directory a multi-project
        // session commonly launches from (a harness whose cwd sits one level
        // above every actual checkout, rather than inside one). Each sibling
        // found this way is a genuine repository with its own root, so it
        // slots into `chain` exactly like a nested one would — reconciliation
        // and path anchoring both keep meaning "a repository", never a
        // directory that merely contains some. A cwd that is neither a
        // repository nor an ancestor of any known project has nothing here,
        // same as always.
        let siblings: Vec<RepoContext> = known
            .iter()
            .filter_map(|p| {
                let root = roots.resolve_on(conn, p)?;
                is_ancestor_of(cwd, &root).then_some(RepoContext {
                    root,
                    project: Some(p.clone()),
                })
            })
            .collect();
        let session_id = incoming
            .session_id
            .clone()
            .unwrap_or_else(|| UNKNOWN_SESSION.into());
        if siblings.is_empty() {
            // No git here: the folder is the project, or the known project
            // whose folder holds it. Nothing for home or a filesystem root.
            let Some(root) = folder_root(cwd, &known, conn, roots) else {
                return Ok(None);
            };
            let project = project_among(&known, conn, roots, &root)
                .or_else(|| new_project(&known, conn, roots, &root));
            return Ok(Some(Standing {
                chain: vec![RepoContext { root, project }],
                session_id,
            }));
        }
        let session_id = incoming
            .session_id
            .clone()
            .unwrap_or_else(|| UNKNOWN_SESSION.into());
        return Ok(Some(Standing {
            chain: touched_among(conn, &session_id, siblings),
            session_id,
        }));
    };
    loop {
        // Which project this repository is, by matching its root — or, for a
        // linked worktree, its main checkout's root — against the device's
        // known roots; a repository none is rooted at is named here
        // ([`new_project`]).
        let project = project_among(&known, conn, roots, &probe)
            .or_else(|| new_project(&known, conn, roots, &probe));
        chain.push(RepoContext {
            root: probe.clone(),
            project,
        });

        // Step outside this repository and ask again. A containing repository
        // is found from the PARENT of the one just recorded, never from the
        // same directory, or git answers with the same repository forever.
        let Some(parent) = probe.parent().map(Path::to_path_buf) else {
            break;
        };
        let Some(outer) = crag_core::identity::git_toplevel(&parent) else {
            break;
        };
        if same_dir(&outer, &probe) || chain.iter().any(|c| same_dir(&c.root, &outer)) {
            break;
        }
        probe = outer;
        // A chain this deep is a filesystem loop, not a project layout.
        if chain.len() >= 8 {
            break;
        }
    }

    Ok(Some(Standing {
        chain,
        session_id: incoming
            .session_id
            .clone()
            .unwrap_or_else(|| UNKNOWN_SESSION.into()),
    }))
}

/// The `siblings` of a workspace directory this conversation is working in:
/// those it touched in the last [`TOUCHED_RECENTLY_SECS`], else all of them.
///
/// A harness reports the directory a session was LAUNCHED from — Codex's
/// `cwd` never follows a `cd` — so a session launched in a workspace that
/// then works in one project would otherwise stand in every project under
/// it, and recall from all of them. Touching a project is the evidence of
/// where the work is; until there is some, the workspace is all there is to
/// go on.
pub(crate) fn touched_among(
    conn: &Connection,
    session_id: &str,
    siblings: Vec<RepoContext>,
) -> Vec<RepoContext> {
    if session_id == UNKNOWN_SESSION {
        return siblings;
    }
    let since = crag_core::store::stamp::utc_iso_seconds_ago(TOUCHED_RECENTLY_SECS);
    let touched = touched_projects(conn, session_id, &since).unwrap_or_default();
    let working: Vec<RepoContext> = siblings
        .iter()
        .filter(|c| c.project.as_ref().is_some_and(|p| touched.contains(p)))
        .cloned()
        .collect();
    if working.is_empty() {
        siblings
    } else {
        working
    }
}

/// The project folder for a `cwd` outside every git repository: the innermost
/// known project rooted at `cwd` or above it, else `cwd` itself. `None` for
/// the home folder and a filesystem root, which hold everything and are no
/// one project.
pub(crate) fn folder_root(
    cwd: &Path,
    known: &[String],
    conn: &Connection,
    roots: &DeviceRoots,
) -> Option<PathBuf> {
    let too_broad = |d: &Path| d.parent().is_none() || same_dir(d, &crate::home_dir());
    let held = known
        .iter()
        .filter_map(|p| roots.resolve_on(conn, p))
        .filter(|r| !too_broad(r) && is_ancestor_of(r, cwd))
        .max_by_key(|r| normalize_path_str(r).len());
    held.or_else(|| (!too_broad(cwd)).then(|| cwd.to_path_buf()))
}

/// Forward-slash, lower-case, no trailing slash — comparable across shells
/// and across Windows' two spellings of the same directory.
pub(crate) fn normalize_path_str(p: &Path) -> String {
    crag_core::paths::slash(p)
        .trim_end_matches('/')
        .to_lowercase()
}

/// `p` with every symlink resolved, normalized; `p` itself, normalized, when
/// it cannot be resolved (it does not exist). On macOS `/var` is a link to
/// `/private/var`, and git names a repository by the resolved path while a
/// harness may report the linked one: the same folder, two spellings.
pub(crate) fn resolved_path_str(p: &Path) -> String {
    match std::fs::canonicalize(p) {
        Ok(c) => normalize_path_str(Path::new(crag_core::identity::strip_verbatim(
            &c.to_string_lossy(),
        ))),
        Err(_) => normalize_path_str(p),
    }
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    normalize_path_str(a) == normalize_path_str(b) || resolved_path_str(a) == resolved_path_str(b)
}

/// Whether `descendant` is `ancestor` itself or sits somewhere inside it.
/// String-normalized rather than `Path::strip_prefix`, for the same reason
/// `same_dir` is: a raw component compare fails silently across `\` vs `/`
/// and Windows' case-insensitive filesystem. The boundary check
/// (`starts_with(ancestor + "/")`) exists so `D:/play` does not match
/// `D:/playground` — a prefix of the STRING is not a prefix of the PATH.
pub(crate) fn is_ancestor_of(ancestor: &Path, descendant: &Path) -> bool {
    let under = |a: String, d: String| d == a || d.starts_with(&format!("{a}/"));
    under(normalize_path_str(ancestor), normalize_path_str(descendant))
        || under(resolved_path_str(ancestor), resolved_path_str(descendant))
}

pub(crate) fn known_projects(conn: &Connection) -> Vec<String> {
    crag_core::store::projects(conn).unwrap_or_default()
}

/// Which project a repository root is, on this device.
pub(crate) fn project_of(conn: &Connection, roots: &DeviceRoots, repo: &Path) -> Option<String> {
    project_among(&known_projects(conn), conn, roots, repo)
}

/// Which of `known` the repository rooted at `repo` is: the project whose
/// root IS `repo`, else — when `repo` is a linked worktree (`git worktree
/// add`) — the project whose root is the checkout it was added from. A
/// worktree is that project's working tree checked out somewhere else, so
/// its files are that project's files.
pub(crate) fn project_among(
    known: &[String],
    conn: &Connection,
    roots: &DeviceRoots,
    repo: &Path,
) -> Option<String> {
    let rooted_at = |dir: &Path| {
        known
            .iter()
            .find(|p| roots.resolve_on(conn, p).is_some_and(|r| same_dir(&r, dir)))
            .cloned()
    };
    rooted_at(repo).or_else(|| {
        crag_core::identity::main_worktree(repo)
            .filter(|main| !same_dir(main, repo))
            .and_then(|main| rooted_at(&main))
    })
}

/// The project a repository no project is rooted at becomes: its directory's
/// name (its main checkout's, for a linked worktree), as a slug. A known
/// project of that name with no root on this device is this one, checked out
/// here (a second machine, a moved directory); one rooted elsewhere here is
/// another repository, and this one becomes the parent's name and its own.
/// The first prompt records the session under it, which is what makes it
/// known from then on: without this a repository crag had never seen stayed
/// nameless, and nothing was ever delivered or checked in it.
pub(crate) fn new_project(
    known: &[String],
    conn: &Connection,
    roots: &DeviceRoots,
    repo: &Path,
) -> Option<String> {
    let main = crag_core::identity::main_worktree(repo).unwrap_or_else(|| repo.to_path_buf());
    let own = slug(&main.file_name()?.to_string_lossy())?;
    let taken = |name: &str| {
        known.iter().any(|k| k == name)
            && roots
                .resolve_on(conn, name)
                .is_some_and(|r| !same_dir(&r, &main))
    };
    if !taken(&own) {
        return Some(own);
    }
    let parent = slug(&main.parent()?.file_name()?.to_string_lossy())?;
    let both = format!("{parent}-{own}");
    (!taken(&both)).then_some(both)
}

/// `name` lowercased, each run of characters other than ASCII letters and
/// digits one `-`, none at either end; `None` when nothing is left.
pub(crate) fn slug(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    (!out.is_empty()).then_some(out)
}

/// How long a touched project stays in a session's recall. The working set
/// is evidence of where the agent is working NOW; a project edited hours ago
/// in a long session is not.
pub(crate) const TOUCHED_RECENTLY_SECS: u64 = 60 * 60;

/// Every project this conversation put its hands on at or after `since`,
/// most recently touched first. The conversation is `session_id` and every
/// id linked to it ([`crag_core::read::tool_log::conversation`]).
pub(crate) fn touched_projects(
    conn: &Connection,
    session_id: &str,
    since: &str,
) -> Result<Vec<String>> {
    let ids = crag_core::read::tool_log::conversation(conn, session_id)?;
    let marks = (2..ids.len() + 2)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT project FROM working_set
          WHERE touched_at >= ?1 AND session_id IN ({marks})
            AND project IS NOT NULL AND project != ''
          GROUP BY project ORDER BY MAX(touched_at) DESC"
    ))?;
    let args = std::iter::once(since.to_string()).chain(ids);
    let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The file beside the ledger that says where projects are on this device.
pub(crate) fn roots_file(db: &Path) -> Option<PathBuf> {
    let f = db.parent()?.join(".project-roots.toml");
    f.exists().then_some(f)
}
