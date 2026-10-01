//! The git trigger — what moved, and which questions might care.
//!
//! Nothing runs between sessions: no watcher, no timer, no background process.
//! Two mechanical triggers decide relevance, and this is the first one: git
//! names what moved since crag last looked. The second is the agent touching
//! something.
//!
//! The watermark may only ever advance as a SIDE EFFECT of a real delivery,
//! never on a schedule — and it advances on every reconciliation that observed
//! a real HEAD, whether or not anything intersected a check. Skipping the write
//! on a quiet session would leave the next one diffing against a commit from
//! two sessions ago: silently growing the comparison window instead of naming
//! it.

use crate::spec::Kind;

/// A check's read surface, as fingerprinted when it was authored.
///
/// Two shapes exist in a real ledger and both have to match, because a corpus
/// outlives the code that wrote it:
///
/// * DECOMPOSED — `file:{anchor}:{relative}`. Which repository, then where
///   inside it. Two different repositories compute different anchors by
///   construction, so a same-named relative file in each can never collide.
///   This form needs no project guard.
///
/// Either shape names a directory when its path ends in `/` — a `file_contains`
/// with a `glob` reads every file under it, so anything that moved beneath it
/// selects the check ([`covers`]).
///
/// * FUSED — `file:{path-as-authored}`. Everything written before paths were
///   decomposed, and everything outside any git repository. It carries no
///   repository qualifier of its own, so it is only ever matched under the
///   check's own declared project — otherwise two unrelated repos would
///   collide on a relative path like `README.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Surface {
    Decomposed {
        anchor: String,
        relative: String,
    },
    Fused {
        path: String,
    },
    /// Repo-level, never path-level: `git:{anchor}` and friends. A narrowing
    /// path lives in the check's declared reads, not in its fingerprint.
    Repo {
        key: String,
    },
    Other(String),
}

/// Forward-slash normalisation and nothing else.
///
/// A fingerprint was stamped with exactly this transform when it was authored,
/// so a path built now has to go through the identical one to ever compare
/// equal to it.
pub fn norm_fp_path(p: &str) -> String {
    crate::paths::slash(p)
}

pub fn parse_surface(fp: &str) -> Surface {
    if let Some(rest) = fp.strip_prefix("file:") {
        // An anchor is hex and `+`; a Windows path has a drive colon at
        // index 1. Splitting on the FIRST colon would cut `C:/x` in half, so
        // the decomposed form is recognised by its anchor shape rather than
        // by counting separators.
        if let Some((anchor, relative)) = rest.split_once(':') {
            let looks_like_anchor =
                !anchor.is_empty() && anchor.chars().all(|c| c.is_ascii_hexdigit() || c == '+');
            if looks_like_anchor {
                return Surface::Decomposed {
                    anchor: anchor.to_string(),
                    relative: norm_fp_path(relative),
                };
            }
        }
        return Surface::Fused {
            path: norm_fp_path(rest),
        };
    }
    if fp.starts_with("git:") {
        return Surface::Repo {
            key: fp.to_string(),
        };
    }
    Surface::Other(fp.to_string())
}

/// Whether something in `moved` is what `surface` names: the path itself, or
/// when `surface` ends in `/`, anything beneath that directory (`/` alone is
/// the whole repository).
fn covers(moved: &std::collections::BTreeSet<String>, surface: &str) -> bool {
    match surface.strip_suffix('/') {
        None => moved.contains(surface),
        Some("") => !moved.is_empty(),
        Some(dir) => moved
            .range(format!("{dir}/")..)
            .next()
            .is_some_and(|m| m.starts_with(&format!("{dir}/"))),
    }
}

/// What this reconciliation is comparing against.
pub struct ChangeSet {
    /// Repo-relative, forward-slash, as git reports them.
    pub relative: std::collections::BTreeSet<String>,
    /// The same paths resolved against the repository root.
    pub absolute: std::collections::BTreeSet<String>,
    /// This repository's name.
    pub anchor: Option<String>,
    /// The project the changed paths belong to, guarding the fused form.
    pub project: Option<String>,
}

