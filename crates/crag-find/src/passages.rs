//! The passages of a page that fit a question, with their lines: what is quoted
//! when a page is handed over with a prompt.
//!
//! A page is a file of text or Markdown, as it was just read. Its passages are
//! compared with each other by their words, so a quote is never older than the
//! file. Where the network found the page near ([`Found::lines`](crate::pages::Found))
//! counts beside that: it knows a passage in another language, too.

use crate::{rank, sentences, Ask, Doc, Index, Note};
use std::convert::Infallible;

/// What a passage is worth more for the best one beside it under the same
/// heading, as a share of that one: an answer often stands next to the words
/// that were asked with.
const BESIDE: f32 = 0.2;

/// A list or a table is cut between two of its lines once it has this many tokens.
const LONG_LIST: usize = 60;

/// Passages of one page that are looked at.
const MOST: usize = 512;

/// What a passage is worth more where the page was found near, as a share of the
/// best one's worth.
const NEAR: f32 = 0.25;

/// Less room than this holds no passage worth quoting.
const LEAST: usize = 12;

/// Lines of a page that stand together, counted from 1 as every tool counts them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage<'a> {
    pub first: usize,
    pub last: usize,
    /// The headings it stands under, the page's own first.
    pub under: Vec<&'a str>,
}

/// About how many tokens a model reads `text` as: one for each five letters begun of
/// a word, and one for any other mark.
pub fn tokens(text: &str) -> usize {
    let (mut all, mut word) = (0, 0usize);
    for c in text.chars() {
        if c.is_alphanumeric() {
            word += 1;
            continue;
        }
        all += word.div_ceil(5) + usize::from(!c.is_whitespace());
        word = 0;
    }
    all + word.div_ceil(5)
}

/// The text of a Markdown heading and how deep it is.
fn heading(line: &str) -> Option<(usize, &str)> {
    let deep = line.bytes().take_while(|b| *b == b'#').count();
    let rest = line[deep..].strip_prefix(' ')?;
    (1..=6).contains(&deep).then(|| (deep, rest.trim()))
}

/// Whether a list or a table goes on with this line as something new.
fn item(line: &str) -> bool {
    let l = line.trim_start();
    let digits = l.bytes().take_while(u8::is_ascii_digit).count();
    l.starts_with(['-', '*', '|']) || (digits > 0 && l[digits..].starts_with('.'))
}

/// The lines of `page` without the ends that Windows writes.
fn lines(page: &str) -> Vec<&str> {
    let cut = |l: &'_ str| l.len() - usize::from(l.ends_with('\r'));
    page.split('\n').map(|l| &l[..cut(l)]).collect()
}

/// The passages of a page: each paragraph, list, table and block of code. What stands
/// between two `---` at the top describes the page and is not one, and a heading
/// belongs to what is under it.
pub fn split(page: &str) -> Vec<Passage<'_>> {
    passages(&lines(page))
}

fn passages<'a>(lines: &[&'a str]) -> Vec<Passage<'a>> {
    let (mut out, mut under, mut i) = (Vec::new(), Vec::<(usize, &str)>::new(), 0);
    if lines.first() == Some(&"---") {
        i = lines[1..]
            .iter()
            .position(|l| *l == "---")
            .map_or(0, |n| n + 2);
    }
    while i < lines.len() && out.len() < MOST {
        if let Some((deep, text)) = heading(lines[i]) {
            under.retain(|h| h.0 < deep);
            under.push((deep, text));
            i += 1;
            continue;
        }
        if lines[i].trim().is_empty() {
            i += 1;
            continue;
        }
        let (first, mut size, mut code) = (i, 0, false);
        while let Some(line) = lines.get(i) {
            if !code && (line.trim().is_empty() || heading(line).is_some()) {
                break;
            }
            code ^= line.trim_start().starts_with("```");
            size += tokens(line);
            i += 1;
            if size >= LONG_LIST && !code && lines.get(i).is_some_and(|l| item(l)) {
                break;
            }
        }
        out.push(Passage {
            first: first + 1,
            last: i,
            under: under.iter().map(|h| h.1).collect(),
        });
    }
    out
}

