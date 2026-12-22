//! The references line every saved note carries.
//!
//! An agent saving a note has always just been shown related notes with
//! their numbers: the recall it made, the prompt's block, their earlier and
//! later lines. It understands both notes; crag understands neither. So the
//! agent states the relation, in one standard line, and crag records it as
//! an exact edge instead of guessing one from shared words:
//!
//! ```text
//! refs: supersedes #4993 · builds on #5832 · see #5747, #5748
//! refs: none
//! ```
//!
//! `none` is a statement too: that no note is related. A story without the
//! line is refused, the one thing a save is refused for besides markup.

use anyhow::Result;
use crag_record::Rel;
use rusqlite::{params, Connection, OptionalExtension};

/// How a note relates to an earlier one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// The earlier note is replaced: never delivered again, its live checks
    /// move to this one.
    Supersedes,
    /// The earlier note still stands; this one continues from it.
    BuildsOn,
    /// The earlier note is about the same thing.
    See,
    /// The agent read the earlier note, which crag found close to this one,
    /// and declares it unrelated: recorded so the pair is never asked about
    /// again, and never delivered as a relation.
    Unrelated,
}

impl Relation {
    pub const ALL: [Relation; 4] = [
        Relation::Supersedes,
        Relation::BuildsOn,
        Relation::See,
        Relation::Unrelated,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Relation::Supersedes => "supersedes",
            Relation::BuildsOn => "builds on",
            Relation::See => "see",
            Relation::Unrelated => "unrelated",
        }
    }

    /// The word `save`'s structured `refs` field takes for it.
    pub fn field(self) -> &'static str {
        match self {
            Relation::Supersedes => "replaces",
            Relation::BuildsOn => "builds_on",
            Relation::See => "see",
            Relation::Unrelated => "unrelated",
        }
    }

    fn parse(word: &str) -> Option<Relation> {
        let word = word.split_whitespace().collect::<Vec<_>>().join(" ");
        Relation::ALL
            .into_iter()
            .find(|r| r.as_str().eq_ignore_ascii_case(&word))
    }
}

/// The record has a word of its own for each relation. These two are the only
/// place where one becomes the other.
impl From<Rel> for Relation {
    fn from(rel: Rel) -> Relation {
        match rel {
            Rel::Replaces => Relation::Supersedes,
            Rel::BuildsOn => Relation::BuildsOn,
            Rel::See => Relation::See,
            Rel::Unrelated => Relation::Unrelated,
        }
    }
}

impl From<Relation> for Rel {
    fn from(relation: Relation) -> Rel {
        match relation {
            Relation::Supersedes => Rel::Replaces,
            Relation::BuildsOn => Rel::BuildsOn,
            Relation::See => Rel::See,
            Relation::Unrelated => Rel::Unrelated,
        }
    }
}

/// One edge: this note `relation` note `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Ref {
    pub relation: Relation,
    pub id: i64,
}

/// The form `save`'s `refs` field takes, for a refusal to quote.
pub const FIELD_FORM: &str = "`refs: [{\"note\": 5872, \"rel\": \"replaces\"}]` with rel one of replaces, builds_on, see or unrelated, or `refs: []` when no note is related";

/// The refs `save` was given as a field: a list of `{note, rel}`. `Err`
/// with the reason when it is not that list, a rel is not one of the four,
/// or a note is named twice with two relations.
pub fn structured(v: &serde_json::Value) -> std::result::Result<Vec<Ref>, String> {
    let items = v
        .as_array()
        .ok_or_else(|| format!("refs must be a list: {FIELD_FORM}"))?;
    let mut out: Vec<Ref> = Vec::new();
    for item in items {
        let id = item["note"]
            .as_i64()
            .ok_or_else(|| format!("{item} in refs has no note number: {FIELD_FORM}"))?;
        let rel = item["rel"].as_str().unwrap_or_default();
        let relation = Relation::ALL
            .into_iter()
            .find(|r| r.field() == rel)
            .ok_or_else(|| format!("{rel:?} for #{id} in refs is not a relation: {FIELD_FORM}"))?;
        match out.iter().find(|r| r.id == id) {
            Some(r) if r.relation != relation => {
                return Err(format!(
                    "#{id} is in refs twice, as {} and {}; give it one relation",
                    r.relation.field(),
                    relation.field()
                ))
            }
            Some(_) => {}
            None => out.push(Ref { relation, id }),
        }
    }
    Ok(out)
}

