//! Pages (rules, docs, memories of a project) asked for in other words than
//! theirs. A page is kept as a [`Doc`](crate::Doc) like a note, but it is not
//! found as one: how old it is says nothing, and most of a prompt's words are
//! wrong for it. So a prompt is first put into words a page could have
//! ([`Speller`], [`question`]), and then a page gets two numbers ([`signs`]):
//!
//! - **words**: BM25, where a word counts on for longer each further time;
//! - **pieces**: the share of the prompt's word pieces the page has, those
//!   among them that the encoder added when the page was read.
//!
//! [`pages`](crate::pages) says what they are worth and joins them with what else
//! is known. What was tried beside these and won nothing is in
//! `docs/design/pages.md`.

use crate::rank::{holders, waiting};
use crate::{lists, maths::ln_1p, wordpiece, words, Doc, Index, HEAVIEST};
use std::collections::BTreeMap;
use unicode_normalization::UnicodeNormalization;

/// Words that say nothing of what a prompt is about, beside those of
/// [`words::terms`]: those of German and Dutch, contractions typed without
/// their apostrophe, and more of the kind in English.
#[rustfmt::skip]
const COMMON: &[&str] = &[
    // German
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer", "und",
    "oder", "aber", "wenn", "dann", "als", "von", "zu", "im", "auf", "bei", "für", "mit", "aus",
    "nach", "vor", "über", "unter", "um", "nicht", "kein", "keine", "noch", "nur", "auch", "schon",
    "ich", "mich", "mir", "mein", "meine", "wir", "uns", "unser", "unsere", "du", "dich", "dir",
    "dein", "er", "ihn", "ihm", "sein", "seine", "sie", "ihr", "ihre", "es", "ist", "sind", "war",
    "waren", "wird", "werden", "wurde", "hat", "haben", "hatte", "kann", "können", "könnte",
    "muss", "müssen", "soll", "sollen", "darf", "dürfen", "will", "wollen", "was", "welche",
    "welcher", "welches", "wer", "wen", "wem", "wo", "wann", "warum", "wie", "wieviel", "denn",
    "mal", "da", "hier", "dort", "dass", "ob", "bitte", "ja", "nein", "etwas", "man", "zum", "zur",
    "beim", "vom", "ins", "sich", "doch", "eigentlich", "gerade", "jetzt",
    // Dutch
    "de", "het", "een", "en", "of", "maar", "dan", "dus", "van", "te", "op", "aan", "bij", "voor",
    "met", "uit", "naar", "onder", "om", "niet", "geen", "nog", "ook", "al", "ik", "mij", "mijn",
    "wij", "ons", "onze", "je", "jij", "jou", "jouw", "hij", "hem", "zijn", "haar", "ze", "zij",
    "hun", "ben", "bent", "wordt", "worden", "werd", "heeft", "hebben", "had", "kan", "kunnen",
    "kon", "moet", "moeten", "mag", "mogen", "wil", "willen", "zal", "zou", "wat", "welke", "wie",
    "waar", "wanneer", "waarom", "hoe", "hoeveel", "dat", "dit", "deze", "daar", "er", "graag",
    "nee", "iets", "men", "zo", "even", "eens", "toch", "eigenlijk", "nu", "gaan", "gaat", "doen",
    "doet",
    // English
    "cant", "dont", "doesnt", "didnt", "isnt", "arent", "wasnt", "wont", "wouldnt", "couldnt",
    "shouldnt", "whats", "thats", "theres", "heres", "im", "ive", "youre", "were", "hes", "shes",
    "gonna", "gotta", "pls", "plz", "thx", "id", "ill", "one", "something", "anything", "someone",
    "somebody", "anybody", "anyone", "everyone", "everything", "nothing", "nobody", "still",
    "again", "only", "much", "many", "more", "most", "less", "few", "thing", "things", "say",
    "said", "says", "tell", "told", "ask", "asked", "give", "gave", "take", "took", "come", "came",
    "goes", "went", "going", "guys", "people",
];

