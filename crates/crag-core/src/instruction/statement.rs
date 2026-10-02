//! The unit a verdict is owed for: one statement.
//!
//! THE-LOOP §6. A line is not the unit of meaning in an instruction file. A
//! list item wraps over three lines and says one thing; a line of prose
//! carries two sentences that each want their own check; a table row is a
//! claim of its own; every line of a fenced block is a command. This module
//! reads a section's lines into the statements they make, structurally and
//! with no reader involved, so the same text always yields the same
//! statements and a statement keeps its text when the lines above it move.
//!
//! What is never a statement: headings, blank lines, fence markers and their
//! info strings, HTML comments, table separator rows, link reference
//! definitions, horizontal rules. Everything else is exactly one of four
//! kinds, by its shape.

/// What shape of text a statement was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    /// A list item, however many lines or sentences it holds.
    ListItem,
    /// One sentence of a paragraph.
    Sentence,
    /// One line (or backslash-continued run of lines) of a fenced block.
    Command,
    /// The header row or a body row of a table.
    TableRow,
}

impl StatementKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListItem => "list_item",
            Self::Sentence => "sentence",
            Self::Command => "command",
            Self::TableRow => "table_row",
        }
    }
}

/// One thing an instruction file says, with the lines it is written on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// 0-based position among its section's statements.
    pub index: usize,
    /// Absolute 1-based line numbers, ascending. More than one for a wrapped
    /// item, a sentence that crosses a line break, or a continued command.
    pub lines: Vec<usize>,
    /// The statement normalised: continuation lines joined with single
    /// spaces, list marker and blockquote `>` removed, trimmed.
    pub text: String,
    pub kind: StatementKind,
}

impl Statement {
    pub fn first_line(&self) -> usize {
        self.lines.first().copied().unwrap_or(0)
    }
}

/// One line as the parser sees it: after the blockquote markers are removed.
struct Row<'a> {
    /// Absolute line number; 0 for the blank a gap in the section (an excised
    /// status block) leaves.
    no: usize,
    text: &'a str,
    /// How many `>` were stripped. A change of depth ends a paragraph.
    depth: usize,
}

impl Row<'_> {
    fn trimmed(&self) -> &str {
        self.text.trim()
    }

    fn blank(&self) -> bool {
        self.trimmed().is_empty()
    }
}

