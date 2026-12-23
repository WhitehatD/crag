//! Which pages of a project a prompt is about: notes, rules, docs and memories
//! in Markdown, whichever tool keeps them. Three steps, each of bytes:
//!
//! 1. A page is read once, when it changes, and becomes an entry
//!    ([`Reader::entry`]). This is the slow one: both networks run.
//! 2. The entries of a project become its [`shelf`], all that a prompt needs in
//!    one piece. Milliseconds, whenever an entry changes.
//! 3. A prompt is held against the shelf ([`Shelf::find`]): at most a few
//!    pages, each with how sure it is, or none.
//!
//! A page gets four signs. Its **words** and its **word pieces** are those of
//! [`bridge`](crate::bridge), of a prompt whose spelling was put right by the
//! project's own words. How **near** its nearest passage is comes from the
//! network of [`vectors`](crate::vectors). And in **how many passages** it was
//! read counts against it: each is one more chance to be near by accident.
//! Then a page that another one replaced ([`replaced`]) gives its place to it.
//!
//! The age of a page says nothing here, unlike that of a note. Built without
//! the feature `vectors`, pages are found by the first two signs alone.

use crate::bridge::{question, signs, Speller};
use crate::lists::{part, Doc, FACTS, MOST};
use crate::maths::{exp, ln_1p};
#[cfg(feature = "vectors")]
use crate::vectors::{self, Vectors};
use crate::{replaced, Encoder, Index, Note};
use std::convert::Infallible;

/// What the signs are worth: words, pieces, nearness, and the logarithm of how
/// many passages there are. Fitted on the open questions of `bench/pages` so
/// that the right page is as likely as can be, which is what makes
/// [`Found::sure`] a chance.
#[cfg(feature = "vectors")]
const WEIGHTS: [f32; 4] = [0.122, 11.491, 32.839, -0.664];
#[cfg(not(feature = "vectors"))]
const WEIGHTS: [f32; 4] = [0.284, 11.233, 0.0, 0.0];

/// How near the nearest passage is at least when any page is about the prompt.
#[cfg(feature = "vectors")]
const FLOOR: f32 = 0.688;
/// Without the network: what the words of the best page are worth, as a share of
/// what the rarest word can be in a project of so many pages.
#[cfg(not(feature = "vectors"))]
const FLOOR: f32 = 1.35;

/// Said at the front of an entry and of a shelf. Those of another version, or
/// of a program with another network, are not read: the page is read again.
pub const VERSION: u32 = 1 << 8 | cfg!(feature = "vectors") as u32;

/// Bytes of a vector as it is kept.
#[cfg(feature = "vectors")]
const SIZE: usize = vectors::SIZE;
#[cfg(not(feature = "vectors"))]
const SIZE: usize = 0;

/// A file of Markdown, taken apart.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Text<'a> {
    /// Its first heading, when nothing stands before that.
    pub title: String,
    /// What its front matter says of it, or a quotation right under its title.
    pub description: String,
    /// `status` of the front matter, or a line `Status:` above the text.
    pub status: String,
    /// All after the front matter and the title.
    pub body: &'a str,
    /// The line of the file `body` begins on, counted from 1.
    pub line: usize,
}

/// The value of a line of front matter; `below` are the lines after it.
fn value<'a>(v: &str, below: impl Iterator<Item = &'a str>) -> String {
    let v = v.trim();
    if matches!(v, ">" | "|" | ">-" | "|-" | ">+" | "|+") {
        let set_in = below.take_while(|l| l.starts_with([' ', '\t']));
        return set_in.map(str::trim).collect::<Vec<_>>().join(" ");
    }
    let inside = |q: char| v.strip_prefix(q)?.strip_suffix(q);
    match (inside('"'), inside('\'')) {
        (Some(v), _) => v.replace("\\\"", "\"").replace("\\\\", "\\"),
        (_, Some(v)) => v.replace("''", "'"),
        _ => v.to_string(),
    }
}