/// `word` in small letters without accents, as word pieces are.
fn plain(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for c in word.nfd().flat_map(char::to_lowercase) {
        match c {
            'ß' => out.push_str("ss"),
            c if ('\u{300}'..='\u{36F}').contains(&c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Every word of `text` that is letters alone, with where it starts and ends.
fn lettered(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let part = |c: char| c.is_alphabetic();
        let (from, _) = at.find(|(_, c)| part(*c))?;
        let mut to = text.len();
        while let Some((i, c)) = at.peek() {
            // An accent written as a character of its own stays with its letter.
            if !part(*c) && !('\u{300}'..='\u{36F}').contains(c) {
                to = *i;
                break;
            }
            at.next();
        }
        Some((from, to))
    })
}

/// The longest word whose spelling is looked at. A longer one is a name of
/// something, or no word.
const LONGEST: usize = 24;

/// Bytes of a prompt whose spelling is looked at.
const READ: usize = 2_000;

/// A word a prompt could have meant.
struct Word<'a> {
    plain: &'a str,
    as_written: &'a str,
    /// How many pages have it.
    pages: u32,
}

/// Puts a word nobody knows right by the words of the project's own pages.
/// What a page has, and what the encoder's vocabulary has in one piece, is left
/// as it is, so a name, a command or a word of another language that the pages
/// use is never touched.
pub struct Speller<'a> {
    /// The project's own, in order.
    own: Vec<Word<'a>>,
}

/// The letters of a word, a bit each.
fn letters_of(w: &str) -> u64 {
    let bit = |c: char| match c {
        'a'..='z' => c as u64 - 'a' as u64,
        c => 26 + c as u64 % 38,
    };
    w.chars().fold(0, |a, c| a | 1 << bit(c))
}

/// What is typed, as every word is held against it.
struct Typed {
    letters: Vec<char>,
    sorted: Vec<char>,
    has: u64,
    /// One slip in a short word, two in a longer one.
    most: usize,
}

impl Typed {
    fn of(w: &str) -> Typed {
        let letters: Vec<char> = w.chars().collect();
        let mut sorted = letters.clone();
        sorted.sort_unstable();
        Typed {
            most: if letters.len() < 7 { 1 } else { 2 },
            has: letters_of(w),
            letters,
            sorted,
        }
    }

    /// How far `word` is from it, if it is near at all.
    fn far(&self, word: &str) -> Option<f32> {
        let (n, most) = (self.letters.len(), self.most);
        // A letter takes four bytes at most.
        if word.len() + most < n || word.len() > (n + most) * 4 {
            return None;
        }
        // Each slip brings in one letter at most, and takes one away.
        let has = letters_of(word);
        let most_ = most as u32;
        if (self.has & !has).count_ones() > most_ || (has & !self.has).count_ones() > most_ {
            return None;
        }
        let mut theirs: Vec<char> = word.chars().collect();
        let first = theirs.first() == self.letters.first();
        let long = theirs.len();
        if long < 3 || long.abs_diff(n) > most {
            return None;
        }
        let slips = slips(&self.letters, &theirs, most);
        if slips > most {
            return None;
        }
        theirs.sort_unstable();
        let same = theirs == self.sorted;
        // Three letters are near too many words: only two that changed
        // places, or one that is missing after the first.
        if n == 3 && !same && !(long == 4 && first) {
            return None;
        }
        // People seldom miss the first letter, and often swap two.
        let mut far = slips as f32;
        far += if first { 0.0 } else { 0.7 };
        far -= if same { 0.3 } else { 0.0 };
        far -= if has == self.has { 0.15 } else { 0.0 };
        Some(far)
    }
}