/// `line` without its leading blockquote markers, and how many there were.
pub(crate) fn strip_quote(line: &str) -> (usize, &str) {
    let mut rest = line;
    let mut depth = 0;
    loop {
        let t = rest.trim_start();
        let Some(after) = t.strip_prefix('>') else {
            return (depth, rest);
        };
        // At most three spaces of indent may precede a marker.
        if rest.len() - t.len() > 3 {
            return (depth, rest);
        }
        depth += 1;
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
}

/// A fence opener: the fence character and the length of its run. A backtick
/// fence whose info string holds a backtick is inline code, not a fence.
pub(crate) fn fence_open(t: &str) -> Option<(char, usize)> {
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let n = t.chars().take_while(|&x| x == c).count();
    if n < 3 {
        return None;
    }
    if c == '`' && t[n..].contains('`') {
        return None;
    }
    Some((c, n))
}

/// Whether `t` closes a fence opened with `c` repeated `n` times.
pub(crate) fn fence_close(t: &str, c: char, n: usize) -> bool {
    let run = t.chars().take_while(|&x| x == c).count();
    run >= n && t[run..].trim().is_empty()
}

fn indent_of(text: &str) -> usize {
    let mut n = 0;
    for ch in text.chars() {
        match ch {
            ' ' => n += 1,
            '\t' => n += 4,
            _ => break,
        }
    }
    n
}

fn has_alnum(s: &str) -> bool {
    s.chars().any(char::is_alphanumeric)
}

/// Three or more of one of `-`, `*`, `_`, with nothing but spaces between.
fn is_rule(t: &str) -> bool {
    let mut it = t.chars().filter(|c| !c.is_whitespace());
    let Some(first) = it.next() else {
        return false;
    };
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let mut n = 1;
    for c in it {
        if c != first {
            return false;
        }
        n += 1;
    }
    n >= 3
}

/// `|---|:--:|` or `--- | ---`: a table's separator row.
fn is_separator(t: &str) -> bool {
    t.contains('-')
        && t.contains('|')
        && t.chars()
            .all(|c| matches!(c, '|' | '-' | ':') || c.is_whitespace())
}

/// `[label]: destination`
fn is_link_definition(t: &str) -> bool {
    if !t.starts_with('[') {
        return false;
    }
    match t.find("]:") {
        Some(close) if close > 1 => {
            let after = &t[close + 2..];
            after.starts_with(char::is_whitespace) && !after.trim().is_empty()
        }
        _ => false,
    }
}

/// A list marker at the start of `text` after its indent: the indent and the
/// item's own text after the marker.
fn list_marker(text: &str) -> Option<(usize, &str)> {
    let indent = indent_of(text);
    let t = text.trim_start();
    let mut chars = t.chars();
    let first = chars.next()?;
    let rest = if matches!(first, '-' | '*' | '+') {
        &t[1..]
    } else if first.is_ascii_digit() {
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        if digits > 9 {
            return None;
        }
        let after = &t[digits..];
        if !after.starts_with(['.', ')']) {
            return None;
        }
        &after[1..]
    } else {
        return None;
    };
    if rest.is_empty() || rest.starts_with([' ', '\t']) {
        Some((indent, rest.trim()))
    } else {
        None
    }
}

/// One line of source as it would read inside a statement: blockquote
/// markers and a list marker removed, trimmed. What a legacy line-based site
/// is compared against statement text with.
pub fn normalise_line(line: &str) -> String {
    let (_, text) = strip_quote(line);
    match list_marker(text) {
        Some((_, rest)) => rest.to_string(),
        None => text.trim().to_string(),
    }
}

/// A cell row as the text of a statement: cells trimmed and joined by ` | `.
fn table_cells(t: &str) -> String {
    let t = t.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = if t.ends_with('|') && !t.ends_with("\\|") {
        &t[..t.len() - 1]
    } else {
        t
    };
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
        } else if c == '|' {
            cells.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    cells.push(cur);
    cells
        .iter()
        .map(|c| c.trim())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Whether the row at `i` begins something that ends a paragraph or an item's
/// continuation.
fn interrupts(rows: &[Row], i: usize) -> bool {
    let t = rows[i].trimmed();
    crate::instruction::section::is_heading(t)
        || fence_open(t).is_some()
        || t.starts_with("<!--")
        || t.starts_with('|')
        || is_rule(t)
}

/// The statements that `lines`, `(absolute line number, text)` pairs, make.
///
/// A gap in the numbers (the status block cut out of the middle of a
/// section) ends whatever was running, like a blank line.
pub fn statements(lines: &[(usize, &str)]) -> Vec<Statement> {
    let mut rows: Vec<Row> = Vec::with_capacity(lines.len());
    let mut prev: Option<usize> = None;
    for &(no, raw) in lines {
        if prev.is_some_and(|p| no != p + 1) {
            rows.push(Row {
                no: 0,
                text: "",
                depth: 0,
            });
        }
        prev = Some(no);
        let (depth, text) = strip_quote(raw);
        rows.push(Row { no, text, depth });
    }

    let mut out: Vec<Statement> = Vec::new();
    let mut push = |lines: Vec<usize>, text: String, kind: StatementKind| {
        let index = out.len();
        out.push(Statement {
            index,
            lines,
            text,
            kind,
        });
    };

    let mut i = 0;
    while i < rows.len() {
        let t = rows[i].trimmed();
        if t.is_empty() || crate::instruction::section::is_heading(t) {
            i += 1;
            continue;
        }
        if let Some((c, n)) = fence_open(t) {
            i = fenced(&rows, i + 1, c, n, &mut push);
            continue;
        }
        if t.starts_with("<!--") {
            i = (i..rows.len())
                .find(|&k| rows[k].text.contains("-->"))
                .map_or(rows.len(), |k| k + 1);
            continue;
        }
        if is_rule(t) || is_link_definition(t) || is_separator(t) {
            i += 1;
            continue;
        }
        if t.starts_with('|') || (t.contains('|') && next_is_separator(&rows, i)) {
            i = table(&rows, i, &mut push);
            continue;
        }
        if let Some((indent, first)) = list_marker(rows[i].text) {
            i = list_item(&rows, i, indent, first, &mut push);
            continue;
        }
        i = paragraph(&rows, i, &mut push);
    }
    out
}

type Push<'p> = dyn FnMut(Vec<usize>, String, StatementKind) + 'p;

fn next_is_separator(rows: &[Row], i: usize) -> bool {
    rows.get(i + 1)
        .is_some_and(|r| r.depth == rows[i].depth && is_separator(r.trimmed()))
}

/// The lines of a fence, from the row after its opener. Returns the row after
/// its closer, or the end when it never closes.
fn fenced(rows: &[Row], start: usize, c: char, n: usize, push: &mut Push) -> usize {
    let mut i = start;
    while i < rows.len() {
        let t = rows[i].trimmed();
        if rows[i].no != 0 && fence_close(t, c, n) {
            return i + 1;
        }
        if t.is_empty() {
            i += 1;
            continue;
        }
        let mut lines = vec![rows[i].no];
        let mut parts = Vec::new();
        let mut cur = t;
        loop {
            match cur.strip_suffix('\\') {
                Some(head) => {
                    parts.push(head.trim_end().to_string());
                    let next = (i + 1..rows.len()).find(|&k| !rows[k].blank());
                    match next {
                        Some(k) if !fence_close(rows[k].trimmed(), c, n) => {
                            i = k;
                            lines.push(rows[k].no);
                            cur = rows[k].trimmed();
                        }
                        _ => break,
                    }
                }
                None => {
                    parts.push(cur.to_string());
                    break;
                }
            }
        }
        let text = parts
            .iter()
            .filter(|p| !p.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            push(lines, text, StatementKind::Command);
        }
        i += 1;
    }
    i
}

fn table(rows: &[Row], start: usize, push: &mut Push) -> usize {
    let depth = rows[start].depth;
    let mut i = start;
    while i < rows.len() {
        let r = &rows[i];
        let t = r.trimmed();
        if i > start && (t.is_empty() || r.depth != depth || !t.contains('|')) {
            break;
        }
        if !is_separator(t) {
            let text = table_cells(t);
            if has_alnum(&text) {
                push(vec![r.no], text, StatementKind::TableRow);
            }
        }
        i += 1;
    }
    i
}

fn list_item(rows: &[Row], start: usize, indent: usize, first: &str, push: &mut Push) -> usize {
    let depth = rows[start].depth;
    let mut lines = vec![rows[start].no];
    let mut pieces: Vec<&str> = Vec::new();
    if !first.is_empty() {
        pieces.push(first);
    }
    let mut i = start + 1;
    while i < rows.len() {
        let r = &rows[i];
        if r.blank()
            || r.depth != depth
            || indent_of(r.text) <= indent
            || list_marker(r.text).is_some()
            || interrupts(rows, i)
        {
            break;
        }
        lines.push(r.no);
        pieces.push(r.trimmed());
        i += 1;
    }
    let text = pieces.join(" ");
    if has_alnum(&text) {
        push(lines, text, StatementKind::ListItem);
    }
    i
}

fn paragraph(rows: &[Row], start: usize, push: &mut Push) -> usize {
    let depth = rows[start].depth;
    let mut i = start;
    let mut joined = String::new();
    // Byte range of each line's text in `joined`, with its line number.
    let mut spans: Vec<(usize, usize, usize)> = Vec::new();
    while i < rows.len() {
        let r = &rows[i];
        if r.blank() || r.depth != depth {
            break;
        }
        if i > start && (list_marker(r.text).is_some() || interrupts(rows, i)) {
            break;
        }
        if i > start && (is_link_definition(r.trimmed()) || is_separator(r.trimmed())) {
            break;
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        let from = joined.len();
        joined.push_str(r.trimmed());
        spans.push((from, joined.len(), r.no));
        i += 1;
    }
    for (s, e) in sentences(&joined) {
        let text = joined[s..e].trim();
        if !has_alnum(text) {
            continue;
        }
        let lines: Vec<usize> = spans
            .iter()
            .filter(|&&(from, to, _)| from < e && to > s)
            .map(|&(_, _, no)| no)
            .collect();
        push(lines, text.to_string(), StatementKind::Sentence);
    }
    i
}

/// Words whose trailing `.` does not end a sentence.
const ABBREVIATIONS: [&str; 5] = ["e.g", "i.e", "etc", "vs", "cf"];

/// Whether the word ending at `end` (the byte index of its `.`) is one that
/// does not end a sentence: a listed abbreviation, a single letter, or
/// dotted initials such as `U.S`.
fn abbreviation(text: &str, end: usize) -> bool {
    let head = &text[..end];
    let word = head
        .rsplit(|c: char| c.is_whitespace())
        .next()
        .unwrap_or("")
        .trim_start_matches(['(', '"', '\'', '[', '*', '_']);
    let lower = word.to_lowercase();
    if ABBREVIATIONS.contains(&lower.as_str()) {
        return true;
    }
    let letters: Vec<char> = word.chars().collect();
    match letters.as_slice() {
        [c] => c.is_alphabetic(),
        s if s.len() >= 3 && s.len() % 2 == 1 => s.iter().enumerate().all(|(k, c)| {
            if k % 2 == 0 {
                c.is_alphabetic()
            } else {
                *c == '.'
            }
        }),
        _ => false,
    }
}

/// Byte ranges of the sentences of `text`.
///
/// A sentence ends at `.`, `!` or `?` that is followed by whitespace and an
/// uppercase letter, or by the end of the text, outside backtick spans and
/// parentheses, and not after an abbreviation.
fn sentences(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_code = false;
    let mut depth = 0usize;
    let bytes: Vec<(usize, char)> = text.char_indices().collect();
    let mut k = 0;
    while k < bytes.len() {
        let (pos, c) = bytes[k];
        match c {
            '`' => {
                while k + 1 < bytes.len() && bytes[k + 1].1 == '`' {
                    k += 1;
                }
                in_code = !in_code;
            }
            '(' if !in_code => depth += 1,
            ')' if !in_code => depth = depth.saturating_sub(1),
            '.' | '!' | '?' if !in_code && depth == 0 => {
                let mut last = k;
                while last + 1 < bytes.len() && matches!(bytes[last + 1].1, '.' | '!' | '?') {
                    last += 1;
                }
                // Closing quotes and emphasis stay with the sentence.
                while last + 1 < bytes.len() && matches!(bytes[last + 1].1, '"' | '\'' | '*' | '_')
                {
                    last += 1;
                }
                let end = bytes.get(last + 1).map_or(text.len(), |&(p, _)| p);
                let rest = &text[end..];
                let boundary = if rest.trim().is_empty() {
                    true
                } else if rest.starts_with(char::is_whitespace) {
                    rest.trim_start()
                        .trim_start_matches(['"', '\'', '(', '[', '*', '_'])
                        .chars()
                        .next()
                        .is_some_and(char::is_uppercase)
                } else {
                    false
                };
                let single_dot = last == k && c == '.';
                if boundary && !(single_dot && abbreviation(text, pos)) {
                    out.push((start, end));
                    start = end;
                }
                k = last;
            }
            _ => {}
        }
        k += 1;
    }
    if start < text.len() && !text[start..].trim().is_empty() {
        out.push((start, text.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<Statement> {
        let lines: Vec<(usize, &str)> = text.lines().enumerate().map(|(i, l)| (i + 1, l)).collect();
        statements(&lines)
    }

    fn show(text: &str) -> Vec<(StatementKind, Vec<usize>, String)> {
        parse(text)
            .into_iter()
            .map(|s| (s.kind, s.lines, s.text))
            .collect()
    }

    use StatementKind::{Command, ListItem, Sentence, TableRow};

    fn st(kind: StatementKind, lines: &[usize], text: &str) -> (StatementKind, Vec<usize>, String) {
        (kind, lines.to_vec(), text.to_string())
    }

    /// Every rule at once, with each expected statement written out.
    const FIXTURE: &str = "## Heading
intro line one
continues here. Second sentence stands alone! Third?

- first item
  wraps onto a second line. And says two things.
  - nested item
* star item
+ plus item
1. numbered
2) paren numbered
-

Prose with `code. Not a break` and (a note. inside parens) here. Next one e.g. this and i.e. that. Also etc. and vs. more. U.S. rules apply. See cf. above.

```bash
cargo build \\
  --release
cargo test

# a comment line in the fence
```
~~~
tilde line
~~~

| a | b |
|---|:-:|
| 1 | two \\| three |

<!-- a one line comment -->
<!--
spans
lines
-->
---
* * *
[ref]: https://example.com
> quoted sentence one. Quoted two.
> - quoted item

after the quote
";

    #[test]
    fn every_rule_yields_the_statements_written_out() {
        let got = show(FIXTURE);
        let want = vec![
            st(Sentence, &[2, 3], "intro line one continues here."),
            st(Sentence, &[3], "Second sentence stands alone!"),
            st(Sentence, &[3], "Third?"),
            st(
                ListItem,
                &[5, 6],
                "first item wraps onto a second line. And says two things.",
            ),
            st(ListItem, &[7], "nested item"),
            st(ListItem, &[8], "star item"),
            st(ListItem, &[9], "plus item"),
            st(ListItem, &[10], "numbered"),
            st(ListItem, &[11], "paren numbered"),
            st(
                Sentence,
                &[14],
                "Prose with `code. Not a break` and (a note. inside parens) here.",
            ),
            st(Sentence, &[14], "Next one e.g. this and i.e. that."),
            st(Sentence, &[14], "Also etc. and vs. more."),
            st(Sentence, &[14], "U.S. rules apply."),
            st(Sentence, &[14], "See cf. above."),
            st(Command, &[17, 18], "cargo build --release"),
            st(Command, &[19], "cargo test"),
            st(Command, &[21], "# a comment line in the fence"),
            st(Command, &[24], "tilde line"),
            st(TableRow, &[27], "a | b"),
            st(TableRow, &[29], "1 | two | three"),
            st(Sentence, &[39], "quoted sentence one."),
            st(Sentence, &[39], "Quoted two."),
            st(ListItem, &[40], "quoted item"),
            st(Sentence, &[42], "after the quote"),
        ];
        // The line numbers of the expectation are checked against the fixture
        // itself, so a miscounted fixture fails here and not silently.
        let numbered: Vec<&str> = FIXTURE.lines().collect();
        assert!(numbered[4].starts_with("- first"), "{numbered:?}");
        assert!(numbered[13].starts_with("Prose"), "{numbered:?}");
        assert!(numbered[16].starts_with("cargo build"), "{numbered:?}");
        assert_eq!(got, want);
    }

    #[test]
    fn indices_count_up_from_zero_in_order() {
        let all = parse(FIXTURE);
        for (i, s) in all.iter().enumerate() {
            assert_eq!(s.index, i);
        }
    }

    #[test]
    fn structure_alone_is_never_a_statement() {
        let text = "# A\n\n<!-- c -->\n```rust\n```\n---\n|--|--|\n[x]: y\n\n## B\n";
        assert!(parse(text).is_empty(), "{:?}", parse(text));
    }

    #[test]
    fn a_wrapped_item_is_one_statement_with_every_line() {
        let got = show("- one\n  two\n  three\n- four");
        assert_eq!(
            got,
            vec![
                st(ListItem, &[1, 2, 3], "one two three"),
                st(ListItem, &[4], "four"),
            ]
        );
    }

    #[test]
    fn a_fence_inside_an_item_is_commands_and_the_item_ends() {
        let got = show("- run:\n  ```\n  cargo test\n  ```\n- next");
        assert_eq!(
            got,
            vec![
                st(ListItem, &[1], "run:"),
                st(Command, &[3], "cargo test"),
                st(ListItem, &[5], "next"),
            ]
        );
    }

    #[test]
    fn a_paragraph_without_a_boundary_is_one_statement() {
        let got = show("no boundary at all here\nand the second line");
        assert_eq!(
            got,
            vec![st(
                Sentence,
                &[1, 2],
                "no boundary at all here and the second line"
            )]
        );
    }

    #[test]
    fn a_gap_in_line_numbers_ends_the_paragraph() {
        let lines = [(1, "before the block"), (5, "after the block")];
        let got = statements(&lines);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1].lines, vec![5]);
    }

    #[test]
    fn a_table_without_leading_pipes_is_rows() {
        let got = show("a | b\n--- | ---\nc | d");
        assert_eq!(
            got,
            vec![st(TableRow, &[1], "a | b"), st(TableRow, &[3], "c | d")]
        );
    }

    #[test]
    fn a_decimal_or_a_file_name_does_not_end_a_sentence() {
        let got = show("Use version 2.5 and src/main.rs. Then run it. Done");
        let texts: Vec<_> = got.iter().map(|s| s.2.as_str()).collect();
        assert_eq!(
            texts,
            vec!["Use version 2.5 and src/main.rs.", "Then run it.", "Done"]
        );
    }

    /// This repository's own AGENTS.md, status block excluded by the split.
    #[test]
    fn this_repositorys_agents_md_is_split_into_its_statements() {
        let text = include_str!("../../../../AGENTS.md");
        let sections = crate::instruction::section::split(text);
        let all: Vec<&Statement> = sections.iter().flat_map(|s| &s.statements).collect();
        assert_eq!(all.len(), SNAPSHOT_COUNT, "{all:#?}");
        let first: Vec<&str> = all.iter().take(5).map(|s| s.text.as_str()).collect();
        assert_eq!(first, SNAPSHOT_FIRST_FIVE);
    }

    const SNAPSHOT_COUNT: usize = 33;
    const SNAPSHOT_FIRST_FIVE: [&str; 5] = [
        "crag verifies the instruction files coding agents read.",
        "It reads AGENTS.md, CLAUDE.md, .cursorrules and .github/copilot-instructions.md, \
         turns each claim into a check an agent proposes, reads every check it can, and \
         writes the verdict back into the file.",
        "The design is `docs/THE-LOOP.md` \u{2014} read it first.",
        "A check belongs to a source \u{2014} a note crag holds (`save`, `recall`) or an \
         instruction file the repository holds (`propose`) \u{2014} and the agent has five \
         tools: `save`, `recall`, `propose`, `report`, `retire`.",
        "One Cargo workspace, two crates, one binary named `crag`.",
    ];
}