/// Whether `story` carries a refs line of its own: refused when refs are
/// given as the field, so a relation is never read from prose.
pub fn has_line(story: &str) -> bool {
    story.lines().any(|l| body_of(l).is_some())
}

/// The form a refs line takes, for a refusal to quote.
pub const FORM: &str =
    "`refs: supersedes #N · builds on #N · see #N · files path/a.rs, path/b.rs` \
     (any of them, ids and paths comma-separated), or `refs: none` when no note is \
     related (`refs: none · files path/a.rs` still declares files)";

/// What follows `refs:` when `line` is a refs line. A refs line is about the
/// note, not a statement of it: the splitter leaves it out.
pub fn body_of(line: &str) -> Option<&str> {
    let l = line.trim();
    l.get(..5)
        .filter(|head| head.eq_ignore_ascii_case("refs:"))
        .map(|_| l[5..].trim())
}

/// The note refs a story declares: `Ok(vec![])` for `refs: none`, `Err`
/// with the reason when the line is missing, repeated or malformed.
pub fn parse(story: &str) -> std::result::Result<Vec<Ref>, String> {
    declared(story).map(|(notes, _)| notes)
}

/// The files a story's refs line declares the note is about, as written.
/// Empty when it declares none or the line does not parse.
pub fn files(story: &str) -> Vec<String> {
    declared(story).map(|(_, f)| f).unwrap_or_default()
}

/// The one refs line of `story`, read: its note refs and its files.
fn declared(story: &str) -> std::result::Result<(Vec<Ref>, Vec<String>), String> {
    let lines: Vec<&str> = story.lines().filter_map(body_of).collect();
    let body = match lines.as_slice() {
        [] if story.to_lowercase().contains(" refs:") => {
            return Err(format!(
                "the refs line must be a line of its own: put a newline before `refs:`; {FORM}"
            ))
        }
        [] => return Err(format!("the note has no refs line: end it with {FORM}")),
        [one] => *one,
        _ => return Err(format!("the note has {} refs lines; give one", lines.len())),
    };
    let mut out: Vec<Ref> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut none = false;
    let mut in_files = false;
    let mut relation: Option<Relation> = None;
    for item in body.split(['·', ',', ';']).map(str::trim) {
        if item.is_empty() {
            continue;
        }
        if item.eq_ignore_ascii_case("none") {
            none = true;
            in_files = false;
            continue;
        }
        let head = item.split_whitespace().next().unwrap_or_default();
        if head.eq_ignore_ascii_case("files") || head.eq_ignore_ascii_case("file") {
            in_files = true;
            let rest = item[head.len()..].trim();
            if !rest.is_empty() {
                files.push(rest.to_string());
            }
            continue;
        }
        let Some(hash) = item.rfind('#') else {
            if in_files {
                files.push(item.to_string());
                continue;
            }
            return Err(format!(
                "{item:?} in the refs line names no #id; use {FORM}"
            ));
        };
        in_files = false;
        let (word, num) = (item[..hash].trim(), &item[hash + 1..]);
        if !word.is_empty() {
            relation = Some(Relation::parse(word).ok_or_else(|| {
                format!(
                    "{word:?} in the refs line is not a relation: use supersedes, builds on, see or files"
                )
            })?);
        }
        let Some(relation) = relation else {
            return Err(format!(
                "#{num} in the refs line has no relation before it; use {FORM}"
            ));
        };
        let id: i64 = num
            .parse()
            .map_err(|_| format!("{item:?} in the refs line is not a note number"))?;
        match out.iter().find(|r| r.id == id) {
            Some(r) if r.relation != relation => {
                return Err(format!(
                    "#{id} is named twice in the refs line, as {} and {}; give it one relation",
                    r.relation.as_str(),
                    relation.as_str()
                ))
            }
            Some(_) => {}
            None => out.push(Ref { relation, id }),
        }
    }
    if none && !out.is_empty() {
        return Err("the refs line says none and names notes; give one or the other".into());
    }
    if !none && out.is_empty() {
        return Err(format!(
            "the refs line names no note: name the notes it relates to, or say none; use {FORM}"
        ));
    }
    files.dedup();
    Ok((out, files))
}

