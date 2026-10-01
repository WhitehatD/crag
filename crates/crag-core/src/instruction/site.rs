//! Where an instruction file states a check's claim, and which of its
//! sections have been extracted.
//!
//! THE-LOOP §6's Admit: a check's site is a pointer, re-resolved on every
//! extraction — never identity. A site is stored against the CONTENT of its section (the
//! section's hash) plus the claim's offset among that section's lines, and
//! the text of that line. Editing one section shifts every absolute line
//! number below it, but the sections below still hash the same, so their
//! sites keep resolving without anything being re-extracted.
//!
//! A check can be stated in more than one section. It stays live while any of
//! its sites remains, and retires only when a complete extraction of the file
//! as it stands no longer states it anywhere.

use crate::instruction::section::Section;
use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};

/// One place a check's claim is stated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub check_id: i64,
    pub section_hash: String,
    pub line_offset: usize,
    pub line_text: String,
}

/// Every site of every live check on one note.
pub fn sites_for_source(conn: &Connection, source_id: i64) -> Result<Vec<Site>> {
    let mut stmt = conn.prepare(
        "SELECT s.check_id, s.section_hash, s.line_offset, s.line_text
           FROM check_sites s JOIN checks c ON c.id = s.check_id
          WHERE c.insight_id = ?1 AND c.retired_at IS NULL
          ORDER BY s.check_id, s.section_hash, s.line_offset",
    )?;
    let rows = stmt.query_map([source_id], |r| {
        Ok(Site {
            check_id: r.get(0)?,
            section_hash: r.get(1)?,
            line_offset: r.get::<_, i64>(2)? as usize,
            line_text: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Every line each check is stated on in the file as it stands, 1-based,
/// ascending.
///
/// A site whose section still hashes the same resolves exactly. A site whose
/// section has changed since it was extracted falls back to the line whose
/// text is identical to the text it was extracted from — an edit elsewhere in
/// that section leaves the line itself findable. A check none of whose sites
/// resolve either way is absent from the map: its line is no longer in the
/// file.
pub fn current_lines(sites: &[Site], sections: &[Section], text: &str) -> HashMap<i64, Vec<usize>> {
    let by_hash: HashMap<&str, &Section> = sections.iter().map(|s| (s.hash.as_str(), s)).collect();
    // A site whose section changed can only have moved into a section that
    // is itself new or changed. A section still hashing as it did when it was
    // extracted states exactly what its own sites say, so an identical line
    // there belongs to its own checks, never to one looking for its text.
    let known: HashSet<&str> = sites.iter().map(|s| s.section_hash.as_str()).collect();
    let owned: HashSet<usize> = sections
        .iter()
        .filter(|s| !known.contains(s.hash.as_str()))
        .flat_map(|s| s.lines.iter().copied())
        .collect();
    let file_lines: Vec<&str> = text.lines().collect();

    let mut out: HashMap<i64, Vec<usize>> = HashMap::new();
    for site in sites {
        let exact = by_hash
            .get(site.section_hash.as_str())
            .and_then(|s| s.lines.get(site.line_offset))
            .copied();
        let line = exact.or_else(|| {
            if site.line_text.trim().is_empty() {
                return None;
            }
            file_lines
                .iter()
                .enumerate()
                .find(|(i, l)| owned.contains(&(i + 1)) && l.trim() == site.line_text.trim())
                .map(|(i, _)| i + 1)
        });
        if let Some(line) = line {
            out.entry(site.check_id).or_default().push(line);
        }
    }
    for lines in out.values_mut() {
        lines.sort_unstable();
        lines.dedup();
    }
    out
}

/// Replace every site the note's checks hold in `section` with `stated` —
/// the (check, absolute line) pairs this extraction of the section produced —
/// and record the section as extracted.
pub fn restate(
    conn: &Connection,
    source_id: i64,
    section: &Section,
    text: &str,
    stated: &[(i64, usize)],
) -> Result<()> {
    conn.execute(
        "DELETE FROM check_sites
          WHERE section_hash = ?1
            AND check_id IN (SELECT id FROM checks WHERE insight_id = ?2)",
        params![section.hash, source_id],
    )?;
    let file_lines: Vec<&str> = text.lines().collect();
    for &(check_id, line) in stated {
        let Some(offset) = section.lines.iter().position(|&l| l == line) else {
            continue;
        };
        let line_text = file_lines.get(line - 1).copied().unwrap_or_default();
        conn.execute(
            "INSERT OR IGNORE INTO check_sites (check_id, section_hash, line_offset, line_text)
             VALUES (?1, ?2, ?3, ?4)",
            params![check_id, section.hash, offset as i64, line_text],
        )?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO extractions (note_id, section_hash, extracted_at, heading)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            source_id,
            section.hash,
            crate::store::record::utcnow_iso(),
            section.heading.as_deref().unwrap_or_default()
        ],
    )?;
    Ok(())
}

/// Why one check-less line of an extracted section yields no check, stored
/// against the section's hash and the line's offset among its lines, like a
/// site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub section_hash: String,
    pub line_offset: usize,
    pub reason: String,
    pub why: Option<String>,
}

/// Replace every reason `source_id` holds for `section` with `reasons` — the
/// (absolute line, reason, why) triples this extraction of the section gave.
pub fn restate_reasons(
    conn: &Connection,
    source_id: i64,
    section: &Section,
    reasons: &[(
        usize,
        crate::instruction::propose::LineReason,
        Option<String>,
    )],
) -> Result<()> {
    conn.execute(
        "DELETE FROM line_reasons WHERE source_id = ?1 AND section_hash = ?2",
        params![source_id, section.hash],
    )?;
    for (line, reason, why) in reasons {
        let Some(offset) = section.lines.iter().position(|l| l == line) else {
            continue;
        };
        conn.execute(
            "INSERT OR REPLACE INTO line_reasons
               (source_id, section_hash, line_offset, reason, why)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![source_id, section.hash, offset as i64, reason.as_str(), why],
        )?;
    }
    Ok(())
}

/// Every stored reason on `source_id`, under any section hash.
pub fn reasons_for_source(conn: &Connection, source_id: i64) -> Result<Vec<Reason>> {
    let mut stmt = conn.prepare(
        "SELECT section_hash, line_offset, reason, why FROM line_reasons
          WHERE source_id = ?1 ORDER BY section_hash, line_offset",
    )?;
    let rows = stmt.query_map([source_id], |r| {
        Ok(Reason {
            section_hash: r.get(0)?,
            line_offset: r.get::<_, i64>(1)? as usize,
            reason: r.get(2)?,
            why: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Record the heading of every section of the file as it stands whose
/// extraction row predates headings being recorded. Such a row's hash is a
/// section still in the file, so its heading is that section's.
pub fn name_extractions(conn: &Connection, source_id: i64, sections: &[Section]) -> Result<()> {
    for s in sections {
        conn.execute(
            "UPDATE extractions SET heading = ?3
              WHERE note_id = ?1 AND section_hash = ?2 AND heading IS NULL",
            params![source_id, s.hash, s.heading.as_deref().unwrap_or_default()],
        )?;
    }
    Ok(())
}

/// Each extracted section hash of `source_id` with the heading it had when
/// extracted: `Some("")` for a section with none, `None` when the row
/// predates headings being recorded.
pub fn extraction_headings(
    conn: &Connection,
    source_id: i64,
) -> Result<Vec<(String, Option<String>)>> {
    let mut stmt = conn.prepare(
        "SELECT section_hash, heading FROM extractions WHERE note_id = ?1 ORDER BY section_hash",
    )?;
    let rows = stmt.query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One `uncheckable` line of the file as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncheckable {
    pub line: usize,
    pub text: String,
    pub why: String,
}

/// What the status block says about the file's lines beyond its checks: the
/// lines the agent called uncheckable, and the sections proposed before that
/// have changed since.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Uncheckable lines in sections whose hash is unchanged, ascending.
    pub uncheckable: Vec<Uncheckable>,
    /// The heading of each section that awaits extraction and was extracted
    /// before under different text, in file order.
    pub edited: Vec<String>,
    /// Sections awaiting extraction that were never extracted in any form,
    /// counted only once the file has been proposed at all.
    pub never_proposed: usize,
}

/// What a section with no heading is called in the block.
pub const NO_HEADING: &str = "(no heading)";

/// [`Coverage`] of `text`, from what the ledger holds for its source.
///
/// An uncheckable reason resolves only through its section's hash: a line
/// whose section changed is not listed, because its offset no longer names
/// the line the agent judged.
///
/// A section awaiting extraction counts as edited when a section hash no
/// longer in the file was extracted with the same heading, or holds a site
/// whose line text the section still contains. Otherwise it is new.
pub fn coverage(
    sites: &[Site],
    reasons: &[Reason],
    extractions: &[(String, Option<String>)],
    sections: &[Section],
    text: &str,
) -> Coverage {
    let file_lines: Vec<&str> = text.lines().collect();
    let by_hash: HashMap<&str, &Section> = sections.iter().map(|s| (s.hash.as_str(), s)).collect();

    let mut uncheckable: Vec<Uncheckable> = reasons
        .iter()
        .filter(|r| r.reason == crate::instruction::propose::LineReason::Uncheckable.as_str())
        .filter_map(|r| {
            let line = *by_hash
                .get(r.section_hash.as_str())?
                .lines
                .get(r.line_offset)?;
            Some(Uncheckable {
                line,
                text: file_lines.get(line - 1)?.trim().to_string(),
                why: r.why.clone().unwrap_or_default(),
            })
        })
        .collect();
    uncheckable.sort_by_key(|u| u.line);

    let extracted: HashSet<&str> = extractions.iter().map(|(h, _)| h.as_str()).collect();
    let orphan_headings: HashSet<&str> = extractions
        .iter()
        .filter(|(h, _)| !by_hash.contains_key(h.as_str()))
        .filter_map(|(_, heading)| heading.as_deref())
        .collect();
    let orphan_lines: HashSet<&str> = sites
        .iter()
        .filter(|s| !by_hash.contains_key(s.section_hash.as_str()))
        .map(|s| s.line_text.trim())
        .filter(|t| !t.is_empty())
        .collect();

    let mut edited = Vec::new();
    let mut new = 0;
    for s in sections
        .iter()
        .filter(|s| !extracted.contains(s.hash.as_str()))
    {
        let same_heading = orphan_headings.contains(s.heading.as_deref().unwrap_or_default());
        let same_line = s.lines.iter().any(|&l| {
            file_lines
                .get(l - 1)
                .is_some_and(|t| orphan_lines.contains(t.trim()))
        });
        if same_heading || same_line {
            edited.push(s.heading.clone().unwrap_or_else(|| NO_HEADING.into()));
        } else {
            new += 1;
        }
    }
    Coverage {
        uncheckable,
        edited,
        never_proposed: if extractions.is_empty() { 0 } else { new },
    }
}

/// How much of a source's text has been answered line by line through
/// `propose` — the same count for a note's story as for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LineCoverage {
    /// Every line of the text a verdict is owed for, across its sections.
    pub lines_owed: usize,
    /// The lines of sections proposed in their current form. A section is
    /// admitted only with a verdict for every line, so each of its lines
    /// was answered — with checks, a rewrite, or a reason.
    pub lines_answered: usize,
    /// Live checks stated on a line of a section proposed in its current
    /// form. A check added with `save` and never placed on a line is not
    /// counted: it covers no line.
    pub checks: usize,
    /// Lines of those sections given the reason `uncheckable`.
    pub uncheckable: usize,
}

/// Every line of `text` a verdict is owed for, across its sections — a
/// status block's lines excluded, as the split excludes them.
pub fn lines_owed(text: &str) -> usize {
    crate::instruction::section::split(text)
        .iter()
        .map(|s| s.lines.len())
        .sum()
}

/// [`LineCoverage`] of `text`, the text `source_id` stands for, or `None`
/// when no section of it has ever been proposed — a source nobody has read
/// line by line has no coverage to report, which is not the same as none.
pub fn line_coverage(
    conn: &Connection,
    source_id: i64,
    text: &str,
) -> Result<Option<LineCoverage>> {
    let done = extracted(conn, source_id)?;
    if done.is_empty() {
        return Ok(None);
    }
    let sections = crate::instruction::section::split(text);
    let answered: HashMap<&str, &Section> = sections
        .iter()
        .filter(|s| done.contains(&s.hash))
        .map(|s| (s.hash.as_str(), s))
        .collect();
    let in_answered =
        |hash: &str, offset: usize| answered.get(hash).is_some_and(|s| offset < s.lines.len());
    let checks: HashSet<i64> = sites_for_source(conn, source_id)?
        .into_iter()
        .filter(|s| in_answered(&s.section_hash, s.line_offset))
        .map(|s| s.check_id)
        .collect();
    let uncheckable = reasons_for_source(conn, source_id)?
        .into_iter()
        .filter(|r| r.reason == crate::instruction::propose::LineReason::Uncheckable.as_str())
        .filter(|r| in_answered(&r.section_hash, r.line_offset))
        .count();
    Ok(Some(LineCoverage {
        lines_owed: lines_owed(text),
        lines_answered: answered.values().map(|s| s.lines.len()).sum(),
        checks: checks.len(),
        uncheckable,
    }))
}

/// The hashes of `source_id`'s sections that have been extracted.
pub fn extracted(conn: &Connection, source_id: i64) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT section_hash FROM extractions WHERE note_id = ?1")?;
    let rows = stmt.query_map([source_id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

/// Checks on `source_id` that no longer state their claim anywhere.
///
/// While any section of the file as it stands awaits extraction, a site on a
/// section that has since changed may be the only record that a claim is
/// still there — the edited section has simply not been re-read yet — so
/// those sites are kept and nothing they hold is retired. Once every current
/// section is extracted, such sites describe text the file no longer has:
/// they are dropped, along with the extraction records and line reasons of
/// sections that no longer exist.
///
/// `touched` are the checks that held a site in the section just restated.
/// While the file is incomplete, only those of them left with no site are
/// known to be gone; once it is complete, every check without a site is.
/// Returned checks are for the caller to retire.
pub fn settle(
    conn: &Connection,
    source_id: i64,
    sections: &[Section],
    touched: &HashSet<i64>,
) -> Result<Vec<i64>> {
    let current: HashSet<&str> = sections.iter().map(|s| s.hash.as_str()).collect();
    let done = extracted(conn, source_id)?;
    let complete = current.iter().all(|h| done.contains(*h));
    if complete {
        let stale: Vec<String> = done
            .iter()
            .filter(|h| !current.contains(h.as_str()))
            .cloned()
            .collect();
        for hash in &stale {
            conn.execute(
                "DELETE FROM check_sites
                  WHERE section_hash = ?1
                    AND check_id IN (SELECT id FROM checks WHERE insight_id = ?2)",
                params![hash, source_id],
            )?;
            conn.execute(
                "DELETE FROM extractions WHERE note_id = ?1 AND section_hash = ?2",
                params![source_id, hash],
            )?;
            conn.execute(
                "DELETE FROM line_reasons WHERE source_id = ?1 AND section_hash = ?2",
                params![source_id, hash],
            )?;
        }
    }
    let mut stmt = conn.prepare(
        "SELECT c.id FROM checks c
          WHERE c.insight_id = ?1 AND c.retired_at IS NULL
            AND NOT EXISTS (SELECT 1 FROM check_sites s WHERE s.check_id = c.id)",
    )?;
    let siteless = stmt
        .query_map([source_id], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(siteless
        .into_iter()
        .filter(|id| complete || touched.contains(id))
        .collect())
}

/// The checks of `source_id` holding a site in the section hashed `hash`.
pub fn stated_in(conn: &Connection, source_id: i64, hash: &str) -> Result<HashSet<i64>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT s.check_id FROM check_sites s JOIN checks c ON c.id = s.check_id
          WHERE s.section_hash = ?1 AND c.insight_id = ?2",
    )?;
    let rows = stmt.query_map(params![hash, source_id], |r| r.get::<_, i64>(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instruction::section::split;

    fn site(check_id: i64, section: &Section, offset: usize, text: &str) -> Site {
        Site {
            check_id,
            section_hash: section.hash.clone(),
            line_offset: offset,
            line_text: text.into(),
        }
    }

    #[test]
    fn an_unchanged_section_resolves_by_hash_after_lines_above_it_move() {
        let before = "# A\nalpha\n\n# B\nthe entry is bin/x.js\n";
        let sections = split(before);
        let s = site(1, &sections[1], 1, "the entry is bin/x.js");
        // Two lines inserted into section A shift section B down.
        let after = "# A\nalpha\nmore\nand more\n\n# B\nthe entry is bin/x.js\n";
        let now = split(after);
        assert_eq!(now[1].hash, sections[1].hash, "B did not change");
        assert_eq!(current_lines(&[s], &now, after).get(&1), Some(&vec![7]));
    }

    #[test]
    fn a_changed_section_falls_back_to_the_lines_own_text() {
        let before = "# B\nthe entry is bin/x.js\nother\n";
        let sections = split(before);
        let s = site(1, &sections[0], 1, "the entry is bin/x.js");
        let after = "# B\nnew first line\nthe entry is bin/x.js\nother\n";
        let now = split(after);
        assert_ne!(now[0].hash, sections[0].hash);
        assert_eq!(current_lines(&[s], &now, after).get(&1), Some(&vec![3]));
    }

    #[test]
    fn a_changed_sections_line_is_never_found_in_an_unchanged_section() {
        let before = "# A
use bin/x.js

# B
use bin/x.js
";
        let sections = split(before);
        let sites = vec![
            site(10, &sections[0], 1, "use bin/x.js"),
            site(20, &sections[1], 1, "use bin/x.js"),
        ];
        // A loses its line; B, unchanged, still states the same text.
        let after = "# A
something else

# B
use bin/x.js
";
        let now = split(after);
        let lines = current_lines(&sites, &now, after);
        assert_eq!(lines.get(&20), Some(&vec![5]));
        assert_eq!(lines.get(&10), None, "check 10's line is gone, not B's");
    }

    #[test]
    fn a_deleted_line_does_not_resolve() {
        let before = "# B\nthe entry is bin/x.js\n";
        let s = site(1, &split(before)[0], 1, "the entry is bin/x.js");
        let after = "# B\nsomething else entirely\n";
        assert!(current_lines(&[s], &split(after), after).is_empty());
    }

    fn reason(section: &Section, offset: usize, reason: &str, why: Option<&str>) -> Reason {
        Reason {
            section_hash: section.hash.clone(),
            line_offset: offset,
            reason: reason.into(),
            why: why.map(Into::into),
        }
    }

    #[test]
    fn an_uncheckable_line_is_listed_only_while_its_section_is_unchanged() {
        let before = "# A\nkeep it simple\n\n# B\nprefer clarity\n";
        let sections = split(before);
        let reasons = vec![
            reason(&sections[0], 0, "structural", None),
            reason(&sections[0], 1, "uncheckable", Some("taste")),
            reason(&sections[1], 1, "uncheckable", Some("intent")),
        ];
        let after = "# A\nkeep it simple, always\nand short\n\n# B\nprefer clarity\n";
        let now = split(after);
        assert_eq!(now[1].hash, sections[1].hash, "B did not change");
        let c = coverage(&[], &reasons, &[], &now, after);
        assert_eq!(
            c.uncheckable,
            vec![Uncheckable {
                line: 6,
                text: "prefer clarity".into(),
                why: "intent".into()
            }],
            "A changed, so its offset names nothing; B moved and is found by hash"
        );
    }

    #[test]
    fn a_section_awaiting_extraction_is_edited_when_it_was_extracted_before() {
        let before = "# A\nuse bin/x.js\n\n# B\nbeta\n";
        let old = split(before);
        let extractions = vec![
            (old[0].hash.clone(), Some("# A".to_string())),
            (old[1].hash.clone(), Some("# B".to_string())),
        ];
        // A's text changed; a new section C appeared.
        let after = "# A\nuse bin/y.js\n\n# B\nbeta\n\n# C\ngamma\n";
        let now = split(after);
        let c = coverage(&[], &[], &extractions, &now, after);
        assert_eq!(c.edited, vec!["# A".to_string()]);
        assert_eq!(c.never_proposed, 1);

        // A row from before headings were recorded: the site's line text,
        // still in the renamed section, is what links it.
        let renamed = "# A, renamed\nuse bin/x.js\n\n# B\nbeta\n";
        let legacy = vec![
            (old[0].hash.clone(), None),
            (old[1].hash.clone(), Some("# B".to_string())),
        ];
        let sites = vec![site(1, &old[0], 1, "use bin/x.js")];
        let now = split(renamed);
        let c = coverage(&sites, &[], &legacy, &now, renamed);
        assert_eq!(c.edited, vec!["# A, renamed".to_string()]);
        assert_eq!(c.never_proposed, 0);

        // A file never proposed has nothing edited and nothing counted new.
        let c = coverage(&[], &[], &[], &now, renamed);
        assert_eq!(c, Coverage::default());
    }

    #[test]
    fn an_extraction_row_without_a_heading_is_named_from_the_file() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let sections = split("intro\n\n# A\nalpha\n");
        for s in &sections {
            conn.execute(
                "INSERT INTO extractions (note_id, section_hash, extracted_at)
                 VALUES (7, ?1, 'then')",
                [&s.hash],
            )
            .unwrap();
        }
        name_extractions(&conn, 7, &sections).unwrap();
        let mut got = extraction_headings(&conn, 7).unwrap();
        got.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(
            got,
            vec![
                (sections[0].hash.clone(), Some(String::new())),
                (sections[1].hash.clone(), Some("# A".to_string())),
            ]
        );
    }

    /// Ten lines: six structural, three stating a check each, one
    /// uncheckable.
    const NOTE: &str = "# Retry

Retry lives in a.rs.
b.rs is gone.

## Details
- c.rs holds the cap
---
Retries are idempotent.
* * *";

    #[test]
    fn a_proposed_notes_coverage_counts_every_line_and_a_never_proposed_one_has_none() {
        use crate::instruction::propose::{unanswered_structural, LineReason};
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let note =
            crate::recall::save_note(&conn, NOTE, Some("crag"), "decision", None, None).unwrap();
        assert_eq!(lines_owed(NOTE), 10);
        assert_eq!(line_coverage(&conn, note, NOTE).unwrap(), None);

        let check = |claim: &str| {
            let draft = crate::recall::CheckDraft {
                claim: claim.into(),
                kind: crate::Kind::Path,
                spec: crate::spec::Spec(serde_json::json!({ "path": "/nowhere/x" })),
                label: None,
                reads: Vec::new(),
            };
            crate::recall::attach(&conn, note, &draft, &|_| None, None).unwrap()
        };
        let stated = [(check("a.rs"), 3), (check("b.rs"), 4), (check("c.rs"), 7)];
        let sections = split(NOTE);
        let mut structural = 0;
        for section in &sections {
            let given: HashSet<usize> = stated
                .iter()
                .map(|&(_, l)| l)
                .chain([9])
                .filter(|l| section.lines.contains(l))
                .collect();
            let mut reasons: Vec<(usize, LineReason, Option<String>)> =
                unanswered_structural(section, NOTE, &given)
                    .into_iter()
                    .map(|l| (l, LineReason::Structural, None))
                    .collect();
            structural += reasons.len();
            if section.lines.contains(&9) {
                reasons.push((9, LineReason::Uncheckable, Some("taste".into())));
            }
            let mine: Vec<(i64, usize)> = stated
                .iter()
                .copied()
                .filter(|(_, l)| section.lines.contains(l))
                .collect();
            restate(&conn, note, section, NOTE, &mine).unwrap();
            restate_reasons(&conn, note, section, &reasons).unwrap();
        }
        assert_eq!(structural, 6, "crag answers the six structural lines");
        assert_eq!(
            line_coverage(&conn, note, NOTE).unwrap(),
            Some(LineCoverage {
                lines_owed: 10,
                lines_answered: 10,
                checks: 3,
                uncheckable: 1,
            })
        );
    }

    #[test]
    fn a_check_stated_twice_reports_both_lines() {
        let text = "# A\nuse bin/x.js\n\n# B\nuse bin/x.js\n";
        let sections = split(text);
        let sites = vec![
            site(1, &sections[1], 1, "use bin/x.js"),
            site(1, &sections[0], 1, "use bin/x.js"),
        ];
        assert_eq!(
            current_lines(&sites, &sections, text).get(&1),
            Some(&vec![2, 5])
        );
    }
}