impl<'a> Text<'a> {
    pub fn of(file: &'a str) -> Text<'a> {
        let file = file.strip_prefix('\u{FEFF}').unwrap_or(file);
        let mut out = Text::default();
        let (mut at, mut line) = (0, 1);
        let mut whole = file.split_inclusive('\n');
        if whole.next().is_some_and(|l| l.trim_end() == "---") {
            let head = || file.lines().skip(1).take_while(|l| l.trim_end() != "---");
            let long = head().count();
            // Without its end it is no front matter but a rule above a text.
            if file.lines().nth(long + 1).is_some() {
                for (n, l) in head().enumerate() {
                    match l.split_once(':') {
                        Some(("description", v)) => {
                            out.description = value(v, head().skip(n + 1));
                        }
                        Some(("status", v)) => out.status = value(v, head().skip(n + 1)),
                        _ => {}
                    }
                }
                let lines = file.split_inclusive('\n').take(long + 2);
                at = lines.map(str::len).sum();
                line = long + 3;
            }
        }
        let skip = |at: &mut usize, line: &mut usize| {
            for l in file[*at..].split_inclusive('\n') {
                if !l.trim().is_empty() {
                    break;
                }
                *at += l.len();
                *line += 1;
            }
        };
        skip(&mut at, &mut line);
        let first = file[at..].split_inclusive('\n').next().unwrap_or_default();
        if let Some(title) = first.strip_prefix("# ") {
            out.title = title.trim().trim_end_matches('#').trim_end().to_string();
            at += first.len();
            line += 1;
            skip(&mut at, &mut line);
        }
        (out.body, out.line) = (file[at..].trim_end(), line);
        // What some tools have no front matter for stands above the text.
        for l in out.body.lines().filter(|l| !l.trim().is_empty()) {
            if let Some(v) = l.strip_prefix("> ").filter(|_| out.description.is_empty()) {
                out.description = v.trim().to_string();
            } else if let Some(v) = l.strip_prefix("Status:").filter(|_| out.status.is_empty()) {
                out.status = v.trim().to_string();
            } else {
                break;
            }
        }
        out
    }
}

/// A page, as the caller found it.
#[derive(Debug, Clone, Copy)]
pub struct Page<'a> {
    /// The caller's number of it, not 0.
    pub number: u32,
    /// Where it lies under the folder its tool keeps pages in, with `/`:
    /// `area/name.md`.
    pub path: &'a str,
    pub text: &'a Text<'a>,
    /// When what it says last changed, in any count of time. Best is the day
    /// git or the page itself says: after a fresh checkout every file is as old
    /// as the others, and then nothing is guessed about which came later.
    pub changed: u64,
}

/// Both networks, open to read pages.
pub struct Reader {
    encoder: Encoder,
    #[cfg(feature = "vectors")]
    vectors: Vectors,
}

/// Bytes that say how long they are, one after the other.
fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// `n` bytes off the front of `from`.
fn take<'a>(from: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = from.split_at_checked(n)?;
    *from = b;
    Some(a)
}

fn number(from: &mut &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(take(from, 4)?.try_into().ok()?))
}

fn bytes<'a>(from: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = number(from)?;
    take(from, n as usize)
}

fn text<'a>(from: &mut &'a [u8]) -> Option<&'a str> {
    std::str::from_utf8(bytes(from)?).ok()
}

impl Reader {
    /// `encoder` is the one notes are read with.
    pub fn new(encoder: Encoder) -> Reader {
        Reader {
            encoder,
            #[cfg(feature = "vectors")]
            vectors: Vectors::open(),
        }
    }

    /// What is kept of `page`: about 5 KB, and 400 bytes for each 700 of text.
    /// Two tenths of a second of a processor.
    pub fn entry(&self, page: &Page) -> Vec<u8> {
        let t = page.text;
        let head = match (t.title.as_str(), t.description.as_str()) {
            (title, "") => title.to_string(),
            ("", d) => d.to_string(),
            (title, d) => format!("{title}. {d}"),
        };
        let name = page.path.rsplit_once('.').map_or(page.path, |p| p.0);
        let doc = Doc::of(
            &Note {
                number: page.number,
                subject: name,
                headline: &head,
                body: t.body,
                ..Default::default()
            },
            Some(&self.encoder),
        );
        let mut out = VERSION.to_le_bytes().to_vec();
        out.extend_from_slice(&page.changed.to_le_bytes());
        put(&mut out, &doc.to_bytes());
        let links = replaced::said(t.body) + &replaced::said(&t.status);
        for s in [page.path, &t.title, &links] {
            put(&mut out, s.as_bytes());
        }
        let own = [&t.title, &t.description, name, t.body].join("\n");
        put(&mut out, Speller::words_of(&own).join("\n").as_bytes());
        #[cfg(feature = "vectors")]
        for p in vectors::passages(&head, t.body) {
            for n in [p.first, p.last] {
                out.extend_from_slice(&((t.line + n) as u32).to_le_bytes());
            }
            out.extend(self.vectors.of(&p.text, 256).map(|x| x as u8));
        }
        out
    }
}