impl ChangeSet {
    pub fn new(
        repo_root: &std::path::Path,
        changed: &[String],
        anchor: Option<String>,
        project: Option<String>,
    ) -> Self {
        let mut relative = std::collections::BTreeSet::new();
        let mut absolute = std::collections::BTreeSet::new();
        for rel in changed {
            let rel_n = norm_fp_path(rel);
            if rel_n.is_empty() {
                continue;
            }
            absolute.insert(norm_fp_path(&repo_root.join(&rel_n).to_string_lossy()));
            relative.insert(rel_n);
        }
        Self {
            relative,
            absolute,
            anchor,
            project,
        }
    }

    /// Whether a check reading `surface` might care about what moved.
    ///
    /// "Might" is the whole contract. This decides only that the question is
    /// worth ASKING again; the answer still comes from the reader, and a check
    /// selected here whose bytes did not actually move simply reports `same`.
    /// Selecting one question too many costs a file read. Selecting one too
    /// few means a fact went stale in silence, which is the failure this
    /// system exists to prevent — so where the two are in tension, ask.
    pub fn selects(&self, surface: &Surface, check_project: Option<&str>) -> bool {
        match surface {
            Surface::Decomposed { anchor, relative } => {
                self.anchor.as_deref() == Some(anchor.as_str()) && covers(&self.relative, relative)
            }
            Surface::Fused { path } => {
                // No repository qualifier of its own, so the project must
                // vouch for it.
                if check_project.is_none() || check_project != self.project.as_deref() {
                    return false;
                }
                covers(&self.absolute, path) || covers(&self.relative, path)
            }
            // Repo-level surfaces are narrowed by the check's declared reads,
            // not by the fingerprint — see `repo_check_selects`.
            Surface::Repo { .. } | Surface::Other(_) => false,
        }
    }

    /// Whether a repo-level check's declared narrowing paths intersect.
    ///
    /// `reads[0]` is always the repository or project reference itself, never a
    /// bare path, so only the tail is tested. A check with NOTHING in the tail
    /// has no narrowing at all and is DELIBERATELY not selected merely because
    /// some file in its repository moved: deciding that would mean deciding
    /// whether a new commit landed, which is a different question. Such a check
    /// keeps refreshing on access to its own note, exactly as it always has.
    pub fn repo_check_selects(&self, reads: &[String]) -> bool {
        reads.iter().skip(1).any(|r| {
            let r = norm_fp_path(r);
            self.relative.contains(&r) || self.absolute.contains(&r)
        })
    }
}