/// The passages of `page` that fit `question` best and have at most `room` tokens
/// together, in the order of the page; two that follow each other are one. `near` are
/// the lines the page was found near by, if they are known. A page that fits whole is
/// given whole. Empty when no passage has a word of the question and none is near.
pub fn fitting<'a>(
    page: &'a str,
    question: &str,
    near: Option<(usize, usize)>,
    room: usize,
) -> Vec<Passage<'a>> {
    let lines = lines(page);
    let all = passages(&lines);
    let text = |first: usize, last: usize| lines[first - 1..last].join("\n");
    let (Some(start), Some(end)) = (all.first(), all.last()) else {
        return Vec::new();
    };
    if tokens(&text(start.first, end.last)) <= room {
        return vec![Passage {
            last: end.last,
            ..start.clone()
        }];
    }
    let docs: Vec<Vec<u8>> = (1..)
        .zip(&all)
        .map(|(number, p)| {
            let body = text(p.first, p.last);
            let body = body.split_whitespace().collect::<Vec<_>>().join(" ");
            let headline = &p.under.join(" / ");
            let note = Note {
                number,
                headline,
                body: &body,
                ..Default::default()
            };
            Doc::of(&note, None).to_bytes()
        })
        .collect();
    let new: Vec<&[u8]> = docs.iter().map(Vec::as_slice).collect();
    let ask = Ask {
        prompt: question,
        ..Default::default()
    };
    let index = Index {
        parts: &[],
        new: &new,
    };
    let Ok(found) = rank(&ask, &index, |_, _, _| Ok::<(), Infallible>(()));
    let mut own = vec![0f32; all.len()];
    for (number, score) in found {
        own[number as usize - 1] = score.max(0.0);
    }
    // Where nothing shares a word, near is all there is.
    let most = own.iter().fold(0.0, |a: f32, b| a.max(*b));
    let more = if most > 0.0 { NEAR * most } else { 1.0 };
    for (p, own) in all.iter().zip(&mut own) {
        if near.is_some_and(|(a, b)| p.first <= b && a <= p.last) {
            *own += more;
        }
    }
    let beside = |i: usize, j: Option<usize>| -> f32 {
        let there = j.and_then(|j| Some((all.get(j)?, own[j])));
        there.map_or(0.0, |(p, s)| if p.under == all[i].under { s } else { 0.0 })
    };
    let worth: Vec<f32> = (0..all.len())
        .map(|i| own[i] + BESIDE * beside(i, i.checked_sub(1)).max(beside(i, Some(i + 1))))
        .collect();
    let mut order: Vec<usize> = (0..all.len()).filter(|i| worth[*i] > 0.0).collect();
    order.sort_by(|a, b| worth[*b].total_cmp(&worth[*a]).then(a.cmp(b)));

    let (mut out, mut left) = (Vec::<Passage>::new(), room);
    for i in order {
        let mut p = all[i].clone();
        let mut size = tokens(&text(p.first, p.last));
        // The best one is always there, cut to what there is room for.
        while out.is_empty() && size > left && p.last > p.first {
            p.last -= 1;
            size = tokens(&text(p.first, p.last));
        }
        if size > left && !out.is_empty() {
            continue;
        }
        left = left.saturating_sub(size);
        out.push(p);
        if left < LEAST {
            break;
        }
    }
    out.sort_by_key(|p| p.first);
    out.dedup_by(|next, before| {
        let between = &lines[before.last..next.first - 1];
        let joined = between.iter().all(|l| l.trim().is_empty());
        if joined {
            before.last = next.last;
        }
        joined
    });
    out
}

