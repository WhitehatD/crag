//! Where an instruction file states a check's claim, and which of its
//! sections have been extracted.
//!
//! Admit: a check's site is a pointer, re-resolved on every
//! extraction, never identity. A site is stored against the CONTENT of its
//! section (the section's hash) plus the statement's index among that
//! section's statements, and the statement's text. Editing one section shifts
//! every absolute line number below it, but the sections below still hash the
//! same, so their sites keep resolving without anything being re-extracted.
//!
//! A check can be stated in more than one place. It stays live while any of
//! its sites remains, and retires only when a complete extraction of the file
//! as it stands no longer states it anywhere.

use crate::instruction::section::{Section, Statement};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// One place a check's claim is stated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub check_id: i64,
    pub section_hash: String,
    /// The statement's index within the section hashed `section_hash`.
    /// `None` for a site carried over from a line-based ledger whose
    /// statement could not be placed: it is found by its text alone.
    pub statement_index: Option<usize>,
    /// The statement's normalised text when it was extracted.
    pub statement_text: String,
}

/// Every site of every live check on one note.
pub fn sites_for_source(conn: &Connection, source_id: i64) -> Result<Vec<Site>> {
    let mut stmt = conn.prepare(
        "SELECT s.check_id, s.section_hash, s.statement_index, s.statement_text
           FROM check_sites s JOIN checks c ON c.id = s.check_id
          WHERE c.insight_id = ?1 AND c.retired_at IS NULL
          ORDER BY s.check_id, s.section_hash, s.statement_index",
    )?;
    let rows = stmt.query_map([source_id], |r| {
        Ok(Site {
            check_id: r.get(0)?,
            section_hash: r.get(1)?,
            statement_index: r.get::<_, Option<i64>>(2)?.map(|i| i as usize),
            statement_text: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// The text of the statement `check_id` was extracted from, when it was
/// placed on one: the first of its sites.
pub fn statement_of(conn: &Connection, check_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT statement_text FROM check_sites WHERE check_id = ?1
              ORDER BY rowid LIMIT 1",
            [check_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// A statement as it stands in the text now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// Its current line numbers, ascending.
    pub lines: Vec<usize>,
    pub text: String,
}

impl Placed {
    fn of(s: &Statement) -> Self {
        Self {
            lines: s.lines.clone(),
            text: s.text.clone(),
        }
    }

    pub fn first_line(&self) -> usize {
        self.lines.first().copied().unwrap_or(0)
    }
}

/// Every statement each check is stated in, in the text as it stands,
/// ordered by first line.
///
/// A site whose section still hashes the same resolves exactly, by index. A
/// site whose section has changed since it was extracted falls back to a
/// statement with the same text in a section that is itself new or changed:
/// an edit elsewhere in the section leaves the statement findable. A check
/// none of whose sites resolve either way is absent from the map: its
/// statement is no longer in the file ([`changed`] says where to look).
pub fn current_statements(sites: &[Site], sections: &[Section]) -> HashMap<i64, Vec<Placed>> {
    let by_hash: HashMap<&str, &Section> = sections.iter().map(|s| (s.hash.as_str(), s)).collect();
    // A site whose section changed can only have moved into a section that
    // is itself new or changed. A section still hashing as it did when it was
    // extracted states exactly what its own sites say, so an identical
    // statement there belongs to its own checks, never to one looking for
    // its text.
    let known: HashSet<&str> = sites.iter().map(|s| s.section_hash.as_str()).collect();
    let owned: Vec<&Statement> = sections
        .iter()
        .filter(|s| !known.contains(s.hash.as_str()))
        .flat_map(|s| s.statements.iter())
        .collect();

    let mut out: HashMap<i64, Vec<Placed>> = HashMap::new();
    for site in sites {
        let want = site.statement_text.trim();
        let own = by_hash.get(site.section_hash.as_str());
        let exact = match (own, site.statement_index) {
            (Some(s), Some(i)) => s.statements.get(i),
            // A carried-over site with no index, in a section that has not
            // changed: its statement is the one in that section saying it.
            (Some(s), None) if !want.is_empty() => s
                .statements
                .iter()
                .find(|st| st.text == want)
                .or_else(|| s.statements.iter().find(|st| st.text.contains(want))),
            _ => None,
        };
        let found = exact.or_else(|| {
            if want.is_empty() || own.is_some() {
                return None;
            }
            owned
                .iter()
                .copied()
                .find(|st| st.text == want)
                .or_else(|| {
                    site.statement_index
                        .is_none()
                        .then(|| owned.iter().copied().find(|st| st.text.contains(want)))
                        .flatten()
                })
        });
        if let Some(st) = found {
            out.entry(site.check_id).or_default().push(Placed::of(st));
        }
    }
    for placed in out.values_mut() {
        placed.sort_by(|a, b| a.lines.cmp(&b.lines));
        placed.dedup();
    }
    out
}

/// Every line each check is stated on, from [`current_statements`]: each
/// statement's lines, ascending.
pub fn current_lines(sites: &[Site], sections: &[Section]) -> HashMap<i64, Vec<usize>> {
    current_statements(sites, sections)
        .into_iter()
        .map(|(id, placed)| {
            let mut lines: Vec<usize> = placed.into_iter().flat_map(|p| p.lines).collect();
            lines.sort_unstable();
            lines.dedup();
            (id, lines)
        })
        .collect()
}

/// Where a check whose statement is no longer found should be proposed
/// again: the heading of the section that now holds what it was extracted
/// from, and that section's first line (0 when no section of the file can be
/// named).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub heading: String,
    pub line: usize,
}

/// The checks that have a site but whose statement [`current_statements`]
/// could not find, each with the section to propose again.
///
/// The section is the one awaiting extraction that has the heading the
/// site's section had when it was extracted, else the one awaiting
/// extraction that holds the site's statement text, else the only one
/// awaiting extraction. When none can be named, the old heading is given.
pub fn changed(
    sites: &[Site],
    sections: &[Section],
    extractions: &[(String, Option<String>)],
    found: &HashMap<i64, Vec<Placed>>,
) -> HashMap<i64, Changed> {
    let extracted: HashSet<&str> = extractions.iter().map(|(h, _)| h.as_str()).collect();
    let heading_of: HashMap<&str, &str> = extractions
        .iter()
        .filter_map(|(h, heading)| Some((h.as_str(), heading.as_deref()?)))
        .collect();
    let awaiting: Vec<&Section> = sections
        .iter()
        .filter(|s| !extracted.contains(s.hash.as_str()))
        .collect();
    let name = |s: &Section| s.heading.clone().unwrap_or_else(|| NO_HEADING.into());

    let mut out = HashMap::new();
    for site in sites {
        if found.contains_key(&site.check_id) || out.contains_key(&site.check_id) {
            continue;
        }
        let old = heading_of.get(site.section_hash.as_str()).copied();
        let want = site.statement_text.trim();
        let by_heading = old.and_then(|h| {
            awaiting
                .iter()
                .find(|s| s.heading.as_deref().unwrap_or_default() == h)
        });
        let by_text = || {
            awaiting
                .iter()
                .find(|s| !want.is_empty() && s.statements.iter().any(|st| st.text.contains(want)))
        };
        let only = || (awaiting.len() == 1).then(|| &awaiting[0]);
        let at = by_heading.or_else(by_text).or_else(only);
        out.insert(
            site.check_id,
            match at {
                Some(s) => Changed {
                    heading: name(s),
                    line: s.start_line,
                },
                None => Changed {
                    heading: match old {
                        Some("") | None => NO_HEADING.into(),
                        Some(h) => h.to_string(),
                    },
                    line: 0,
                },
            },
        );
    }
    out
}

/// The statement a line-based site stood for, in the text as it stands now:
/// the one whose lines include the site's resolved line when its section is
/// still in the text unchanged, else the first statement of any section whose
/// text contains the site's line text. `None` when neither finds one.
///
/// Returns the statement's index within its own section and its text.
pub fn resite_legacy(
    sections: &[Section],
    section_hash: &str,
    line_offset: usize,
    line_text: &str,
) -> Option<(usize, String)> {
    if let Some(section) = sections.iter().find(|s| s.hash == section_hash) {
        if let Some(&line) = section.lines.get(line_offset) {
            if let Some(st) = section
                .statements
                .iter()
                .find(|st| st.lines.contains(&line))
            {
                return Some((st.index, st.text.clone()));
            }
        }
    }
    let want = crate::instruction::statement::normalise_line(line_text);
    if want.is_empty() {
        return None;
    }
    sections
        .iter()
        .flat_map(|s| s.statements.iter())
        .find(|st| st.text.contains(&want))
        .map(|st| (st.index, st.text.clone()))
}

/// The statement index of a legacy reason: the statement of the section
/// hashed `section_hash` that includes its offset's line. A reason on a line
/// no statement includes (a heading, a fence marker) has none.
pub fn resite_legacy_reason(
    sections: &[Section],
    section_hash: &str,
    line_offset: usize,
) -> Option<usize> {
    let section = sections.iter().find(|s| s.hash == section_hash)?;
    let line = *section.lines.get(line_offset)?;
    section
        .statements
        .iter()
        .find(|st| st.lines.contains(&line))
        .map(|st| st.index)
}

/// The statement of `text` (a note's story, split the way a file is) that
/// names what `kind`/`spec` reads ([`crate::ground`]): its section's hash,
/// its index and its text. `None` when no statement names it. A note's check
/// is placed on that statement, so a fact about it is a fact about what the
/// note says, not about a claim the agent wrote beside it.
pub fn naming_statement(
    text: &str,
    kind: crate::spec::Kind,
    spec: &crate::spec::Spec,
) -> Option<(String, usize, String)> {
    crate::instruction::section::split(text)
        .into_iter()
        .find_map(|section| {
            section
                .statements
                .iter()
                .find(|st| crate::ground::admits(kind, spec, &st.text))
                .map(|st| (section.hash.clone(), st.index, st.text.clone()))
        })
}

/// Place `check_id` on one statement: a site, without marking the section
/// extracted (only a proposal of the whole section does that).
pub fn place(
    conn: &Connection,
    check_id: i64,
    (hash, index, text): &(String, usize, String),
) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO check_sites
           (check_id, section_hash, statement_index, statement_text)
         VALUES (?1, ?2, ?3, ?4)",
        params![check_id, hash, *index as i64, text],
    )?;
    Ok(())
}

/// Work out again what the live checks placed on one statement cover of it
/// ([`crate::ground::coverage`]), and store it on each: `covers` (`full` or
/// `partial`) and the gap, the anchors and words of the statement none of
/// them reads. Computed from the statement and the checks, never declared.
pub fn cover(conn: &Connection, hash: &str, index: usize) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.kind, c.spec_json, s.statement_text
           FROM check_sites s JOIN checks c ON c.id = s.check_id
          WHERE s.section_hash = ?1 AND s.statement_index = ?2 AND c.retired_at IS NULL",
    )?;
    let rows = stmt
        .query_map(params![hash, index as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let Some(text) = rows.first().map(|r| r.3.clone()) else {
        return Ok(());
    };
    let checks: Vec<(crate::spec::Kind, crate::spec::Spec)> = rows
        .iter()
        .filter_map(|(_, k, s, _)| {
            Some((
                crate::spec::Kind::parse(k)?,
                crate::spec::Spec::parse(s).ok()?,
            ))
        })
        .collect();
    let coverage = crate::ground::coverage(&text, &checks);
    let covers = match coverage.covers() {
        "full" => Some(crate::instruction::propose::Covers::Full),
        "partial" => Some(crate::instruction::propose::Covers::Partial),
        _ => None,
    };
    let gap = coverage.gap();
    for (id, ..) in &rows {
        set_adequacy(conn, *id, covers, gap.as_deref())?;
    }
    Ok(())
}

/// Replace every site the note's checks hold in `section` with `stated`:
/// the (check, statement index) pairs this extraction of the section
/// produced. Records the section as extracted.
pub fn restate(
    conn: &Connection,
    source_id: i64,
    section: &Section,
    stated: &[(i64, usize)],
) -> Result<()> {
    conn.execute(
        "DELETE FROM check_sites
          WHERE section_hash = ?1
            AND check_id IN (SELECT id FROM checks WHERE insight_id = ?2)",
        params![section.hash, source_id],
    )?;
    for &(check_id, index) in stated {
        let Some(statement) = section.statements.get(index) else {
            continue;
        };
        conn.execute(
            "INSERT OR IGNORE INTO check_sites
               (check_id, section_hash, statement_index, statement_text)
             VALUES (?1, ?2, ?3, ?4)",
            params![check_id, section.hash, index as i64, statement.text],
        )?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO extractions
           (note_id, section_hash, extracted_at, heading, content_hash)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            source_id,
            section.hash,
            crate::store::record::utcnow_iso(),
            section.heading.as_deref().unwrap_or_default(),
            section.content_hash
        ],
    )?;
    Ok(())
}

/// Store what a check's verdict said about how much of its statement it
/// reads ([`crate::instruction::propose::Covers`]): every proposal of the
/// check writes it again, so the latest statement of it stands.
pub fn set_adequacy(
    conn: &Connection,
    check_id: i64,
    covers: Option<crate::instruction::propose::Covers>,
    gap: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE checks SET covers = ?2, gap = ?3 WHERE id = ?1",
        params![
            check_id,
            covers.map(|c| c.as_str()),
            gap.map(str::trim).filter(|g| !g.is_empty())
        ],
    )?;
    Ok(())
}

/// What a check's verdict said about its statement: `covers` and `gap`.
/// `(None, None)` for a check born before verdicts said it, or never
/// proposed.
pub fn adequacy(conn: &Connection, check_id: i64) -> Result<(Option<String>, Option<String>)> {
    Ok(conn
        .query_row(
            "SELECT covers, gap FROM checks WHERE id = ?1",
            [check_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, None)))
}

/// What a check born before `covers` existed is rendered as.
pub const COVERAGE_NOT_STATED: &str = "coverage not stated";

/// Why one check-less statement of an extracted section yields no check,
/// stored against the section's hash and the statement's index, like a site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub section_hash: String,
    pub statement_index: usize,
    pub reason: String,
    pub why: Option<String>,
}