/// Why refs cannot be recorded: one names a note that does not exist, one the
/// record does not count or whose words are gone, or a replacement of one that
/// cannot be replaced. `None` when every ref can be.
///
/// A note that links to one that waits would wait itself, and never be recalled.
pub fn refusal(conn: &Connection, refs: &[Ref]) -> Result<Option<String>> {
    for r in refs {
        let row: Option<Option<i64>> = conn
            .query_row(
                "SELECT superseded_by FROM insights WHERE id = ?1",
                [r.id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(replaced_by) = row else {
            return Ok(Some(format!(
                "the refs line names #{}, and there is no note #{}: name only notes you were shown",
                r.id, r.id
            )));
        };
        if let Some(why) = crate::record::outside(conn, r.id)? {
            return Ok(Some(format!("#{} cannot be in refs: {why}", r.id)));
        }
        if r.relation == Relation::Supersedes {
            if let Some(newer) = replaced_by {
                return Ok(Some(format!(
                    "#{} was already replaced by #{newer}: supersede #{newer} instead",
                    r.id
                )));
            }
            if let Err(e) = crate::source::supersedable(conn, r.id) {
                return Ok(Some(e.to_string()));
            }
        }
    }
    Ok(None)
}

/// How far back a note counts as shown before a save: one stretch of work,
/// the same window a note's evidence is looked for in.
pub const SHOWN_DAYS: u64 = 3;

/// Record that `notes` were put in front of an agent working in `folder`.
pub fn mark_shown(conn: &Connection, folder: &str, notes: &[i64]) -> Result<()> {
    let folder = crate::observe::folder_key(folder);
    let now = crate::store::stamp::utcnow_iso();
    let mut stmt = conn.prepare(
        "INSERT INTO notes_shown_in (folder, note_id, shown_at) VALUES (?1, ?2, ?3)
         ON CONFLICT (folder, note_id) DO UPDATE SET shown_at = excluded.shown_at",
    )?;
    for n in notes {
        stmt.execute(params![folder, n, now])?;
    }
    Ok(())
}

/// The notes shown to an agent working in `folder`, above it or below it,
/// in the last [`SHOWN_DAYS`], most recent first, at most `limit`.
pub fn shown_in(conn: &Connection, folder: &str, limit: usize) -> Result<Vec<i64>> {
    let folder = crate::observe::folder_key(folder);
    let since = crate::store::stamp::utc_iso_days_ago(SHOWN_DAYS);
    let mut stmt = conn.prepare(
        "SELECT s.note_id FROM notes_shown_in s
          WHERE s.shown_at >= ?2
            AND (s.folder = ?1
                 OR substr(?1, 1, length(s.folder) + 1) = s.folder || '/'
                 OR substr(s.folder, 1, length(?1) + 1) = ?1 || '/')
          GROUP BY s.note_id
          ORDER BY MAX(s.shown_at) DESC, s.note_id DESC
          LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![folder, since, limit as i64], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The refs naming a note never shown in `folder` in the last
/// [`SHOWN_DAYS`]: perhaps a number misremembered, said back with the save.
pub fn unshown(conn: &Connection, folder: &str, refs: &[Ref]) -> Result<Vec<i64>> {
    let shown = shown_in(conn, folder, usize::MAX >> 1)?;
    Ok(refs
        .iter()
        .map(|r| r.id)
        .filter(|id| !shown.contains(id))
        .collect())
}

/// How one attempt to save a new note fared with its refs line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// Saved with refs naming notes.
    Refs,
    /// Saved with `refs: none`.
    NoneDeclared,
    /// Refused: the story had no refs line.
    NoLine,
    /// Refused: the line was malformed or repeated.
    Malformed,
    /// Refused: a ref named a note that does not exist, or one already
    /// replaced, or the `supersedes` argument disagreed with the line.
    BadRef,
    /// Refused: a declared file is no file of a git repository.
    BadFile,
}

impl Attempt {
    pub fn as_str(self) -> &'static str {
        match self {
            Attempt::Refs => "refs",
            Attempt::NoneDeclared => "none",
            Attempt::NoLine => "refused_no_line",
            Attempt::Malformed => "refused_malformed",
            Attempt::BadRef => "refused_bad_ref",
            Attempt::BadFile => "refused_bad_file",
        }
    }

    /// The refusal [`parse`] gave, as an attempt.
    pub fn of_parse_error(reason: &str) -> Attempt {
        if reason.starts_with("the note has no refs line") {
            Attempt::NoLine
        } else {
            Attempt::Malformed
        }
    }
}

/// One save attempt, for measuring how agents use refs lines. Counts only:
/// the story is not kept for a refused save.
#[derive(Debug, Clone, Default)]
pub struct Logged<'a> {
    pub folder: Option<&'a str>,
    pub harness: Option<&'a str>,
    pub note_id: Option<i64>,
    pub refs: usize,
    pub unshown: usize,
    pub unreferenced: usize,
}

/// Record one save attempt.
pub fn log_attempt(conn: &Connection, outcome: Attempt, l: &Logged) -> Result<()> {
    conn.execute(
        "INSERT INTO save_attempts (at, folder, harness, outcome, note_id, refs, unshown, unreferenced)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            crate::store::stamp::utcnow_iso(),
            l.folder.map(crate::observe::folder_key),
            l.harness,
            outcome.as_str(),
            l.note_id,
            l.refs as i64,
            l.unshown as i64,
            l.unreferenced as i64,
        ],
    )?;
    Ok(())
}