/// What [`fitting`] found, as it is put before an agent: over each passage its lines
/// and the heading it stands under, then the passage, two spaces in. Empty when nothing fits.
/// A line that alone is longer than `room`, as a paragraph written without line breaks
/// can be, is given by the sentences that fit best.
///
/// ```text
///   lines 12-14, under "How long":
///   We keep each copy for 90 days.
/// ```
pub fn quote(page: &str, question: &str, near: Option<(usize, usize)>, room: usize) -> String {
    let lines = lines(page);
    let mut out = Vec::new();
    for p in fitting(page, question, near, room) {
        let mut at = match p.last - p.first {
            0 => format!("  line {}", p.first),
            _ => format!("  lines {}-{}", p.first, p.last),
        };
        // The page's own title says nothing about where in it this is.
        if let [_, .., near] = p.under[..] {
            at += &format!(", under \"{near}\"");
        }
        out.push(at + ":");
        for line in &lines[p.first - 1..p.last] {
            let line = line.trim_end();
            out.push(match line {
                "" => String::new(),
                l if tokens(l) > room => format!("  {}", shortened(l, question, room)),
                l => format!("  {l}"),
            });
        }
    }
    out.join("\n")
}

/// About how many tokens of the best page are quoted.
pub const ROOM: usize = 200;

/// A page as it is put before an agent.
#[derive(Debug, Clone, Copy, Default)]
pub struct Handed<'a> {
    /// The whole path, as a tool can open it.
    pub path: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub status: &'a str,
    /// The file as it is at this moment, for the page that is quoted: the first.
    pub now: &'a str,
    pub near: Option<(usize, usize)>,
}

impl Handed<'_> {
    /// The path, what the page says of itself or else its title, and its status.
    pub fn line(&self) -> String {
        const LONG: usize = 200;
        let about = [self.description, self.title, "no title"];
        let about = about.into_iter().find(|t| !t.is_empty()).unwrap_or("");
        let end = about.char_indices().nth(LONG).map_or(about.len(), |c| c.0);
        let mut out = format!("{}: {}", self.path, &about[..end]);
        if !self.status.is_empty() {
            out += &format!(" ({})", self.status);
        }
        out
    }
}

/// What an agent is handed with its prompt: the pages in the order they were
/// found, the first with its [`quote`], under one sentence that says what they
/// are and where the others lie. `all` is how many there are in `folders`.
///
/// That sentence takes most of the harm out of a wrong page: without it an
/// agent that was shown three wrong ones says that it is not written down.
pub fn hand_over(pages: &[Handed], prompt: &str, all: usize, folders: &[&str]) -> String {
    let Some((first, others)) = pages.split_first() else {
        return String::new();
    };
    let (there, those) = match folders {
        [one] => (one.to_string(), "that folder"),
        many => (many.join(" and "), "those folders"),
    };
    let mut out = format!(
        "Of the {all} pages in {there}, these fit the words of the prompt best, quoted as the files read now. \
         If one answers, use it, and open it only for more. If none does, search {those} before saying it is not written down:\n- {}",
        first.line()
    );
    let quote = quote(first.now, prompt, first.near, ROOM);
    if !quote.is_empty() {
        out.push('\n');
        out.push_str(&quote);
    }
    for p in others {
        out.push_str("\n- ");
        out.push_str(&p.line());
    }
    out
}

