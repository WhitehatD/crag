//! Text as word pieces, the encoder's vocabulary: the longest entries of a
//! list of 30,522 that spell each word, as BERT cuts text without capitals or
//! accents. The list is read straight from the program, nothing is built when
//! it starts.
//!
//! A question is only this: its pieces, each with a weight of its own.

use unicode_normalization::UnicodeNormalization;

/// Entries of the vocabulary.
pub const PIECES: usize = 30_522;
/// What a text the encoder reads begins and ends with.
pub(crate) const BEGINS: u16 = 101;
pub(crate) const ENDS: u16 = 102;
/// What stands for a word the vocabulary cannot spell.
const UNKNOWN: u16 = 100;
/// The entries below this are marks and placeholders, never part of a word.
const FIRST_WORD: u16 = 999;
/// A word of more characters than this is not spelled out.
const LONGEST_WORD: usize = 100;

/// Every entry in the order of its bytes: `starts: [u32; PIECES / 16 + 1]`,
/// where the text of every sixteenth begins, `lengths: [u8; PIECES]`, `ids:
/// [u16; PIECES]`, then the text.
static VOCABULARY: &[u8] = include_bytes!("../model/vocab.bin");
/// How much each entry weighs in a question, a byte each, in order of id.
static WEIGHTS: &[u8] = include_bytes!("../model/idf.bin");

const LENGTHS: usize = (PIECES / 16 + 1) * 4;
const IDS: usize = LENGTHS + PIECES;
const TEXT: usize = IDS + PIECES * 2;

/// The `i`th entry in the order of their bytes.
fn spelled(i: usize) -> &'static [u8] {
    let s = i / 16;
    let start = u32::from_le_bytes(VOCABULARY[s * 4..][..4].try_into().unwrap()) as usize;
    let before: usize = VOCABULARY[LENGTHS + s * 16..LENGTHS + i]
        .iter()
        .map(|b| usize::from(*b))
        .sum();
    &VOCABULARY[TEXT + start + before..][..usize::from(VOCABULARY[LENGTHS + i])]
}

fn lookup(piece: &[u8]) -> Option<u16> {
    let (mut lo, mut hi) = (0, PIECES);
    while lo < hi {
        let mid = (lo + hi) / 2;
        match spelled(mid).cmp(piece) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                let at = IDS + mid * 2;
                return Some(u16::from_le_bytes([VOCABULARY[at], VOCABULARY[at + 1]]));
            }
        }
    }
    None
}

/// Whether the vocabulary has `word` in one piece.
pub(crate) fn is_whole(word: &str) -> bool {
    lookup(word.as_bytes()).is_some()
}

/// A character that is a word by itself.
fn stands_alone(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(c as u32,
            // Punctuation.
            0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF | 0x2010..=0x2027 | 0x2030..=0x205E
            | 0x3001..=0x3003 | 0x3008..=0x3011 | 0x3014..=0x301F | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20
            // Chinese characters.
            | 0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x20000..=0x2A6DF | 0xF900..=0xFAFF)
}

/// A mark on a letter: an accent, a vowel sign, the two dots that turn a
/// Japanese ka into ga. The vocabulary has none of them. The marks of the
/// scripts of South Asia are not listed; their words are hardly in it either.
fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36F | 0x483..=0x487 | 0x591..=0x5BD | 0x5BF | 0x5C1..=0x5C2
        | 0x5C4..=0x5C5 | 0x5C7 | 0x610..=0x61A | 0x64B..=0x65F | 0x670 | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0x3099..=0x309A | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
}

/// A character nobody sees, such as a soft hyphen or a mark of direction. The
/// word around it is read as if it were not there.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c as u32, 0xAD | 0x61C | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F
            | 0xFEFF | 0xFFF9..=0xFFFB | 0xFFFD)
}

/// The pieces of `text`, at most `most` of them.
pub fn pieces(text: &str, most: usize) -> Vec<u16> {
    let mut out = Vec::with_capacity(most.min(text.len() / 3 + 4));
    let mut word = String::new();
    let mut buf = Vec::new();
    let mut end = |word: &mut String, out: &mut Vec<u16>| {
        if !word.is_empty() {
            spell(word, out, &mut buf);
            word.clear();
        }
    };
    for c in text.chars() {
        if out.len() >= most {
            break;
        }
        if c.is_ascii_alphanumeric() {
            word.push(c.to_ascii_lowercase());
        } else if stands_alone(c) {
            end(&mut word, &mut out);
            word.push(c);
            end(&mut word, &mut out);
        } else if c.is_whitespace() {
            end(&mut word, &mut out);
        } else if !is_hidden(c) {
            word.extend(
                std::iter::once(c)
                    .nfd()
                    .filter(|d| !is_mark(*d))
                    .flat_map(char::to_lowercase),
            );
        }
    }
    end(&mut word, &mut out);
    out.truncate(most);
    out
}

