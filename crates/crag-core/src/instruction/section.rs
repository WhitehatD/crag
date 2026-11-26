//! Splitting an instruction file into the units extraction operates on.
//!
//! a file is split into sections — everything under one
//! heading; a file with no headings is one section. Editing a line changes
//! its section's hash, and the whole section is proposed again, because a
//! line's meaning depends on its surroundings. This is the mechanical half of that: finding the
//! boundaries and hashing each one. Nothing here reads a claim or asks
//! whether a line changed meaning — that is `propose`'s job, over what this
//! produces.
//!
//! each section is hashed with crag's own status block cut out first,
//! and the block is never a line a verdict is owed for. A status block inside a section would otherwise hash itself
//! into its own trigger — every time crag wrote an answer, the next scan
//! would see the section as changed and re-extract it, forever.

use crate::identity::author::{hex, sha256};
pub use crate::instruction::statement::{Statement, StatementKind};

const STATUS_START: &str = "<!-- crag:status -->";
const STATUS_END: &str = "<!-- crag:end -->";

/// Everything under one heading, or the whole file when it has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// `None` for text that precedes the first heading in a file that has
    /// one, and for the single section of a file that has none at all —
    /// both are real content and neither has a heading to report.
    pub heading: Option<String>,
    /// 1-based, inclusive, in the ORIGINAL file's line numbering. A status
    /// block sitting inside this range is excluded from `content` but does
    /// not shift these — a citation into this section still points at the
    /// line a person looking at the file would count.
    pub start_line: usize,
    pub end_line: usize,
    /// The section's text with any status-block lines removed. What
    /// `propose` reads and what `hash` is taken over.
    pub content: String,
    /// The section's identity: a hash of its heading and the statements it
    /// splits into, each with its kind. Answers are stored against it with
    /// a statement's index, so a change in how the same text splits changes
    /// the identity, and an index can never come to name another statement.
    pub hash: String,
    /// A hash of `content` alone: what the section says as text, however it
    /// splits. Two identities with one `content_hash` are the same text cut
    /// differently, which is how answers are carried across a change in
    /// splitting ([`crate::instruction::site::carry`]).
    pub content_hash: String,
    /// The absolute line numbers `content` is made of, in order. Not derivable
    /// from the range alone once a status block has been excised out of the
    /// middle of it, and extraction is counted against exactly these:
    /// "a section of forty lines needs forty verdicts" is a statement about
    /// the lines an agent was actually shown.
    pub lines: Vec<usize>,
    /// What the section says, one statement at a time
    /// ([`crate::instruction::statement`]): the unit a verdict is owed for.
    /// The heading, blanks, fences, comments and rules are not among them.
    pub statements: Vec<Statement>,
}

/// A markdown ATX heading: one to six `#` and then whitespace.
pub fn is_heading(line: &str) -> bool {
    let t = line.trim_start();
    let hashes = t.chars().take_while(|&c| c == '#').count();
    (1..=6).contains(&hashes) && t[hashes..].starts_with(char::is_whitespace)
}

/// The 1-based line range of the status block, inclusive of both markers and
/// of the one blank line crag writes before the start marker, or `None` if
/// absent or unterminated. The separator belongs to the block because crag
/// wrote it: counting it as the preceding section's would let crag's own
/// write change the hash of the section it was answering.
///
/// An unterminated block (a start marker with no end — hand-edited, or a
/// write interrupted) is not repaired here: its lines fall into whichever
/// section contains them, like any other content.
fn status_block_range(lines: &[&str]) -> Option<(usize, usize)> {
    let start = lines.iter().position(|l| l.trim() == STATUS_START)?;
    let end = lines[start..]
        .iter()
        .position(|l| l.trim() == STATUS_END)
        .map(|offset| start + offset)?;
    let first = if start > 0 && lines[start - 1].trim().is_empty() {
        start - 1
    } else {
        start
    };
    Some((first + 1, end + 1))
}