/// The sentence of `line` that is nearest to the question and what follows it, up to
/// `room` tokens, with a mark where something is left out.
fn shortened(line: &str, question: &str, room: usize) -> String {
    let all = sentences::split(line);
    let nearest = sentences::nearest(line, question).unwrap_or((0, 0));
    let from = all.iter().position(|s| *s == nearest).unwrap_or(0);
    let start = all.get(from).map_or(0, |s| s.0);
    let mut end = start;
    for s in &all[from..] {
        if tokens(&line[start..s.1]) > room {
            break;
        }
        end = s.1;
    }
    if end == start {
        // One sentence longer than the room: its first words.
        for (i, _) in line[start..].match_indices(' ') {
            if tokens(&line[start..start + i]) > room {
                break;
            }
            end = start + i;
        }
    }
    let (before, after) = (
        if start > 0 { "… " } else { "" },
        if end < line.len() { " …" } else { "" },
    );
    format!("{before}{}{after}", &line[start..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "---\ndescription: Backups\n---\n\n# Backups\n\nWe copy the database every night.\n\n## Where\n\nThe copies are on the second disk.\n\n\
        ## How long\n\nWe keep each copy for 90 days. Older ones are deleted by a script.\n\nThe script is `prune.sh`.\n\n```\n# not a heading\n\nprune.sh --days 90\n```\n";

    fn spans(found: &[Passage]) -> Vec<(usize, usize)> {
        found.iter().map(|p| (p.first, p.last)).collect()
    }

    #[test]
    fn a_page_is_its_paragraphs_with_the_headings_above_them() {
        let all = split(PAGE);
        assert_eq!(
            spans(&all),
            [(7, 7), (11, 11), (15, 15), (17, 17), (19, 23)]
        );
        assert_eq!(all[0].under, ["Backups"]);
        assert_eq!(all[4].under, ["Backups", "How long"]);
    }

    #[test]
    fn a_page_that_fits_is_given_whole() {
        assert_eq!(spans(&fitting(PAGE, "anything", None, 500)), [(7, 23)]);
    }

    #[test]
    fn the_passage_that_answers_is_the_one_given() {
        let found = fitting(PAGE, "for how many days do we keep a copy?", None, 20);
        assert_eq!(spans(&found), [(15, 15)]);
    }

    #[test]
    fn nothing_is_given_when_no_word_is_shared() {
        assert!(fitting(PAGE, "xyzzy", None, 20).is_empty());
        assert!(fitting("", "days", None, 20).is_empty());
        assert!(fitting("---\ndescription: x\n---\n", "days", None, 20).is_empty());
    }

    #[test]
    fn passages_that_follow_each_other_are_one() {
        let found = fitting(PAGE, "which script deletes the old ones?", None, 32);
        assert_eq!(spans(&found), [(15, 17)]);
    }

    #[test]
    fn windows_line_ends_give_the_same_lines() {
        let page = PAGE.replace('\n', "\r\n");
        assert_eq!(spans(&split(&page)), spans(&split(PAGE)));
        let ask = "for how many days do we keep a copy?";
        assert_eq!(
            spans(&fitting(&page, ask, None, 20)),
            spans(&fitting(PAGE, ask, None, 20))
        );
    }

    #[test]
    fn a_long_list_is_cut_between_its_items() {
        let item = "- a line of a list that has quite a number of words in it, as lists do\n";
        let page = format!("# List\n\n{}", item.repeat(12));
        let all = split(&page);
        assert!(all.len() > 1);
        assert!(all.windows(2).all(|w| w[1].first == w[0].last + 1));
    }

    #[test]
    fn one_line_longer_than_the_room_is_still_given() {
        let page = format!(
            "# A\n\n{}\n\nother\n",
            "a very long line about days ".repeat(40)
        );
        assert_eq!(spans(&fitting(&page, "days", None, 30)), [(3, 3)]);
    }

    #[test]
    fn a_quote_says_which_lines_it_is_and_under_what() {
        assert_eq!(
            quote(PAGE, "for how many days do we keep a copy?", None, 20),
            "  line 15, under \"How long\":\n  We keep each copy for 90 days. Older ones are deleted by a script."
        );
        assert_eq!(
            quote("# A\n\nshort\n", "days", None, 20),
            "  line 3:\n  short"
        );
        assert_eq!(quote(PAGE, "xyzzy", None, 20), "");
    }

    #[test]
    fn a_line_longer_than_the_room_is_quoted_where_it_fits() {
        let other = "This sentence is about something that nobody asked for here. ".repeat(20);
        let page = format!(
            "# A\n\n{other}Copies are kept for ninety days on the second disk. {other}\n\nMore.\n"
        );
        let said = quote(&page, "how long are copies kept", None, 30);
        assert!(said.starts_with("  line 3:\n  … Copies are kept for ninety days"));
        assert!(said.ends_with(" …") && tokens(&said) < 50, "{said}");
        let page = format!("# A\n\n{}\n\nMore.\n", "days and ".repeat(200));
        assert!(tokens(&quote(&page, "days", None, 30)) < 45);
    }

    #[test]
    fn tokens_are_counted_as_words_and_marks() {
        assert_eq!(tokens("abc defghij, k_l"), 1 + 2 + 1 + 1 + 1 + 1);
        assert_eq!(tokens(" \n"), 0);
    }
}