/// An entry, read back.
struct Entry<'a> {
    changed: u64,
    doc: Doc,
    path: &'a str,
    title: &'a str,
    links: &'a str,
    words: &'a str,
    /// Each passage: its lines, then its vector.
    passages: &'a [u8],
}

const LINES: usize = 8;

impl<'a> Entry<'a> {
    /// None when it was cut short, or made by another version.
    fn open(mut b: &'a [u8]) -> Option<Entry<'a>> {
        let b = &mut b;
        if number(b)? != VERSION {
            return None;
        }
        Some(Entry {
            changed: u64::from_le_bytes(take(b, 8)?.try_into().ok()?),
            doc: Doc::from_bytes(bytes(b)?).filter(|d| d.number != 0)?,
            path: text(b)?,
            title: text(b)?,
            links: text(b)?,
            words: text(b)?,
            passages: b.len().is_multiple_of(LINES + SIZE).then_some(*b)?,
        })
    }
}

/// Whether `entry` can go on a shelf of this program. If not, its page has to
/// be read again.
pub fn is_current(entry: &[u8]) -> bool {
    Entry::open(entry).is_some()
}

/// The shelf of a project out of the entries of its pages. One that is not
/// [current](is_current) is left out, and of more than [`MOST`] those that
/// changed longest ago.
pub fn shelf<'a>(entries: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut all: Vec<Entry> = entries.into_iter().filter_map(Entry::open).collect();
    all.sort_by_key(|e| (std::cmp::Reverse(e.changed), e.doc.number));
    all.truncate(MOST);
    all.sort_by_key(|e| e.doc.number);
    all.dedup_by_key(|e| e.doc.number);
    let pages: Vec<replaced::Page> = all
        .iter()
        .map(|e| replaced::Page {
            path: e.path,
            title: e.title,
            links: e.links,
            doc: &e.doc,
            changed: e.changed,
        })
        .collect();
    let pairs = replaced::replaced(&pages);
    let docs: Vec<Doc> = all.iter().map(|e| e.doc.clone()).collect();
    let part = part(&docs);
    let mut out = VERSION.to_le_bytes().to_vec();
    put(&mut out, &part.facts);
    // For each page the one that stands for it now, and its first passage.
    let (mut now, mut first, mut many) = (Vec::new(), Vec::new(), 0u32);
    for (i, e) in all.iter().enumerate() {
        now.extend_from_slice(&(replaced::newest(&pairs, i) as u32).to_le_bytes());
        first.extend_from_slice(&many.to_le_bytes());
        many += (e.passages.len() / (LINES + SIZE)) as u32;
    }
    first.extend_from_slice(&many.to_le_bytes());
    put(&mut out, &now);
    put(&mut out, &first);
    let words = all.iter().map(|e| e.words.lines());
    put(&mut out, Speller::text_of(words).as_bytes());
    let (mut terms, mut lists) = (Vec::new(), Vec::new());
    for (term, list) in &part.lists {
        lists.extend_from_slice(list);
        terms.extend_from_slice(&term.to_le_bytes());
        terms.extend_from_slice(&(lists.len() as u32).to_le_bytes());
    }
    put(&mut out, &terms);
    put(&mut out, &lists);
    for e in &all {
        out.extend_from_slice(e.passages);
    }
    out
}

/// What a prompt is held against. Opening one only looks at where things are.
#[derive(Debug, Clone, Copy)]
pub struct Shelf<'a> {
    facts: &'a [u8],
    now: &'a [[u8; 4]],
    first: &'a [[u8; 4]],
    words: &'a str,
    /// Each term, and where its list ends.
    terms: &'a [[u8; 8]],
    lists: &'a [u8],
    passages: &'a [u8],
}