/// Split `text` into sections. Deterministic, no reader involved: this is
/// pure text structure, computed identically whether or not a daemon or a
/// model is anywhere nearby.
pub fn split(text: &str) -> Vec<Section> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }
    let status_range = status_block_range(&lines);
    // A note's refs line ([`crate::refs`]) says how it relates to other
    // notes, and is no statement of it: left out like the status block.
    let in_status = |line_no: usize| {
        status_range.is_some_and(|(s, e)| (s..=e).contains(&line_no))
            || crate::refs::body_of(lines[line_no - 1]).is_some()
    };

    // Boundaries are heading lines plus the implicit start of the file. A
    // `# comment` inside a fenced block is a line of code, not a heading:
    // splitting there would cut the fence in two.
    let mut starts: Vec<usize> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for (i, l) in lines.iter().enumerate() {
        if in_status(i + 1) {
            if is_heading(l) {
                starts.push(i + 1);
            }
            continue;
        }
        let t = crate::instruction::statement::strip_quote(l).1.trim();
        match fence {
            Some((c, n)) => {
                if crate::instruction::statement::fence_close(t, c, n) {
                    fence = None;
                }
            }
            None => {
                if let Some(open) = crate::instruction::statement::fence_open(t) {
                    fence = Some(open);
                } else if is_heading(l) {
                    starts.push(i + 1);
                }
            }
        }
    }
    if starts.first() != Some(&1) {
        starts.insert(0, 1);
    }

    let mut out = Vec::new();
    for (idx, &start) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).map_or(lines.len(), |next| next - 1);
        let heading = is_heading(lines[start - 1]).then(|| lines[start - 1].trim().to_string());

        let real_lines: Vec<usize> = (start..=end).filter(|&n| !in_status(n)).collect();
        if real_lines.is_empty() {
            // Wholly consumed by the status block — nothing here for
            // extraction to see.
            continue;
        }
        let content = real_lines
            .iter()
            .map(|&n| lines[n - 1])
            .collect::<Vec<_>>()
            .join("\n");
        // Identity is what the section says. Blank lines at its end only
        // separate it from what follows, so adding a section after it — which
        // adds exactly such a line — leaves its identity, and its checks'
        // sites, untouched.
        let content_hash = hex(&sha256(content.trim_end().as_bytes()));
        let numbered: Vec<(usize, &str)> = real_lines.iter().map(|&n| (n, lines[n - 1])).collect();
        let statements = crate::instruction::statement::statements(&numbered);
        let hash = identity(heading.as_deref(), &statements);
        out.push(Section {
            heading,
            // Anchored to lines that actually survived exclusion, so a
            // section that is ONLY a status block plus one real line still
            // points at that one line, not at the block around it.
            start_line: *real_lines.first().unwrap(),
            end_line: *real_lines.last().unwrap(),
            content,
            hash,
            content_hash,
            lines: real_lines,
            statements,
        });
    }
    out
}