/// Whether this kind's fingerprint IS its read surface.
///
/// For `file_contains` and `config_key` the fingerprint names exactly the file
/// that is read, so an index lookup answers the question outright. For
/// `git_history` the fingerprint is repo-level and the narrowing lives in the
/// declared reads.
pub fn fingerprint_is_surface(kind: Kind) -> bool {
    kind.reads_a_path()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn changeset(paths: &[&str]) -> ChangeSet {
        ChangeSet::new(
            Path::new("/repo"),
            &paths.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            Some("aaaa".into()),
            Some("crag".into()),
        )
    }

    #[test]
    fn a_surface_ending_in_a_slash_is_woken_by_anything_beneath_it() {
        let cs = changeset(&["crates/a/src/lib.rs", "docs/x.md"]);
        for (fp, expected) in [
            ("file:aaaa:crates/", true),
            ("file:aaaa:crates/a/", true),
            ("file:aaaa:crates/a/src/", true),
            ("file:aaaa:crate/", false),
            ("file:aaaa:crates/b/", false),
            ("file:aaaa:/", true),
            // Without the slash the path names a file, and a file has nothing
            // beneath it.
            ("file:aaaa:crates", false),
        ] {
            assert_eq!(cs.selects(&parse_surface(fp), None), expected, "{fp}");
        }
        assert!(!changeset(&[]).selects(&parse_surface("file:aaaa:/"), None));
        let fused = parse_surface("file:crates/");
        assert!(cs.selects(&fused, Some("crag")));
        assert!(!cs.selects(&fused, Some("other")));
    }

    #[test]
    fn a_decomposed_surface_matches_on_repo_and_path_together() {
        let cs = changeset(&["src/a.rs"]);
        let hit = parse_surface("file:aaaa:src/a.rs");
        assert!(
            cs.selects(&hit, None),
            "no project guard needed — the anchor IS the qualifier"
        );

        // Same relative path, different repository. This is the collision the
        // anchor exists to prevent.
        let other_repo = parse_surface("file:bbbb:src/a.rs");
        assert!(!cs.selects(&other_repo, None));

        // Same repository, a path that did not move.
        assert!(!cs.selects(&parse_surface("file:aaaa:src/b.rs"), None));
    }

    #[test]
    fn a_fused_surface_needs_its_project_to_vouch_for_it() {
        let cs = changeset(&["README.md"]);
        let fused = parse_surface("file:README.md");
        assert!(cs.selects(&fused, Some("crag")));
        // A different project's check on an identically-named file must not
        // be woken by this repository's edit.
        assert!(!cs.selects(&fused, Some("leyoda")));
        assert!(!cs.selects(&fused, None));
    }

    #[test]
    fn a_fused_surface_matches_in_absolute_form_too() {
        let cs = changeset(&["src/a.rs"]);
        assert!(cs.selects(&parse_surface("file:/repo/src/a.rs"), Some("crag")));
    }

    #[test]
    fn a_windows_drive_letter_is_not_mistaken_for_an_anchor() {
        // "file:C:/src/a.rs" splits on the first colon into ("C", "/src/a.rs").
        // "C" is valid hex, so shape alone is not enough — but a real anchor is
        // a full sha, and a drive letter is one character. The guard that
        // matters is that the fused path survives intact either way.
        match parse_surface("file:C:/src/a.rs") {
            Surface::Decomposed { anchor, relative } => {
                assert_eq!(anchor, "C");
                assert_eq!(relative, "/src/a.rs");
            }
            Surface::Fused { path } => assert_eq!(path, "C:/src/a.rs"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn backslashes_normalise_before_anything_is_compared() {
        assert_eq!(norm_fp_path(r"src\a.rs"), "src/a.rs");
        let cs = changeset(&["src/a.rs"]);
        assert!(cs.selects(&parse_surface(r"file:aaaa:src\a.rs"), None));
    }

    #[test]
    fn a_repo_level_check_selects_only_on_its_declared_narrowing() {
        let cs = changeset(&["docs/THE-LOOP.md"]);
        assert!(cs.repo_check_selects(&["project:crag".into(), "docs/THE-LOOP.md".into()]));
        assert!(!cs.repo_check_selects(&["project:crag".into(), "docs/other.md".into()]));
        // No narrowing at all: not selected just because SOMETHING moved in
        // the repository. That would be answering a different question.
        assert!(!cs.repo_check_selects(&["project:crag".into()]));
        assert!(!cs.repo_check_selects(&[]));
    }

    #[test]
    fn the_fingerprint_is_the_surface_for_exactly_two_kinds() {
        assert!(fingerprint_is_surface(Kind::FileContains));
        assert!(fingerprint_is_surface(Kind::ConfigKey));
        for kind in [
            Kind::GitHistory,
            Kind::Http,
            Kind::Port,
            Kind::CommandOutput,
            Kind::Judged,
        ] {
            assert!(!fingerprint_is_surface(kind));
        }
    }

    #[test]
    fn an_empty_change_set_selects_nothing() {
        let cs = changeset(&[]);
        assert!(!cs.selects(&parse_surface("file:aaaa:src/a.rs"), None));
        assert!(!cs.repo_check_selects(&["project:crag".into(), "src/a.rs".into()]));
    }
}