/// A page to hand over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    pub number: u32,
    /// How likely it is the one that is meant, of all pages there are, if one
    /// is: from 0 to 1. Of the pages it said 0.5 of, about half were.
    pub sure: f32,
    /// The lines of its nearest passage when it was read. Not in a program
    /// without the network.
    pub lines: Option<(usize, usize)>,
    /// The page it was found by, when that is an older one it replaced.
    pub stands_for: Option<u32>,
}

fn low(b: &[u8]) -> usize {
    b.first_chunk().map_or(0, |b| u32::from_le_bytes(*b)) as usize
}

impl<'a> Shelf<'a> {
    /// None when the bytes are not whole, or of another version: make it again.
    pub fn open(mut b: &'a [u8]) -> Option<Shelf<'a>> {
        let b = &mut b;
        if number(b)? != VERSION {
            return None;
        }
        let out = Shelf {
            facts: bytes(b)?,
            now: bytes(b)?.as_chunks().0,
            first: bytes(b)?.as_chunks().0,
            words: text(b)?,
            terms: bytes(b)?.as_chunks().0,
            lists: bytes(b)?,
            passages: b,
        };
        let n = out.facts.len() / FACTS;
        let whole = out.now.len() == n
            && out.first.len() == n + 1
            && out.now.iter().all(|p| low(p) < n)
            && out.first.is_sorted_by_key(|p| low(p))
            && low(&out.first[n]) * (LINES + SIZE) == out.passages.len();
        whole.then_some(out)
    }

    /// How many pages are on it.
    pub fn pages(&self) -> usize {
        self.now.len()
    }

    /// The list of `term`.
    fn list(&self, term: u32) -> Option<&'a [u8]> {
        let at = self
            .terms
            .binary_search_by_key(&term, |t| low(t) as u32)
            .ok()?;
        let from = at.checked_sub(1).map_or(0, |b| low(&self.terms[b][4..]));
        self.lists.get(from..low(&self.terms[at][4..]))
    }

    /// The nearest passage of each page to `asked`: how near, and which.
    #[cfg(feature = "vectors")]
    fn nearest(&self, asked: &vectors::Vector) -> Vec<(f32, usize)> {
        let near = |p: usize| {
            let at = p * (LINES + SIZE) + LINES;
            let v: &[u8; SIZE] = self.passages[at..].first_chunk().unwrap();
            vectors::near(asked, &v.map(|x| x as i8))
        };
        let of = |w: &[[u8; 4]]| {
            let all = (low(&w[0])..low(&w[1])).map(|p| (near(p), p));
            all.fold(
                (0.0, usize::MAX),
                |best, x| if x.0 > best.0 { x } else { best },
            )
        };
        self.first.windows(2).map(of).collect()
    }

    /// What the signs say of each page, before they are weighed: for fitting
    /// [`WEIGHTS`]. With each, its nearest passage.
    pub fn signs(&self, prompt: &str) -> Vec<([f32; 4], usize)> {
        let right = Speller::open(self.words).text(prompt);
        let index = Index {
            parts: &[self.facts],
            new: &[],
        };
        let Ok(signs) = signs(&question(prompt, &right), &index, |_, term, read| {
            if let Some(list) = self.list(term) {
                read(list);
            }
            Ok::<_, Infallible>(())
        });
        #[cfg(feature = "vectors")]
        let near = self.nearest(&Vectors::open().of(&right, vectors::PROMPT));
        #[cfg(not(feature = "vectors"))]
        let near = vec![(0.0, usize::MAX); signs.len()];
        let all = signs.iter().zip(near).enumerate();
        all.map(|(i, (s, (near, passage)))| {
            let many = low(&self.first[i + 1]) - low(&self.first[i]);
            let long = ln_1p(many.saturating_sub(1) as f32);
            ([s[0], s[1], near, long], passage)
        })
        .collect()
    }

    /// The page that stands for the one at `place` now.
    pub fn now(&self, place: usize) -> usize {
        low(&self.now[place])
    }