/// Add `refs` to note `id` that already exists, keeping the edges it has: an
/// agent that reads two notes and sees how they relate says so after the
/// fact. A relation declared again for the same pair is replaced.
pub fn declare_on(conn: &Connection, id: i64, refs: &[Ref]) -> Result<()> {
    let mut stmt = conn.prepare(
        "INSERT OR REPLACE INTO note_refs (note_id, ref_id, relation, declared_at)
         VALUES (?1, ?2, ?3, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))",
    )?;
    for r in refs {
        stmt.execute(params![id, r.id, r.relation.as_str()])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::NewNote;

    fn r(relation: Relation, id: i64) -> Ref {
        Ref { relation, id }
    }

    #[test]
    fn a_relation_is_the_same_one_in_the_record() {
        for relation in Relation::ALL {
            let rel = Rel::from(relation);
            assert_eq!(Relation::from(rel), relation);
            assert_eq!(rel.as_str(), relation.field());
        }
    }

    #[test]
    fn a_refs_line_names_each_relation_and_its_notes() {
        assert_eq!(
            parse("The loan moved.\nrefs: supersedes #4993 · builds on #5832 · see #5747, #5748"),
            Ok(vec![
                r(Relation::Supersedes, 4993),
                r(Relation::BuildsOn, 5832),
                r(Relation::See, 5747),
                r(Relation::See, 5748),
            ])
        );
        assert_eq!(
            parse("x\n  REFS:   Builds  On #12; see #3"),
            Ok(vec![r(Relation::BuildsOn, 12), r(Relation::See, 3),])
        );
        assert_eq!(parse("x\nrefs: none"), Ok(vec![]));
        assert_eq!(
            files("x\nrefs: builds on #3 · files crates/a.rs, docs/b.md"),
            vec!["crates/a.rs".to_string(), "docs/b.md".to_string()]
        );
        assert_eq!(parse("x\nrefs: none · files a.rs"), Ok(vec![]));
        assert_eq!(
            files("x\nrefs: none · files a.rs"),
            vec!["a.rs".to_string()]
        );
        assert!(parse("x\nrefs: files a.rs")
            .unwrap_err()
            .contains("names no note"));
        assert!(parse("x\nrefs: none · see #3")
            .unwrap_err()
            .contains("one or the other"));
        assert_eq!(parse("x\nrefs: None"), Ok(vec![]));
    }

    #[test]
    fn a_story_without_one_good_refs_line_is_refused() {
        assert!(parse("just prose, supersedes #4993")
            .unwrap_err()
            .contains("no refs line"));
        assert!(parse("x\nrefs: none\nrefs: see #1")
            .unwrap_err()
            .contains("2 refs lines"));
        assert!(parse("x\nrefs:").unwrap_err().contains("names no note"));
        assert!(parse("x\nrefs: #12").unwrap_err().contains("no relation"));
        assert!(parse("x\nrefs: replaces #12")
            .unwrap_err()
            .contains("not a relation"));
        assert!(parse("x\nrefs: see 12")
            .unwrap_err()
            .contains("names no #id"));
        assert!(parse("x\nrefs: see #12x")
            .unwrap_err()
            .contains("not a note number"));
        assert!(parse("x\nrefs: see #12 · supersedes #12")
            .unwrap_err()
            .contains("named twice"));
        // A prose mention of refs is not the line.
        assert!(parse("the refs: line comes last").is_err());
        assert!(parse("a fact. refs: none")
            .unwrap_err()
            .contains("line of its own"));
    }

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn a_note_shown_in_a_folder_or_one_above_or_below_it_counts_as_shown() {
        let conn = ledger();
        let note = |t: &str| {
            crate::save_note(
                &conn,
                &NewNote {
                    story: t,
                    note_type: "decision",
                    ..NewNote::default()
                },
            )
            .unwrap()
        };
        let (a, b, c) = (note("one"), note("two"), note("three"));
        mark_shown(&conn, "D:\\w\\crag", &[a, b]).unwrap();
        mark_shown(&conn, "D:/w/crag-ops", &[c]).unwrap();
        let got = shown_in(&conn, "D:/w/crag/src", 10).unwrap();
        assert_eq!(got.len(), 2);
        assert!(got.contains(&a) && got.contains(&b), "{got:?}");
        assert_eq!(shown_in(&conn, "D:/w", 10).unwrap().len(), 3);
        assert_eq!(
            unshown(
                &conn,
                "D:/w/crag",
                &[r(Relation::See, a), r(Relation::See, c)]
            )
            .unwrap(),
            vec![c]
        );
    }

    #[test]
    fn a_ref_to_no_note_or_to_a_replaced_one_is_refused() {
        let conn = ledger();
        let old = crate::save_note(
            &conn,
            &NewNote {
                story: "old",
                project: Some("p"),
                note_type: "decision",
                ..NewNote::default()
            },
        )
        .unwrap();
        let new = NewNote {
            story: "new",
            refs: &[r(Relation::Supersedes, old)],
            ..NewNote::default()
        };
        let new = crate::record::save(&conn, &Default::default(), &new)
            .unwrap()
            .id;
        assert_eq!(refusal(&conn, &[r(Relation::See, old)]).unwrap(), None);
        assert!(refusal(&conn, &[r(Relation::See, 999_999)])
            .unwrap()
            .unwrap()
            .contains("no note #999999"));
        assert!(refusal(&conn, &[r(Relation::Supersedes, old)])
            .unwrap()
            .unwrap()
            .contains(&format!("supersede #{new} instead")));
        declare_on(&conn, new, &[r(Relation::BuildsOn, old)]).unwrap();
        let rel: String = conn
            .query_row(
                "SELECT relation FROM note_refs WHERE note_id = ?1 AND ref_id = ?2",
                [new, old],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rel, "builds on");
    }
}