/// A section's identity from its heading and its statements: each
/// statement's kind and text, in order, one per line. Text that is no
/// statement (a comment, a blank line, a rule) is not part of it.
fn identity(heading: Option<&str>, statements: &[Statement]) -> String {
    let mut s = String::from("statements\n");
    s.push_str(heading.unwrap_or_default());
    s.push('\n');
    for st in statements {
        s.push_str(st.kind.as_str());
        s.push('\t');
        s.push_str(&st.text);
        s.push('\n');
    }
    hex(&sha256(s.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_no_headings_is_one_section() {
        let out = split("first line\nsecond line\nthird line");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].heading, None);
        assert_eq!(out[0].start_line, 1);
        assert_eq!(out[0].end_line, 3);
    }

    #[test]
    fn an_empty_file_has_no_sections() {
        assert!(split("").is_empty());
    }

    #[test]
    fn each_heading_starts_a_new_section() {
        let out = split("# Title\nintro\n\n## One\nbody one\n\n## Two\nbody two");
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].heading.as_deref(), Some("# Title"));
        assert_eq!(out[1].heading.as_deref(), Some("## One"));
        assert_eq!(out[2].heading.as_deref(), Some("## Two"));
        assert_eq!(out[2].content, "## Two\nbody two");
    }

    #[test]
    fn text_before_the_first_heading_is_its_own_section() {
        let out = split("preamble line\n\n# Title\nbody");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].heading, None);
        assert_eq!(out[0].content, "preamble line\n");
        assert_eq!(out[1].heading.as_deref(), Some("# Title"));
    }

    #[test]
    fn heading_levels_are_not_nested_every_one_is_a_boundary() {
        // The design names no nesting rule -- "everything under one heading" is
        // read flat, so a level-3 heading closes its level-2 parent's section
        // rather than living inside it.
        let out = split("## Parent\ntext\n### Child\nmore text");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].content, "## Parent\ntext");
        assert_eq!(out[1].content, "### Child\nmore text");
    }

    #[test]
    fn the_status_block_is_excluded_from_content_and_hash() {
        let with_block =
            "# Title\n<!-- crag:status -->\ncrag: 3 rules\n<!-- crag:end -->\nreal line";
        let without_block = "# Title\nreal line";
        let a = split(with_block);
        let b = split(without_block);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].content, b[0].content);
        assert_eq!(a[0].hash, b[0].hash);
    }

    #[test]
    fn a_heading_immediately_followed_by_the_status_block_keeps_only_the_heading() {
        // The block's markers start on the line AFTER the heading, so the
        // heading itself is never part of the block — it survives as a
        // section with nothing under it, same as any other bare heading.
        let text = "# Title\nbody\n\n## Status\n<!-- crag:status -->\ncrag: ok\n<!-- crag:end -->";
        let out = split(text);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].heading.as_deref(), Some("## Status"));
        assert_eq!(out[1].content, "## Status");
    }

    #[test]
    fn a_section_wholly_inside_the_status_block_is_not_emitted() {
        // Here the heading line itself sits inside the marked range, so
        // nothing of this section survives at all.
        let text = "# Title\nbody\n\n<!-- crag:status -->\n## Status\ncrag: ok\n<!-- crag:end -->";
        let out = split(text);
        assert_eq!(
            out.len(),
            1,
            "the whole second section was inside the block"
        );
        assert_eq!(out[0].heading.as_deref(), Some("# Title"));
    }

    #[test]
    fn line_numbers_stay_anchored_to_the_original_file_not_the_excised_text() {
        let text = "# Title\n<!-- crag:status -->\nx\n<!-- crag:end -->\nline five";
        let out = split(text);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].start_line, 1);
        assert_eq!(
            out[0].end_line, 5,
            "line five is really on line 5, block or no block"
        );
    }

    #[test]
    fn an_unterminated_status_block_is_not_guessed_away() {
        // No matching end marker: nothing is excluded, and the start marker's
        // own line sits in its section like any other line would.
        let text = "# Title\n<!-- crag:status -->\nno end marker here";
        let out = split(text);
        assert_eq!(out.len(), 1);
        assert!(out[0].content.contains(STATUS_START));
    }

    #[test]
    fn identical_content_hashes_identically_and_a_changed_line_does_not() {
        let a = split("## Rule\nthe entry point is `bin/x.js`");
        let b = split("## Rule\nthe entry point is `bin/x.js`");
        let c = split("## Rule\nthe entry point is `bin/y.js`");
        assert_eq!(a[0].hash, b[0].hash);
        assert_ne!(a[0].hash, c[0].hash);
    }

    #[test]
    fn appending_a_section_leaves_the_one_above_it_unchanged() {
        let before = "# A\nalpha\n\n## B\nbeta";
        let after = "# A\nalpha\n\n## B\nbeta\n\n## C\ngamma";
        let (a, b) = (split(before), split(after));
        assert_eq!(a[1].hash, b[1].hash, "B says the same thing");
        assert_eq!(
            b[1].lines,
            vec![4, 5, 6],
            "every line is still owed a verdict"
        );
    }

    #[test]
    fn appending_the_status_block_leaves_every_sections_hash_unchanged() {
        let before = "# One\nalpha\n\n## Two\nbeta";
        let after = crate::instruction::status::upsert(before, "crag · 0 rules");
        let (a, b) = (split(before), split(&after));
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.hash, y.hash, "{:?}", x.heading);
            assert_eq!(x.lines, y.lines, "{:?}", x.heading);
        }
    }

    #[test]
    fn a_hash_line_inside_a_fence_is_not_a_heading() {
        let out = split(
            "# A
```bash
# a comment
run
```
## B
b",
        );
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0].statements.len(), 2, "both fence lines are commands");
        assert_eq!(out[1].heading.as_deref(), Some("## B"));
    }

    #[test]
    fn statements_carry_absolute_line_numbers() {
        let out = split(
            "# A
alpha

## B
- beta
  wraps",
        );
        assert_eq!(out[1].statements[0].lines, vec![5, 6]);
        assert_eq!(out[1].statements[0].text, "beta wraps");
    }

    #[test]
    fn a_heading_needs_a_space_after_the_hashes() {
        // `#!/usr/bin/env` or a markdown reference like `#anchor` in prose
        // must never be mistaken for a section boundary.
        let out = split("intro\n#!shebang-like-thing\nmore text");
        assert_eq!(out.len(), 1, "no real heading anywhere in this file");
    }
}