impl<'a> Speller<'a> {
    /// The words of a project's pages in one text, to keep beside the index
    /// and to be read by [`Speller::open`]. `pages` gives the distinct words
    /// of each page ([`Speller::words_of`]).
    pub fn text_of<'w, P>(pages: impl IntoIterator<Item = P>) -> String
    where
        P: IntoIterator<Item = &'w str>,
    {
        // Each word without accents: how many pages have it, and how it is written.
        let mut own: BTreeMap<String, BTreeMap<&str, u32>> = BTreeMap::new();
        for w in pages.into_iter().flatten() {
            let ways = own.entry(plain(w)).or_default();
            *ways.entry(w).or_default() += 1;
        }
        let mut out = String::new();
        for (w, ways) in &own {
            // Written as most pages do, the first in order when two are even.
            let (way, _) = ways.iter().rev().max_by_key(|x| *x.1).unwrap();
            let pages: u32 = ways.values().sum();
            out.push_str(&format!("{w}\t{way}\t{pages}\n"));
        }
        out
    }

    /// A line that is no word is passed over.
    pub fn open(text: &'a str) -> Speller<'a> {
        let word = |l: &'a str| {
            let mut l = l.split('\t');
            Some(Word {
                plain: l.next()?,
                as_written: l.next()?,
                pages: l.next()?.parse().ok()?,
            })
        };
        Speller {
            own: text.lines().filter_map(word).collect(),
        }
    }