/// One word as the longest pieces that spell it from the left, or as unknown.
fn spell(word: &str, out: &mut Vec<u16>, buf: &mut Vec<u8>) {
    let from = out.len();
    let mut start = 0;
    let known = word.chars().count() <= LONGEST_WORD;
    while known && start < word.len() {
        let found = (start + 1..=word.len())
            .rev()
            .filter(|end| word.is_char_boundary(*end))
            .find_map(|end| {
                buf.clear();
                if start > 0 {
                    buf.extend_from_slice(b"##");
                }
                buf.extend_from_slice(&word.as_bytes()[start..end]);
                lookup(buf).map(|id| (id, end))
            });
        let Some((id, end)) = found else { break };
        out.push(id);
        start = end;
    }
    if start < word.len() {
        out.truncate(from);
        out.push(UNKNOWN);
    }
}

/// How much a question weighs piece `id`; nothing for a mark.
pub fn weight(id: u16) -> u8 {
    if id < FIRST_WORD {
        return 0;
    }
    WEIGHTS.get(usize::from(id)).copied().unwrap_or(0)
}

/// The distinct pieces of a question with their weights, in order of id.
pub fn query(question: &str) -> Vec<(u16, u8)> {
    let mut ids = pieces(question, 4096);
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter()
        .map(|i| (i, weight(i)))
        .filter(|(_, w)| *w > 0)
        .collect()
}

/// The pieces of a question that are marks: a comma, an underscore. They count
/// in how well a note matches; a note that has only them in common with the
/// question has nothing in common with it.
pub fn marks(question: &str) -> Vec<u16> {
    let marks = question
        .chars()
        .filter(|c| stands_alone(*c) && !c.is_alphanumeric());
    let mut ids: Vec<u16> = marks
        .filter_map(|c| lookup(c.encode_utf8(&mut [0; 4]).as_bytes()))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_told_from_a_word() {
        let all = |q: &str| pieces(q, 99).len();
        assert_eq!(marks("a_b, c_d?").len(), 3);
        assert_eq!(marks("port 5433"), [0u16; 0]);
        assert_eq!((marks("東京、").len(), all("東京、")), (1, 3));
    }

    fn read(text: &str) -> Vec<String> {
        let mut by_id = vec![0; PIECES];
        for i in 0..PIECES {
            let at = IDS + i * 2;
            by_id[usize::from(u16::from_le_bytes([VOCABULARY[at], VOCABULARY[at + 1]]))] = i;
        }
        pieces(text, 512)
            .into_iter()
            .map(|id| String::from_utf8(spelled(by_id[usize::from(id)]).to_vec()).unwrap())
            .collect()
    }

    #[test]
    fn the_vocabulary_is_whole_and_in_order() {
        assert_eq!(WEIGHTS.len(), PIECES);
        assert!((1..PIECES).all(|i| spelled(i - 1) < spelled(i)));
        let text: usize = (0..PIECES).map(|i| spelled(i).len()).sum();
        assert_eq!(VOCABULARY.len(), TEXT + text);
        assert_eq!(lookup(b"[CLS]"), Some(BEGINS));
        assert_eq!(lookup(b"[SEP]"), Some(ENDS));
        assert_eq!(lookup(b"[UNK]"), Some(UNKNOWN));
    }

    #[test]
    fn words_are_cut_as_bert_cuts_them() {
        assert_eq!(
            read("The kettle-database's Café, naïve gate_v2"),
            [
                "the", "kettle", "-", "database", "'", "s", "cafe", ",", "naive", "gate", "_", "v",
                "##2"
            ]
        );
        assert_eq!(read("東京 is 1"), ["東", "京", "is", "1"]);
        assert_eq!(
            read("ket\u{AD}tle\u{200B} da\u{200E}ta"),
            ["kettle", "data"]
        );
        assert_eq!(read("\u{30AC}"), read("\u{30AB}"), "ga is ka with a mark");
        assert_eq!(read(&"x".repeat(101)), ["[UNK]"]);
        assert_eq!(read(" \u{0} \n"), [""; 0]);
        assert_eq!(pieces("one two three four", 2).len(), 2);
    }

    #[test]
    fn a_question_weighs_each_piece_once_and_no_mark() {
        let q = query("kettle kettle the");
        assert_eq!(q.len(), 2);
        let of = |w: &str| weight(lookup(w.as_bytes()).unwrap());
        assert!(of("kettle") > 3 * of("the"), "a rare word tells more");
        assert_eq!([weight(BEGINS), weight(UNKNOWN), weight(u16::MAX)], [0; 3]);
    }
}