/// Replace every reason `source_id` holds for `section` with `reasons`: the
/// (statement index, reason, why) triples this extraction of the section
/// gave.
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
        "DELETE FROM statement_reasons WHERE source_id = ?1 AND section_hash = ?2",
        params![source_id, section.hash],
    )?;
    for (index, reason, why) in reasons {
        if *index >= section.statements.len() {
            continue;
        }
        conn.execute(
            "INSERT OR REPLACE INTO statement_reasons
               (source_id, section_hash, statement_index, reason, why, statement_text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                source_id,
                section.hash,
                *index as i64,
                reason.as_str(),
                why,
                section.statements[*index].text
            ],
        )?;
    }
    Ok(())
}

/// Every stored reason on `source_id`, under any section hash.
pub fn reasons_for_source(conn: &Connection, source_id: i64) -> Result<Vec<Reason>> {
    let mut stmt = conn.prepare(
        "SELECT section_hash, statement_index, reason, why FROM statement_reasons
          WHERE source_id = ?1 ORDER BY section_hash, statement_index",
    )?;
    let rows = stmt.query_map([source_id], |r| {
        Ok(Reason {
            section_hash: r.get(0)?,
            statement_index: r.get::<_, i64>(1)? as usize,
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

/// One `uncheckable` statement of the file as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uncheckable {
    /// The statement's first line.
    pub line: usize,
    pub text: String,
    pub why: String,
}

/// What the status block says about the file's statements beyond its
/// checks: the statements the agent called uncheckable, and the sections
/// proposed before that have changed since.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    /// Uncheckable statements in sections whose hash is unchanged, by line.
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

/// [`Coverage`] of the file split into `sections`, from what the ledger
/// holds for its source.
///
/// An uncheckable reason resolves only through its section's hash: a
/// statement whose section changed is not listed, because its index no
/// longer names the statement the agent judged.
///
/// A section awaiting extraction counts as edited when a section hash no
/// longer in the file was extracted with the same heading, or holds a site
/// whose statement the section still makes. Otherwise it is new.
pub fn coverage(
    sites: &[Site],
    reasons: &[Reason],
    extractions: &[(String, Option<String>)],
    sections: &[Section],
) -> Coverage {
    let by_hash: HashMap<&str, &Section> = sections.iter().map(|s| (s.hash.as_str(), s)).collect();

    let mut uncheckable: Vec<Uncheckable> = reasons
        .iter()
        .filter(|r| r.reason == crate::instruction::propose::LineReason::Uncheckable.as_str())
        .filter_map(|r| {
            let st = by_hash
                .get(r.section_hash.as_str())?
                .statements
                .get(r.statement_index)?;
            Some(Uncheckable {
                line: st.first_line(),
                text: st.text.clone(),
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
    let orphan_texts: HashSet<&str> = sites
        .iter()
        .filter(|s| !by_hash.contains_key(s.section_hash.as_str()))
        .map(|s| s.statement_text.trim())
        .filter(|t| !t.is_empty())
        .collect();

    let mut edited = Vec::new();
    let mut new = 0;
    for s in sections
        .iter()
        .filter(|s| !extracted.contains(s.hash.as_str()))
    {
        let same_heading = orphan_headings.contains(s.heading.as_deref().unwrap_or_default());
        let same_statement = s
            .statements
            .iter()
            .any(|st| orphan_texts.iter().any(|t| st.text.contains(t)));
        if same_heading || same_statement {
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

/// How much of a source's text has been answered statement by statement
/// through `propose`: the same count for a note's story as for a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StatementCoverage {
    /// Every statement of the text a verdict is owed for, across its
    /// sections.
    pub statements_owed: usize,
    /// The statements of sections proposed in their current form. A section
    /// is admitted only with a verdict for every statement, so each was
    /// answered: with checks, a rewrite, or a reason.
    pub statements_answered: usize,
    /// Live checks stated in a statement of a section proposed in its
    /// current form. A check added with `save` and never placed on a
    /// statement is not counted: it covers none.
    pub checks: usize,
    /// Statements of those sections given the reason `uncheckable`.
    pub uncheckable: usize,
    /// Of those checks, the ones whose verdict said `covers: "partial"`: the
    /// statement could become false while they all still hold.
    #[serde(default)]
    pub partial: usize,
}

/// Every statement of `text` a verdict is owed for, across its sections.
pub fn statements_owed(text: &str) -> usize {
    crate::instruction::section::split(text)
        .iter()
        .map(|s| s.statements.len())
        .sum()
}

/// [`StatementCoverage`] of `text`, the text `source_id` stands for, or
/// `None` when no section of it has ever been proposed: a source nobody has
/// read statement by statement has no coverage to report, which is not the
/// same as none.
pub fn statement_coverage(
    conn: &Connection,
    source_id: i64,
    text: &str,
) -> Result<Option<StatementCoverage>> {
    if extracted(conn, source_id)?.is_empty() {
        return Ok(None);
    }
    let sections = crate::instruction::section::split(text);
    let done = answered(conn, source_id, &sections)?;
    let answered: HashMap<&str, &Section> = sections
        .iter()
        .filter(|s| done.contains(&s.hash))
        .map(|s| (s.hash.as_str(), s))
        .collect();
    let in_answered = |hash: &str, index: Option<usize>| {
        answered
            .get(hash)
            .is_some_and(|s| index.is_some_and(|i| i < s.statements.len()))
    };
    let checks: HashSet<i64> = sites_for_source(conn, source_id)?
        .into_iter()
        .filter(|s| in_answered(&s.section_hash, s.statement_index))
        .map(|s| s.check_id)
        .collect();
    let mut partial = 0;
    for &id in &checks {
        if adequacy(conn, id)?.0.as_deref() == Some("partial") {
            partial += 1;
        }
    }
    let uncheckable = reasons_for_source(conn, source_id)?
        .into_iter()
        .filter(|r| r.reason == crate::instruction::propose::LineReason::Uncheckable.as_str())
        .filter(|r| in_answered(&r.section_hash, Some(r.statement_index)))
        .count();
    Ok(Some(StatementCoverage {
        statements_owed: sections.iter().map(|s| s.statements.len()).sum(),
        statements_answered: answered.values().map(|s| s.statements.len()).sum(),
        checks: checks.len(),
        uncheckable,
        partial,
    }))
}

/// What `source_id`'s statements with no check were typed as, by count,
/// most first: `[("event", 30), ("decision", 12)]`.
pub fn types_of(conn: &Connection, source_id: i64) -> Result<Vec<(String, usize)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT reason, COUNT(*) FROM statement_reasons WHERE source_id = ?1
          GROUP BY reason ORDER BY COUNT(*) DESC, reason",
    )?;
    let rows = stmt.query_map([source_id], |r| {
        Ok((r.get(0)?, r.get::<_, i64>(1)? as usize))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// One live decision or preference, as recall groups it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Decided {
    pub source_id: i64,
    pub kind: String,
    pub saved: String,
    pub text: String,
}

/// The names a statement uses that a decision can be about: paths, commands,
/// keys, identifiers, hosts, env names. Numbers, dates, versions and quoted
/// prose name no subject.
fn subjects(text: &str) -> Vec<String> {
    use crate::ground::AnchorKind as K;
    let mut out: Vec<String> = crate::ground::anchors(text)
        .into_iter()
        .filter(|a| {
            matches!(
                a.kind,
                K::Path | K::Command | K::Key | K::Identifier | K::Host | K::Url | K::Env
            )
        })
        .map(|a| crate::ground::norm(&a.value))
        .filter(|v| v.chars().count() >= 3)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The live decisions and preferences of `project` that name something the
/// decisions of `source_id` name: what else stands on the same subjects,
/// newest first, at most `limit`, `source_id`'s own first. Empty when
/// `source_id` decides nothing nameable.
pub fn decided_with(
    conn: &Connection,
    source_id: i64,
    project: Option<&str>,
    limit: usize,
) -> Result<Vec<Decided>> {
    let mut stmt = conn.prepare_cached(
        "SELECT r.source_id, r.reason, substr(i.created_at, 1, 10), r.statement_text
           FROM statement_reasons r JOIN insights i ON i.id = r.source_id
          WHERE r.reason IN ('decision', 'preference') AND r.statement_text IS NOT NULL
            AND i.status = 'active' AND i.superseded_by IS NULL
            AND (i.project IS ?1)
          ORDER BY i.created_at DESC, r.source_id DESC, r.statement_index",
    )?;
    let all: Vec<Decided> = stmt
        .query_map(params![project], |r| {
            Ok(Decided {
                source_id: r.get(0)?,
                kind: r.get(1)?,
                saved: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                text: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let own: Vec<&Decided> = all.iter().filter(|d| d.source_id == source_id).collect();
    let named: HashSet<String> = own.iter().flat_map(|d| subjects(&d.text)).collect();
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Decided> = own
        .iter()
        .filter(|d| subjects(&d.text).iter().any(|n| named.contains(n)))
        .map(|d| (*d).clone())
        .collect();
    out.extend(
        all.iter()
            .filter(|d| d.source_id != source_id)
            .filter(|d| subjects(&d.text).iter().any(|n| named.contains(n)))
            .cloned(),
    );
    out.truncate(limit);
    Ok(out)
}

/// How many of `source_id`'s typed statements are events, of how many typed:
/// `Some((events, typed))` when at least half are events, so a check on the
/// note is likely about the past. `None` otherwise, or when nothing is typed.
pub fn mostly_history(conn: &Connection, source_id: i64) -> Result<Option<(usize, usize)>> {
    let (events, typed): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(reason = 'event'), 0), COUNT(*) FROM statement_reasons
          WHERE source_id = ?1",
        [source_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((typed > 0 && events * 2 >= typed).then_some((events as usize, typed as usize)))
}

/// What [`carry`] did across sources: answers moved onto the statements
/// they now split into, and sections sent back to be answered again.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    /// Sections whose answers moved onto a new identity.
    pub sections: usize,
    /// Of those, the ones every statement of which got an answer, and so
    /// stay extracted. The rest are asked again.
    pub complete: usize,
    pub sites: usize,
    pub reasons: usize,
}

/// Move the answers `source_id` holds against sections that no longer exist
/// onto the sections of `text` that say the same text, split differently.
///
/// An answer is stored against a section's identity and a statement's
/// index, and the identity is made of the statements
/// ([`crate::instruction::section::Section::hash`]): when the same text
/// splits into other statements, the old identity is simply absent. Its
/// content hash (`extractions.content_hash`, or the identity itself for a
/// row stored when identity was the content hash) names the section of
/// `text` it was. Each new statement is matched to the old statement whose
/// stored text contains it, in order, never by index: its reason carries
/// over, and each check of the old statement is placed on the new ones that
/// name what it reads ([`crate::ground::admits`]), or on the first when none
/// does. The section stays extracted only when every statement got an
/// answer; otherwise it is asked again, its answers kept. A section whose
/// text changed matches no content hash and is left as it is: an edit, which
/// a proposal settles.
pub fn carry(conn: &Connection, source_id: i64, text: &str) -> Result<Carried> {
    let sections = crate::instruction::section::split(text);
    let current: HashSet<&str> = sections.iter().map(|s| s.hash.as_str()).collect();
    let by_content: HashMap<&str, &Section> = sections
        .iter()
        .map(|s| (s.content_hash.as_str(), s))
        .collect();

    // Every hash this source holds an answer under that is not a current
    // identity, with the content hash it was taken over.
    let mut old: std::collections::BTreeMap<String, String> = Default::default();
    {
        let mut stmt = conn.prepare(
            "SELECT section_hash, COALESCE(content_hash, section_hash) FROM extractions
              WHERE note_id = ?1",
        )?;
        for row in stmt.query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (h, c): (String, String) = row?;
            old.insert(h, c);
        }
        let mut stmt = conn.prepare(
            "SELECT DISTINCT s.section_hash FROM check_sites s JOIN checks c ON c.id = s.check_id
              WHERE c.insight_id = ?1
             UNION SELECT DISTINCT section_hash FROM statement_reasons WHERE source_id = ?1",
        )?;
        for row in stmt.query_map([source_id], |r| r.get::<_, String>(0))? {
            let h = row?;
            old.entry(h.clone()).or_insert(h);
        }
    }
    old.retain(|h, _| !current.contains(h.as_str()));

    let mut out = Carried::default();
    for (hash, content) in old {
        let Some(target) = by_content.get(content.as_str()) else {
            continue;
        };
        out.sections += 1;
        let c = carry_section(conn, source_id, &hash, target)?;
        out.complete += c.complete;
        out.sites += c.sites;
        out.reasons += c.reasons;
    }
    Ok(out)
}

/// [`carry`] for one old identity `hash` onto `target`, the section with
/// its text.
fn carry_section(
    conn: &Connection,
    source_id: i64,
    hash: &str,
    target: &Section,
) -> Result<Carried> {
    let mut out = Carried::default();
    // What the old split said, statement by statement: its text, its
    // reason, its checks.
    let mut texts: std::collections::BTreeMap<usize, String> = Default::default();
    let mut reasons: HashMap<usize, (String, Option<String>)> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT statement_index, reason, why, statement_text FROM statement_reasons
              WHERE source_id = ?1 AND section_hash = ?2",
        )?;
        let rows = stmt.query_map(params![source_id, hash], |r| {
            Ok((
                r.get::<_, i64>(0)? as usize,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })?;
        for row in rows {
            let (i, reason, why, text) = row?;
            if let Some(t) = text.filter(|t| !t.trim().is_empty()) {
                texts.insert(i, t);
                reasons.insert(i, (reason, why));
            }
        }
    }
    type SiteRow = (i64, Option<i64>, String, String, String);
    let sites: Vec<SiteRow> = conn
        .prepare(
            "SELECT s.check_id, s.statement_index, s.statement_text, c.kind, c.spec_json
               FROM check_sites s JOIN checks c ON c.id = s.check_id
              WHERE s.section_hash = ?1 AND c.insight_id = ?2",
        )?
        .query_map(params![hash, source_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // A site with no index (carried from a line-based ledger) is an old
    // statement of its own, after every indexed one.
    let mut next_free = texts.keys().copied().max().map_or(0, |m| m + 1);
    next_free = sites
        .iter()
        .filter_map(|s| s.1)
        .map(|i| i as usize + 1)
        .fold(next_free, usize::max);
    let mut site_owner: Vec<usize> = Vec::new();
    for (_, index, text, ..) in &sites {
        let i = match index {
            Some(i) => *i as usize,
            None => {
                next_free += 1;
                next_free - 1
            }
        };
        texts.entry(i).or_insert_with(|| text.clone());
        site_owner.push(i);
    }

    // Each new statement's owner: the old statement whose text contains it,
    // the first at or after the previous owner, else any.
    let old_order: Vec<(usize, String)> = texts.into_iter().collect();
    let mut owner: Vec<Option<usize>> = vec![None; target.statements.len()];
    let mut from = 0;
    for (k, st) in target.statements.iter().enumerate() {
        let want = st.text.trim();
        let holds = |(_, t): &(usize, String)| t.contains(want);
        let pos = old_order[from..]
            .iter()
            .position(holds)
            .map(|p| from + p)
            .or_else(|| old_order.iter().position(holds));
        if let Some(pos) = pos {
            owner[k] = Some(old_order[pos].0);
            from = pos;
        }
    }

    let mut answered = vec![false; target.statements.len()];
    for (k, o) in owner.iter().enumerate() {
        let Some((reason, why)) = o.and_then(|j| reasons.get(&j)) else {
            continue;
        };
        conn.execute(
            "INSERT OR REPLACE INTO statement_reasons
               (source_id, section_hash, statement_index, reason, why, statement_text)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                source_id,
                target.hash,
                k as i64,
                reason,
                why,
                target.statements[k].text
            ],
        )?;
        answered[k] = true;
        out.reasons += 1;
    }
    let mut placed: HashSet<usize> = HashSet::new();
    for ((check, _, _, kind, spec), j) in sites.iter().zip(&site_owner) {
        let pieces: Vec<usize> = (0..owner.len()).filter(|k| owner[*k] == Some(*j)).collect();
        let Some(&first) = pieces.first() else {
            continue;
        };
        let naming: Vec<usize> = match (
            crate::spec::Kind::parse(kind),
            crate::spec::Spec::parse(spec).ok(),
        ) {
            (Some(kind), Some(spec)) => pieces
                .iter()
                .copied()
                .filter(|k| crate::ground::admits(kind, &spec, &target.statements[*k].text))
                .collect(),
            _ => Vec::new(),
        };
        let on = if naming.is_empty() {
            vec![first]
        } else {
            naming
        };
        for k in on {
            conn.execute(
                "INSERT OR IGNORE INTO check_sites
                   (check_id, section_hash, statement_index, statement_text)
                 VALUES (?1, ?2, ?3, ?4)",
                params![check, target.hash, k as i64, target.statements[k].text],
            )?;
            answered[k] = true;
            placed.insert(k);
            out.sites += 1;
        }
    }

    let extraction: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT extracted_at, heading FROM extractions
              WHERE note_id = ?1 AND section_hash = ?2",
            params![source_id, hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((at, heading)) = extraction {
        if answered.iter().all(|a| *a) {
            conn.execute(
                "INSERT OR REPLACE INTO extractions
                   (note_id, section_hash, extracted_at, heading, content_hash)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![source_id, target.hash, at, heading, target.content_hash],
            )?;
            out.complete += 1;
        }
    }
    conn.execute(
        "DELETE FROM check_sites WHERE section_hash = ?1
           AND check_id IN (SELECT id FROM checks WHERE insight_id = ?2)",
        params![hash, source_id],
    )?;
    conn.execute(
        "DELETE FROM statement_reasons WHERE source_id = ?1 AND section_hash = ?2",
        params![source_id, hash],
    )?;
    conn.execute(
        "DELETE FROM extractions WHERE note_id = ?1 AND section_hash = ?2",
        params![source_id, hash],
    )?;
    for k in placed {
        cover(conn, &target.hash, k)?;
    }
    Ok(out)
}

/// [`carry`] over every source holding an answer, each with its text as it
/// stands on this device (`text_of`; a source whose text cannot be read is
/// left as it is). Totals across sources.
pub fn carry_all(conn: &Connection, text_of: &dyn Fn(i64) -> Option<String>) -> Result<Carried> {
    let sources: Vec<i64> = conn
        .prepare(
            "SELECT note_id FROM extractions
             UNION SELECT source_id FROM statement_reasons
             UNION SELECT c.insight_id FROM check_sites s JOIN checks c ON c.id = s.check_id",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut total = Carried::default();
    for id in sources {
        let Some(text) = text_of(id) else { continue };
        let c = carry(conn, id, &text)?;
        total.sections += c.sections;
        total.complete += c.complete;
        total.sites += c.sites;
        total.reasons += c.reasons;
    }
    Ok(total)
}

/// The hashes of the sections of `sections` (the source's text as it
/// stands) that are answered: proposed in their current form, and every
/// statement of which holds a type or a live check now, or a check retired
/// before the section was last proposed (proposing it again was answered
/// with "already retired, stop asking"). Worked out from the answers, never
/// stored: a check retired since, or an answer that never landed, leaves its
/// statement unanswered and its section asked again.
pub fn answered(
    conn: &Connection,
    source_id: i64,
    sections: &[Section],
) -> Result<HashSet<String>> {
    let done = extracted(conn, source_id)?;
    let mut have: HashSet<(String, usize)> = HashSet::new();
    let mut stmt = conn.prepare_cached(
        "SELECT section_hash, statement_index FROM statement_reasons WHERE source_id = ?1
         UNION
         SELECT s.section_hash, s.statement_index FROM check_sites s
           JOIN checks c ON c.id = s.check_id
          WHERE c.insight_id = ?1 AND s.statement_index IS NOT NULL
            AND (c.retired_at IS NULL
                 OR c.retired_at < (SELECT e.extracted_at FROM extractions e
                                     WHERE e.note_id = ?1 AND e.section_hash = s.section_hash))",
    )?;
    for row in stmt.query_map([source_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
    })? {
        have.insert(row?);
    }
    Ok(sections
        .iter()
        .filter(|s| done.contains(&s.hash))
        .filter(|s| (0..s.statements.len()).all(|i| have.contains(&(s.hash.clone(), i))))
        .map(|s| s.hash.clone())
        .collect())
}

/// The hashes of `source_id`'s sections that have been proposed, whether or
/// not every answer still stands ([`answered`] is what is owed).
pub fn extracted(conn: &Connection, source_id: i64) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT section_hash FROM extractions WHERE note_id = ?1")?;
    let rows = stmt.query_map([source_id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

/// Checks on `source_id` that no longer state their claim anywhere.
///
/// While any section of the file as it stands awaits extraction, a site on a
/// section that has since changed may be the only record that a claim is
/// still there (the edited section has simply not been re-read yet), so
/// those sites are kept and nothing they hold is retired. Once every current
/// section is extracted, such sites describe text the file no longer has:
/// they are dropped, along with the extraction records and reasons of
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
                "DELETE FROM statement_reasons WHERE source_id = ?1 AND section_hash = ?2",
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

    fn site(check_id: i64, section: &Section, index: usize) -> Site {
        Site {
            check_id,
            section_hash: section.hash.clone(),
            statement_index: Some(index),
            statement_text: section.statements[index].text.clone(),
        }
    }

    fn lines_of(sites: &[Site], text: &str, id: i64) -> Option<Vec<usize>> {
        current_lines(sites, &split(text)).remove(&id)
    }

    #[test]
    fn an_unchanged_section_resolves_by_hash_after_lines_above_it_move() {
        let before = "# A\nalpha\n\n# B\nthe entry is bin/x.js\n";
        let sections = split(before);
        let s = site(1, &sections[1], 0);
        // Two lines inserted into section A shift section B down.
        let after = "# A\nalpha\nmore\nand more\n\n# B\nthe entry is bin/x.js\n";
        assert_eq!(split(after)[1].hash, sections[1].hash, "B did not change");
        assert_eq!(lines_of(&[s], after, 1), Some(vec![7]));
    }

    #[test]
    fn a_changed_section_falls_back_to_the_statements_own_text() {
        let before = "# B\n- the entry is bin/x.js\n- other\n";
        let sections = split(before);
        let s = site(1, &sections[0], 0);
        let after = "# B\n- new first item\n- the entry is bin/x.js\n- other\n";
        assert_ne!(split(after)[0].hash, sections[0].hash);
        assert_eq!(lines_of(&[s], after, 1), Some(vec![3]));
    }

    #[test]
    fn a_rewrapped_statement_is_still_found_by_its_text() {
        let before = "# B\n- the entry is bin/x.js and nothing else\n";
        let s = site(1, &split(before)[0], 0);
        let after = "# B\n- the entry is bin/x.js\n  and nothing else\n";
        assert_eq!(lines_of(&[s], after, 1), Some(vec![2, 3]));
    }

    #[test]
    fn a_changed_sections_statement_is_never_found_in_an_unchanged_section() {
        let before = "# A\nuse bin/x.js\n\n# B\nuse bin/x.js\n";
        let sections = split(before);
        let sites = vec![site(10, &sections[0], 0), site(20, &sections[1], 0)];
        // A loses its statement; B, unchanged, still makes the same one.
        let after = "# A\nsomething else\n\n# B\nuse bin/x.js\n";
        let now = current_lines(&sites, &split(after));
        assert_eq!(now.get(&20), Some(&vec![5]));
        assert_eq!(now.get(&10), None, "check 10's statement is gone, not B's");
    }

    #[test]
    fn a_deleted_statement_does_not_resolve_and_names_its_section() {
        let before = "# B\nthe entry is bin/x.js\n";
        let old = split(before);
        let s = site(1, &old[0], 0);
        let after = "# B\nsomething else entirely\n";
        let now = split(after);
        let found = current_statements(std::slice::from_ref(&s), &now);
        assert!(found.is_empty());
        let extractions = vec![(old[0].hash.clone(), Some("# B".to_string()))];
        assert_eq!(
            changed(&[s], &now, &extractions, &found).get(&1),
            Some(&Changed {
                heading: "# B".into(),
                line: 1
            })
        );
    }

    #[test]
    fn a_carried_over_site_with_no_index_is_found_by_its_text() {
        let text = "# B\n- first\n- the entry is bin/x.js\n";
        let sections = split(text);
        let s = Site {
            check_id: 1,
            section_hash: sections[0].hash.clone(),
            statement_index: None,
            statement_text: "entry is bin/x.js".into(),
        };
        assert_eq!(lines_of(&[s], text, 1), Some(vec![3]));
    }

    fn reason(section: &Section, index: usize, reason: &str, why: Option<&str>) -> Reason {
        Reason {
            section_hash: section.hash.clone(),
            statement_index: index,
            reason: reason.into(),
            why: why.map(Into::into),
        }
    }

    #[test]
    fn an_uncheckable_statement_is_listed_only_while_its_section_is_unchanged() {
        let before = "# A\nkeep it simple\n\n# B\nprefer clarity\n";
        let sections = split(before);
        let reasons = vec![
            reason(&sections[0], 0, "uncheckable", Some("taste")),
            reason(&sections[1], 0, "uncheckable", Some("intent")),
        ];
        let after = "# A\nkeep it simple, always\nand short\n\n# B\nprefer clarity\n";
        let now = split(after);
        assert_eq!(now[1].hash, sections[1].hash, "B did not change");
        let c = coverage(&[], &reasons, &[], &now);
        assert_eq!(
            c.uncheckable,
            vec![Uncheckable {
                line: 6,
                text: "prefer clarity".into(),
                why: "intent".into()
            }],
            "A changed, so its index names nothing; B moved and is found by hash"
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
        let c = coverage(&[], &[], &extractions, &split(after));
        assert_eq!(c.edited, vec!["# A".to_string()]);
        assert_eq!(c.never_proposed, 1);

        // A row from before headings were recorded: the site's statement,
        // still in the renamed section, is what links it.
        let renamed = "# A, renamed\nuse bin/x.js\n\n# B\nbeta\n";
        let legacy = vec![
            (old[0].hash.clone(), None),
            (old[1].hash.clone(), Some("# B".to_string())),
        ];
        let sites = vec![site(1, &old[0], 0)];
        let c = coverage(&sites, &[], &legacy, &split(renamed));
        assert_eq!(c.edited, vec!["# A, renamed".to_string()]);
        assert_eq!(c.never_proposed, 0);

        // A file never proposed has nothing edited and nothing counted new.
        let c = coverage(&[], &[], &[], &split(renamed));
        assert_eq!(c, Coverage::default());
    }

    #[test]
    fn a_renamed_heading_keeps_its_checks_found_and_names_the_new_heading() {
        let before = "# Rules\n- use bin/x.js\n";
        let old = split(before);
        let sites = vec![site(1, &old[0], 0)];
        let after = "# Rules, renamed\n- use bin/x.js\n";
        let now = split(after);
        let found = current_statements(&sites, &now);
        assert_eq!(found[&1][0].lines, vec![2], "the statement is still found");
        let extractions = vec![(old[0].hash.clone(), Some("# Rules".to_string()))];
        let c = coverage(&sites, &[], &extractions, &now);
        assert_eq!(c.edited, vec!["# Rules, renamed".to_string()]);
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

    /// Four statements: three stating a check each, one uncheckable. The
    /// headings, blanks and rules around them are not statements at all.
    const NOTE: &str = "# Retry

Retry lives in a.rs. B.rs is gone.

## Details
- c.rs holds the cap
---
Retries are idempotent.
* * *";

    #[test]
    fn a_proposed_notes_coverage_counts_every_statement_and_a_never_proposed_one_has_none() {
        use crate::instruction::propose::{Covers, LineReason};
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let note =
            crate::recall::save_note(&conn, NOTE, Some("crag"), "decision", None, None).unwrap();
        assert_eq!(statements_owed(NOTE), 4);
        assert_eq!(statement_coverage(&conn, note, NOTE).unwrap(), None);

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
        let (a, b, c) = (check("a.rs"), check("b.rs"), check("c.rs"));
        set_adequacy(&conn, a, Some(Covers::Partial), Some("what a.rs holds")).unwrap();
        let sections = split(NOTE);
        restate(&conn, note, &sections[0], &[(a, 0), (b, 1)]).unwrap();
        restate(&conn, note, &sections[1], &[(c, 0)]).unwrap();
        restate_reasons(
            &conn,
            note,
            &sections[1],
            &[(1, LineReason::Uncheckable, Some("taste".into()))],
        )
        .unwrap();
        assert_eq!(
            statement_coverage(&conn, note, NOTE).unwrap(),
            Some(StatementCoverage {
                statements_owed: 4,
                statements_answered: 4,
                checks: 3,
                uncheckable: 1,
                partial: 1,
            })
        );
        assert_eq!(
            statement_of(&conn, b).unwrap().as_deref(),
            Some("B.rs is gone.")
        );
        assert_eq!(
            adequacy(&conn, a).unwrap(),
            (Some("partial".into()), Some("what a.rs holds".into()))
        );
    }

    #[test]
    fn a_check_stated_twice_reports_both_statements() {
        let text = "# A\nuse bin/x.js\n\n# B\nuse bin/x.js\n";
        let sections = split(text);
        let sites = vec![site(1, &sections[1], 0), site(1, &sections[0], 0)];
        assert_eq!(lines_of(&sites, text, 1), Some(vec![2, 5]));
    }

    /// Decisions that name the same things are grouped, newest first; one
    /// naming nothing shared, another project's, or a replaced note's, is not.
    #[test]
    fn decisions_on_the_same_things_are_grouped_and_nothing_else_is() {
        use crate::instruction::propose::LineReason;
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let decide = |text: &str, project: &str, at: &str| {
            let id = crate::recall::save_note(&conn, text, Some(project), "decision", None, None)
                .unwrap();
            conn.execute(
                "UPDATE insights SET created_at = ?1 WHERE id = ?2",
                params![at, id],
            )
            .unwrap();
            let section = &split(text)[0];
            restate_reasons(&conn, id, section, &[(0, LineReason::Decision, None)]).unwrap();
            id
        };
        let old = decide("Never push `engine.db` to the repo.", "crag", "2026-09-01");
        let new = decide(
            "Back up `engine.db` before every migration.",
            "crag",
            "2026-10-18",
        );
        let other = decide("Use `rustls` for TLS.", "crag", "2026-10-10");
        let elsewhere = decide("Keep `engine.db` local.", "leyoda", "2026-10-17");
        let got = decided_with(&conn, old, Some("crag"), 6).unwrap();
        let ids: Vec<i64> = got.iter().map(|d| d.source_id).collect();
        assert_eq!(ids, vec![old, new], "its own first, then newest");
        assert!(!ids.contains(&other) && !ids.contains(&elsewhere));
        assert_eq!(got[1].saved, "2026-10-18");
        crate::source::supersede(&conn, other, new).unwrap();
        let got = decided_with(&conn, old, Some("crag"), 6).unwrap();
        assert_eq!(
            got.iter().map(|d| d.source_id).collect::<Vec<_>>(),
            vec![old]
        );
    }

    /// A note answered when its section split into one statement, stored
    /// the way that split stored it: the old identity, the old index, the
    /// old statement text.
    fn answered_under_an_old_split(
        conn: &Connection,
        story: &str,
        reason: &str,
        check: Option<(&str, serde_json::Value)>,
    ) -> (i64, Option<i64>, String) {
        let note =
            crate::recall::save_note(conn, story, Some("crag"), "decision", None, None).unwrap();
        let section = &split(story)[0];
        let old_hash = section.content_hash.clone();
        let whole = section
            .statements
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        conn.execute(
            "INSERT INTO extractions (note_id, section_hash, extracted_at, heading)
             VALUES (?1, ?2, 't', '')",
            params![note, old_hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO statement_reasons
               (source_id, section_hash, statement_index, reason, why, statement_text)
             VALUES (?1, ?2, 0, ?3, 'w', ?4)",
            params![note, old_hash, reason, whole],
        )
        .unwrap();
        let id = check.map(|(kind, spec)| {
            conn.execute(
                "INSERT INTO checks (insight_id, label, asks, proposition_fp, kind, spec_json,
                                     reads_json, created_at, updated_at)
                 VALUES (?1, 'l', 'q', 'fp', ?2, ?3, '[]', 't', 't')",
                params![note, kind, spec.to_string()],
            )
            .unwrap();
            let id = conn.last_insert_rowid();
            conn.execute(
                "DELETE FROM statement_reasons WHERE source_id = ?1",
                params![note],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO check_sites (check_id, section_hash, statement_index, statement_text)
                 VALUES (?1, ?2, 0, ?3)",
                params![id, old_hash, whole],
            )
            .unwrap();
            id
        });
        (note, id, old_hash)
    }

    #[test]
    fn answers_carry_onto_the_statements_a_section_now_splits_into() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let story = "Two fixes: (1) the gate was rewritten. (2) the cache was dropped.";
        let (note, _, old) = answered_under_an_old_split(&conn, story, "event", None);
        let carried = carry(&conn, note, story).unwrap();
        assert_eq!(
            (carried.sections, carried.complete, carried.reasons),
            (1, 1, 3)
        );
        let section = &split(story)[0];
        assert_ne!(section.hash, old);
        assert!(extracted(&conn, note).unwrap().contains(&section.hash));
        assert!(!extracted(&conn, note).unwrap().contains(&old));
        let types = types_of(&conn, note).unwrap();
        assert_eq!(types, vec![("event".to_string(), 3)]);
        // Carrying again finds nothing left to move.
        assert_eq!(carry(&conn, note, story).unwrap(), Carried::default());
    }

    #[test]
    fn a_check_lands_on_the_piece_that_names_it_and_the_rest_is_asked_again() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let story = "Setup: (1) src/a.rs holds the gate. (2) the cache was dropped.";
        let (note, check, _) = answered_under_an_old_split(
            &conn,
            story,
            "event",
            Some(("path", serde_json::json!({ "path": "src/a.rs" }))),
        );
        let carried = carry(&conn, note, story).unwrap();
        assert_eq!(
            (carried.sections, carried.sites, carried.complete),
            (1, 1, 0)
        );
        let section = &split(story)[0];
        let sites = sites_for_source(&conn, note).unwrap();
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].check_id, check.unwrap());
        assert_eq!(sites[0].section_hash, section.hash);
        assert_eq!(
            section.statements[sites[0].statement_index.unwrap()].text,
            "(1) src/a.rs holds the gate."
        );
        // The pieces with no answer leave the section to be asked again.
        assert!(!extracted(&conn, note).unwrap().contains(&section.hash));
    }

    #[test]
    fn a_statement_whose_only_check_was_retired_is_owed_again() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let story = "src/a.rs holds the gate. The cache was dropped.";
        let note =
            crate::recall::save_note(&conn, story, Some("crag"), "decision", None, None).unwrap();
        let draft = crate::recall::CheckDraft {
            claim: "a.rs exists".into(),
            kind: crate::Kind::Path,
            spec: crate::spec::Spec(serde_json::json!({ "path": "src/a.rs" })),
            label: None,
            reads: Vec::new(),
        };
        let check = crate::recall::attach(&conn, note, &draft, &|_| None, None).unwrap();
        let sections = split(story);
        restate(&conn, note, &sections[0], &[(check, 0)]).unwrap();
        restate_reasons(
            &conn,
            note,
            &sections[0],
            &[(1, crate::instruction::propose::LineReason::Event, None)],
        )
        .unwrap();
        assert!(answered(&conn, note, &sections)
            .unwrap()
            .contains(&sections[0].hash));
        crate::store::record::retire_check(&conn, check).unwrap();
        assert!(
            answered(&conn, note, &sections).unwrap().is_empty(),
            "the statement the retired check answered is owed again"
        );
        assert!(extracted(&conn, note).unwrap().contains(&sections[0].hash));
    }

    #[test]
    fn an_edited_section_is_not_carried_and_waits_for_its_proposal() {
        let conn = Connection::open_in_memory().unwrap();
        crate::store::schema::ensure(&conn).unwrap();
        let story = "Two fixes: (1) the gate was rewritten. (2) the cache was dropped.";
        let (note, _, old) = answered_under_an_old_split(&conn, story, "event", None);
        let edited = "Two fixes: (1) the gate was rewritten. (2) the cache stays.";
        assert_eq!(carry(&conn, note, edited).unwrap(), Carried::default());
        assert!(extracted(&conn, note).unwrap().contains(&old));
    }
}