    /// The pages `prompt` is about, the likeliest first and at most `most`.
    /// None when it seems to be about no page.
    pub fn find(&self, prompt: &str, most: usize) -> Vec<Found> {
        let signs = self.signs(prompt);
        let (sign, least) = if cfg!(feature = "vectors") {
            (2, FLOOR)
        } else {
            (0, FLOOR * ln_1p(signs.len() as f32))
        };
        if signs.iter().fold(0.0, |a: f32, s| a.max(s.0[sign])) < least {
            return Vec::new();
        }
        // The score of each page, and by which one it was found: itself, or one
        // it replaced.
        let mut score: Vec<(f32, usize)> = vec![(f32::MIN, 0); signs.len()];
        for (i, (s, _)) in signs.iter().enumerate() {
            let own = s.iter().zip(WEIGHTS).fold(0.0, |a, (s, w)| a + s * w);
            let now = &mut score[self.now(i)];
            if own > now.0 || own == now.0 && self.now(i) == i {
                *now = (own, i);
            }
        }
        let best = score.iter().fold(f32::MIN, |a, s| a.max(s.0));
        let chance = |s: f32| exp(s - best);
        // One that no page stands for any more has no score, and no chance.
        let there = || score.iter().enumerate().filter(|s| s.1 .0 > f32::MIN);
        let all = there().fold(0.0, |a, s| a + chance(s.1 .0));
        let mut order: Vec<(usize, f32, usize)> = there().map(|(i, s)| (i, s.0, s.1)).collect();
        order.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        order.truncate(most);
        let named = |i: usize| low(&self.facts[i * FACTS..]) as u32;
        let found = order.iter().map(|&(i, s, by)| Found {
            number: named(i),
            sure: chance(s) / all,
            lines: self
                .passages
                .get(signs[i].1.saturating_mul(LINES + SIZE)..)
                .map(|p| (low(p), low(&p[4..]))),
            stands_for: (by != i).then(|| named(by)),
        });
        found.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KETTLE: &str = "---\nname: kettle\ndescription: \"How the kettle is \\\"run\\\"\"\nstatus: active\n---\n\n# The kettle\n\nIt boils water for the team.\n\n## Ports\n\nThe kettle listens on 5433.\n";

    #[test]
    fn a_file_is_taken_apart_and_knows_where_its_text_begins() {
        let t = Text::of(KETTLE);
        assert_eq!(
            (t.title.as_str(), t.description.as_str(), t.status.as_str()),
            ("The kettle", "How the kettle is \"run\"", "active")
        );
        assert!(t.body.starts_with("It boils") && t.body.ends_with("5433."));
        assert_eq!(KETTLE.lines().nth(t.line - 1), t.body.lines().next());
        let windows = KETTLE.replace('\n', "\r\n");
        let w = Text::of(&windows);
        assert_eq!(
            (w.title, w.description, w.line),
            (t.title, t.description, 9)
        );
    }

    #[test]
    fn what_a_page_says_of_itself_stands_in_more_than_one_place() {
        let t = Text::of(
            "---\ndescription: >-\n  How the kettle\n  is run\nstatus: 'it''s on'\n---\ntext\n",
        );
        assert_eq!(
            (t.description.as_str(), t.status.as_str()),
            ("How the kettle is run", "it's on")
        );
        assert_eq!((t.title.as_str(), t.body, t.line), ("", "text", 7));
        let t = Text::of("# Gate #\n\n> Who opens it\n\nStatus: done\n\nTom does.\n> a quote\n");
        assert_eq!(
            (t.title.as_str(), t.description.as_str(), t.status.as_str()),
            ("Gate", "Who opens it", "done")
        );
        assert_eq!(t.line, 3);
        for odd in [
            "",
            "---",
            "---\n",
            "---\n---",
            "---\n---\n",
            "# ",
            "#\n",
            "\u{FEFF}# \u{FC}\r\n",
            "\n\n",
            "---\na: b\n",
        ] {
            let t = Text::of(odd);
            assert!(t.line >= 1, "{odd:?}");
        }
        assert_eq!(Text::of("---\nno end: of it\n").body, "---\nno end: of it");
    }

    const DAY: u64 = 86_400;

    fn shelf_of(files: &[(&str, &str)]) -> Vec<u8> {
        let reader = Reader::new(Encoder::open());
        let entries: Vec<Vec<u8>> = files
            .iter()
            .enumerate()
            .map(|(i, (path, file))| {
                let text = &Text::of(file);
                let number = i as u32 + 1;
                let changed = u64::from(number) * DAY;
                reader.entry(&Page {
                    number,
                    path,
                    text,
                    changed,
                })
            })
            .collect();
        assert!(entries.iter().all(|e| is_current(e)));
        shelf(entries.iter().map(Vec::as_slice))
    }

    const FILES: [(&str, &str); 5] = [
        ("ops/kettle.md", KETTLE),
        ("ops/backups.md", "# Backups\n\nThe database is copied to the second disk at 03:00 each night.\n\n## How long\n\nWe keep each copy for 90 days.\n"),
        ("ops/hold.md", "# Seat hold\n\nA seat on the ferry is held for ten minutes while the passenger pays with a card.\n"),
        ("ops/hold-october.md", "# Seat hold from October\n\nA seat on the ferry is held for fifteen minutes while the passenger pays with a card.\n"),
        ("team/kitchen.md", "# Kitchen\n\nThe kitchen walls are blue, and we eat at noon.\n"),
    ];

    #[test]
    fn a_prompt_finds_its_page_says_how_sure_and_where() {
        let bytes = shelf_of(&FILES);
        let shelf = Shelf::open(&bytes).unwrap();
        assert_eq!(shelf.pages(), 5);
        let found = shelf.find("on which port does the ketle listen, is it 5433?", 3);
        assert_eq!(found[0].number, 1, "{found:?}");
        assert!(found.len() <= 3 && found[0].sure > 0.5);
        assert!(found.windows(2).all(|w| w[0].sure >= w[1].sure));
        let all = shelf.find("on which port does the ketle listen, is it 5433?", 99);
        let sum: f32 = all.iter().map(|f| f.sure).sum();
        assert!((sum - 1.0).abs() < 1e-4, "{sum}");
        if cfg!(feature = "vectors") {
            let (from, to) = found[0].lines.unwrap();
            assert_eq!((from, to), (9, 13));
        } else {
            assert_eq!(found[0].lines, None);
        }
    }

    #[test]
    fn the_page_that_took_anothers_place_is_shown_for_it() {
        let bytes = shelf_of(&FILES);
        let shelf = Shelf::open(&bytes).unwrap();
        let found = shelf.find(
            "for ten minutes is a seat on the ferry held while the passenger pays?",
            9,
        );
        assert_eq!(
            (found[0].number, found[0].stands_for),
            (4, Some(3)),
            "{found:?}"
        );
        assert!(found.iter().all(|f| f.number != 3));
    }

    #[test]
    fn a_prompt_about_no_page_gets_none() {
        let bytes = shelf_of(&FILES);
        let shelf = Shelf::open(&bytes).unwrap();
        for none in ["", " \n", "try again but shorter", "xqzzvw"] {
            assert_eq!(shelf.find(none, 3), [], "{none:?}");
        }
        assert_eq!(
            shelf.find("which port does the kettle listen on: 5433?", 0),
            []
        );
        let empty = super::shelf([]);
        assert_eq!(Shelf::open(&empty).unwrap().find("kettle", 3), []);
    }

    #[test]
    fn bytes_that_are_not_whole_are_no_shelf_and_no_panic() {
        let bytes = shelf_of(&FILES[..2]);
        for cut in 0..bytes.len() {
            assert!(Shelf::open(&bytes[..cut]).is_none(), "{cut}");
        }
        let mut other = bytes.clone();
        other[0] ^= 2;
        assert!(Shelf::open(&other).is_none(), "of another version");
        // Whatever is damaged inside, it says something or nothing.
        let ask = "how long do we keep the kettle's copies on port 5433?";
        for at in (4..bytes.len()).step_by(bytes.len() / 200) {
            let mut bad = bytes.clone();
            bad[at] ^= 0xFF;
            if let Some(s) = Shelf::open(&bad) {
                s.find(ask, 3);
            }
        }
        let reader = Reader::new(Encoder::open());
        let text = &Text::of(KETTLE);
        let page = Page {
            number: 1,
            path: "a.md",
            text,
            changed: 0,
        };
        let entry = reader.entry(&page);
        assert!(!is_current(&entry[..entry.len() - 1]) && !is_current(&[]));
        assert!(!is_current(&reader.entry(&Page { number: 0, ..page })));
        let kept = super::shelf([&entry[..], &entry[..9], &entry[..]]);
        assert_eq!(Shelf::open(&kept).unwrap().pages(), 1, "each number once");
    }
}
