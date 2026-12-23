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

    /// The folder the session's row goes by ([`crag_core::session::Now`]): the top
    /// of the innermost repository, or of the folder that is a project. In a
    /// folder that only holds projects it is `cwd` itself, since which of them
    /// comes first changes as the session works.
    pub(crate) fn folder(&self, cwd: Option<&Path>) -> String {
        let holds = cwd.filter(|cwd| !is_ancestor_of(self.root(), cwd));
        let folder = crate::left_off::resolved(holds.unwrap_or(self.root()));
        crag_core::observe::folder_key(&folder.to_string_lossy())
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
    place_at(cwd, conn, roots).map(|(project, _)| project)
}

/// The same, with where that repository is.
fn place_at(cwd: &Path, conn: &Connection, roots: &DeviceRoots) -> Option<(String, PathBuf)> {
    let incoming = Incoming {
        cwd: Some(cwd.to_path_buf()),
        ..Incoming::default()
    };
    standing(&incoming, conn, roots)?
        .chain
        .into_iter()
        .find_map(|c| Some((c.project?, c.root)))
}

/// Keeps where `project` is, when a note is saved for it in `cwd` and nothing says so
/// yet. A tool with hooks says it with its session. One without has only the note, and
/// the next repository with a folder of that name would be taken for this one.
pub(crate) fn remember(
    cwd: &Path,
    project: &str,
    conn: &Connection,
    roots: &DeviceRoots,
) -> Result<()> {
    if roots.resolve_on(conn, project).is_some() {
        return Ok(());
    }
    match place_at(cwd, conn, roots) {
        Some((here, root)) if here == project => {
            let main = crag_core::identity::main_worktree(&root).unwrap_or(root);
            crag_core::store::remember_folder(conn, project, &main)
        }
        _ => Ok(()),
    }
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
        let mut below = roots.said_to_be_below(conn, cwd)?;
        if let Some(real) = respelled(cwd) {
            below.extend(roots.said_to_be_below(conn, &real)?);
            below.sort();
            below.dedup();
        }
        let siblings: Vec<RepoContext> = below
            .into_iter()
            .filter_map(|p| {
                let root = roots.resolve_on(conn, &p)?;
                is_ancestor_of(cwd, &root).then_some(RepoContext {
                    root,
                    project: Some(p),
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
            let Some(root) = folder_root(cwd, conn, roots)? else {
                return Ok(None);
            };
            let project = project_or_new(conn, roots, &root)?;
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
        let project = project_or_new(conn, roots, &probe)?;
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
/// one project; nothing at or above one is looked at.
pub(crate) fn folder_root(
    cwd: &Path,
    conn: &Connection,
    roots: &DeviceRoots,
) -> Result<Option<PathBuf>> {
    let too_broad = too_broad(crate::known_home().as_deref());
    let real = respelled(cwd);
    for from in std::iter::once(cwd).chain(real.as_deref()) {
        for dir in from.ancestors().take_while(|d| !too_broad(d)) {
            for project in roots.said_to_be_at(conn, dir)? {
                let root = roots.resolve_on(conn, &project);
                if let Some(root) = root.filter(|r| same_dir(r, dir)) {
                    return Ok(Some(root));
                }
            }
        }
    }
    let broad = too_broad(cwd) || real.is_some_and(|r| too_broad(&r));
    Ok((!broad).then(|| cwd.to_path_buf()))
}

/// Whether a folder is `home` or a filesystem root. Where nobody has said which
/// folder is home, none is taken for it.
fn too_broad(home: Option<&Path>) -> impl Fn(&Path) -> bool {
    let homes = home.map(|h| [normalize_path_str(h), resolved_path_str(h)]);
    let is_home = move |d: &Path| homes.iter().flatten().any(|h| *h == normalize_path_str(d));
    move |d| d.parent().is_none() || is_home(d)
}

/// `dir` with every link in it resolved, where that spells it another way.
fn respelled(dir: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(dir).ok()?;
    let real = PathBuf::from(crag_core::identity::strip_verbatim(&real.to_string_lossy()));
    (normalize_path_str(&real) != normalize_path_str(dir)).then_some(real)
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

/// Which project the repository rooted at `repo` is, on this device: the one
/// whose root IS `repo`, else — when `repo` is a linked worktree (`git worktree
/// add`) — the one whose root is the checkout it was added from. A worktree is
/// that project's working tree checked out somewhere else, so its files are that
/// project's files.
///
/// Asked of the folder first, which is one look-up. Only a repository no session
/// was seen in by this spelling is compared with the root of every project.
pub(crate) fn project_of(
    conn: &Connection,
    roots: &DeviceRoots,
    repo: &Path,
) -> Result<Option<String>> {
    let is_at =
        |p: &String, dir: &Path| roots.resolve_on(conn, p).is_some_and(|r| same_dir(&r, dir));
    let said_at = |dir: &Path| -> Result<Option<String>> {
        let said = roots.said_to_be_at(conn, dir)?;
        Ok(said.into_iter().find(|p| is_at(p, dir)))
    };
    if let Some(p) = said_at(repo)? {
        return Ok(Some(p));
    }
    let main = crag_core::identity::main_worktree(repo).filter(|main| !same_dir(main, repo));
    if let Some(p) = main.as_deref().map(said_at).transpose()?.flatten() {
        return Ok(Some(p));
    }
    let known = crag_core::store::projects(conn)?;
    let dirs = std::iter::once(repo).chain(main.as_deref());
    let mut found = dirs.filter_map(|d| known.iter().find(|p| is_at(p, d)));
    Ok(found.next().cloned())
}

/// [`project_of`], or the name a repository not seen before is given
/// ([`new_project`]).
fn project_or_new(conn: &Connection, roots: &DeviceRoots, repo: &Path) -> Result<Option<String>> {
    match project_of(conn, roots, repo)? {
        Some(p) => Ok(Some(p)),
        None => new_project(conn, roots, repo),
    }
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
    conn: &Connection,
    roots: &DeviceRoots,
    repo: &Path,
) -> Result<Option<String>> {
    let main = crag_core::identity::main_worktree(repo).unwrap_or_else(|| repo.to_path_buf());
    let named = |dir: Option<&Path>| slug(&dir?.file_name()?.to_string_lossy());
    let Some(own) = named(Some(&main)) else {
        return Ok(None);
    };
    let taken = |name: &str| -> Result<bool> {
        let elsewhere = |r: PathBuf| !same_dir(&r, &main);
        Ok(crag_core::store::is_known(conn, name)?
            && roots.resolve_on(conn, name).is_some_and(elsewhere))
    };
    if !taken(&own)? {
        return Ok(Some(own));
    }
    let both = named(main.parent()).map(|parent| format!("{parent}-{own}"));
    Ok(match both {
        Some(both) if !taken(&both)? => Some(both),
        _ => None,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_and_a_root_are_no_project_and_an_unknown_home_is_no_folder() {
        let here = std::env::current_dir().unwrap();
        let root = here.ancestors().last().unwrap();
        let broad = too_broad(Some(&here));
        assert!(broad(root) && broad(&here) && !broad(&here.join("x")));
        let broad = too_broad(None);
        assert!(broad(root) && !broad(&here), "the folder it runs in");
    }
}