    /// The distinct words of a page, in small letters and in order: what
    /// [`Speller::of`] is made from.
    pub fn words_of(page: &str) -> Vec<String> {
        let mut out: Vec<String> = lettered(page)
            .map(|(a, b)| page[a..b].to_lowercase())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The word `typed` stands for, when it is no word and one is near.
    pub fn fix(&self, typed: &str) -> Option<&'a str> {
        let low = typed.to_lowercase();
        let w = plain(&low);
        if !(3..=LONGEST).contains(&w.chars().count())
            || self.own.binary_search_by(|o| o.plain.cmp(&w)).is_ok()
            || COMMON.contains(&low.as_str())
            || words::is_common(&low)
            || wordpiece::is_whole(&w)
        {
            return None;
        }
        let typed = Typed::of(&w);
        // The nearest, and of those as near the one most pages have.
        let mut best: Option<(f32, &Word<'a>)> = None;
        for o in &self.own {
            if let Some(far) = typed.far(o.plain) {
                if best.is_none_or(|b| far < b.0 || far == b.0 && o.pages > b.1.pages) {
                    best = Some((far, o));
                }
            }
        }
        best.map(|b| b.1.as_written)
    }

    /// `prompt` with every such word put right.
    pub fn text(&self, prompt: &str) -> String {
        let (mut out, mut from) = (String::with_capacity(prompt.len() + 8), 0);
        for (a, b) in lettered(prompt) {
            // A prompt may be a whole log; what it is about stands early.
            if a > READ {
                break;
            }
            if let Some(w) = self.fix(&prompt[a..b]) {
                out.push_str(&prompt[from..a]);
                out.push_str(w);
                from = b;
            }
        }
        out.push_str(&prompt[from..]);
        out
    }
}

/// How many letters are wrong, missing, too many, or in each other's place;
/// more than `most` when it is more than that.
fn slips(a: &[char], b: &[char], most: usize) -> usize {
    const WIDE: usize = LONGEST + 3;
    if a.len().abs_diff(b.len()) > most {
        return most + 1;
    }
    let mut before = [0usize; WIDE];
    let mut last = [0usize; WIDE];
    let mut now = [0usize; WIDE];
    for (j, x) in last[..=b.len()].iter_mut().enumerate() {
        *x = j;
    }
    for i in 1..=a.len() {
        now[0] = i;
        let mut least = i;
        for j in 1..=b.len() {
            let mut v = (last[j] + 1)
                .min(now[j - 1] + 1)
                .min(last[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(before[j - 2] + 1);
            }
            now[j] = v;
            least = least.min(v);
        }
        if least > most {
            return most + 1;
        }
        before = last;
        last = now;
    }
    last[b.len()]
}

/// A prompt as pages are looked up by it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Question {
    /// The numbers of its words, as typed and as meant.
    pub words: Vec<u32>,
    /// Its word pieces, each with what it weighs.
    pub pieces: Vec<(u16, u8)>,
}

/// `prompt`, and the same with its spelling put right ([`Speller::text`]).
pub fn question(prompt: &str, right: &str) -> Question {
    let mut words = Vec::new();
    for text in [prompt, right] {
        let all = words::terms(text);
        let common = |t: &&&str| COMMON.contains(&t.to_lowercase().as_str());
        let telling = all.iter().any(|t| !common(&t));
        for t in all.iter().filter(|t| !telling || !common(t)) {
            words::each(t, |n, _, _| {
                if !words.contains(&n) {
                    words.push(n);
                }
            });
        }
    }
    Question {
        words,
        pieces: wordpiece::query(right),
    }
}

/// A word counts for less each further time a page has it, but later than in
/// a note: what a page is about it says often.
const AGAIN: f32 = 3.0;
/// As in a note.
const LONG: f32 = 0.75;
const LABEL: f32 = 3.0;

/// What the two signs say of each page of `index`, in its order. `lists` is as
/// in [`crate::signs`].
pub fn signs<E>(
    q: &Question,
    index: &Index,
    mut lists: impl FnMut(usize, u32, &mut dyn FnMut(&[u8])) -> Result<(), E>,
) -> Result<Vec<[f32; 2]>, E> {
    let of_parts = index.parts.iter().flat_map(|p| p.as_chunks().0);
    let of_new = index
        .new
        .iter()
        .map(|n| n.first_chunk().unwrap_or(&[0; lists::FACTS]));
    let pages: Vec<Doc> = of_parts.chain(of_new).map(Doc::of_facts).collect();
    let empty: Vec<bool> = pages.iter().map(|d| d.number == 0).collect();
    let n = empty.iter().filter(|e| !**e).count() as f32;
    let mean = |of: fn(&Doc) -> u16| {
        let there = pages.iter().filter(|d| d.number != 0);
        let all: u64 = there.map(|d| u64::from(of(d))).sum();
        (all as f32 / n.max(1.0)).max(1.0)
    };
    let (body, label) = (mean(|d| d.body), mean(|d| d.label));
    let by_length: Vec<[f32; 2]> = pages
        .iter()
        .map(|d| {
            [
                1.0 / (1.0 - LONG + LONG * f32::from(d.body) / body),
                LABEL / (1.0 - LONG + LONG * f32::from(d.label) / label),
            ]
        })
        .collect();
    let mut out = vec![[0.0; 2]; pages.len()];
    let mut found = Vec::new();
    let pieces = q.pieces.iter().map(|p| u32::from(p.0));
    let waiting = waiting(index.new, q.words.iter().copied().chain(pieces));
    for word in &q.words {
        holders(index, &empty, &waiting, *word, &mut lists, &mut found)?;
        let has = found.len() as f32;
        let rare = ln_1p((n - has + 0.5) / (has + 0.5));
        for &(i, times) in &found {
            let i = i as usize;
            let often =
                f32::from(times >> 4) * by_length[i][0] + f32::from(times & 15) * by_length[i][1];
            out[i][0] += rare * often * (AGAIN + 1.0) / (often + AGAIN);
        }
    }
    let all = q.pieces.iter().fold(0.0, |a, p| a + f32::from(p.1));
    let by = HEAVIEST / (255.0 * f32::max(all, 1.0));
    for &(piece, w) in &q.pieces {
        holders(
            index,
            &empty,
            &waiting,
            u32::from(piece),
            &mut lists,
            &mut found,
        )?;
        for &(i, has) in &found {
            out[i as usize][1] += f32::from(w) * by * f32::from(has);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lists::part, Encoder, Note};
    use std::convert::Infallible;

    fn words() -> String {
        let pages = [
            "The logger at Grauquelle stands behind the gateway.",
            "Der Schlüssel liegt im Sägewerk. The logger is old.",
            "Run winch before berth. People handle the restart of the logger when summer is next.",
        ];
        let words: Vec<Vec<String>> = pages.map(Speller::words_of).into();
        Speller::text_of(words.iter().map(|w| w.iter().map(String::as_str)))
    }

    #[test]
    fn a_slip_is_put_right_and_nothing_else_is_touched() {
        let words = words();
        let s = Speller::open(&words);
        assert_eq!(
            s.text("how many peolpe can hanlde the loger next sumer?"),
            "how many people can handle the logger next summer?"
        );
        assert_eq!(
            s.text("wehn does teh gatway restrat"),
            "when does the gateway restart"
        );
        for same in [
            "Is winch running at Grauquelle?",
            "dont restart berth",
            "wo ist mijn sägewerk",
            "xqzzvw 5433 gate_v2 kubectl",
            "",
        ] {
            assert_eq!(s.text(same), same);
        }
        assert_eq!(
            s.fix("sagewerck"),
            Some("sägewerk"),
            "as the page writes it"
        );
    }

    #[test]
    fn the_slips_between_two_words_are_counted_up_to_a_limit() {
        let of = |a: &str, b: &str, most| {
            let [a, b] = [a, b].map(|w| w.chars().collect::<Vec<_>>());
            slips(&a, &b, most)
        };
        assert_eq!(of("teh", "the", 2), 1);
        assert_eq!(of("loger", "logger", 2), 1);
        assert_eq!(of("peolpe", "people", 2), 1);
        assert_eq!(of("same", "same", 2), 0);
        assert_eq!(of("kettle", "teapot", 2), 3, "more than two, not how many");
        assert_eq!(of("ab", "abcdef", 2), 3);
        let long = "a".repeat(LONGEST);
        assert_eq!(of(&long, &format!("{long}bb"), 2), 2);
    }

    #[test]
    fn a_question_drops_the_empty_words_of_three_languages() {
        let n = |t: &str| question(t, t).words.len();
        assert_eq!(n("wann darf ich das Tor schließen"), 2);
        assert_eq!(n("wanneer mag ik de poort sluiten"), 2);
        assert_eq!(n("dont tell anyone about the gate"), 1);
        assert_eq!(n("wat is het"), 2, "nothing else was said");
        let q = question("the gatway", "the gateway");
        assert_eq!(q.words.len(), 2, "as typed and as meant");
        assert_eq!(q.pieces, wordpiece::query("the gateway"));
    }

    #[test]
    fn a_page_is_found_in_other_words_and_the_same_however_it_is_kept() {
        let page = |number, headline, body| {
            let n = Note {
                number,
                headline,
                body,
                ..Default::default()
            };
            Doc::of(&n, Some(&Encoder::open()))
        };
        let docs = [
            page(1, "Release day", "We release on Tuesday, never on Friday."),
            page(
                2,
                "Backups",
                "The database is copied to the second disk at 03:00 each night.",
            ),
            page(3, "Kitchen", "The kitchen walls are blue."),
        ];
        let q = question(
            "do we save our data somewhere",
            "do we save our data somewhere",
        );
        let bytes: Vec<Vec<u8>> = docs.iter().map(Doc::to_bytes).collect();
        let new: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
        let none = |_: usize, _: u32, _: &mut dyn FnMut(&[u8])| Ok::<_, Infallible>(());
        let loose = signs(
            &q,
            &Index {
                parts: &[],
                new: &new,
            },
            none,
        )
        .unwrap();
        let score = |i: usize| loose[i][0] * 0.3 + loose[i][1] * 11.0;
        let best = (0..3).max_by(|a, b| score(*a).total_cmp(&score(*b)));
        assert_eq!(best, Some(1), "{loose:?}");
        let p = part(&docs);
        let folded = signs(
            &q,
            &Index {
                parts: &[&p.facts],
                new: &[],
            },
            |_, term, read| {
                if let Ok(at) = p.lists.binary_search_by_key(&term, |l| l.0) {
                    read(&p.lists[at].1);
                }
                Ok::<_, Infallible>(())
            },
        );
        let bits = |v: &[[f32; 2]]| v.iter().map(|s| s.map(f32::to_bits)).collect::<Vec<_>>();
        assert_eq!(bits(&folded.unwrap()), bits(&loose));
        let nothing = question("", "");
        assert_eq!(
            signs(
                &nothing,
                &Index {
                    parts: &[],
                    new: &new
                },
                none
            ),
            Ok(vec![[0.0; 2]; 3])
        );
    }
}
