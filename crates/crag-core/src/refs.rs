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
use rusqlite::{params, Connection};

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
}

impl Relation {
    pub const ALL: [Relation; 3] = [Relation::Supersedes, Relation::BuildsOn, Relation::See];

    pub fn as_str(self) -> &'static str {
        match self {
            Relation::Supersedes => "supersedes",
            Relation::BuildsOn => "builds on",
            Relation::See => "see",
        }
    }

    fn parse(word: &str) -> Option<Relation> {
        let word = word.split_whitespace().collect::<Vec<_>>().join(" ");
        Relation::ALL
            .into_iter()
            .find(|r| r.as_str().eq_ignore_ascii_case(&word))
    }
}

/// One edge: this note `relation` note `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Ref {
    pub relation: Relation,
    pub id: i64,
}

/// The form a refs line takes, for a refusal to quote.
pub const FORM: &str =
    "`refs: supersedes #N · builds on #N · see #N` (any of them, ids comma-separated), \
     or `refs: none` when no note is related";

/// What follows `refs:` when `line` is a refs line. A refs line is about the
/// note, not a statement of it: the splitter leaves it out.
pub fn body_of(line: &str) -> Option<&str> {
    let l = line.trim();
    l.get(..5)
        .filter(|head| head.eq_ignore_ascii_case("refs:"))
        .map(|_| l[5..].trim())
}

/// The refs a story declares: `Ok(vec![])` for `refs: none`, `Err` with the
/// reason when the line is missing, repeated or malformed.
pub fn parse(story: &str) -> std::result::Result<Vec<Ref>, String> {
    let lines: Vec<&str> = story.lines().filter_map(body_of).collect();
    let body = match lines.as_slice() {
        [] => return Err(format!("the note has no refs line: end it with {FORM}")),
        [one] => *one,
        _ => return Err(format!("the note has {} refs lines; give one", lines.len())),
    };
    if body.eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    let mut out: Vec<Ref> = Vec::new();
    let mut relation: Option<Relation> = None;
    for item in body.split(['·', ',', ';']).map(str::trim) {
        if item.is_empty() {
            continue;
        }
        let Some(hash) = item.rfind('#') else {
            return Err(format!(
                "{item:?} in the refs line names no #id; use {FORM}"
            ));
        };
        let (word, num) = (item[..hash].trim(), &item[hash + 1..]);
        if !word.is_empty() {
            relation = Some(Relation::parse(word).ok_or_else(|| {
                format!(
                    "{word:?} in the refs line is not a relation: use supersedes, builds on or see"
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
    if out.is_empty() {
        return Err(format!("the refs line is empty: use {FORM}"));
    }
    Ok(out)
}

/// Why note `id`'s refs cannot be recorded: a ref to a note that does not
/// exist, or a replacement of one that cannot be replaced. `None` when
/// every ref can be.
pub fn refusal(conn: &Connection, refs: &[Ref]) -> Result<Option<String>> {
    for r in refs {
        let row: Option<(Option<i64>, Option<String>)> = conn
            .query_row(
                "SELECT superseded_by, origin FROM insights WHERE id = ?1",
                [r.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        let Some((replaced_by, _)) = row else {
            return Ok(Some(format!(
                "the refs line names #{}, and there is no note #{}: name only notes you were shown",
                r.id, r.id
            )));
        };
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

/// Record note `id`'s refs as edges, replacing any recorded before.
pub fn record(conn: &Connection, id: i64, refs: &[Ref]) -> Result<()> {
    conn.execute("DELETE FROM note_refs WHERE note_id = ?1", [id])?;
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO note_refs (note_id, ref_id, relation) VALUES (?1, ?2, ?3)",
    )?;
    for r in refs {
        stmt.execute(params![id, r.id, r.relation.as_str()])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(relation: Relation, id: i64) -> Ref {
        Ref { relation, id }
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
        assert!(parse("x\nrefs:").unwrap_err().contains("empty"));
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
    }

    fn ledger() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn a_ref_to_no_note_or_to_a_replaced_one_is_refused() {
        let conn = ledger();
        let old = crate::save_note(&conn, "old", Some("p"), "decision", None, None).unwrap();
        let new = crate::save_note(&conn, "new", Some("p"), "decision", None, Some(old)).unwrap();
        assert_eq!(refusal(&conn, &[r(Relation::See, old)]).unwrap(), None);
        assert!(refusal(&conn, &[r(Relation::See, 999_999)])
            .unwrap()
            .unwrap()
            .contains("no note #999999"));
        assert!(refusal(&conn, &[r(Relation::Supersedes, old)])
            .unwrap()
            .unwrap()
            .contains(&format!("supersede #{new} instead")));
        record(&conn, new, &[r(Relation::BuildsOn, old)]).unwrap();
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
